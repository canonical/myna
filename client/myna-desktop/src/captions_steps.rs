//! A captions setup's steps, run on what it hears.
//!
//! The dictation pipeline runs them ([`Processor`]); here the committed text
//! is cut into sentences and each is processed in turn, off the session's
//! path, so a slow step never holds up the words that follow. What the
//! caption shows as settled is the processed text, which is also what File
//! outputs get; the sentences waiting for their turn, and the one still
//! being said, show dimmed as heard.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use myna_core::transcript::{Revisions, Transcript};
use tokio::sync::{mpsc, watch, Notify};

use crate::process::pipeline::Processor;

/// A sentence that has not ended by this many characters is cut at a space.
const LONGEST: usize = 240;

const TERMINAL: [char; 6] = ['.', '!', '?', '\u{2026}', '\u{3002}', '\u{ff01}'];
const FULL_WIDTH: [char; 3] = ['\u{3002}', '\u{ff01}', '\u{ff1f}'];

enum Job {
    Prepare,
    Text(u64, String),
}

struct Done {
    seq: u64,
    text: String,
}

/// What the worker and the caption share.
#[derive(Default)]
struct Shared {
    done: Mutex<VecDeque<Done>>,
    /// The newest draft waiting to be run; an older one is replaced.
    draft: Mutex<Option<String>>,
    /// The newest draft's input and what the steps made of it.
    drafted: Mutex<Option<(String, String)>>,
    problem: Mutex<Option<String>>,
    /// A draft took longer than [`DRAFT_BUDGET`]: none are run after that.
    slow: AtomicBool,
    /// How many drafts have been run.
    ran: AtomicU64,
}

/// How long newer words wait for their draft before they show as heard.
const HOLD: Duration = Duration::from_millis(400);

/// A draft that only adds words is asked for after this many of them, or
/// this long after the last one.
const DRAFT_WORDS: usize = 4;
const DRAFT_EVERY: Duration = Duration::from_millis(1000);

/// How long a step may take on a draft and still keep up with it.
const DRAFT_BUDGET: Duration = Duration::from_millis(300);

/// Cut `buffer` into the sentences it holds: those ended by `.`, `!`, `?`
/// or the like, followed by a space or the end. What is left is the start
/// of one more.
pub fn sentences(buffer: &str) -> (Vec<String>, String) {
    let mut out = Vec::new();
    let mut start = 0;
    let mut chars = buffer.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if !(TERMINAL.contains(&c) || c == '\u{ff1f}') {
            continue;
        }
        let mut end = i + c.len_utf8();
        while let Some(&(j, next)) = chars.peek() {
            if TERMINAL.contains(&next) || next == '\u{ff1f}' {
                end = j + next.len_utf8();
                chars.next();
            } else {
                break;
            }
        }
        let closes = match buffer[end..].chars().next() {
            None => true,
            Some(next) => next.is_whitespace() || FULL_WIDTH.contains(&c),
        };
        if closes {
            let sentence = buffer[start..end].trim();
            if !sentence.is_empty() {
                out.push(sentence.to_owned());
            }
            start = end;
        }
    }
    let mut rest = buffer[start..].trim_start().to_owned();
    while rest.chars().count() > LONGEST {
        let cut = rest
            .char_indices()
            .take(LONGEST)
            .filter(|(_, c)| c.is_whitespace())
            .map(|(i, _)| i)
            .last();
        let Some(cut) = cut else { break };
        out.push(rest[..cut].trim().to_owned());
        rest = rest[cut..].trim_start().to_owned();
    }
    (out, rest)
}

pub struct Steps {
    jobs: mpsc::UnboundedSender<Job>,
    shared: Arc<Shared>,
    wake: Arc<Notify>,
    updates: watch::Receiver<u64>,
    /// Committed text of sentences not yet cut off.
    buffer: String,
    /// Sentences sent to the steps and not answered, as heard.
    waiting: VecDeque<(u64, String)>,
    next: u64,
    /// The processed text, settled.
    shown: Transcript,
    /// The text last handed to the steps as a draft, and when.
    asked: (String, Option<Instant>),
    /// Since when a draft asked for has not been answered, and how many
    /// answers had come by then.
    unanswered: Option<Instant>,
    answers_seen: u64,
}

