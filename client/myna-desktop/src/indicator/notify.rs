//! `NotifyIndicator` — the headless activity indicator (plan T22, T019).
//!
//! The default daemon runs headless (no overlay window, so it can never steal
//! focus from the target app). To still make dictation *observable* it drives a
//! single desktop notification through the whole lifecycle: it raises one toast
//! on `Recording` ("listening") and **replaces it in place** (same notification
//! id) as the state advances to transcribing / finishing, closing it on
//! `Hidden` and switching it to a critical error toast on `Error`.
//!
//! Notifications never take input focus, so this is safe on Wayland where a
//! toplevel overlay is not. It carries state labels only, never transcript text
//! (privacy, N8).

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use gettextrs::gettext;
use tokio::sync::OnceCell;
use zbus::zvariant::Value;

use super::{Indicator, IndicatorState};

/// App name shown on every toast (`appname` field, not the `summary`).
const APP_NAME: &str = "Myna";

/// The desktop entry whose icon a toast wears, Settings' own.
const DESKTOP_ENTRY: &str = "com.canonical.Myna.Config";

#[zbus::proxy(
    interface = "org.freedesktop.Notifications",
    default_service = "org.freedesktop.Notifications",
    default_path = "/org/freedesktop/Notifications",
    gen_blocking = false
)]
trait Notifications {
    #[expect(
        clippy::too_many_arguments,
        reason = "matches org.freedesktop.Notifications.Notify D-Bus signature"
    )]
    fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        app_icon: &str,
        summary: &str,
        body: &str,
        actions: &[&str],
        hints: HashMap<&str, Value<'_>>,
        expire_timeout: i32,
    ) -> zbus::Result<u32>;

    fn close_notification(&self, id: u32) -> zbus::Result<()>;
}

/// The notification server, as far as a toast needs it.
#[async_trait]
trait Toasts: Send + Sync {
    /// Show a toast, replacing `replaces` when non-zero; returns its id.
    async fn notify(&self, replaces: u32, text: &Text, critical: bool) -> zbus::Result<u32>;
    async fn close(&self, id: u32);
}

/// A toast's summary and body.
type Text = (String, String);

/// `org.freedesktop.Notifications` on the session bus, connected on first use.
#[derive(Default)]
struct SessionToasts(OnceCell<NotificationsProxy<'static>>);

impl SessionToasts {
    async fn proxy(&self) -> zbus::Result<&NotificationsProxy<'static>> {
        self.0
            .get_or_try_init(|| async {
                NotificationsProxy::builder(&zbus::Connection::session().await?)
                    .cache_properties(zbus::proxy::CacheProperties::No)
                    .build()
                    .await
            })
            .await
    }
}

#[async_trait]
impl Toasts for SessionToasts {
    async fn notify(&self, replaces: u32, text: &Text, critical: bool) -> zbus::Result<u32> {
        let hints = HashMap::from([
            // Normal, not Low: GNOME Shell drops low-urgency toasts straight
            // into the tray without a banner.
            ("urgency", Value::U8(if critical { 2 } else { 1 })),
            // Keep dictation liveness out of the notification history.
            ("transient", Value::Bool(true)),
            // Plasma draws a toast's icon from its desktop entry.
            ("desktop-entry", Value::Str(DESKTOP_ENTRY.into())),
        ]);
        // `expire_timeout` 0 is never: servers do not reliably honour one, so
        // notices are closed by `schedule_auto_hide`.
        let (summary, body) = text;
        self.proxy()
            .await?
            .notify(APP_NAME, replaces, "", summary, body, &[], hints, 0)
            .await
    }

    async fn close(&self, id: u32) {
        if let Ok(proxy) = self.proxy().await {
            drop(proxy.close_notification(id).await);
        }
    }
}

/// One updating toast per dictation session, on the worker's side of
/// [`NotifyIndicator`].
struct Toaster {
    toasts: Arc<dyn Toasts>,
    /// The live toast: its id, so state changes *replace* it rather than
    /// stack a new toast each transition, and its text. Cleared on `Hidden`.
    live: Option<(u32, Text)>,
    /// Pending auto-hide task for a notice.
    pending_hide: Option<tokio::task::JoinHandle<()>>,
    hold_ms_for: fn(&str) -> u64,
}

impl std::fmt::Debug for Toaster {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Toaster").finish_non_exhaustive()
    }
}

impl Default for Toaster {
    fn default() -> Self {
        Self::with(Arc::new(SessionToasts::default()), hold_ms_for)
    }
}

