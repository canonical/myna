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
use tokio::sync::{Notify, mpsc, watch};

use crate::process::pipeline::Processor;

/// A sentence that has not ended by this many characters is cut at a space.
const LONGEST: usize = 240;

const TERMINAL: [char; 6] = ['.', '!', '?', '\u{2026}', '\u{3002}', '\u{ff01}'];
const FULL_WIDTH: [char; 7] = [
    '\u{3002}', '\u{ff01}', '\u{ff1f}', '\u{ff0c}', '\u{3001}', '\u{ff1b}', '\u{ff1a}',
];

enum Job {
    Prepare,
    Language(String),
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
    /// The newest draft waiting to be run, and how many answers were
    /// settled when it was asked for; an older one is replaced.
    draft: Mutex<Option<(u64, String, u64)>>,
    /// The newest draft's input, what the steps made of it, and how many
    /// answers were settled when it was asked for.
    drafted: Mutex<Option<(String, String, u64)>>,
    problem: Mutex<Option<String>>,
    /// A draft took longer than [`DRAFT_BUDGET`]: none are run after that.
    slow: AtomicBool,
    /// How many drafts have been run.
    ran: AtomicU64,
}

/// What ends a clause, where a draft is cut.
const CLAUSE: [char; 12] = [
    '.', '!', '?', ',', ';', ':', '\u{2026}', '\u{3002}', '\u{ff0c}', '\u{3001}', '\u{ff1b}',
    '\u{ff1a}',
];

/// How long the words after the last clause end wait to be translated.
const TAIL_AFTER: Duration = Duration::from_millis(1800);

/// How long newer words wait for their draft before they show as heard.
const HOLD: Duration = Duration::from_millis(400);

/// A draft that only adds words is asked for after this many of them, or
/// this long after the last one.
const DRAFT_WORDS: usize = 4;
const DRAFT_EVERY: Duration = Duration::from_millis(1000);

/// The least time between two drafts asked for, whatever changed.
const DRAFT_GAP: Duration = Duration::from_millis(400);

/// How often a step that was too slow for drafts is asked for one again.
const PROBE_EVERY: Duration = Duration::from_secs(5);

/// How long a step may take on a draft and still keep up with it.
const DRAFT_BUDGET: Duration = Duration::from_millis(300);

/// Cut `buffer` into the sentences it holds: those ended by `.`, `!`, `?`
/// or the like, followed by a space or the end. What is left is the start
/// of one more.
pub fn sentences(buffer: &str) -> (Vec<String>, String) {
    cut_at(buffer, &TERMINAL)
}

/// The sentences of `text` that more words follow: the last one may still
/// be reworded or go on.
pub fn closed_sentences(text: &str) -> Vec<String> {
    let (mut done, rest) = sentences(text);
    if rest.is_empty() {
        done.pop();
    }
    done
}

/// `sentences`, cut at any of `stops`.
fn cut_at(buffer: &str, stops: &[char]) -> (Vec<String>, String) {
    let mut out = Vec::new();
    let mut start = 0;
    let mut chars = buffer.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if !(stops.contains(&c) || c == '\u{ff1f}') {
            continue;
        }
        let mut end = i + c.len_utf8();
        while let Some(&(j, next)) = chars.peek() {
            if stops.contains(&next) || next == '\u{ff1f}' {
                end = j + next.len_utf8();
                chars.next();
            } else {
                break;
            }
        }
        let closes = match buffer.get(end..).and_then(|s| s.chars().next()) {
            None => true,
            Some(next) => next.is_whitespace() || FULL_WIDTH.contains(&c),
        };
        if closes {
            let sentence = buffer.get(start..end).unwrap_or_default().trim();
            if !sentence.is_empty() {
                out.push(sentence.to_owned());
            }
            start = end;
        }
    }
    let mut rest = buffer
        .get(start..)
        .unwrap_or_default()
        .trim_start()
        .to_owned();
    while rest.chars().count() > LONGEST {
        let cut = rest
            .char_indices()
            .take(LONGEST)
            .filter(|(_, c)| c.is_whitespace())
            .map(|(i, _)| i)
            .last();
        let Some(cut) = cut else { break };
        let Some((head, tail)) = rest.split_at_checked(cut) else {
            break;
        };
        out.push(head.trim().to_owned());
        rest = tail.trim_start().to_owned();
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
    /// Answers to sentences up to this one are from before a [`clear`](Self::clear).
    floor: u64,
    /// The processed text, settled.
    shown: Transcript,
    /// How many answers have been settled into `shown`.
    settled: u64,
    /// The text last handed to the steps as a draft, and when.
    asked: (String, Option<Instant>),
    /// How many answers were settled when `asked` was.
    asked_settled: u64,
    /// Words up to the last clause end, and since when a new one ended.
    clause_words: usize,
    clause_since: Option<Instant>,
    /// Since when a draft asked for has not been answered, and how many
    /// answers had come by then.
    unanswered: Option<Instant>,
    answers_seen: u64,
    /// When a draft was last asked of a step that was too slow.
    probed: Option<Instant>,
}

