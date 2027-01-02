//! Lock-free realtime data path, ring draining, multi-stream mixing, and
//! channel selection/downmix — decoupled from the `PipeWire` loop and stream
//! lifecycle.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use bytes::Bytes;

use super::continuity::{Continuity, GAP_TOLERATED, GAPS_TOLERATED_TOTAL, Loss};
use crate::backend::Producer;

/// Width of `spa_audio_info_raw`'s channel-position array, which
/// `AudioInfoRaw::set_position` takes whole regardless of the channel count.
#[expect(
    clippy::as_conversions,
    reason = "SPA_AUDIO_MAX_CHANNELS C u32 constant to Rust array length"
)]
pub(super) const MAX_CHANNELS: usize = pipewire::spa::sys::SPA_AUDIO_MAX_CHANNELS as usize;

/// Audio the realtime ring holds while the loop thread is not draining it.
/// The loop thread is an ordinary thread waking every `POLL`, and even with
/// every core oversubscribed several times over the scheduler runs it within
/// tens of milliseconds: two orders of magnitude of headroom, for 64 KB at
/// 16 kHz mono (384 KB at 48 kHz stereo). Starving it longer overflows the
/// ring, which faults.
pub(super) const REALTIME_BUFFER: Duration = Duration::from_secs(2);

/// The only state `process` shares with the loop thread.
#[derive(Default)]
pub(super) struct Shared {
    /// Bumped by the loop thread on every stream state change.
    pub(super) epoch: AtomicU32,
    /// The data thread's one [`Loss`]: `0` none, `u64::MAX` an overflow,
    /// otherwise the microseconds missed.
    loss: AtomicU64,
    /// The deficit standing at the last delivery, in the same code, which
    /// only a capture that has ended reads: mid-capture it is a candidate for
    /// loss, not loss.
    unconfirmed: AtomicU64,
    /// Gaps the data thread noted and went on from, since the loop thread
    /// last took them: their count and the microseconds they add up to.
    gaps: AtomicU32,
    gap_micros: AtomicU64,
}

impl Shared {
    const OVERFLOW: u64 = u64::MAX;

    pub(super) fn note_gap(&self, lost: Duration) {
        self.gap_micros.fetch_add(micros(lost), Ordering::AcqRel);
        self.gaps.fetch_add(1, Ordering::AcqRel);
    }

    pub(super) fn take_gaps(&self) -> Option<(u32, Duration)> {
        let count = self.gaps.swap(0, Ordering::AcqRel);
        let lost = self.gap_micros.swap(0, Ordering::AcqRel);
        (count > 0).then(|| (count, Duration::from_micros(lost)))
    }

    pub(super) fn latch(&self, loss: Loss) {
        let code = match loss {
            Loss::Overflow => Self::OVERFLOW,
            Loss::Missed(duration) => micros(duration),
        };
        self.loss.store(code, Ordering::Release);
    }

    pub(super) fn loss(&self) -> Option<Loss> {
        match self.loss.load(Ordering::Acquire) {
            0 => None,
            Self::OVERFLOW => Some(Loss::Overflow),
            micros => Some(Loss::Missed(Duration::from_micros(micros))),
        }
    }

    pub(super) fn hold(&self, deficit: Option<Duration>) {
        self.unconfirmed
            .store(deficit.map_or(0, micros), Ordering::Release);
    }

    pub(super) fn unconfirmed(&self) -> Option<Loss> {
        match self.unconfirmed.load(Ordering::Acquire) {
            0 => None,
            micros => Some(Loss::Missed(Duration::from_micros(micros))),
        }
    }
}

/// A duration as the microsecond code the [`Shared`] atomics carry: never `0`
/// (nothing) nor [`Shared::OVERFLOW`].
fn micros(lost: Duration) -> u64 {
    u64::try_from(lost.as_micros())
        .unwrap_or(u64::MAX)
        .clamp(1, Shared::OVERFLOW - 1)
}

/// How the data thread turns a stream buffer into the negotiated format.
pub(super) enum Mix {
    /// The stream already carries the negotiated channels.
    Passthrough { frame_bytes: usize },
    /// Pick channel indices from an `in_channels`-wide stream; each bucket of
    /// indices averages into one output channel (§9, T025).
    Select {
        in_channels: usize,
        buckets: Vec<Vec<usize>>,
    },
}

impl Mix {
    pub(super) fn new(selection: Option<&[u8]>, in_channels: usize, out_channels: usize) -> Self {
        match selection {
            Some(selected) if !selected.is_empty() && out_channels > 0 => Mix::Select {
                in_channels: in_channels.max(1),
                buckets: channel_buckets(selected, out_channels),
            },
            _ => Mix::Passthrough {
                frame_bytes: in_channels.max(1) * 2,
            },
        }
    }

