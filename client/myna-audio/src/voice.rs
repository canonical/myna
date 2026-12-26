//! Voice-activity observation for the stats tap: a port of murmure's
//! `AdaptiveVad` (audio/vad.rs), fed 20 ms frames as chunks enter the ring.
//! Pure observation, like the level meter: nothing here gates, trims or
//! delays audio. It answers three questions a UI or a session policy asks
//! after the fact - when was voice last heard, how quiet does this input get,
//! how loud is the speech on it.

use std::collections::VecDeque;
use std::time::Duration;

/// Analysis frame. Short enough that a word boundary lands inside a chunk,
/// long enough for a stable RMS at 16 kHz (320 samples).
pub(crate) const FRAME: Duration = Duration::from_millis(20);

/// Voice must stay above the silence threshold this long before it counts.
/// A keystroke or a cough decays through the smoother in well under this;
/// a spoken word does not.
pub(crate) const SUSTAIN: Duration = Duration::from_millis(200);

/// The voice measurements ignore everything below this. Speech carries next
/// to nothing under it, while a microphone's DC offset and the slow drift of
/// its bias would otherwise read as one endless word (issue #64: a -13 dBFS
/// offset on an AMD laptop's internal microphone).
pub(crate) const HIGH_PASS_HZ: f32 = 80.0;

/// Speech rises and falls at the rate of syllables, 2-8 Hz, which steady noise
/// and a slow swell of it lack. The loudness of the last `ENVELOPE` frames is
/// measured in that band after taking out its mean, slope and curve, as a
/// fraction of the mean. On FLEURS in seven languages at x1, x0.3 and x0.1 99
/// windows in 100 read 0.23 or more (median 0.7); steady white noise reads
/// 0.05 or less, and white or breathy noise under a swell slower than 1 Hz
/// 0.14 or less.
const ENVELOPE: usize = 50;
const MODULATION_MIN: f32 = 0.18;
/// Voice goes on counting this long after the last window that moved like
/// speech: a vowel held through a second of the window must not flicker it.
const MODULATION_HANGOVER: Duration = Duration::from_millis(500);
/// Only frames that count as active are measured, so the step from silence
/// into a noise is not mistaken for a syllable; a pause this long starts the
/// measure afresh, and fewer frames than `ENVELOPE_MIN` are too few to judge.
const ENVELOPE_GAP: Duration = Duration::from_millis(300);
const ENVELOPE_MIN: usize = 20;
const MODULATION_BINS: std::ops::RangeInclusive<usize> = 2..=8;
const INITIAL_FLOOR: f32 = 0.003;
const SPEECH_MIN: f32 = 0.004;
const SPEECH_MAX: f32 = 0.08;
const SILENCE_FACTOR: f32 = 0.6;

/// A frame is a sound while its smoothed level is within this factor (-36 dB)
/// of the loudest heard so far, and above `SOUND_NOISE_MARGIN` times the
/// quietest. Far lower than voice needs: what lies below it holds nothing a
/// recogniser still needs, which is what lets a stop tail end early. On
/// FLEURS and Charles' recordings the last word was never lost by a cut at
/// or after the last frame above it, less 100 ms.
const SOUND_FACTOR: f32 = 0.015_848_9;
const SOUND_NOISE_MARGIN: f32 = 2.0;

/// Per-session voice tracker. Feed it one RMS per [`FRAME`], in order.
#[derive(Clone, Debug)]
pub(crate) struct VoiceTracker {
    /// The adaptive floor that decides speech vs silence (murmure's).
    adaptive_floor: f32,
    smoothed: Option<f32>,
    started: bool,
    active_run: Duration,
    position: Duration,
    noise_floor: Option<f32>,
    speech_level: f32,
    last_voice: Option<Duration>,
    last_speech: Option<Duration>,
    loudest: f32,
    last_sound: Option<Duration>,
    envelope: VecDeque<f32>,
    modulated_until: Duration,
    gap: Duration,
}

