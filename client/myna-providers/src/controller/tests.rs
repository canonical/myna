use async_trait::async_trait;

use super::routing::*;
use super::state::*;
use super::*;

// ── T005: state-machine legality ─────────────────────────────────────────

const ALL: [DictationState; 8] = [
    DictationState::Idle,
    DictationState::Starting,
    DictationState::Recording,
    DictationState::Transcribing,
    DictationState::Finalizing,
    DictationState::Completed,
    DictationState::Cancelled,
    DictationState::Error,
];

/// The exact legal edge set from data-model.md.
fn legal_edges() -> Vec<(DictationState, DictationState)> {
    use DictationState::*;
    vec![
        (Idle, Starting),
        (Starting, Recording),
        (Starting, Cancelled),
        (Starting, Error),
        (Starting, Idle),
        (Recording, Transcribing),
        (Recording, Finalizing),
        (Recording, Cancelled),
        (Recording, Error),
        (Transcribing, Recording),
        (Transcribing, Finalizing),
        (Transcribing, Cancelled),
        (Transcribing, Error),
        (Finalizing, Completed),
        (Finalizing, Cancelled),
        (Finalizing, Error),
        (Completed, Idle),
        (Cancelled, Idle),
        (Error, Idle),
    ]
}

#[test]
fn every_legal_transition_is_accepted() {
    let builder = DesktopController::builder();
    assert!(format!("{builder:?}").contains("DesktopControllerBuilder"));
    for (from, to) in legal_edges() {
        assert!(from.can_transition(to), "expected {from:?} → {to:?} legal");
    }
}

#[test]
fn every_other_transition_is_rejected() {
    let legal = legal_edges();
    for &from in &ALL {
        for &to in &ALL {
            if !legal.contains(&(from, to)) {
                assert!(
                    !from.can_transition(to),
                    "expected {from:?} → {to:?} to be illegal"
                );
            }
        }
    }
}

// ── T009: OrchestratorEvent → IndicatorState mapping ──────────────────────

#[test]
fn transcribing_maps_to_recording_during_capture() {
    assert_eq!(
        event_to_indicator(&OrchestratorEvent::Transcribing, DictationState::Recording),
        Some(IndicatorState::Recording)
    );
    assert_eq!(
        event_to_indicator(
            &OrchestratorEvent::Transcribing,
            DictationState::Transcribing,
        ),
        Some(IndicatorState::Recording),
        "still listening once state has itself advanced to Transcribing"
    );
}

#[test]
fn stale_liveness_events_after_finalizing_do_not_clobber_the_indicator() {
    for event in [
        OrchestratorEvent::Loading,
        OrchestratorEvent::Ready,
        OrchestratorEvent::Transcribing,
    ] {
        assert_eq!(
            event_to_indicator(&event, DictationState::Finalizing),
            None,
            "{event:?} arriving once Finalizing must not touch the indicator"
        );
    }
}

#[test]
fn a_pending_warning_outranks_noise_but_not_an_empty_transcript() {
    let gpu = Some("Using the CPU: GPU unavailable");
    assert_eq!(
        completion_indicator_state("hello", Delivery::Landed, InputQuality::Noisy, gpu, false),
        IndicatorState::recoverable("Using the CPU: GPU unavailable")
    );
    assert_eq!(
        completion_indicator_state("", Delivery::Landed, InputQuality::Ok, gpu, false),
        IndicatorState::recoverable("No speech detected")
    );
    assert_eq!(
        completion_indicator_state("hello", Delivery::Dropped, InputQuality::Ok, gpu, false),
        IndicatorState::recoverable("Focus lost")
    );
}

#[test]
fn a_warning_that_explains_the_silence_is_told_instead_of_no_speech_detected() {
    let notice = "Parakeet cannot follow Korean. Choose Whisper for it in Myna Settings.";
    let said = Some(notice);
    assert_eq!(
        completion_indicator_state("", Delivery::Landed, InputQuality::Ok, said, true),
        IndicatorState::recoverable(notice)
    );
    assert_eq!(
        completion_indicator_state("", Delivery::Landed, InputQuality::Ok, said, false),
        IndicatorState::recoverable("No speech detected")
    );
    assert_eq!(
        completion_indicator_state("", Delivery::FocusLost, InputQuality::Ok, said, true),
        IndicatorState::recoverable("Focus lost")
    );
}

