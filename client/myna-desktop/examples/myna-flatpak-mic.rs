#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "a probe: what it heard is its output"
)]

//! Records from the microphone through the daemon's own capture path
//! (`myna-audio`, native `PipeWire`) and says what came in, to prove a
//! packaging reaches the microphone (`.kb/packaging-flatpak.md`).
//!
//! `myna-flatpak-mic [--seconds N] [--target NODE] OUT.wav`: exit 0 when audio
//! arrived, printing the sample count, RMS and peak (S16 full scale 32768).

use std::process::ExitCode;
use std::time::Duration;

use futures_util::StreamExt;
use myna_audio::{CaptureSource, PipeWireBackend};
use myna_core::{AudioFormat, AudioSource};

fn wav(format: AudioFormat, pcm: &[u8]) -> Vec<u8> {
    let rate = format.sample_rate_hz;
    let channels = u16::from(format.channels);
    let width = u16::from(format.sample_width_bytes);
    let len = u32::try_from(pcm.len()).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(pcm.len() + 44);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&len.saturating_add(36).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * u32::from(channels) * u32::from(width)).to_le_bytes());
    out.extend_from_slice(&(channels * width).to_le_bytes());
    out.extend_from_slice(&(width * 8).to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(pcm);
    out
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let (mut seconds, mut target, mut out) = (3, None, None);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--seconds" => seconds = args.next().and_then(|s| s.parse().ok()).unwrap_or(3),
            "--target" => target = args.next(),
            _ => out = Some(arg),
        }
    }
    let format = AudioFormat::default();
    let mut builder = CaptureSource::builder(format);
    if let Some(node) = target {
        builder = builder.target(node);
    }
    let source = builder.backend(Box::new(PipeWireBackend::new())).build();
    let stop = source.stop_handle();
    let mut stream = Box::new(source).capture();
    let mut pcm: Vec<u8> = Vec::new();
    let deadline = myna_clock::sleep(Duration::from_secs(seconds));
    tokio::pin!(deadline);
    let mut stopped = false;
    loop {
        tokio::select! {
            () = &mut deadline, if !stopped => { stop.stop(); stopped = true; }
            next = stream.next() => match next {
                Some(Ok(chunk)) => pcm.extend_from_slice(&chunk.data),
                Some(Err(e)) => { eprintln!("capture: {e}"); return ExitCode::FAILURE; }
                None => break,
            },
        }
    }
    let samples: Vec<i16> = pcm
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| {
            i16::from_le_bytes([
                b.first().copied().unwrap_or(0),
                b.get(1).copied().unwrap_or(0),
            ])
        })
        .collect();
    let peak = samples
        .iter()
        .map(|s| i32::from(*s).abs())
        .max()
        .unwrap_or(0);
    let energy: f64 = samples.iter().map(|s| f64::from(*s).powi(2)).sum();
    let count = f64::from(u32::try_from(samples.len().max(1)).unwrap_or(u32::MAX));
    let rms = (energy / count).sqrt();
    if let Some(path) = out
        && let Err(e) = std::fs::write(&path, wav(format, &pcm))
    {
        eprintln!("write {path}: {e}");
    }
    println!("samples {} rms {rms:.0} peak {peak}", samples.len());
    if samples.is_empty() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
