//! The audio-capture boundary — re-exports the consumer contract from
//! `myna_core::capture` so the `myna-audio` adapter crate never depends on the orchestrator,
//! plus the [`WavFileSource`] mock used to drive the orchestrator end-to-end.
//! The real adapter (`myna-audio::CaptureSource`, T50–T52) drops in behind the
//! same trait unchanged.
//!
//! Invariants honoured: the client owns capture and
//! pushes PCM; the source produces **exactly** its declared [`AudioFormat`] and
//! never resamples; nothing is persisted (a WAV file is read, but no audio is
//! written); a fatal capture fault is an `Err` item on the stream, not a silent
//! stall.

use std::io;
use std::path::Path;

use bytes::Bytes;
use myna_core::{AudioFormat, PcmChunk};

pub use myna_core::capture::{AudioSource, CaptureError, CaptureStream, StopHandle};

/// Streams an uncompressed PCM WAV file as chunks in its native format — the
/// WAV-backed mock for the orchestrator demo and tests. `realtime` paces chunks
/// at capture rate (mimicking a live mic for lab-style runs); disabled, it
/// streams as fast as the consumer accepts (fast tests). Mirrors the Python
/// `WavFileSource`.
#[derive(Debug)]
pub struct WavFileSource {
    format: AudioFormat,
    data: Bytes,
    chunk_seconds: f64,
    realtime: bool,
    stop: StopHandle,
}

impl WavFileSource {
    /// Open and parse a WAV file, reading its PCM into memory (clips are seconds
    /// long). Fails if the file is unreadable or not uncompressed PCM
    /// (`InvalidData`).
    pub fn new(path: impl AsRef<Path>) -> io::Result<Self> {
        let bytes = std::fs::read(path)?;
        let (format, data) =
            parse_wav(&bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        Ok(Self::from_pcm(format, data))
    }

    /// Stream PCM already in memory, declared as `format`.
    pub fn from_pcm(format: AudioFormat, data: Bytes) -> Self {
        Self {
            format,
            data,
            chunk_seconds: 0.1,
            realtime: false,
            stop: StopHandle::default(),
        }
    }

    /// The PCM this source streams, in [`AudioSource::format`].
    pub fn pcm(&self) -> &Bytes {
        &self.data
    }

    /// Set the chunk size in seconds (default 0.1 s ≈ the prototype's ~100 ms).
    #[must_use]
    pub fn with_chunk_seconds(mut self, seconds: f64) -> Self {
        self.chunk_seconds = seconds;
        self
    }

    /// Pace chunks at real time (default off).
    #[must_use]
    pub fn realtime(mut self, realtime: bool) -> Self {
        self.realtime = realtime;
        self
    }

    /// A handle to stop this source gracefully (drain then end).
    pub fn stop_handle(&self) -> StopHandle {
        self.stop.clone()
    }
}

/// Internal per-chunk cursor for the capture stream.
struct WavCursor {
    data: Bytes,
    pos: usize,
    bytes_per_chunk: usize,
    format: AudioFormat,
    realtime: bool,
    stop: StopHandle,
}

impl AudioSource for WavFileSource {
    fn format(&self) -> AudioFormat {
        self.format
    }

    /// The file was read at construction, so capture cannot fail afterwards.
    fn health(&self) -> myna_core::CaptureHealthStream {
        Box::pin(futures_util::stream::iter([
            myna_core::CaptureHealth::Capturing,
        ]))
    }

    fn capture(self: Box<Self>) -> CaptureStream {
        let frame_bytes = usize::from(self.format.channels)
            .saturating_mul(usize::from(self.format.sample_width_bytes))
            .max(1);
        #[expect(
            clippy::as_conversions,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "chunk duration in seconds to integer frame count"
        )]
        let frames_per_chunk = (f64::from(self.format.sample_rate_hz) * self.chunk_seconds)
            .round()
            .max(1.0) as usize;
        let bytes_per_chunk = frames_per_chunk
            .saturating_mul(frame_bytes)
            .max(frame_bytes);

