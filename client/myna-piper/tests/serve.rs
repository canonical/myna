//! The server on its socket, with a stand-in voice graph, and then the
//! real one (`MYNA_PIPER_VOICES`, with `espeak-ng` and `ORT_DYLIB_PATH`).

#![expect(clippy::unwrap_used, reason = "integration test helpers")]

use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use myna_core::voice_wire::{Line, Request, Voices};
use myna_piper::phonemes::{Espeak, Phonemize};
use myna_piper::server::Server;
use myna_piper::synth::{Failure, Load, Onnx, Synth};
use myna_piper::voices::Installed;

/// One sample per id.
struct Counting;

impl Synth for Counting {
    fn run(&mut self, ids: &[i64], _speed: f32) -> Result<Vec<i16>, Failure> {
        Ok(ids.iter().map(|&id| i16::try_from(id).unwrap()).collect())
    }
}

/// One sample holding the speed it was asked for, in hundredths.
struct Paced;

impl Synth for Paced {
    fn run(&mut self, _ids: &[i64], speed: f32) -> Result<Vec<i16>, Failure> {
        #[expect(
            clippy::as_conversions,
            clippy::cast_possible_truncation,
            reason = "test speed in hundredths rounded to i16 sample"
        )]
        let sample = (speed * 100.0).round() as i16;
        Ok(vec![sample])
    }
}

struct Loader;

impl Load for Loader {
    fn load(&mut self, voice: &Installed) -> Result<Box<dyn Synth>, Failure> {
        if voice.voice.id.starts_with("broken") {
            return Err("loading it failed".into());
        }
        if voice.voice.id.contains("paced") {
            return Ok(Box::new(Paced));
        }
        Ok(Box::new(Counting))
    }
}

struct Echo;

