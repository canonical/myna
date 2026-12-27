//! The activity-indicator boundary (UD129 Activity Indicator).
//!
//! A persistent, screen-reader-perceivable surface showing recording /
//! transcribing / finalizing / error — so the user always knows dictation is
//! live. [`notify::NotifyIndicator`] is the shipped default;
//! `mock::MockIndicator` is the hermetic test fixture. See
//! `specs/003-desktop-injection/contracts/indicator.md`.

use async_trait::async_trait;
use gettextrs::gettext;

/// The distinct, screen-reader-perceivable indicator states (FR-017/019). Never
/// carries transcript text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndicatorState {
    /// No dictation in progress — the indicator is cleared.
    Hidden,
    /// Capturing / listening (also shown during a cold model load).
    Recording,
    /// Inference is decoding.
    Transcribing,
    /// Release seen; awaiting the terminal transcript.
    Finalizing,
    /// An error / secure-field refusal, with a user-facing message.
    ///
    /// `recoverable` (feature 004, 2026-07-30 HUD redesign, data-model E1a)
    /// distinguishes a non-blocking issue the user can immediately retry past
    /// (e.g. a session that completed with no speech captured) from a
    /// critical failure that persists until acknowledged (e.g. no microphone
    /// available). This is an interim, client-inferred classification ahead
    /// of a true wire-level error disposition — see
    /// `controller::completion_indicator_state`.
    Error { message: String, recoverable: bool },
}

impl IndicatorState {
    /// A critical, persistent error (`recoverable: false`) — the pre-2026-07-30
    /// behavior of `Error(msg)`, kept as a convenience constructor so call
    /// sites read naturally. Persists until the user acknowledges it (D-Bus:
    /// until dismissed; other indicators: until the session/state clears).
    pub fn critical(message: impl Into<String>) -> Self {
        IndicatorState::Error {
            message: message.into(),
            recoverable: false,
        }
    }

    /// A recoverable, non-blocking issue (`recoverable: true`) — e.g. a
    /// session that completed with nothing captured. Auto-dismisses on the
    /// D-Bus/HUD path (feature 004); non-D-Bus indicators render it exactly
    /// like a critical error today (out of scope for feature 004).
    pub fn recoverable(message: impl Into<String>) -> Self {
        IndicatorState::Error {
            message: message.into(),
            recoverable: true,
        }
    }
}

/// A cold model load is not announced: capture is live and the speech is
/// kept, so the user is invited to speak, never told to wait.
///
/// The publisher-owned, content-free label for a D-Bus `StatusMessage`.
///
/// This belongs to the indicator boundary rather than `indicator::dbus`:
/// D-Bus is one presentation transport, while the desktop session policy
/// decides whether `Recording` is still loading or actively listening.
/// Consumers render this already-translated value verbatim.
///
/// Critical errors are published as `Error: <message>` so the severity reads
/// in the HUD text itself, not just from the pill's tint; the message is kept
/// verbatim (lowercase) after the prefix. Recoverable notices publish the
/// reason verbatim too — they carry their own severity colour.
pub fn status_message(state: &IndicatorState) -> String {
    match state {
        IndicatorState::Hidden => String::new(),
        IndicatorState::Recording => gettext("Listening"),
        IndicatorState::Transcribing => gettext("Transcribing"),
        IndicatorState::Finalizing => gettext("Finishing"),
        IndicatorState::Error {
            message,
            recoverable: false,
        } => gettext("Error: %s").replace("%s", message),
        IndicatorState::Error {
            message,
            recoverable: true,
        } => message.clone(),
    }
}

/// A finished session's input levels, linear full scale: enough for
/// Diagnostics to tell a broken microphone from a noisy room. Levels only,
/// never audio.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct InputLevels {
    /// The median chunk mean, signed: the input's DC offset.
    pub offset: f32,
    /// The quietest the input got.
    pub noise_floor: f32,
    /// The loudest sustained voice; `0.0` when none was heard.
    pub speech_level: f32,
    /// The speech-band SNR in dB; `None` when there was too little sound.
    pub snr_db: Option<f32>,
}

/// The activity-indicator seam. `set_state` is idempotent per state.
#[async_trait]
pub trait Indicator: Send {
    /// Show the given state (appears within the activation-latency target after
    /// `Recording` — SC-005).
    async fn set_state(&mut self, state: IndicatorState);

    /// Publish this session's running drop count. A count only - no audio, no
    /// content - and the one capture-health fact no reader outside the daemon
    /// can obtain for itself.
    async fn set_audio_drops(&mut self, _not_active: u64) {}

    /// Publish the input levels of the session that just ended.
    async fn set_input_levels(&mut self, _levels: InputLevels) {}

    /// Record a failure for later diagnosis: the headline the user was shown
    /// and the untranslated detail behind it. Kept after the state moves on;
    /// indicators with nowhere to keep it ignore it.
    async fn set_last_error(&mut self, _headline: &str, _detail: &str) {}

    /// Publish how the model served the session that just reached it: the
    /// headline of its warning (a GPU engine on the CPU, a model short of
    /// memory), or empty when it served as configured.
    async fn set_backend_warning(&mut self, _headline: &str) {}
}

#[async_trait]
impl Indicator for Box<dyn Indicator> {
    async fn set_state(&mut self, state: IndicatorState) {
        (**self).set_state(state).await;
    }

    async fn set_audio_drops(&mut self, not_active: u64) {
        (**self).set_audio_drops(not_active).await;
    }

    async fn set_input_levels(&mut self, levels: InputLevels) {
        (**self).set_input_levels(levels).await;
    }

    async fn set_last_error(&mut self, headline: &str, detail: &str) {
        (**self).set_last_error(headline, detail).await;
    }

    async fn set_backend_warning(&mut self, headline: &str) {
        (**self).set_backend_warning(headline).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_state_reads_as_what_the_hud_shows() {
        assert_eq!(status_message(&IndicatorState::Hidden), "");
        assert_eq!(status_message(&IndicatorState::Recording), "Listening");
        assert_eq!(
            status_message(&IndicatorState::Transcribing),
            "Transcribing"
        );
        assert_eq!(status_message(&IndicatorState::Finalizing), "Finishing");
    }

    #[test]
    fn a_critical_error_says_so_and_a_recoverable_one_does_not() {
        assert_eq!(
            status_message(&IndicatorState::critical("no microphone")),
            "Error: no microphone"
        );
        assert_eq!(
            status_message(&IndicatorState::recoverable("nothing heard")),
            "nothing heard"
        );
    }
}
