//! GSettings/GIO helpers for reading, writing, and watching processing graphs.

use gio::glib::{self, prelude::ObjectExt, value::ToValue};
use gio::prelude::{SettingsExt, SettingsExtManual};
use myna_graphs::graph_store::{self, ReadOutcome, StoredGraph};
use myna_graphs::graphs::{
    DEFAULT_PRESET, Graphs, KEY_ACTIVE_DICTATION_GRAPH, KEY_ENABLED_CAPTIONS, KEY_GRAPHS,
    KEY_SPEECH_MODEL,
};

/// The processing keys; no generic settings row shows them.
pub const KEYS: [&str; 14] = [
    KEY_GRAPHS,
    KEY_ACTIVE_DICTATION_GRAPH,
    KEY_ENABLED_CAPTIONS,
    crate::captions_look::KEY_FONT,
    crate::captions_look::KEY_OPACITY,
    crate::captions_look::KEY_TINT,
    crate::captions_look::KEY_FADE,
    crate::captions_audio::KEY_SAVE,
    crate::captions_scrollback::KEY,
    crate::captions_audio::KEY_FOLDER,
    KEY_SPEECH_MODEL,
    crate::history::KEY_PROCESSING_HISTORY,
    crate::history::KEY_KEEP,
    crate::history::KEY_KEEP_UNIT,
];

/// Read through the pure migration chain without changing storage. Unset or
/// invalid documents use the ready-made setups; newer documents are opaque
/// and read as no setups, even when the active id is set. A setup of a shape
/// this Myna cannot show is left out, and [`write`] keeps it.
pub fn read(settings: &gio::Settings) -> Graphs {
    let has = |key| {
        settings
            .settings_schema()
            .is_some_and(|schema| schema.has_key(key))
    };
    if !has(KEY_GRAPHS) {
        return Graphs::default();
    }
    let stored = graph_store::parse(&settings.string(KEY_GRAPHS));
    let active = has(KEY_ACTIVE_DICTATION_GRAPH)
        .then(|| settings.string(KEY_ACTIVE_DICTATION_GRAPH).to_string())
        .filter(|id| !id.is_empty());
    match stored {
        ReadOutcome::Current(graphs) => Graphs {
            graphs: graphs.iter().filter_map(StoredGraph::to_graph).collect(),
            active,
        },
        ReadOutcome::Newer { .. } => Graphs::default(),
        ReadOutcome::Unset | ReadOutcome::Invalid => Graphs {
            active: active.or_else(|| Some(DEFAULT_PRESET.to_owned())),
            ..Graphs::shipped()
        },
    }
}

/// The ids of the stored setups [`read`] leaves out for a shape this Myna
/// cannot show: [`write`] keeps them, and so must whatever acts on the setups
/// read, such as their desktop shortcuts.
pub fn unshown(settings: &gio::Settings) -> Vec<String> {
    if !settings
        .settings_schema()
        .is_some_and(|s| s.has_key(KEY_GRAPHS))
    {
        return Vec::new();
    }
    match graph_store::parse(&settings.string(KEY_GRAPHS)) {
        ReadOutcome::Current(graphs) => graphs
            .into_iter()
            .filter(|graph| graph.to_graph().is_none())
            .map(|graph| graph.id)
            .collect(),
        ReadOutcome::Unset | ReadOutcome::Invalid | ReadOutcome::Newer { .. } => Vec::new(),
    }
}

/// The version of an opaque document written by a newer Myna, if present.
pub fn newer_version(settings: &gio::Settings) -> Option<u32> {
    if !settings
        .settings_schema()
        .is_some_and(|s| s.has_key(KEY_GRAPHS))
    {
        return None;
    }
    match graph_store::parse(&settings.string(KEY_GRAPHS)) {
        ReadOutcome::Newer { version } => Some(version),
        ReadOutcome::Unset | ReadOutcome::Invalid | ReadOutcome::Current(_) => None,
    }
}

/// Write both keys in one apply: watchers see one event, and no reader
/// sees half of it. Stored setups that [`read`] leaves out stay, after the
/// others, unless one of `graphs` has their id.
pub fn write(graphs: &Graphs, settings: &gio::Settings) -> Result<(), glib::BoolError> {
    if newer_version(settings).is_some() {
        return Err(glib::bool_error!("setups come from a newer Myna"));
    }
    // Delay mode never ends on an object, so a throwaway one over the
    // same backend takes the batch.
    let schema = settings
        .settings_schema()
        .ok_or_else(|| glib::bool_error!("no schema"))?;
    let backend = settings.property::<gio::SettingsBackend>("backend");
    let path = settings.property::<String>("path");
    let batch = gio::Settings::new_full(&schema, Some(&backend), Some(&path));
    batch.delay();
    let mut stored = graphs
        .graphs
        .iter()
        .map(StoredGraph::from_graph)
        .collect::<Vec<_>>();
    if let ReadOutcome::Current(before) = graph_store::parse(&settings.string(KEY_GRAPHS)) {
        stored.extend(before.into_iter().filter(|graph| {
            graph.to_graph().is_none() && graphs.graphs.iter().all(|g| g.id != graph.id)
        }));
    }
    batch.set_string(KEY_GRAPHS, &graph_store::to_json(&stored))?;
    batch.set_string(
        KEY_ACTIVE_DICTATION_GRAPH,
        graphs.active.as_deref().unwrap_or_default(),
    )?;
    batch.apply();
    Ok(())
}

/// Make `id` (or none) the active dictation graph in `settings`; refused for
/// an id no dictation graph has. Writes only the active key while the
/// current v2 graphs are stored. A v1 document is migrated on activation.
pub fn activate_in(settings: &gio::Settings, id: Option<&str>) -> Result<(), String> {
    if newer_version(settings).is_some() {
        return Err("setups come from a newer Myna".to_owned());
    }
    let mut processing = read(settings);
    if !processing.activate(id) {
        return Err(format!("no graph {}", id.unwrap_or_default()));
    }
    let json = settings.string(KEY_GRAPHS);
    let is_current = matches!(graph_store::parse(&json), ReadOutcome::Current(_))
        && serde_json::from_str::<serde_json::Value>(&json)
            .ok()
            .and_then(|document| document.get("version").and_then(serde_json::Value::as_u64))
            == Some(u64::from(graph_store::CURRENT_VERSION));
    if is_current {
        settings
            .set_string(KEY_ACTIVE_DICTATION_GRAPH, id.unwrap_or_default())
            .map_err(|e| e.to_string())?;
    } else {
        write(&processing, settings).map_err(|e| e.to_string())?;
    }
    gio::Settings::sync();
    Ok(())
}

/// Unlist the captions setup `id` from the switched-on ones in `settings`,
/// touching no other; the switch Settings shows. Already off is fine.
pub fn turn_off_captions_in(settings: &gio::Settings, id: &str) -> Result<(), String> {
    let now = settings.strv(KEY_ENABLED_CAPTIONS);
    let next: Vec<&str> = now
        .iter()
        .map(glib::GStringPtr::as_str)
        .filter(|s| *s != id)
        .collect();
    if next.len() == now.len() {
        return Ok(());
    }
    settings
        .set_strv(KEY_ENABLED_CAPTIONS, next.as_slice())
        .map_err(|e| e.to_string())?;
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
