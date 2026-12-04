//! A captions setup's steps, run on what it hears.
//!
//! The dictation pipeline runs them ([`Processor`]); here the committed text
//! is cut into sentences and each is processed in turn, off the session's
//! path, so a slow step never holds up the words that follow. What the
//! caption shows as settled is the processed text, which is also what File
//! outputs get; the sentences waiting for their turn, and the one still
//! being said, show dimmed as heard.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use myna_core::transcript::{Revisions, Transcript};
use tokio::sync::{mpsc, watch};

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
    problem: Option<String>,
}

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
    done: Arc<Mutex<VecDeque<Done>>>,
    updates: watch::Receiver<u64>,
    /// Committed text of sentences not yet cut off.
    buffer: String,
    /// Sentences sent to the steps and not answered, as heard.
    waiting: VecDeque<(u64, String)>,
    next: u64,
    /// The processed text, settled.
    shown: Transcript,
    /// Why a step could not run, while one cannot.
    pub problem: Option<String>,
}

impl Steps {
    /// Run `processor` on a task of its own, for as long as this lives.
    pub fn spawn(mut processor: Box<dyn Processor>) -> Self {
        let (jobs, mut queue) = mpsc::unbounded_channel::<Job>();
        let (tick, updates) = watch::channel(0u64);
        let done = Arc::new(Mutex::new(VecDeque::new()));
        let answers = done.clone();
        tokio::spawn(async move {
            while let Some(job) = queue.recv().await {
                match job {
                    Job::Prepare => processor.prepare(),
                    Job::Text(seq, text) => {
                        let text = processor.process(text).await;
                        let problem = processor.problem();
                        answers
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .push_back(Done { seq, text, problem });
                        tick.send_modify(|n| *n += 1);
                    }
                }
            }
        });
        Self {
            jobs,
            done,
            updates,
            buffer: String::new(),
            waiting: VecDeque::new(),
            next: 0,
            shown: Transcript::default(),
            problem: None,
        }
    }

    /// Woken whenever an answer is waiting to be [`apply`](Self::apply)'d.
    pub fn updates(&self) -> watch::Receiver<u64> {
        self.updates.clone()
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
            .done
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .drain(..)
            .collect();
        for answer in answers {
            self.waiting.retain(|(seq, _)| *seq != answer.seq);
            self.shown
                .delta(&answer.seq.to_string(), &answer.text, false);
            self.problem = answer.problem;
        }
        self.shown.take_committed()
    }

    /// The text to show and how much of it is settled: the processed
    /// sentences, then what is still to come as heard, dimmed.
    pub fn display(&self, heard: &Transcript) -> (String, usize) {
        let (mut text, stable) = self.shown.display(Revisions::Final);
        let (all, _) = heard.display(Revisions::Draft);
        let (committed, _) = heard.display(Revisions::Final);
        let guess = all[committed.len()..].trim();
        let ahead = self
            .waiting
            .iter()
            .map(|(_, s)| s.as_str())
            .chain([self.buffer.trim(), guess])
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if !ahead.is_empty() {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(&ahead);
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
