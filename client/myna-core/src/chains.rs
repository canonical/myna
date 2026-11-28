//! Saved processing chains, and the one in use.
//!
//! A chain is a name and an ordered list of steps; a step is a task and its
//! parameters (`to` for a translation's target). Stored as two keys that
//! [`Processing::write`] sets in one apply, so a watcher on `change-event`
//! wakes once per change. A chain's id never changes, so renaming it keeps
//! the active pointer.

use std::collections::BTreeMap;

use gio::glib::{self, prelude::ObjectExt, value::ToValue, variant::ToVariant};
use gio::prelude::SettingsExt;

pub const KEY_CHAINS: &str = "chains";
pub const KEY_ACTIVE_CHAIN: &str = "active-chain";

/// The processing keys; no generic settings row shows them.
pub const KEYS: [&str; 3] = [
    KEY_CHAINS,
    KEY_ACTIVE_CHAIN,
    crate::history::KEY_PROCESSING_HISTORY,
];

/// The stored shape: `a(ssa(sba{ss}))`.
type Raw = Vec<(
    String,
    String,
    Vec<(String, bool, BTreeMap<String, String>)>,
)>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChainStep {
    pub task: String,
    pub on: bool,
    pub params: BTreeMap<String, String>,
}

impl ChainStep {
    pub fn new(task: &str) -> Self {
        Self {
            task: task.to_owned(),
            on: true,
            params: BTreeMap::new(),
        }
    }

    pub fn with(mut self, param: &str, value: &str) -> Self {
        self.params.insert(param.to_owned(), value.to_owned());
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chain {
    pub id: String,
    pub name: String,
    pub steps: Vec<ChainStep>,
}

/// The saved chains and the one in use; by default none of either.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Processing {
    pub chains: Vec<Chain>,
    /// As stored; [`Processing::active`] reads a dangling id as none.
    pub active: Option<String>,
}

impl Processing {
    pub fn chain(&self, id: &str) -> Option<&Chain> {
        self.chains.iter().find(|chain| chain.id == id)
    }

    pub fn active(&self) -> Option<&Chain> {
        self.chain(self.active.as_deref()?)
    }

    /// Make `id` the chain in use, or none. False for an id no chain has.
    pub fn activate(&mut self, id: Option<&str>) -> bool {
        if id.is_some_and(|id| self.chain(id).is_none()) {
            return false;
        }
        self.active = id.map(str::to_owned);
        true
    }

    /// Read both keys; one the installed schema lacks reads as empty.
    pub fn read(settings: &gio::Settings) -> Self {
        let has = |key| {
            settings
                .settings_schema()
                .is_some_and(|schema| schema.has_key(key))
        };
        let chains = has(KEY_CHAINS)
            .then(|| settings.value(KEY_CHAINS).get::<Raw>())
            .flatten()
            .unwrap_or_default()
            .into_iter()
            .map(|(id, name, steps)| Chain {
                id,
                name,
                steps: steps
                    .into_iter()
                    .map(|(task, on, params)| ChainStep { task, on, params })
                    .collect(),
            })
            .collect();
        let active = has(KEY_ACTIVE_CHAIN)
            .then(|| settings.string(KEY_ACTIVE_CHAIN).to_string())
            .filter(|id| !id.is_empty());
        Self { chains, active }
    }

    /// Write both keys in one apply: watchers see one event, and no reader
    /// sees half of it.
    pub fn write(&self, settings: &gio::Settings) -> Result<(), glib::BoolError> {
        let raw: Raw = self
            .chains
            .iter()
            .map(|chain| {
                let steps = chain.steps.iter();
                let steps = steps.map(|s| (s.task.clone(), s.on, s.params.clone()));
                (chain.id.clone(), chain.name.clone(), steps.collect())
            })
            .collect();
        // Delay mode never ends on an object, so a throwaway one over the
        // same backend takes the batch.
        let schema = settings
            .settings_schema()
            .ok_or_else(|| glib::bool_error!("no schema"))?;
        let backend = settings.property::<gio::SettingsBackend>("backend");
        let path = settings.property::<String>("path");
        let batch = gio::Settings::new_full(&schema, Some(&backend), Some(&path));
        batch.delay();
        batch.set_value(KEY_CHAINS, &raw.to_variant())?;
        batch.set_string(KEY_ACTIVE_CHAIN, self.active.as_deref().unwrap_or_default())?;
        batch.apply();
        Ok(())
    }
}

/// Make `id` (or none) the active chain in `settings`; refused for an id no
/// saved chain has.
pub fn activate_in(settings: &gio::Settings, id: Option<&str>) -> Result<(), String> {
    let mut processing = Processing::read(settings);
    if !processing.activate(id) {
        return Err(format!("no chain {}", id.unwrap_or_default()));
    }
    processing.write(settings).map_err(|e| e.to_string())?;
    gio::Settings::sync();
    Ok(())
}

/// Call `callback` once per `change-event` of `settings`: one per batch of
/// keys written together, where `changed` fires once per key. gio-rs does
/// not bind the signal.
pub fn on_change_event(
    settings: &gio::Settings,
    callback: impl Fn(&gio::Settings) + 'static,
) -> glib::SignalHandlerId {
    settings.connect_local("change-event", false, move |args| {
        if let Some(Ok(settings)) = args.first().map(|value| value.get::<gio::Settings>()) {
            callback(&settings);
        }
        // Not handled: `changed` still fires for each key.
        Some(false.to_value())
    })
}
