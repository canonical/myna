//! What the setups lists and editor show of a graph, without GTK: its name
//! as shown, what it does in a line, and a speech model's memory in use.

use std::path::Path;

use myna_graphs::graphs::{self, Graph, Kind, Sink, Source, Trigger};

use crate::step_view;

/// A graph's name as shown: a ready-made setup under its shipped name is
/// translated; anything renamed is the user's own words.
pub fn name(graph: &Graph) -> String {
    let shipped_as = |name: &str| {
        graph.origin().is_some_and(|origin| origin.name == name)
            || SHIPPED_BEFORE
                .iter()
                .any(|(preset, was)| graph.preset.as_deref() == Some(preset) && *was == name)
    };
    match preset_name(graph.preset.as_deref()) {
        Some(shipped) if shipped_as(&graph.name) => shipped,
        _ => graph.name.clone(),
    }
}

/// Names ready-made setups shipped under before, still stored by setups
/// saved then: shown under today's name, not as the user's own.
const SHIPPED_BEFORE: [(&str, &str); 3] = [
    ("just-my-words", "Just my words"),
    ("just-my-words", "Nothing"),
    ("another-language", "Write it in another language"),
];

fn preset_name(preset: Option<&str>) -> Option<String> {
    Some(match preset? {
        "just-my-words" => gettextrs::gettext("As spoken"),
        "clean-and-tidy" => gettextrs::gettext("Clean and tidy"),
        "another-language" => gettextrs::gettext("Translate"),
        "interpreter" => gettextrs::gettext("Interpreter"),
        "captions-call" => gettextrs::gettext("Caption a video or call"),
        _ => return None,
    })
}

/// What a ready-made setup asks the user to know first: it is experimental
/// and English only.
pub fn caveat(graph: &Graph) -> Option<String> {
    (graph.preset.as_deref() == Some("clean-and-tidy"))
        .then(|| gettextrs::gettext("Experimental · English only"))
}

/// What an unmodified ready-made setup does, in the words of the setups
/// screen; none for anything else, which lists its steps instead.
pub fn blurb(graph: &Graph) -> Option<String> {
    if graph.modified() {
        return None;
    }
    Some(match graph.preset.as_deref()? {
        "just-my-words" => gettextrs::gettext("Your words, unchanged"),
        "captions-call" => gettextrs::gettext("Words on screen for one app, such as Firefox"),
        "clean-and-tidy" => gettextrs::gettext("Drops “um”s and repeats, writes numbers as digits"),
        "another-language" => {
            let to = graph
                .steps
                .iter()
                .find_map(|step| step.params.get("to"))
                .map(|to| step_view::tongue_name(to))
                .unwrap_or_default();
            // TRANSLATORS: {language} is the language typed, such as "Français".
            let frame = gettextrs::gettext("Types your words in {language}");
            frame.replace("{language}", &to)
        }
        "interpreter" => {
            let to = graph
                .outputs
                .iter()
                .flat_map(|output| &output.steps)
                .find_map(|step| step.params.get("to"))
                .map(|to| step_view::tongue_name(to))
                .unwrap_or_default();
            // TRANSLATORS: {language} is the language read aloud, such as "Français".
            let frame = gettextrs::gettext("Types what you say, reads it aloud in {language}");
            frame.replace("{language}", &to)
        }
        _ => return None,
    })
}

pub fn source(source: &Source) -> String {
    match source {
        Source::DefaultMic => gettextrs::gettext("Default microphone"),
        Source::Mic { node } => node.clone(),
        Source::App { name } => name.clone(),
        // A file setup names no source: the editor has a button for the file.
        Source::File => String::new(),
    }
}

pub fn sink(sink: &Sink) -> String {
    match sink {
        Sink::Type => gettextrs::gettext("Type into the app"),
        Sink::Captions => gettextrs::gettext("Captions on screen"),
        Sink::Clipboard => gettextrs::gettext("Copy to the clipboard"),
        Sink::File { path, .. } => path.clone(),
        Sink::Speak => gettextrs::gettext("Read aloud"),
    }
}

/// What to say before reading a dictation aloud is chosen.
pub fn speak_note() -> String {
    gettextrs::gettext("Spoken out loud, so people nearby can hear it")
}

/// Why copying to the clipboard cannot be chosen here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardWhy {
    /// Nothing on this desktop can own the clipboard for Myna yet.
    Desktop,
    /// The Myna extension is not running in GNOME Shell.
    Extension,
    /// Myna's status surface, which owns the clipboard here, is not running.
    StatusSurface,
}