impl std::fmt::Debug for Steps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Steps").finish_non_exhaustive()
    }
}

/// Whether `c` is of a script whose words are not set apart by spaces.
fn is_unspaced(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}')
}

/// How much of `a` is in `b` and the other way round, by words.
fn alike(a: &str, b: &str) -> f64 {
    // A word of a script written without spaces is one token a character.
    let words = |t: &str| -> std::collections::HashSet<String> {
        t.split_whitespace()
            .flat_map(|w| {
                let w: String = w
                    .chars()
                    .filter(|c| c.is_alphanumeric())
                    .flat_map(char::to_lowercase)
                    .collect();
                if w.chars().any(is_unspaced) {
                    w.chars().map(String::from).collect()
                } else {
                    vec![w]
                }
            })
            .filter(|w| !w.is_empty())
            .collect()
    };
    let (a, b) = (words(a), words(b));
    #[expect(
        clippy::as_conversions,
        clippy::cast_precision_loss,
        reason = "word-set sizes to f64 for Jaccard similarity ratio"
    )]
    let (shared, all) = (
        a.intersection(&b).count() as f64,
        a.union(&b).count() as f64,
    );
    if all == 0.0 { 1.0 } else { shared / all }
}

/// How alike a sentence must stay to keep the translation it first got.
const KEEP_ALIKE: f64 = 0.6;

/// `input` through the steps, a clause at a time. A clause that has
/// ended keeps the translation it first got while the model's next
/// hypotheses only word it a little differently, so only the sentence being
/// said is rewritten; the committed text settles the rest.
async fn draft_through(
    processor: &mut dyn Processor,
    frozen: &mut Vec<(String, String)>,
    input: &str,
    lower_joins: bool,
) -> String {
    let (mut pieces, rest) = cut_at(input, &CLAUSE);
    if !rest.is_empty() {
        pieces.push(rest);
    }
    let last = pieces.len().saturating_sub(1);
    frozen.truncate(last);
    let mut out = Vec::new();
    for (i, piece) in pieces.iter().enumerate() {
        let kept = frozen
            .get(i)
            .filter(|(source, _)| i < last && alike(source, piece) >= KEEP_ALIKE)
            .map(|(_, made)| made.clone());
        let made = if let Some(made) = kept {
            made
        } else {
            let made = processor.process_draft(piece.clone()).await;
            if i < last {
                frozen.truncate(i);
                frozen.push((piece.clone(), made.clone()));
            }
            made
        };
        let continues = i > 0
            && lower_joins
            && !pieces.get(i - 1).is_some_and(|prev| {
                prev.ends_with([
                    '.', '!', '?', '\u{2026}', '\u{3002}', '\u{ff01}', '\u{ff1f}',
                ])
            })
            && piece.chars().next().is_some_and(char::is_lowercase);
        out.push(if continues { lowered(&made) } else { made });
    }
    out.join(" ")
}

