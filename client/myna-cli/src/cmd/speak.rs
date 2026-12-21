//! `myna speak`: text through a voice provider, to `PipeWire` or a WAV file.

use std::io::Read as _;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use myna_core::AudioFormat;
use myna_orchestrator::backend::share::ProviderDirs;
use myna_platform::speech::{SpeakError, Speaker};
use myna_providers::voice::{Play, VoiceSpeech};
use serde_json::json;

use super::live;
use crate::cli::{Args, Failure, Outcome, Report};

pub(crate) const USAGE: &str = "\
myna speak - read text aloud

USAGE:
    myna speak [--voice <id>] [--language <code>] [--wav <path>] [text...] [--json]

Sends the text (the arguments, else stdin) to a voice provider and plays what
comes back on the default output, or writes it to `--wav <path>` instead.

OPTIONS:
    --voice <id>       the voice, else one that reads the language
    --language <code>  the text's language, e.g. en
    --speed <factor>   speaking pace, 1 is the voice's own
    --wav <path>       write a 16-bit mono WAV, play nothing
    --provider-dir <d> where to discover providers (repeatable)

--json prints {\"voice\", \"wav\", \"samples\", \"rate\"}; the audio is only in
the WAV.

The daemon: reading aloud does not touch its microphone or text input. Its
own read-aloud and this command share the output device without queueing.
";

/// How long a text may take to be heard or written.
const WITHIN: Duration = Duration::from_secs(600);

#[derive(Default)]
struct Heard {
    rate: u32,
    samples: Vec<i16>,
    problem: Option<String>,
}

fn collecting(heard: &Arc<Mutex<Heard>>) -> Play {
    let heard = Arc::clone(heard);
    Arc::new(move |rate, samples, _stop| {
        let mut heard = heard.lock().unwrap_or_else(PoisonError::into_inner);
        heard.rate = rate;
        heard.samples.extend(samples);
        Ok(())
    })
}

fn playing(heard: &Arc<Mutex<Heard>>) -> Play {
    let heard = Arc::clone(heard);
    Arc::new(move |rate, samples, stop: Arc<AtomicBool>| {
        let result = match myna_audio::playback::Clip::from_pcm(rate, &samples) {
            Some(clip) => myna_audio::playback::speak(&clip, stop).map_err(|e| e.to_string()),
            None => Ok(()),
        };
        let mut heard = heard.lock().unwrap_or_else(PoisonError::into_inner);
        heard.rate = rate;
        heard.samples.extend(samples);
        if let Err(e) = &result {
            heard.problem.get_or_insert_with(|| e.clone());
        }
        result
    })
}

fn wav(rate: u32, samples: &[i16]) -> Vec<u8> {
    let format = AudioFormat {
        sample_rate_hz: rate,
        ..AudioFormat::default()
    };
    let mut out = myna_settings::history::wav_header(format, samples.len() * 2);
    out.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
    out
}

fn failure(e: &SpeakError) -> Failure {
    let code = match e {
        SpeakError::NoVoiceProvider => "no_voice_provider",
        SpeakError::NoVoice => "no_voice",
        SpeakError::Unavailable(_) | SpeakError::Refused(_) => "voice_failed",
    };
    Failure::failed(code, e.to_string())
}

pub(crate) async fn run(args: &mut Args) -> Outcome {
    let voice = live::value(args, "--voice")?;
    let language = live::value(args, "--language")?;
    let wav_path = live::value(args, "--wav")?.map(PathBuf::from);
    let speed = live::value(args, "--speed")?
        .map(|s| {
            s.parse::<f32>()
                .ok()
                .filter(|v| v.is_finite() && *v > 0.0)
                .ok_or_else(|| Failure::Usage(format!("--speed wants a positive number, not {s}")))
        })
        .transpose()?
        .unwrap_or(1.0);
    let dirs = args.values("--provider-dir")?;
    let words = args.positionals()?;
    let dirs = ProviderDirs::discover(dirs.into_iter().map(Into::into).collect());
    let text = if words.is_empty() {
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .map_err(|e| Failure::failed("no_text", format!("cannot read stdin: {e}")))?;
        text
    } else {
        words.join(" ")
    };
    if text.trim().is_empty() {
        return Err(Failure::failed("no_text", "there is no text to read"));
    }

    let heard = Arc::new(Mutex::new(Heard::default()));
    let play = if wav_path.is_some() {
        collecting(&heard)
    } else {
        playing(&heard)
    };
    let speaker = VoiceSpeech::playing(Some(dirs), play);
    speaker
        .speak_at(&text, language.as_deref(), voice.as_deref(), speed)
        .await
        .map_err(|e| failure(&e))?;
    let waited = tokio::time::timeout(WITHIN, async {
        while speaker.backlog() > 0 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    let heard = std::mem::take(&mut *heard.lock().unwrap_or_else(PoisonError::into_inner));
    if let Some(problem) = heard.problem {
        return Err(Failure::failed(
            "no_audio",
            format!("cannot play the voice: {problem}"),
        ));
    }
    if waited.is_err() {
        return Err(Failure::failed(
            "voice_failed",
            "the voice did not finish in time",
        ));
    }
    if heard.samples.is_empty() {
        return Err(Failure::failed("voice_failed", "the voice sent no audio"));
    }
    if let Some(path) = &wav_path {
        std::fs::write(path, wav(heard.rate, &heard.samples)).map_err(|e| {
            Failure::failed(
                "not_writable",
                format!("cannot write {}: {e}", path.display()),
            )
        })?;
    }
    Ok(Report::new(
        wav_path
            .as_ref()
            .map(|p| format!("{}\n", p.display()))
            .unwrap_or_default(),
        json!({
            "command": "speak",
            "voice": voice,
            "wav": wav_path,
            "samples": heard.samples.len(),
            "rate": heard.rate,
        }),
    ))
}
