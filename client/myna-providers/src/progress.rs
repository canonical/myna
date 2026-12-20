//! What a running step reports and what can stop it, for whoever shows it.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};

use myna_core::activity::Kind;
use myna_graphs::text_wire::StepProgress;
use tokio::sync::Notify;

/// How a phase ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    Done,
    Failed,
    Skipped,
}

/// Where steps and outputs report a long wait and where the user can end
/// one: the daemon's tracker; a command line has none.
pub trait Progress: Send + Sync {
    fn begin(&self, kind: Kind, name: &str);

    /// What the running step says it is doing.
    fn report(&self, step: &StepProgress);

    fn end(&self, ending: Ending);

    /// Whether the user skipped the step called `name` earlier on.
    fn was_skipped(&self, name: &str) -> bool;

    /// Resolves when the user skips the step now running.
    fn skipped(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;

    /// Whether the user gave the whole dictation up.
    fn cancelled(&self) -> bool;
}

/// Whether the user gave the dictation under way up. Shared with whatever
/// has to stop what it is doing: the controller, which owns the microphone,
/// and the pipeline, which owns the steps and the outputs.
#[derive(Debug, Default)]
pub struct Cancel {
    set: AtomicBool,
    wake: Notify,
}

impl Cancel {
    pub fn is_set(&self) -> bool {
        self.set.load(Ordering::SeqCst)
    }

    pub fn set(&self) {
        self.set.store(true, Ordering::SeqCst);
        self.wake.notify_waiters();
    }

    /// A new dictation: the last one's cancel is no longer news.
    pub fn clear(&self) {
        self.set.store(false, Ordering::SeqCst);
    }

    /// Resolves once the dictation is cancelled.
    pub async fn wait(&self) {
        loop {
            let woken = self.wake.notified();
            tokio::pin!(woken);
            woken.as_mut().enable();
            if self.is_set() {
                return;
            }
            woken.await;
        }
    }
}
