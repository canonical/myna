//! The engines a speech model offers, as the daemon publishes them for
//! Settings: which, what each costs in memory, and what is free.
//!
//! Only a model that offers more than one engine is published at all, so
//! its absence is what keeps "Runs on" out of every other setup.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use myna_core::capabilities::{Capabilities, PairMemory, engines_offered, pair_for_engine};

/// One backend provider's engines.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelEngines {
    pub provider: String,
    /// The model ids the server lists, the provider's own choice first.
    pub models: Vec<String>,
    #[serde(default)]
    pub memory: BTreeMap<String, PairMemory>,
    /// `ram` and `vram` free now, in bytes.
    #[serde(default)]
    pub free: BTreeMap<String, u64>,
}

/// What a copy needs that the machine does not have free.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Short {
    pub ram: bool,
    pub vram: bool,
}

impl ModelEngines {
    /// `provider`'s engines from its capabilities, or none when it offers no
    /// choice.
    pub fn from_capabilities(provider: &str, caps: &Capabilities) -> Option<Self> {
        (engines_offered(&caps.models).len() > 1).then(|| Self {
            provider: provider.to_owned(),
            models: caps.models.clone(),
            memory: caps.memory.clone().unwrap_or_default(),
            free: caps.memory_free.clone().unwrap_or_default(),
        })
    }

    /// `cpu` and `gpu`, the provider's own choice first.
    pub fn engines(&self) -> Vec<String> {
        engines_offered(&self.models)
    }

    /// The engine a setup runs on: the one it chose when offered, else the
    /// provider's own.
    pub fn effective(&self, chosen: Option<&str>) -> Option<String> {
        let engines = self.engines();
        chosen
            .filter(|c| engines.iter().any(|e| e == c))
            .map(str::to_owned)
            .or_else(|| engines.into_iter().next())
    }

    pub fn cost(&self, engine: &str) -> Option<PairMemory> {
        self.memory
            .get(pair_for_engine(&self.models, engine)?)
            .copied()
    }

    /// What `engine`'s copy would lack: nothing for one already loaded, one
    /// nobody measured, or a figure the host cannot report.
    pub fn short_of(&self, engine: &str) -> Short {
        let Some(cost) = self.cost(engine).filter(|c| !c.loaded) else {
            return Short::default();
        };
        let lacks = |need: u64, key: &str| self.free.get(key).is_some_and(|free| need > *free);
        Short {
            ram: lacks(cost.ram, "ram"),
            vram: cost.vram > 0 && lacks(cost.vram, "vram"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1 << 30;

    fn parakeet() -> ModelEngines {
        ModelEngines {
            provider: "myna-parakeet".into(),
            models: vec!["p@gpu".into(), "p@cpu".into()],
            memory: [
                (
                    "p@gpu".to_owned(),
                    PairMemory {
                        ram: GB,
                        vram: 3 * GB,
                        loaded: false,
                    },
                ),
                (
                    "p@cpu".to_owned(),
                    PairMemory {
                        ram: 2 * GB,
                        vram: 0,
                        loaded: true,
                    },
                ),
            ]
            .into(),
            free: [("ram".to_owned(), 8 * GB), ("vram".to_owned(), 2 * GB)].into(),
        }
    }

    #[test]
    fn only_a_model_with_a_choice_is_published() {
        let one = Capabilities {
            models: vec!["whisper-model-base".into()],
            ..Default::default()
        };
        assert_eq!(ModelEngines::from_capabilities("myna-whisper", &one), None);
        let two = Capabilities {
            models: vec!["w@gpu".into(), "w@cpu".into()],
            ..Default::default()
        };
        let engines = ModelEngines::from_capabilities("myna-whisper", &two).unwrap();
        assert_eq!(engines.engines(), ["gpu", "cpu"]);
    }

    #[test]
    fn an_unchosen_or_unoffered_engine_is_the_providers_own() {
        let engines = parakeet();
        assert_eq!(engines.effective(None).as_deref(), Some("gpu"));
        assert_eq!(engines.effective(Some("cpu")).as_deref(), Some("cpu"));
        assert_eq!(engines.effective(Some("tpu")).as_deref(), Some("gpu"));
    }

    #[test]
    fn a_copy_that_does_not_fit_says_what_it_lacks() {
        let engines = parakeet();
        assert_eq!(
            engines.short_of("gpu"),
            Short {
                ram: false,
                vram: true
            }
        );
    }

    #[test]
    fn a_loaded_copy_or_an_unknown_figure_lacks_nothing() {
        let mut engines = parakeet();
        assert_eq!(engines.short_of("cpu"), Short::default());
        engines.free.remove("vram");
        assert_eq!(engines.short_of("gpu"), Short::default());
        engines.memory.clear();
        assert_eq!(engines.short_of("gpu"), Short::default());
    }

    #[test]
    fn exactly_what_is_free_is_not_short_and_one_engine_is_no_choice() {
        let mut engines = parakeet();
        engines.free.insert("vram".into(), 3 * GB);
        assert_eq!(engines.short_of("gpu"), Short::default());
        engines.memory.get_mut("p@gpu").unwrap().ram = 8 * GB;
        assert_eq!(engines.short_of("gpu"), Short::default());
        let one = Capabilities {
            models: vec!["w@gpu".into()],
            ..Default::default()
        };
        assert_eq!(ModelEngines::from_capabilities("myna-whisper", &one), None);
    }
}
