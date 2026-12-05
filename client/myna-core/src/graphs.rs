//! The processing graphs, and the dictation graph in use.
//!
//! A graph is source -> speech model -> steps -> outputs. Only the
//! dictation kind runs today; the shape holds captions and file import so
//! they need no schema change. Stored as a versioned JSON string in
//! `graphs`, plus `active-dictation-graph` on its own, so switching the
//! active graph never rewrites the list another writer may be saving.
//! [`Graphs::write`] sets both in one apply, so a watcher on
//! `change-event` wakes once per change. A graph's id never changes, so
//! renaming it keeps the active pointer.
//!
//! With `graphs` unset, the ready-made setups ([`presets`]) stand in, with
//! Just my words active until the user picks another: an upgrade keeps
//! typing what was said, as before setups existed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gio::glib::{self, prelude::ObjectExt, value::ToValue};
use gio::prelude::SettingsExt;
use serde::{Deserialize, Serialize};

pub const KEY_GRAPHS: &str = "graphs";
pub const KEY_ACTIVE_DICTATION_GRAPH: &str = "active-dictation-graph";
/// The ids of the captions graphs switched on. Captions listen without a
/// press, so none runs until its id is here; unset means none.
pub const KEY_ENABLED_CAPTIONS: &str = "enabled-caption-graphs";
/// Whether the shell draws the captions of the setups that are on.
pub const KEY_CAPTIONS_SHOWN: &str = "captions-shown";
/// Whether the finished sentences of the captions are read to a screen reader.
pub const KEY_CAPTIONS_ANNOUNCE: &str = "captions-announce";
/// The snap of the speech model a graph naming none of its own runs on.
/// Several models may be connected; empty means the only one connected.
pub const KEY_SPEECH_MODEL: &str = "speech-model";

/// The processing keys; no generic settings row shows them.
pub const KEYS: [&str; 13] = [
    KEY_GRAPHS,
    KEY_ACTIVE_DICTATION_GRAPH,
    KEY_ENABLED_CAPTIONS,
    KEY_CAPTIONS_SHOWN,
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

/// The stored document's version; a newer one reads as unset.
pub const VERSION: u32 = 1;

/// The ready-made setup active when the user has picked none.
pub const DEFAULT_PRESET: &str = "just-my-words";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphStep {
    pub task: String,
    #[serde(default = "yes")]
    pub on: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, String>,
}

fn yes() -> bool {
    true
}

impl GraphStep {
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    #[default]
    Dictation,
    Captions,
    File,
}

/// Where a graph's audio comes from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Source {
    #[default]
    DefaultMic,
    Mic {
        node: String,
    },
    /// An application's output, followed across its streams.
    App {
        name: String,
    },
    /// An output device's monitor.
    Output {
        sink: String,
    },
    /// The file the user chose (file kind only).
    File,
}

/// What starts a graph listening. None stored means its kind's own: the
/// dictation shortcut, captions while switched on, a file when opened.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Trigger {
    /// A shortcut: `keys` as a GTK accelerator such as `<Super>k`, or none
    /// for the dictation shortcut.
    Shortcut {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        keys: Option<String>,
    },
    /// Whenever the graph is switched on.
    WhileOn,
}

/// The speech model: a backend snap, or none for whichever is connected.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Model {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snap: Option<String>,
    /// `"cpu"` or `"gpu"`: where the setup runs a model that offers both.
    /// None is the snap's own choice, and is stored as nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
}

/// The one folder file outputs write into, under the real home: the
/// daemon's `dictations` plug names the same path.
pub const OUTPUT_DIR: &str = "Documents/Myna";

/// The file name a new file output starts with.
pub const DEFAULT_OUTPUT_FILE: &str = "dictations.txt";

/// A file output's stored value as a name inside [`OUTPUT_DIR`]: trimmed,
/// and none when it is empty, hidden, or names a place rather than a file.
pub fn output_file_name(stored: &str) -> Option<&str> {
    let name = stored.trim();
    let bad = name.is_empty()
        || name.starts_with('.')
        || name.len() > 255
        || name
            .chars()
            .any(|c| c == '/' || c == '\\' || c.is_control());
    (!bad).then_some(name)
}

/// A file the user picked, as an output: `path` is shown, `grant` opened.
pub fn picked_file(path: &Path, grant: &Path) -> Sink {
    Sink::File {
        path: path.to_string_lossy().into_owned(),
        grant: Some(grant.to_string_lossy().into_owned()),
    }
}

