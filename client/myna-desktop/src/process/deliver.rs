//! Outputs other than typing: a dictation appended to a file Settings
//! granted through the document portal, put on the clipboard, or read aloud.

use std::io::{self, Write};
use std::path::Path;

use gettextrs::gettext;
use myna_graphs::graphs::{self, Graph, Sink};
use myna_platform::clipboard::{Clipboard, ClipboardError};
use myna_platform::speech::{SpeakError, Speaker};
use myna_settings::history::Delivered;

/// What the outputs did with a dictation, and what to tell the user of the
/// first that failed.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub delivered: Vec<Delivered>,
    pub notice: Option<String>,
}

impl Report {
    fn record(&mut self, output: String, failure: Option<String>) {
        self.delivered.push(Delivered {
            output,
            ok: failure.is_none(),
        });
        if self.notice.is_none() {
            self.notice = failure;
        }
    }
}

/// Whether `graph` types into the field: when it has a Type output, or
/// when it has no file, clipboard or speak output (the other kinds are not
/// delivered yet, and a dictation is never silently dropped).
pub fn types(graph: &Graph) -> bool {
    let elsewhere =
        |o: &graphs::Output| matches!(o.sink, Sink::File { .. } | Sink::Speak | Sink::Clipboard);
    graph.outputs.iter().any(|o| o.sink == Sink::Type) || !graph.outputs.iter().any(elsewhere)
}

/// A file output as stored: its path and, for a file the user picked, where
/// the document portal shows it to the daemon.
type Target<'a> = (&'a str, Option<&'a str>);

/// The distinct files `graph` saves to.
fn files(graph: &Graph) -> Vec<Target<'_>> {
    let mut found: Vec<Target> = Vec::new();
    for output in &graph.outputs {
        if let Sink::File { path, grant } = &output.sink {
            let target = (path.as_str(), grant.as_deref());
            if !found.contains(&target) {
                found.push(target);
            }
        }
    }
    found
}

/// Open the file to add to it: the granted path, else the file's own path
/// when the daemon is unconfined. Inside a sandbox only what the document
/// portal granted opens; one never granted is refused.
fn open((path, grant): Target, confined: bool) -> io::Result<std::fs::File> {
    let absolute = |p: &&str| Path::new(p).is_absolute();
    let opened = grant
        .filter(absolute)
        .or_else(|| (!confined).then_some(path).filter(absolute))
        .ok_or_else(|| io::Error::from(io::ErrorKind::PermissionDenied))?;
    std::fs::OpenOptions::new().append(true).open(opened)
}

/// Append `text` exactly to the file, which is never made here: a file the
/// grant lost is told, not recreated. A file never begins with a line
/// break: the line it would end was refused before the file existed.
fn append(target: Target, text: &str, confined: bool) -> io::Result<()> {
    let mut file = open(target, confined)?;
    let text = if file.metadata()?.len() == 0 {
        text.trim_start_matches('\n')
    } else {
        text
    };
    file.write_all(text.as_bytes())
}

/// Why `graph` could not save its text, said before anything is transcribed:
/// the first file output that does not open, as [`save`] would report it.
pub fn unreachable(graph: &Graph) -> Option<String> {
    unreachable_in(graph, crate::adapters::current().confined())
}

fn unreachable_in(graph: &Graph, confined: bool) -> Option<String> {
    files(graph)
        .into_iter()
        .find_map(|target| open(target, confined).err().map(|e| failure(target.0, &e)))
}

/// Save `text` to every file output of `graph`; the others are still
/// written when one fails.
pub fn save(graph: &Graph, text: &str) -> Report {
    save_in(graph, text, crate::adapters::current().confined())
}

fn save_in(graph: &Graph, text: &str, confined: bool) -> Report {
    if text.trim().is_empty() {
        return Report::default();
    }
    write_in(graph, &format!("{}\n", text.trim()), confined)
}