/// Whether a clipboard output can be chosen: the desktop must have an owner
/// for it (`host`) and that owner must be running.
pub fn clipboard_offer(
    host: Option<myna_platform::clipboard::Host>,
    running: bool,
) -> Result<(), ClipboardWhy> {
    use myna_platform::clipboard::Host;
    match (host, running) {
        (None, _) => Err(ClipboardWhy::Desktop),
        (Some(_), true) => Ok(()),
        (Some(Host::ShellExtension), false) => Err(ClipboardWhy::Extension),
        (Some(Host::StatusSurface), false) => Err(ClipboardWhy::StatusSurface),
    }
}

/// The plain reason a clipboard output is greyed.
pub fn clipboard_why(why: ClipboardWhy) -> String {
    match why {
        ClipboardWhy::Desktop => gettextrs::gettext("Not available on this desktop yet"),
        ClipboardWhy::Extension => {
            gettextrs::gettext("Needs the Myna extension turned on in GNOME Shell")
        }
        ClipboardWhy::StatusSurface => {
            gettextrs::gettext("Needs Myna's status indicator, which is not running")
        }
    }
}

/// Under the Captions on screen row of a setup that is not a Captions one.
pub fn captions_sink_note() -> String {
    gettextrs::gettext("For Captions setups")
}

/// What starts `graph`: its own trigger, else its kind's; none for a
/// file graph, which runs when a file is given.
pub fn trigger_of(graph: &Graph) -> Option<Trigger> {
    graph.trigger.clone().or(match graph.kind {
        Kind::Dictation => Some(Trigger::Shortcut { keys: None }),
        Kind::Captions => Some(Trigger::WhileOn),
        Kind::File => None,
    })
}

/// An output in a few words, for its buttons read aloud: a file by its name.
pub fn sink_short(sink: &Sink) -> String {
    match sink {
        Sink::File { path, .. } => {
            let file = Path::new(path)
                .file_name()
                .map_or_else(|| path.clone(), |f| f.to_string_lossy().into_owned());
            // TRANSLATORS: an output; {file} is a file's name, such as "notes.md".
            let frame = gettextrs::gettext("Save to {file}");
            frame.replace("{file}", &file)
        }
        other @ (Sink::Type | Sink::Captions | Sink::Clipboard | Sink::Speak) => self::sink(other),
    }
}

/// An output's row: what it does and, for a file, all of where it is, since
/// files in two folders can share a name.
pub fn sink_row(sink: &Sink) -> (String, Option<String>) {
    match sink {
        Sink::File { path, .. } => (
            gettextrs::gettext("Save to a file"),
            Some(crate::transcribe::shown(path)),
        ),
        other @ (Sink::Type | Sink::Captions | Sink::Clipboard | Sink::Speak) => {
            (self::sink(other), None)
        }
    }
}

/// Every output a setup's menu lists.
pub const SINKS: [fn() -> Sink; 5] = [
    || Sink::Type,
    || Sink::Clipboard,
    || Sink::Captions,
    || Sink::Speak,
    || Sink::File {
        path: String::new(),
        grant: None,
    },
];

/// Whether `sink` can be picked for output `index` (none: a new output):
/// no two outputs of a setup send to the same place, so one sink kind is
/// taken by every other output.
pub fn sink_free(graph: &Graph, index: Option<usize>, sink: &Sink) -> bool {
    !graph.outputs.iter().enumerate().any(|(at, other)| {
        Some(at) != index && std::mem::discriminant(&other.sink) == std::mem::discriminant(sink)
    })
}

/// Whether a whole transcribed file can go to `sink`: only the clipboard
/// and files; typing, captions and reading aloud are for what is said live.
pub fn file_can_use(sink: &Sink) -> bool {
    matches!(sink, Sink::Clipboard | Sink::File { .. })
}

/// Whether captions do anything with `sink`: they show on screen, save to a
/// file and read each finished sentence aloud, and do not type or copy.
pub fn captions_can_use(sink: &Sink) -> bool {
    matches!(sink, Sink::Captions | Sink::File { .. } | Sink::Speak)
}

/// Whether a setup shows `sink` among its outputs: a file setup and a
/// captions setup leave out the ones they never use. A stored one stays in
/// the store.
pub fn shows_output(graph: &Graph, sink: &Sink) -> bool {
    match graph.kind {
        Kind::File => file_can_use(sink),
        Kind::Captions => captions_can_use(sink),
        Kind::Dictation => true,
    }
}

