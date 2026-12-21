//! Sessions open at once on the real model must each hear only their own
//! audio. Needs the model and a 16 kHz mono S16LE wav: set
//! `MYNA_DIARIZATION_MODEL` and `MYNA_DIARIZATION_WAV` to run it; with
//! neither set it reports itself skipped.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::print_stderr,
    reason = "integration test"
)]

use std::path::PathBuf;

use myna_core::diarization::{DiarizationMode, SpeakerTurn};
use myna_diarization::engine::DiarizerFactory;
use myna_diarization::engine::sortformer_impl::SortformerFactory;

const SECOND: usize = 16_000 * 2;
const CLIP_SECONDS: usize = 40;

fn pcm_of(wav: &[u8]) -> &[u8] {
    let at = wav
        .windows(4)
        .position(|w| w == b"data")
        .expect("wav has a data chunk");
    wav.get(at + 8..).expect("wav has samples")
}

fn gated() -> Option<(SortformerFactory, Vec<u8>)> {
    let (Some(model), Some(wav)) = (
        std::env::var_os("MYNA_DIARIZATION_MODEL"),
        std::env::var_os("MYNA_DIARIZATION_WAV"),
    ) else {
        eprintln!("skipped: MYNA_DIARIZATION_MODEL and MYNA_DIARIZATION_WAV not set");
        return None;
    };
    let wav = std::fs::read(PathBuf::from(wav)).expect("read the wav");
    let pcm = pcm_of(&wav);
    let pcm = pcm
        .get(..pcm.len().min(SECOND * (CLIP_SECONDS * 2 + 5)))
        .expect("a prefix of the samples")
        .to_vec();
    let factory = SortformerFactory::load(&PathBuf::from(model), 4).expect("load the model");
    Some((factory, pcm))
}

fn second(pcm: &[u8], i: usize) -> &[u8] {
    let start = (i * SECOND).min(pcm.len());
    pcm.get(start..((i + 1) * SECOND).min(pcm.len()))
        .expect("a window of the samples")
}

fn alone(factory: &SortformerFactory, pcm: &[u8]) -> Vec<SpeakerTurn> {
    let mut session = factory.open(DiarizationMode::Live).unwrap();
    for i in 0..CLIP_SECONDS {
        session.feed_pcm_s16le(second(pcm, i)).unwrap();
    }
    session.finish().unwrap()
}

#[test]
fn a_live_session_hears_only_its_own_audio_beside_others() {
    let Some((factory, pcm)) = gated() else {
        return;
    };
    let expected = alone(&factory, &pcm);
    assert!(!expected.is_empty(), "the clip has speech");

    let mut a = factory.open(DiarizationMode::Live).unwrap();
    let mut other = factory.open(DiarizationMode::Live).unwrap();
    let mut file = None;
    for i in 0..CLIP_SECONDS {
        a.feed_pcm_s16le(second(&pcm, i)).unwrap();
        other
            .feed_pcm_s16le(second(&pcm, CLIP_SECONDS + 3 + i))
            .unwrap();
        if i == 5 {
            file = Some(factory.open(DiarizationMode::Offline).unwrap());
        }
        if i == 20 {
            other.finish().unwrap();
        }
        if i == 30 {
            drop(file.take());
        }
    }
    assert_eq!(a.finish().unwrap(), expected);
}

#[test]
fn an_offline_session_is_the_same_beside_a_live_one() {
    let Some((factory, pcm)) = gated() else {
        return;
    };
    let offline = |factory: &SortformerFactory, beside: bool| {
        let mut session = factory.open(DiarizationMode::Offline).unwrap();
        let mut live = beside.then(|| factory.open(DiarizationMode::Live).unwrap());
        for i in 0..CLIP_SECONDS {
            session.feed_pcm_s16le(second(&pcm, i)).unwrap();
            if let Some(live) = live.as_mut() {
                live.feed_pcm_s16le(second(&pcm, CLIP_SECONDS + i)).unwrap();
            }
        }
        let turns = session.finish().unwrap();
        drop(live);
        turns
    };
    assert_eq!(offline(&factory, true), offline(&factory, false));
}