impl Default for VoiceTracker {
    fn default() -> Self {
        Self {
            adaptive_floor: INITIAL_FLOOR,
            smoothed: None,
            started: false,
            active_run: Duration::ZERO,
            position: Duration::ZERO,
            noise_floor: None,
            speech_level: 0.0,
            last_voice: None,
            last_speech: None,
            loudest: 0.0,
            last_sound: None,
            envelope: VecDeque::with_capacity(ENVELOPE),
            modulated_until: Duration::ZERO,
            gap: Duration::ZERO,
        }
    }
}

impl VoiceTracker {
    /// Observe one frame's RMS (linear full scale) covering `frame` of audio.
    pub(crate) fn observe(&mut self, rms: f32, frame: Duration) {
        self.position += frame;
        if rms < self.adaptive_floor {
            self.adaptive_floor = 0.2 * rms + 0.8 * self.adaptive_floor;
        } else {
            let floor_base = self.adaptive_floor.max(SPEECH_MIN / 5.0);
            if rms <= floor_base * 10.0 {
                self.adaptive_floor = 0.005 * rms + 0.995 * self.adaptive_floor;
            }
        }
        let smoothed = match self.smoothed {
            Some(previous) => 0.3 * rms + 0.7 * previous,
            None => rms,
        };
        self.smoothed = Some(smoothed);
        let noise_floor = self.noise_floor.map_or(smoothed, |f| f.min(smoothed));
        self.noise_floor = Some(noise_floor);
        self.loudest = self.loudest.max(smoothed);
        if smoothed >= (self.loudest * SOUND_FACTOR).max(noise_floor * SOUND_NOISE_MARGIN) {
            self.last_sound = Some(self.position);
        }

        let speech_threshold = (self.adaptive_floor * 5.0).clamp(SPEECH_MIN, SPEECH_MAX);
        if smoothed > speech_threshold {
            self.started = true;
        }
        let silence_threshold = (self.adaptive_floor * 3.0)
            .clamp(SPEECH_MIN * SILENCE_FACTOR, SPEECH_MAX * SILENCE_FACTOR);
        let active = self.started && smoothed >= silence_threshold;
        if active {
            if self.envelope.len() == ENVELOPE {
                self.envelope.pop_front();
            }
            self.envelope.push_back(rms);
            self.gap = Duration::ZERO;
            self.active_run += frame;
            if self.active_run >= SUSTAIN {
                self.last_voice = Some(self.position);
                self.speech_level = self.speech_level.max(smoothed);
                if self.moving() {
                    self.last_speech = Some(self.position);
                }
            }
        } else {
            self.active_run = Duration::ZERO;
            self.gap += frame;
            if self.gap > ENVELOPE_GAP {
                self.envelope.clear();
            }
        }
    }

    /// Whether voice is moving like speech now or was within the hangover.
    fn moving(&mut self) -> bool {
        if self.modulated() {
            self.modulated_until = self.position + MODULATION_HANGOVER;
        }
        self.position <= self.modulated_until
    }