#[test]
fn completion_over_a_noisy_input_maps_to_the_noise_notice() {
    assert_eq!(
        completion_indicator_state(
            "all done",
            Delivery::Landed,
            InputQuality::Noisy,
            None,
            false
        ),
        IndicatorState::recoverable("Background noise is high")
    );
    assert_eq!(
        completion_indicator_state("", Delivery::Landed, InputQuality::Noisy, None, false),
        IndicatorState::recoverable("No speech detected")
    );
    assert_eq!(
        completion_indicator_state("", Delivery::FocusLost, InputQuality::Noisy, None, false),
        IndicatorState::recoverable("Focus lost")
    );
}

// ── Input quality ─────────────────────────────────────────────────────────

fn stats(snr_db: Option<f32>) -> AudioStats {
    AudioStats {
        snr_db,
        ..Default::default()
    }
}

#[test]
fn noise_close_under_the_speech_is_noisy() {
    assert_eq!(input_quality(&stats(Some(4.0))), InputQuality::Noisy);
    assert_eq!(
        input_quality(&stats(Some(MIN_SNR_DB - 0.01))),
        InputQuality::Noisy
    );
    assert_eq!(input_quality(&stats(Some(MIN_SNR_DB))), InputQuality::Ok);
    assert_eq!(input_quality(&stats(Some(37.0))), InputQuality::Ok);
}

// ── Auto-stop ─────────────────────────────────────────────────────────────

fn progress(captured_ms: u64, last_voice_ms: Option<u64>) -> AudioStats {
    AudioStats {
        captured: Duration::from_millis(captured_ms),
        last_voice: last_voice_ms.map(Duration::from_millis),
        ..Default::default()
    }
}

#[test]
fn silence_counts_from_the_start_when_nothing_was_said() {
    let policy = AutoStop::toggle(Duration::from_secs(30));
    assert!(!auto_stop_due(&progress(29_900, None), policy));
    assert!(auto_stop_due(&progress(30_000, None), policy));
}

#[test]
fn silence_counts_from_the_last_voice() {
    let policy = AutoStop::toggle(Duration::from_secs(30));
    assert!(!auto_stop_due(&progress(40_000, Some(20_000)), policy));
    assert!(auto_stop_due(&progress(50_000, Some(20_000)), policy));
}

#[test]
fn a_zero_silence_setting_never_stops_however_long_the_session() {
    let policy = AutoStop::toggle(Duration::ZERO);
    assert!(!auto_stop_due(&progress(3_600_000, None), policy));
}

#[test]
fn done_waits_for_target_release_before_touching_the_indicator() {
    assert_eq!(
        event_to_indicator(
            &OrchestratorEvent::Done("all done".into()),
            DictationState::Finalizing,
        ),
        None
    );
}

#[test]
fn completion_indicator_state_splits_on_empty_transcript() {
    assert_eq!(
        completion_indicator_state("", Delivery::Landed, InputQuality::Ok, None, false),
        IndicatorState::recoverable("No speech detected")
    );
    assert_eq!(
        completion_indicator_state("   ", Delivery::Landed, InputQuality::Ok, None, false),
        IndicatorState::recoverable("No speech detected")
    );
    assert_eq!(
        completion_indicator_state("hello", Delivery::Landed, InputQuality::Ok, None, false),
        IndicatorState::Hidden
    );
}

/// Regression (manual test report, 2026-07-31): `focus_lost` overrides
/// the empty-transcript message.
#[test]
fn completion_indicator_state_focus_lost_overrides_empty_transcript_message() {
    assert_eq!(
        completion_indicator_state("", Delivery::FocusLost, InputQuality::Ok, None, false),
        IndicatorState::recoverable("Focus lost")
    );
    assert_eq!(
        completion_indicator_state("   ", Delivery::FocusLost, InputQuality::Ok, None, false),
        IndicatorState::recoverable("Focus lost"),
        "whitespace-only transcript still counts as empty"
    );
    assert_eq!(
        completion_indicator_state("hello", Delivery::FocusLost, InputQuality::Ok, None, false),
        IndicatorState::Hidden,
        "captured text hides the indicator even if focus was later lost"
    );
}

#[test]
fn error_maps_to_error_with_its_headline() {
    assert_eq!(
        event_to_indicator(
            &OrchestratorEvent::Error {
                code: "x".into(),
                failure: myna_orchestrator::Failure::new("Model error", "boom"),
            },
            DictationState::Recording,
        ),
        Some(IndicatorState::critical("Model error"))
    );
}

#[test]
fn every_inject_error_has_its_headline() {
    let cases = [
        (InjectError::SecureField, "Password field skipped"),
        (InjectError::NoTarget, "No text field focused"),
        (InjectError::FocusLost, "Focus lost"),
        (InjectError::Unavailable("x".into()), "Typing unavailable"),
        (InjectError::Backend("x".into()), "Typing failed"),
    ];
    for (error, headline) in cases {
        assert_eq!(error.headline(), headline);
        assert_ne!(error.to_string(), headline, "the detail says more");
    }
}