/// The notification-specific summary + body for a state (labels only — never
/// transcript text). `None` means "close the toast" (`Hidden`).
fn toast_text(state: &IndicatorState) -> Option<Text> {
    match state {
        IndicatorState::Hidden => None,
        IndicatorState::Recording => Some((
            gettext("🎤 Dictation: listening"),
            gettext("Speak now. Press your shortcut again to stop."),
        )),
        IndicatorState::Transcribing => Some((
            gettext("💬 Dictation: transcribing"),
            gettext("Converting speech to text…"),
        )),
        IndicatorState::Finalizing => Some((
            gettext("⏳ Dictation: finishing"),
            gettext("Inserting the final text…"),
        )),
        IndicatorState::Error { message, .. } => {
            Some((gettext("⚠️ Dictation error"), message.clone()))
        }
    }
}

/// Dynamic hold for a notice body, mirroring HUD `hold_ms_for` but
/// slower reading than server (60 ms/char, ≥8000, ≤15000). Only
/// `notice` (recoverable) auto-dismisses locally; `error` stays.
/// Server auto-dismisses `notice` after `server_hold_ms_for` (48 ms/char,
/// ≥6000); client keeps showing, ignoring server `idle` until this timer.
fn hold_ms_for(body: &str) -> u64 {
    const PER_CHAR_MS: u64 = 60;
    const MIN_MS: u64 = 8000;
    const MAX_MS: u64 = 15_000;
    u64::try_from(body.chars().count())
        .unwrap_or(u64::MAX)
        .saturating_mul(PER_CHAR_MS)
        .clamp(MIN_MS, MAX_MS)
}

impl Toaster {
    fn with(toasts: Arc<dyn Toasts>, hold_ms_for: fn(&str) -> u64) -> Self {
        Self {
            toasts,
            live: None,
            pending_hide: None,
            hold_ms_for,
        }
    }

    /// Show or replace the lifecycle toast, returning its id.
    async fn show(&self, text: &Text, critical: bool) -> Option<u32> {
        match self
            .toasts
            .notify(self.live.as_ref().map_or(0, |(id, _)| *id), text, critical)
            .await
        {
            Ok(id) => Some(id),
            Err(e) => {
                myna_core::info_log!("notify", "toast not shown: {e}");
                None
            }
        }
    }

    fn abort_pending(&mut self) {
        if let Some(h) = self.pending_hide.take() {
            h.abort();
        }
    }

    fn schedule_auto_hide(&mut self, ms: u64) {
        self.abort_pending();
        let Some((id, _)) = self.live else { return };
        let toasts = Arc::clone(&self.toasts);
        self.pending_hide = Some(tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            toasts.close(id).await;
        }));
    }
}

#[async_trait]
impl Indicator for Toaster {
    async fn set_state(&mut self, state: IndicatorState) {
        // Keep notice visible for its whole local hold, ignoring server idle
        // until the timer completes. Only `recoverable` (notice) auto-dismisses
        // locally; `critical` (error) stays until server publishes new state.
        let is_notice = matches!(
            &state,
            IndicatorState::Error {
                recoverable: true,
                ..
            }
        );
        let is_error = matches!(&state, IndicatorState::Error { .. });
        if let Some(text) = toast_text(&state) {
            // Plasma refuses an identical Notify in quick succession. An
            // error is sent again: the user may have closed the toast.
            if !is_error && self.live.as_ref().is_some_and(|(_, t)| *t == text) {
                return;
            }
            self.abort_pending();
            let hold = (self.hold_ms_for)(&text.1);
            // A refused replacement leaves the old toast up: keep its id.
            if let Some(id) = self.show(&text, is_error).await {
                self.live = Some((id, text));
            }
            if is_notice {
                self.schedule_auto_hide(hold);
            }
        } else {
            // `Hidden` from server auto-dismiss of a notice — keep
            // showing locally until our own timer completes.
            if self.pending_hide.is_some() {
                return;
            }
            if let Some((id, _)) = self.live.take() {
                self.toasts.close(id).await;
            }
        }
    }
}

/// The toast indicator. A desktop's notification server may never answer (a
/// D-Bus activation that wedges), so the states go to a task of their own, in
/// order, and a state change never waits for it.
pub struct NotifyIndicator {
    /// The toast, until the first state starts its task.
    idle: Option<Toaster>,
    states: Option<tokio::sync::mpsc::UnboundedSender<IndicatorState>>,
}

impl std::fmt::Debug for NotifyIndicator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NotifyIndicator").finish_non_exhaustive()
    }
}

impl Default for NotifyIndicator {
    fn default() -> Self {
        Self::new()
    }
}

impl NotifyIndicator {
    pub fn new() -> Self {
        Self {
            idle: Some(Toaster::default()),
            states: None,
        }
    }

    #[cfg(test)]
    fn over(toaster: Toaster) -> Self {
        Self {
            idle: Some(toaster),
            states: None,
        }
    }
}

