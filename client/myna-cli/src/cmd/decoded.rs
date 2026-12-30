//! The decoded sound of a file, streamed to a speech provider as it is read.

use std::io::Read as _;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bytes::Bytes;
use myna_audio::media::{self, BYTES_PER_SECOND, Decoder, MediaError};
use myna_core::capture::{AudioSource, CaptureError, CaptureStream};
use myna_core::{AudioFormat, CaptureHealth, CaptureHealthStream, PcmChunk};

use super::transcribe::unreadable;
use crate::cli::Failure;

/// What the capture streams at a time: a tenth of a second.
const CHUNK_BYTES: usize = 3_200;
/// What one channel slot holds: a second, so the decoder thread and the
/// session meet ten times less often. The session still gets `CHUNK_BYTES`.
const BLOCK_BYTES: usize = CHUNK_BYTES * 10;
/// A few seconds of look-ahead: the decoder runs ahead of the provider by
/// this much, so the client's memory does not grow with the file.
const BLOCKS_AHEAD: usize = 4;

/// The sound of a file as the speech models take it, a chunk at a time.
pub(super) struct DecodedSource {
    chunks: tokio::sync::mpsc::Receiver<Result<Bytes, CaptureError>>,
}

/// How much sound was streamed, and whether its length was announced.
pub(super) struct Streamed {
    bytes: Arc<AtomicU64>,
    announced: bool,
}

impl Streamed {
    /// The length in seconds of what was streamed, announced now unless the
    /// file's own length was known up front.
    pub(super) fn finish(&self) -> f64 {
        let bytes = self.bytes.load(Ordering::Relaxed);
        let seconds =
            f64::from(u32::try_from(bytes).unwrap_or(u32::MAX)) / f64::from(BYTES_PER_SECOND);
        if !self.announced {
            eprintln!("myna: {} s of audio", seconds.round());
        }
        seconds
    }
}

/// Start decoding `file` and wait for its first chunk, so a file with no
/// sound or no decoder fails before the provider is asked for anything.
pub(super) async fn open(file: &Path) -> Result<(DecodedSource, Streamed), Failure> {
    let uri = media::file_uri(file).map_err(|e| unreadable(file, &e.to_string()))?;
    let (first_tx, first_rx) = tokio::sync::oneshot::channel();
    let (tx, chunks) = tokio::sync::mpsc::channel(BLOCKS_AHEAD);
    let bytes = Arc::new(AtomicU64::new(0));
    let count = Arc::clone(&bytes);
    let decode_uri = uri.clone();
    std::thread::spawn(move || feed(&decode_uri, &tx, &count, first_tx));
    let probe = tokio::task::spawn_blocking(move || media::probe_duration(&uri));
    match first_rx.await {
        Ok(Ok(())) => {}
        Ok(Err(e @ MediaError::ToolsMissing(_))) => {
            return Err(Failure::failed("no_decoder", e.to_string()));
        }
        Ok(Err(MediaError::Unreadable)) | Err(_) => {
            return Err(unreadable(file, "no sound found in it"));
        }
    }
    let known = probe.await.ok().flatten();
    if let Some(seconds) = known {
        eprintln!("myna: {} s of audio", seconds.round());
    }
    Ok((
        DecodedSource { chunks },
        Streamed {
            bytes,
            announced: known.is_some(),
        },
    ))
}

/// The decoder's thread: chunks into the channel until the file ends, the
/// provider hangs up or the read fails. `first` learns how the start went.
fn feed(
    uri: &str,
    tx: &tokio::sync::mpsc::Sender<Result<Bytes, CaptureError>>,
    count: &AtomicU64,
    first: tokio::sync::oneshot::Sender<Result<(), MediaError>>,
) {
    let mut decoder = match Decoder::open(uri) {
        Ok(decoder) => decoder,
        Err(e) => {
            tell(first, Err(e));
            return;
        }
    };
    let mut first = Some(first);
    loop {
        let item = match read_block(&mut decoder) {
            Ok(block) if block.is_empty() => break,
            Ok(block) => {
                count.fetch_add(
                    block.len().try_into().unwrap_or(u64::MAX),
                    Ordering::Relaxed,
                );
                Ok(Bytes::from(block))
            }
            Err(e) => {
                myna_core::info_log!("transcribe", "reading the decoded sound failed: {e}");
                Err(CaptureError::DeviceUnavailable(e.to_string()))
            }
        };
        if let Some(first) = first.take() {
            tell(first, Ok(()));
        }
        let failed = item.is_err();
        if tx.blocking_send(item).is_err() || failed {
            return;
        }
    }
    if let Some(first) = first.take() {
        tell(first, Err(MediaError::Unreadable));
    }
}

/// How the decode started, for `open` to read; nobody may be waiting any more.
fn tell(
    first: tokio::sync::oneshot::Sender<Result<(), MediaError>>,
    start: Result<(), MediaError>,
) {
    if first.send(start).is_err() {
        myna_core::dbg_log!("transcribe", "nobody waits for the decode's start any more");
    }
}

/// Up to one block of the decode, fewer only at its end.
fn read_block(decoder: &mut Decoder) -> std::io::Result<Vec<u8>> {
    let mut chunk = vec![0; BLOCK_BYTES];
    let mut filled = 0;
    while let Some(rest) = chunk.get_mut(filled..).filter(|rest| !rest.is_empty()) {
        match decoder.read(rest)? {
            0 => break,
            n => filled += n,
        }
    }
    chunk.truncate(filled);
    Ok(chunk)
}

impl AudioSource for DecodedSource {
    fn format(&self) -> AudioFormat {
        AudioFormat::default()
    }

    fn health(&self) -> CaptureHealthStream {
        Box::pin(futures_util::stream::iter([CaptureHealth::Capturing]))
    }

    fn capture(self: Box<Self>) -> CaptureStream {
        Box::pin(futures_util::stream::unfold(
            self.chunks,
            |mut chunks| async {
                let item = chunks.recv().await?;
                let format = AudioFormat::default();
                Some((item.map(|bytes| PcmChunk::new(bytes, format)), chunks))
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chunk_is_a_tenth_of_a_second() {
        assert_eq!(
            CHUNK_BYTES,
            usize::try_from(BYTES_PER_SECOND / 10).unwrap_or(0)
        );
    }
}
