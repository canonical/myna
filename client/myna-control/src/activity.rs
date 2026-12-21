//! What a runtime is doing on Myna's behalf: an install, a removal, a
//! connect. A runtime reports each as an [`Activity`] while it runs.
//!
//! A runtime may make a provider visible before the activity that made it has
//! finished: an install connects the provider early, then fetches the model
//! and only at the end applies it to Myna. Setting up waits for such an
//! activity before acting on what it sees, and an apply shows what its
//! privileged plan is waiting on; a model download above all.

use std::fmt;

/// What an activity does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ActivityKind {
    /// It installs a provider.
    Install,
    /// Anything else.
    #[default]
    Other,
}

/// Where an activity stands, in the words every runtime shares.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ActivityState {
    #[default]
    Running,
    Done,
    /// It ended in an error.
    Error,
    /// It failed and what it did was rolled back.
    Undone,
    /// It is held back and does not run.
    Held,
}

impl fmt::Display for ActivityState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Running => "Doing",
            Self::Done => "Done",
            Self::Error => "Error",
            Self::Undone => "Undone",
            Self::Held => "Hold",
        })
    }
}

/// Where one download of an activity stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TransferState {
    /// Queued behind another.
    Waiting,
    Running,
    Done,
    #[default]
    Other,
}

/// One download an activity makes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Transfer {
    pub state: TransferState,
    /// A speech model's component, rather than the provider itself.
    pub component: bool,
    /// What it fetches: a component's name or a provider's.
    pub label: String,
    pub done: u64,
    pub total: u64,
}

/// One activity as a runtime reports it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    pub id: String,
    pub kind: ActivityKind,
    pub summary: String,
    /// Whether the runtime has finished with it, well or not.
    pub ready: bool,
    pub state: ActivityState,
    /// Why it failed, once ready.
    pub err: Option<String>,
    /// The names its summary mentions, as the runtime writes them.
    pub mentions: Vec<String>,
    /// The providers its steps affect besides those the summary names.
    pub affects: Vec<String>,
    pub transfers: Vec<Transfer>,
}

impl Activity {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn summary(&self) -> &str {
        &self.summary
    }

    /// Whether the runtime has finished with it, well or not.
    pub fn ready(&self) -> bool {
        self.ready
    }

    pub fn state(&self) -> ActivityState {
        self.state
    }

    /// Why it failed, once ready.
    pub fn err(&self) -> Option<&str> {
        self.err.as_deref()
    }

    fn mentions_any<S: AsRef<str>>(&self, providers: &[S]) -> bool {
        self.mentions
            .iter()
            .any(|word| providers.iter().any(|provider| provider.as_ref() == word))
    }

    /// How much of its downloads has arrived, in percent of what they
    /// announce or of `expected_bytes`, whichever is more: a component's size
    /// is announced only once its step starts. The share holds between one
    /// download and the next, while one has no bytes yet and while mounting
    /// follows, so a page showing it never loses its place; None only while
    /// the activity has no download.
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
    /// with no bytes to count, served from a cache or not started, shows 1/1
    /// and adds nothing.
    pub fn downloads(&self) -> Downloads {
        let mut downloads = Downloads::default();
        let mut queued = false;
        for transfer in &self.transfers {
            downloads.any = true;
            if transfer.total > 1 {
                downloads.total += transfer.total;
                downloads.done += if transfer.state == TransferState::Done {
                    transfer.total
                } else {
                    transfer.done.min(transfer.total)
                };
            }
            match transfer.state {
                TransferState::Running => {
                    downloads.fetching = true;
                    downloads.fetching_component = transfer.component;
                    queued = false;
                }
                TransferState::Waiting if !downloads.fetching || queued => {
                    downloads.fetching = true;
                    downloads.fetching_component = transfer.component;
                    queued = true;
                }
                TransferState::Waiting | TransferState::Done | TransferState::Other => {}
            }
        }
        downloads
    }

    /// Whether it changes one of `providers`. A runtime writes names in
    /// summaries in several ways (quoted, as plugs and slots, as components),
    /// so any run of name characters counts, and its steps name what they
    /// affect too.
    pub fn concerns<S: AsRef<str>>(&self, providers: &[S]) -> bool {
        self.mentions_any(providers)
            || self
                .affects
                .iter()
                .any(|name| providers.iter().any(|provider| provider.as_ref() == name))
    }

    /// Its download while one runs, else its summary.
    pub fn progress(&self) -> ApplyProgress {
        let download = self.transfers.iter().find(|transfer| {
            transfer.state == TransferState::Running
                && transfer.total > 0
                && !transfer.label.is_empty()
        });
        match download {
            Some(transfer) => {
                // A component's label is `provider+component`, a provider's
                // its name.
                let name = transfer
                    .label
                    .split_once('+')
                    .map_or(transfer.label.as_str(), |(_, component)| component);
                ApplyProgress::Download {
                    name: name.to_owned(),
                    done: transfer.done.min(transfer.total),
                    total: transfer.total,
                }
            }
            None => ApplyProgress::Change {
                summary: self.summary.clone(),
            },
        }
    }
}

/// What an activity's downloads have fetched so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Downloads {
    /// Bytes that arrived over every sized download, finished ones in full.
    pub done: u64,
    /// Bytes the sized downloads announce so far: a component announces its
    /// size only once its download starts.
    pub total: u64,
    /// The activity has a download at all.
    pub any: bool,
    /// A download has not finished: it runs, or waits behind the one running.
    pub fetching: bool,
    /// What the unfinished download fetches, the model component or the
    /// provider.
    pub fetching_component: bool,
}

/// The unfinished activity installing `provider`, started here or anywhere
/// else. Only the summary names the installed provider: an install's steps
/// may name others, such as the connection it makes.
pub fn pending_install<'a>(activities: &'a [Activity], provider: &str) -> Option<&'a Activity> {
    activities.iter().find(|activity| {
        activity.kind == ActivityKind::Install && activity.mentions_any(&[provider])
    })
}

/// The install of `provider` that failed last, when `history` ends there: the
/// newest install of it ended as an error or was undone. One that finished
/// well, or none, is no failure to report.
pub fn failed_install<'a>(history: &'a [Activity], provider: &str) -> Option<&'a Activity> {
    history
        .iter()
        .rev()
        .find(|activity| {
            activity.kind == ActivityKind::Install && activity.mentions_any(&[provider])
        })
        .filter(|activity| {
            activity.ready && matches!(activity.state, ActivityState::Error | ActivityState::Undone)
        })
}

/// What an apply on one backend is waiting on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApplyProgress {
    /// Fetching `name`, a component such as `model-small` or a provider.
    Download { name: String, done: u64, total: u64 },
    /// Any other step, as the runtime summarises the activity.
    Change { summary: String },
}

/// The first activity on `provider` still running: its download while one
/// runs, else its summary.
pub fn apply_progress(activities: &[Activity], provider: &str) -> Option<ApplyProgress> {
    activities
        .iter()
        .find(|activity| activity.concerns(&[provider]))
        .map(Activity::progress)
}
