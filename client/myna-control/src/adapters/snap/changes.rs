//! snapd's changes, `GET /v2/changes` and `GET /v2/changes/{id}`, read as the
//! user and turned into the runtime-neutral [`Activity`].

use serde::Deserialize;

use crate::activity::{Activity, ActivityKind, ActivityState, Transfer, TransferState};

fn words(summary: &str) -> Vec<String> {
    summary
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'))
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

/// A change as snapd lists it.
#[derive(Clone, Debug, Deserialize)]
struct Change {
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

#[derive(Clone, Debug, Deserialize)]
struct ChangeTask {
    kind: String,
    status: String,
    #[serde(default)]
    progress: TaskProgress,
    #[serde(default)]
    data: TaskData,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct TaskProgress {
    #[serde(default)]
    label: String,
    #[serde(default)]
    done: u64,
    #[serde(default)]
    total: u64,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct TaskData {
    #[serde(default, rename = "affected-snaps")]
    affected_snaps: Vec<String>,
}

impl From<Change> for Activity {
    fn from(change: Change) -> Self {
        let state = match change.status.as_str() {
            "Done" => ActivityState::Done,
            "Error" => ActivityState::Error,
            "Undone" => ActivityState::Undone,
            "Hold" => ActivityState::Held,
            _ => ActivityState::Running,
        };
        let transfers = change
            .tasks
            .iter()
            .filter(|task| task.kind.starts_with("download-"))
            .map(|task| Transfer {
                state: match task.status.as_str() {
                    "Doing" => TransferState::Running,
                    "Do" => TransferState::Waiting,
                    "Done" => TransferState::Done,
                    _ => TransferState::Other,
                },
                component: task.kind == "download-component",
                label: task.progress.label.clone(),
                done: task.progress.done,
                total: task.progress.total,
            })
            .collect();
        Self {
            id: change.id,
            kind: if change.kind == "install-snap" {
                ActivityKind::Install
            } else {
                ActivityKind::Other
            },
            mentions: words(&change.summary),
            summary: change.summary,
            ready: change.ready,
            state,
            err: change.err,
            affects: change
                .tasks
                .into_iter()
                .flat_map(|task| task.data.affected_snaps)
                .collect(),
            transfers,
        }
    }
}

/// The `result` of `GET /v2/changes/{id}`.
pub fn parse_change(result: serde_json::Value) -> Result<Activity, String> {
    serde_json::from_value::<Change>(result)
        .map(Activity::from)
        .map_err(|error| error.to_string())
}

/// The `result` of a changes listing, without the changes snapd has
/// finished: `select=in-progress` still lists a held one, `Hold` and ready.
pub fn parse_changes(result: serde_json::Value) -> Result<Vec<Activity>, String> {
    serde_json::from_value::<Vec<Change>>(result)
        .map(|changes| {
            changes
                .into_iter()
                .filter(|change| !change.ready)
                .map(Activity::from)
                .collect()
        })
        .map_err(|error| error.to_string())
}

/// The `result` of a changes listing as it stands, finished changes too:
/// `select=all`, oldest first.
pub fn parse_history(result: serde_json::Value) -> Result<Vec<Activity>, String> {
    serde_json::from_value::<Vec<Change>>(result)
        .map(|changes| changes.into_iter().map(Activity::from).collect())
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(tasks: &[(&str, &str, u64, u64)]) -> Activity {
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
        let provider_runs = change(&[
            ("download-component", "Do", 0, 1),
            ("download-snap", "Doing", 5, 50),
        ])
        .downloads();
        assert!(provider_runs.fetching && !provider_runs.fetching_component);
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