    /// Whole stream frames in `samples`.
    pub(super) fn frames(&self, samples: &[u8]) -> u64 {
        let frame_bytes = match self {
            Mix::Passthrough { frame_bytes } => *frame_bytes,
            Mix::Select { in_channels, .. } => in_channels * 2,
        };
        u64::try_from(samples.len() / frame_bytes).unwrap_or(u64::MAX)
    }
}

/// Wall time elapsed minus monotonic time elapsed since the path began.
/// Suspend stops the monotonic clock and not the wall clock, so this grows
/// by the time the machine was asleep.
pub(super) type Skew = Box<dyn Fn() -> Duration + Send>;

pub(super) fn system_skew() -> Skew {
    let (monotonic, wall) = (Instant::now(), SystemTime::now());
    Box::new(move || {
        wall.elapsed()
            .unwrap_or(Duration::ZERO)
            .saturating_sub(monotonic.elapsed())
    })
}

/// A sleep this long between two deliveries breaks the stream: the graph's
/// cycles stopped with the machine, and the stretch is not lost audio.
const SLEPT: Duration = Duration::from_secs(1);

/// Everything `process` touches, owned by the realtime data thread. It reaches
/// the loop thread only through the ring and [`Shared`]; none of it allocates,
/// locks or blocks.
pub(super) struct DataPath {
    ring: rtrb::Producer<u8>,
    shared: Arc<Shared>,
    mix: Mix,
    continuity: Continuity,
    epoch: u32,
    /// A loss ends capture: nothing after it is handed over.
    lost: bool,
    /// What the gaps noted so far add up to.
    gapped: Duration,
    skew: Skew,
    seen: Duration,
}

impl DataPath {
    pub(super) fn new(ring: rtrb::Producer<u8>, shared: Arc<Shared>, mix: Mix, rate: u32) -> Self {
        Self::with_skew(ring, shared, mix, rate, system_skew())
    }

    pub(super) fn with_skew(
        ring: rtrb::Producer<u8>,
        shared: Arc<Shared>,
        mix: Mix,
        rate: u32,
        skew: Skew,
    ) -> Self {
        let seen = skew();
        Self {
            ring,
            shared,
            mix,
            continuity: Continuity::new(rate),
            epoch: 0,
            lost: false,
            gapped: Duration::ZERO,
            skew,
            seen,
        }
    }

    /// Hand one non-empty buffer to the loop thread, whole or not at all.
    /// Returns its frames.
    pub(super) fn deliver(&mut self, samples: &[u8]) -> u64 {
        let frames = self.mix.frames(samples);
        if self.lost {
            return frames;
        }
        let written = match &self.mix {
            Mix::Passthrough { .. } => self.ring.push_entire_slice(samples).is_ok(),
            Mix::Select {
                in_channels,
                buckets,
            } => match self.ring.write_chunk_uninit(
                usize::try_from(frames).unwrap_or(usize::MAX) * buckets.len() * 2,
            ) {
                Ok(chunk) => {
                    chunk.fill_from_iter(downmix_s16(samples, *in_channels, buckets));
                    true
                }
                Err(_) => false,
            },
        };
        if !written {
            self.lose(Loss::Overflow);
        }
        frames
    }

    /// `frames` arrived with the stream clock at `ticks`.
    pub(super) fn account(&mut self, ticks: u64, graph_rate: (u32, u32), frames: u64) {
        let epoch = self.shared.epoch.load(Ordering::Acquire);
        if epoch != self.epoch {
            self.epoch = epoch;
            self.continuity.restart();
        }
        let skew = (self.skew)();
        if skew.saturating_sub(self.seen) >= SLEPT {
            self.continuity.restart();
        }
        self.seen = skew;
        match self.continuity.delivered(ticks, graph_rate, frames) {
            Some(lost) if lost < GAP_TOLERATED && self.gapped + lost < GAPS_TOLERATED_TOTAL => {
                self.gapped += lost;
                self.shared.note_gap(lost);
                self.continuity.forgive();
            }
            Some(lost) => self.lose(Loss::Missed(lost)),
            // A deficit no confirmation window has run out on yet, for the
            // loop thread to read if capture ends before one can. A latched
            // loss outranks it there, so it needs no guard here.
            None => self.shared.hold(self.continuity.outstanding()),
        }
    }

    fn lose(&mut self, loss: Loss) {
        if !std::mem::replace(&mut self.lost, true) {
            self.shared.latch(loss);
        }
    }
}