impl Phonemize for Echo {
    fn ipa(&self, _voice: &str, clause: &str) -> io::Result<String> {
        Ok(clause.to_owned())
    }
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("myna-piper-serve-{tag}-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn voice(root: &Path, id: &str) {
    let dir = root.join(id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{id}.onnx")), "").unwrap();
    let config = r#"{"audio":{"sample_rate":16000},"espeak":{"voice":"en"},
        "language":{"code":"en_US"},"dataset":"test",
        "phoneme_id_map":{"_":[0],"^":[1],"$":[2],"a":[14],".":[10]}}"#;
    std::fs::write(dir.join(format!("{id}.onnx.json")), config).unwrap();
}

fn start(tag: &str, server: Server) -> PathBuf {
    let socket = scratch(tag).join("v.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    std::thread::spawn(move || Arc::new(server).serve(&listener));
    socket
}

fn ask(socket: &Path, request: &str) -> BufReader<UnixStream> {
    let mut stream = UnixStream::connect(socket).unwrap();
    stream.write_all(format!("{request}\n").as_bytes()).unwrap();
    BufReader::new(stream)
}

fn line(from: &mut impl BufRead) -> Line {
    let mut line = String::new();
    from.read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

/// The rate and each sentence's samples.
fn speak(socket: &Path, voice: &str, text: &str) -> Result<(u32, Vec<Vec<i16>>), String> {
    speak_at(socket, voice, text, None)
}

fn speak_at(
    socket: &Path,
    voice: &str,
    text: &str,
    speed: Option<f32>,
) -> Result<(u32, Vec<Vec<i16>>), String> {
    let request = Request::Speak {
        voice: voice.into(),
        text: text.into(),
        speed,
    };
    let mut from = ask(socket, &serde_json::to_string(&request).unwrap());
    let first = line(&mut from);
    if let Some(error) = first.error {
        return Err(error);
    }
    let mut sentences = Vec::new();
    loop {
        let next = line(&mut from);
        if let Some(error) = next.error {
            return Err(error);
        }
        if next.done {
            return Ok((first.rate.unwrap(), sentences));
        }
        let mut bytes = vec![0; next.samples.unwrap() * 2];
        from.read_exact(&mut bytes).unwrap();
        sentences.push(
            bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| i16::from_le_bytes(*b))
                .collect(),
        );
    }
}

fn voices(socket: &Path) -> Voices {
    let mut from = ask(socket, r#"{"op":"voices"}"#);
    let mut line = String::new();
    from.read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

#[test]
fn it_lists_what_is_installed_now_and_speaks_sentence_by_sentence() {
    let root = scratch("voices");
    let server = Server::new(vec![root.clone()], Box::new(Echo), Box::new(Loader));
    let socket = start("speak", server);
    assert_eq!(
        voices(&socket).voices,
        <[myna_core::voice_wire::Voice; 0]>::default()
    );

    voice(&root, "en_US-a");
    let listed = voices(&socket);
    assert_eq!(listed.protocol, "myna-voice-v1");
    assert_eq!(listed.voices[0].id, "en_US-a");

    let (rate, sentences) = speak(&socket, "en_US-a", "a. a.").unwrap();
    assert_eq!(rate, 16000);
    let sentence = vec![1, 0, 14, 0, 10, 0, 2];
    assert_eq!(sentences, [sentence.clone(), sentence]);
}

#[test]
fn what_it_cannot_do_is_an_error_line() {
    let root = scratch("errors");
    voice(&root, "broken");
    let server = Server::new(vec![root], Box::new(Echo), Box::new(Loader));
    let socket = start("refuse", server);
    assert_eq!(speak(&socket, "gone", "a"), Err("no such voice".into()));
    assert_eq!(
        speak(&socket, "broken", "a"),
        Err("loading it failed".into())
    );
    let mut from = ask(&socket, "not json");
    assert_eq!(line(&mut from).error.as_deref(), Some("unreadable request"));
}

/// Answers the first clause at once and every later one only once let.
struct Gated(std::sync::Mutex<std::sync::mpsc::Receiver<()>>);

impl Phonemize for Gated {
    fn ipa(&self, _voice: &str, clause: &str) -> io::Result<String> {
        if clause != "first" {
            self.0.lock().unwrap().recv().map_err(io::Error::other)?;
        }
        Ok("a".to_owned())
    }
}

/// A long text is taken once its first sentence is ready, not after all of
/// it: the daemon waits only seconds for the rate.
#[test]
fn the_rate_comes_before_the_rest_is_phonemized() {
    let root = scratch("gated-voices");
    voice(&root, "en_US-a");
    let (let_on, gate) = std::sync::mpsc::channel();
    let gated = Gated(std::sync::Mutex::new(gate));
    let server = Server::new(vec![root], Box::new(gated), Box::new(Loader));
    let socket = start("gated", server);
    let request = Request::Speak {
        voice: "en_US-a".into(),
        text: "first. second. third.".into(),
        speed: None,
    };
    let mut from = ask(&socket, &serde_json::to_string(&request).unwrap());
    from.get_ref()
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    assert_eq!(line(&mut from).rate, Some(16000));
    let_on.send(()).unwrap();
    let_on.send(()).unwrap();
    let mut said = 0;
    loop {
        let next = line(&mut from);
        if next.done {
            break;
        }
        let mut bytes = vec![0; next.samples.unwrap() * 2];
        from.read_exact(&mut bytes).unwrap();
        said += 1;
    }
    assert_eq!(said, 3);
}

/// Fails on the clause `bad`.
struct Failing;

impl Phonemize for Failing {
    fn ipa(&self, _voice: &str, clause: &str) -> io::Result<String> {
        match clause {
            "bad" => Err(io::Error::other("espeak-ng: exit status: 1")),
            _ => Ok("a".to_owned()),
        }
    }
}

/// A sentence that cannot be phonemized ends the reading with an error:
/// refused when it is the first, cut short when it is a later one.
#[test]
fn a_sentence_it_cannot_phonemize_is_an_error_line() {
    let root = scratch("failing-voices");
    voice(&root, "en_US-a");
    let server = Server::new(vec![root], Box::new(Failing), Box::new(Loader));
    let socket = start("failing", server);
    let failed = Err("espeak-ng: exit status: 1".to_owned());
    assert_eq!(speak(&socket, "en_US-a", "bad. a."), failed);
    assert_eq!(speak(&socket, "en_US-a", "a. bad."), failed);
}

/// Every installed voice reads a sentence of its language.
#[test]
fn the_real_voices_speak() {
    let Some(root) = std::env::var_os("MYNA_PIPER_VOICES") else {
        return;
    };
    let server = Server::new(
        vec![root.into()],
        Box::new(Espeak("espeak-ng".into())),
        Box::new(Onnx { threads: 2 }),
    );
    let socket = start("real", server);
    let installed = voices(&socket).voices;
    assert!(!installed.is_empty(), "no voice under MYNA_PIPER_VOICES");
    for voice in installed {
        let text = if voice.reads("es") {
            "Buenos días. ¿Cómo está usted hoy?"
        } else {
            "Good morning. How are you today?"
        };
        let (rate, sentences) = speak(&socket, &voice.id, text).unwrap();
        assert_eq!(sentences.len(), 2, "{}", voice.id);
        #[expect(
            clippy::as_conversions,
            clippy::cast_precision_loss,
            reason = "sample count and rate to f32 seconds"
        )]
        let seconds = sentences.concat().len() as f32 / rate as f32;
        assert!((1.0..8.0).contains(&seconds), "{}: {seconds} s", voice.id);
        // Heard back by a speech model: MYNA_PIPER_OUT keeps what was said.
        if let Some(out) = std::env::var_os("MYNA_PIPER_OUT") {
            let bytes: Vec<u8> = sentences
                .concat()
                .iter()
                .flat_map(|s| s.to_le_bytes())
                .collect();
            let out = PathBuf::from(out).join(format!("{}-{rate}.s16le", voice.id));
            std::fs::write(out, bytes).unwrap();
        }
    }
}

/// The daemon asks for a faster read when it trails the speaker; a request
/// from before the field, or one that does not ask, reads at the voice's own
/// pace, and no speed is taken to extremes.
#[test]
fn a_request_can_ask_for_a_faster_read_and_none_reads_at_the_voices_pace() {
    let root = scratch("paced");
    voice(&root, "en_US-paced");
    let server = Server::new(vec![root], Box::new(Echo), Box::new(Loader));
    let socket = start("paced-socket", server);
    let first = |speed| speak_at(&socket, "en_US-paced", "a.", speed).unwrap().1[0][0];
    assert_eq!(first(Some(1.3)), 130);
    assert_eq!(first(None), 100);
    assert_eq!(first(Some(50.0)), 200, "capped");
    assert_eq!(first(Some(0.0)), 50, "floored");
    let old = r#"{"op":"speak","voice":"en_US-paced","text":"a."}"#;
    let mut from = ask(&socket, old);
    assert_eq!(line(&mut from).rate, Some(16000));
    assert_eq!(line(&mut from).samples, Some(1));
    let mut bytes = [0; 2];
    from.read_exact(&mut bytes).unwrap();
    assert_eq!(i16::from_le_bytes(bytes), 100, "an old daemon's request");
}