/// Whether a file setup saves a text file named after the recording
/// because none of its outputs takes the transcript.
pub fn saves_text_file(graph: &Graph) -> bool {
    graph.kind == Kind::File && !graph.outputs.iter().any(|o| file_can_use(&o.sink))
}

/// The output a file setup falls back to, as a chip or row title.
pub fn text_file_output() -> String {
    gettextrs::gettext("Save to a text file")
}

/// Where that text file is, in words.
pub fn text_file_note() -> String {
    // TRANSLATORS: {folder} is a folder under the home folder, "Documents/Myna".
    gettextrs::gettext("Named after the recording, saved in {folder}")
        .replace("{folder}", graphs::OUTPUT_DIR)
}

/// Whether an output can still be added: one that runs today is not used.
pub fn can_add_output(graph: &Graph) -> bool {
    [Sink::Type, Sink::Clipboard, Sink::Speak, SINKS[4]()]
        .iter()
        .filter(|sink| shows_output(graph, sink))
        .any(|sink| sink_free(graph, None, sink))
}

/// Whether a dictation setup waits for a feature that is not there yet:
/// listening to an app (a video call). Such
/// a setup stays in the store and is not listed. Captions run those, so
/// none of theirs is hidden.
pub fn cannot_run_yet(graph: &Graph) -> bool {
    graph.kind == Kind::Dictation && matches!(graph.source, Source::App { .. })
}

/// The line under a setup's name in the setups list: what it does, then
/// the keys it was given, then that it was changed.
pub fn subtitle(what: &str, keys: Option<&str>, modified: bool) -> String {
    let mut parts = vec![what.to_owned()];
    parts.extend(keys.map(str::to_owned));
    if modified {
        parts.push(gettextrs::gettext("Modified"));
    }
    parts.join(" · ")
}

/// Whether text is scaled enough that a pill beside a title would squeeze
/// it: `xft_dpi` is GTK's `gtk-xft-dpi`, 1024 per dpi, 96 dpi unscaled.
pub fn large_text(xft_dpi: i32) -> bool {
    xft_dpi > 96 * 1024 * 5 / 4
}

/// The keys a setup was given of its own, as stored: such a setup runs
/// whenever they are pressed, beside whichever one the dictation shortcut
/// runs.
pub fn own_keys(graph: &Graph) -> Option<&str> {
    match &graph.trigger {
        Some(Trigger::Shortcut { keys: Some(keys) }) => Some(keys),
        _ => None,
    }
}

/// What a setup says when none of its steps runs in the dictated language.
pub fn idle_note(language: &str) -> String {
    // TRANSLATORS: {language} is the language dictated, such as "Deutsch".
    gettextrs::gettext("No step runs in {language}; your words are typed unchanged")
        .replace("{language}", language)
}

/// The link in a step's subtitle that asks for the language.
pub fn ask_for_it() -> String {
    // TRANSLATORS: a link after "Cannot run on <language>"; opens a web page to ask for support.
    gettextrs::gettext("Ask for it")
}

/// The same link's tooltip.
pub fn ask_for_named(step: &str, language: &str) -> String {
    // TRANSLATORS: {step} is a processing step, {language} a language. Opens a web page to ask for it.
    gettextrs::gettext("Ask for {step} in {language} on the web")
        .replace("{step}", step)
        .replace("{language}", language)
}

/// What a screen reader says of the link: the step and language it asks for.
pub fn ask_for_described(step: &str, language: &str) -> String {
    // TRANSLATORS: {step} is a processing step, {language} a language. Names a link that asks a plugin for it.
    gettextrs::gettext("Ask for {step} in {language}")
        .replace("{step}", step)
        .replace("{language}", language)
}

/// Bytes of memory the services of `snap` use now, from their cgroups under
/// `root` (`/sys/fs/cgroup/system.slice`); none when it runs none.
pub fn memory_in_use(root: &Path, snap: &str) -> Option<u64> {
    let prefix = format!("snap.{snap}.");
    let mut total = None;
    for entry in std::fs::read_dir(root).ok()?.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with(&prefix) {
            continue;
        }
        let read = std::fs::read_to_string(entry.path().join("memory.current"));
        if let Some(bytes) = read.ok().and_then(|s| s.trim().parse::<u64>().ok()) {
            *total.get_or_insert(0) += bytes;
        }
    }
    total
}