/// Append `raw` as it is to every file output of `graph`: a caption's words
/// reach its files as they come, line breaks and all.
pub fn write(graph: &Graph, raw: &str) -> Report {
    write_in(graph, raw, crate::adapters::current().confined())
}

fn write_in(graph: &Graph, raw: &str, confined: bool) -> Report {
    let mut report = Report::default();
    if raw.is_empty() {
        return report;
    }
    for target in files(graph) {
        let name = target.0;
        let failure = append(target, raw, confined).err().map(|e| {
            myna_core::info_log!("process", "file output {name:?} failed: {e}");
            failure(name, &e)
        });
        report.record(format!("file:{name}"), failure);
    }
    report
}

/// Whether `graph` puts `text` on the clipboard.
pub fn copies(graph: &Graph, text: &str) -> bool {
    !text.trim().is_empty() && graph.outputs.iter().any(|o| o.sink == Sink::Clipboard)
}

/// Whether `graph` reads `text` aloud.
pub fn speaks(graph: &Graph, text: &str) -> bool {
    !text.trim().is_empty() && graph.outputs.iter().any(|o| o.sink == Sink::Speak)
}

/// Replace the clipboard with `text` when `graph` has a Clipboard output.
pub async fn copy(clipboard: &dyn Clipboard, graph: &Graph, text: &str) -> Report {
    let mut report = Report::default();
    if text.trim().is_empty() || !graph.outputs.iter().any(|o| o.sink == Sink::Clipboard) {
        return report;
    }
    let failure = match clipboard.set_text(text.trim()).await {
        Ok(()) => None,
        Err(e) => {
            myna_core::info_log!("process", "clipboard output failed: {e}");
            Some(match e {
                ClipboardError::Unavailable(_) => {
                    gettext("Not copied: Myna cannot reach the clipboard")
                }
                ClipboardError::Refused(_) => {
                    gettext("Not copied: the desktop did not take the text")
                }
            })
        }
    };
    report.record("clipboard".into(), failure);
    report
}

/// Read `text` aloud when `graph` has a Speak output, in `language`, the
/// one the text is in after the steps.
pub async fn speak(
    speaker: &dyn Speaker,
    graph: &Graph,
    language: Option<&str>,
    text: &str,
) -> Report {
    speak_at(speaker, graph, language, text, 1.0).await
}

/// [`speak`] at `speed` times the voice's own pace.
pub async fn speak_at(
    speaker: &dyn Speaker,
    graph: &Graph,
    language: Option<&str>,
    text: &str,
    speed: f32,
) -> Report {
    let mut report = Report::default();
    if text.trim().is_empty() || !graph.outputs.iter().any(|o| o.sink == Sink::Speak) {
        return report;
    }
    let language = language.map(|l| myna_graphs::text::Tongue::parse(l).language);
    let voice = graph.voice.as_deref();
    let failure = match speaker
        .speak_at(text, language.as_deref(), voice, speed)
        .await
    {
        Ok(()) => None,
        Err(e) => {
            myna_core::info_log!("process", "read aloud failed: {e}");
            Some(match e {
                SpeakError::NoVoiceProvider => gettext(
                    "Not spoken: no voices are set up. Install or connect them in Myna Settings",
                ),
                SpeakError::NoVoice => {
                    gettext("Not spoken: no voice reads this language. Add one in Myna Settings")
                }
                SpeakError::Unavailable(_) => {
                    gettext("Not spoken: Myna cannot reach the speech service")
                }
                SpeakError::Refused(_) => {
                    gettext("Not spoken: the speech service did not take the text")
                }
            })
        }
    };
    report.record("speak".into(), failure);
    report
}

