//! The session cues Myna ships: a start, a stop and an error sound in each
//! [`SoundSet`], Ogg Vorbis files in `sounds/<set>/` made by
//! `dev/synth_cues.py` and compiled in, so a consumer needs no files at
//! run time. [`clip`] decodes one for [`playback::play`](crate::playback).
//!
//! Behind the `cues` feature: pure capture consumers do not carry the assets.

use myna_core::SoundSet;

use crate::playback::{Clip, PlaybackError};

/// The three moments a session is heard.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cue {
    Start,
    Stop,
    Error,
}

/// The Ogg Vorbis file `cue` plays in `set`.
pub fn bytes(set: SoundSet, cue: Cue) -> &'static [u8] {
    macro_rules! set {
        ($dir:literal) => {
            match cue {
                Cue::Start => include_bytes!(concat!("../sounds/", $dir, "/start.oga")),
                Cue::Stop => include_bytes!(concat!("../sounds/", $dir, "/stop.oga")),
                Cue::Error => include_bytes!(concat!("../sounds/", $dir, "/error.oga")),
            }
        };
    }
    match set {
        SoundSet::Myna => set!("myna"),
        SoundSet::Tine => set!("tine"),
        SoundSet::Hum => set!("hum"),
        SoundSet::Marimba => set!("marimba"),
        SoundSet::Drop => set!("drop"),
        SoundSet::Radio => set!("radio"),
        SoundSet::Koto => set!("koto"),
        SoundSet::Dot => set!("dot"),
    }
}

/// `cue` of `set`, decoded and ready to play.
pub fn clip(set: SoundSet, cue: Cue) -> Result<Clip, PlaybackError> {
    Clip::decode_ogg(std::io::Cursor::new(bytes(set, cue)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CUES: [Cue; 3] = [Cue::Start, Cue::Stop, Cue::Error];

    /// Every cue of every set decodes, is short, and starts and ends in near
    /// silence: a clip that begins or stops above zero clicks. How loud it is
    /// is the next test's.
    #[test]
    fn each_cue_is_a_short_clip_that_fades_in_and_out() {
        for set in SoundSet::ALL {
            for cue in CUES {
                let clip = clip(set, cue).unwrap_or_else(|e| panic!("{set:?} {cue:?}: {e}"));
                let ms = clip.duration().as_millis();
                let bounds = match (set, cue) {
                    (SoundSet::Dot, Cue::Error) => 100..=160,
                    (SoundSet::Dot, _) => 40..=70,
                    _ => 300..=600,
                };
                assert!(bounds.contains(&ms), "{set:?} {cue:?} lasts {ms} ms");
                let edge = usize::try_from(clip.rate() / 1000 * clip.channels()).unwrap();
                let samples = clip.samples();
                let loudest = |part: &[f32]| part.iter().fold(0f32, |m, s| m.max(s.abs()));
                assert!(
                    loudest(&samples[..edge]) < 0.01,
                    "{set:?} {cue:?} starts loud"
                );
                assert!(
                    loudest(&samples[samples.len() - edge..]) < 0.001,
                    "{set:?} {cue:?} ends loud"
                );
            }
        }
    }

    /// BS.1770 K-weighted loudness of a 48 kHz mono clip, gated as
    /// `dev/synth_cues.py` measures it: 50 ms blocks overlapping by half and a
    /// -20 dB relative gate, since a cue is shorter than the standard's 400 ms
    /// block.
    fn loudness(samples: &[f32]) -> f64 {
        let biquad = |x: &[f64], b: [f64; 3], a: [f64; 2]| {
            let (mut x1, mut x2, mut y1, mut y2) = (0.0, 0.0, 0.0, 0.0);
            x.iter()
                .map(|&x0| {
                    let y0 = b[0] * x0 + b[1] * x1 + b[2] * x2 - a[0] * y1 - a[1] * y2;
                    (x2, x1, y2, y1) = (x1, x0, y1, y0);
                    y0
                })
                .collect::<Vec<_>>()
        };
        let x: Vec<f64> = samples.iter().map(|&s| f64::from(s)).collect();
        let shelf = biquad(
            &x,
            [
                1.535_124_859_586_97,
                -2.691_696_189_406_38,
                1.198_392_810_852_85,
            ],
            [-1.690_659_293_182_41, 0.732_480_774_215_85],
        );
        let y = biquad(
            &shelf,
            [1.0, -2.0, 1.0],
            [-1.990_047_454_833_98, 0.990_072_250_366_21],
        );
        let block = 2400_usize;
        let block_f64 = f64::from(u16::try_from(block).unwrap());
        let power: Vec<f64> = (0..y.len() - block)
            .step_by(block / 2)
            .map(|i| y[i..i + block].iter().map(|v| v * v).sum::<f64>() / block_f64)
            .collect();
        let gate = power.iter().copied().fold(0.0, f64::max) * 0.01;
        let kept: Vec<f64> = power.into_iter().filter(|&p| p > gate).collect();
        #[expect(
            clippy::as_conversions,
            clippy::cast_precision_loss,
            reason = "test gated block count to f64 for LUFS"
        )]
        let kept_len = kept.len() as f64;
        -0.691 + 10.0 * (kept.iter().sum::<f64>() / kept_len).log10()
    }

    /// Every set is equally loud as heard, not by peak: a band-limited set
    /// peaks lower than a struck one at the same loudness. Start at -16 LUFS,
    /// stop 2 LU quieter, error 1 LU louder, as `dev/synth_cues.py` renders
    /// them, `dot` 3 LU below the rest, and no cue clips.
    #[test]
    fn each_cue_is_loudness_matched_and_never_clips() {
        for set in SoundSet::ALL {
            for (cue, target) in [(Cue::Start, -16.0), (Cue::Stop, -18.0), (Cue::Error, -15.0)] {
                let target = if set == SoundSet::Dot {
                    target - 3.0
                } else {
                    target
                };
                let clip = clip(set, cue).unwrap();
                assert_eq!(
                    (clip.rate(), clip.channels()),
                    (48_000, 1),
                    "{set:?} {cue:?}"
                );
                let lufs = loudness(clip.samples());
                assert!(
                    (lufs - target).abs() < 0.5,
                    "{set:?} {cue:?} is {lufs:.1} LUFS, not {target}"
                );
                let peak = clip.samples().iter().fold(0f32, |m, s| m.max(s.abs()));
                assert!(peak < 0.95, "{set:?} {cue:?} peaks at {peak}");
            }
        }
    }

    #[test]
    fn every_cue_of_every_set_is_its_own_sound() {
        let all: Vec<_> = SoundSet::ALL
            .into_iter()
            .flat_map(|set| CUES.map(|cue| bytes(set, cue)))
            .collect();
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }
}
