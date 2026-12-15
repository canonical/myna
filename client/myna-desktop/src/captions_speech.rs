//! Reading a captions setup's finished sentences aloud.
//!
//! The words a setup saves (after its steps, so translated when it
//! translates) are cut into sentences and handed to the voice one at a
//! time, in order, none skipped. When the voice cannot keep up, so that a
//! sentence has waited longer than [`LAG`] for its turn, reading aloud
//! stops for the rest of the session and says so: the captions go on, and
//! a voice never falls minutes behind what is on screen.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use gettextrs::gettext;
use myna_core::graphs::Graph;
use myna_platform::speech::Speaker;
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::captions_steps::sentences;
use crate::process::deliver;

/// The longest a finished sentence may wait for the voice. The model commits
/// every 16 to 20 s, so a burst of sentences arrives together and its last
/// one legitimately waits for the rest to be read (a Spanish translation of
/// a burst took 20 s and more in the real run). Waiting 30 s means the voice
/// is a whole burst behind and, since bursts come every ~18 s, falling
/// further.
const LAG: Duration = Duration::from_secs(30);

/// A sentence that has waited less than this is read at the voice's own
/// pace; past it the voice speeds up.
const CATCH_UP_FROM: Duration = Duration::from_secs(3);

/// The wait at which the voice is at its fastest.
const CATCH_UP_FULL: Duration = Duration::from_secs(12);

/// The fastest the voice reads, times its own pace. Piper's length scale
/// shortens the phonemes but not the pauses: measured on the Spanish voice,
/// 1.3 gives 13 % less audio and 2.0 35 %, and the dense speech
/// of the e2e clip needs about 18 %. 1.5 cut the longest wait on that clip from 17.8 s to 12.4 s.
const FASTEST: f32 = 1.5;

/// How much faster than its own pace the voice reads a sentence that has
/// waited `waited` for its turn: it rises evenly from the voice's own pace to
/// [`FASTEST`] as the wait grows, and is back to its own once it has caught up.
fn speed_for(waited: Duration) -> f32 {
    let span = (CATCH_UP_FULL - CATCH_UP_FROM).as_secs_f32();
    let into = waited.saturating_sub(CATCH_UP_FROM).as_secs_f32();
    1.0 + (FASTEST - 1.0) * (into / span).min(1.0)
}

/// How often a busy voice is asked whether it is free.
const POLL: Duration = Duration::from_millis(40);

#[derive(Default)]
struct Shared {
    waiting: Mutex<VecDeque<(String, Option<String>, Instant)>>,
    wake: Notify,
    problem: Mutex<Option<String>>,
    /// Counts each change of `problem`, for the caption to say it again.
    changed: watch::Sender<u64>,
    /// Reading aloud gave up: nothing more is queued.
    stopped: std::sync::atomic::AtomicBool,
}

pub struct Reader {
    shared: Arc<Shared>,
    /// The saved text that has not closed a sentence yet.
    buffer: String,
    task: JoinHandle<()>,
}

impl std::fmt::Debug for Reader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reader").finish_non_exhaustive()
    }
}

impl Reader {
    /// Read `graph`'s sentences through `speaker`.
    pub fn new(graph: Graph, speaker: Arc<dyn Speaker>) -> Self {
        let shared = Arc::new(Shared::default());
        let task = tokio::spawn(read(graph, speaker, Arc::clone(&shared)));
        Self {
            shared,
            buffer: String::new(),
            task,
        }
    }