/// A failure in the words the user is shown: what happened to the file, and
/// what to do when there is something to do.
fn failure(name: &str, error: &io::Error) -> String {
    let file = Path::new(name)
        .file_name()
        .map_or_else(|| name.to_owned(), |f| f.to_string_lossy().into_owned());
    let kind = error.kind();
    let told = if kind == io::ErrorKind::NotFound {
        // TRANSLATORS: {file} is a file's name.
        gettext("Not saved: {file} was moved or deleted. Choose a file again in this setup")
    } else if kind == io::ErrorKind::PermissionDenied {
        // TRANSLATORS: {file} is a file's name.
        gettext("Not saved: Myna is not allowed to write to {file}. Choose it again in this setup")
    } else if kind == io::ErrorKind::NotConnected {
        // The daemon is about to restart for it (see `portal_mount`).
        gettext("Not saved: Myna lost access to your files and is reconnecting")
    } else if matches!(
        kind,
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
    ) {
        gettext("Not saved: there is no space left on the disk")
    } else {
        // TRANSLATORS: {file} is a file's name.
        gettext("Not saved: {file} could not be written")
    };
    told.replace("{file}", &file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use myna_graphs::graphs::Output;
    use std::path::PathBuf;

    fn setup(sinks: Vec<Sink>) -> Graph {
        let mut graph = Graph::new("s", "S", vec![]);
        graph.outputs = sinks
            .into_iter()
            .map(|sink| Output {
                sink,
                steps: vec![],
            })
            .collect();
        graph
    }

    fn file(name: &str) -> Sink {
        Sink::File {
            path: name.into(),
            grant: None,
        }
    }

    /// An empty file in a scratch home, granted as Settings grants one.
    pub(crate) fn granted(tag: &str, name: &str) -> (PathBuf, Sink) {
        let dir = std::env::temp_dir().join(format!("myna-deliver-{tag}-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, "").unwrap();
        (path.clone(), graphs::picked_file(&path, &path))
    }

    /// A granted file that opens is reachable; one the grant lost, or a file
    /// never granted, is told before any text exists.
    #[test]
    fn an_output_that_does_not_open_is_told_before_the_text() {
        let (path, sink) = granted("reach", "talk.txt");
        let graph = setup(vec![Sink::Clipboard, sink]);
        assert_eq!(unreachable(&graph), None);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(
            unreachable(&graph).as_deref(),
            Some("Not saved: talk.txt was moved or deleted. Choose a file again in this setup")
        );
        assert_eq!(
            unreachable(&setup(vec![file("notes.txt")])).as_deref(),
            Some(
                "Not saved: Myna is not allowed to write to notes.txt. Choose it again in this setup"
            )
        );
    }

    #[test]
    fn a_failure_the_file_is_not_to_blame_for_does_not_ask_for_it_again() {
        for kind in [
            io::ErrorKind::NotConnected,
            io::ErrorKind::StorageFull,
            io::ErrorKind::Other,
        ] {
            let told = failure("/x/talk.txt", &kind.into());
            assert!(told.starts_with("Not saved"), "{told}");
            assert!(!told.contains("again"), "{told}");
        }
    }

    /// Inside a sandbox only the portal's grant opens; unconfined, the
    /// file's own path does when nothing was granted.
    #[test]
    fn an_ungranted_path_opens_only_when_the_daemon_is_unconfined() {
        let (path, _) = granted("direct", "own.txt");
        let own = Sink::File {
            path: path.to_string_lossy().into_owned(),
            grant: None,
        };
        let graph = setup(vec![own]);
        assert_eq!(unreachable_in(&graph, false), None);
        assert_eq!(
            unreachable_in(&graph, true).as_deref(),
            Some(
                "Not saved: Myna is not allowed to write to own.txt. Choose it again in this setup"
            )
        );
        assert!(save_in(&graph, "Hi.", true).notice.is_some());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
        assert_eq!(save_in(&graph, "Hi.", false).notice, None);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "Hi.\n");
    }

    #[test]
    fn an_unconfined_file_that_is_gone_is_told_and_not_made() {
        let (path, _) = granted("direct-gone", "gone.txt");
        std::fs::remove_file(&path).unwrap();
        let own = Sink::File {
            path: path.to_string_lossy().into_owned(),
            grant: None,
        };
        let graph = setup(vec![own]);
        assert_eq!(
            unreachable_in(&graph, false).as_deref(),
            Some("Not saved: gone.txt was moved or deleted. Choose a file again in this setup")
        );
        assert!(!path.exists());
    }

    #[test]
    fn only_a_file_output_types_nothing() {
        assert!(types(&setup(vec![Sink::Type])));
        assert!(types(&setup(vec![Sink::Type, file("a.txt")])));
        assert!(!types(&setup(vec![file("a.txt")])));
        assert!(!types(&setup(vec![Sink::Clipboard])));
        assert!(types(&setup(vec![Sink::Clipboard, Sink::Type])));
        assert!(types(&setup(vec![Sink::Captions])), "unsupported: typed");
        assert!(!types(&setup(vec![Sink::Speak])));
        assert!(!types(&setup(vec![Sink::Speak, Sink::Clipboard])));
        assert!(types(&setup(vec![Sink::Speak, Sink::Type])));
    }

    #[test]
    fn each_dictation_is_a_line() {
        let (path, sink) = granted("append", "d.txt");
        let graph = setup(vec![sink.clone(), sink]);
        assert_eq!(save(&graph, "One. ").notice, None);
        assert_eq!(save(&graph, "Two.").notice, None);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "One.\nTwo.\n");
    }

    #[test]
    fn a_file_never_begins_with_a_line_break() {
        let (path, sink) = granted("lead", "d.txt");
        let graph = setup(vec![sink]);
        assert_eq!(write(&graph, "\n").notice, None);
        assert_eq!(write(&graph, "\n\nOne.").notice, None);
        write(&graph, "\nTwo.\n");
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, "One.\nTwo.\n", "only an empty file loses them");
    }

    #[test]
    fn a_granted_file_that_is_gone_says_which_and_is_not_made() {
        let (path, sink) = granted("gone", "caps.txt");
        std::fs::remove_file(&path).unwrap();
        let report = save(&setup(vec![sink]), "Hi.");
        assert_eq!(
            report.notice.as_deref(),
            Some("Not saved: caps.txt was moved or deleted. Choose a file again in this setup")
        );
        assert!(!path.exists());
    }

    #[test]
    fn a_file_output_nobody_granted_is_told_and_not_written() {
        for sink in [
            file("notes.txt"),
            graphs::picked_file(Path::new("/x/y.txt"), Path::new("y.txt")),
        ] {
            let report = save(&setup(vec![sink]), "Hi.");
            assert!(report.notice.is_some_and(|n| n.starts_with("Not saved")));
            assert!(!report.delivered[0].ok);
        }
    }

    #[test]
    fn a_failure_is_reported_and_the_other_files_still_written() {
        let (path, ok) = granted("fail", "ok.txt");
        let graph = setup(vec![file("bad.txt"), ok]);
        let report = save(&graph, "Hi.");
        assert!(report.notice.is_some());
        let oks: Vec<_> = report.delivered.iter().map(|d| d.ok).collect();
        assert_eq!(oks, [false, true], "each file is recorded");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "Hi.\n");
        assert_eq!(save(&graph, "  "), Report::default());
    }

    type Spoken = (String, Option<String>, Option<String>);

    struct Said(std::sync::Mutex<Vec<Spoken>>, bool);

    #[async_trait::async_trait]
    impl Speaker for Said {
        async fn speak(
            &self,
            text: &str,
            language: Option<&str>,
            voice: Option<&str>,
        ) -> Result<(), SpeakError> {
            if self.1 {
                return Err(SpeakError::Unavailable("none".into()));
            }
            self.0.lock().unwrap().push((
                text.into(),
                language.map(str::to_owned),
                voice.map(str::to_owned),
            ));
            Ok(())
        }
    }

    #[tokio::test]
    async fn read_aloud_uses_the_language_it_is_given() {
        let said = Said(std::sync::Mutex::default(), false);
        let graph = setup(vec![Sink::Speak]);
        assert_eq!(
            speak(&said, &setup(vec![Sink::Type]), None, "Hi.")
                .await
                .delivered,
            <[Delivered; 0]>::default()
        );
        let mut voiced = graph.clone();
        voiced.voice = Some("fr-one".into());
        speak(&said, &voiced, Some("fr"), "Un.").await;
        let report = speak(&said, &graph, Some("pt-BR"), "Dois.").await;
        speak(&said, &graph, None, "  ").await;
        assert_eq!(
            *said.0.lock().unwrap(),
            [
                (
                    "Un.".to_owned(),
                    Some("fr".to_owned()),
                    Some("fr-one".to_owned())
                ),
                ("Dois.".to_owned(), Some("pt".to_owned()), None),
            ]
        );
        assert_eq!(
            report.delivered,
            [Delivered {
                output: "speak".into(),
                ok: true
            }]
        );
        assert_eq!(report.notice, None);
    }

    #[tokio::test]
    async fn read_aloud_that_fails_is_noted() {
        let said = Said(std::sync::Mutex::default(), true);
        let report = speak(&said, &setup(vec![Sink::Speak]), None, "Hi.").await;
        assert!(report.notice.unwrap().starts_with("Not spoken"));
        assert!(!report.delivered[0].ok);
    }

    struct Voiceless;

    #[async_trait::async_trait]
    impl Speaker for Voiceless {
        async fn speak(&self, _: &str, _: Option<&str>, _: Option<&str>) -> Result<(), SpeakError> {
            Err(SpeakError::NoVoice)
        }
    }

    #[tokio::test]
    async fn a_language_without_a_voice_says_where_to_add_one() {
        let report = speak(&Voiceless, &setup(vec![Sink::Speak]), Some("fr"), "Un.").await;
        assert_eq!(
            report.notice.as_deref(),
            Some("Not spoken: no voice reads this language. Add one in Myna Settings")
        );
    }

    struct Snapless;

    #[async_trait::async_trait]
    impl Speaker for Snapless {
        async fn speak(&self, _: &str, _: Option<&str>, _: Option<&str>) -> Result<(), SpeakError> {
            Err(SpeakError::NoVoiceProvider)
        }
    }

    #[tokio::test]
    async fn without_a_voice_snap_the_notice_sends_the_user_to_settings() {
        let report = speak(&Snapless, &setup(vec![Sink::Speak]), Some("en"), "One.").await;
        assert_eq!(
            report.notice.as_deref(),
            Some("Not spoken: no voices are set up. Install or connect them in Myna Settings")
        );
    }

    struct Held(std::sync::Mutex<Vec<String>>, bool);

    #[async_trait::async_trait]
    impl Clipboard for Held {
        async fn set_text(&self, text: &str) -> Result<(), ClipboardError> {
            if self.1 {
                return Err(ClipboardError::Unavailable("none".into()));
            }
            self.0.lock().unwrap().push(text.into());
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_clipboard_output_copies_the_trimmed_text_and_is_recorded() {
        let held = Held(std::sync::Mutex::default(), false);
        let graph = setup(vec![Sink::Clipboard]);
        assert_eq!(
            copy(&held, &setup(vec![Sink::Type]), "Hi.").await,
            Report::default()
        );
        assert_eq!(copy(&held, &graph, "  ").await, Report::default());
        let report = copy(&held, &graph, " One. ").await;
        assert_eq!(*held.0.lock().unwrap(), ["One."]);
        assert_eq!(
            report.delivered,
            [Delivered {
                output: "clipboard".into(),
                ok: true
            }]
        );
        assert_eq!(report.notice, None);
    }

    #[tokio::test]
    async fn a_clipboard_that_fails_is_noted() {
        let held = Held(std::sync::Mutex::default(), true);
        let report = copy(&held, &setup(vec![Sink::Clipboard]), "Hi.").await;
        assert!(report.notice.unwrap().starts_with("Not copied"));
        assert!(!report.delivered[0].ok);
    }
}
