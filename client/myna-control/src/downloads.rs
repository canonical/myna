//! What installing a provider downloads: the store's sizes, read when they are
//! shown, over the components the speech model catalog says this machine's
//! engine takes. GTK-free.

use std::collections::BTreeMap;
use std::path::Path;

use myna_core::speech_models::{Device, ModelFamily};

/// A download's size, or the most it may be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadSize {
    Exact(u64),
    UpTo(u64),
}

impl DownloadSize {
    pub fn bytes(self) -> u64 {
        match self {
            Self::Exact(bytes) | Self::UpTo(bytes) => bytes,
        }
    }

    /// Both downloads together.
    #[must_use]
    pub fn and(self, other: Self) -> Self {
        let bytes = self.bytes() + other.bytes();
        match (self, other) {
            (Self::Exact(_), Self::Exact(_)) => Self::Exact(bytes),
            _ => Self::UpTo(bytes),
        }
    }
}

/// A provider's size in the store, and each of its components'.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProviderSizes {
    pub provider: u64,
    pub components: BTreeMap<String, u64>,
}

/// The store's answer, by provider.
pub type StoreSizes = BTreeMap<String, ProviderSizes>;

/// A PCI device of this machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PciDevice {
    pub vendor: u32,
    pub device: u32,
    pub gpu: bool,
}

impl PciDevice {
    fn is(self, wanted: &Device) -> bool {
        self.vendor == wanted.vendor
            && wanted.device.is_none_or(|device| self.device == device)
            && (self.gpu || !wanted.gpu)
    }
}

/// Every PCI device listed in `devices`, sysfs' directory of them.
pub fn pci_devices(devices: &Path) -> Vec<PciDevice> {
    std::fs::read_dir(devices)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let read = |name: &str| {
                let text = std::fs::read_to_string(entry.path().join(name)).ok()?;
                u32::from_str_radix(text.trim().trim_start_matches("0x"), 16).ok()
            };
            Some(PciDevice {
                vendor: read("vendor")?,
                device: read("device")?,
                // The display controllers' class, over its subclass and
                // programming interface.
                gpu: read("class")? >> 16 == 0x03,
            })
        })
        .collect()
}

/// This machine's architecture as the runtime and the store name it.
pub fn architecture() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    }
}

/// What is known of downloads: the machine, and the store's sizes once it
/// has answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Downloads {
    pub architecture: &'static str,
    pub devices: Vec<PciDevice>,
    pub sizes: StoreSizes,
}

impl Downloads {
    pub fn of_this_machine() -> Self {
        Self {
            architecture: architecture(),
            devices: pci_devices(Path::new("/sys/bus/pci/devices")),
            sizes: StoreSizes::new(),
        }
    }

    /// What installing `provider` alone downloads.
    pub fn provider(&self, provider: &str) -> Option<DownloadSize> {
        Some(DownloadSize::Exact(self.sizes.get(provider)?.provider))
    }

    /// What installing `family` downloads, with `component` in place of its
    /// engine's own model when one is named; none until the store answers.
    /// The provider's install hook picks the engine, and may pass over one this
    /// machine has the device for, as it does for a GPU with no driver: with
    /// several to pick from it is the most it may fetch.
    pub fn model(&self, family: ModelFamily, component: Option<&str>) -> Option<DownloadSize> {
        let store = self.sizes.get(family.provider_id())?;
        let component = component.as_slice();
        let totals: Vec<u64> = family
            .engines
            .iter()
            .filter(|engine| engine.architectures.contains(&self.architecture))
            .filter(|engine| {
                let here = |wanted| self.devices.iter().any(|device| device.is(wanted));
                engine.devices.iter().all(here)
            })
            .filter_map(|engine| {
                let model = if component.is_empty() {
                    engine.model.as_slice()
                } else {
                    component
                };
                // One the store's revision lacks cannot be picked.
                let sizes = engine.runtime.iter().chain(model);
                let sizes = sizes.map(|name| store.components.get(*name).copied());
                Some(store.provider + sizes.sum::<Option<u64>>()?)
            })
            .collect();
        let most = totals.iter().copied().max()?;
        Some(if totals.len() > 1 {
            DownloadSize::UpTo(most)
        } else {
            DownloadSize::Exact(most)
        })
    }
}

#[cfg(any(test, feature = "testing"))]
pub mod testing {
    use super::{Downloads, PciDevice, ProviderSizes};

    pub const NVIDIA: PciDevice = PciDevice {
        vendor: 0x10de,
        device: 0x2704,
        gpu: true,
    };