/// `text` with its first letter lower case, unless that word is an acronym.
fn lowered(text: &str) -> String {
    let mut chars = text.chars();
    match (chars.next(), chars.clone().next()) {
        (Some(first), second)
            if first.is_uppercase() && !second.is_some_and(char::is_uppercase) =>
        {
            first.to_lowercase().chain(chars).collect()
        }
        _ => text.to_owned(),
    }
}

async fn run_worker(
    mut processor: Box<dyn Processor>,
    mut queue: mpsc::UnboundedReceiver<Job>,
    shared: Arc<Shared>,
    wake: Arc<Notify>,
    tick: watch::Sender<u64>,
    lower_joins: bool,
) {
    let mut frozen: Vec<(String, String)> = Vec::new();
    let mut epoch = 0;
    let mut over = 0;
    // The newest draft, shown as heard because a model was still loading.
    let mut unloaded: Option<(u64, String, u64)> = None;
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
                Job::Language(language) => processor.heard_language(&language),
                Job::Text(seq, text) => {
                    let text = processor.process(text).await;
                    *shared
                        .problem
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = processor.problem();
                    shared
                        .done
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push_back(Done { seq, text });
                    tick.send_modify(|n| *n += 1);
                }
            }
            continue;
        }
        let draft = shared
            .draft
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some((at, input, settled)) = draft {
            if at != epoch {
                epoch = at;
                frozen.clear();
            }
            {
                let started = Instant::now();
                let out = draft_through(processor.as_mut(), &mut frozen, &input, lower_joins).await;
                unloaded = processor
                    .took_unloaded()
                    .then(|| (at, input.clone(), settled));
                if unloaded.is_some() {
                    frozen.clear();
                }
                // One late answer is a model still loading; the second in a
                // row, a step that cannot keep up. A fast one clears it.
                if started.elapsed() > DRAFT_BUDGET {
                    over += 1;
                    shared.slow.store(over >= 2, Ordering::Relaxed);
                } else {
                    over = 0;
                    shared.slow.store(false, Ordering::Relaxed);
                }
                *shared
                    .problem
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = processor.problem();
                *shared
                    .drafted
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) =
                    Some((input, out, settled));
                shared.ran.fetch_add(1, Ordering::Relaxed);
                tick.send_modify(|n| *n += 1);
            }
            continue;
        }
        tokio::select! {
            job = queue.recv() => match job {
                Some(Job::Prepare) => processor.prepare(),
                Some(Job::Language(language)) => processor.heard_language(&language),
                Some(Job::Text(seq, text)) => {
                    let text = processor.process(text).await;
                    *shared.problem.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = processor.problem();
                    shared.done.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push_back(Done { seq, text });
                    tick.send_modify(|n| *n += 1);
                }
                None => return,
            },
            () = wake.notified() => {}
            () = processor.loaded(), if unloaded.is_some() => {
                // Run again, unless a newer draft is waiting or the caption
                // was cleared since.
                let shown = shared.drafted.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
                let again = unloaded
                    .take()
                    .filter(|(_, input, _)| shown.is_some_and(|(asked, _, _)| asked == *input));
                let mut draft = shared.draft.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if draft.is_none() {
                    *draft = again;
                }
            }
        }
    }
}

impl Steps {
    /// Run `processor` on a task of its own, for as long as this lives.
    /// `capitals` is whether the language the steps write capitalises words
    /// in a sentence (German does), so a clause is left as translated.
    pub fn spawn(processor: Box<dyn Processor>, capitals: bool) -> Self {
        let (jobs, queue) = mpsc::unbounded_channel::<Job>();
        let (tick, updates) = watch::channel(0u64);
        let shared = Arc::new(Shared::default());
        let wake = Arc::new(Notify::new());
        tokio::spawn(run_worker(
            processor,
            queue,
            Arc::clone(&shared),
            Arc::clone(&wake),
            tick,
            !capitals,
        ));
        Self {
            jobs,
            shared,
            wake,
            updates,
            buffer: String::new(),
            waiting: VecDeque::new(),
            next: 0,
            floor: 0,
            shown: Transcript::default(),
            settled: 0,
            asked: (String::new(), None),
            asked_settled: 0,
            clause_words: 0,
            clause_since: None,
            unanswered: None,
            answers_seen: 0,
            probed: None,
        }
    }

