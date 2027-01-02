#![cfg(test)]

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use super::continuity::*;
use super::datapath::*;
use super::supervisor::*;
use crate::backend::TargetKind;

/// Dictation's stream must stay exactly what it was: the role the
/// session manager's policy keys on and the name the node enumeration
/// skips.
#[test]
fn dictation_keeps_its_role_and_node_name() {
    assert_eq!(
        crate::backend::CaptureRole::Dictation.media_role(),
        "Communication"
    );
    assert_eq!(
        crate::backend::CaptureRole::Dictation.node_name(),
        "myna-dictate"
    );
    assert_eq!(
        crate::backend::CaptureRole::Captions.media_role(),
        "Accessibility"
    );
    assert_eq!(
        crate::backend::CaptureRole::Captions.node_name(),
        "myna-captions"
    );
}

#[test]
fn a_target_matches_its_node_as_its_kind_says() {
    let sink: std::collections::HashMap<&str, &str> = [
        ("node.name", "spk"),
        ("media.class", "Audio/Sink"),
        ("object.serial", "10"),
    ]
    .into_iter()
    .collect();
    let mic: std::collections::HashMap<&str, &str> = [
        ("node.name", "spk"),
        ("media.class", "Audio/Source"),
        ("object.serial", "11"),
    ]
    .into_iter()
    .collect();
    let hit = |kind, target: &str, p: &std::collections::HashMap<&str, &str>| {
        target_matches(kind, target, |k| p.get(k).copied())
    };
    assert!(hit(TargetKind::Name, "spk", &sink));
    assert!(hit(TargetKind::Name, "spk", &mic));
    assert!(hit(TargetKind::Serial, "10", &sink));
    assert!(!hit(TargetKind::Serial, "10", &mic));
    assert!(!hit(TargetKind::Serial, "spk", &sink));
}

use super::*;
use crate::CaptureSource;
use futures_util::StreamExt;
use myna_core::{AudioFormat as CoreFormat, AudioSource, CaptureError, PcmChunk};
use std::time::Duration;

async fn drain(mut stream: myna_core::CaptureStream) -> (Vec<PcmChunk>, Option<CaptureError>) {
    let mut chunks = Vec::new();
    let mut fault = None;
    while let Some(item) = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("stream stalled")
    {
        match item {
            Ok(c) => chunks.push(c),
            Err(e) => {
                assert!(fault.is_none(), "more than one Err on the stream");
                fault = Some(e);
            }
        }
    }
    (chunks, fault)
}

/// T008 (hermetic, no audio server): a non-S16 width is rejected up front
/// as the stream's single `Err`, before any `PipeWire` connection (C12).
#[tokio::test]
async fn non_s16_width_is_unsupported() {
    let odd = CoreFormat {
        sample_rate_hz: 16_000,
        channels: 1,
        sample_width_bytes: 4,
    };
    let source = CaptureSource::builder(odd)
        .backend(Box::new(PipeWireBackend::new()))
        .build();
    let (chunks, fault) = drain(Box::new(source).capture()).await;
    assert!(chunks.is_empty());
    assert!(matches!(fault, Some(CaptureError::UnsupportedFormat(_))));
}

const MS: Duration = Duration::from_millis(1);

fn stopped_before_wired(ending: Option<Ending>) -> bool {
    matches!(
        ending,
        Some(Ending::Fault(CaptureError::DeviceUnavailable(msg))) if msg.contains("stopped before")
    )
}

fn fault_message(ending: Option<Ending>) -> String {
    match ending {
        Some(Ending::Fault(CaptureError::ServiceUnresponsive(msg) | CaptureError::NoFlow(msg))) => {
            msg
        }
        other => panic!("expected a deadline fault, got {other:?}"),
    }
}

#[test]
fn discovery_faults_at_its_deadline_naming_the_daemon() {
    let t0 = Instant::now();
    let sup = Supervisor::new(t0, None);
    assert_eq!(
        sup.tick((t0 + SILENCE_TIMEOUT).checked_sub(MS).unwrap(), false),
        None
    );
    let ending = sup.tick(t0 + SILENCE_TIMEOUT, false);
    assert!(
        matches!(
            ending,
            Some(Ending::Fault(CaptureError::ServiceUnresponsive(_)))
        ),
        "{ending:?}"
    );
    let msg = fault_message(ending);
    assert!(msg.contains("did not answer"), "got: {msg}");
}

#[test]
fn linking_restarts_the_deadline_and_faults_as_no_flow() {
    let t0 = Instant::now();
    let mut sup = Supervisor::new(t0, Some("mic".into()));
    let connected = (t0 + SILENCE_TIMEOUT).checked_sub(MS).unwrap();
    sup.linking(connected);
    assert_eq!(sup.tick(t0 + SILENCE_TIMEOUT, false), None);
    assert_eq!(
        sup.tick(
            (connected + SILENCE_TIMEOUT).checked_sub(MS).unwrap(),
            false
        ),
        None
    );
    assert_eq!(
        sup.tick(connected + SILENCE_TIMEOUT, false),
        Some(Ending::Fault(CaptureError::NoFlow(no_flow_message(Some(
            "mic"
        )))))
    );
}

#[test]
fn stop_before_the_stream_is_wired_is_a_fault() {
    let t0 = Instant::now();
    let mut sup = Supervisor::new(t0, None);
    assert!(stopped_before_wired(sup.tick(t0, true)));
    sup.linking(t0);
    assert!(stopped_before_wired(sup.tick(t0, true)));
    // Stop wins over an expired deadline: the user asked to end.
    assert!(stopped_before_wired(sup.tick(t0 + SILENCE_TIMEOUT, true)));
}

/// A tap released while the device resumes: wired, no audio yet.
#[test]
fn stop_after_wiring_before_audio_is_a_clean_empty_end() {
    let t0 = Instant::now();
    let mut sup = Supervisor::new(t0, None);
    sup.linking(t0);
    sup.wired();
    assert_eq!(sup.tick(t0 + MS, true), Some(Ending::Clean));
    // Wiring proves nothing about flow: the link deadline still holds.
    assert_eq!(
        sup.tick((t0 + SILENCE_TIMEOUT).checked_sub(MS).unwrap(), false),
        None
    );
    let msg = fault_message(sup.tick(t0 + SILENCE_TIMEOUT, false));
    assert_eq!(msg, no_flow_message(None));
}

