//! What a captions session hears, saved to the folder the person chose while
//! the developer option is on: exactly the audio the speech model is sent.
//!
//! A thread of its own writes, so a slow disk never delays the captions, and
//! the file is whole after every chunk, so a crash leaves it playable.

use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use bytes::Bytes;
use futures_util::StreamExt;
use myna_core::{AudioFormat, AudioSource, CaptureHealthStream, CaptureStream};
use myna_settings::history::{WAV_HEADER_LEN, create_wav, wav_header};

use crate::Live;

/// An [`AudioSource`] whose audio is also saved while `folder` names one. The
/// setting is followed as the audio flows, so a session in progress starts
/// and stops saving with it.
#[derive(Debug)]
pub struct Recorded<S> {
    inner: S,
    folder: Live<Option<PathBuf>>,
    setup: String,
}

impl<S> Recorded<S> {
    pub fn new(inner: S, folder: Live<Option<PathBuf>>, setup: String) -> Self {
        Self {
            inner,
            folder,
            setup,
        }
    }
}

impl<S: AudioSource> AudioSource for Recorded<S> {
    fn format(&self) -> AudioFormat {
        self.inner.format()
    }

    fn health(&self) -> CaptureHealthStream {
        self.inner.health()
    }

    fn capture(self: Box<Self>) -> CaptureStream {
        let format = self.format();
        let Recorded {
            inner,
            folder,
            setup,
        } = *self;
        // The folder being written to, and its writer.
        let mut open: Option<(PathBuf, mpsc::Sender<Bytes>)> = None;
        Box::new(inner)
            .capture()
            .map(move |item| {
                let Ok(chunk) = &item else { return item };
                let wanted = folder.get();
                if open.as_ref().map(|(folder, _)| folder) != wanted.as_ref() {
                    open = wanted.map(|folder| {
                        let writer = spawn_writer(folder.clone(), setup.clone(), format);
                        (folder, writer)
                    });
                }
                if let Some((_, writer)) = &open {
                    // A writer that failed said why, and is not tried again
                    // until the setting changes or the next session.
                    let _failed = writer.send(chunk.data.clone());
                }
                item
            })
            .boxed()
    }
}

/// Save what is sent to one new file in `folder` until the sender goes.
fn spawn_writer(folder: PathBuf, setup: String, format: AudioFormat) -> mpsc::Sender<Bytes> {
    let (tx, rx) = mpsc::channel::<Bytes>();
    let thread = std::thread::Builder::new()
        .name("myna-cap-audio".into())
        .spawn(move || {
            if let Err(e) = write(&folder, &setup, format, &rx) {
                myna_core::info_log!("captions", "cannot save the audio: {e}");
            }
        });
    if let Err(e) = thread {
        myna_core::info_log!("captions", "cannot save the audio: {e}");
    }
    tx
}

fn write(
    folder: &Path,
    setup: &str,
    format: AudioFormat,
    audio: &mpsc::Receiver<Bytes>,
) -> std::io::Result<()> {
    let stem = myna_settings::captions_audio::recording_name(setup);
    let (file, name) = create_wav(folder, &stem)?;
    file.write_all_at(&wav_header(format, 0), 0)?;
    myna_core::info_log!("captions", "saving the audio to {name:?}");
    let mut len = 0usize;
    for chunk in audio {
        append(&file, format, len, &chunk)?;
        len += chunk.len();
    }
    myna_core::info_log!("captions", "saved {len} bytes of audio to {name:?}");
    Ok(())
}

/// Add `chunk` after the `len` bytes of audio `file` has. The header follows
/// the audio, so it never promises more than there is.
fn append(file: &File, format: AudioFormat, len: usize, chunk: &[u8]) -> std::io::Result<()> {
    let at = u64::try_from(WAV_HEADER_LEN + len).map_err(std::io::Error::other)?;
    file.write_all_at(chunk, at)?;
    file.write_all_at(&wav_header(format, len + chunk.len()), 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use myna_core::PcmChunk;
    use std::time::Duration;

    /// Hands out the chunks a test sends.
    struct Fed(tokio::sync::mpsc::UnboundedReceiver<PcmChunk>);

    impl AudioSource for Fed {
        fn format(&self) -> AudioFormat {
            AudioFormat::default()
        }
        fn health(&self) -> CaptureHealthStream {
            futures_util::stream::empty().boxed()
        }
        fn capture(self: Box<Self>) -> CaptureStream {
            futures_util::stream::unfold(self.0, |mut rx| async {
                rx.recv().await.map(|chunk| (Ok(chunk), rx))
            })
            .boxed()
        }
    }

    fn folder(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("myna-cap-audio-{}-{tag}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn files(dir: &Path) -> Vec<Vec<u8>> {
        let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        paths.sort();
        paths.iter().map(|p| std::fs::read(p).unwrap()).collect()
    }

    /// The files of `dir` once they are `want`: another thread writes them.
    fn until(dir: &Path, want: &[&[u8]]) {
        let whole: Vec<Vec<u8>> = want
            .iter()
            .map(|pcm| [&wav_header(AudioFormat::default(), pcm.len()), *pcm].concat())
            .collect();
        for _ in 0..500 {
            if files(dir) == whole {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(files(dir), whole);
    }

    fn rig(
        folder: &Live<Option<PathBuf>>,
    ) -> (tokio::sync::mpsc::UnboundedSender<PcmChunk>, CaptureStream) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let source = Recorded::new(Fed(rx), folder.clone(), "Firefox".into());
        (tx, Box::new(source).capture())
    }

    async fn pass(
        tx: &tokio::sync::mpsc::UnboundedSender<PcmChunk>,
        heard: &mut CaptureStream,
        pcm: &'static [u8],
    ) {
        let data = Bytes::from_static(pcm);
        let format = AudioFormat::default();
        tx.send(PcmChunk { data, format }).unwrap();
        let passed = heard.next().await.unwrap().unwrap();
        assert_eq!(passed.data, pcm, "the model hears it unchanged");
    }

    #[tokio::test]
    async fn the_switch_starts_and_stops_a_file_while_the_session_runs() {
        let dir = folder("switch");
        let setting = Live::new(None);
        let (tx, mut heard) = rig(&setting);
        pass(&tx, &mut heard, &[1, 0]).await;
        until(&dir, &[]);

        setting.set(Some(dir.clone()));
        pass(&tx, &mut heard, &[2, 0]).await;
        pass(&tx, &mut heard, &[3, 0]).await;
        // Whole while the session still runs, as a crash would leave it.
        until(&dir, &[&[2, 0, 3, 0]]);

        setting.set(None);
        pass(&tx, &mut heard, &[4, 0]).await;
        until(&dir, &[&[2, 0, 3, 0]]);

        setting.set(Some(dir.clone()));
        pass(&tx, &mut heard, &[5, 0]).await;
        for _ in 0..500 {
            if files(&dir).len() == 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(files(&dir).len(), 2, "a new file, the first is not touched");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_folder_that_is_gone_costs_the_captions_nothing() {
        let setting = Live::new(Some(PathBuf::from("/nonexistent/myna")));
        let (tx, mut heard) = rig(&setting);
        for _ in 0..3 {
            pass(&tx, &mut heard, &[1, 0]).await;
        }
    }
}