/// Where a file output stored as `stored` writes, under `home`.
pub fn output_file_path(home: &Path, stored: &str) -> Option<PathBuf> {
    Some(home.join(OUTPUT_DIR).join(output_file_name(stored)?))
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Sink {
    /// Type into the focused field.
    #[default]
    Type,
    Captions,
    Clipboard,
    /// A bare name is a file in [`OUTPUT_DIR`] (the text file a file setup
    /// falls back to). An absolute path is a file the user picked: `grant`
    /// is where the sandboxed daemon opens it, through the document portal.
    File {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        grant: Option<String>,
    },
    Speak,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Output {
    pub sink: Sink,
    /// Steps that run only for this output, after the graph's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<GraphStep>,
}

fn typing() -> Vec<Output> {
    vec![Output::default()]
}

/// A processing graph: a source, a speech model, steps and outputs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Graph {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub kind: Kind,
    /// The ready-made setup this graph came from; none for the user's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// What starts it; none for its kind's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<Trigger>,
    #[serde(default)]
    pub source: Source,
    #[serde(default)]
    pub model: Model,
    /// The language the graph assumes; empty for the dictation language.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub language: String,
    #[serde(default)]
    pub steps: Vec<GraphStep>,
    #[serde(default = "typing")]
    pub outputs: Vec<Output>,
}

impl Graph {
    /// A dictation graph of the user's own, typing into the focused field.
    pub fn new(id: &str, name: &str, steps: Vec<GraphStep>) -> Self {
        Self {
            id: id.to_owned(),
            name: name.to_owned(),
            kind: Kind::Dictation,
            preset: None,
            trigger: None,
            source: Source::DefaultMic,
            model: Model::default(),
            language: String::new(),
            steps,
            outputs: typing(),
        }
    }

    /// The ready-made setup this graph came from, as shipped.
    pub fn origin(&self) -> Option<Graph> {
        let preset = self.preset.as_deref()?;
        presets()
            .into_iter()
            .chain(caption_presets())
            .find(|p| p.preset.as_deref() == Some(preset))
    }

    /// Whether this ready-made setup was changed since it shipped. Neither
    /// the name (a shipped name is translated when shown) nor a step's
    /// parameters count: picking the language a setup writes is using it,
    /// not changing it.
    pub fn modified(&self) -> bool {
        let shape = |graph: &Graph| -> Vec<(String, bool)> {
            graph.steps.iter().map(|s| (s.task.clone(), s.on)).collect()
        };
        self.origin().is_some_and(|origin| {
            (
                shape(&origin),
                &origin.outputs,
                &origin.trigger,
                same_source(&origin.source, &self.source),
                origin.kind == Kind::Captions || origin.model == self.model,
            ) != (shape(self), &self.outputs, &self.trigger, true, true)
        })
    }

    /// Put a ready-made setup back as shipped, keeping its id.
    pub fn reset(&mut self) {
        if let Some(origin) = self.origin() {
            *self = Graph {
                id: self.id.clone(),
                ..origin
            };
        }
    }
}

/// Whether `now` is the source a ready-made setup shipped with: a
/// shipped output with no name stands for whichever output the computer
/// has, so any output matches it.
fn same_source(shipped: &Source, now: &Source) -> bool {
    match (shipped, now) {
        (Source::Output { sink }, Source::Output { .. }) if sink.is_empty() => true,
        _ => shipped == now,
    }
}

/// The ready-made setups of `kind`, as shipped.
pub fn ready_made(kind: Kind) -> Vec<Graph> {
    match kind {
        Kind::Dictation => presets(),
        Kind::Captions => caption_presets(),
        Kind::File => Vec::new(),
    }
}

/// The ready-made captions setups. Not stored until the person adds one,
/// and never switched on: captions listen as soon as they are on. An
/// output with no name is the computer's own, which the page fills in
/// with the one it finds.
pub fn caption_presets() -> Vec<Graph> {
    let caption = |id: &str, name: &str, source| Graph {
        kind: Kind::Captions,
        source,
        outputs: vec![Output {
            sink: Sink::Captions,
            steps: Vec::new(),
        }],
        preset: Some(id.to_owned()),
        ..Graph::new(id, name, vec![])
    };
    vec![
        caption(
            "captions-call",
            "Caption a video or call",
            Source::App {
                name: "Firefox".to_owned(),
            },
        ),
        caption(
            "captions-everything",
            "Caption everything you hear",
            Source::Output {
                sink: String::new(),
            },
        ),
    ]
}

/// The ready-made dictation setups, as shipped. Their names are English
/// msgids, translated where shown; their ids are their preset names, so a
/// fresh install's active pointer is stable.
pub fn presets() -> Vec<Graph> {
    let preset = |id: &str, name: &str, steps| Graph {
        preset: Some(id.to_owned()),
        ..Graph::new(id, name, steps)
    };
    vec![
        preset(DEFAULT_PRESET, "Nothing", vec![]),
        preset(
            "clean-and-tidy",
            "Clean and tidy",
            vec![
                GraphStep::new("text.cleanup"),
                GraphStep::new("text.numbers"),
                GraphStep::new("text.punctuation"),
            ],
        ),
        preset(
            "another-language",
            "Translate",
            vec![GraphStep::new("text.translate").with("to", "es")],
        ),
        Graph {
            outputs: vec![
                Output::default(),
                Output {
                    sink: Sink::Speak,
                    steps: vec![GraphStep::new("text.translate").with("to", "es")],
                },
            ],
            ..preset("interpreter", "Interpreter", vec![])
        },
    ]
}

#[derive(Serialize, Deserialize)]
struct Document {
    version: u32,
    graphs: Vec<Graph>,
}

/// The model snap a graph runs on: its own, else Myna's (`default`), else
/// none, which is the only model connected.
pub fn model_snap(own: Option<String>, default: Option<String>) -> Option<String> {
    own.or(default)
}

/// The saved graphs and the dictation graph in use.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Graphs {
    pub graphs: Vec<Graph>,
    /// As stored; [`Graphs::active`] reads a dangling id as none.
    pub active: Option<String>,
}

