//! What the setups screen and the Advanced page show of a graph, without
//! GTK: its name as shown, what it does in a line, the path it reads as
//! to a screen reader, and a speech model's memory in use.

use std::path::Path;

use myna_core::graphs::{self, Graph, Kind, Sink, Source, Trigger};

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
const SHIPPED_BEFORE: [(&str, &str); 2] = [
    ("just-my-words", "Just my words"),
    ("another-language", "Write it in another language"),
];

fn preset_name(preset: Option<&str>) -> Option<String> {
    Some(match preset? {
        "just-my-words" => gettextrs::gettext("Nothing"),
        "clean-and-tidy" => gettextrs::gettext("Clean and tidy"),
        "another-language" => gettextrs::gettext("Translate"),
        "interpreter" => gettextrs::gettext("Interpreter"),
        "captions-call" => gettextrs::gettext("Caption a video or call"),
        "captions-everything" => gettextrs::gettext("Caption everything you hear"),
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
        "captions-everything" => {
            gettextrs::gettext("Words on screen for everything your computer plays")
        }
        "clean-and-tidy" => gettextrs::gettext("Drops “um”s and repeats, writes numbers as digits"),
        "another-language" => {
            let to = graph
                .steps
                .iter()
                .find_map(|step| step.params.get("to"))
                .map(|to| step_view::tongue_name(to))
                .unwrap_or_default();
            // TRANSLATORS: {language} is the language typed, such as "Español".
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
            // TRANSLATORS: {language} is the language read aloud, such as "Español".
            let frame = gettextrs::gettext("Types what you say, reads it aloud in {language}");
            frame.replace("{language}", &to)
        }
        _ => return None,
    })
}

pub fn kind(kind: Kind) -> String {
    match kind {
        Kind::Dictation => gettextrs::gettext("Dictation"),
        Kind::Captions => gettextrs::gettext("Captions"),
        Kind::File => gettextrs::gettext("Files"),
    }
}

pub fn source(source: &Source) -> String {
    match source {
        Source::DefaultMic => gettextrs::gettext("Default microphone"),
        Source::Mic { node } => node.clone(),
        Source::App { name } => name.clone(),
        Source::Output { sink } => sink.clone(),
        // A file setup names no source: the card has a button for the file.
        Source::File => String::new(),
    }
}

