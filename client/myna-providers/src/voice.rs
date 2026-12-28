//! Reading text aloud with a voice snap, over `myna-voice-v1`
//! (`myna_core::voice_wire`).
//!
//! The voice providers share the speech models' content plug. The daemon
//! asks them for their voices at each read-aloud, so one installed since
//! the last dictation is there, and plays what comes back through its own
//! `PipeWire` stream: nothing is queued with the screen reader's speech.
//! Speech Dispatcher is not used.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use myna_core::provider_trust::ProviderTrust;
use myna_core::voice_wire::{self, Line, Request, Voice, Voices};
use myna_orchestrator::backend::share::{self, ProviderDirs};
use myna_platform::speech::{SpeakError, Speaker};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::mpsc;

/// Until the voice has taken the text; a wedged provider must not hold a
/// dictation's end.
const WITHIN: Duration = Duration::from_secs(5);
/// Until each further sentence arrives.
const SENTENCE_WITHIN: Duration = Duration::from_secs(60);
const VOICES_WITHIN: Duration = Duration::from_secs(2);
/// The most one sentence may hold: ten minutes at 48 kHz.
const MAX_SAMPLES: usize = 48_000 * 600;
const MAX_LINE: u64 = 1 << 16;

/// Plays mono samples at a rate and returns once they were heard, or once
/// the flag is set.
pub type Play = Arc<dyn Fn(u32, Vec<i16>, Arc<AtomicBool>) -> Result<(), String> + Send + Sync>;

fn pipewire() -> Play {
    Arc::new(|rate, samples, stop| {
        let Some(clip) = myna_audio::playback::Clip::from_pcm(rate, &samples) else {
            return Ok(());
        };
        myna_audio::playback::speak(&clip, stop).map_err(|e| e.to_string())
    })
}

pub struct VoiceSpeech {
    /// Where the connected providers' shares are mounted.
    dir: Option<ProviderDirs>,
    trust: ProviderTrust,
    play: Play,
    /// Held while one text is playing, so the next waits its turn.
    turn: Arc<tokio::sync::Mutex<()>>,
    /// Set to silence the texts taken so far; a fresh one after each hush.
    hushed: Mutex<Arc<AtomicBool>>,
    /// Texts taken that have not finished playing.
    queued: Arc<AtomicUsize>,
}

impl std::fmt::Debug for VoiceSpeech {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VoiceSpeech").finish_non_exhaustive()
    }
}

/// One text taken: counted until its playback is over, however it ends.
struct Queued(Arc<AtomicUsize>);

impl Queued {
    fn new(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(Arc::clone(count))
    }
}

impl Drop for Queued {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn unavailable(e: impl std::fmt::Display) -> SpeakError {
    SpeakError::Unavailable(e.to_string())
}

async fn line<R: AsyncBufRead + Unpin>(from: &mut R) -> Result<String, SpeakError> {
    let mut line = String::new();
    let read = (&mut *from).take(MAX_LINE).read_line(&mut line).await;
    if read.map_err(unavailable)? == 0 {
        return Err(unavailable("the connection closed"));
    }
    Ok(line)
}

async fn reply<R: AsyncBufRead + Unpin>(from: &mut R) -> Result<Line, SpeakError> {
    let reply: Line = serde_json::from_str(&line(from).await?).map_err(unavailable)?;
    match reply.error {
        Some(error) => Err(SpeakError::Refused(error)),
        None => Ok(reply),
    }
}

async fn ask(socket: &Path, request: &Request) -> Result<BufReader<UnixStream>, SpeakError> {
    let mut line = serde_json::to_string(request).map_err(unavailable)?;
    line.push('\n');
    let mut stream = UnixStream::connect(socket).await.map_err(unavailable)?;
    stream
        .write_all(line.as_bytes())
        .await
        .map_err(unavailable)?;
    Ok(BufReader::new(stream))
}

/// The voices the provider on `socket` has installed.
pub async fn voices(socket: &Path) -> Result<Vec<Voice>, SpeakError> {
    let asked = async {
        let mut from = ask(socket, &Request::Voices).await?;
        let reply: Voices = serde_json::from_str(&line(&mut from).await?).map_err(unavailable)?;
        if reply.protocol != voice_wire::PROTOCOL {
            return Err(unavailable("not a myna-voice-v1 provider"));
        }
        Ok(reply.voices)
    };
    myna_orchestrator::clock::timeout(VOICES_WITHIN, asked)
        .await
        .map_err(|e| unavailable(format!("it did not answer in time: {e}")))?
}

impl VoiceSpeech {
    /// The voices of the providers shared under `dir`, played on the
    /// default output.
    pub fn new(dir: Option<ProviderDirs>) -> Self {
        Self::playing(dir, pipewire())
    }

