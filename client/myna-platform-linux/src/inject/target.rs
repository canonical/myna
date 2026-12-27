//! The [`Target`] every backend hands out: what may be written, when text is
//! held through a focus blip, and what a secure field never gets. How a write
//! reaches the field is the backend's [`Wire`].

use std::collections::VecDeque;
use std::sync::Arc;

use async_trait::async_trait;
use futures_util::stream::BoxStream;

use super::field::FieldState;
use super::lease::{Breaks, Retired, Standing};
use super::{FocusEvent, InjectError, Target};

/// How a write the backend delivered went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Wrote {
    Yes,
    /// Refused unwritten: focus changed after the state this write was based
    /// on, and the change is recorded by now.
    Stale,
}

/// A backend's way to the field, for one lease.
#[async_trait]
pub(super) trait Wire: Send {
    /// Whether the input method stopped being ours, which ends `lease`.
    async fn taken(&mut self, _lease: u64) -> Result<bool, InjectError> {
        Ok(false)
    }

    /// The writes after this one are based on the focus recorded by now.
    fn observe(&mut self) {}

    async fn commit(&mut self, text: &str) -> Result<Wrote, InjectError>;

    /// Show `text` as the preedit; whether one is showing now.
    async fn show_preedit(&mut self, text: &str) -> bool;

    async fn hide_preedit(&mut self);

    /// The lease is over: give back what acquiring took.
    async fn hand_back(&mut self, retired: Retired);
}

/// One utterance's hold on the field: writes only while its lease is held.
pub(super) struct HeldTarget<W> {
    state: Arc<FieldState>,
    lease: u64,
    wire: W,
    /// True while a preedit region is showing in the target (so `commit` and
    /// release clear it exactly when needed).
    preedit_active: bool,
    /// What is not written yet, in order: focus was away with no activation.
    held: VecDeque<Held>,
}

enum Held {
    Commit(String),
    /// Only ever the last one asked for, shown once what is before it lands.
    Preedit(String),
}

impl<W> std::fmt::Debug for HeldTarget<W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HeldTarget")
            .field("lease", &self.lease)
            .finish_non_exhaustive()
    }
}

impl<W: Wire> HeldTarget<W> {
    pub(super) fn new(state: &Arc<FieldState>, lease: u64, wire: W) -> Self {
        Self {
            state: Arc::clone(state),
            lease,
            wire,
            preedit_active: false,
            held: VecDeque::new(),
        }
    }

    /// Clear the preedit if one is up and still ours. Best-effort; focus-out
    /// already discards it.
    async fn hide_preedit(&mut self) {
        if std::mem::take(&mut self.preedit_active) && self.state.holds(self.lease) {
            self.wire.hide_preedit().await;
        }
    }

    /// Forget a held hypothesis; text is kept.
    fn drop_held_preedit(&mut self) {
        self.held.retain(|held| matches!(held, Held::Commit(_)));
    }

    /// Write what is held once focus allows it; with `sure`, wait out a blip
    /// that may still turn out to be a loss. Text stays held when it does not
    /// wait, and is dropped with any error.
    async fn deliver(&mut self, sure: bool) -> Result<(), InjectError> {
        loop {
            self.wire.observe();
            match self.state.standing(self.lease, sure).await {
                Standing::Unsure => {
                    self.drop_held_preedit();
                    return Ok(());
                }
                Standing::Lost => {
                    self.held.clear();
                    myna_core::dbg_log!("inject", "commit REFUSED: focus lost");
                    return Err(InjectError::FocusLost);
                }
                Standing::Held => {}
            }
            match self.flush().await {
                Ok(Wrote::Yes) => return Ok(()),
                Ok(Wrote::Stale) => {}
                Err(err) => {
                    self.held.clear();
                    return Err(err);
                }
            }
        }
    }

    async fn flush(&mut self) -> Result<Wrote, InjectError> {
        while let Some(held) = self.held.pop_front() {
            match held {
                Held::Commit(text) => {
                    if self.write(&text).await? == Wrote::Stale {
                        self.held.push_front(Held::Commit(text));
                        return Ok(Wrote::Stale);
                    }
                }
                Held::Preedit(text) => self.show_preedit(&text).await,
            }
        }
        Ok(Wrote::Yes)
    }