// ── Ending: the one reason an utterance stopped writing ───────────────────

#[test]
fn the_gravest_ending_wins_however_the_loss_was_noticed() {
    assert_eq!(Ending::None.or(Ending::FocusLost), Ending::FocusLost);
    assert_eq!(Ending::FocusLost.or(Ending::None), Ending::FocusLost);
    assert_eq!(Ending::FocusLost.or(Ending::TargetGone), Ending::TargetGone);
    assert_eq!(Ending::TargetGone.or(Ending::FocusLost), Ending::TargetGone);
}

#[test]
fn only_an_unended_utterance_may_write() {
    assert!(Ending::None.writes_allowed());
    assert!(!Ending::FocusLost.writes_allowed());
    assert!(!Ending::TargetGone.writes_allowed());
}

#[test]
fn dropped_text_outranks_the_reason_the_utterance_ended() {
    assert_eq!(Ending::None.delivery(false), Delivery::Landed);
    assert_eq!(Ending::FocusLost.delivery(false), Delivery::FocusLost);
    // A closed target has its own "dictation target closed" message.
    assert_eq!(Ending::TargetGone.delivery(false), Delivery::Landed);
    for ending in [Ending::None, Ending::FocusLost, Ending::TargetGone] {
        assert_eq!(
            ending.delivery(true),
            Delivery::Dropped,
            "text that reached no field is the whole story: {ending:?}"
        );
    }
}

/// Text the target refused landed nowhere, so the completion must say so
/// however much was transcribed: a hidden indicator reports an insertion
/// that never happened.
#[test]
fn dropped_text_is_reported_however_much_was_transcribed() {
    assert_eq!(
        completion_indicator_state("hello", Delivery::Dropped, InputQuality::Ok, None, false),
        IndicatorState::recoverable("Focus lost")
    );
    assert_eq!(
        completion_indicator_state("hello", Delivery::Dropped, InputQuality::Noisy, None, false),
        IndicatorState::recoverable("Focus lost"),
        "what never landed outranks the noise notice"
    );
}

// ── CommitBuffer: what a target's refusal means ───────────────────────────

/// A [`Target`] that answers the next commit with a scripted error and
/// records what it was asked to insert.
#[derive(Debug, Default)]
struct ScriptedTarget {
    answer: Option<InjectError>,
    commits: Vec<String>,
    before_cursor: Option<char>,
}

impl ScriptedTarget {
    fn refusing(err: InjectError) -> Self {
        Self {
            answer: Some(err),
            ..Self::default()
        }
    }

    fn after(before: char) -> Self {
        Self {
            before_cursor: Some(before),
            ..Self::default()
        }
    }
}

#[async_trait]
impl Target for ScriptedTarget {
    async fn commit(&mut self, text: &str) -> Result<(), InjectError> {
        self.commits.push(text.to_string());
        match self.answer.take() {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    fn char_before_cursor(&self) -> Option<char> {
        self.before_cursor
    }

    fn focus_events(&self) -> BoxStream<'static, FocusEvent> {
        futures_util::stream::empty().boxed()
    }

    async fn release(self: Box<Self>) -> Result<(), InjectError> {
        Ok(())
    }
}

async fn first_flush(target: &mut ScriptedTarget, text: &str) -> String {
    let mut buffer = CommitBuffer::default();
    buffer.push(text);
    assert_eq!(buffer.flush_all(target, true).await, Ending::None);
    target.commits.pop().expect("one commit")
}

#[tokio::test]
async fn a_dictation_is_spaced_from_the_text_before_the_cursor() {
    let mut target = ScriptedTarget::after('.');
    assert_eq!(first_flush(&mut target, "Many").await, " Many");
    let mut target = ScriptedTarget::after('d');
    assert_eq!(
        first_flush(&mut target, " and").await,
        " and",
        "never a double space"
    );
    let mut target = ScriptedTarget::after(' ');
    let mut buffer = CommitBuffer::default();
    buffer.push("one");
    buffer.flush_all(&mut target, true).await;
    buffer.push("two");
    buffer.flush_all(&mut target, true).await;
    assert_eq!(
        target.commits,
        vec!["one", " two"],
        "later flushes follow this dictation's own text"
    );
}

#[tokio::test]
async fn a_word_a_streaming_model_ends_inside_is_not_split() {
    // Nemotron committed "the laz" and then "y dog": its pieces carry their
    // own spaces, so one that has none continues the word before it.
    let mut target = ScriptedTarget::default();
    let mut buffer = CommitBuffer::default();
    for piece in ["The quick", " fox jumps over the laz", "y dog"] {
        buffer.push(piece);
        buffer.flush_all(&mut target, true).await;
    }
    assert_eq!(
        target.commits,
        vec!["The quick", " fox jumps over the laz", "y dog"]
    );
}

struct Recording(String);

#[async_trait]
impl Processor for Recording {
    async fn process(&mut self, text: String) -> String {
        text
    }