    /// Takes voices from every provider under `dir`: [`trusting`](Self::trusting)
    /// narrows that to what a packaging names.
    pub fn playing(dir: Option<ProviderDirs>, play: Play) -> Self {
        Self {
            dir,
            trust: ProviderTrust::DIRECTORY,
            play,
            turn: Arc::default(),
            hushed: Mutex::default(),
            queued: Arc::default(),
        }
    }

    /// Takes voices from the providers `trust` names.
    #[must_use]
    pub fn trusting(mut self, trust: ProviderTrust) -> Self {
        self.trust = trust;
        self
    }

    /// The voice that is to read, and its provider's socket.
    async fn choose(
        &self,
        language: Option<&str>,
        chosen: Option<&str>,
    ) -> Result<(PathBuf, String), SpeakError> {
        let providers = self.dir.as_ref().map(share::voice_providers);
        let mut found: Vec<(PathBuf, Voice)> = Vec::new();
        let (mut failure, mut connected) = (None, false);
        for provider in providers.into_iter().flatten() {
            if !provider
                .id
                .as_deref()
                .is_some_and(|id| self.trust.trusts_voice(id))
            {
                continue;
            }
            connected = true;
            match voices(&provider.socket).await {
                Ok(installed) => found.extend(
                    installed
                        .into_iter()
                        .map(|voice| (provider.socket.clone(), voice)),
                ),
                Err(e) => failure = Some(e),
            }
        }
        let all: Vec<Voice> = found.iter().map(|(_, voice)| voice.clone()).collect();
        let picked = voice_wire::pick(&all, language, chosen).map(|v| v.id.clone());
        match picked.and_then(|id| found.into_iter().find(|(_, v)| v.id == id)) {
            Some((socket, voice)) => Ok((socket, voice.id)),
            None if !connected => Err(SpeakError::NoVoiceProvider),
            None => Err(failure.unwrap_or(SpeakError::NoVoice)),
        }
    }
}

/// The sentences that follow `rate`, handed on as each arrives, so the
/// provider is never held up by the playing.
async fn sentences(
    mut from: BufReader<UnixStream>,
    to: mpsc::UnboundedSender<Vec<i16>>,
) -> Result<(), SpeakError> {
    loop {
        let sentence = async {
            let reply = reply(&mut from).await?;
            if reply.done {
                return Ok(None);
            }
            let samples = reply
                .samples
                .filter(|&n| n <= MAX_SAMPLES)
                .ok_or_else(|| unavailable("it sent no sentence"))?;
            let mut bytes = vec![0; samples * 2];
            from.read_exact(&mut bytes).await.map_err(unavailable)?;
            Ok::<_, SpeakError>(Some(
                bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&pair| i16::from_le_bytes(pair))
                    .collect(),
            ))
        };
        let heard = myna_orchestrator::clock::timeout(SENTENCE_WITHIN, sentence)
            .await
            .map_err(|e| unavailable(format!("it stopped answering: {e}")))??;
        let Some(samples) = heard else {
            return Ok(());
        };
        if to.send(samples).is_err() {
            return Ok(());
        }
    }
}