    /// Take `saved`, the next text the setup's files get, and queue each
    /// sentence it completes, in `language`.
    pub fn feed(&mut self, saved: &str, language: Option<&str>) {
        if self
            .shared
            .stopped
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return;
        }
        self.buffer.push_str(saved);
        let mut found = Vec::new();
        while let Some(at) = self.buffer.find('\n') {
            let line: String = self.buffer.drain(..=at).collect();
            let (done, rest) = sentences(line.trim());
            found.extend(done);
            found.extend(Some(rest).filter(|r| !r.is_empty()));
        }
        let (done, rest) = sentences(&self.buffer);
        found.extend(done);
        self.buffer = rest;
        // Marks on their own (the second stop of a doubled one) have
        // nothing to say, and would still wait for their turn.
        found.retain(|sentence| sentence.chars().any(char::is_alphanumeric));
        if found.is_empty() {
            return;
        }
        let now = Instant::now();
        let mut waiting = self
            .shared
            .waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        waiting.extend(
            found
                .into_iter()
                .map(|sentence| (sentence, language.map(str::to_owned), now)),
        );
        drop(waiting);
        self.shared.wake.notify_one();
    }

    /// Signalled whenever [`Reader::problem`] changes.
    pub fn updates(&self) -> watch::Receiver<u64> {
        self.shared.changed.subscribe()
    }

    /// Why the last sentence was not spoken, while that is so.
    pub fn problem(&self) -> Option<String> {
        self.shared
            .problem
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn read(graph: Graph, speaker: Arc<dyn Speaker>, shared: Arc<Shared>) {
    let front = || {
        shared
            .waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .front()
            .map(|(_, _, at)| *at)
    };
    loop {
        while front().is_none() {
            shared.wake.notified().await;
        }
        while speaker.backlog() > 0 {
            if front().is_some_and(|at| at.elapsed() > LAG) {
                give_up(&shared);
                return;
            }
            tokio::time::sleep(POLL).await;
        }
        let next = shared
            .waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front();
        let Some((text, language, since)) = next else {
            continue;
        };
        if since.elapsed() > LAG {
            give_up(&shared);
            return;
        }
        let waited = since.elapsed();
        let taken = Instant::now();
        let speed = speed_for(waited);
        let report =
            deliver::speak_at(speaker.as_ref(), &graph, language.as_deref(), &text, speed).await;
        myna_core::info_log!(
            "captions",
            "read aloud: {} chars waited {} ms for its turn, the voice took it in {} ms, at {:.2}x",
            text.chars().count(),
            waited.as_millis(),
            taken.elapsed().as_millis(),
            speed
        );
        set(&shared, report.notice);
    }
}

fn set(shared: &Shared, problem: Option<String>) {
    let mut held = shared
        .problem
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if *held != problem {
        *held = problem;
        shared.changed.send_modify(|n| *n += 1);
    }
}

fn give_up(shared: &Shared) {
    shared
        .stopped
        .store(true, std::sync::atomic::Ordering::SeqCst);
    shared
        .waiting
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
    set(
        shared,
        Some(gettext(
            "Read aloud stopped: the voice cannot keep up with the captions",
        )),
    );
    myna_core::info_log!("captions", "read aloud stopped: the voice fell behind");
}

#[cfg(test)]
mod tests {
    use super::*;
    use myna_core::graphs::{Output, Sink};
    use myna_platform::speech::SpeakError;
    use std::sync::atomic::{AtomicUsize, Ordering};

    type Said = Vec<(String, Option<String>, Option<String>)>;

    /// A voice that is busy until told otherwise.
    #[derive(Default)]
    struct Voice {
        said: Mutex<Said>,
        busy: Arc<AtomicUsize>,
        refuse: Mutex<Option<SpeakError>>,
        /// How fast each text was asked to be read.
        speeds: Mutex<Vec<f32>>,
        /// When set, each text keeps the voice busy this long.
        takes: Mutex<Option<Duration>>,
    }

    #[async_trait::async_trait]
    impl Speaker for Voice {
        async fn speak(
            &self,
            text: &str,
            language: Option<&str>,
            voice: Option<&str>,
        ) -> Result<(), SpeakError> {
            if let Some(e) = self.refuse.lock().unwrap().clone() {
                return Err(e);
            }
            self.said.lock().unwrap().push((
                text.to_owned(),
                language.map(str::to_owned),
                voice.map(str::to_owned),
            ));
            Ok(())
        }

        async fn speak_at(
            &self,
            text: &str,
            language: Option<&str>,
            voice: Option<&str>,
            speed: f32,
        ) -> Result<(), SpeakError> {
            self.speeds.lock().unwrap().push(speed);
            let takes = *self.takes.lock().unwrap();
            if let Some(takes) = takes {
                self.busy.store(1, Ordering::SeqCst);
                let busy = Arc::clone(&self.busy);
                tokio::spawn(async move {
                    tokio::time::sleep(takes).await;
                    busy.store(0, Ordering::SeqCst);
                });
            }
            self.speak(text, language, voice).await
        }

        fn backlog(&self) -> usize {
            self.busy.load(Ordering::SeqCst)
        }
    }

    fn reading() -> Graph {
        Graph {
            voice: Some("es-one".into()),
            outputs: vec![Output {
                sink: Sink::Speak,
                steps: vec![],
            }],
            ..Graph::new("c", "c", vec![])
        }
    }

    async fn said(voice: &Voice, count: usize) -> Vec<String> {
        for _ in 0..200 {
            if voice.said.lock().unwrap().len() >= count {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        voice
            .said
            .lock()
            .unwrap()
            .iter()
            .map(|(t, _, _)| t.clone())
            .collect()
    }

    #[tokio::test]
    async fn each_finished_sentence_is_spoken_in_its_language_by_the_chosen_voice() {
        let voice = Arc::new(Voice::default());
        let mut reader = Reader::new(reading(), Arc::clone(&voice) as _);
        assert!(format!("{reader:?}").contains("Reader"));
        reader.feed("Hola a todos. Como esta", Some("es"));
        assert_eq!(said(&voice, 1).await, ["Hola a todos."]);
        reader.feed(" usted?\n", Some("es"));
        assert_eq!(said(&voice, 2).await, ["Hola a todos.", "Como esta usted?"]);
        let said = voice.said.lock().unwrap();
        assert_eq!(said[1].1.as_deref(), Some("es"));
        assert_eq!(said[1].2.as_deref(), Some("es-one"));
    }

    #[test]
    fn the_voice_speeds_up_evenly_as_a_sentence_waits_and_is_at_its_own_pace_when_caught_up() {
        let at = |s: f32| speed_for(Duration::from_secs_f32(s));
        assert_eq!(at(0.0), 1.0);
        assert_eq!(at(3.0), 1.0);
        assert!((at(7.5) - 1.25).abs() < 1e-5);
        assert!((at(12.0) - FASTEST).abs() < 1e-5);
        assert!((at(30.0) - FASTEST).abs() < 1e-5, "never faster than that");
        assert!(at(5.0) < at(6.0));
    }

    /// Charles: when the voice trails the speaker it reads faster, and is
    /// back to its own pace once it has caught up. No sentence is skipped.
    #[tokio::test(start_paused = true)]
    async fn a_voice_that_trails_reads_faster_and_slows_when_it_has_caught_up() {
        let voice = Arc::new(Voice::default());
        *voice.takes.lock().unwrap() = Some(Duration::from_secs(4));
        let mut reader = Reader::new(reading(), Arc::clone(&voice) as _);
        reader.feed("One.\nTwo.\nThree.\nFour.\nFive.\nSix.\n", None);
        tokio::time::sleep(Duration::from_secs(40)).await;
        assert_eq!(voice.said.lock().unwrap().len(), 6, "none skipped");
        let speeds = voice.speeds.lock().unwrap().clone();
        assert_eq!(speeds[0], 1.0, "the first waited for nothing");
        assert!(speeds.windows(2).all(|w| w[0] <= w[1]), "{speeds:?}");
        assert!(speeds[2] > 1.0 && speeds[2] < FASTEST, "{speeds:?}");
        assert_eq!(speeds[5], FASTEST, "{speeds:?}");
        assert_eq!(reader.problem(), None, "it never gave up");
        tokio::time::sleep(Duration::from_secs(60)).await;
        reader.feed("Seven.\n", None);
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(voice.said.lock().unwrap().len(), 7);
        assert_eq!(*voice.speeds.lock().unwrap().last().unwrap(), 1.0);
    }

    #[tokio::test]
    async fn dropping_the_reader_stops_it_and_lets_go_of_the_voice() {
        let voice = Arc::new(Voice::default());
        let reader = Reader::new(reading(), Arc::clone(&voice) as _);
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(Arc::strong_count(&voice), 2, "the reader holds the voice");
        drop(reader);
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(Arc::strong_count(&voice), 1, "its task ended with it");
    }

    #[tokio::test]
    async fn the_update_count_goes_up_by_one_for_each_change_of_the_problem() {
        let voice = Arc::new(Voice::default());
        *voice.refuse.lock().unwrap() = Some(SpeakError::NoVoice);
        let mut reader = Reader::new(reading(), Arc::clone(&voice) as _);
        let updates = reader.updates();
        assert_eq!(*updates.borrow(), 0);
        reader.feed("Hola.\n", Some("es"));
        for _ in 0..200 {
            if reader.problem().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(*updates.borrow(), 1);
        reader.feed("Otra.\n", Some("es"));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(*updates.borrow(), 1, "the same problem is no change");
        *voice.refuse.lock().unwrap() = None;
        reader.feed("Tercera.\n", Some("es"));
        for _ in 0..200 {
            if reader.problem().is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(*updates.borrow(), 2);
    }

    #[tokio::test]
    async fn marks_with_no_words_are_not_spoken() {
        let voice = Arc::new(Voice::default());
        let mut reader = Reader::new(reading(), Arc::clone(&voice) as _);
        reader.feed("Hola.. Como esta? . ! Bien.\n", Some("es"));
        assert_eq!(said(&voice, 3).await, ["Hola..", "Como esta?", "Bien."]);
    }

    #[tokio::test]
    async fn a_line_without_a_stop_is_spoken_when_it_ends() {
        let voice = Arc::new(Voice::default());
        let mut reader = Reader::new(reading(), Arc::clone(&voice) as _);
        reader.feed("no stop here", None);
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(voice.said.lock().unwrap().is_empty());
        reader.feed("\n", None);
        assert_eq!(said(&voice, 1).await, ["no stop here"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_voice_that_keeps_up_speaks_every_sentence_in_order() {
        let voice = Arc::new(Voice::default());
        let mut reader = Reader::new(reading(), Arc::clone(&voice) as _);
        for n in 1..=7 {
            voice.busy.store(1, Ordering::SeqCst);
            reader.feed(&format!("Sentence {n}.\n"), None);
            tokio::time::sleep(Duration::from_secs(2)).await;
            voice.busy.store(0, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let want: Vec<String> = (1..=7).map(|n| format!("Sentence {n}.")).collect();
        assert_eq!(said(&voice, 7).await, want);
        assert_eq!(reader.problem(), None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_voice_that_falls_behind_stops_and_says_so_and_skips_nothing_before() {
        let voice = Arc::new(Voice::default());
        let mut reader = Reader::new(reading(), Arc::clone(&voice) as _);
        reader.feed("One.\n", None);
        assert_eq!(said(&voice, 1).await, ["One."]);
        voice.busy.store(1, Ordering::SeqCst);
        reader.feed("Two.\nThree.\n", None);
        tokio::time::sleep(LAG + Duration::from_secs(1)).await;
        assert!(reader.problem().unwrap().contains("cannot keep up"));
        voice.busy.store(0, Ordering::SeqCst);
        reader.feed("Four.\n", None);
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(said(&voice, 1).await, ["One."], "nothing after it gives up");
    }

    #[tokio::test]
    async fn a_voice_that_cannot_read_is_said_beside_the_captions() {
        let voice = Arc::new(Voice::default());
        *voice.refuse.lock().unwrap() = Some(SpeakError::NoVoice);
        let mut reader = Reader::new(reading(), Arc::clone(&voice) as _);
        reader.feed("Hola.\n", Some("es"));
        for _ in 0..200 {
            if reader.problem().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(reader.problem().unwrap().contains("no voice reads"));
        *voice.refuse.lock().unwrap() = None;
        reader.feed("Otra.\n", Some("es"));
        said(&voice, 1).await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(reader.problem(), None);
    }
}