    fn passed(&mut self, text: &str) {
        self.0.push_str(text);
    }
}

#[tokio::test]
async fn the_record_of_a_split_word_reads_as_typed() {
    let mut recording = Recording(String::new());
    let mut target = ScriptedTarget::default();
    let mut buffer = CommitBuffer::default();
    for piece in ["The quick", " fox jumps over the laz", "y dog"] {
        buffer.push(piece);
        let mut held = Held {
            on: false,
            processor: &mut recording,
            draft: &mut NoDraftView,
            tail: String::new(),
            lost: String::new(),
        };
        let all = buffer.pending.len();
        buffer.flush(&mut target, true, all, &mut held).await;
    }
    assert_eq!(recording.0, "The quick fox jumps over the lazy dog");
}

#[tokio::test]
async fn pieces_of_a_server_that_strips_them_are_still_spaced() {
    let mut target = ScriptedTarget::default();
    let mut buffer = CommitBuffer::default();
    for piece in ["One.", "Two", "."] {
        buffer.push(piece);
        buffer.flush_all(&mut target, true).await;
    }
    assert_eq!(target.commits, vec!["One.", " Two", "."]);
}

#[tokio::test]
async fn a_dictation_is_not_spaced_where_no_space_belongs() {
    let unspaced = [
        (' ', "Many"),
        ('\n', "Many"),
        ('(', "Many"),
        ('\u{201C}', "Many"),
        ('d', "."),
        ('d', ", and"),
        ('d', "?"),
        ('。', "然后"),
        ('d', "然后"),
        ('好', "OK"),
    ];
    for (before, text) in unspaced {
        let mut target = ScriptedTarget::after(before);
        assert_eq!(
            first_flush(&mut target, text).await,
            text,
            "after {before:?}"
        );
    }
    let mut unknown = ScriptedTarget::default();
    assert_eq!(
        first_flush(&mut unknown, "Many").await,
        "Many",
        "a field that does not say gets no space"
    );
}

#[tokio::test]
async fn a_commit_refused_for_focus_loss_ends_the_utterance() {
    let mut target = ScriptedTarget::refusing(InjectError::FocusLost);
    let mut buffer = CommitBuffer::default();
    buffer.push("hello");
    assert_eq!(buffer.flush_all(&mut target, true).await, Ending::FocusLost);
    assert_eq!(target.commits, vec!["hello"]);
    assert!(buffer.dropped(), "the refused text reached no field");
    // The refused text is gone, not queued for a second attempt.
    assert_eq!(buffer.flush_all(&mut target, true).await, Ending::None);
    assert_eq!(target.commits, vec!["hello"]);
}

#[tokio::test]
async fn other_commit_failures_stay_best_effort() {
    // A real delivery disposition for a backend that cannot insert is its
    // own change; until then these are logged and the utterance goes on.
    for err in [
        InjectError::Backend("boom".into()),
        InjectError::Unavailable("ibus down".into()),
        InjectError::SecureField,
    ] {
        let mut target = ScriptedTarget::refusing(err);
        let mut buffer = CommitBuffer::default();
        buffer.push("hello");
        assert_eq!(buffer.flush_all(&mut target, true).await, Ending::None);
        assert_eq!(target.commits, vec!["hello"]);
        assert!(
            !buffer.dropped(),
            "a backend failure says nothing about the target being ours"
        );
    }
}

#[tokio::test]
async fn a_disallowed_flush_discards_without_asking_the_target() {
    let mut target = ScriptedTarget::default();
    let mut buffer = CommitBuffer::default();
    buffer.push("hello");
    assert_eq!(buffer.flush_all(&mut target, false).await, Ending::None);
    assert!(target.commits.is_empty(), "nothing may be inserted");
    assert!(buffer.dropped(), "and the discarded text is reported lost");
    assert_eq!(
        buffer.flush_all(&mut target, true).await,
        Ending::None,
        "the discarded text is not insertable later"
    );
    assert_eq!(target.commits, <[String; 0]>::default());
}