/// The loop thread's end of the data path.
pub(super) struct Drain {
    pub(super) ring: rtrb::Consumer<u8>,
    pub(super) shared: Arc<Shared>,
}

/// What one [`Mixer::run`] found.
#[derive(Debug, PartialEq)]
pub(super) struct Drained {
    pub(super) delivered: bool,
    /// The consumer has gone (abort).
    pub(super) abandoned: bool,
    /// The data thread lost audio; everything it buffered before has moved.
    pub(super) loss: Option<Loss>,
    /// Gaps it noted and went on from: how many, and how long together.
    pub(super) gaps: Option<(u32, Duration)>,
}

impl Drain {
    /// Move what the data thread buffered into `into`; the loss it latched,
    /// read first so everything written before the latch is already in.
    pub(super) fn read(&mut self, into: &mut Vec<u8>) -> Option<Loss> {
        let loss = self.shared.loss();
        let available = self.ring.slots();
        if available > 0
            && let Ok(chunk) = self.ring.read_chunk(available)
        {
            let (head, tail) = chunk.as_slices();
            into.extend_from_slice(head);
            into.extend_from_slice(tail);
            chunk.commit_all();
        }
        loss
    }

    /// The deficit the data thread ended on, once it is quiesced and no later
    /// audio can repay it. Only a capture that is over may read this.
    pub(super) fn unconfirmed(&self) -> Option<Loss> {
        self.shared.unconfirmed()
    }

    pub(super) fn take_gaps(&self) -> Option<(u32, Duration)> {
        self.shared.take_gaps()
    }
}

/// The streams of one capture, mixed. A source with one stream passes it
/// through; an application's streams (a browser has one per tab that plays)
/// add up sample by sample, so the tab that makes sound is heard whatever the
/// silent ones do and a stream that comes or goes only adds or stops adding
/// its own audio. What a stream buffered before it went still counts.
#[derive(Default)]
pub(super) struct Mixer {
    drains: Vec<(u32, Drain)>,
    retired: Vec<Vec<u8>>,
}

impl Mixer {
    pub(super) fn add(&mut self, id: u32, drain: Drain) {
        self.drains.push((id, drain));
    }

    pub(super) fn holds(&self, id: u32) -> bool {
        self.drains.iter().any(|(held, _)| *held == id)
    }

    /// Stream `id` is over: its last audio is mixed on the next run.
    pub(super) fn retire(&mut self, id: u32) {
        if let Some(at) = self.drains.iter().position(|(held, _)| *held == id) {
            let (_, mut drain) = self.drains.remove(at);
            let mut last = Vec::new();
            drain.read(&mut last);
            self.retired.push(last);
        }
    }

    pub(super) fn run(&mut self, producer: &mut Producer) -> Drained {
        let mut mixed = Vec::new();
        let mut loss = None;
        let mut gaps: Option<(u32, Duration)> = None;
        for (_, drain) in &mut self.drains {
            let mut bytes = Vec::new();
            loss = loss.or(drain.read(&mut bytes));
            if let Some((count, lost)) = drain.take_gaps() {
                let (n, total) = gaps.unwrap_or_default();
                gaps = Some((n + count, total + lost));
            }
            mix_into(&mut mixed, &bytes);
        }
        for bytes in self.retired.drain(..) {
            mix_into(&mut mixed, &bytes);
        }
        let delivered = !mixed.is_empty();
        let abandoned = delivered && !producer.push(Bytes::from(mixed));
        Drained {
            delivered,
            abandoned,
            loss,
            gaps,
        }
    }

    pub(super) fn unconfirmed(&self) -> Option<Loss> {
        self.drains.iter().find_map(|(_, d)| d.unconfirmed())
    }
}

/// Add S16LE samples `more` to `mixed`, which grows to the longer of the two;
/// the sum saturates instead of wrapping.
pub(super) fn mix_into(mixed: &mut Vec<u8>, more: &[u8]) {
    if mixed.is_empty() {
        mixed.extend_from_slice(more);
        return;
    }
    if more.len() > mixed.len() {
        mixed.resize(more.len(), 0);
    }
    for (a, b) in mixed
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip(more.as_chunks::<2>().0)
    {
        let [a0, a1] = a;
        let [s0, s1] = i16::from_le_bytes([*a0, *a1])
            .saturating_add(i16::from_le_bytes(*b))
            .to_le_bytes();
        *a0 = s0;
        *a1 = s1;
    }
}