async fn run_worker(
    mut processor: Box<dyn Processor>,
    mut queue: mpsc::UnboundedReceiver<Job>,
    shared: Arc<Shared>,
    wake: Arc<Notify>,
    tick: watch::Sender<u64>,
) {
    loop {
        // Sentences first, then the newest draft: a draft never holds up a
        // commit.
        let job = match queue.try_recv() {
            Ok(job) => Some(job),
            Err(mpsc::error::TryRecvError::Empty) => None,
            Err(mpsc::error::TryRecvError::Disconnected) => return,
        };
        if let Some(job) = job {
            match job {
                Job::Prepare => processor.prepare(),
                Job::Text(seq, text) => {
                    let text = processor.process(text).await;
                    *shared.problem.lock().unwrap_or_else(|p| p.into_inner()) = processor.problem();
                    shared
                        .done
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .push_back(Done { seq, text });
                    tick.send_modify(|n| *n += 1);
                }
            }
            continue;
        }
        let draft = shared
            .draft
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        if let Some(input) = draft {
            if !shared.slow.load(Ordering::Relaxed) {
                let started = Instant::now();
                let out = processor.process_draft(input.clone()).await;
                if started.elapsed() > DRAFT_BUDGET {
                    shared.slow.store(true, Ordering::Relaxed);
                }
                *shared.problem.lock().unwrap_or_else(|p| p.into_inner()) = processor.problem();
                *shared.drafted.lock().unwrap_or_else(|p| p.into_inner()) = Some((input, out));
                shared.ran.fetch_add(1, Ordering::Relaxed);
                tick.send_modify(|n| *n += 1);
            }
            continue;
        }
        tokio::select! {
            job = queue.recv() => match job {
                Some(Job::Prepare) => processor.prepare(),
                Some(Job::Text(seq, text)) => {
                    let text = processor.process(text).await;
                    *shared.problem.lock().unwrap_or_else(|p| p.into_inner()) = processor.problem();
                    shared.done.lock().unwrap_or_else(|p| p.into_inner()).push_back(Done { seq, text });
                    tick.send_modify(|n| *n += 1);
                }
                None => return,
            },
            () = wake.notified() => {}
        }
    }
}

impl Steps {
    /// Run `processor` on a task of its own, for as long as this lives.
    pub fn spawn(processor: Box<dyn Processor>) -> Self {
        let (jobs, queue) = mpsc::unbounded_channel::<Job>();
        let (tick, updates) = watch::channel(0u64);
        let shared = Arc::new(Shared::default());
        let wake = Arc::new(Notify::new());
        tokio::spawn(run_worker(
            processor,
            queue,
            shared.clone(),
            wake.clone(),
            tick,
        ));
        Self {
            jobs,
            shared,
            wake,
            updates,
            buffer: String::new(),
            waiting: VecDeque::new(),
            next: 0,
            shown: Transcript::default(),
            asked: (String::new(), None),
            unanswered: None,
            answers_seen: 0,
        }
    }

    /// Woken whenever an answer is waiting to be [`apply`](Self::apply)'d.
    pub fn updates(&self) -> watch::Receiver<u64> {
        self.updates.clone()
    }

