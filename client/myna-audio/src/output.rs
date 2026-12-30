//! Whether what the daemon plays can reach the microphone.
//!
//! The start cue is kept out of the model by silencing the microphone while
//! it sounds, which also silences a person who speaks at once. On headphones
//! or a headset the cue never reaches the microphone, so there is nothing to
//! silence. [`cue_stays_out_of_mic`] answers from the default output the
//! graph has now, and says `false` whenever it is not sure.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use pipewire::{
    context::ContextRc,
    device::{Device, DeviceListener},
    main_loop::MainLoopRc,
    metadata::{Metadata, MetadataListener},
    node::{Node, NodeListener},
    registry::{GlobalObject, RegistryRc},
    spa::utils::dict::DictRef,
    types::ObjectType,
};

/// `device.form-factor` values that sit in or on the ear.
const EAR_FORM_FACTORS: [&str; 4] = ["headphone", "headset", "hands-free", "hearing-aid"];

/// Icons a device carries when it is headphones or a headset.
const EAR_ICONS: [&str; 2] = ["audio-headphones", "audio-headset"];

/// Whether an output node with these properties is worn in the ear.
#[must_use]
pub fn is_worn(prop: impl Fn(&str) -> Option<String>) -> bool {
    if prop("device.form-factor").is_some_and(|f| EAR_FORM_FACTORS.contains(&f.as_str())) {
        return true;
    }
    ["device.icon_name", "device.icon-name"]
        .iter()
        .filter_map(|key| prop(key))
        .any(|icon| EAR_ICONS.contains(&icon.as_str()))
}

/// The sink name in a `default.audio.sink` metadata value, `{"name":"x"}`.
fn sink_name(value: &str) -> Option<String> {
    let after = value.split("\"name\"").nth(1)?;
    after.split('"').nth(1).map(str::to_owned)
}

/// Whether the default output is worn in the ear, so the start cue cannot
/// reach the microphone. `false` when unsure: `PipeWire` does not answer, there
/// is no default output, or nothing says it is headphones.
#[must_use]
pub fn cue_stays_out_of_mic() -> bool {
    probe().unwrap_or(false)
}

type Props = HashMap<String, String>;