    async fn write(&mut self, text: &str) -> Result<Wrote, InjectError> {
        // A commit clears the preedit region (contract injector.md): the
        // volatile tail is superseded by stable text. The text goes first:
        // IBus's Wayland frontend turns each signal into its own
        // input-method transaction, and a client that acknowledges the
        // cleared preedit in between makes the compositor drop the commit
        // as stale. Clearing after the commit is safe there because
        // text-input-v3 drops the preedit with the commit. GTK, Qt and XIM
        // keep the preedit on CommitText, so the trailing hide is required.
        if !self.state.holds(self.lease) {
            myna_core::dbg_log!("inject", "commit REFUSED: focus lost");
            self.preedit_active = false;
            return Err(InjectError::FocusLost);
        }
        if text.is_empty() {
            self.hide_preedit().await;
            return Ok(Wrote::Yes);
        }
        // The content type can change after `acquire` (I5, FR-021).
        let content_type = self.state.content_type();
        if content_type.is_secure() {
            myna_core::dbg_log!("inject", "commit REFUSED: secure field {content_type:?}");
            self.hide_preedit().await;
            return Err(InjectError::SecureField);
        }
        self.state.wrote(self.lease);
        // Read at delivery, not acquisition: the Settings switch applies
        // even to a running dictation and to text held through a focus blip.
        // Ordinary streaming commits need no keyfile I/O or file monitor.
        let breaks = if super::lease::has_break(text)
            && (content_type.chat_like() || content_type.is_terminal())
        {
            let store = myna_settings::settings::Store::open();
            let flag = |key, default| {
                store
                    .as_ref()
                    .and_then(|store| store.flag(key))
                    .unwrap_or(default)
            };
            let defaults = Breaks::default();
            Breaks {
                chat: flag(myna_settings::settings::KEY_CHAT_NEWLINES, defaults.chat),
                terminal: flag(
                    myna_settings::settings::KEY_TERMINAL_NEWLINES,
                    defaults.terminal,
                ),
            }
        } else {
            Breaks::default()
        };
        let folded = content_type.fold(text, breaks);
        match self.wire.commit(&folded).await {
            Ok(Wrote::Yes) => {}
            Err(InjectError::SecureField) => {
                self.hide_preedit().await;
                return Err(InjectError::SecureField);
            }
            other => return other,
        }
        self.hide_preedit().await;
        Ok(Wrote::Yes)
    }

    async fn show_preedit(&mut self, text: &str) {
        if !self.state.holds(self.lease) {
            myna_core::dbg_log!("inject", "preedit REFUSED: focus lost");
            return;
        }
        // Same guard as `commit` (F2/I5): never render even volatile text into
        // a known-secure field — preedit is still text in the target.
        let content_type = self.state.content_type();
        if content_type.is_secure() {
            myna_core::dbg_log!("inject", "preedit REFUSED: secure field {content_type:?}");
            return;
        }
        if text.is_empty() {
            self.hide_preedit().await;
            return;
        }
        self.state.wrote(self.lease);
        self.preedit_active |= self.wire.show_preedit(text).await;
    }
}