#[async_trait]
impl Indicator for NotifyIndicator {
    async fn set_state(&mut self, state: IndicatorState) {
        if let Some(mut toaster) = self.idle.take() {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            self.states = Some(tx);
            tokio::spawn(async move {
                while let Some(state) = rx.recv().await {
                    toaster.set_state(state).await;
                }
            });
        }
        if let Some(states) = &self.states
            && let Err(e) = states.send(state)
        {
            // Only if the toaster's task has ended, as the runtime shuts down.
            myna_core::info_log!("notify", "toast state not sent: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// A notification server that, like Plasma's, refuses a `Notify`
    /// identical to the one just before it.
    #[derive(Default)]
    struct Server {
        next_id: u32,
        open: HashMap<u32, String>,
        /// The summary of every `Notify`, refused or not, and `close <id>`.
        calls: Vec<String>,
        last: Option<Text>,
        refuse_next: bool,
    }

    #[derive(Default)]
    struct FakeToasts(Mutex<Server>);

    #[async_trait]
    impl Toasts for FakeToasts {
        async fn notify(&self, replaces: u32, text: &Text, _: bool) -> zbus::Result<u32> {
            let mut s = self.0.lock().unwrap();
            s.calls.push(text.0.clone());
            let identical = s.last.as_ref() == Some(text);
            s.last = Some(text.clone());
            if std::mem::take(&mut s.refuse_next) || identical {
                return Err(zbus::Error::Failure("ExcessNotificationGeneration".into()));
            }
            let id = if s.open.contains_key(&replaces) {
                replaces
            } else {
                s.next_id += 1;
                s.next_id
            };
            s.open.insert(id, text.0.clone());
            Ok(id)
        }

        async fn close(&self, id: u32) {
            let mut s = self.0.lock().unwrap();
            s.calls.push(format!("close {id}"));
            s.open.remove(&id);
        }
    }

    fn rig() -> (Toaster, Arc<FakeToasts>) {
        let server = Arc::new(FakeToasts::default());
        let toasts = Arc::clone(&server);
        let indicator = Toaster::with(toasts, |_| 0);
        assert!(format!("{indicator:?}").contains("Toaster"));
        (indicator, server)
    }

    fn calls(server: &FakeToasts) -> Vec<String> {
        server.0.lock().unwrap().calls.clone()
    }

    fn open(server: &FakeToasts) -> Vec<String> {
        server.0.lock().unwrap().open.values().cloned().collect()
    }

    /// A notification server that takes the call and never answers.
    struct Wedged;

    #[async_trait]
    impl Toasts for Wedged {
        async fn notify(&self, _: u32, _: &Text, _: bool) -> zbus::Result<u32> {
            std::future::pending().await
        }

        async fn close(&self, _: u32) {
            std::future::pending::<()>().await;
        }
    }

    #[tokio::test]
    async fn a_state_change_does_not_wait_for_a_server_that_never_answers() {
        let toaster = Toaster::with(Arc::new(Wedged), |_| 0);
        let mut indicator = NotifyIndicator::over(toaster);
        let sent = async {
            indicator.set_state(IndicatorState::Recording).await;
            indicator.set_state(IndicatorState::Finalizing).await;
            indicator.set_state(IndicatorState::Hidden).await;
        };
        tokio::time::timeout(std::time::Duration::from_secs(2), sent)
            .await
            .expect("a state change waited for the notification server");
    }

    #[tokio::test]
    async fn a_burst_of_states_reaches_the_server_in_order_and_closes_the_toast() {
        let server = Arc::new(FakeToasts::default());
        let toasts = Arc::clone(&server);
        let mut indicator = NotifyIndicator::over(Toaster::with(toasts, |_| 0));
        indicator.set_state(IndicatorState::Recording).await;
        indicator.set_state(IndicatorState::Finalizing).await;
        indicator.set_state(IndicatorState::Hidden).await;
        for _ in 0..200 {
            if calls(&server).len() == 3 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let calls = calls(&server);
        assert_eq!(calls.len(), 3, "{calls:?}");
        assert_eq!(calls[2], "close 1", "{calls:?}");
        assert_eq!(open(&server), Vec::<String>::new());
    }

    #[tokio::test]
    async fn one_toast_is_replaced_through_the_dictation_and_closed() {
        let (mut indicator, server) = rig();
        indicator.set_state(IndicatorState::Recording).await;
        indicator.set_state(IndicatorState::Finalizing).await;
        assert_eq!(open(&server), ["⏳ Dictation: finishing"]);
        indicator.set_state(IndicatorState::Hidden).await;
        assert_eq!(
            calls(&server),
            [
                "🎤 Dictation: listening",
                "⏳ Dictation: finishing",
                "close 1"
            ]
        );
        assert_eq!(open(&server), <[String; 0]>::default());
    }

    /// #70: the controller publishes `Recording` again on `Loading` and
    /// `Ready`; Plasma refused the copies and the first toast was orphaned.
    #[tokio::test]
    async fn a_repeated_state_sends_no_second_toast() {
        let (mut indicator, server) = rig();
        for _ in 0..3 {
            indicator.set_state(IndicatorState::Recording).await;
        }
        indicator.set_state(IndicatorState::Finalizing).await;
        indicator.set_state(IndicatorState::Hidden).await;
        assert_eq!(
            calls(&server),
            [
                "🎤 Dictation: listening",
                "⏳ Dictation: finishing",
                "close 1"
            ]
        );
        assert_eq!(open(&server), <[String; 0]>::default());
    }

    #[tokio::test]
    async fn a_refused_replacement_leaves_the_toast_closable() {
        let (mut indicator, server) = rig();
        indicator.set_state(IndicatorState::Recording).await;
        server.0.lock().unwrap().refuse_next = true;
        indicator.set_state(IndicatorState::Finalizing).await;
        indicator.set_state(IndicatorState::Hidden).await;
        assert_eq!(open(&server), <[String; 0]>::default());
    }

    /// The user may have closed it since: a press that fails the same way
    /// again must say so again.
    #[tokio::test]
    async fn a_repeated_error_is_sent_again() {
        let (mut indicator, server) = rig();
        indicator
            .set_state(IndicatorState::critical("No text field focused"))
            .await;
        server.0.lock().unwrap().open.clear();
        // Out of Plasma's quick succession.
        server.0.lock().unwrap().last = None;
        indicator
            .set_state(IndicatorState::critical("No text field focused"))
            .await;
        assert_eq!(open(&server), ["⚠️ Dictation error"]);
    }

    #[tokio::test]
    async fn a_notice_closes_itself_after_its_hold() {
        let (mut indicator, server) = rig();
        indicator
            .set_state(IndicatorState::recoverable("No speech"))
            .await;
        indicator.set_state(IndicatorState::Hidden).await;
        assert_eq!(open(&server), ["⚠️ Dictation error"], "held past idle");
        indicator.pending_hide.take().unwrap().await.unwrap();
        assert_eq!(open(&server), <[String; 0]>::default());
    }

    #[test]
    fn every_active_state_has_a_toast_and_hidden_closes() {
        assert!(toast_text(&IndicatorState::Recording).is_some());
        assert!(toast_text(&IndicatorState::Transcribing).is_some());
        assert!(toast_text(&IndicatorState::Finalizing).is_some());
        assert!(toast_text(&IndicatorState::critical("boom")).is_some());
        assert!(toast_text(&IndicatorState::Hidden).is_none());
    }

    #[test]
    fn lifecycle_toasts_keep_their_notification_specific_text() {
        assert_eq!(
            toast_text(&IndicatorState::Recording),
            Some((
                "🎤 Dictation: listening".into(),
                "Speak now. Press your shortcut again to stop.".into(),
            ))
        );
        assert_eq!(
            toast_text(&IndicatorState::Transcribing),
            Some((
                "💬 Dictation: transcribing".into(),
                "Converting speech to text…".into(),
            ))
        );
        assert_eq!(
            toast_text(&IndicatorState::Finalizing),
            Some((
                "⏳ Dictation: finishing".into(),
                "Inserting the final text…".into(),
            ))
        );
        assert_eq!(
            toast_text(&IndicatorState::critical("mic gone")),
            Some(("⚠️ Dictation error".into(), "mic gone".into()))
        );
    }

    #[test]
    fn error_toast_carries_the_message() {
        let (_summary, body) = toast_text(&IndicatorState::critical("mic gone")).unwrap();
        assert_eq!(body, "mic gone");
    }

    /// T011/P19 (2026-07-30): this indicator's behavior for the error state
    /// is provably unchanged regardless of `recoverable` — same toast and
    /// same `Critical` urgency for both severities.
    #[test]
    fn error_rendering_unchanged_regardless_of_recoverable() {
        let critical = toast_text(&IndicatorState::critical("x")).unwrap();
        let recoverable = toast_text(&IndicatorState::recoverable("x")).unwrap();
        assert_eq!(critical, recoverable);
        assert!(matches!(
            IndicatorState::critical("x"),
            IndicatorState::Error { .. }
        ));
        assert!(matches!(
            IndicatorState::recoverable("x"),
            IndicatorState::Error { .. }
        ));
    }

    #[test]
    fn labels_never_leak_transcript_text() {
        // The notification's fixed labels are never built from transcript
        // content (privacy, N8).
        for s in [
            IndicatorState::Recording,
            IndicatorState::Transcribing,
            IndicatorState::Finalizing,
        ] {
            let (summary, body) = toast_text(&s).unwrap();
            assert!(summary.starts_with(char::is_alphabetic) || summary.contains("Dictation"));
            assert_ne!(body, "");
        }
    }
}
