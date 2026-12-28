//! Env-gated: decodes a real file through `GStreamer`'s command-line tools.
//! Set `MYNA_GST_TESTS=1` (gstreamer1.0-tools and the base plugins installed)
//! to run; set with the tools missing, every test FAILS, as in `pipewire_hw`.

#![expect(clippy::expect_used, reason = "integration test helpers")]
#![expect(clippy::print_stderr, reason = "says why a gated test did not run")]

use std::io::Read;
use std::path::PathBuf;

use myna_audio::media::{BYTES_PER_SECOND, Decoder, file_uri, probe_duration};

fn enabled() -> bool {
    let on = std::env::var_os("MYNA_GST_TESTS").is_some();
    if !on {
        eprintln!("skipped: MYNA_GST_TESTS is not set");
    }
    on
}

/// Two seconds of a 44.1 kHz stereo 440 Hz tone, as a WAV in the target dir;
/// one file per test, since the tests run in parallel.
fn tone(name: &str) -> PathBuf {
    let (rate, secs) = (44_100_u32, 2_u32);
    let frames = rate * secs;
    let mut data = Vec::new();
    for n in 0..frames {
        let t = f64::from(n) / f64::from(rate);
        #[expect(
            clippy::as_conversions,
            clippy::cast_possible_truncation,
            reason = "sample"
        )]
        let s = ((t * 440.0 * std::f64::consts::TAU).sin() * 12_000.0) as i16;
        for _ in 0..2 {
            data.extend_from_slice(&s.to_le_bytes());
        }
    }
    let mut wav = b"RIFF".to_vec();
    wav.extend_from_slice(&(36 + u32::try_from(data.len()).expect("size")).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&2_u16.to_le_bytes());
    wav.extend_from_slice(&rate.to_le_bytes());
    wav.extend_from_slice(&(rate * 4).to_le_bytes());
    wav.extend_from_slice(&4_u16.to_le_bytes());
    wav.extend_from_slice(&16_u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&u32::try_from(data.len()).expect("size").to_le_bytes());
    wav.extend_from_slice(&data);
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("a tone ä {name}.wav"));
    std::fs::write(&path, wav).expect("write wav");
    path
}

#[test]
fn a_file_decodes_to_16k_mono_pcm_of_its_length() {
    if !enabled() {
        return;
    }
    let uri = file_uri(&tone("duration")).expect("uri");
    let seconds = probe_duration(&uri).expect("duration");
    assert!((seconds - 2.0).abs() < 0.05, "{seconds}");
    let mut pcm = Vec::new();
    Decoder::open(&uri)
        .expect("decoder")
        .read_to_end(&mut pcm)
        .expect("read");
    let expected = 2 * usize::try_from(BYTES_PER_SECOND).expect("rate");
    assert!(pcm.len().abs_diff(expected) < 1024, "{} bytes", pcm.len());
    let peak = pcm
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes([b[0], b[1]]).unsigned_abs())
        .max()
        .expect("samples");
    assert!(peak > 8_000, "the tone survives, peak {peak}");
}

#[test]
fn something_that_is_not_media_has_no_length_and_no_sound() {
    if !enabled() {
        return;
    }
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("not media.txt");
    std::fs::write(&path, "hello").expect("write");
    let uri = file_uri(&path).expect("uri");
    assert_eq!(probe_duration(&uri), None);
    let mut pcm = Vec::new();
    Decoder::open(&uri)
        .expect("decoder")
        .read_to_end(&mut pcm)
        .expect("read");
    assert_eq!(pcm, Vec::<u8>::new());
}

#[test]
fn dropping_a_decoder_stops_it() {
    if !enabled() {
        return;
    }
    let uri = file_uri(&tone("chunks")).expect("uri");
    let mut decoder = Decoder::open(&uri).expect("decoder");
    let mut first = [0_u8; 64];
    decoder.read_exact(&mut first).expect("first bytes");
    drop(decoder);
}