impl Graphs {
    /// The ready-made setups, Just my words active: what an install that
    /// never saved a graph runs.
    pub fn shipped() -> Self {
        Self {
            graphs: presets(),
            active: Some(DEFAULT_PRESET.to_owned()),
        }
    }

    pub fn graph(&self, id: &str) -> Option<&Graph> {
        self.graphs.iter().find(|graph| graph.id == id)
    }

    pub fn graph_mut(&mut self, id: &str) -> Option<&mut Graph> {
        self.graphs.iter_mut().find(|graph| graph.id == id)
    }

    /// The dictation graph in use.
    pub fn active(&self) -> Option<&Graph> {
        self.graph(self.active.as_deref()?)
            .filter(|graph| graph.kind == Kind::Dictation)
    }

    /// The graph a press runs: dictation graph `requested` (a setup's own
    /// keys named it), else the one in use. An unknown or non-dictation id
    /// falls back to the one in use.
    pub fn for_press(&self, requested: Option<&str>) -> Option<&Graph> {
        requested
            .and_then(|id| self.graph(id))
            .filter(|graph| graph.kind == Kind::Dictation)
            .or_else(|| self.active())
    }

    /// Make `id` the dictation graph in use, or none. False for an id no
    /// dictation graph has.
    pub fn activate(&mut self, id: Option<&str>) -> bool {
        if id.is_some_and(|id| self.graph(id).is_none_or(|c| c.kind != Kind::Dictation)) {
            return false;
        }
        self.active = id.map(str::to_owned);
        true
    }

    /// Stop using `id` for dictation: one dictation graph is always in use,
    /// so Nothing takes over. False when `id` is not the one in use, is
    /// Nothing itself, or Nothing is gone.
    pub fn deactivate(&mut self, id: &str) -> bool {
        if self.active.as_deref() != Some(id) || id == DEFAULT_PRESET {
            return false;
        }
        self.activate(Some(DEFAULT_PRESET))
    }

    /// Before deleting `id`: when it is in use, Nothing takes over, or else
    /// the first other dictation graph, or none is left in use.
    pub fn hand_over(&mut self, id: &str) {
        if self.active.as_deref() != Some(id) || self.deactivate(id) {
            return;
        }
        self.active = self
            .graphs
            .iter()
            .find(|c| c.kind == Kind::Dictation && c.id != id)
            .map(|c| c.id.clone());
    }

    /// Parse the stored document; none for empty, unreadable or newer.
    pub fn parse(json: &str) -> Option<Vec<Graph>> {
        let document: Document = serde_json::from_str(json).ok()?;
        (document.version <= VERSION).then_some(document.graphs)
    }

    pub fn to_json(&self) -> String {
        let document = Document {
            version: VERSION,
            graphs: self.graphs.clone(),
        };
        serde_json::to_string(&document).expect("graphs serialize")
    }