#[test]
fn capture_faults_when_delivery_stalls() {
    let t0 = Instant::now();
    let mut sup = Supervisor::new(t0, None);
    sup.linking(t0);
    sup.delivered(t0 + MS);
    let last = t0 + 5 * SILENCE_TIMEOUT;
    sup.delivered(last);
    assert_eq!(
        sup.tick((last + SILENCE_TIMEOUT).checked_sub(MS).unwrap(), false),
        None
    );
    let msg = fault_message(sup.tick(last + SILENCE_TIMEOUT, false));
    assert_eq!(msg, no_flow_message(None));
}

#[test]
fn stop_after_audio_is_a_clean_end() {
    let t0 = Instant::now();
    let mut sup = Supervisor::new(t0, None);
    sup.linking(t0);
    sup.delivered(t0 + MS);
    assert_eq!(sup.tick(t0 + MS, true), Some(Ending::Clean));
    assert_eq!(sup.tick(t0 + MS, false), None);
}

const CYCLE: u64 = 1024;
const GRAPH: (u32, u32) = (1, 48_000);

/// Feeds whole 1024-tick cycles as a 48 kHz graph resampled to 16 kHz
/// delivers them: 341, 341, 342 frames.
fn run(c: &mut Continuity, ticks: &mut u64, cycles: u64) -> Option<Duration> {
    let mut lost = None;
    for _ in 0..cycles {
        *ticks += CYCLE;
        let frames = if (*ticks / CYCLE).is_multiple_of(3) {
            342
        } else {
            341
        };
        lost = lost.or(c.delivered(*ticks, GRAPH, frames));
    }
    lost
}

/// Deliver [`LOSS_CONFIRM`] of audio that neither gains nor loses a frame,
/// which is what turns an outstanding deficit into a reported loss. One
/// graph cycle of `frames` per callback, as the data thread sees it.
fn without_repaying(
    c: &mut Continuity,
    ticks: &mut u64,
    (num, denom): (u32, u32),
    frames: u64,
) -> Option<Duration> {
    let mut lost = None;
    let mut sent = 0;
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "test confirmation window to frame count"
    )]
    let confirm_frames = (LOSS_CONFIRM.as_secs_f64() * 16_000.0) as u64;
    while sent < confirm_frames {
        *ticks += frames * u64::from(denom) / (u64::from(num) * 16_000);
        lost = lost.or(c.delivered(*ticks, (num, denom), frames));
        sent += frames;
    }
    lost
}

/// The observed false positive (loaded 48 kHz graph, quantum 1024): a
/// graph cycle's tick advance and its buffer reach `process` in two
/// callbacks: the first reports two quanta of clock with one quantum of
/// audio, the next reports the missing quantum with the clock unmoved.
/// Nothing was lost, so nothing may fault.
#[test]
fn a_cycle_split_across_two_callbacks_is_not_lost_audio() {
    let mut c = Continuity::new(16_000);
    let mut ticks = 0;
    run(&mut c, &mut ticks, 10);
    // Two quanta of clock, one quantum of audio.
    ticks += CYCLE;
    assert_eq!(run(&mut c, &mut ticks, 1), None);
    // The rest of it, with the clock standing still.
    assert_eq!(c.delivered(ticks, GRAPH, 342), None);
    assert_eq!(without_repaying(&mut c, &mut ticks, GRAPH, 341), None);
}

/// The same split the other way round: the buffer arrives before the tick
/// advance that accounts for it. The account may run one cycle ahead of
/// the stream clock.
#[test]
fn a_buffer_ahead_of_its_tick_advance_is_not_lost_audio() {
    let mut c = Continuity::new(16_000);
    let mut ticks = 0;
    run(&mut c, &mut ticks, 10);
    assert_eq!(c.delivered(ticks, GRAPH, 342), None);
    ticks += CYCLE;
    assert_eq!(run(&mut c, &mut ticks, 1), None);
    assert_eq!(without_repaying(&mut c, &mut ticks, GRAPH, 341), None);
}

#[test]
fn resampled_delivery_on_every_cycle_loses_nothing() {
    let mut c = Continuity::new(16_000);
    let mut ticks = 7;
    assert_eq!(run(&mut c, &mut ticks, 100_000), None);
}

#[test]
fn a_missed_cycle_past_the_tolerance_is_lost_audio() {
    let mut c = Continuity::new(16_000);
    let mut ticks = 0;
    run(&mut c, &mut ticks, 10);
    ticks += CYCLE;
    assert_eq!(run(&mut c, &mut ticks, 1), None, "not before later audio");
    let lost = without_repaying(&mut c, &mut ticks, GRAPH, 341).expect("one 21 ms cycle lost");
    assert!(
        lost >= LOSS_TOLERANCE && lost < Duration::from_millis(22),
        "{lost:?}"
    );
}

#[test]
fn small_losses_accumulate_until_they_cross_the_tolerance() {
    let mut c = Continuity::new(16_000);
    let mut ticks = 0;
    let quantum = 256;
    let miss = |c: &mut Continuity, ticks: &mut u64| {
        *ticks += 2 * quantum;
        c.delivered(*ticks, GRAPH, 85)
    };
    assert_eq!(c.delivered(ticks, GRAPH, 85), None);
    for _ in 0..4 {
        assert_eq!(miss(&mut c, &mut ticks), None);
    }
    assert!(without_repaying(&mut c, &mut ticks, GRAPH, 85).is_some());
}

/// The phase credit is one graph cycle, measured off the clock rather than
/// assumed: at a 2048 quantum a cycle is 42.7 ms, twice the tolerance.
#[test]
fn a_long_quantum_may_still_slip_a_whole_cycle_out_of_phase() {
    let mut c = Continuity::new(16_000);
    let long = 2 * CYCLE;
    let mut ticks = 0;
    for _ in 0..10 {
        ticks += long;
        assert_eq!(c.delivered(ticks, GRAPH, 683), None);
    }
    // A whole cycle arrives before the tick advance that accounts for it.
    assert_eq!(c.delivered(ticks, GRAPH, 683), None);
    ticks += 2 * long;
    assert_eq!(c.delivered(ticks, GRAPH, 683), None);
    assert_eq!(without_repaying(&mut c, &mut ticks, GRAPH, 683), None);
}