/// Bytes the files of `snap` take under `root` (`/var/lib/snapd/snaps`): the
/// snap and its components, the revisions snapd keeps to go back to included.
/// Read from disk, since snapd says the current component of every revision.
/// None when it has none.
pub fn disk_in_use(root: &Path, snap: &str) -> Option<u64> {
    let (revisions, components) = (format!("{snap}_"), format!("{snap}+"));
    let mut total = None;
    for entry in std::fs::read_dir(root).ok()?.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with(&revisions) && !name.starts_with(&components) {
            continue;
        }
        if let Ok(file) = entry.metadata() {
            *total.get_or_insert(0) += file.len();
        }
    }
    total
}

/// "5.4 GB on disk · 16 MB in memory": what is known of them, empty when
/// nothing is.
pub fn resources(disk: Option<u64>, memory: Option<u64>) -> String {
    let bytes = |used| bytes(used).replace(' ', "\u{a0}");
    let disk = disk.map(|used| {
        // TRANSLATORS: {size} is a size such as "5.4 GB".
        gettextrs::gettext("{size} on disk").replace("{size}", &bytes(used))
    });
    let memory = memory.map(|used| {
        // TRANSLATORS: {size} is a size such as "52 MB".
        gettextrs::gettext("{size} in memory").replace("{size}", &bytes(used))
    });
    disk.into_iter()
        .chain(memory)
        .collect::<Vec<_>>()
        .join(" · ")
}

