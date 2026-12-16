//! GSettings/GIO helpers for reading, writing, and watching processing graphs.

use gio::glib::{self, prelude::ObjectExt, value::ToValue};
use gio::prelude::SettingsExt;
use myna_graphs::graphs::{
    DEFAULT_PRESET, Graphs, KEY_ACTIVE_DICTATION_GRAPH, KEY_CAPTIONS_ANNOUNCE,
    KEY_ENABLED_CAPTIONS, KEY_GRAPHS, KEY_SPEECH_MODEL,
};

/// The processing keys; no generic settings row shows them.
pub const KEYS: [&str; 12] = [
    KEY_GRAPHS,
    KEY_ACTIVE_DICTATION_GRAPH,
    KEY_ENABLED_CAPTIONS,
    KEY_CAPTIONS_ANNOUNCE,
    crate::captions_look::KEY_FONT,
    crate::captions_look::KEY_OPACITY,
    crate::captions_look::KEY_TINT,
    crate::captions_look::KEY_FADE,
    KEY_SPEECH_MODEL,
    crate::history::KEY_PROCESSING_HISTORY,
    crate::history::KEY_KEEP,
    crate::history::KEY_KEEP_UNIT,
];

/// Read both keys. A schema without them reads as no graphs; an unset
/// `graphs` as the ready-made setups, and an unset active id as Nothing
/// while those stand in.
pub fn read(settings: &gio::Settings) -> Graphs {
    let has = |key| {
        settings
            .settings_schema()
            .is_some_and(|schema| schema.has_key(key))
    };
    if !has(KEY_GRAPHS) {
        return Graphs::default();
    }
    let stored = Graphs::parse(&settings.string(KEY_GRAPHS));
    let active = has(KEY_ACTIVE_DICTATION_GRAPH)
        .then(|| settings.string(KEY_ACTIVE_DICTATION_GRAPH).to_string())
        .filter(|id| !id.is_empty());
    match stored {
        Some(graphs) => Graphs { graphs, active },
        None => Graphs {
            active: active.or_else(|| Some(DEFAULT_PRESET.to_owned())),
            ..Graphs::shipped()
        },
    }
}

/// Write both keys in one apply: watchers see one event, and no reader
/// sees half of it.
pub fn write(graphs: &Graphs, settings: &gio::Settings) -> Result<(), glib::BoolError> {
    // Delay mode never ends on an object, so a throwaway one over the
    // same backend takes the batch.
    let schema = settings
        .settings_schema()
        .ok_or_else(|| glib::bool_error!("no schema"))?;
    let backend = settings.property::<gio::SettingsBackend>("backend");
    let path = settings.property::<String>("path");
    let batch = gio::Settings::new_full(&schema, Some(&backend), Some(&path));
    batch.delay();
    batch.set_string(KEY_GRAPHS, &graphs.to_json())?;
    batch.set_string(
        KEY_ACTIVE_DICTATION_GRAPH,
        graphs.active.as_deref().unwrap_or_default(),
    )?;
    batch.apply();
    Ok(())
}

/// Make `id` (or none) the active dictation graph in `settings`; refused for
/// an id no dictation graph has. Writes only the active key while the
/// graphs are stored, so it never races a writer of the list.
pub fn activate_in(settings: &gio::Settings, id: Option<&str>) -> Result<(), String> {
    let mut processing = read(settings);
    if !processing.activate(id) {
        return Err(format!("no graph {}", id.unwrap_or_default()));
    }
    if Graphs::parse(&settings.string(KEY_GRAPHS)).is_some() {
        settings
            .set_string(KEY_ACTIVE_DICTATION_GRAPH, id.unwrap_or_default())
            .map_err(|e| e.to_string())?;
    } else {
        write(&processing, settings).map_err(|e| e.to_string())?;
    }
    gio::Settings::sync();
    Ok(())
}

/// Myna's model in `settings`: what a graph naming none runs on. None when
/// unset, or under a schema older than the key.
pub fn speech_model_in(settings: &gio::Settings) -> Option<String> {
    settings
        .settings_schema()
        .is_some_and(|schema| schema.has_key(KEY_SPEECH_MODEL))
        .then(|| settings.string(KEY_SPEECH_MODEL).to_string())
        .filter(|snap| !snap.is_empty())
}

/// Make `snap` Myna's model in `settings`.
pub fn set_speech_model_in(settings: &gio::Settings, snap: &str) -> Result<(), String> {
    settings
        .set_string(KEY_SPEECH_MODEL, snap)
        .map_err(|e| e.to_string())?;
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
        if let Some(Ok(settings)) = args.first().map(glib::Value::get::<gio::Settings>) {
            callback(&settings);
        }
        // Not handled: `changed` still fires for each key.
        Some(false.to_value())
    })
}