/// And it is the smallest advance: an account opened across a missed cycle
/// must not bank two cycles of credit.
#[test]
fn a_missed_cycle_does_not_widen_the_phase_credit() {
    let mut c = Continuity::new(16_000);
    let mut ticks = 0;
    assert_eq!(c.delivered(ticks, GRAPH, 341), None);
    ticks += 2 * CYCLE;
    assert_eq!(c.delivered(ticks, GRAPH, 683), None);
    run(&mut c, &mut ticks, 10);
    assert_eq!(c.delivered(ticks, GRAPH, 5_000), None);
    ticks += 2 * CYCLE;
    assert_eq!(run(&mut c, &mut ticks, 1), None);
    assert!(without_repaying(&mut c, &mut ticks, GRAPH, 341).is_some());
}

/// One cycle of surplus is credit - delivery and the clock slip that far
/// out of phase - and the rest of it is gone, so it cannot pay for a loss.
#[test]
fn a_surplus_banks_at_most_one_cycle_against_a_later_loss() {
    let mut c = Continuity::new(16_000);
    let mut ticks = 0;
    run(&mut c, &mut ticks, 3);
    ticks += 1;
    assert_eq!(c.delivered(ticks, GRAPH, 5_000), None);
    ticks += 3 * CYCLE;
    assert_eq!(run(&mut c, &mut ticks, 1), None);
    assert!(without_repaying(&mut c, &mut ticks, GRAPH, 341).is_some());
}

#[test]
fn a_clock_rebase_delivers_without_ticks_and_is_not_loss() {
    let mut c = Continuity::new(16_000);
    let mut ticks = 0;
    run(&mut c, &mut ticks, 3);
    assert_eq!(c.delivered(ticks, GRAPH, 341), None);
    assert_eq!(run(&mut c, &mut ticks, 30), None);
    assert_eq!(without_repaying(&mut c, &mut ticks, GRAPH, 341), None);
}

/// A rebase reports no tick advance, but its buffer still arrived: those
/// frames repay what is owed, and bank at most one cycle beyond it.
#[test]
fn a_clock_rebase_credits_the_audio_it_delivered_and_no_more() {
    let mut c = Continuity::new(16_000);
    let mut ticks = 0;
    let quantum = 256;
    let miss = |c: &mut Continuity, ticks: &mut u64| {
        *ticks += 2 * quantum;
        c.delivered(*ticks, GRAPH, 85)
    };
    assert_eq!(c.delivered(ticks, GRAPH, 85), None);
    for _ in 0..3 {
        assert_eq!(miss(&mut c, &mut ticks), None);
    }
    assert_eq!(c.delivered(ticks, GRAPH, 341), None);
    for _ in 0..6 {
        assert_eq!(miss(&mut c, &mut ticks), None);
    }
    assert!(without_repaying(&mut c, &mut ticks, GRAPH, 85).is_some());
}

#[test]
fn exactly_the_tolerance_is_not_yet_a_loss() {
    let same = (2, 32_000);
    // 320 frames owed is the tolerance exactly, and no amount of later
    // audio turns it into a loss.
    let mut c = Continuity::new(16_000);
    let mut ticks = 320;
    assert_eq!(c.delivered(0, same, 1), None);
    assert_eq!(c.delivered(ticks, same, 0), None);
    assert_eq!(without_repaying(&mut c, &mut ticks, same, 1), None);
    // One frame more is.
    let mut c = Continuity::new(16_000);
    let mut ticks = 321;
    assert_eq!(c.delivered(0, same, 1), None);
    assert_eq!(c.delivered(ticks, same, 0), None);
    assert!(without_repaying(&mut c, &mut ticks, same, 1).is_some());
}

#[test]
fn a_clock_without_a_rate_reports_nothing() {
    let mut c = Continuity::new(16_000);
    assert_eq!(c.delivered(0, (0, 0), 341), None);
    assert_eq!(c.delivered(CYCLE, (0, 0), 341), None);
}

/// A rateless report says nothing about what the graph produced, so it
/// neither owes anything nor writes off what is already owed.
#[test]
fn a_clock_without_a_rate_does_not_wipe_the_account() {
    let mut c = Continuity::new(16_000);
    let mut ticks = 0;
    run(&mut c, &mut ticks, 3);
    ticks += 4 * CYCLE;
    assert_eq!(run(&mut c, &mut ticks, 1), None);
    ticks += CYCLE;
    assert_eq!(c.delivered(ticks, (0, 0), 341), None);
    assert!(without_repaying(&mut c, &mut ticks, GRAPH, 341).is_some());
}

/// The graph clock can change rate under a running stream, which is no
/// stream state change and so no restart. Ticks in the new domain count
/// something else entirely: the old ones cannot be subtracted from them.
#[test]
fn a_graph_clock_rate_change_starts_a_new_account() {
    let mut c = Continuity::new(16_000);
    let mut ticks = 0;
    run(&mut c, &mut ticks, 40);
    // The same stream, now counted by a 44.1 kHz clock from its own base.
    let rate = (1, 44_100);
    let mut ticks = 44_100;
    assert_eq!(c.delivered(ticks, rate, 372), None);
    for _ in 0..40 {
        ticks += CYCLE;
        assert_eq!(c.delivered(ticks, rate, 372), None, "a rate change is loss");
    }
    assert_eq!(without_repaying(&mut c, &mut ticks, rate, 372), None);
}