    /// Whether the last second of active loudness moves like speech.
    fn modulated(&self) -> bool {
        if self.envelope.len() < ENVELOPE_MIN {
            return false;
        }
        let len = f32::from(u8::try_from(self.envelope.len()).unwrap_or(u8::MAX));
        let mean = self.envelope.iter().sum::<f32>() / len;
        if mean <= 0.0 {
            return false;
        }
        // Take out the mean, the slope and the curve: a swell slower than a
        // second leaves nothing in the band but the edge of the window.
        #[expect(
            clippy::as_conversions,
            clippy::cast_precision_loss,
            reason = "frame and bin indexes to f32"
        )]
        let at = |i: usize| i as f32 - (len - 1.0) / 2.0;
        let curve_mean = (len * len - 1.0) / 12.0;
        let (mut xw, mut xx, mut qw, mut qq) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
        for (i, value) in self.envelope.iter().enumerate() {
            let (x, q) = (at(i), at(i) * at(i) - curve_mean);
            xw += x * value;
            xx += x * x;
            qw += q * value;
            qq += q * q;
        }
        // A Hann-windowed DFT of what is left, at k Hz for each k in the band
        // (the envelope runs at 50 Hz); a sinusoid of amplitude A reads
        // len / 4 * A.
        let mut power = 0.0_f32;
        for bin in MODULATION_BINS {
            let (mut re, mut im) = (0.0_f32, 0.0_f32);
            for (i, value) in self.envelope.iter().enumerate() {
                #[expect(
                    clippy::as_conversions,
                    clippy::cast_precision_loss,
                    reason = "frame and bin indexes to f32"
                )]
                let (x, k) = (i as f32, bin as f32);
                let (lin, quad) = (at(i), at(i) * at(i) - curve_mean);
                let rest = value - mean - xw / xx * lin - qw / qq * quad;
                let hann = 0.5 - 0.5 * (std::f32::consts::TAU * x / len).cos();
                let angle = std::f32::consts::TAU * k * x / 50.0;
                re += rest * hann * angle.cos();
                im -= rest * hann * angle.sin();
            }
            power += re * re + im * im;
        }
        (power / 2.0).sqrt() / (len / 4.0) / mean >= MODULATION_MIN
    }

    /// The quietest smoothed level heard so far this session, or `0.0`
    /// before the first frame. A session minimum rather than the adaptive
    /// floor: the adaptive one climbs slowly and would under-report a noisy
    /// input over a short utterance.
    pub(crate) fn noise_floor(&self) -> f32 {
        self.noise_floor.unwrap_or(0.0)
    }

    /// The loudest smoothed level heard while voice was sustained, or `0.0`
    /// if no voice has been heard.
    pub(crate) fn speech_level(&self) -> f32 {
        self.speech_level
    }

    /// Capture time at the end of the last frame that was a sound at all
    /// (see `SOUND_FACTOR`): a cut at or after it, less 100 ms, loses no
    /// word.
    pub(crate) fn last_sound(&self) -> Option<Duration> {
        self.last_sound
    }

    /// Capture time at the end of the last frame of sustained voice that
    /// also moved like speech (see `MODULATION_MIN`).
    pub(crate) fn last_speech(&self) -> Option<Duration> {
        self.last_speech
    }

    /// Capture time at the end of the last frame of sustained voice.
    pub(crate) fn last_voice(&self) -> Option<Duration> {
        self.last_voice
    }
}

/// One-pole high-pass for the measurement path, one state per interleaved
/// channel. The PCM itself is never filtered: DSP belongs in the `PipeWire`
/// graph. Each channel starts from its first sample, so an offset present
/// from the start never rings through as a step.
#[derive(Clone, Debug)]
pub(crate) struct HighPass {
    pole: f32,
    /// Per channel: (previous input, previous output).
    state: Vec<Option<(f32, f32)>>,
}