        let cursor = WavCursor {
            data: self.data,
            pos: 0,
            bytes_per_chunk,
            format: self.format,
            realtime: self.realtime,
            stop: self.stop,
        };

        Box::pin(futures_util::stream::unfold(cursor, |mut c| async move {
            // Graceful stop (hotkey release): drain done, end the stream.
            if c.stop.is_stopped() || c.pos >= c.data.len() {
                return None;
            }
            let end = (c.pos + c.bytes_per_chunk).min(c.data.len());
            let chunk = PcmChunk::new(c.data.slice(c.pos..end), c.format);
            c.pos = end;
            if c.realtime {
                tokio::time::sleep(chunk.duration()).await;
            }
            Some((Ok(chunk), c))
        }))
    }
}

/// Minimal RIFF/WAVE parser: returns the PCM [`AudioFormat`] and the `data`
/// bytes. Accepts only uncompressed PCM (format tag 1) — the client owns any
/// conversion, so a compressed file is an error, never silently decoded.
fn parse_wav(bytes: &[u8]) -> Result<(AudioFormat, Bytes), String> {
    if bytes.get(0..4) != Some(b"RIFF".as_slice()) || bytes.get(8..12) != Some(b"WAVE".as_slice()) {
        return Err("not a RIFF/WAVE file".into());
    }
    let mut fmt: Option<AudioFormat> = None;
    let mut data: Option<Bytes> = None;
    let mut i = 12;
    while let Some(&[id0, id1, id2, id3, s0, s1, s2, s3]) = bytes.get(i..i + 8) {
        let id = [id0, id1, id2, id3];
        let size = usize::try_from(u32::from_le_bytes([s0, s1, s2, s3])).unwrap_or(usize::MAX);
        let body = i + 8;
        let body_end = body.saturating_add(size).min(bytes.len());
        let chunk = bytes.get(body..body_end).unwrap_or_default();
        match &id {
            b"fmt " => {
                let &[t0, t1, c0, c1, r0, r1, r2, r3, _, _, _, _, _, _, b0, b1, ..] = chunk else {
                    return Err("truncated fmt chunk".into());
                };
                let tag = u16::from_le_bytes([t0, t1]);
                if tag != 1 {
                    return Err(format!("unsupported WAV format tag {tag} (only PCM=1)"));
                }
                let channels = u16::from_le_bytes([c0, c1]);
                let sample_rate = u32::from_le_bytes([r0, r1, r2, r3]);
                let bits = u16::from_le_bytes([b0, b1]);
                fmt = Some(AudioFormat {
                    sample_rate_hz: sample_rate,
                    channels: u8::try_from(channels.max(1)).unwrap_or(u8::MAX),
                    sample_width_bytes: u8::try_from((bits / 8).max(1)).unwrap_or(u8::MAX),
                });
            }
            b"data" => data = Some(Bytes::copy_from_slice(chunk)),
            _ => {}
        }
        // Chunks are word-aligned: an odd size is followed by a pad byte.
        i = body + size + (size & 1);
    }
    match (fmt, data) {
        (Some(f), Some(d)) => Ok((f, d)),
        (None, _) => Err("missing fmt chunk".into()),
        (_, None) => Err("missing data chunk".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;
    use std::path::PathBuf;

    /// Build a minimal canonical PCM WAV (44-byte header + data) for tests.
    fn wav(format: AudioFormat, data: &[u8]) -> Vec<u8> {
        let byte_rate = format.bytes_per_second();
        let block_align = u16::from(format.channels) * u16::from(format.sample_width_bytes);
        let data_len = u32::try_from(data.len()).unwrap();
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
        out.extend_from_slice(&u16::from(format.channels).to_le_bytes());
        out.extend_from_slice(&format.sample_rate_hz.to_le_bytes());
        out.extend_from_slice(&byte_rate.to_le_bytes());
        out.extend_from_slice(&block_align.to_le_bytes());
        out.extend_from_slice(&(u16::from(format.sample_width_bytes) * 8).to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        out.extend_from_slice(data);
        out
    }

    fn temp_wav(bytes: &[u8]) -> PathBuf {
        // Tests share this process; a clock reading is not a unique name.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("myna-wav-{}-{n}.wav", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn parses_format_from_header() {
        let fmt = AudioFormat::default();
        let bytes = wav(fmt, &[0u8; 3200]);
        let (parsed, data) = parse_wav(&bytes).unwrap();
        assert_eq!(parsed, fmt);
        assert_eq!(data.len(), 3200);
    }

    #[test]
    fn a_missing_file_reports_the_os_error() {
        let err = WavFileSource::new("/nonexistent/clip.wav").err().unwrap();
        assert_eq!(err.to_string(), io::Error::from_raw_os_error(2).to_string());
    }

    #[tokio::test]
    async fn from_pcm_streams_the_given_bytes() {
        let fmt = AudioFormat::default();
        let pcm = Bytes::from(vec![3u8; 640]);
        let source = WavFileSource::from_pcm(fmt, pcm.clone());
        assert_eq!(source.pcm(), &pcm);

        let mut stream = Box::new(source).capture();
        let chunk = stream.next().await.unwrap().unwrap();
        assert_eq!((chunk.format, chunk.data), (fmt, pcm));
        assert!(stream.next().await.is_none());
    }

    #[test]
    fn rejects_non_pcm() {
        let mut bytes = wav(AudioFormat::default(), &[0u8; 10]);
        // Corrupt the format tag (offset 20) to 3 (IEEE float).
        bytes[20] = 3;
        assert!(parse_wav(&bytes).unwrap_err().contains("format tag"));
    }

    /// Either half of the RIFF/WAVE signature missing is not a WAV file.
    #[test]
    fn a_file_missing_either_signature_is_not_a_wav() {
        let good = wav(AudioFormat::default(), &[0u8; 10]);
        for (at, tag) in [(0, b"RIFX"), (8, b"WAVX")] {
            let mut bytes = good.clone();
            bytes[at..at + 4].copy_from_slice(tag);
            assert_eq!(parse_wav(&bytes).unwrap_err(), "not a RIFF/WAVE file");
        }
    }

    #[tokio::test]
    async fn chunks_cover_all_data_in_declared_format() {
        let fmt = AudioFormat::default(); // 16 kHz mono s16 → 32 000 B/s
        let bytes = wav(fmt, &vec![7u8; 32_000]); // 1 s
        let path = temp_wav(&bytes);
        let source = WavFileSource::new(&path).unwrap().with_chunk_seconds(0.1);
        assert_eq!(source.format(), fmt);

        let mut stream = Box::new(source).capture();
        let mut total = 0usize;
        let mut count = 0usize;
        while let Some(item) = stream.next().await {
            let chunk = item.unwrap();
            assert_eq!(chunk.format, fmt);
            total += chunk.data.len();
            count += 1;
        }
        assert_eq!(total, 32_000, "every PCM byte is delivered");
        assert_eq!(count, 10, "1 s of audio at 0.1 s chunks");
        drop(std::fs::remove_file(&path));
    }

    #[tokio::test]
    async fn stop_handle_ends_capture_gracefully() {
        let fmt = AudioFormat::default();
        let bytes = wav(fmt, &vec![0u8; 32_000]);
        let path = temp_wav(&bytes);
        let source = WavFileSource::new(&path).unwrap();
        let stop = source.stop_handle();
        stop.stop(); // release before any chunk is pulled
        let mut stream = Box::new(source).capture();
        assert!(
            stream.next().await.is_none(),
            "stopped source drains to nothing"
        );
        drop(std::fs::remove_file(&path));
    }
}