/// A cycle that wanders by a fraction is the graph's resampler rounding,
/// not the graph changing its quantum: the account rides it out, either
/// way, and still reports what it is owed.
#[test]
fn a_cycle_that_only_wanders_is_not_a_graph_change() {
    for frames in [410, 300] {
        let mut c = Continuity::new(16_000);
        let mut ticks = 0;
        run(&mut c, &mut ticks, 40);
        ticks += CYCLE;
        assert_eq!(run(&mut c, &mut ticks, 1), None, "a missed cycle");
        assert!(
            without_repaying(&mut c, &mut ticks, GRAPH, frames).is_some(),
            "{frames}-frame cycles forgave a real deficit"
        );
    }
}

/// Two deliveries in a row are all a new cycle takes: the account starts
/// over before the audio of the new geometry can confirm the deficit the
/// old one ended on.
#[test]
fn two_deliveries_at_a_new_cycle_are_the_graph_changing_it() {
    let mut c = Continuity::new(16_000);
    let mut ticks = 0;
    run(&mut c, &mut ticks, 40);
    ticks += CYCLE;
    assert_eq!(run(&mut c, &mut ticks, 1), None, "a missed cycle");
    // 100 ms cycles: two of them carry enough audio to confirm what the
    // 21 ms ones left owed, so the second must be where it is forgotten.
    for _ in 0..2 {
        ticks += 4_800;
        assert_eq!(c.delivered(ticks, GRAPH, 1_600), None);
    }
}

/// A rebase reports a cycle of no length at all, which is no measure of
/// the graph's: the phase credit is still a whole cycle afterwards.
#[test]
fn a_rebase_does_not_collapse_the_phase_credit() {
    let mut c = Continuity::new(16_000);
    let long = 2 * CYCLE;
    let mut ticks = 0;
    for _ in 0..10 {
        ticks += long;
        assert_eq!(c.delivered(ticks, GRAPH, 683), None);
    }
    // The clock stands still, then a whole cycle arrives ahead of the
    // tick advance that accounts for it.
    assert_eq!(c.delivered(ticks, GRAPH, 683), None);
    assert_eq!(c.delivered(ticks, GRAPH, 683), None);
    ticks += 2 * long;
    assert_eq!(c.delivered(ticks, GRAPH, 683), None);
    assert_eq!(without_repaying(&mut c, &mut ticks, GRAPH, 683), None);
}

/// Exactly one cycle of phase and the tolerance is what a capture may end
/// on; a frame more is audio that never arrived.
#[test]
fn the_tail_reports_what_phase_and_tolerance_cannot_explain() {
    // One tick is one frame at 16 kHz, so the deficit is exact.
    let same = (2, 32_000);
    let mut c = Continuity::new(16_000);
    assert_eq!(c.delivered(0, same, 1_000), None);
    assert_eq!(c.delivered(1_000, same, 1_000), None, "a 1000-frame cycle");
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "test tolerance window to frame count"
    )]
    let tolerance = (LOSS_TOLERANCE.as_secs_f64() * 16_000.0) as u64;
    let mut ticks = 1_000 + 1_000 + 1_000 + tolerance;
    assert_eq!(c.delivered(ticks, same, 1_000), None);
    assert_eq!(c.outstanding(), None, "one cycle of phase and no more");
    ticks += 1;
    assert_eq!(c.delivered(ticks, same, 0), None);
    assert!(
        c.outstanding().is_some(),
        "a frame past what phase explains"
    );
}

/// [`LOSS_CONFIRM`] cannot run out at the end of a capture, so a deficit
/// bigger than the phase of one cycle and the tolerance together can
/// explain is reported as the tail of it.
#[test]
fn a_deficit_no_audio_can_repay_is_reported_at_the_end_of_a_capture() {
    let mut c = Continuity::new(16_000);
    let mut ticks = 0;
    run(&mut c, &mut ticks, 40);
    assert_eq!(c.outstanding(), None);
    // Half a second of cycles the data thread never saw.
    ticks += 24_000;
    assert_eq!(c.delivered(ticks, GRAPH, 341), None, "not confirmed yet");
    let lost = c.outstanding().expect("the tail of the capture");
    assert!(
        lost > Duration::from_millis(470) && lost < Duration::from_millis(500),
        "{lost:?}"
    );
}

/// The phase the account ends on is not a loss: one cycle either way is
/// how delivery and the stream clock run, at any quantum.
#[test]
fn the_phase_a_capture_ends_on_is_not_reported_as_loss() {
    for (quantum, frames) in [(CYCLE, 341), (4 * CYCLE, 1_365)] {
        let mut c = Continuity::new(16_000);
        let mut ticks = 0;
        for _ in 0..40 {
            ticks += quantum;
            assert_eq!(c.delivered(ticks, GRAPH, frames), None);
        }
        // A whole cycle of clock arrives without its buffer, and capture
        // ends before the next callback could repay it.
        ticks += 2 * quantum;
        assert_eq!(c.delivered(ticks, GRAPH, frames), None);
        assert_eq!(c.outstanding(), None, "quantum {quantum}");
    }
}

/// A single outsized delivery is a burst of buffers, not a graph running
/// a longer cycle, and must not forgive what is owed.
#[test]
fn one_outsized_delivery_does_not_forget_the_account() {
    let mut c = Continuity::new(16_000);
    let mut ticks = 0;
    run(&mut c, &mut ticks, 40);
    ticks += CYCLE;
    assert_eq!(run(&mut c, &mut ticks, 1), None, "a missed cycle");
    // Two cycles of clock and two cycles of audio in one callback: it
    // repays nothing, and says nothing about the graph's cycle.
    ticks += 2 * CYCLE;
    assert_eq!(c.delivered(ticks, GRAPH, 683), None);
    assert!(
        without_repaying(&mut c, &mut ticks, GRAPH, 341).is_some(),
        "a burst forgave a real deficit"
    );
}

/// The graph can change its quantum under a running stream, which is no
/// stream state change either. The clock advances by the new cycle while
/// the callback still carries the old one, once; that slip is geometry,
/// not audio the graph overwrote.
#[test]
fn a_grown_graph_quantum_is_not_lost_audio() {
    let mut c = Continuity::new(16_000);
    let mut ticks = 0;
    run(&mut c, &mut ticks, 40);
    // Twice the quantum: one cycle of clock without its audio, then
    // cycles twice as long.
    let long = 2 * CYCLE;
    ticks += long;
    assert_eq!(c.delivered(ticks, GRAPH, 341), None);
    for _ in 0..40 {
        ticks += long;
        assert_eq!(
            c.delivered(ticks, GRAPH, 683),
            None,
            "a quantum change is lost audio"
        );
    }
}

