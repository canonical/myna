//! `myna-voice-v1` over a Unix socket, one request per connection.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use myna_core::voice_wire::{Line, PROTOCOL, Request, Voices};

use crate::phonemes::{self, Phonemize};
use crate::synth::{Cache, Load};
use crate::voices::{self, Installed};

/// A request longer than this is refused: a long dictation is far shorter.
const MAX_LINE: u64 = 1 << 20;
/// The pace a request may ask for, as a multiple of the voice's own: past
/// these the speech is not understood, or a typo makes a minute of silence.
pub const MIN_SPEED: f32 = 0.5;
pub const MAX_SPEED: f32 = 2.0;
/// A client that stops reading is dropped rather than holding its thread.
const WRITE_WITHIN: Duration = Duration::from_secs(60);
const READ_WITHIN: Duration = Duration::from_secs(10);

pub struct Server {
    roots: Vec<PathBuf>,
    phonemizer: Box<dyn Phonemize>,
    /// One text is synthesized at a time.
    cache: Mutex<Cache>,
}

impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Server").finish_non_exhaustive()
    }
}

impl Server {
    pub fn new(roots: Vec<PathBuf>, phonemizer: Box<dyn Phonemize>, loader: Box<dyn Load>) -> Self {
        Self {
            roots,
            phonemizer,
            cache: Mutex::new(Cache::new(loader)),
        }
    }

    /// Answers every connection on its own thread until the listener fails.
    pub fn serve(self: Arc<Self>, listener: &UnixListener) -> io::Result<()> {
        loop {
            let (stream, _) = listener.accept()?;
            let server = Arc::clone(&self);
            std::thread::spawn(move || {
                if let Err(e) = server.answer(&stream) {
                    myna_core::info_log!("piper", "connection dropped: {e}");
                }
            });
        }
    }

    fn answer(&self, stream: &UnixStream) -> io::Result<()> {
        stream.set_read_timeout(Some(READ_WITHIN))?;
        stream.set_write_timeout(Some(WRITE_WITHIN))?;
        let mut line = String::new();
        BufReader::new(stream.take(MAX_LINE)).read_line(&mut line)?;
        let mut to = stream;
        // The text is never logged, nor is a parse error that could quote it.
        match serde_json::from_str(&line) {
            Ok(Request::Voices) => say(
                &mut to,
                &Voices {
                    protocol: PROTOCOL.to_owned(),
                    voices: voices::scan(&self.roots)
                        .into_iter()
                        .map(|installed| installed.voice)
                        .collect(),
                },
            ),
            Ok(Request::Speak { voice, text, speed }) => {
                let speed = speed.filter(|s| s.is_finite()).unwrap_or(1.0);
                self.speak(&mut to, &voice, &text, speed.clamp(MIN_SPEED, MAX_SPEED))
            }
            Err(_) => fail(&mut to, "unreadable request"),
        }
    }

    fn speak(&self, to: &mut impl Write, voice: &str, text: &str, speed: f32) -> io::Result<()> {
        let started = Instant::now();
        let Some(installed) = voices::scan(&self.roots)
            .into_iter()
            .find(|installed| installed.voice.id == voice)
        else {
            return fail(to, "no such voice");
        };
        // Only the first sentence is phonemized before the rate, so a
        // phonemizer that fails is refused and a long text is still taken
        // within the seconds the daemon waits; the rest as each is read.
        let sentences = phonemes::sentences(text);
        let mut ids = sentences
            .iter()
            .map(|sentence| self.ids(&installed, sentence));
        let first = match ids.next().transpose() {
            Ok(first) => first,
            Err(e) => return refuse(to, &e.to_string()),
        };
        let loaded = self.cache().voice(&installed).map(|_| ());
        if let Err(e) = loaded {
            return refuse(to, &e);
        }
        say(
            to,
            &Line {
                rate: Some(installed.config.audio.sample_rate),
                ..Line::default()
            },
        )?;
        for ids in first.into_iter().map(Ok).chain(ids) {
            let ids = match ids {
                Ok(ids) => ids,
                Err(e) => return refuse(to, &e.to_string()),
            };
            // Released between sentences, so another text is not kept
            // waiting while this one is sent.
            let samples = self
                .cache()
                .voice(&installed)
                .and_then(|v| v.run(&ids, speed));
            let samples = match samples {
                Ok(samples) => samples,
                Err(e) => return refuse(to, &e),
            };
            say(
                to,
                &Line {
                    samples: Some(samples.len()),
                    ..Line::default()
                },
            )?;
            let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
            to.write_all(&bytes)?;
        }
        let ms = started.elapsed().as_millis();
        myna_core::info_log!("piper", "{voice}: {} sentences in {ms} ms", sentences.len());
        say(
            to,
            &Line {
                done: true,
                ..Line::default()
            },
        )
    }

    fn cache(&self) -> std::sync::MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn ids(&self, voice: &Installed, sentence: &[phonemes::Clause<'_>]) -> io::Result<Vec<i64>> {
        let config = &voice.config;
        let said = phonemes::phonemes(
            self.phonemizer.as_ref(),
            &config.espeak.voice,
            sentence,
            &config.vowel_clusters,
        )?;
        Ok(phonemes::ids(&said, &config.phoneme_id_map))
    }
}

fn say(to: &mut impl Write, line: &impl serde::Serialize) -> io::Result<()> {
    let mut json = serde_json::to_string(line).map_err(io::Error::other)?;
    json.push('\n');
    to.write_all(json.as_bytes())
}

fn fail(to: &mut impl Write, why: &str) -> io::Result<()> {
    say(
        to,
        &Line {
            error: Some(why.to_owned()),
            ..Line::default()
        },
    )
}

/// [`fail`] for what went wrong here, which is logged too.
fn refuse(to: &mut impl Write, why: &str) -> io::Result<()> {
    myna_core::info_log!("piper", "{why}");
    fail(to, why)
}
