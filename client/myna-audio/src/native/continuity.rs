//! Stream-clock continuity and audio-loss accounting, kept free of `PipeWire`
//! I/O so xrun, phase-slip, and quantum-change behaviour is unit-testable.

use std::time::Duration;

use myna_core::CaptureError;

use super::datapath::REALTIME_BUFFER;

/// Deficit tolerated before it is even a candidate for lost audio: under one
/// default quantum (1024 frames at 48 kHz), far above the sub-frame resampler
/// jitter. It is also the floor under the phase credit in [`Continuity`].
pub(super) const LOSS_TOLERANCE: Duration = Duration::from_millis(20);

/// Audio that must arrive after a deficit appears before the deficit counts as
/// lost. Delivery runs in and out of phase with the stream clock by a cycle,
/// so a deficit is routinely repaid by the very next callback; audio the graph
/// overwrote is never repaid. Nine default quanta (21.3 ms each at 48 kHz),
/// and five times the largest repaid deficit the A1 capture load matrix
/// recorded (37 ms): it defers a real fault by at most this much audio,
/// never hides it.
pub(super) const LOSS_CONFIRM: Duration = Duration::from_millis(200);

/// The most one gap of missed graph cycles costs and still lets the dictation
/// go on: a busy machine (the backend loading its model beside capture) drops
/// a cycle or a few, which damages the edge of a word, where ending the
/// dictation loses all of it. A longer one is a fault.
pub(super) const GAP_TOLERATED: Duration = Duration::from_millis(500);

/// The most the gaps of one capture add up to before it is a fault.
pub(super) const GAPS_TOLERATED_TOTAL: Duration = Duration::from_secs(1);

/// How far a delivery has to move before it is the graph changing its cycle
/// rather than the resampler rounding one up and the next down (a frame either
/// way). Quanta move by factors of two.
const CYCLE_CHANGE: f64 = 1.25;

/// Audio the graph produced for this stream but never handed over. `PipeWire`
/// overwrites the buffer of each graph cycle the data thread misses (an xrun)
/// without reporting it, but the stream clock still advances for every cycle,
/// so clock minus delivered frames is the loss.
///
/// Delivery and the stream clock run in and out of phase by a cycle: on a
/// loaded 48 kHz graph a cycle's tick advance and its buffer reach `process`
/// in two callbacks, one reporting two quanta of clock with one quantum of
/// audio and the next the missing quantum with `pw_time.ticks` unmoved. So
/// every delivery counts, whether or not the clock moved; the account may run
/// one graph cycle ahead of the clock; and a deficit is loss only once
/// [`LOSS_CONFIRM`] of later audio has failed to repay it.
///
/// The account holds only within one clock domain and one graph cycle. Both
/// can change without the stream leaving `Streaming` (a rate switch, a quantum
/// change), and the phase either leaves behind belongs to a geometry that no
/// longer exists, so either restarts the account rather than being charged as
/// loss.
pub(super) struct Continuity {
    rate: f64,
    /// The clock domain `last_ticks` was read in.
    domain: Option<(u32, u32)>,
    last_ticks: Option<u64>,
    /// Frames owed. Negative is the account running ahead of the clock, and is
    /// bounded to one cycle so no surplus can pay for a real loss.
    owed: f64,
    /// Frames in one graph cycle: the smallest tick advance seen since the
    /// last restart, since a missed cycle only ever makes an advance larger.
    cycle: f64,
    /// Audio delivered while `owed` has been over [`LOSS_TOLERANCE`], `None`
    /// while it is under.
    unrepaid: Option<f64>,
    /// Frames in one callback's delivery, the graph's cycle as handed over,
    /// and how many deliveries running have disagreed with it.
    delivery: f64,
    disagreed: u32,
}

impl Continuity {
    pub(super) fn new(rate: u32) -> Self {
        Self {
            rate: f64::from(rate),
            domain: None,
            last_ticks: None,
            owed: 0.0,
            cycle: 0.0,
            unrepaid: None,
            delivery: 0.0,
            disagreed: 0,
        }
    }

    /// The stream changed state; nothing is owed across a pause. The cycle
    /// measurement is the graph's, not the account's, and outlives this.
    /// A gap was noted, not faulted: start the account over from here.
    pub(super) fn forgive(&mut self) {
        self.owed = 0.0;
        self.unrepaid = None;
    }

    pub(super) fn restart(&mut self) {
        self.last_ticks = None;
        self.owed = 0.0;
        self.cycle = 0.0;
        self.unrepaid = None;
    }