pub fn sink(sink: &Sink) -> String {
    match sink {
        Sink::Type => gettextrs::gettext("Type into the app"),
        Sink::Captions => gettextrs::gettext("Captions on screen"),
        Sink::Clipboard => gettextrs::gettext("Copy to the clipboard"),
        Sink::File { path } => path.clone(),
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

/// Where a file output saves, in words.
pub fn saved_in() -> String {
    // TRANSLATORS: {folder} is a folder under the home folder, "Documents/Myna".
    gettextrs::gettext("Saved in {folder}").replace("{folder}", graphs::OUTPUT_DIR)
}

/// Make the folder file outputs save into, under `home`. The daemon cannot
/// create it past its plug, so choosing a file output does.
pub fn make_output_folder(home: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(home.join(graphs::OUTPUT_DIR))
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

/// A trigger in a few words; a recorded shortcut by its keys as stored,
/// which the page shows by their labels.
pub fn trigger(trigger: &Trigger) -> String {
    match trigger {
        Trigger::Shortcut { keys: None } => gettextrs::gettext("Shortcut"),
        Trigger::Shortcut { keys: Some(keys) } => keys.clone(),
        Trigger::WhileOn => gettextrs::gettext("While on"),
    }
}

/// An output's chip: a file by its name, not its whole path.
pub fn sink_short(sink: &Sink) -> String {
    match sink {
        Sink::File { path } => {
            let file = Path::new(path)
                .file_name()
                .map_or_else(|| path.clone(), |f| f.to_string_lossy().into_owned());
            // TRANSLATORS: an output; {file} is a file's name, such as "notes.md".
            let frame = gettextrs::gettext("Save to {file}");
            frame.replace("{file}", &file)
        }
        other => self::sink(other),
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

/// Whether captions do anything with `sink`: they show on screen and save to
/// a file, and do not type, copy or read aloud.
pub fn captions_can_use(sink: &Sink) -> bool {
    matches!(sink, Sink::Captions | Sink::File { .. })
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

/// The sentence for a captions setup that still stores outputs it hides.
pub fn hidden_outputs_note(graph: &Graph) -> Option<String> {
    (graph.kind == Kind::Captions && graph.outputs.iter().any(|o| !shows_output(graph, &o.sink)))
        .then(|| {
            gettextrs::gettext(
                "Captions do not type, copy or read aloud yet, so those outputs do nothing",
            )
        })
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
/// listening to an app or to what the computer plays (a video call). Such
/// a setup stays in the store and is not listed. Captions run those, so
/// none of theirs is hidden.
pub fn cannot_run_yet(graph: &Graph) -> bool {
    graph.kind == Kind::Dictation
        && matches!(graph.source, Source::App { .. } | Source::Output { .. })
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

/// The outputs in a line.
pub fn outputs(graph: &Graph) -> String {
    let sinks: Vec<String> = graph.outputs.iter().map(|o| sink(&o.sink)).collect();
    if sinks.is_empty() {
        gettextrs::gettext("Nowhere")
    } else {
        sinks.join(", ")
    }
}

/// The whole graph in one sentence, for a screen reader after the graph's
/// name: the card's order is the only arrow.
pub fn path(graph: &Graph, model: &str, steps: &str, active: bool) -> String {
    let frame = if graph.kind == Kind::File {
        // TRANSLATORS: a setup for files read aloud after its name; {kind},
        // {model}, {steps} and {outputs} are as above, with no trigger or source.
        gettextrs::gettext("{kind}: {model}, then {steps}, then {outputs}.")
    } else {
        // TRANSLATORS: a processing graph read aloud after its name. {kind} is
        // "Dictation" or "Captions", {trigger} what starts it, {source} where
        // audio comes from, {model} the speech model, {steps} its steps,
        // {outputs} where text goes.
        gettextrs::gettext(
            "{kind}, {trigger}: {source}, then {model}, then {steps}, then {outputs}.",
        )
    };
    // An empty list is not "Nothing": that is also a setup's name.
    let steps = if graph.steps.is_empty() {
        gettextrs::gettext("no steps")
    } else {
        steps.to_string()
    };
    let mut said = frame
        .replace("{kind}", &kind(graph.kind))
        .replace(
            "{trigger}",
            &trigger_of(graph).as_ref().map(trigger).unwrap_or_default(),
        )
        .replace("{source}", &source(&graph.source))
        .replace("{model}", model)
        .replace("{steps}", &steps)
        .replace("{outputs}", &outputs(graph));
    if active {
        said.push(' ');
        said.push_str(&gettextrs::gettext("In use."));
    }
    said
}

/// The line under a graph's name: what it does now, never a dot alone.
pub fn status(graph: &Graph, on: bool) -> String {
    let mut said = match (graph.kind, on) {
        (Kind::Dictation, true) if graph.outputs.iter().any(|o| o.sink == Sink::Type) => {
            gettextrs::gettext("Press your shortcut and speak · types into the app you are in")
        }
        (Kind::Dictation, true) => gettextrs::gettext("Press your shortcut and speak"),
        (Kind::Dictation, false) => gettextrs::gettext("Off"),
        // The card's drop zone says it; a file setup has no state to report.
        (Kind::File, _) => String::new(),
        (Kind::Captions, _) => gettextrs::gettext("Off"),
    };
    if graph.modified() {
        if !said.is_empty() {
            said.push_str(" · ");
        }
        said.push_str(&gettextrs::gettext("Modified"));
    }
    said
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

/// The status line of a setup with keys of its own, `keys` as shown.
pub fn status_with_keys(graph: &Graph, keys: &str) -> String {
    // TRANSLATORS: {keys} is a shortcut, such as "Super + K".
    let frame = gettextrs::gettext("Press {keys} and speak");
    let mut said = frame.replace("{keys}", keys);
    if graph.outputs.iter().any(|o| o.sink == Sink::Type) {
        said.push_str(" · ");
        said.push_str(&gettextrs::gettext("types into the app you are in"));
    }
    said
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

/// The steps chip: the first step, and how many more.
pub fn steps_chip(steps: &[String]) -> Option<String> {
    let first = steps.first()?;
    Some(match steps.len() - 1 {
        0 => first.clone(),
        more => format!("{first} +{more}"),
    })
}

/// The small print under a graph's chips, if any.
pub fn note(graph: &Graph) -> Option<String> {
    if own_keys(graph).is_some() {
        return Some(gettextrs::gettext("Runs whenever you press its keys"));
    }
    if graph.kind == Kind::Captions {
        let notes: Vec<String> = [
            hidden_outputs_note(graph),
            crate::sources::refused(graph.kind, &graph.source).then(crate::sources::refusal),
        ]
        .into_iter()
        .flatten()
        .collect();
        return (!notes.is_empty()).then(|| notes.join(". "));
    }
    match graph.kind {
        Kind::Dictation => Some(gettextrs::gettext("One dictation setup is always on")),
        _ => None,
    }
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

/// "2.1 GB", "52 MB".
pub fn bytes(bytes: u64) -> String {
    let mb = bytes as f64 / 1_000_000.0;
    if mb >= 1000.0 {
        // TRANSLATORS: gigabytes of memory in use.
        gettextrs::gettext("{n} GB").replace("{n}", &format!("{:.1}", mb / 1000.0))
    } else {
        // TRANSLATORS: megabytes of memory in use.
        gettextrs::gettext("{n} MB").replace("{n}", &format!("{mb:.0}"))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_microphone_captions_setup_has_no_small_print_promising_a_session() {
        let mut graph = Graph::new("c", "C", vec![]);
        graph.kind = Kind::Captions;
        graph.source = Source::DefaultMic;
        graph.outputs.clear();
        assert_eq!(note(&graph), Some(crate::sources::refusal()));
    }

    #[test]
    fn the_ask_link_is_described_by_its_step_and_language() {
        assert_eq!(
            ask_for_described("Spoken punctuation", "فارسی"),
            "Ask for Spoken punctuation in فارسی"
        );
    }

    use super::*;
    use myna_core::graphs::{presets, GraphStep};

    fn with_outputs(sinks: &[Sink]) -> Graph {
        let mut graph = Graph::new("g", "G", vec![]);
        graph.outputs = sinks
            .iter()
            .map(|sink| myna_core::graphs::Output {
                sink: sink.clone(),
                steps: vec![],
            })
            .collect();
        graph
    }

    #[test]
    fn an_output_already_there_is_not_offered_again() {
        let file = |path: &str| Sink::File { path: path.into() };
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
            Sink::File { path: "x".into() },
        ])
        .outputs;
        assert!(!can_add_output(&graph));
    }

    #[test]
    fn a_file_setup_is_offered_the_clipboard_and_files_only() {
        let mut graph = with_outputs(&[Sink::Type, Sink::Clipboard]);
        graph.kind = Kind::File;
        assert!(can_add_output(&graph));
        graph.outputs =
            with_outputs(&[Sink::Type, Sink::Clipboard, Sink::File { path: "x".into() }]).outputs;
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
    fn captions_offer_the_screen_and_files_only() {
        let mut graph = with_outputs(&[Sink::Type, Sink::Clipboard, Sink::Speak]);
        graph.kind = Kind::Captions;
        for sink in [Sink::Type, Sink::Clipboard, Sink::Speak] {
            assert!(!shows_output(&graph, &sink));
        }
        for sink in [Sink::Captions, Sink::File { path: "x".into() }] {
            assert!(shows_output(&graph, &sink));
        }
        assert!(can_add_output(&graph), "a file is still free");
        graph.outputs = with_outputs(&[Sink::Type, Sink::File { path: "x".into() }]).outputs;
        assert!(!can_add_output(&graph));
    }

    #[test]
    fn captions_with_stored_hidden_outputs_or_a_microphone_say_so() {
        let mut graph = with_outputs(&[Sink::Captions]);
        graph.kind = Kind::Captions;
        graph.source = Source::App {
            name: "Meet".into(),
        };
        assert_eq!(note(&graph), None);
        graph.outputs = with_outputs(&[Sink::Captions, Sink::Clipboard]).outputs;
        let said = note(&graph).unwrap();
        assert!(said.contains("so those outputs do nothing"), "{said}");
        assert!(!said.contains("microphone"));
        graph.source = Source::DefaultMic;
        let said = note(&graph).unwrap();
        assert!(
            said.contains("outputs do nothing. Captions cannot listen"),
            "{said}"
        );
        graph.outputs.truncate(1);
        let said = note(&graph).unwrap();
        assert!(
            said.starts_with("Captions cannot listen to a microphone"),
            "{said}"
        );
    }

    #[test]
    fn dictation_listening_to_a_call_cannot_run_yet_but_captions_can_be_listed() {
        let mut graph = with_outputs(&[Sink::Type]);
        assert!(!cannot_run_yet(&graph));
        graph.kind = Kind::Captions;
        assert!(!cannot_run_yet(&graph));
        graph.source = Source::Output { sink: "x".into() };
        assert!(!cannot_run_yet(&graph));
        graph.kind = Kind::Dictation;
        graph.source = Source::DefaultMic;
        graph.source = Source::App {
            name: "Meet".into(),
        };
        assert!(cannot_run_yet(&graph));
        graph.source = Source::Output { sink: "x".into() };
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
            assert!(!clipboard_why(why).is_empty());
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
            Some("Types what you say, reads it aloud in Español")
        );
        assert_eq!(caveat(&interpreter), None);
    }

    /// The spoken path names every part in order and says when in use.
    #[test]
    fn the_path_reads_the_whole_graph() {
        let tidy = presets().remove(1);
        let said = path(&tidy, "Parakeet", "Tidy up speech", true);
        let at = |part: &str| {
            said.find(part)
                .unwrap_or_else(|| panic!("{part} in {said}"))
        };
        assert!(at("Dictation") < at("Default microphone"));
        assert!(at("Parakeet") < at("Tidy up speech"));
        assert!(at("Type into the app") < at("In use."));
        assert!(!path(&tidy, "Parakeet", "x", false).contains("In use."));
        let words = presets().remove(0);
        assert!(path(&words, "Parakeet", "Nothing", false).contains("then no steps, then"));
    }

    /// The status says what the graph does now, in words.
    #[test]
    fn the_status_is_words() {
        let tidy = presets().remove(1);
        assert!(status(&tidy, true).contains("types into the app"));
        assert_eq!(status(&tidy, false), "Off");
        let mut changed = tidy;
        changed.steps.push(GraphStep::new("text.emoji"));
        assert!(status(&changed, false).ends_with("Modified"));
        assert!(note(&changed).is_some());
    }

    #[test]
    fn a_file_setup_has_no_status_line_unless_modified() {
        let mut graph = Graph::new("f", "Files", vec![]);
        graph.kind = Kind::File;
        graph.preset = None;
        assert_eq!(status(&graph, false), "");
    }

    /// A graph's trigger is its own, else its kind's, in words.
    #[test]
    fn a_trigger_falls_back_to_the_kind() {
        let mut graph = Graph::new("g", "Mine", vec![]);
        assert_eq!(trigger_of(&graph), Some(Trigger::Shortcut { keys: None }));
        assert_eq!(trigger(&trigger_of(&graph).unwrap()), "Shortcut");
        graph.kind = Kind::Captions;
        assert_eq!(trigger_of(&graph), Some(Trigger::WhileOn));
        graph.kind = Kind::File;
        assert_eq!(trigger_of(&graph), None);
        let file = Sink::File {
            path: "/home/u/notes.md".into(),
        };
        assert_eq!(sink_short(&file), "Save to notes.md");
    }

    /// Choosing a file output makes the folder, once and quietly again.
    #[test]
    fn the_output_folder_is_made() {
        let home = std::env::temp_dir().join(format!("myna-folder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        make_output_folder(&home).unwrap();
        make_output_folder(&home).unwrap();
        assert!(home.join("Documents/Myna").is_dir());
        assert_eq!(saved_in(), "Saved in Documents/Myna");
        std::fs::remove_dir_all(&home).unwrap();
    }

    /// A setup stored under a name it shipped with before shows today's.
    #[test]
    fn an_old_shipped_name_reads_as_today_s() {
        let mut words = presets().remove(0);
        assert_eq!(name(&words), "Nothing");
        words.name = "Just my words".into();
        assert_eq!(name(&words), "Nothing");
        words.name = "Mine".into();
        assert_eq!(name(&words), "Mine");
        assert!(caveat(&presets().remove(1)).is_some());
        assert!(caveat(&presets().remove(0)).is_none());
    }

    /// The steps chip names the first step and counts the rest.
    #[test]
    fn the_steps_chip_counts_the_rest() {
        assert_eq!(steps_chip(&[]), None);
        assert_eq!(steps_chip(&["Tidy".into()]).as_deref(), Some("Tidy"));
        let three = ["Tidy".into(), "Numbers".into(), "Emoji".into()];
        assert_eq!(steps_chip(&three).as_deref(), Some("Tidy +2"));
        let mut graph = Graph::new("g", "Mine", vec![]);
        assert_eq!(own_keys(&graph), None);
        graph.trigger = Some(Trigger::Shortcut {
            keys: Some("<Super>k".into()),
        });
        assert_eq!(own_keys(&graph), Some("<Super>k"));
        assert!(status_with_keys(&graph, "Super + K").starts_with("Press Super + K"));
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
        std::fs::remove_dir_all(&root).ok();
        assert_eq!(bytes(2_140_000_000), "2.1 GB");
        assert_eq!(bytes(51_810_304), "52 MB");
    }
}