#[async_trait]
impl Speaker for VoiceSpeech {
    fn hush(&self) {
        let mut hushed = self.hushed.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut *hushed).store(true, Ordering::SeqCst);
    }

    fn backlog(&self) -> usize {
        self.queued.load(Ordering::SeqCst)
    }

    async fn speak(
        &self,
        text: &str,
        language: Option<&str>,
        voice: Option<&str>,
    ) -> Result<(), SpeakError> {
        self.speak_at(text, language, voice, 1.0).await
    }

    async fn speak_at(
        &self,
        text: &str,
        language: Option<&str>,
        voice: Option<&str>,
        speed: f32,
    ) -> Result<(), SpeakError> {
        if text.trim().is_empty() {
            return Ok(());
        }
        let stop = self
            .hushed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let (socket, voice) = self.choose(language, voice).await?;
        let request = Request::Speak {
            voice,
            text: text.to_owned(),
            // Left out at the voice's own pace, so an older provider is
            // never sent a field it does not know.
            speed: (speed > 1.001).then_some(speed),
        };
        let accepted = async {
            let mut from = ask(&socket, &request).await?;
            let rate = reply(&mut from).await?.rate;
            let rate = rate.ok_or_else(|| unavailable("it named no rate"))?;
            Ok::<_, SpeakError>((from, rate))
        };
        let (from, rate) = myna_orchestrator::clock::timeout(WITHIN, accepted)
            .await
            .map_err(|e| unavailable(format!("it did not answer in time: {e}")))??;
        let (heard, mut waiting) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            if let Err(e) = sentences(from, heard).await {
                myna_core::info_log!("process", "read aloud cut short: {e}");
            }
        });
        let (turn, play) = (Arc::clone(&self.turn), Arc::clone(&self.play));
        let queued = Queued::new(&self.queued);
        let accepted = tokio::time::Instant::now();
        tokio::spawn(async move {
            let _queued = queued;
            let _turn = turn.lock().await;
            let mut first = true;
            while let Some(samples) = waiting.recv().await {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                if std::mem::take(&mut first) {
                    myna_core::info_log!(
                        "process",
                        "read aloud: playing {} ms of audio, {} ms after the voice took the text",
                        u64::try_from(samples.len()).unwrap_or(u64::MAX) * 1000
                            / u64::from(rate.max(1)),
                        accepted.elapsed().as_millis()
                    );
                }
                let (play, stop) = (Arc::clone(&play), Arc::clone(&stop));
                let played = tokio::task::spawn_blocking(move || play(rate, samples, stop)).await;
                if let Ok(Err(e)) = played {
                    myna_core::info_log!("process", "read aloud not played: {e}");
                    return;
                }
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myna_platform::conformance::speech::{Fixture, Said, run};
    use std::sync::Mutex;
    use tokio::net::UnixListener;

    type Asked = Arc<Mutex<Vec<(String, String)>>>;
    type Played = Arc<Mutex<Vec<(u32, Vec<i16>)>>>;

    fn recorder() -> (Play, Played) {
        let played = Played::default();
        let log = Arc::clone(&played);
        let play: Play = Arc::new(move |rate, samples, _| {
            log.lock().unwrap().push((rate, samples));
            Ok(())
        });
        (play, played)
    }

    /// A backend directory holding one voice provider, as the content share
    /// mounts it, with an English and a Spanish voice. `answer` is what a
    /// `speak` gets.
    struct Provider {
        dir: PathBuf,
        asked: Asked,
        /// The `speed` of each speak request.
        speeds: Arc<Mutex<Vec<Option<f32>>>>,
    }

    fn provider(tag: &str, snap: &str, answer: &'static [u8]) -> Provider {
        let dir = std::env::temp_dir().join(format!("myna-voice-{tag}-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        let share = dir.join("provider");
        std::fs::create_dir_all(&share).unwrap();
        std::fs::write(
            share.join("provider.env"),
            format!("SNAP_NAME={snap}\nUNIX_SOCKET=v.sock\nROLE=voice\n"),
        )
        .unwrap();
        let listener = UnixListener::bind(share.join("v.sock")).unwrap();
        let asked = Asked::default();
        let log = Arc::clone(&asked);
        let speeds = Arc::<Mutex<Vec<Option<f32>>>>::default();
        let seen = Arc::clone(&speeds);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let mut stream = BufReader::new(stream);
                let mut line = String::new();
                stream.read_line(&mut line).await.unwrap();
                match serde_json::from_str(&line).unwrap() {
                    Request::Voices => {
                        let voices = Voices {
                            protocol: voice_wire::PROTOCOL.into(),
                            voices: [("en-one", "en-US"), ("es-one", "es-ES")]
                                .map(|(id, language)| Voice {
                                    id: id.into(),
                                    language: language.into(),
                                    name: id.into(),
                                })
                                .into(),
                        };
                        let line = serde_json::to_string(&voices).unwrap() + "\n";
                        stream.write_all(line.as_bytes()).await.unwrap();
                    }
                    Request::Speak { voice, text, speed } => {
                        seen.lock().unwrap().push(speed);
                        log.lock().unwrap().push((voice, text));
                        stream.write_all(answer).await.unwrap();
                    }
                }
            }
        });
        Provider { dir, asked, speeds }
    }

    /// Two sentences of two and one samples.
    const SPOKEN: &[u8] =
        b"{\"rate\":22050}\n{\"samples\":2}\n\x01\x00\x02\x00{\"samples\":1}\n\x03\x00{\"done\":true}\n";

    async fn played_all(played: &Played, sentences: usize) {
        for _ in 0..200 {
            if played.lock().unwrap().len() >= sentences {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    struct Voiced {
        provider: Provider,
    }

    impl Fixture for Voiced {
        fn setup(&mut self) -> Box<dyn Speaker> {
            self.provider.asked.lock().unwrap().clear();
            Box::new(VoiceSpeech::playing(
                Some(self.provider.dir.clone().into()),
                recorder().0,
            ))
        }

        fn said(&mut self) -> Vec<Said> {
            let asked = self.provider.asked.lock().unwrap();
            asked
                .iter()
                .map(|(voice, text)| {
                    // The suite's one call without a language gets the first
                    // voice.
                    let language = (voice != "en-one" || text.starts_with("Hello"))
                        .then(|| voice.split('-').next().unwrap().to_owned());
                    (text.clone(), language)
                })
                .collect()
        }
    }

    #[tokio::test]
    async fn the_voice_provider_passes_the_speech_suite() {
        let provider = provider("suite", "myna-piper", SPOKEN);
        assert_eq!(run(&mut Voiced { provider }).await.passed.len(), 3);
    }

    #[tokio::test]
    async fn every_sentence_is_played_in_order() {
        let provider = provider("play", "myna-piper", SPOKEN);
        let (play, played) = recorder();
        let speech = VoiceSpeech::playing(Some(provider.dir.clone().into()), play);
        speech.speak("Hi.", Some("en"), None).await.unwrap();
        played_all(&played, 2).await;
        assert_eq!(
            *played.lock().unwrap(),
            [(22050, vec![1, 2]), (22050, vec![3])]
        );
    }

    /// A faster read is asked of the provider as `speed`; the voice's own
    /// pace sends no field, so a provider from before it is never asked.
    #[tokio::test]
    async fn a_faster_read_is_asked_for_and_the_normal_pace_sends_no_speed() {
        let provider = provider("speed", "myna-piper", SPOKEN);
        let speech = VoiceSpeech::playing(Some(provider.dir.clone().into()), recorder().0);
        assert!(format!("{speech:?}").contains("VoiceSpeech"));
        speech.speak("Hi.", Some("en"), None).await.unwrap();
        speech.speak_at("Hi.", Some("en"), None, 1.0).await.unwrap();
        speech
            .speak_at("Hi.", Some("en"), None, 1.25)
            .await
            .unwrap();
        speech
            .speak_at("Hi.", Some("en"), None, 1.001)
            .await
            .unwrap();
        speech
            .speak_at("Hi.", Some("en"), None, 1.002)
            .await
            .unwrap();
        assert_eq!(
            *provider.speeds.lock().unwrap(),
            [None, None, Some(1.25), None, Some(1.002)]
        );
    }

    #[tokio::test]
    async fn a_text_is_a_backlog_until_it_has_been_played() {
        let provider = provider("backlog", "myna-piper", SPOKEN);
        let (gate, open) = std::sync::mpsc::channel::<()>();
        let open = Mutex::new(open);
        let play: Play = Arc::new(move |_, _, _| {
            if open.lock().unwrap().recv().is_err() {
                return Ok(());
            }
            Ok(())
        });
        let speech = VoiceSpeech::playing(Some(provider.dir.clone().into()), play);
        assert_eq!(speech.backlog(), 0);
        speech.speak("Hi.", Some("en"), None).await.unwrap();
        assert_eq!(speech.backlog(), 1);
        gate.send(()).unwrap();
        gate.send(()).unwrap();
        for _ in 0..200 {
            if speech.backlog() == 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("still {} after playing", speech.backlog());
    }

    #[tokio::test]
    async fn the_chosen_voice_reads_and_never_another_language() {
        let provider = provider("choose", "myna-piper", SPOKEN);
        let speech = VoiceSpeech::playing(Some(provider.dir.clone().into()), recorder().0);
        speech.speak("a", Some("es"), Some("en-one")).await.unwrap();
        speech.speak("b", Some("en"), Some("en-one")).await.unwrap();
        speech.speak("c", None, Some("es-one")).await.unwrap();
        let voices: Vec<_> = provider
            .asked
            .lock()
            .unwrap()
            .iter()
            .map(|(voice, _)| voice.clone())
            .collect();
        assert_eq!(voices, ["es-one", "en-one", "es-one"]);
        assert_eq!(
            speech.speak("d", Some("fr"), None).await,
            Err(SpeakError::NoVoice)
        );
    }

    /// No provider, or one the packaging does not take voices from, is no
    /// voice provider: none is installed, or Myna is not connected to it.
    #[tokio::test]
    async fn without_a_trusted_voice_provider_there_is_no_voice() {
        let stranger = provider("stranger", "some-snap", SPOKEN);
        let curated = ProviderTrust::curated(&[], &voice_wire::CURATED);
        for dir in [None, Some(stranger.dir.clone())] {
            let speech = VoiceSpeech::playing(dir.map(Into::into), recorder().0).trusting(curated);
            assert_eq!(
                speech.speak("Hi.", None, None).await,
                Err(SpeakError::NoVoiceProvider)
            );
            assert_eq!(speech.speak("  ", None, None).await, Ok(()), "blank");
        }
        assert!(stranger.asked.lock().unwrap().is_empty());
    }

    /// Where the packaging trusts the provider directories, any provider
    /// found there lends its voices.
    #[tokio::test]
    async fn a_directory_trusting_packaging_takes_any_voice_provider() {
        let stranger = provider("directory-trust", "some-provider", SPOKEN);
        let speech = VoiceSpeech::playing(Some(stranger.dir.clone().into()), recorder().0)
            .trusting(ProviderTrust::DIRECTORY);
        speech.speak("Hi.", None, None).await.unwrap();
        assert!(!stranger.asked.lock().unwrap().is_empty());
    }

    /// A new dictation hushes the reading: the sentence playing is told to
    /// stop, and nothing after it is played.
    #[tokio::test]
    async fn hushing_stops_the_sentence_and_drops_the_rest() {
        let provider = provider("hush", "myna-piper", SPOKEN);
        let (started, mut playing) = mpsc::unbounded_channel();
        let play: Play = Arc::new(move |_, samples, stop| {
            started.send(samples).unwrap();
            for _ in 0..400 {
                if stop.load(Ordering::SeqCst) {
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err("never told to stop".into())
        });
        let speech = VoiceSpeech::playing(Some(provider.dir.clone().into()), play);
        speech.speak("Hi.", Some("en"), None).await.unwrap();
        assert_eq!(playing.recv().await, Some(vec![1, 2]));
        speech.hush();
        let rest = tokio::time::timeout(Duration::from_millis(500), playing.recv()).await;
        assert!(rest.is_err(), "played after the hush: {rest:?}");
        speech.speak("Again.", Some("en"), None).await.unwrap();
        let next = tokio::time::timeout(Duration::from_secs(1), playing.recv()).await;
        assert_eq!(next.unwrap(), Some(vec![1, 2]), "the next one is read");
    }

    #[tokio::test]
    async fn a_refusal_is_reported() {
        let provider = provider("refused", "myna-piper", b"{\"error\":\"broken voice\"}\n");
        let speech = VoiceSpeech::playing(Some(provider.dir.clone().into()), recorder().0);
        assert_eq!(
            speech.speak("Hi.", Some("en"), None).await,
            Err(SpeakError::Refused("broken voice".into()))
        );
    }
}
