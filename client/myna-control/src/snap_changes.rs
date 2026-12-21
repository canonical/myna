//! The snapd changes still running, as `GET /v2/changes?select=in-progress`
//! lists them, read as the user.
//!
//! snapd makes a connection visible before the change that made it has
//! finished: an install auto-connects `myna:backend` early, then fetches the
//! model and only at the end applies the mount to Myna's namespace. Setting up
//! waits for such a change before acting on what it sees, and an apply shows
//! what its privileged plan is waiting on; a model download above all.

use serde::Deserialize;

fn names<S: AsRef<str>>(summary: &str, snaps: &[S]) -> bool {
    summary
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'))
        .any(|word| snaps.iter().any(|snap| snap.as_ref() == word))
}

/// A change as `GET /v2/changes?select=in-progress` lists it.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct ChangeInProgress {
    #[serde(default)]
    id: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    ready: bool,
    #[serde(default)]
    status: String,
    #[serde(default)]
    err: Option<String>,
    summary: String,
    #[serde(default)]
    tasks: Vec<ChangeTask>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
struct ChangeTask {
    kind: String,
    status: String,
    #[serde(default)]
    progress: TaskProgress,
    #[serde(default)]
    data: TaskData,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
struct TaskProgress {
    #[serde(default)]
    label: String,
    #[serde(default)]
    done: u64,
    #[serde(default)]
    total: u64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
struct TaskData {
    #[serde(default, rename = "affected-snaps")]
    affected_snaps: Vec<String>,
}

impl ChangeInProgress {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn summary(&self) -> &str {
        &self.summary
    }

    /// Whether snapd has finished with it, well or not.
    pub fn ready(&self) -> bool {
        self.ready
    }

    /// snapd's word for where it stands: `Doing`, `Done`, `Error`, `Undone`.
    pub fn status(&self) -> &str {
        &self.status
    }

    /// Why it failed, once ready.
    pub fn err(&self) -> Option<&str> {
        self.err.as_deref()
    }

    /// How much of its downloads has arrived, in percent of what they
    /// announce or of `expected_bytes`, whichever is more: a component's size
    /// is announced only once its task starts. The share holds between one
    /// download and the next, while one has no bytes yet and while mounting
    /// follows, so a page showing it never loses its place; None only while
    /// the change has no download.
    pub fn download_percent(&self, expected_bytes: u64) -> Option<u8> {
        let downloads = self.downloads();
        downloads.any.then(|| {
            let percent = u128::from(downloads.done) * 100
                / u128::from(downloads.total.max(expected_bytes).max(1));
            u8::try_from(percent.min(100)).unwrap_or(100)
        })
    }

    /// What its downloads have fetched, counting a finished download in full
    /// so the sum never falls between one download and the next. A download
    /// with no bytes to count, served from snapd's cache or not started, shows
    /// 1/1 and adds nothing.
    pub fn downloads(&self) -> Downloads {
        let mut downloads = Downloads::default();
        let mut queued = false;
        for task in self
            .tasks
            .iter()
            .filter(|task| task.kind.starts_with("download-"))
        {
            downloads.any = true;
            if task.progress.total > 1 {
                downloads.total += task.progress.total;
                downloads.done += if task.status == "Done" {
                    task.progress.total
                } else {
                    task.progress.done.min(task.progress.total)
                };
            }
            let component = task.kind == "download-component";
            match task.status.as_str() {
                "Doing" => {
                    downloads.fetching = true;
                    downloads.fetching_component = component;
                    queued = false;
                }
                "Do" if !downloads.fetching || queued => {
                    downloads.fetching = true;
                    downloads.fetching_component = component;
                    queued = true;
                }
                _ => {}
            }
        }
        downloads
    }

    /// Whether it changes one of `snaps`. snapd writes names in summaries
    /// quoted (`Install "myna-parakeet" snap`), as plugs and slots
    /// (`Connect myna:backend to myna-parakeet:provider`) or as components
    /// (`myna-parakeet+model`), so any run of snap-name characters counts.
    /// Its tasks name the snaps they affect too; snapd's `for=` filter does
    /// not match a `snapctl-install` change, so this is decided here.
    pub fn concerns<S: AsRef<str>>(&self, snaps: &[S]) -> bool {
        names(&self.summary, snaps)
            || self.tasks.iter().any(|task| {
                task.data
                    .affected_snaps
                    .iter()
                    .any(|name| snaps.iter().any(|snap| snap.as_ref() == name))
            })
    }