impl HighPass {
    pub(crate) fn new(sample_rate_hz: u32, channels: usize, cutoff_hz: f32) -> Self {
        #[expect(
            clippy::as_conversions,
            clippy::cast_precision_loss,
            reason = "sample rate Hz to f32 for high-pass filter pole"
        )]
        let pole = (-2.0 * std::f32::consts::PI * cutoff_hz / sample_rate_hz.max(1) as f32).exp();
        Self {
            pole,
            state: vec![None; channels.max(1)],
        }
    }

    /// Filter the next sample of `channel` (wrapped into range).
    pub(crate) fn filter(&mut self, channel: usize, x: f32) -> f32 {
        let channels = self.state.len();
        let Some(slot) = self.state.get_mut(channel % channels) else {
            return x;
        };
        let (prev_in, prev_out) = slot.unwrap_or((x, 0.0));
        let y = self.pole * (prev_out + x - prev_in);
        *slot = Some((x, y));
        y
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Loudness frame by frame, at 20 ms each: `level` gets the frame's time.
    fn feed_with(tracker: &mut VoiceTracker, frames: u16, level: impl Fn(f32) -> f32) {
        for frame in 0..frames {
            tracker.observe(level(f32::from(frame) / 50.0), FRAME);
        }
    }

    /// Syllables: six frames loud, six quiet, about 4 Hz.
    fn syllables(t: f32) -> f32 {
        if (t * 50.0).round().rem_euclid(12.0) < 6.0 {
            0.03
        } else {
            0.006
        }
    }

    #[test]
    fn steady_noise_is_voice_to_the_energy_rule_but_not_speech() {
        let mut t = VoiceTracker::default();
        feed_with(&mut t, 25, |_| 1e-4);
        feed_with(&mut t, 250, |t| 0.03 * (1.0 + 0.02 * (t * 97.0).sin()));
        assert!(t.last_voice().is_some());
        assert_eq!(t.last_speech(), None);
    }

    #[test]
    fn noise_under_a_slow_swell_is_not_speech() {
        let mut t = VoiceTracker::default();
        feed_with(&mut t, 25, |_| 1e-4);
        feed_with(&mut t, 400, |t| {
            0.03 * (1.0 + 0.5 * (std::f32::consts::TAU * 0.25 * t).sin())
        });
        assert_eq!(t.last_speech(), None);
    }

    #[test]
    fn a_syllable_rate_envelope_is_speech() {
        let mut t = VoiceTracker::default();
        feed_with(&mut t, 25, |_| 1e-4);
        feed_with(&mut t, 100, syllables);
        assert!(
            t.last_speech()
                .is_some_and(|m| m > Duration::from_millis(2000))
        );
    }

    #[test]
    fn quiet_speech_is_speech_as_loud_speech_is() {
        let mut t = VoiceTracker::default();
        feed_with(&mut t, 25, |_| 1e-4);
        feed_with(&mut t, 100, |t| syllables(t) / 4.0);
        assert!(t.last_speech().is_some());
    }

    #[test]
    fn a_word_held_a_moment_keeps_speech_going() {
        let mut t = VoiceTracker::default();
        feed_with(&mut t, 25, |_| 1e-4);
        feed_with(&mut t, 100, syllables);
        let heard = t.last_speech().unwrap();
        feed_with(&mut t, 20, |_| 0.03);
        assert!(t.last_speech().unwrap() > heard + Duration::from_millis(300));
    }

    #[test]
    fn modulation_never_takes_voice_away() {
        // Whatever the envelope, last_voice is the energy rule's alone.
        let mut flat = VoiceTracker::default();
        let mut moving = VoiceTracker::default();
        for t in [&mut flat, &mut moving] {
            feed_with(t, 25, |_| 1e-4);
        }
        feed_with(&mut flat, 100, |_| 0.03);
        feed_with(&mut moving, 100, |_| 0.03);
        assert_eq!(flat.last_voice(), moving.last_voice());
        assert!(flat.last_voice().is_some());
    }

    fn feed(tracker: &mut VoiceTracker, rms: f32, duration: Duration) {
        let frames = usize::try_from(duration.as_millis() / FRAME.as_millis()).unwrap();
        for _ in 0..frames {
            tracker.observe(rms, FRAME);
        }
    }

    #[test]
    fn digital_silence_never_counts_as_voice() {
        let mut t = VoiceTracker::default();
        feed(&mut t, 0.0, Duration::from_secs(5));
        assert_eq!(t.last_voice(), None);
        assert_eq!(t.speech_level(), 0.0);
        assert_eq!(t.noise_floor(), 0.0);
    }

    #[test]
    fn a_quiet_room_never_counts_as_voice() {
        // -80 dBFS hiss, a healthy headset's floor.
        let mut t = VoiceTracker::default();
        feed(&mut t, 1e-4, Duration::from_secs(5));
        assert_eq!(t.last_voice(), None);
        assert!(t.noise_floor() < 2e-4, "floor {}", t.noise_floor());
    }

    #[test]
    fn sustained_speech_marks_its_last_frame() {
        let mut t = VoiceTracker::default();
        feed(&mut t, 1e-4, Duration::from_millis(300));
        feed(&mut t, 0.01, Duration::from_secs(1)); // -40 dBFS, normal speech
        assert_eq!(t.last_voice(), Some(Duration::from_millis(1300)));
        assert!(t.speech_level() > 0.009, "speech {}", t.speech_level());
        assert!(t.noise_floor() < 2e-4, "floor {}", t.noise_floor());

        // Silence afterwards moves the mark only by the smoother's short
        // decay tail, then leaves it there.
        feed(&mut t, 1e-4, Duration::from_secs(2));
        let mark = t.last_voice().expect("voice was heard");
        assert!(
            mark > Duration::from_millis(1300) && mark <= Duration::from_millis(1400),
            "mark {mark:?}"
        );
    }

    #[test]
    fn a_click_shorter_than_the_sustain_window_is_not_voice() {
        let mut t = VoiceTracker::default();
        feed(&mut t, 1e-4, Duration::from_millis(500));
        feed(&mut t, 0.05, FRAME); // one loud frame
        feed(&mut t, 1e-4, Duration::from_secs(1));
        assert_eq!(t.last_voice(), None);
    }

    #[test]
    fn a_noisy_input_reports_its_floor_and_still_hears_speech() {
        // -34 dBFS broadband noise with -26 dBFS speech on top.
        let mut t = VoiceTracker::default();
        feed(&mut t, 0.02, Duration::from_secs(1));
        feed(&mut t, 0.05, Duration::from_secs(1));
        assert!(t.noise_floor() >= 0.019, "floor {}", t.noise_floor());
        assert!(t.last_voice().is_some());
        assert!(t.speech_level() >= 0.045, "speech {}", t.speech_level());
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn the_adaptive_floor_falls_fast_and_climbs_slowly() {
        // Down: a fifth of the way per frame.
        let mut t = VoiceTracker::default();
        t.observe(0.001, FRAME);
        assert!(close(t.adaptive_floor, 0.0026), "{}", t.adaptive_floor);

        // Up, while the signal is within 10x of the floor: half a percent.
        let mut t = VoiceTracker::default();
        t.observe(0.02, FRAME);
        assert!(close(t.adaptive_floor, 0.003_085), "{}", t.adaptive_floor);

        // Not at all for a signal further above it: that is speech, not noise.
        let mut t = VoiceTracker::default();
        t.observe(0.05, FRAME);
        assert!(
            close(t.adaptive_floor, INITIAL_FLOOR),
            "{}",
            t.adaptive_floor
        );
    }

    #[test]
    fn a_settled_quiet_floor_ignores_speech_when_deciding_what_is_noise() {
        // The "within 10x" window has a floor of its own (SPEECH_MIN / 5), so
        // a floor that settled far below it does not climb on -34 dBFS speech.
        let mut t = VoiceTracker::default();
        feed(&mut t, 1e-4, Duration::from_secs(3));
        let settled = t.adaptive_floor;
        assert!(settled < 2e-4, "{settled}");
        feed(&mut t, 0.02, Duration::from_secs(1));
        assert!(close(t.adaptive_floor, settled), "{}", t.adaptive_floor);
    }

    #[test]
    fn the_initial_floor_is_conservative_about_quiet_speech() {
        // -40 dBFS straight from the start never clears floor*5; the floor
        // must first settle during a pause (as `sustained_speech_marks_its_last_frame`).
        let mut t = VoiceTracker::default();
        feed(&mut t, 0.012, Duration::from_secs(1));
        assert_eq!(t.last_voice(), None);
    }

    #[test]
    fn exactly_the_speech_threshold_does_not_start_voice() {
        // Strictly above, so a first frame sitting on the threshold itself
        // (the smoother passes it through unchanged) is not a start.
        let mut t = VoiceTracker::default();
        let threshold = (INITIAL_FLOOR * 5.0).clamp(SPEECH_MIN, SPEECH_MAX);
        feed(&mut t, threshold, Duration::from_secs(1));
        assert_eq!(t.last_voice(), None);
    }

    #[test]
    fn a_hum_between_the_two_thresholds_never_starts_voice() {
        // Above the silence threshold, below the speech threshold: it would
        // keep voice going, but it cannot start it.
        let mut t = VoiceTracker::default();
        feed(&mut t, 1e-4, Duration::from_millis(500));
        feed(&mut t, 0.003, Duration::from_secs(1));
        assert_eq!(t.last_voice(), None);
    }

    #[test]
    fn voice_ends_when_it_drops_below_three_times_the_floor() {
        // A burst starts voice with the floor still at its initial 0.003;
        // -46 dBFS afterwards is under floor*3 = 0.009, so voice ends there.
        let mut t = VoiceTracker::default();
        feed(&mut t, 0.05, Duration::from_millis(300));
        feed(&mut t, 0.005, Duration::from_secs(1));
        let mark = t.last_voice().expect("the burst was voice");
        assert!(mark < Duration::from_millis(500), "{mark:?}");
    }

    #[test]
    fn voice_continues_down_to_the_silence_threshold_floor() {
        // With a settled quiet floor the silence threshold is its clamp
        // minimum (SPEECH_MIN * 0.6 = 0.0024): -48 dBFS still counts.
        let mut t = VoiceTracker::default();
        feed(&mut t, 1e-4, Duration::from_millis(500));
        feed(&mut t, 0.01, Duration::from_millis(300));
        feed(&mut t, 0.004, Duration::from_secs(1));
        assert_eq!(t.last_voice(), Some(Duration::from_millis(1800)));
    }

    #[test]
    fn a_very_noisy_floor_caps_the_silence_threshold() {
        // The floor climbs to ~-34 dBFS over a long noisy run; floor*3 would
        // be 0.059 but the threshold caps at SPEECH_MAX * 0.6 = 0.048, so
        // speech at 0.055 still keeps voice going.
        let mut t = VoiceTracker::default();
        feed(&mut t, 0.02, Duration::from_secs(20));
        assert!(t.adaptive_floor > 0.019, "{}", t.adaptive_floor);
        feed(&mut t, 0.1, Duration::from_millis(300));
        feed(&mut t, 0.055, Duration::from_secs(1));
        assert_eq!(t.last_voice(), Some(Duration::from_millis(21_300)));
    }

    #[test]
    fn the_floor_is_the_session_minimum_not_the_first_frame() {
        let mut t = VoiceTracker::default();
        feed(&mut t, 0.01, Duration::from_millis(200));
        feed(&mut t, 1e-4, Duration::from_millis(400));
        assert!(t.noise_floor() < 5e-4, "floor {}", t.noise_floor());
    }

    #[test]
    fn a_sound_ends_where_the_level_drops_36_db_below_the_loudest() {
        let mut t = VoiceTracker::default();
        feed(&mut t, 1e-4, Duration::from_millis(200));
        feed(&mut t, 0.1, Duration::from_millis(400));
        let end = t.last_sound().unwrap();
        feed(&mut t, 0.02, Duration::from_millis(100));
        assert!(t.last_sound().unwrap() > end, "-14 dB is still a sound");
        feed(&mut t, 0.0005, Duration::from_millis(400));
        let end = t.last_sound().unwrap();
        feed(&mut t, 0.0005, Duration::from_millis(400));
        assert_eq!(t.last_sound(), Some(end), "-46 dB is not");
    }

    #[test]
    fn a_steady_room_is_never_a_sound_above_its_own_level() {
        let mut t = VoiceTracker::default();
        feed(&mut t, 0.001, Duration::from_secs(2));
        assert_eq!(t.last_sound(), None);
    }
}