    /// Fold one delivery into the cycle measurement, reporting a graph cycle
    /// that changed. The graph hands one cycle over per callback, so the size
    /// of a delivery is the cycle it ran at; a burst of buffers or a short
    /// last one moves a single delivery, a quantum change moves every one
    /// after it, so it takes two in a row to count. An empty delivery is no
    /// cycle at all.
    fn measure(&mut self, frames: u64) -> bool {
        #[expect(
            clippy::as_conversions,
            clippy::cast_precision_loss,
            reason = "frame count to f64 cycle length"
        )]
        let frames = frames as f64;
        if frames == 0.0 {
            return false;
        }
        if self.delivery == 0.0 {
            self.delivery = frames;
            return false;
        }
        if frames <= self.delivery * CYCLE_CHANGE && frames * CYCLE_CHANGE >= self.delivery {
            self.disagreed = 0;
            return false;
        }
        self.disagreed += 1;
        if self.disagreed < 2 {
            return false;
        }
        self.disagreed = 0;
        self.delivery = frames;
        true
    }

    /// `frames` arrived at stream clock `ticks` (in `graph_rate` units).
    /// Returns the loss once a deficit past [`LOSS_TOLERANCE`] has outlived
    /// [`LOSS_CONFIRM`] of later audio.
    pub(super) fn delivered(
        &mut self,
        ticks: u64,
        graph_rate: (u32, u32),
        frames: u64,
    ) -> Option<Duration> {
        // A rateless report (`denom` 0) says nothing about the domain, and is
        // written off below rather than restarting the account.
        let domain = (graph_rate.1 != 0).then_some(graph_rate);
        if self.measure(frames) || (domain.is_some() && domain != self.domain) {
            self.restart();
            self.domain = domain;
        }
        let last = self.last_ticks.replace(ticks)?;
        let (num, denom) = graph_rate;
        // A clock that did not move (a rebase, or the second callback of a
        // split cycle) produced nothing over this interval. Its frames still
        // arrived, so they still count.
        let expected = if ticks > last && denom != 0 {
            #[expect(
                clippy::as_conversions,
                clippy::cast_precision_loss,
                reason = "PipeWire stream clock tick delta to f64 frames"
            )]
            let delta = (ticks - last) as f64;
            delta * f64::from(num) * self.rate / f64::from(denom)
        } else {
            0.0
        };
        if expected > 0.0 && (self.cycle == 0.0 || expected < self.cycle) {
            self.cycle = expected;
        }
        let tolerance = LOSS_TOLERANCE.as_secs_f64() * self.rate;
        #[expect(
            clippy::as_conversions,
            clippy::cast_precision_loss,
            reason = "delivered frame count to f64"
        )]
        let frames_f64 = frames as f64;
        self.owed = (self.owed + expected - frames_f64).max(-self.cycle.max(tolerance));
        if self.owed <= tolerance {
            self.unrepaid = None;
            return None;
        }
        match self.unrepaid.as_mut() {
            // The delivery that opened the deficit is no evidence against it.
            None => {
                self.unrepaid = Some(0.0);
                None
            }
            Some(arrived) => {
                *arrived += frames_f64;
                (*arrived >= LOSS_CONFIRM.as_secs_f64() * self.rate)
                    .then(|| Duration::from_secs_f64(self.owed / self.rate))
            }
        }
    }

    /// The deficit standing right now, for a capture that is ending: no later
    /// audio can repay it any more, so [`LOSS_CONFIRM`] would never run out.
    /// Reported only past what the phase of one graph cycle and the tolerance
    /// together explain, which no split cycle can reach; a smaller deficit
    /// stays unreportable at the tail, as it is mid-capture.
    pub(super) fn outstanding(&self) -> Option<Duration> {
        let tolerance = LOSS_TOLERANCE.as_secs_f64() * self.rate;
        (self.owed > self.cycle.max(tolerance) + tolerance)
            .then(|| Duration::from_secs_f64(self.owed / self.rate))
    }
}

/// The fault when graph cycles went by without reaching the capture thread.
fn lost_audio_message(lost: Duration) -> String {
    format!(
        "{} ms of audio was lost: the capture thread could not keep up, the system may be overloaded",
        lost.as_millis()
    )
}

/// The fault when the loop thread fell too far behind the data thread.
fn overflow_message() -> String {
    format!(
        "the capture buffer overflowed: audio waited more than {} s to be read, the system may be overloaded",
        REALTIME_BUFFER.as_secs()
    )
}

/// Audio the data thread could not hand over.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Loss {
    /// Graph cycles went by without their buffers reaching `process`.
    Missed(Duration),
    /// The realtime ring was full.
    Overflow,
}

impl Loss {
    pub(super) fn into_error(self) -> CaptureError {
        CaptureError::Backend(match self {
            Loss::Missed(lost) => lost_audio_message(lost),
            Loss::Overflow => overflow_message(),
        })
    }
}

/// The deficit a capture ended on, as a fault: only one a gap could not be.
pub(super) fn tail_loss(unconfirmed: Option<Loss>) -> Option<Loss> {
    unconfirmed.filter(|loss| !matches!(loss, Loss::Missed(lost) if *lost < GAP_TOLERATED))
}

/// Say what the gaps of a capture were, so a dictation that went on from them
/// is not one that silently lost audio.
pub(super) fn note_gaps(gaps: Option<(u32, Duration)>) {
    if let Some((count, lost)) = gaps {
        myna_core::info_log!(
            "capture",
            "audio gap: {count} stretch(es) of missed cycles, {} ms in all; capture went on",
            lost.as_millis()
        );
    }
}