#[test]
fn a_restart_forgets_the_gap_it_spans() {
    let mut c = Continuity::new(16_000);
    let mut ticks = 0;
    run(&mut c, &mut ticks, 3);
    c.restart();
    ticks += 48_000 * 10;
    assert_eq!(run(&mut c, &mut ticks, 30), None);
}

#[test]
fn ticks_follow_the_graph_rate() {
    let mut c = Continuity::new(16_000);
    let mut ticks = 0u64;
    let rate = (1, 44_100);
    // 1024 ticks at 44.1 kHz are 371.52 frames at 16 kHz.
    let mut owed = 0.0f64;
    for _ in 0..10_000 {
        ticks += CYCLE;
        owed += 1024.0 * 16_000.0 / 44_100.0;
        let frames = owed.floor();
        owed -= frames;
        #[expect(
            clippy::as_conversions,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "test floored frame count to u64"
        )]
        let delivered = frames as u64;
        assert_eq!(c.delivered(ticks, rate, delivered), None);
    }
    ticks += 2 * CYCLE;
    assert_eq!(c.delivered(ticks, rate, 372), None);
    assert!(without_repaying(&mut c, &mut ticks, rate, 372).is_some());
}

/// The no-source fault message is user-facing and actionable: with no
/// target it names the missing session manager, with one it names the
/// target that is not connected. Content-free either way.
#[test]
fn link_wait_timeout_message() {
    let plain = no_source_message(None);
    assert!(plain.contains("session manager"), "got: {plain}");
    assert!(plain.contains("no audio source"), "got: {plain}");
    let targeted = no_source_message(Some("alsa_input.pci-0000_00_1f.3.analog-stereo"));
    assert!(targeted.contains("alsa_input.pci-0000_00_1f.3.analog-stereo"));
    assert!(targeted.contains("not connected"), "got: {targeted}");
}

/// The dead-stream watchdog message is likewise user-facing, content-free,
/// and names the target when one was requested.
#[test]
fn watchdog_message() {
    let plain = no_flow_message(None);
    assert!(plain.contains("no audio is flowing"), "got: {plain}");
    let targeted = no_flow_message(Some("alsa_input.usb"));
    assert!(targeted.contains("alsa_input.usb"));
    assert!(targeted.contains("no audio is flowing"));
}

/// T026: an empty channel selection is rejected up front (C7) — never a
/// silent mis-capture.
#[tokio::test]
async fn empty_channel_selection_is_rejected() {
    let fmt = CoreFormat::default();
    let source = CaptureSource::builder(fmt)
        .channels(vec![])
        .backend(Box::new(PipeWireBackend::new()))
        .build();
    let (chunks, fault) = drain(Box::new(source).capture()).await;
    assert!(chunks.is_empty());
    assert!(matches!(fault, Some(CaptureError::Backend(_))));
}

fn select_channels_s16(
    data: &[u8],
    in_channels: usize,
    selected: &[u8],
    out_channels: usize,
) -> Vec<u8> {
    downmix_s16(data, in_channels, &channel_buckets(selected, out_channels)).collect()
}

fn s16(samples: &[i16]) -> Vec<u8> {
    samples.iter().flat_map(|s| s.to_le_bytes()).collect()
}

fn data_path(capacity: usize, mix: Mix) -> (DataPath, rtrb::Consumer<u8>, Arc<Shared>) {
    let (tx, rx) = rtrb::RingBuffer::new(capacity);
    let shared = Arc::new(Shared::default());
    (
        DataPath::new(tx, Arc::clone(&shared), mix, 16_000),
        rx,
        shared,
    )
}

fn mono() -> Mix {
    Mix::new(None, 1, 1)
}

fn producer() -> (Producer, Arc<crate::ring::Ring>) {
    let fmt = CoreFormat::default();
    let ring = crate::ring::Ring::new(1 << 20, fmt);
    let (stats, _) = tokio::sync::watch::channel(crate::AudioStats::default());
    let (health, _) = tokio::sync::watch::channel(myna_core::CaptureHealth::Opening);
    (
        Producer::new(Arc::clone(&ring), stats, health, fmt, 2, 2),
        ring,
    )
}

#[test]
fn a_buffer_the_realtime_ring_cannot_hold_overflows_instead_of_splitting() {
    let (mut path, mut rx, shared) = data_path(8, mono());
    assert_eq!(path.deliver(&[1; 6]), 3);
    assert_eq!(shared.loss(), None);
    assert_eq!(path.deliver(&[2; 4]), 2);
    assert_eq!(shared.loss(), Some(Loss::Overflow));
    // Nothing after a loss is handed over, even what would fit.
    assert_eq!(path.deliver(&[3; 2]), 1);
    let held: Vec<u8> = rx.read_chunk(rx.slots()).unwrap().into_iter().collect();
    assert_eq!(held, [1; 6]);
}

#[test]
fn missed_cycles_past_a_gap_latch_a_loss_and_the_first_loss_wins() {
    let (mut path, _rx, shared) = data_path(8, mono());
    path.account(0, GRAPH, 341);
    path.account(CYCLE, GRAPH, 341);
    assert_eq!(shared.loss(), None);
    // Seconds of graph cycles the data thread never saw.
    path.account(CYCLE + 96_000, GRAPH, 341);
    assert_eq!(shared.loss(), None, "not before later audio leaves it owed");
    path.account(CYCLE + 96_000 + 9_600, GRAPH, 3_200);
    let first = shared.loss();
    match first {
        Some(Loss::Missed(lost)) => {
            assert!(lost > Duration::from_secs(1), "{lost:?}");
        }
        other => panic!("expected missed audio, got {other:?}"),
    }
    path.deliver(&[0; 16]);
    assert_eq!(shared.loss(), first);
}

