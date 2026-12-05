//! Outputs other than typing: a dictation appended to a file the user
//! picked (shared through the document portal) or to one in the folder the
//! `dictations` plug opens, put on the clipboard, or read aloud.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use gettextrs::gettext;
use myna_core::graphs::{self, Graph, Sink};
use myna_core::history::Delivered;
use myna_platform::clipboard::{Clipboard, ClipboardError};
use myna_platform::speech::{SpeakError, Speaker};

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

/// The real home: the snap's own `$HOME` is not where the user's folders
/// are.
pub fn real_home() -> Option<PathBuf> {
    ["SNAP_REAL_HOME", "HOME"]
        .iter()
        .filter_map(std::env::var_os)
        .find(|v| !v.is_empty())
        .map(PathBuf::from)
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

/// Append `text` exactly to the file, a name in the folder under `home` or
/// the granted path of a picked file. A file never begins with a line break:
/// the line it would end was refused before the file existed.
fn append(home: &Path, (name, grant): Target, text: &str) -> io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.append(true);
    let path = match grant {
        Some(grant) if Path::new(grant).is_absolute() => PathBuf::from(grant),
        Some(_) => return Err(io::Error::from(io::ErrorKind::InvalidInput)),
        None => {
            let path = graphs::output_file_path(home, name)
                .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
            if let Some(folder) = path.parent() {
                // Only the leaf: the plug does not reach its parent, so this
                // fails on a missing Documents and the user is told.
                if !folder.is_dir() {
                    std::fs::create_dir(folder)?;
                }
            }
            options.create(true);
            path
        }
    };
    let mut file = options.open(path)?;
    let text = if file.metadata()?.len() == 0 {
        text.trim_start_matches('\n')
    } else {
        text
    };
    file.write_all(text.as_bytes())
}

/// Save `text` to every file output of `graph`; the others are still
/// written when one fails.
pub fn save(home: Option<&Path>, graph: &Graph, text: &str) -> Report {
    if text.trim().is_empty() {
        return Report::default();
    }
    write(home, graph, &format!("{}\n", text.trim()))
}