    /// A machine with `devices` and a store that has answered.
    pub fn machine(devices: &[PciDevice]) -> Downloads {
        const MB: u64 = 1_000_000;
        let provider = |provider: u64, components: &[(&str, u64)]| ProviderSizes {
            provider: provider * MB,
            components: components
                .iter()
                .map(|(name, size)| ((*name).to_owned(), size * MB))
                .collect(),
        };
        let sizes = [
            ("myna", provider(10, &[])),
            (
                "myna-parakeet",
                provider(
                    50,
                    &[
                        ("gpu-nvidia", 1_500),
                        ("model-parakeet-fp32", 2_500),
                        ("model-parakeet-int8", 700),
                    ],
                ),
            ),
            (
                "myna-whisper",
                provider(
                    120,
                    &[
                        ("amd-npu-runtime", 10),
                        ("gpu-nvidia", 700),
                        ("model-base", 150),
                        ("model-large-v3-turbo-npu", 600),
                        ("model-small", 480),
                    ],
                ),
            ),
            ("myna-funasr", provider(60, &[("model-sensevoice", 240)])),
            (
                "myna-indicconformer",
                provider(45, &[("model-indicconformer-hi", 175)]),
            ),
            (
                "myna-nemotron",
                provider(
                    45,
                    &[("model-nemotron-3-5", 830), ("model-nemotron-en", 805)],
                ),
            ),
        ];
        Downloads {
            architecture: "amd64",
            devices: devices.to_vec(),
            sizes: sizes.map(|(name, sizes)| (name.to_owned(), sizes)).into(),
        }
    }

    pub fn plain() -> Downloads {
        machine(&[])
    }

    pub fn with_nvidia() -> Downloads {
        machine(&[NVIDIA])
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{NVIDIA, machine, plain, with_nvidia};
    use super::*;

    fn size(downloads: &Downloads, name: &str) -> Option<DownloadSize> {
        let family = ModelFamily::from_id(&format!("myna-{name}")).unwrap();
        downloads.model(family, None)
    }

    const fn mb(size: u64) -> u64 {
        size * 1_000_000
    }

    #[test]
    fn every_model_is_sized_for_the_engines_its_machine_can_get() {
        let npu = PciDevice {
            vendor: 0x1022,
            device: 0x17f0,
            gpu: false,
        };
        let plain = plain();
        assert_eq!(size(&plain, "parakeet"), Some(DownloadSize::Exact(mb(750))));
        assert_eq!(size(&plain, "whisper"), Some(DownloadSize::Exact(mb(270))));
        let nvidia = with_nvidia();
        assert_eq!(
            size(&nvidia, "parakeet"),
            Some(DownloadSize::UpTo(mb(4_050)))
        );
        assert_eq!(
            size(&nvidia, "whisper"),
            Some(DownloadSize::UpTo(mb(1_300)))
        );
        assert_eq!(size(&nvidia, "funasr"), Some(DownloadSize::Exact(mb(300))));
        let npu = machine(&[npu]);
        assert_eq!(size(&npu, "whisper"), Some(DownloadSize::UpTo(mb(730))));
        assert_eq!(size(&npu, "parakeet"), Some(DownloadSize::Exact(mb(750))));
    }

    #[test]
    fn an_nvidia_device_that_draws_nothing_is_no_gpu() {
        let sound = PciDevice {
            gpu: false,
            ..NVIDIA
        };
        assert_eq!(
            size(&machine(&[sound]), "parakeet"),
            Some(DownloadSize::Exact(mb(750)))
        );
    }

    /// The Whisper GPU engine is amd64 alone.
    #[test]
    fn an_engine_of_another_architecture_is_not_counted() {
        let arm = Downloads {
            architecture: "arm64",
            ..with_nvidia()
        };
        assert_eq!(size(&arm, "whisper"), Some(DownloadSize::Exact(mb(270))));
    }

    #[test]
    fn an_engine_the_store_does_not_carry_yet_is_not_counted() {
        let mut nvidia = with_nvidia();
        let whisper = nvidia.sizes.get_mut("myna-whisper").unwrap();
        whisper.components.remove("gpu-nvidia");
        assert_eq!(size(&nvidia, "whisper"), Some(DownloadSize::Exact(mb(270))));
    }

    #[test]
    fn nothing_is_said_before_the_store_answers() {
        let mut silent = plain();
        silent.sizes.clear();
        assert_eq!(size(&silent, "parakeet"), None);
        assert_eq!(silent.provider("myna"), None);
    }

    /// Every component the catalog can ask for has a size here, so a model
    /// added to it is covered by these tests or fails them.
    #[test]
    fn every_model_of_the_catalog_has_a_size() {
        for family in ModelFamily::all() {
            for component in [None, family.component_for(None)] {
                assert!(
                    with_nvidia().model(*family, component).is_some(),
                    "{family:?}"
                );
            }
        }
    }

    #[test]
    fn devices_are_read_from_sysfs() {
        let root = std::env::temp_dir().join(format!("myna-pci-{}", std::process::id()));
        for (slot, vendor, device, class) in [
            ("0000:01:00.0", "0x10de", "0x2704", "0x030000"),
            ("0000:c5:00.1", "0x1022", "0x17f0", "0x118000"),
        ] {
            let dir = root.join(slot);
            std::fs::create_dir_all(&dir).unwrap();
            for (name, value) in [("vendor", vendor), ("device", device), ("class", class)] {
                std::fs::write(dir.join(name), format!("{value}\n")).unwrap();
            }
        }
        std::fs::create_dir_all(root.join("empty")).unwrap();
        let mut found = pci_devices(&root);
        found.sort_by_key(|device| device.vendor);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            found,
            [
                PciDevice {
                    vendor: 0x1022,
                    device: 0x17f0,
                    gpu: false
                },
                NVIDIA
            ]
        );
        assert_eq!(pci_devices(Path::new("/nonexistent")), []);
    }
}