/// Suspend stops the graph with the machine: the cycles it never ran are not
/// audio the capture lost, so a sleep between two deliveries starts the
/// account over instead of faulting the dictation it ended.
#[test]
fn a_sleep_between_deliveries_is_not_lost_audio() {
    let slept = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let skew = Arc::clone(&slept);
    let (tx, _rx) = rtrb::RingBuffer::new(8);
    let shared = Arc::new(Shared::default());
    let mut path = DataPath::with_skew(
        tx,
        Arc::clone(&shared),
        mono(),
        16_000,
        Box::new(move || Duration::from_secs(skew.load(Ordering::SeqCst))),
    );
    path.account(0, GRAPH, 341);
    path.account(CYCLE, GRAPH, 341);
    slept.store(20, Ordering::SeqCst);
    path.account(CYCLE + 96_000, GRAPH, 341);
    path.account(2 * CYCLE + 96_000, GRAPH, 341);
    path.account(2 * CYCLE + 96_000 + 9_600, GRAPH, 3_200);
    assert_eq!(shared.loss(), None);
    assert_eq!(shared.take_gaps(), None);
}

/// A cycle or two the data thread missed while the machine was busy (the
/// backend's model loading beside it) costs a word's edge, not the
/// dictation: it is noted, the account starts over and capture goes on.
#[test]
fn a_small_gap_is_noted_and_capture_goes_on() {
    let (mut path, mut rx, shared) = data_path(1 << 16, mono());
    path.account(0, GRAPH, 341);
    path.account(CYCLE, GRAPH, 341);
    path.account(3 * CYCLE, GRAPH, 341);
    path.account(3 * CYCLE + 9_600, GRAPH, 3_200);
    assert_eq!(shared.loss(), None, "a gap is not a loss");
    let (count, lost) = shared.take_gaps().expect("the gap is noted");
    assert_eq!(count, 1);
    assert!(
        lost > LOSS_TOLERANCE && lost < Duration::from_millis(22),
        "{lost:?}"
    );
    assert_eq!(shared.take_gaps(), None, "taken once");
    assert_eq!(path.deliver(&[7; 16]), 8);
    let held: Vec<u8> = rx.read_chunk(rx.slots()).unwrap().into_iter().collect();
    assert_eq!(held, [7; 16], "audio after the gap is still handed over");
    // The account started over: the next gap is its own.
    path.account(5 * CYCLE + 9_600, GRAPH, 341);
    path.account(5 * CYCLE + 2 * 9_600, GRAPH, 3_200);
    assert_eq!(shared.take_gaps().map(|(count, _)| count), Some(1));
    assert_eq!(shared.loss(), None);
}

#[test]
fn a_gap_of_half_a_second_or_the_second_of_them_is_a_loss() {
    let (mut path, _rx, shared) = data_path(8, mono());
    path.account(0, GRAPH, 341);
    path.account(CYCLE, GRAPH, 341);
    // 600 ms of graph cycles the data thread never saw.
    let missed = CYCLE + 28_800;
    path.account(missed, GRAPH, 341);
    path.account(missed + 9_600, GRAPH, 3_200);
    assert!(matches!(shared.loss(), Some(Loss::Missed(_))));
    assert_eq!(shared.take_gaps(), None);

    let (mut path, _rx, shared) = data_path(8, mono());
    let mut ticks = 0;
    path.account(ticks, GRAPH, 341);
    for _ in 0..3 {
        // Each gap is 400 ms, under the bar; together they are over.
        ticks += CYCLE;
        path.account(ticks, GRAPH, 341);
        ticks += 19_200;
        path.account(ticks, GRAPH, 341);
        ticks += 9_600;
        path.account(ticks, GRAPH, 3_200);
    }
    assert!(matches!(shared.loss(), Some(Loss::Missed(_))));
}

#[test]
fn a_small_deficit_at_the_tail_is_not_a_fault() {
    assert_eq!(
        tail_loss(Some(Loss::Missed(Duration::from_millis(96)))),
        None
    );
    assert_eq!(
        tail_loss(Some(Loss::Missed(Duration::from_millis(600)))),
        Some(Loss::Missed(Duration::from_millis(600)))
    );
    assert_eq!(tail_loss(None), None);
}

#[test]
fn a_state_change_restarts_the_loss_account() {
    let (mut path, _rx, shared) = data_path(8, mono());
    path.account(0, GRAPH, 341);
    shared.epoch.fetch_add(1, Ordering::AcqRel);
    let resumed = 48_000 * 10;
    path.account(resumed, GRAPH, 341);
    assert_eq!(shared.loss(), None);
    path.account(resumed + 2 * CYCLE, GRAPH, 341);
    path.account(resumed + 2 * CYCLE + 9_600, GRAPH, 3_200);
    assert!(shared.take_gaps().is_some());
}

#[test]
fn selected_channels_are_downmixed_into_the_realtime_ring() {
    let (mut path, mut rx, _) = data_path(64, Mix::new(Some(&[2, 3]), 4, 1));
    let frames = s16(&[100, 200, 300, 400, -100, -200, -300, -400]);
    assert_eq!(path.deliver(&frames), 2);
    let out: Vec<u8> = rx.read_chunk(rx.slots()).unwrap().into_iter().collect();
    assert_eq!(out, s16(&[350, -350]));
}

#[test]
fn a_downmix_the_realtime_ring_cannot_hold_overflows() {
    let (mut path, rx, shared) = data_path(2, Mix::new(Some(&[0, 1]), 2, 1));
    assert_eq!(path.deliver(&s16(&[1, 3, 5, 7])), 2);
    assert_eq!(shared.loss(), Some(Loss::Overflow));
    assert_eq!(rx.slots(), 0);
}

#[test]
fn a_mix_without_a_usable_selection_passes_the_stream_through() {
    for mix in [
        Mix::new(Some(&[]), 2, 2),
        Mix::new(Some(&[1]), 2, 0),
        Mix::new(None, 2, 2),
    ] {
        assert!(matches!(mix, Mix::Passthrough { frame_bytes: 4 }));
    }
    assert_eq!(Mix::new(None, 2, 2).frames(&[0; 9]), 2);
    assert_eq!(Mix::new(Some(&[0]), 3, 1).frames(&[0; 13]), 2);
    assert_eq!(Mix::new(Some(&[0]), 4, 1).frames(&[0; 24]), 3);
}