    /// Read both keys. A schema without them reads as no graphs; an unset
    /// `graphs` as the ready-made setups, and an unset active id as Nothing
    /// while those stand in.
    pub fn read(settings: &gio::Settings) -> Self {
        let has = |key| {
            settings
                .settings_schema()
                .is_some_and(|schema| schema.has_key(key))
        };
        if !has(KEY_GRAPHS) {
            return Self::default();
        }
        let stored = Self::parse(&settings.string(KEY_GRAPHS));
        let active = has(KEY_ACTIVE_DICTATION_GRAPH)
            .then(|| settings.string(KEY_ACTIVE_DICTATION_GRAPH).to_string())
            .filter(|id| !id.is_empty());
        match stored {
            Some(graphs) => Self { graphs, active },
            None => Self {
                active: active.or_else(|| Some(DEFAULT_PRESET.to_owned())),
                ..Self::shipped()
            },
        }
    }

    /// Write both keys in one apply: watchers see one event, and no reader
    /// sees half of it.
    pub fn write(&self, settings: &gio::Settings) -> Result<(), glib::BoolError> {
        // Delay mode never ends on an object, so a throwaway one over the
        // same backend takes the batch.
        let schema = settings
            .settings_schema()
            .ok_or_else(|| glib::bool_error!("no schema"))?;
        let backend = settings.property::<gio::SettingsBackend>("backend");
        let path = settings.property::<String>("path");
        let batch = gio::Settings::new_full(&schema, Some(&backend), Some(&path));
        batch.delay();
        batch.set_string(KEY_GRAPHS, &self.to_json())?;
        batch.set_string(
            KEY_ACTIVE_DICTATION_GRAPH,
            self.active.as_deref().unwrap_or_default(),
        )?;
        batch.apply();
        Ok(())
    }
}