    /// Its download while one runs, else its summary.
    pub fn progress(&self) -> ApplyProgress {
        let download = self.tasks.iter().find(|task| {
            task.status == "Doing"
                && task.kind.starts_with("download-")
                && task.progress.total > 0
                && !task.progress.label.is_empty()
        });
        match download {
            Some(task) => {
                // A component's label is `snap+component`, a snap's its name.
                let label = task.progress.label.as_str();
                let name = label
                    .split_once('+')
                    .map_or(label, |(_, component)| component);
                ApplyProgress::Download {
                    name: name.to_owned(),
                    done: task.progress.done.min(task.progress.total),
                    total: task.progress.total,
                }
            }
            None => ApplyProgress::Change {
                summary: self.summary.clone(),
            },
        }
    }
}

/// What a change's downloads have fetched so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Downloads {
    /// Bytes that arrived over every sized download, finished ones in full.
    pub done: u64,
    /// Bytes the sized downloads announce so far: a component announces its
    /// size only once its task starts.
    pub total: u64,
    /// The change has a download task at all.
    pub any: bool,
    /// A download has not finished: it runs, or waits behind the one running.
    pub fetching: bool,
    /// What the unfinished download fetches, the model component or the snap.
    pub fetching_component: bool,
}

/// The `result` of `GET /v2/changes/{id}`.
pub fn parse_change(result: serde_json::Value) -> Result<ChangeInProgress, String> {
    serde_json::from_value(result).map_err(|error| error.to_string())
}

/// The unfinished change installing `snap`, started here or anywhere else.
/// Only the summary names the installed snap: an install's tasks may name
/// others, such as the plug its auto-connect touches.
pub fn pending_install<'a>(
    changes: &'a [ChangeInProgress],
    snap: &str,
) -> Option<&'a ChangeInProgress> {
    changes
        .iter()
        .find(|change| change.kind == "install-snap" && names(&change.summary, &[snap]))
}

/// The `result` of a changes listing, without the changes snapd has
/// finished: `select=in-progress` still lists a held one, `Hold` and ready.
pub fn parse_changes(result: serde_json::Value) -> Result<Vec<ChangeInProgress>, String> {
    serde_json::from_value::<Vec<ChangeInProgress>>(result)
        .map(|changes| changes.into_iter().filter(|change| !change.ready).collect())
        .map_err(|error| error.to_string())
}

/// The `result` of a changes listing as it stands, finished changes too:
/// `select=all`, oldest first.
pub fn parse_history(result: serde_json::Value) -> Result<Vec<ChangeInProgress>, String> {
    serde_json::from_value(result).map_err(|error| error.to_string())
}

/// The install of `snap` that failed last, when snapd's `history` ends there:
/// the newest install of it ended as an error or was undone. One that
/// finished well, or none, is no failure to report.
pub fn failed_install<'a>(
    history: &'a [ChangeInProgress],
    snap: &str,
) -> Option<&'a ChangeInProgress> {
    history
        .iter()
        .rev()
        .find(|change| change.kind == "install-snap" && names(&change.summary, &[snap]))
        .filter(|change| change.ready && matches!(change.status(), "Error" | "Undone"))
}

/// What an apply on one backend is waiting on in snapd.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApplyProgress {
    /// Fetching `name`, a component such as `model-small` or a snap.
    Download { name: String, done: u64, total: u64 },
    /// Any other step, as snapd summarises the change.
    Change { summary: String },
}

/// The first change on `snap` still running: its download while one runs,
/// else its summary.
pub fn apply_progress(changes: &[ChangeInProgress], snap: &str) -> Option<ApplyProgress> {
    changes
        .iter()
        .find(|change| change.concerns(&[snap]))
        .map(ChangeInProgress::progress)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(tasks: &[(&str, &str, u64, u64)]) -> ChangeInProgress {
        let tasks: Vec<_> = tasks
            .iter()
            .map(|(kind, status, done, total)| {
                serde_json::json!({"kind": kind, "status": status,
                    "progress": {"label": "", "done": done, "total": total}})
            })
            .collect();
        parse_change(
            serde_json::json!({"id": "1", "kind": "install-snap", "ready": false,
            "status": "Doing", "summary": "Install", "tasks": tasks}),
        )
        .unwrap()
    }

    #[test]
    fn a_download_with_one_byte_to_count_adds_nothing() {
        let one = change(&[("download-snap", "Done", 1, 1)]).downloads();
        assert_eq!((one.done, one.total), (0, 0));
        assert!(one.any && !one.fetching);
        let two = change(&[("download-snap", "Done", 2, 2)]).downloads();
        assert_eq!((two.done, two.total), (2, 2));
    }

    #[test]
    fn a_download_that_is_waiting_is_fetching_what_it_will() {
        let waiting = change(&[("download-snap", "Do", 0, 1)]).downloads();
        assert!(waiting.fetching && !waiting.fetching_component);
        let model = change(&[("download-component", "Do", 0, 1)]).downloads();
        assert!(model.fetching && model.fetching_component);
        assert!(
            !change(&[("download-snap", "Done", 5, 5)])
                .downloads()
                .fetching
        );
    }

    #[test]
    fn the_download_that_runs_is_the_one_fetched_not_those_waiting_behind_it() {
        let after_running = change(&[
            ("download-component", "Doing", 5, 50),
            ("download-snap", "Do", 0, 1),
        ])
        .downloads();
        assert!(after_running.fetching_component);
        let before_running = change(&[
            ("download-snap", "Do", 0, 1),
            ("download-component", "Doing", 5, 50),
        ])
        .downloads();
        assert!(before_running.fetching_component);
        let snap_runs = change(&[
            ("download-component", "Do", 0, 1),
            ("download-snap", "Doing", 5, 50),
        ])
        .downloads();
        assert!(snap_runs.fetching && !snap_runs.fetching_component);
    }

    #[test]
    fn of_those_waiting_the_last_is_the_one_named() {
        let waiting = change(&[
            ("download-component", "Do", 0, 1),
            ("download-snap", "Do", 0, 1),
        ])
        .downloads();
        assert!(waiting.fetching && !waiting.fetching_component);
    }
}