#[test]
fn the_stream_is_wide_enough_for_every_selected_channel() {
    assert_eq!(stream_channels(Some(&[2, 3]), 1), 4);
    assert_eq!(stream_channels(Some(&[5, 0]), 2), 6);
    assert_eq!(stream_channels(Some(&[]), 2), 1);
    assert_eq!(stream_channels(None, 2), 2);
}

#[test]
fn a_plain_request_names_its_channels_so_the_graph_can_mix_to_them() {
    use pipewire::spa::sys::{
        SPA_AUDIO_CHANNEL_FL, SPA_AUDIO_CHANNEL_FR, SPA_AUDIO_CHANNEL_MONO,
        SPA_AUDIO_CHANNEL_UNKNOWN,
    };

    let mono = channel_positions(None, 1).expect("mono is positioned");
    assert_eq!(mono[0], SPA_AUDIO_CHANNEL_MONO);
    assert_eq!(
        mono[1], SPA_AUDIO_CHANNEL_UNKNOWN,
        "only channel 0 is named"
    );

    let stereo = channel_positions(None, 2).expect("stereo is positioned");
    assert_eq!(
        [stereo[0], stereo[1]],
        [SPA_AUDIO_CHANNEL_FL, SPA_AUDIO_CHANNEL_FR]
    );
    assert_eq!(stereo[2], SPA_AUDIO_CHANNEL_UNKNOWN, "only two are named");
}

#[test]
fn a_selection_and_an_unguessable_layout_stay_unpositioned() {
    // A selection addresses the device's channels by index and mixes them
    // itself, so the graph must not mix (and renumber) first.
    assert!(channel_positions(Some(&[2, 3]), 4).is_none());
    assert!(channel_positions(Some(&[0]), 1).is_none());
    // 4 channels may be quad or 3.1; there is nothing to guess from.
    assert!(channel_positions(None, 4).is_none());
    assert!(channel_positions(None, 0).is_none());
}

#[test]
fn selected_channels_downmix_to_each_output_channel() {
    let (mut path, mut rx, _) = data_path(64, Mix::new(Some(&[1, 0]), 2, 2));
    assert_eq!(path.deliver(&s16(&[1, 2, 3, 4, 5, 6])), 3);
    let out: Vec<u8> = rx.read_chunk(rx.slots()).unwrap().into_iter().collect();
    assert_eq!(out, s16(&[2, 1, 4, 3, 6, 5]));
}

#[test]
fn a_loss_outranks_a_clean_end_but_not_an_earlier_fault() {
    let lost = Loss::Missed(Duration::from_millis(40));
    assert_eq!(final_ending(Some(Ending::Clean), None), Some(Ending::Clean));
    assert_eq!(final_ending(None, None), None);
    assert_eq!(
        final_ending(Some(Ending::Clean), Some(lost)),
        Some(Ending::Fault(lost.into_error()))
    );
    assert_eq!(
        final_ending(None, Some(Loss::Overflow)),
        Some(Ending::Fault(Loss::Overflow.into_error()))
    );
    let earlier = Ending::Fault(CaptureError::DeviceUnavailable("gone".into()));
    assert_eq!(
        final_ending(
            Some(Ending::Fault(CaptureError::DeviceUnavailable(
                "gone".into()
            ))),
            Some(lost)
        ),
        Some(earlier)
    );
}

fn one(drain: Drain) -> Mixer {
    let mut mixer = Mixer::default();
    mixer.add(0, drain);
    mixer
}

fn pcm(samples: &[i16]) -> Vec<u8> {
    samples.iter().flat_map(|s| s.to_le_bytes()).collect()
}

async fn heard(ring: &crate::ring::Ring) -> Vec<u8> {
    let mut got = Vec::new();
    while let Some(Ok(chunk)) = ring.next().await {
        got.extend_from_slice(&chunk.data);
    }
    got
}

/// A browser has a stream per tab: the silent one beside the one that
/// plays adds nothing, and nothing is heard twice.
#[tokio::test]
async fn an_applications_streams_are_mixed_not_doubled() {
    let (mut quiet, quiet_rx, quiet_shared) = data_path(64, mono());
    let (mut loud, loud_rx, loud_shared) = data_path(64, mono());
    let mut mixer = Mixer::default();
    mixer.add(
        1,
        Drain {
            ring: quiet_rx,
            shared: quiet_shared,
        },
    );
    mixer.add(
        2,
        Drain {
            ring: loud_rx,
            shared: loud_shared,
        },
    );
    let (mut producer, ring) = producer();
    quiet.deliver(&pcm(&[0, 0, 0]));
    loud.deliver(&pcm(&[100, -200, 300]));
    assert!(mixer.run(&mut producer).delivered);
    producer.finish(None);
    assert_eq!(heard(&ring).await, pcm(&[100, -200, 300]));
}

/// A stream that goes still has its last audio heard, and one that comes
/// adds from where it starts, with no gap or repeat between.
#[tokio::test]
async fn a_stream_that_goes_or_comes_loses_and_repeats_nothing() {
    let (mut first, first_rx, first_shared) = data_path(64, mono());
    let (mut second, second_rx, second_shared) = data_path(64, mono());
    let mut mixer = Mixer::default();
    mixer.add(
        1,
        Drain {
            ring: first_rx,
            shared: first_shared,
        },
    );
    let (mut producer, ring) = producer();
    first.deliver(&pcm(&[1, 2]));
    assert!(mixer.run(&mut producer).delivered);
    first.deliver(&pcm(&[3]));
    mixer.retire(1);
    assert!(!mixer.holds(1));
    mixer.add(
        2,
        Drain {
            ring: second_rx,
            shared: second_shared,
        },
    );
    second.deliver(&pcm(&[10, 20]));
    assert!(mixer.run(&mut producer).delivered);
    assert!(!mixer.run(&mut producer).delivered);
    producer.finish(None);
    assert_eq!(heard(&ring).await, pcm(&[1, 2, 13, 20]));
}