/// Make `id` (or none) the active dictation graph in `settings`; refused for
/// an id no dictation graph has. Writes only the active key while the
/// graphs are stored, so it never races a writer of the list.
pub fn activate_in(settings: &gio::Settings, id: Option<&str>) -> Result<(), String> {
    let mut processing = Graphs::read(settings);
    if !processing.activate(id) {
        return Err(format!("no graph {}", id.unwrap_or_default()));
    }
    if Graphs::parse(&settings.string(KEY_GRAPHS)).is_some() {
        settings
            .set_string(KEY_ACTIVE_DICTATION_GRAPH, id.unwrap_or_default())
            .map_err(|e| e.to_string())?;
    } else {
        processing.write(settings).map_err(|e| e.to_string())?;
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
        if let Some(Ok(settings)) = args.first().map(|value| value.get::<gio::Settings>()) {
            callback(&settings);
        }
        // Not handled: `changed` still fires for each key.
        Some(false.to_value())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The installed daemon reads the store Settings writes: no stored
    /// source may change meaning or shape.
    #[test]
    fn the_ready_made_captions_setups_listen_to_no_microphone_and_show_captions() {
        let made = caption_presets();
        assert_eq!(
            made.iter().map(|g| g.id.as_str()).collect::<Vec<_>>(),
            ["captions-call", "captions-everything"]
        );
        for graph in &made {
            assert_eq!(graph.kind, Kind::Captions);
            assert!(!matches!(
                graph.source,
                Source::DefaultMic | Source::Mic { .. }
            ));
            assert_eq!(graph.outputs.len(), 1);
            assert_eq!(graph.outputs[0].sink, Sink::Captions);
            assert!(!graph.modified());
            assert_eq!(graph.origin().as_ref(), Some(graph));
        }
        assert_eq!(ready_made(Kind::Captions), made);
        assert_eq!(ready_made(Kind::Dictation), presets());
        assert!(ready_made(Kind::File).is_empty());
    }

    #[test]
    fn captions_presets_stay_out_of_what_an_unset_store_stands_in_with() {
        assert!(Graphs::shipped()
            .graphs
            .iter()
            .all(|g| g.kind == Kind::Dictation));
    }

    #[test]
    fn an_output_preset_is_unchanged_on_whichever_output_it_found() {
        let mut everything = caption_presets().remove(1);
        everything.source = Source::Output {
            sink: "alsa_output.pci".into(),
        };
        assert!(!everything.modified());
        everything.source = Source::App {
            name: "Firefox".into(),
        };
        assert!(everything.modified());
    }

    #[test]
    fn stored_sources_keep_their_serde_shape() {
        let cases = [
            (Source::DefaultMic, r#"{"kind":"default-mic"}"#),
            (
                Source::Mic { node: "n".into() },
                r#"{"kind":"mic","node":"n"}"#,
            ),
            (
                Source::App {
                    name: "Firefox".into(),
                },
                r#"{"kind":"app","name":"Firefox"}"#,
            ),
            (
                Source::Output { sink: "s".into() },
                r#"{"kind":"output","sink":"s"}"#,
            ),
            (Source::File, r#"{"kind":"file"}"#),
        ];
        for (source, json) in cases {
            assert_eq!(serde_json::to_string(&source).unwrap(), json);
            assert_eq!(serde_json::from_str::<Source>(json).unwrap(), source);
        }
    }

    /// A stored document round-trips, and fields left out read as a
    /// dictation graph on the default mic typing into the focused field.
    #[test]
    fn the_interpreter_types_the_words_and_translates_only_what_it_says() {
        let interpreter = presets().remove(3);
        assert_eq!(interpreter.id, "interpreter");
        assert!(interpreter.steps.is_empty());
        assert_eq!(interpreter.outputs[0], Output::default());
        assert_eq!(interpreter.outputs[1].sink, Sink::Speak);
        assert_eq!(interpreter.outputs[1].steps[0].task, "text.translate");
        assert!(!interpreter.modified());
        assert_ne!(Graphs::shipped().active.as_deref(), Some("interpreter"));
    }

    #[test]
    fn a_minimal_graph_reads_with_its_kind_defaults() {
        let graphs = Graphs::parse(
            r#"{"version":1,"graphs":[{"id":"g","name":"Mine","steps":[{"task":"text.numbers"}]}]}"#,
        )
        .unwrap();
        assert_eq!(
            graphs,
            vec![Graph::new(
                "g",
                "Mine",
                vec![GraphStep::new("text.numbers")]
            )]
        );
        let processing = Graphs {
            graphs,
            active: None,
        };
        assert_eq!(
            Graphs::parse(&processing.to_json()).unwrap(),
            processing.graphs
        );
    }

    /// A document from a newer Myna, or garbage, reads as unset rather than
    /// as something half understood.
    #[test]
    fn a_newer_or_broken_document_reads_as_unset() {
        assert_eq!(Graphs::parse(r#"{"version":2,"graphs":[]}"#), None);
        assert_eq!(Graphs::parse("not json"), None);
        assert_eq!(Graphs::parse(""), None);
    }

    /// A setup changed since it shipped says so, and Reset puts it back
    /// under the same id; a graph of the user's own is never modified.
    #[test]
    fn a_ready_made_setup_knows_it_was_changed_and_resets() {
        let mut tidy = presets().remove(1);
        tidy.id = "kept".into();
        assert!(!tidy.modified());
        tidy.steps.pop();
        tidy.name = "Renamed".into();
        assert!(tidy.modified());
        tidy.reset();
        assert!(!tidy.modified());
        assert_eq!(
            (tidy.id.as_str(), tidy.name.as_str()),
            ("kept", "Clean and tidy")
        );
        assert!(!Graph::new("u", "Mine", vec![]).modified());
        let mut spanish = presets().remove(2);
        spanish.steps[0].params.insert("to".into(), "fr".into());
        assert!(!spanish.modified());
        spanish.reset();
        assert_eq!(spanish.steps[0].params["to"], "es");
    }

    /// Only a dictation graph can be the one dictation runs.
    #[test]
    fn only_a_dictation_graph_can_be_active() {
        let mut processing = Graphs::shipped();
        processing.graphs.push(Graph {
            kind: Kind::Captions,
            ..Graph::new("cap", "Captions", vec![])
        });
        assert!(!processing.activate(Some("cap")));
        assert!(processing.activate(Some("just-my-words")));
        processing.active = Some("cap".into());
        assert_eq!(processing.active(), None);
    }

    /// A trigger is stored by kind and read back; unset is left out, and
    /// changing a ready-made setup's trigger is a change.
    #[test]
    fn a_model_without_an_engine_stores_and_reads_as_before() {
        let own = Model {
            snap: Some("myna-whisper".into()),
            engine: None,
        };
        let json = serde_json::to_string(&own).unwrap();
        assert_eq!(json, r#"{"snap":"myna-whisper"}"#);
        assert_eq!(serde_json::from_str::<Model>(&json).unwrap(), own);
        assert_eq!(serde_json::to_string(&Model::default()).unwrap(), "{}");
    }

    #[test]
    fn an_engine_chosen_is_stored_and_old_documents_still_parse() {
        let chosen = Model {
            snap: Some("myna-parakeet".into()),
            engine: Some("gpu".into()),
        };
        let json = serde_json::to_string(&chosen).unwrap();
        assert_eq!(json, r#"{"snap":"myna-parakeet","engine":"gpu"}"#);
        assert_eq!(serde_json::from_str::<Model>(&json).unwrap(), chosen);
        assert_eq!(
            serde_json::from_str::<Model>(r#"{"snap":"myna-whisper"}"#)
                .unwrap()
                .engine,
            None
        );
    }

    #[test]
    fn a_trigger_round_trips_and_marks_a_change() {
        let mut graph = Graph::new("g", "Mine", vec![]);
        graph.trigger = Some(Trigger::Shortcut {
            keys: Some("<Super>k".into()),
        });
        let json = serde_json::to_string(&graph).unwrap();
        assert!(
            json.contains(r#""trigger":{"kind":"shortcut","keys":"<Super>k"}"#),
            "{json}"
        );
        assert_eq!(serde_json::from_str::<Graph>(&json).unwrap(), graph);
        let bare: Graph =
            serde_json::from_str(r#"{"id":"g","name":"M","trigger":{"kind":"shortcut"}}"#).unwrap();
        assert_eq!(bare.trigger, Some(Trigger::Shortcut { keys: None }));
        let plain = serde_json::to_string(&Graph::new("g", "Mine", vec![])).unwrap();
        assert!(!plain.contains("trigger"), "{plain}");
        let mut words = presets().remove(0);
        words.trigger = Some(Trigger::WhileOn);
        assert!(words.modified());
    }

    /// A press named by a setup's own keys runs that setup, whichever one
    /// is in use; a stale or foreign name runs the one in use.
    #[test]
    fn a_requested_setup_runs_instead_of_the_one_in_use() {
        let mut processing = Graphs::shipped();
        processing.activate(Some("clean-and-tidy"));
        let mut captions = Graph::new("cap", "Cap", vec![]);
        captions.kind = Kind::Captions;
        processing.graphs.push(captions);
        let id = |requested| processing.for_press(requested).map(|c| c.id.as_str());
        assert_eq!(id(None), Some("clean-and-tidy"));
        assert_eq!(id(Some(DEFAULT_PRESET)), Some(DEFAULT_PRESET));
        assert_eq!(id(Some("gone")), Some("clean-and-tidy"));
        assert_eq!(id(Some("cap")), Some("clean-and-tidy"));
    }

    /// Turning off the setup in use hands over to Nothing; Nothing stays
    /// on. Deleting the one in use hands over to Nothing, else another.
    #[test]
    fn turning_off_the_setup_in_use_hands_over_to_nothing() {
        let mut processing = Graphs::shipped();
        assert!(processing.activate(Some("clean-and-tidy")));
        assert!(!processing.deactivate("another-language"), "not in use");
        assert!(processing.deactivate("clean-and-tidy"));
        assert_eq!(processing.active.as_deref(), Some(DEFAULT_PRESET));
        assert!(!processing.deactivate(DEFAULT_PRESET));
        assert_eq!(processing.active.as_deref(), Some(DEFAULT_PRESET));
        processing.hand_over(DEFAULT_PRESET);
        assert_eq!(processing.active.as_deref(), Some("clean-and-tidy"));
        let mut alone = Graphs {
            graphs: vec![Graph::new("only", "Only", vec![])],
            active: Some("only".into()),
        };
        alone.hand_over("only");
        assert_eq!(alone.active, None);
    }

    #[test]
    fn a_file_output_is_a_name_inside_the_folder() {
        let home = Path::new("/home/u");
        assert_eq!(
            output_file_path(home, " notes.txt "),
            Some(PathBuf::from("/home/u/Documents/Myna/notes.txt"))
        );
        for bad in [
            "",
            "  ",
            "..",
            ".",
            ".hidden",
            "a/b",
            "/etc/passwd",
            "a\\b",
            "a\nb",
        ] {
            assert_eq!(output_file_path(home, bad), None, "{bad:?}");
        }
        assert_eq!(output_file_name(&"x".repeat(256)), None);
        assert!(output_file_name(DEFAULT_OUTPUT_FILE).is_some());
    }
}