/// The realtime ring for `format`, every page touched here so the data thread
/// never takes a page fault on first write.
pub(super) fn realtime_ring(
    format: myna_core::AudioFormat,
) -> (rtrb::Producer<u8>, rtrb::Consumer<u8>) {
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "realtime ring buffer duration in seconds to byte capacity"
    )]
    let capacity = (f64::from(format.bytes_per_second()) * REALTIME_BUFFER.as_secs_f64()) as usize;
    let (mut tx, mut rx) = rtrb::RingBuffer::new(capacity.max(1));
    if let Ok(chunk) = tx.write_chunk_uninit(tx.slots()) {
        chunk.fill_from_iter(std::iter::repeat(0));
    }
    if let Ok(chunk) = rx.read_chunk(rx.slots()) {
        chunk.commit_all();
    }
    (tx, rx)
}

/// Channels to ask the graph for (§9): with a selection, enough to contain
/// every selected index, which the process callback then picks and downmixes
/// to the negotiated count (T025); otherwise the negotiated count itself.
pub(super) fn stream_channels(selection: Option<&[u8]>, negotiated: u8) -> u32 {
    match selection {
        Some(indices) => indices.iter().max().map_or(1, |&max| u32::from(max) + 1),
        None => u32::from(negotiated),
    }
}

/// What each requested channel means, or `None` to leave the request
/// unpositioned.
///
/// A format that declares a channel count but no positions keeps
/// `AudioInfoRaw`'s `UNPOSITIONED` flag, which drops `SPA_FORMAT_AUDIO_position`
/// from the pod entirely. channelmix builds its matrix by matching source
/// positions against sink positions, so with none to match it falls back to
/// copying channel n to channel n: asking a stereo microphone for one channel
/// then yields its front-left channel alone, not a downmix, and the right
/// half of every stereo device is discarded in silence (measured: the other
/// channel arrives 100 dB down, `tests/pipewire_hw.rs`).
///
/// A channel *selection* is the one case that wants that raw mapping, because
/// it addresses the device's channels by index and mixes them itself
/// ([`channel_buckets`]) - naming positions there would have the graph mix
/// first and renumber what the indices refer to. Past stereo there is no
/// single right answer (4 channels may be quad or 3.1), so those stay
/// unpositioned too rather than guess a layout.
pub(crate) fn channel_positions(
    selection: Option<&[u8]>,
    channels: u32,
) -> Option<[u32; MAX_CHANNELS]> {
    if selection.is_some() {
        return None;
    }
    let named: &[u32] = match channels {
        1 => &[pipewire::spa::sys::SPA_AUDIO_CHANNEL_MONO],
        2 => &[
            pipewire::spa::sys::SPA_AUDIO_CHANNEL_FL,
            pipewire::spa::sys::SPA_AUDIO_CHANNEL_FR,
        ],
        _ => return None,
    };
    let mut position = [pipewire::spa::sys::SPA_AUDIO_CHANNEL_UNKNOWN; MAX_CHANNELS];
    if let Some(dst) = position.get_mut(..named.len()) {
        dst.copy_from_slice(named);
    }
    Some(position)
}

/// Which selected channel indices feed each output channel: all of them for
/// mono out, 1:1 when the counts match, otherwise round-robin (best-effort).
pub(super) fn channel_buckets(selected: &[u8], out_channels: usize) -> Vec<Vec<usize>> {
    let mut buckets = vec![Vec::new(); out_channels];
    for (n, &ch) in selected.iter().enumerate() {
        if let Some(bucket) = buckets.get_mut(n % out_channels) {
            bucket.push(usize::from(ch));
        }
    }
    buckets
}

/// Interleaved S16LE frames `in_channels` wide, each bucket of channel indices
/// averaged into one output sample. A trailing partial frame is dropped; an
/// index past the stream contributes nothing, and a bucket without a valid
/// index is silence. Lazy, so the data thread writes it straight into the ring.
pub(super) fn downmix_s16<'a>(
    data: &'a [u8],
    in_channels: usize,
    buckets: &'a [Vec<usize>],
) -> impl Iterator<Item = u8> + 'a {
    data.chunks_exact(in_channels * 2).flat_map(move |frame| {
        buckets.iter().flat_map(move |bucket| {
            let (sum, count) = bucket.iter().filter(|&&ch| ch < in_channels).fold(
                (0i32, 0i32),
                |(sum, count), &ch| {
                    let Some(&[lo, hi]) = frame.get(2 * ch..2 * ch + 2) else {
                        return (sum, count);
                    };
                    let sample = i16::from_le_bytes([lo, hi]);
                    (sum + i32::from(sample), count + 1)
                },
            );
            let mixed = if count > 0 {
                i16::try_from(sum / count).unwrap_or(0)
            } else {
                0
            };
            mixed.to_le_bytes()
        })
    })
}