#[test]
fn mixing_saturates_and_pads_the_shorter() {
    let mut mixed = pcm(&[i16::MAX, 5]);
    mix_into(&mut mixed, &pcm(&[10, 5, 7]));
    assert_eq!(mixed, pcm(&[i16::MAX, 10, 7]));
    let mut empty = Vec::new();
    mix_into(&mut empty, &pcm(&[4]));
    assert_eq!(empty, pcm(&[4]));
}

#[test]
fn an_application_target_matches_each_of_its_output_streams() {
    let stream = |app: &'static str| {
        std::collections::HashMap::from([
            ("media.class", "Stream/Output/Audio"),
            ("object.serial", "7"),
            ("application.name", app),
        ])
    };
    let hit = |p: &std::collections::HashMap<&str, &str>| {
        target_matches(TargetKind::App, "Firefox", |k| p.get(k).copied())
    };
    assert!(hit(&stream("Firefox")));
    assert!(!hit(&stream("Spotify")));
    let mic = std::collections::HashMap::from([
        ("media.class", "Audio/Source"),
        ("node.name", "Firefox"),
        ("object.serial", "8"),
    ]);
    assert!(!hit(&mic));
}

#[tokio::test]
async fn a_drain_moves_the_audio_buffered_before_a_loss_then_reports_it() {
    let (mut path, rx, shared) = data_path(8, mono());
    let mut drain = one(Drain { ring: rx, shared });
    let (mut producer, ring) = producer();
    path.deliver(&[1; 6]);
    assert_eq!(
        drain.run(&mut producer),
        Drained {
            delivered: true,
            abandoned: false,
            loss: None,
            gaps: None
        }
    );
    // Wraps the ring's end.
    path.deliver(&[2; 6]);
    path.deliver(&[3; 4]);
    assert_eq!(
        drain.run(&mut producer),
        Drained {
            delivered: true,
            abandoned: false,
            loss: Some(Loss::Overflow),
            gaps: None
        }
    );
    assert!(!drain.run(&mut producer).delivered);
    producer.finish(None);
    let mut got = Vec::new();
    while let Some(Ok(chunk)) = ring.next().await {
        got.extend_from_slice(&chunk.data);
    }
    assert_eq!(got, [[1; 6], [2; 6]].concat());
}

#[test]
fn a_drain_reports_a_consumer_that_has_gone() {
    let (mut path, rx, shared) = data_path(8, mono());
    let mut drain = one(Drain { ring: rx, shared });
    let (mut producer, ring) = producer();
    ring.close();
    assert!(!drain.run(&mut producer).abandoned);
    path.deliver(&[0; 2]);
    assert!(drain.run(&mut producer).abandoned);
}

#[test]
fn the_realtime_ring_holds_its_buffer_of_the_negotiated_format() {
    let stereo = CoreFormat {
        sample_rate_hz: 48_000,
        channels: 2,
        sample_width_bytes: 2,
    };
    let (tx, rx) = realtime_ring(stereo);
    assert_eq!(tx.slots(), 384_000);
    assert_eq!(rx.slots(), 0);
}

#[test]
fn losses_are_backend_faults_naming_the_cause() {
    let shared = Shared::default();
    shared.latch(Loss::Missed(Duration::ZERO));
    assert_eq!(shared.loss(), Some(Loss::Missed(Duration::from_micros(1))));
    shared.latch(Loss::Missed(Duration::MAX));
    assert_eq!(
        shared.loss(),
        Some(Loss::Missed(Duration::from_micros(u64::MAX - 1)))
    );
    let CaptureError::Backend(msg) = Loss::Missed(Duration::from_millis(250)).into_error() else {
        panic!("expected CaptureError::Backend for Missed");
    };
    assert!(msg.starts_with("250 ms of audio was lost"), "{msg}");
    let CaptureError::Backend(msg) = Loss::Overflow.into_error() else {
        panic!("expected CaptureError::Backend for Overflow");
    };
    assert!(msg.contains("overflowed") && msg.contains("2 s"), "{msg}");
}

/// T025 (pure unit): pick + downmix interleaved S16 frames by channel index.
#[test]
fn select_channels_downmix_to_mono() {
    // 4-channel frame: [100, 200, 300, 400], select ch2+ch3 → mono avg=350.
    let frame: Vec<u8> = [100i16, 200, 300, 400]
        .iter()
        .flat_map(|s| s.to_le_bytes())
        .collect();
    let out = select_channels_s16(&frame, 4, &[2, 3], 1);
    assert_eq!(out.len(), 2);
    assert_eq!(i16::from_le_bytes([out[0], out[1]]), 350);
}

#[test]
fn select_channels_identity_stereo() {
    // 4-channel frame, select ch0+ch2 → stereo [100, 300].
    let frame: Vec<u8> = [100i16, 200, 300, 400]
        .iter()
        .flat_map(|s| s.to_le_bytes())
        .collect();
    let out = select_channels_s16(&frame, 4, &[0, 2], 2);
    assert_eq!(out.len(), 4);
    assert_eq!(i16::from_le_bytes([out[0], out[1]]), 100);
    assert_eq!(i16::from_le_bytes([out[2], out[3]]), 300);
}

#[test]
fn select_channels_drops_trailing_partial_frame() {
    // 4 bytes = 1 frame of stereo + a dangling nothing; in=2, select ch1.
    let data: Vec<u8> = [10i16, 20].iter().flat_map(|s| s.to_le_bytes()).collect();
    let out = select_channels_s16(&data, 2, &[1], 1);
    assert_eq!(out.len(), 2);
    assert_eq!(i16::from_le_bytes([out[0], out[1]]), 20);
}

#[test]
fn select_channels_out_of_range_index_contributes_silence() {
    // Select ch5 from a stereo frame: no valid source → 0.
    let frame: Vec<u8> = [100i16, 200].iter().flat_map(|s| s.to_le_bytes()).collect();
    let out = select_channels_s16(&frame, 2, &[5], 1);
    assert_eq!(i16::from_le_bytes([out[0], out[1]]), 0);
    assert_eq!(select_channels_s16(&frame, 2, &[2], 1), s16(&[0]));
}