/// "2.1 GB", "52 MB".
pub fn bytes(bytes: u64) -> String {
    #[expect(
        clippy::as_conversions,
        clippy::cast_precision_loss,
        reason = "byte count to f64 MB/GB display"
    )]
    let mb = bytes as f64 / 1_000_000.0;
    if mb >= 1000.0 {
        // TRANSLATORS: gigabytes of memory or disk in use.
        gettextrs::gettext("{n} GB").replace("{n}", &format!("{:.1}", mb / 1000.0))
    } else {
        // TRANSLATORS: megabytes of memory or disk in use.
        gettextrs::gettext("{n} MB").replace("{n}", &format!("{mb:.0}"))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_ask_link_is_described_by_its_step_and_language() {
        assert_eq!(
            ask_for_described("Spoken punctuation", "فارسی"),
            "Ask for Spoken punctuation in فارسی"
        );
    }

    use super::*;
    use myna_graphs::graphs::{GraphStep, presets};

    fn with_outputs(sinks: &[Sink]) -> Graph {
        let mut graph = Graph::new("g", "G", vec![]);
        graph.outputs = sinks
            .iter()
            .map(|sink| graphs::Output {
                sink: sink.clone(),
                steps: vec![],
            })
            .collect();
        graph
    }

    #[test]
    fn an_output_already_there_is_not_offered_again() {
        let file = |path: &str| Sink::File {
            path: path.into(),
            grant: None,
        };
        let graph = with_outputs(&[Sink::Type, file("a.md")]);
        assert!(!sink_free(&graph, None, &Sink::Type));
        assert!(!sink_free(&graph, None, &file("b.md")));
        assert!(sink_free(&graph, None, &Sink::Speak));
        // Its own sink stays pickable for the output that has it.
        assert!(sink_free(&graph, Some(0), &Sink::Type));
        assert!(sink_free(&graph, Some(1), &file("b.md")));
        assert!(!sink_free(&graph, Some(1), &Sink::Type));
    }

    #[test]
    fn outputs_can_be_added_until_every_one_that_runs_is_used() {
        let mut graph = with_outputs(&[Sink::Type]);
        assert!(can_add_output(&graph));
        graph.outputs = with_outputs(&[
            Sink::Type,
            Sink::Clipboard,
            Sink::Speak,
            Sink::File {
                path: "x".into(),
                grant: None,
            },
        ])
        .outputs;
        assert!(!can_add_output(&graph));
    }

    #[test]
    fn a_file_setup_is_offered_the_clipboard_and_files_only() {
        let mut graph = with_outputs(&[Sink::Type, Sink::Clipboard]);
        graph.kind = Kind::File;
        assert!(can_add_output(&graph));
        graph.outputs = with_outputs(&[
            Sink::Type,
            Sink::Clipboard,
            Sink::File {
                path: "x".into(),
                grant: None,
            },
        ])
        .outputs;
        assert!(!can_add_output(&graph));
        assert!(!saves_text_file(&graph));
        graph.outputs = with_outputs(&[Sink::Type, Sink::Speak]).outputs;
        assert!(saves_text_file(&graph), "nothing a file can use is listed");
        graph.outputs.clear();
        assert!(saves_text_file(&graph));
        assert!(!shows_output(&graph, &Sink::Type));
        graph.kind = Kind::Dictation;
        assert!(!saves_text_file(&graph));
        assert!(shows_output(&graph, &Sink::Type));
    }

    #[test]
    fn captions_offer_the_screen_files_and_reading_aloud() {
        let mut graph = with_outputs(&[Sink::Type, Sink::Clipboard, Sink::Speak]);
        graph.kind = Kind::Captions;
        for sink in [Sink::Type, Sink::Clipboard] {
            assert!(!shows_output(&graph, &sink));
        }
        for sink in [
            Sink::Captions,
            Sink::Speak,
            Sink::File {
                path: "x".into(),
                grant: None,
            },
        ] {
            assert!(shows_output(&graph, &sink));
        }
        assert!(can_add_output(&graph), "a file is still free");
        graph.outputs = with_outputs(&[
            Sink::Type,
            Sink::Speak,
            Sink::File {
                path: "x".into(),
                grant: None,
            },
        ])
        .outputs;
        assert!(!can_add_output(&graph));
    }

    #[test]
    fn dictation_listening_to_a_call_cannot_run_yet_but_captions_can_be_listed() {
        let mut graph = with_outputs(&[Sink::Type]);
        assert!(!cannot_run_yet(&graph));
        graph.kind = Kind::Captions;
        assert!(!cannot_run_yet(&graph));
        graph.kind = Kind::Dictation;
        graph.source = Source::DefaultMic;
        graph.source = Source::App {
            name: "Meet".into(),
        };
        assert!(cannot_run_yet(&graph));
    }

    #[test]
    fn a_setups_keys_and_change_share_its_subtitle() {
        assert_eq!(subtitle("Types", None, false), "Types");
        assert_eq!(
            subtitle("Types", Some("Super + K"), true),
            "Types · Super + K · Modified"
        );
    }

    #[test]
    fn text_is_large_past_a_quarter_over_normal() {
        assert!(!large_text(96 * 1024));
        assert!(!large_text(96 * 1024 * 5 / 4));
        assert!(large_text(96 * 1024 * 3 / 2));
        assert!(large_text(96 * 1024 * 2));
    }

    #[test]
    fn the_clipboard_is_offered_only_where_its_owner_runs() {
        use myna_platform::clipboard::Host;
        assert_eq!(clipboard_offer(Some(Host::ShellExtension), true), Ok(()));
        assert_eq!(clipboard_offer(Some(Host::StatusSurface), true), Ok(()));
        assert_eq!(
            clipboard_offer(Some(Host::ShellExtension), false),
            Err(ClipboardWhy::Extension)
        );
        assert_eq!(
            clipboard_offer(Some(Host::StatusSurface), false),
            Err(ClipboardWhy::StatusSurface)
        );
        assert_eq!(clipboard_offer(None, true), Err(ClipboardWhy::Desktop));
        for why in [
            ClipboardWhy::Desktop,
            ClipboardWhy::Extension,
            ClipboardWhy::StatusSurface,
        ] {
            assert_ne!(clipboard_why(why), "");
        }
    }

    #[test]
    fn reading_aloud_warns_that_it_is_audible() {
        assert!(speak_note().contains("nearby"));
        assert_eq!(sink(&Sink::Speak), "Read aloud");
    }

    /// A shipped setup shows its shipped name and blurb until changed; a
    /// renamed one keeps the user's name, a changed one lists its steps.
    #[test]
    fn a_setup_reads_as_shipped_until_changed() {
        let tidy = presets().remove(1);
        assert_eq!(name(&tidy), "Clean and tidy");
        assert!(blurb(&tidy).is_some());
        let mut renamed = tidy.clone();
        renamed.name = "Mine".into();
        assert_eq!(name(&renamed), "Mine");
        let mut changed = tidy;
        changed.steps.push(GraphStep::new("text.emoji"));
        assert_eq!(blurb(&changed), None);
        assert_eq!(blurb(&Graph::new("u", "U", vec![])), None);
    }

    #[test]
    fn the_interpreter_says_what_it_types_and_reads() {
        let interpreter = presets().remove(3);
        assert_eq!(name(&interpreter), "Interpreter");
        assert_eq!(
            blurb(&interpreter).as_deref(),
            Some("Types what you say, reads it aloud in Français")
        );
        assert_eq!(caveat(&interpreter), None);
    }

    #[test]
    fn the_another_language_setup_says_which_language_it_types() {
        let other = presets()
            .into_iter()
            .find(|g| g.preset.as_deref() == Some("another-language"))
            .expect("the shipped setup");
        assert_eq!(
            blurb(&other).as_deref(),
            Some("Types your words in Español")
        );
    }

    /// A graph's trigger is its own, else its kind's.
    #[test]
    fn a_trigger_falls_back_to_the_kind() {
        let mut graph = Graph::new("g", "Mine", vec![]);
        assert_eq!(trigger_of(&graph), Some(Trigger::Shortcut { keys: None }));
        graph.kind = Kind::Captions;
        assert_eq!(trigger_of(&graph), Some(Trigger::WhileOn));
        graph.kind = Kind::File;
        assert_eq!(trigger_of(&graph), None);
        let file = Sink::File {
            path: "/home/u/notes.md".into(),
            grant: None,
        };
        assert_eq!(sink_short(&file), "Save to notes.md");
    }

    #[test]
    fn a_file_outputs_row_shows_its_whole_path() {
        let row = |path: std::path::PathBuf| {
            sink_row(&Sink::File {
                path: path.to_string_lossy().into_owned(),
                grant: Some("/run/user/1000/doc/de7d0897/notes.md".into()),
            })
        };
        let title = "Save to a file".to_owned();
        assert_eq!(
            row("/srv/shared/notes.md".into()),
            (title.clone(), Some("/srv/shared/notes.md".into()))
        );
        assert_eq!(
            row(gtk4::glib::home_dir().join("Desktop/notes.md")),
            (title, Some("~/Desktop/notes.md".into()))
        );
        assert_eq!(sink_row(&Sink::Type), ("Type into the app".into(), None));
    }

    /// A setup stored under a name it shipped with before shows today's.
    #[test]
    fn an_old_shipped_name_reads_as_today_s() {
        let mut words = presets().remove(0);
        assert_eq!(name(&words), "As spoken");
        for was in ["Just my words", "Nothing"] {
            words.name = was.into();
            assert_eq!(name(&words), "As spoken", "stored as {was:?}");
        }
        words.name = "Mine".into();
        assert_eq!(name(&words), "Mine");
        assert!(caveat(&presets().remove(1)).is_some());
        assert!(caveat(&presets().remove(0)).is_none());
    }

    #[test]
    fn own_keys_reads_a_setups_recorded_shortcut() {
        let mut graph = Graph::new("g", "Mine", vec![]);
        assert_eq!(own_keys(&graph), None);
        graph.trigger = Some(Trigger::Shortcut {
            keys: Some("<Super>k".into()),
        });
        assert_eq!(own_keys(&graph), Some("<Super>k"));
    }

    /// Every kept revision of the snap and of its components counts, and only
    /// its own.
    #[test]
    fn disk_sums_the_snaps_files() {
        let root = std::env::temp_dir().join(format!("graphs-disk-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        for (file, size) in [
            ("myna-whisper_7.snap", 10),
            ("myna-whisper_8.snap", 20),
            ("myna-whisper+model-base_3.comp", 300),
            ("myna-whisperx_1.snap", 4000),
            ("myna_8.snap", 4000),
        ] {
            std::fs::write(root.join(file), vec![0; size]).unwrap();
        }
        assert_eq!(disk_in_use(&root, "myna-whisper"), Some(330));
        assert_eq!(disk_in_use(&root, "myna-parakeet"), None);
        drop(std::fs::remove_dir_all(&root));
        assert_eq!(
            resources(Some(5_427_462_144), Some(16_000_000)),
            "5.4\u{a0}GB on disk · 16\u{a0}MB in memory"
        );
        assert_eq!(resources(None, None), "");
    }

    /// Memory sums every service and scope of the snap, and only its own.
    #[test]
    fn memory_sums_the_snaps_cgroups() {
        let root = std::env::temp_dir().join(format!("graphs-view-{}", std::process::id()));
        for (dir, bytes) in [
            ("snap.myna-whisper.server.service", "100"),
            ("snap.myna-whisper.server-abc.scope", "20"),
            ("snap.myna-whisperx.server.service", "999"),
        ] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            std::fs::write(root.join(dir).join("memory.current"), bytes).unwrap();
        }
        assert_eq!(memory_in_use(&root, "myna-whisper"), Some(120));
        assert_eq!(memory_in_use(&root, "myna-parakeet"), None);
        drop(std::fs::remove_dir_all(&root));
        assert_eq!(bytes(2_140_000_000), "2.1 GB");
        assert_eq!(bytes(51_810_304), "52 MB");
    }
}