/// Append `raw` as it is to every file output of `graph`: a caption's words
/// reach its files as they come, line breaks and all.
pub fn write(home: Option<&Path>, graph: &Graph, raw: &str) -> Report {
    let mut report = Report::default();
    if raw.is_empty() {
        return report;
    }
    for target in files(graph) {
        let name = target.0;
        let result = match (home, target.1) {
            (Some(home), _) => append(home, target, raw),
            (None, Some(_)) => append(Path::new(""), target, raw),
            (None, None) => Err(io::Error::from(io::ErrorKind::NotFound)),
        };
        let failure = result.err().map(|e| {
            myna_core::info_log!("process", "file output {name:?} failed: {e}");
            failure(&e, target)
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
    let mut report = Report::default();
    if text.trim().is_empty() || !graph.outputs.iter().any(|o| o.sink == Sink::Speak) {
        return report;
    }
    let language = language.map(|l| myna_core::text::Tongue::parse(l).language);
    let failure = match speaker.speak(text, language.as_deref()).await {
        Ok(()) => None,
        Err(e) => {
            myna_core::info_log!("process", "read aloud failed: {e}");
            Some(match e {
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

/// A failure in the words the user is shown.
fn failure(error: &io::Error, (name, grant): Target) -> String {
    if grant.is_some() {
        let file = Path::new(name)
            .file_name()
            .map_or_else(|| name.to_owned(), |f| f.to_string_lossy().into_owned());
        // TRANSLATORS: {file} is a file's name; Settings chooses it again.
        return gettext("Not saved: Myna cannot reach {file}. Choose the file again")
            .replace("{file}", &file);
    }
    match error.kind() {
        io::ErrorKind::InvalidInput => gettext("Not saved: the output's file name is not valid"),
        io::ErrorKind::PermissionDenied => {
            gettext("Not saved: Myna is not allowed to use the folder Documents/Myna")
        }
        _ => gettext("Not saved: Myna cannot use the folder Documents/Myna"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myna_core::graphs::Output;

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

    fn home(tag: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("myna-deliver-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("Documents")).unwrap();
        home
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
    fn each_dictation_is_a_line_and_the_folder_is_made() {
        let home = home("append");
        let graph = setup(vec![file("d.txt"), file("d.txt")]);
        assert_eq!(save(Some(&home), &graph, "One. ").notice, None);
        assert_eq!(save(Some(&home), &graph, "Two.").notice, None);
        let text = std::fs::read_to_string(home.join("Documents/Myna/d.txt")).unwrap();
        assert_eq!(text, "One.\nTwo.\n", "one entry per dictation");
        std::fs::remove_dir_all(&home).unwrap();
    }

    fn picked(path: &Path, grant: &Path) -> Sink {
        graphs::picked_file(path, grant)
    }

    #[test]
    fn a_picked_file_is_written_where_it_was_granted_and_not_in_the_folder() {
        let home = home("picked");
        let grant = home.join("doc-1/caps.txt");
        std::fs::create_dir_all(grant.parent().unwrap()).unwrap();
        std::fs::write(&grant, "").unwrap();
        let graph = setup(vec![picked(Path::new("/home/u/Desktop/caps.txt"), &grant)]);
        assert_eq!(save(None, &graph, "One.").notice, None, "no home needed");
        assert_eq!(save(Some(&home), &graph, "Two.").notice, None);
        assert_eq!(std::fs::read_to_string(&grant).unwrap(), "One.\nTwo.\n");
        assert!(!home.join("Documents/Myna").exists());
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_picked_file_that_is_gone_says_which_and_is_not_made() {
        let home = home("gone");
        let grant = home.join("doc-1/caps.txt");
        let graph = setup(vec![picked(Path::new("/home/u/Desktop/caps.txt"), &grant)]);
        let report = save(Some(&home), &graph, "Hi.");
        assert_eq!(
            report.notice.as_deref(),
            Some("Not saved: Myna cannot reach caps.txt. Choose the file again")
        );
        assert!(!grant.exists());
        let relative = setup(vec![picked(Path::new("/x/y.txt"), Path::new("y.txt"))]);
        assert!(save(Some(&home), &relative, "Hi.").notice.is_some());
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_file_never_begins_with_a_line_break() {
        let home = home("lead");
        let graph = setup(vec![file("d.txt")]);
        assert_eq!(write(Some(&home), &graph, "\n").notice, None);
        assert_eq!(write(Some(&home), &graph, "\n\nOne.").notice, None);
        write(Some(&home), &graph, "\nTwo.\n");
        let text = std::fs::read_to_string(home.join("Documents/Myna/d.txt")).unwrap();
        assert_eq!(text, "One.\nTwo.\n", "only an empty file loses them");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_failure_is_reported_and_the_other_files_still_written() {
        let home = home("fail");
        let graph = setup(vec![file("../x"), file("ok.txt")]);
        let report = save(Some(&home), &graph, "Hi.");
        assert!(report.notice.is_some());
        let ok: Vec<_> = report.delivered.iter().map(|d| d.ok).collect();
        assert_eq!(ok, [false, true], "each file is recorded");
        assert_eq!(report.delivered[1].output, "file:ok.txt");
        assert!(home.join("Documents/Myna/ok.txt").exists());
        assert!(save(None, &setup(vec![file("a")]), "Hi.").notice.is_some());
        let missing = std::env::temp_dir().join("myna-deliver-no-such-home");
        assert!(save(Some(&missing), &setup(vec![file("a")]), "Hi.")
            .notice
            .is_some());
        assert_eq!(save(Some(&home), &graph, "  "), Report::default());
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_denied_folder_says_the_permission_is_off() {
        let denied = io::Error::from(io::ErrorKind::PermissionDenied);
        assert!(failure(&denied, ("a", None)).contains("not allowed"));
        assert!(
            !failure(&io::Error::from(io::ErrorKind::NotFound), ("a", None))
                .contains("not allowed")
        );
    }

    struct Said(std::sync::Mutex<Vec<(String, Option<String>)>>, bool);

    #[async_trait::async_trait]
    impl Speaker for Said {
        async fn speak(&self, text: &str, language: Option<&str>) -> Result<(), SpeakError> {
            if self.1 {
                return Err(SpeakError::Unavailable("none".into()));
            }
            self.0
                .lock()
                .unwrap()
                .push((text.into(), language.map(str::to_owned)));
            Ok(())
        }
    }

    #[tokio::test]
    async fn read_aloud_uses_the_language_it_is_given() {
        let said = Said(Default::default(), false);
        let graph = setup(vec![Sink::Speak]);
        assert!(speak(&said, &setup(vec![Sink::Type]), None, "Hi.")
            .await
            .delivered
            .is_empty());
        speak(&said, &graph, Some("fr"), "Un.").await;
        let report = speak(&said, &graph, Some("pt-BR"), "Dois.").await;
        speak(&said, &graph, None, "  ").await;
        assert_eq!(
            *said.0.lock().unwrap(),
            [
                ("Un.".to_owned(), Some("fr".to_owned())),
                ("Dois.".to_owned(), Some("pt".to_owned())),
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
        let said = Said(Default::default(), true);
        let report = speak(&said, &setup(vec![Sink::Speak]), None, "Hi.").await;
        assert!(report.notice.unwrap().starts_with("Not spoken"));
        assert!(!report.delivered[0].ok);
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
        let held = Held(Default::default(), false);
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
        let held = Held(Default::default(), true);
        let report = copy(&held, &setup(vec![Sink::Clipboard]), "Hi.").await;
        assert!(report.notice.unwrap().starts_with("Not copied"));
        assert!(!report.delivered[0].ok);
    }
}