    /// Why a step cannot run, while one cannot.
    pub fn problem(&self) -> Option<String> {
        self.shared
            .problem
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// A session is starting: warm the models.
    pub fn prepare(&self) {
        let _ = self.jobs.send(Job::Prepare);
    }

    /// Take `committed`, text the model will not change, and send each
    /// sentence it completes to the steps; `flush` sends the rest too.
    pub fn feed(&mut self, committed: &str, flush: bool) {
        self.buffer.push_str(committed);
        let (done, rest) = sentences(&self.buffer);
        self.buffer = rest;
        for sentence in done {
            self.send(sentence);
        }
        if flush {
            let rest = std::mem::take(&mut self.buffer);
            if !rest.trim().is_empty() {
                self.send(rest.trim().to_owned());
            }
        }
    }

    fn send(&mut self, sentence: String) {
        self.next += 1;
        self.waiting.push_back((self.next, sentence.clone()));
        let _ = self.jobs.send(Job::Text(self.next, sentence));
    }

    /// Settle every answer that came; the text they make, as a file output
    /// should hold it.
    pub fn apply(&mut self) -> String {
        let answers: Vec<Done> = self
            .shared
            .done
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .drain(..)
            .collect();
        for answer in answers {
            self.waiting.retain(|(seq, _)| *seq != answer.seq);
            self.shown
                .delta(&answer.seq.to_string(), &answer.text, false);
        }
        self.shown.take_committed()
    }

    /// What is still to come as heard: sentences waiting for their turn,
    /// the start of the next, and the draft.
    fn ahead(&self, heard: &Transcript) -> String {
        // Only the words two hypotheses in a row agree on: a draft the model
        // rewrites every time would be rewritten in the target language too.
        let (all, _) = heard.display(Revisions::Steady);
        let (committed, _) = heard.display(Revisions::Final);
        let guess = all[committed.len()..].trim();
        self.waiting
            .iter()
            .map(|(_, s)| s.as_str())
            .chain([self.buffer.trim(), guess])
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Ask again, as time may have passed since words were held back.
    pub fn refresh(&mut self, heard: &Transcript) {
        self.draft(heard);
    }

    /// Ask the steps to run on what is still to come, as it is now: only the
    /// newest asked-for draft is ever run. Not for a step too slow to keep up.
    pub fn draft(&mut self, heard: &Transcript) {
        if self.shared.slow.load(Ordering::Relaxed) {
            return;
        }
        let ahead = self.ahead(heard);
        if ahead.is_empty() {
            return;
        }
        let same = self
            .shared
            .drafted
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .is_some_and(|(input, _)| *input == ahead);
        if same {
            return;
        }
        // Words that only add to the last draft wait for a clause end, a few
        // more words or a moment, so the translation is not redone, and its
        // start not rewritten, with every word.
        let (last, since) = &self.asked;
        if let Some(rest) = ahead
            .strip_prefix(last.as_str())
            .filter(|_| !last.is_empty())
        {
            let clause = ahead.ends_with(['.', '!', '?', ',', ';', ':', '\u{2026}']);
            let grown = rest.split_whitespace().count();
            let late = since.is_none_or(|t| t.elapsed() >= DRAFT_EVERY);
            if !(clause || grown >= DRAFT_WORDS || late) {
                return;
            }
        }
        self.asked = (ahead.clone(), Some(Instant::now()));
        self.unanswered.get_or_insert_with(Instant::now);
        *self.shared.draft.lock().unwrap_or_else(|p| p.into_inner()) = Some(ahead);
        self.wake.notify_one();
    }

    /// The text to show and how much of it is settled: the processed
    /// sentences, then what is still to come, dimmed, as the steps make of
    /// it. Only a step that cannot run, or is too slow to keep up with a
    /// draft, leaves it as heard.
    pub fn display(&mut self, heard: &Transcript) -> (String, usize) {
        let (mut text, stable) = self.shown.display(Revisions::Final);
        let ahead = self.ahead(heard);
        let made = self
            .shared
            .drafted
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let ran = self.shared.ran.load(Ordering::Relaxed);
        if ran != self.answers_seen {
            self.answers_seen = ran;
            self.unanswered = None;
        }
        let slow = self.shared.slow.load(Ordering::Relaxed);
        let behind = |input: &str, out: &str, ahead: &str| {
            // What the draft covers, and the words since as heard.
            let rest = ahead.strip_prefix(input).unwrap_or(ahead).trim();
            [out, rest]
                .iter()
                .filter(|p| !p.is_empty())
                .copied()
                .collect::<Vec<_>>()
                .join(" ")
        };
        let dim = match made {
            _ if ahead.is_empty() => String::new(),
            _ if slow => ahead,
            Some((input, out)) if input == ahead => out,
            made => {
                // Newer words are waiting for their draft, either to be asked
                // for or to be run, which takes milliseconds: the last draft
                // stays on screen and not the words as heard, unless the
                // steps are late with it.
                let late = self.unanswered.is_some_and(|t| t.elapsed() > HOLD);
                match made {
                    Some((input, out)) if late => behind(&input, &out, &ahead),
                    None if late => ahead,
                    Some((input, out)) if ahead.starts_with(&input) => out,
                    _ => String::new(),
                }
            }
        };
        if !dim.is_empty() {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(&dim);
        }
        (text, stable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cut(text: &str) -> (Vec<String>, String) {
        sentences(text)
    }

    #[test]
    fn a_sentence_ends_at_its_stop_before_a_space_or_the_end() {
        assert_eq!(
            cut("Hello there. How are you? Fine"),
            (
                vec!["Hello there.".into(), "How are you?".into()],
                "Fine".into()
            )
        );
        assert_eq!(cut("Done."), (vec!["Done.".into()], String::new()));
        assert_eq!(cut("It is 3.5 metres"), (vec![], "It is 3.5 metres".into()));
        assert_eq!(cut("Wait... what"), (vec!["Wait...".into()], "what".into()));
    }

    #[test]
    fn full_width_stops_end_a_sentence_without_a_space() {
        assert_eq!(
            cut("\u{4eca}\u{65e5}\u{306f}\u{3002}\u{660e}\u{65e5}"),
            (
                vec!["\u{4eca}\u{65e5}\u{306f}\u{3002}".into()],
                "\u{660e}\u{65e5}".into()
            )
        );
    }

    #[test]
    fn a_sentence_that_never_ends_is_cut_at_a_space() {
        let long = "word ".repeat(100);
        let (done, rest) = cut(&long);
        assert!(!done.is_empty());
        assert!(done.iter().all(|s| s.chars().count() <= LONGEST));
        assert!(rest.chars().count() <= LONGEST);
        assert_eq!(
            done.join(" ").split_whitespace().count() + rest.split_whitespace().count(),
            100
        );
    }
}