#[async_trait]
impl<W: Wire + 'static> Target for HeldTarget<W> {
    async fn commit(&mut self, text: &str) -> Result<(), InjectError> {
        // Before anything is held: held text would otherwise wait out a focus
        // blip that never ends.
        if self.wire.taken(self.lease).await? {
            self.held.clear();
            return Err(InjectError::FocusLost);
        }
        self.held.push_back(Held::Commit(text.to_owned()));
        self.deliver(false).await
    }

    async fn set_preedit(&mut self, text: &str) {
        self.wire.observe();
        match self.state.standing(self.lease, false).await {
            Standing::Held if self.held.is_empty() => self.show_preedit(text).await,
            Standing::Held | Standing::Unsure => {
                self.drop_held_preedit();
                self.held.push_back(Held::Preedit(text.to_owned()));
            }
            Standing::Lost => self.drop_held_preedit(),
        }
    }

    fn activated(&self) {
        self.state.activated(Some(self.lease));
    }

    fn char_before_cursor(&self) -> Option<char> {
        self.state.before_cursor(self.lease)
    }

    fn focus_events(&self) -> BoxStream<'static, FocusEvent> {
        self.state.loss(self.lease)
    }

    /// Flushes any commit held for a blip, clears the preedit, and hands back
    /// what acquiring took unless a newer lease superseded this one.
    async fn release(mut self: Box<Self>) -> Result<(), InjectError> {
        let taken = self.wire.taken(self.lease).await;
        self.drop_held_preedit();
        let result = if self.held.is_empty() {
            Ok(())
        } else {
            match taken {
                Err(err) => Err(err),
                Ok(false) => self.deliver(true).await,
                Ok(true) => Err(InjectError::FocusLost),
            }
        };
        // Retired first: handing back focuses our engine out.
        let retired = self.state.retire(self.lease);
        if std::mem::take(&mut self.preedit_active) && retired == Retired::Held {
            self.wire.hide_preedit().await;
        }
        self.wire.hand_back(retired).await;
        result
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    /// What a backend was asked to do, and whether a commit of it costs the
    /// lease its field.
    #[derive(Default)]
    struct Calls {
        shown: u32,
        hidden: u32,
        handed_back: u32,
        lose_on_commit: Option<(Arc<FieldState>, u64)>,
    }

    struct Rec(Arc<Mutex<Calls>>);

    #[async_trait]
    impl Wire for Rec {
        async fn commit(&mut self, _text: &str) -> Result<Wrote, InjectError> {
            if let Some((state, lease)) = &self.0.lock().unwrap().lose_on_commit {
                state.lost(*lease);
            }
            Ok(Wrote::Yes)
        }
        async fn show_preedit(&mut self, _text: &str) -> bool {
            self.0.lock().unwrap().shown += 1;
            true
        }
        async fn hide_preedit(&mut self) {
            self.0.lock().unwrap().hidden += 1;
        }
        async fn hand_back(&mut self, _retired: Retired) {
            self.0.lock().unwrap().handed_back += 1;
        }
    }

    fn target() -> (Box<dyn Target>, Arc<FieldState>, u64, Arc<Mutex<Calls>>) {
        let state = Arc::new(FieldState::new());
        let lease = state.mint();
        let calls = Arc::new(Mutex::new(Calls::default()));
        let target = HeldTarget::new(&state, lease, Rec(Arc::clone(&calls)));
        (Box::new(target), state, lease, calls)
    }

    fn hidden(calls: &Arc<Mutex<Calls>>) -> u32 {
        calls.lock().unwrap().hidden
    }

    #[tokio::test]
    async fn a_commit_hides_the_preedit_it_replaces() {
        let (mut target, _state, _lease, calls) = target();
        target.set_preedit("hel").await;
        target.commit("hello").await.unwrap();
        assert_eq!(hidden(&calls), 1);
    }

    #[tokio::test]
    async fn a_commit_with_no_preedit_up_hides_nothing() {
        let (mut target, _state, _lease, calls) = target();
        target.commit("hello").await.unwrap();
        target.commit("").await.unwrap();
        assert_eq!(hidden(&calls), 0);
    }

    #[tokio::test]
    async fn a_preedit_is_not_hidden_in_a_field_that_is_no_longer_ours() {
        let (mut target, state, lease, calls) = target();
        target.set_preedit("hel").await;
        calls.lock().unwrap().lose_on_commit = Some((state, lease));
        target.commit("hello").await.unwrap();
        assert_eq!(hidden(&calls), 0, "the field is another's now");
    }

    #[tokio::test]
    async fn releasing_hides_a_preedit_that_is_up() {
        let (mut target, _state, _lease, calls) = target();
        target.set_preedit("hel").await;
        target.release().await.unwrap();
        let calls = calls.lock().unwrap();
        assert_eq!((calls.hidden, calls.handed_back), (1, 1));
    }

    #[tokio::test]
    async fn releasing_with_no_preedit_up_hides_nothing() {
        let (target, _state, _lease, calls) = target();
        target.release().await.unwrap();
        assert_eq!(hidden(&calls), 0);
        assert_eq!(calls.lock().unwrap().handed_back, 1);
    }

    #[tokio::test]
    async fn releasing_a_lost_lease_leaves_its_preedit_alone() {
        let (mut target, state, lease, calls) = target();
        target.set_preedit("hel").await;
        state.lost(lease);
        target.release().await.unwrap();
        assert_eq!(hidden(&calls), 0, "focus-out discarded it already");
    }

    #[tokio::test]
    async fn releasing_a_superseded_lease_leaves_its_preedit_alone() {
        let (mut target, state, _lease, calls) = target();
        target.set_preedit("hel").await;
        state.mint();
        target.release().await.unwrap();
        assert_eq!(hidden(&calls), 0, "the next lease's field is not ours");
    }
}