fn copy(props: &DictRef) -> Props {
    props
        .iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

/// Proxies kept alive while their events arrive.
#[expect(dead_code, reason = "held so the listeners keep firing")]
enum Held {
    Node(Node, NodeListener),
    Device(Device, DeviceListener),
    Metadata(Metadata, MetadataListener),
}

type Sinks = Rc<RefCell<HashMap<u32, (String, Props)>>>;
type Devices = Rc<RefCell<HashMap<u32, Props>>>;

fn bind_sink(
    registry: &RegistryRc,
    global: &GlobalObject<&DictRef>,
    sinks: &Sinks,
) -> Option<Held> {
    let props = global.props?;
    let id = global.id;
    let name = props.get("node.name")?.to_owned();
    let node = registry.bind::<Node, _>(global).ok()?;
    sinks.borrow_mut().insert(id, (name, copy(props)));
    let sinks = Rc::clone(sinks);
    let listener = node
        .add_listener_local()
        .info(move |info| {
            if let (Some(own), Some((_, all))) = (info.props(), sinks.borrow_mut().get_mut(&id)) {
                all.extend(copy(own));
            }
        })
        .register();
    Some(Held::Node(node, listener))
}

fn bind_device(
    registry: &RegistryRc,
    global: &GlobalObject<&DictRef>,
    devices: &Devices,
) -> Option<Held> {
    let id = global.id;
    let device = registry.bind::<Device, _>(global).ok()?;
    devices.borrow_mut().insert(id, copy(global.props?));
    let devices = Rc::clone(devices);
    let listener = device
        .add_listener_local()
        .info(move |info| {
            if let (Some(own), Some(all)) = (info.props(), devices.borrow_mut().get_mut(&id)) {
                all.extend(copy(own));
            }
        })
        .register();
    Some(Held::Device(device, listener))
}

fn bind_default(
    registry: &RegistryRc,
    global: &GlobalObject<&DictRef>,
    default: &Rc<RefCell<Option<String>>>,
) -> Option<Held> {
    let metadata = registry.bind::<Metadata, _>(global).ok()?;
    let default = Rc::clone(default);
    let listener = metadata
        .add_listener_local()
        .property(move |_, key, _, value| {
            if key == Some("default.audio.sink") {
                *default.borrow_mut() = value.and_then(sink_name);
            }
            0
        })
        .register();
    Some(Held::Metadata(metadata, listener))
}

/// Round trips to the server: the globals, then the bound proxies' first
/// events, then the properties of what they name.
fn settle(core: &pipewire::core::CoreRc, main_loop: &MainLoopRc) -> Option<()> {
    for _ in 0..3 {
        let seq = core.sync(0).ok()?;
        let _done = core
            .add_listener_local()
            .done({
                let main_loop = main_loop.clone();
                move |_, done| {
                    if done == seq {
                        main_loop.quit();
                    }
                }
            })
            .register();
        main_loop.run();
    }
    Some(())
}

fn probe() -> Option<bool> {
    let main_loop = MainLoopRc::new(None).ok()?;
    let context = ContextRc::new(&main_loop, None).ok()?;
    let core = context.connect_rc(None).ok()?;
    let registry = core.get_registry_rc().ok()?;
    // The registry's global properties are a short list; a node's or device's
    // own `info` carries the icon and form factor.
    let sinks = Sinks::default();
    let devices = Devices::default();
    let default: Rc<RefCell<Option<String>>> = Rc::default();
    let held: Rc<RefCell<Vec<Held>>> = Rc::default();
    let _registry_listener = registry
        .add_listener_local()
        .global({
            let (sinks, devices, default, held) = (
                Rc::clone(&sinks),
                Rc::clone(&devices),
                Rc::clone(&default),
                Rc::clone(&held),
            );
            let registry = registry.clone();
            move |global| {
                let Some(props) = global.props else { return };
                let bound = if matches!(global.type_, ObjectType::Node)
                    && props.get("media.class") == Some("Audio/Sink")
                {
                    bind_sink(&registry, global, &sinks)
                } else if matches!(global.type_, ObjectType::Device) {
                    bind_device(&registry, global, &devices)
                } else if matches!(global.type_, ObjectType::Metadata)
                    && props.get("metadata.name") == Some("default")
                {
                    bind_default(&registry, global, &default)
                } else {
                    None
                };
                held.borrow_mut().extend(bound);
            }
        })
        .register();
    settle(&core, &main_loop)?;
    let name = default.borrow().clone();
    let sinks = sinks.borrow();
    let devices = devices.borrow();
    let node = &sinks.values().find(|(n, _)| Some(n) == name.as_ref())?.1;
    let mut keys: Vec<_> = node.keys().map(String::as_str).collect();
    keys.sort_unstable();
    myna_core::dbg_log!(
        "audio",
        "default output {name:?}, {} devices, properties {keys:?}",
        devices.len()
    );
    let device = node
        .get("device.id")
        .and_then(|id| id.parse::<u32>().ok())
        .and_then(|id| devices.get(&id));
    Some(is_worn(|key| {
        node.get(key)
            .or_else(|| device.and_then(|d| d.get(key)))
            .cloned()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn worn(pairs: &[(&str, &str)]) -> bool {
        is_worn(|key| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_owned())
        })
    }

    #[test]
    fn headphones_and_headsets_are_worn_by_form_factor_or_icon() {
        assert!(worn(&[("device.form-factor", "headset")]));
        assert!(worn(&[("device.form-factor", "headphone")]));
        assert!(worn(&[("device.icon_name", "audio-headphones")]));
        assert!(worn(&[("device.icon-name", "audio-headset")]));
    }

    #[test]
    fn speakers_displays_and_unknowns_are_not() {
        assert!(!worn(&[("device.form-factor", "speaker")]));
        assert!(!worn(&[("device.form-factor", "portable")]));
        assert!(!worn(&[("device.icon_name", "video-display")]));
        assert!(!worn(&[("device.icon-name", "audio-card-analog")]));
        assert!(!worn(&[]));
    }

    #[test]
    fn the_default_sink_is_named_in_the_metadata_value() {
        assert_eq!(
            sink_name(r#"{"name":"alsa_output.pci-0000_c1_00.6.HiFi__Headphones__sink"}"#)
                .as_deref(),
            Some("alsa_output.pci-0000_c1_00.6.HiFi__Headphones__sink")
        );
        assert_eq!(sink_name("{}"), None);
    }

    /// Properties of the sink nodes `pw-dump` shows on real machines.
    #[test]
    fn a_sandboxed_client_that_sees_only_names_is_never_sure() {
        assert!(!worn(&[
            (
                "node.name",
                "alsa_output.pci-0000_c1_00.6.HiFi__Headphones__sink"
            ),
            ("media.class", "Audio/Sink"),
            ("object.serial", "85"),
        ]));
    }

    #[test]
    fn real_sinks_from_pw_dump() {
        let headphones = [
            ("device.api", "alsa"),
            ("device.icon-name", "audio-card-analog"),
            ("device.icon_name", "audio-headphones"),
            ("device.profile.name", "HiFi: Headphones: sink"),
            ("media.class", "Audio/Sink"),
        ];
        let hdmi = [
            ("device.api", "alsa"),
            ("device.icon-name", "audio-card-analog"),
            ("device.icon_name", "video-display"),
            ("device.profile.name", "HiFi: HDMI3: sink"),
        ];
        let chug_hdmi = [
            ("device.api", "alsa"),
            ("device.profile.name", "hdmi-stereo"),
            ("media.class", "Audio/Sink"),
        ];
        assert!(worn(&headphones));
        assert!(!worn(&hdmi));
        assert!(!worn(&chug_hdmi));
    }

    /// `pw-dump` of the laptop's sinks and sound devices, headphones plugged in.
    #[test]
    fn the_laptops_headphones_are_worn_and_its_hdmi_is_not() {
        let dump: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../tests/data/pw-dump-laptop-sinks.json")).unwrap();
        let text = |o: &serde_json::Value, key: &str| o["props"][key].as_str().map(str::to_owned);
        let mut verdicts = Vec::new();
        for node in dump.iter().filter(|o| o["type"] == "Node") {
            let device = dump
                .iter()
                .find(|o| o["type"] == "Device" && o["id"] == node["props"]["device.id"]);
            let verdict =
                is_worn(|key| text(node, key).or_else(|| device.and_then(|d| text(d, key))));
            verdicts.push((text(node, "node.name").unwrap(), verdict));
        }
        assert_eq!(verdicts.len(), 5);
        for (name, worn) in verdicts {
            assert_eq!(worn, name.contains("Headphones"), "{name}");
        }
    }
}