    /// Forget every word, sent or shown; answers still to come for what was
    /// sent are dropped.
    pub fn clear(&mut self) {
        self.buffer.clear();
        self.waiting.clear();
        self.floor = self.next;
        self.shown = Transcript::default();
        self.asked = (String::new(), None);
        self.clause_words = 0;
        self.clause_since = None;
        self.unanswered = None;
        self.shared
            .done
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        *self
            .shared
            .drafted
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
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
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The speech model reports `language` for the text that follows: the
    /// steps run on it, in order with the sentences already sent.
    pub fn language(&self, language: &str) {
        if self.jobs.send(Job::Language(language.to_owned())).is_err() {
            myna_core::dbg_log!("captions", "caption steps worker stopped before language");
        }
    }

    /// A session is starting: warm the models.
    pub fn prepare(&self) {
        if self.jobs.send(Job::Prepare).is_err() {
            myna_core::dbg_log!("captions", "caption steps worker stopped before prepare");
        }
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
        if self.jobs.send(Job::Text(self.next, sentence)).is_err() {
            myna_core::dbg_log!("captions", "caption steps worker stopped before text");
        }
    }

    /// The processed text now shown.
    pub fn settled(&self) -> String {
        self.shown.display(Revisions::Final).0
    }

    /// The processed text that left the start of what is shown.
    pub fn take_trimmed(&mut self) -> String {
        self.shown.take_trimmed()
    }

    /// Settle every answer that came; the text they make, as a file output
    /// should hold it.
    pub fn apply(&mut self) -> String {
        let answers: Vec<Done> = self
            .shared
            .done
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain(..)
            .collect();
        for answer in answers {
            if answer.seq <= self.floor {
                continue;
            }
            self.waiting.retain(|(seq, _)| *seq != answer.seq);
            self.shown
                .delta(&answer.seq.to_string(), &answer.text, false);
            self.settled += 1;
        }
        self.shown.take_committed()
    }

    /// What is still to come as heard: sentences waiting for their turn,
    /// the start of the next, and the draft.
    fn ahead(&mut self, heard: &Transcript) -> String {
        let (all, _) = heard.display(Revisions::Draft);
        let (committed, _) = heard.display(Revisions::Final);
        let guess = all.get(committed.len()..).unwrap_or_default().trim();
        let pending = [self.buffer.trim(), guess]
            .iter()
            .filter(|p| !p.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(" ");
        let shown = self.clauses(&pending);
        self.waiting
            .iter()
            .map(|(_, s)| s.as_str())
            .chain([shown.as_str()])
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// The part of `pending` to run the steps on: up to its last clause end,
    /// where the model rarely changes its mind, and the few words after it
    /// once no new clause has ended for a moment, so no word waits long
    /// however the model words the rest. One word that flips holds nothing
    /// back: what follows it is translated all the same.
    fn clauses(&mut self, pending: &str) -> String {
        let cut = pending
            .char_indices()
            .filter(|(_, c)| CLAUSE.contains(c))
            .map(|(i, c)| i + c.len_utf8())
            .next_back()
            .unwrap_or(0);
        let (head, _) = pending.split_at(cut);
        let words = head.split_whitespace().count();
        if words > self.clause_words || self.clause_since.is_none() {
            self.clause_since = Some(Instant::now());
        }
        self.clause_words = words;
        let waited = self.clause_since.is_some_and(|t| t.elapsed() >= TAIL_AFTER);
        if words == 0 || waited {
            pending.to_owned()
        } else {
            head.trim().to_owned()
        }
    }

    /// Ask again, as time may have passed since words were held back.
    pub fn refresh(&mut self, heard: &Transcript) {
        self.draft(heard);
    }

    /// Ask the steps to run on what is still to come, as it is now: only the
    /// newest asked-for draft is ever run. Not for a step too slow to keep up.
    pub fn draft(&mut self, heard: &Transcript) {
        // A step too slow for drafts is tried again now and then, in case it
        // was only loading.
        if self.shared.slow.load(Ordering::Relaxed)
            && self.probed.is_some_and(|t| t.elapsed() < PROBE_EVERY)
        {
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
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(|(input, _, settled)| *input == ahead && *settled == self.settled);
        if same {
            return;
        }
        // However the model words its next hypothesis, the draft is asked
        // for no more often than `DRAFT_GAP`, so the box changes at most
        // that often between commits. Words that only add to the last
        // draft wait longer, for a clause end or a few more words.
        let (last, since) = &self.asked;
        let fresh = self.asked_settled != self.settled;
        if !fresh && since.is_some_and(|t| t.elapsed() < DRAFT_GAP) {
            return;
        }
        if let Some(rest) = ahead
            .strip_prefix(last.as_str())
            .filter(|_| !last.is_empty() && !fresh)
        {
            let clause = ahead.ends_with(CLAUSE);
            let grown = rest.split_whitespace().count();
            let late = since.is_none_or(|t| t.elapsed() >= DRAFT_EVERY);
            if !(clause || grown >= DRAFT_WORDS || late) {
                return;
            }
        }
        if self.shared.slow.load(Ordering::Relaxed) {
            self.probed = Some(Instant::now());
        }
        self.asked = (ahead.clone(), Some(Instant::now()));
        self.asked_settled = self.settled;
        self.unanswered.get_or_insert_with(Instant::now);
        *self
            .shared
            .draft
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some((self.next, ahead, self.settled));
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
            .unwrap_or_else(std::sync::PoisonError::into_inner)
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
            Some((input, out, settled)) if input == ahead && settled == self.settled => out,
            made => {
                // A draft from before an answer settled still holds that
                // answer's words: the caption already shows them.
                let made = made.filter(|(_, _, settled)| *settled == self.settled);
                // Newer words are waiting for their draft, either to be asked
                // for or to be run, which takes milliseconds: the last draft
                // stays on screen and not the words as heard, unless the
                // steps are late with it.
                let late = self.unanswered.is_some_and(|t| t.elapsed() > HOLD);
                match made {
                    Some((input, out, _)) if late && ahead.starts_with(&input) => {
                        behind(&input, &out, &ahead)
                    }
                    None if late => ahead,
                    // The last draft stays until the next answers: a
                    // hypothesis that reworded it must not empty the box.
                    Some((_, out, _)) => out,
                    None => String::new(),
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
        assert_ne!(done, <[String; 0]>::default());
        assert!(done.iter().all(|s| s.chars().count() <= LONGEST));
        assert!(rest.chars().count() <= LONGEST);
        assert_eq!(
            done.join(" ").split_whitespace().count() + rest.split_whitespace().count(),
            100
        );
    }

    struct Mark(Vec<String>);

    #[async_trait::async_trait]
    impl Processor for Mark {
        async fn process(&mut self, text: String) -> String {
            self.0.push(text.clone());
            format!("[es] {text}")
        }
    }

    /// A sentence that has ended keeps the translation it first got, though
    /// the next hypothesis words it differently: only the one being said is
    /// ever rewritten.
    #[tokio::test]
    async fn an_ended_sentence_keeps_its_translation_across_hypotheses() {
        let mut mark = Mark(Vec::new());
        let mut frozen = Vec::new();
        let first = draft_through(
            &mut mark,
            &mut frozen,
            "Sentence one is here. Second goes on.",
            true,
        )
        .await;
        assert_eq!(first, "[es] Sentence one is here. [es] Second goes on.");
        let next = draft_through(
            &mut mark,
            &mut frozen,
            "Sentence one is changed here. Second goes on and on.",
            true,
        )
        .await;
        assert_eq!(
            next,
            "[es] Sentence one is here. [es] Second goes on and on."
        );
        assert_eq!(
            mark.0.len(),
            3,
            "the ended sentence was not run again: {:?}",
            mark.0
        );
    }

    struct Cap;

    #[async_trait::async_trait]
    impl Processor for Cap {
        async fn process(&mut self, text: String) -> String {
            let mut c = text.chars();
            c.next()
                .map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
        }
    }

    /// A clause translated by itself starts with a capital; one that goes
    /// on from a comma starts in lower case again, unless it begins with a
    /// name.
    #[tokio::test]
    async fn a_clause_that_continues_a_sentence_starts_in_lower_case() {
        let mut frozen = Vec::new();
        let out = draft_through(
            &mut Cap,
            &mut frozen,
            "he could arrange it, for the money would wait, and then he left. Carrie said so, Carrie went.",
            true,
        )
        .await;
        assert_eq!(
            out,
            "He could arrange it, for the money would wait, and then he left. Carrie said so, Carrie went."
        );
    }

    /// A clause kept from an earlier hypothesis is lowered the same way as
    /// one translated now.
    #[tokio::test]
    async fn a_kept_clause_that_continues_a_sentence_starts_in_lower_case() {
        let mut frozen = Vec::new();
        draft_through(&mut Cap, &mut frozen, "he came, and then he left, if", true).await;
        let out = draft_through(
            &mut Cap,
            &mut frozen,
            "he came, and then he left, if need be",
            true,
        )
        .await;
        assert_eq!(out, "He came, and then he left, if need be");
    }

    #[tokio::test]
    async fn a_language_that_capitalises_inside_a_sentence_is_left_as_translated() {
        let mut frozen = Vec::new();
        let out = draft_through(&mut Cap, &mut frozen, "he came, and then he left.", false).await;
        assert_eq!(out, "He came, And then he left.");
    }

    #[test]
    fn a_sentence_is_cut_only_past_the_longest() {
        let exact = "ab ".repeat(LONGEST / 3);
        assert_eq!(exact.chars().count(), LONGEST);
        assert_eq!(cut_at(&exact, &TERMINAL), (vec![], exact.clone()));
        let past = format!("{exact}ab");
        let (done, rest) = cut_at(&past, &TERMINAL);
        assert_eq!(done.len(), 1);
        assert_eq!(rest, "ab");
    }

    #[test]
    fn two_texts_are_alike_by_the_words_they_share() {
        assert!((alike("The cat sat", "the CAT, sat!") - 1.0).abs() < 1e-9);
        assert!((alike("a b c", "a b d") - 0.5).abs() < 1e-9);
        assert!(alike("a", "b").abs() < 1e-9);
        assert!(alike("a b", "").abs() < 1e-9);
        assert!(
            (alike("", "!!") - 1.0).abs() < 1e-9,
            "nothing against nothing"
        );
    }

    /// Once a sentence's translation is settled, the draft that was made
    /// while it waited is not shown after it: no phrase is on screen twice.
    #[tokio::test(start_paused = true)]
    async fn a_settled_sentence_is_not_followed_by_its_own_draft() {
        let mut heard = Transcript::default();
        let mut steps = Steps::spawn(Box::new(Mark(Vec::new())), false);
        heard.delta("a", " First part here.", false);
        steps.feed(&heard.take_committed(), false);
        heard.delta("a", "next words", true);
        steps.draft(&heard);
        let mut updates = steps.updates();
        while steps.shared.ran.load(Ordering::Relaxed) == 0
            || steps.shared.done.lock().unwrap().is_empty()
        {
            updates.changed().await.unwrap();
        }
        steps.apply();
        let (text, _) = steps.display(&heard);
        assert_eq!(
            text.matches("First part here").count(),
            1,
            "the sentence is shown once: {text:?}"
        );
    }

    #[test]
    fn only_a_word_that_is_not_an_acronym_loses_its_capital() {
        assert_eq!(lowered("Hello there"), "hello there");
        assert_eq!(lowered("A"), "a");
        assert_eq!(lowered("NASA says"), "NASA says");
        assert_eq!(lowered("hello"), "hello");
        assert_eq!(lowered(""), "");
    }
}
