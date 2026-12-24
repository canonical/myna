//! The disfluency tagger: a `MiniLM` word tagger on ONNX Runtime.
//!
//! It labels every whitespace-separated word KEEP, DELETE, `KEEP_STRIP_COMMA`
//! or `KEEP_CAPITALIZE`. The daemon checks what this returns (an edit only
//! drops, recases and repunctuates), so this only tags and applies the tags.
//! The model's inputs and the windowing are what its training run fixed.
//! The stutter and pause rule runs first, in English only where the text
//! is English.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Instant;

use myna_graphs::text_wire::Capability;
use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::Tensor;
use tokenizers::Tokenizer;

use crate::models::Manifest;
use crate::provider::{Model, Output, Params, Refused};
use crate::rule::{self, Lang};

const KEEP: usize = 0;
const DELETE: usize = 1;
const STRIP: usize = 2;
const CAP: usize = 3;

const STOPS: &[char] = &['.', '!', '?'];
const CLOSERS: &[char] = &['"', '\'', ')'];
/// Marks that open a sentence before its first letter: "¿puedes" is
/// capitalised at the "p".
const OPENERS: &[char] = &['¿', '¡', '«', '"', '\'', '('];

/// Up to this many words go through the model in one pass.
const SINGLE: usize = 80;
/// Longer text goes through in windows of WINDOW words every STRIDE words,
/// each word taking the logits of the window where it is most central.
const WINDOW: usize = 64;
const STRIDE: usize = 40;

type Logits = Vec<[f32; 4]>;

fn capitalised(word: &str) -> String {
    match word.char_indices().find(|(_, c)| !OPENERS.contains(c)) {
        Some((i, c)) => {
            let upper: String = c.to_uppercase().collect();
            format!(
                "{}{upper}{}",
                word.get(..i).unwrap_or_default(),
                word.get(i + c.len_utf8()..).unwrap_or_default()
            )
        }
        None => word.to_owned(),
    }
}

fn lower_start(word: &str) -> bool {
    word.chars()
        .find(|c| !OPENERS.contains(c))
        .is_some_and(char::is_lowercase)
}

fn ends_sentence(word: &str) -> bool {
    word.trim_end_matches(CLOSERS).ends_with(STOPS)
}

/// Applies `tags` to `words`.
///
/// Beyond the tags: a sentence-final mark on a deleted word moves to the
/// last kept word, and a lowercase word that now opens the text or a
/// sentence because words before it went takes a capital. A capital tag
/// counts only where a sentence opens: it is trained after deleted openers,
/// so one left mid-sentence by a delete kept below tau would read "So I
/// Just Whenever".
fn decode(words: &[&str], tags: &[usize]) -> String {
    let mut out: Vec<String> = Vec::with_capacity(words.len());
    let mut pending_stop = None;
    let (mut opening, mut deleted_while_opening) = (true, false);
    for (&word, &tag) in words.iter().zip(tags) {
        if tag == DELETE {
            if ends_sentence(word) {
                pending_stop = word.trim_end_matches(CLOSERS).chars().last();
            }
            deleted_while_opening |= opening;
            continue;
        }
        let mut word = word.to_owned();
        if tag == STRIP && word.ends_with(',') {
            word.pop();
        } else if tag == CAP && opening {
            word = capitalised(&word);
        }
        let inner_capital = word.chars().skip(1).any(char::is_uppercase);
        if opening && deleted_while_opening && lower_start(&word) && !inner_capital {
            word = capitalised(&word);
        }
        opening = ends_sentence(&word);
        deleted_while_opening = false;
        out.push(word);
    }
    if let (Some(last), Some(stop)) = (out.last_mut(), pending_stop) {
        let bare = last.trim_end_matches([',', ';', ':']);
        if !bare.ends_with(STOPS) && !bare.ends_with(CLOSERS) {
            *last = format!("{bare}{stop}");
        }
    }
    out.join(" ")
}

/// The best tag per word, except that a DELETE needs probability `tau`.
fn pick(logits: &[[f32; 4]], tau: f32) -> Vec<usize> {
    let best = |row: &[f32; 4], skip: Option<usize>| {
        row.iter()
            .enumerate()
            .filter(|&(t, _)| Some(t) != skip)
            .max_by(|(_, a), (_, b)| a.total_cmp(b))
            .map_or(KEEP, |(t, _)| t)
    };
    logits
        .iter()
        .map(|row| {
            let max = row.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let sum: f32 = row.iter().map(|l| (l - max).exp()).sum();
            let delete = (row[DELETE] - max).exp() / sum;
            match best(row, None) {
                DELETE if delete < tau => best(row, Some(DELETE)),
                tag => tag,
            }
        })
        .collect()
}

/// Every phrase of the English command tables, the groups that are off
/// included.
fn commands() -> &'static [Vec<String>] {
    static PHRASES: OnceLock<Vec<Vec<String>>> = OnceLock::new();
    PHRASES.get_or_init(|| {
        let source = include_str!("../data/builtin/punctuation/commands/en.conf");
        let table = crate::commands::table::parse(source).unwrap_or_else(|e| {
            unreachable!("the shipped English table does not parse: {}", e.message)
        });
        let said = table.groups.iter().flat_map(|g| g.entries.iter());
        said.map(|entry| entry.said.clone()).collect()
    })
}

fn bare(word: &str) -> String {
    word.trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase()
}

/// How many words the spoken command starting at `words[at]` takes.
fn command_len(words: &[&str], at: usize) -> Option<usize> {
    let rest = words.get(at..)?;
    commands()
        .iter()
        .filter(|said| {
            rest.len() >= said.len() && rest.iter().zip(*said).all(|(w, s)| bare(w) == *s)
        })
        .map(Vec::len)
        .max()
}

/// A word of a spoken command is never a repair or a filler.
fn keep_commands(words: &[&str], tags: &mut [usize]) {
    let mut at = 0;
    while at < words.len() {
        match command_len(words, at) {
            Some(len) => {
                for tag in tags.iter_mut().skip(at).take(len) {
                    if *tag == DELETE {
                        *tag = KEEP;
                    }
                }
                at += len;
            }
            None => at += 1,
        }
    }
}

const FILLERS: &[&str] = &[
    "um",
    "uh",
    "er",
    "erm",
    "ah",
    "hmm",
    "mm",
    "hm",
    "eh",
    "like",
    "you",
    "know",
    "basically",
    "literally",
];
/// The words a speaker takes something back with.
const CUES: &[&str] = &[
    "no",
    "sorry",
    "wait",
    "actually",
    "correction",
    "rather",
    "mean",
    "oh",
    "scratch",
    "strike",
    "delete",
    "cancel",
    "oops",
    "whoops",
    "pardon",
    "make",
];
/// The cues that are no other part of speech: "nine no, eight" is a cue
/// even when the pause before it was lost, "glad to wait, if" is not.
const INTERJECTIONS: &[&str] = &[
    "no",
    "sorry",
    "oops",
    "whoops",
    "pardon",
    "oh",
    "correction",
];
/// How far after a deleted run its words are looked for again.
const ECHO: usize = 4;

/// A run of deleted words stands only when it is a filler, takes something
/// back with a cue word, or is said again just after it. The model reads
/// "I think, honestly, we should go" as a repair: nothing in the words says
/// a speaker took anything back, so what was said stays.
///
/// A cue word takes something back only at a pause: "five, no wait, six" and
/// "Leeds, I mean York", not "glad to wait, if necessary" or "No wait times". And a phrase said again after a comma
/// is a repeat on purpose ("come on, come on", "I wish, I really wish")
/// unless it is all function words; a restart changes its words
/// ("we should, we could go"). Text with no punctuation at all, which a
/// model that marks nothing writes, is judged on the words alone.
fn keep_unevidenced(words: &[&str], tags: &mut [usize]) {
    let punctuated = words.iter().any(|w| pause(w));
    let mut at = 0;
    while at < words.len() {
        if tags.get(at) != Some(&DELETE) {
            at += 1;
            continue;
        }
        let end = (at..words.len())
            .find(|&i| tags.get(i) != Some(&DELETE))
            .unwrap_or(words.len());
        let raw = words.get(at..end).unwrap_or_default();
        let run: Vec<String> = raw.iter().map(|w| bare(w)).collect();
        let after: Vec<String> = words
            .get(end..)
            .unwrap_or_default()
            .iter()
            .take(ECHO)
            .map(|w| bare(w))
            .collect();
        let starts_after_pause = at > 0 && words.get(at - 1).is_some_and(|w| pause(w));
        let ends_with_pause = raw.last().is_some_and(|w| pause(w));
        let cue = run.iter().enumerate().any(|(i, w)| {
            CUES.contains(&w.as_str())
                && (!punctuated
                    || starts_after_pause
                    || raw.iter().take(i).any(|w| pause(w))
                    || ends_with_pause && (at == 0 || INTERJECTIONS.contains(&w.as_str())))
        });
        let said_again = run.iter().any(|w| !w.is_empty() && after.contains(w));
        let on_purpose = punctuated
            && raw.last().is_some_and(|w| pause(w))
            && !run.iter().all(|w| rule::is_function_word(w))
            && in_order(&run, &after);
        let evidence = run
            .iter()
            .all(|w| FILLERS.contains(&w.as_str()) || w.is_empty())
            || cue
            || said_again && !on_purpose;
        if !evidence {
            for tag in tags.iter_mut().take(end).skip(at) {
                *tag = KEEP;
            }
        }
        at = end;
    }
}

/// Whether `word` ends in a pause or a stop.
fn pause(word: &str) -> bool {
    word.ends_with([',', '.', '?', '!', ';', ':'])
}

/// Whether every word of `run` is in `after`, in that order.
fn in_order(run: &[String], after: &[String]) -> bool {
    let mut rest = after.iter();
    run.iter()
        .filter(|w| !w.is_empty())
        .all(|w| rest.any(|a| a == w))
}

/// The tags of `words`, asking `logits` for one window at a time.
fn tag(
    words: &[&str],
    tau: f32,
    mut logits: impl FnMut(&[&str]) -> Result<Logits, Refused>,
) -> Result<Vec<usize>, Refused> {
    if words.len() <= SINGLE {
        return Ok(pick(&logits(words)?, tau));
    }
    let mut best = vec![([0.0; 4], f32::NEG_INFINITY); words.len()];
    let mut start = 0;
    loop {
        let end = words.len().min(start + WINDOW);
        #[expect(
            clippy::as_conversions,
            clippy::cast_precision_loss,
            reason = "word index to f32 for window centrality"
        )]
        let middle = (start + end - 1) as f32 / 2.0;
        let window = words.get(start..end).unwrap_or_default();
        for (k, row) in logits(window)?.into_iter().enumerate() {
            #[expect(
                clippy::as_conversions,
                clippy::cast_precision_loss,
                reason = "word index to f32 for window centrality"
            )]
            let centrality = -((start + k) as f32 - middle).abs();
            if let Some(slot) = best.get_mut(start + k) {
                if centrality > slot.1 {
                    *slot = (row, centrality);
                }
            }
        }
        if end == words.len() {
            break;
        }
        start += STRIDE;
    }
    let rows: Logits = best.into_iter().map(|(row, _)| row).collect();
    Ok(pick(&rows, tau))
}

fn edit(
    text: &str,
    tau: f32,
    logits: impl FnMut(&[&str]) -> Result<Logits, Refused>,
) -> Result<String, Refused> {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.is_empty() {
        return Ok(text.to_owned());
    }
    let mut tags = tag(&words, tau, logits)?;
    keep_unevidenced(&words, &mut tags);
    keep_commands(&words, &mut tags);
    Ok(decode(&words, &tags))
}

fn refused(what: &str, e: impl std::fmt::Display) -> Refused {
    myna_core::info_log!("text", "tagger: {what}: {e}");
    Refused(format!("{what} failed"))
}

fn configuring<T>(e: ort::Error<T>) -> Refused {
    refused("configuring the tagger", e)
}

/// One ONNX Runtime per process, from `ORT_DYLIB_PATH` or the library path.
fn environment() -> Result<&'static Environment, Refused> {
    static ENVIRONMENT: OnceLock<Result<Environment, String>> = OnceLock::new();
    let built = ENVIRONMENT.get_or_init(|| {
        let path = std::env::var("ORT_DYLIB_PATH").unwrap_or_else(|_| "libonnxruntime.so".into());
        let builder = ort::init_from(&path).map_err(|e| e.to_string())?;
        let builder = builder.with_name("myna-text").with_telemetry(false);
        builder.build().map_err(|e| e.to_string())
    });
    built
        .as_ref()
        .map_err(|e| refused("loading ONNX Runtime", e))
}

struct Loaded {
    session: Session,
    tokenizer: Tokenizer,
}

impl Loaded {
    fn load(dir: &Path) -> Result<Self, Refused> {
        let mut builder = Session::builder(environment()?)
            .map_err(configuring)?
            .with_optimization_level(GraphOptimizationLevel::All)
            .map_err(configuring)?
            // One thread each: ORT's own sizing pins threads and is slower.
            .with_intra_threads(1)
            .map_err(configuring)?
            .with_inter_threads(1)
            .map_err(configuring)?;
        let session = builder
            .commit_from_file(dir.join("tagger.onnx"))
            .map_err(|e| refused("loading the tagger", e))?;
        // One sentence at a time: a rayon pool only probes the cgroup's CPU
        // quota, which the snap's confinement denies.
        tokenizers::utils::parallelism::set_parallelism(false);
        let tokenizer = Tokenizer::from_file(dir.join("tokenizer.json"))
            .map_err(|e| refused("loading the tokenizer", e))?;
        Ok(Self { session, tokenizer })
    }

    /// Per-word logits, read at each word's first sub-word.
    fn logits(&mut self, words: &[&str]) -> Result<Logits, Refused> {
        let encoding = self
            .tokenizer
            .encode(words.to_vec(), true)
            .map_err(|e| refused("tokenizing", e))?;
        let ids: Vec<i64> = encoding.get_ids().iter().map(|&id| id.into()).collect();
        let shape = [1, ids.len()];
        let mask = Tensor::from_array((shape, vec![1i64; ids.len()]));
        let ids = Tensor::from_array((shape, ids));
        let (ids, mask) = ids
            .and_then(|i| Ok((i, mask?)))
            .map_err(|e| refused("tensors", e))?;
        let outputs = self
            .session
            .run(ort::inputs!["input_ids" => ids, "attention_mask" => mask])
            .map_err(|e| refused("tagging", e))?;
        let (_, first_output) = outputs
            .iter()
            .next()
            .ok_or_else(|| Refused("tagger returned no outputs".into()))?;
        let (_, out) = first_output
            .try_extract_tensor::<f32>()
            .map_err(|e| refused("reading the tags", e))?;
        let mut logits = vec![[0.0; 4]; words.len()];
        let mut seen = vec![false; words.len()];
        for (position, word) in encoding.get_word_ids().iter().enumerate() {
            let Some(word) = word.map(|w| usize::try_from(w).unwrap_or(usize::MAX)) else {
                continue;
            };
            let row = out.get(position * 4..position * 4 + 4);
            if let (Some(row), Some(flag), Some(dst)) =
                (row, seen.get_mut(word), logits.get_mut(word))
            {
                if !*flag {
                    *flag = true;
                    dst.copy_from_slice(row);
                }
            }
        }
        Ok(logits)
    }
}

pub struct Tagger {
    capability: Capability,
    dir: PathBuf,
    tau: f32,
    /// What the manifest calls it, for the settings that choose between models.
    title: Option<String>,
    /// Loaded on the first warm or run.
    loaded: Option<Loaded>,
}

impl std::fmt::Debug for Tagger {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tagger").finish_non_exhaustive()
    }
}

pub fn build(dir: &Path, manifest: Manifest) -> Result<Box<dyn Model>, String> {
    for file in ["tagger.onnx", "tokenizer.json"] {
        if !dir.join(file).is_file() {
            return Err(format!("no {file}"));
        }
    }
    let tau = manifest
        .rest
        .get("tau")
        .and_then(serde_json::Value::as_f64)
        .ok_or("no tau")?;
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        reason = "JSON f64 threshold to ONNX f32"
    )]
    let tau = tau as f32;
    Ok(Box::new(Tagger {
        title: Some(manifest.capability.label.clone())
            .filter(|label| !label.is_empty())
            .or_else(|| {
                let summary = manifest.rest.get("summary");
                summary
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            }),
        capability: manifest.capability,
        dir: dir.to_owned(),
        tau,
        loaded: None,
    }))
}

/// What the user asked to scratch, after the model: the `remove` setting. A
/// table that does not read is refused, never half applied.
fn remove_asked(text: String, params: &Params) -> Result<String, Refused> {
    let Some(table) = params.get("remove").filter(|t| !t.trim().is_empty()) else {
        return Ok(text);
    };
    let removals = crate::removals::parse(table).map_err(|err| {
        myna_core::info_log!("text", "invalid remove table: {err}");
        Refused("invalid setting".into())
    })?;
    Ok(crate::removals::apply(&removals, &text))
}

/// `text` with `f` run on each of its lines: both the rule and the model
/// rejoin words with spaces, and a line break an earlier step wrote must
/// stay.
fn by_line(text: &str, f: impl FnMut(&str) -> Result<String, Refused>) -> Result<String, Refused> {
    let lines: Result<Vec<_>, _> = text.split('\n').map(f).collect();
    Ok(lines?.join("\n"))
}

impl Tagger {
    /// The rule's stutters and pauses go first, then what the model tags.
    fn edit(&mut self, text: &str, params: &Params) -> Result<String, Refused> {
        let lang = Lang::of(params.get("language").map(String::as_str));
        let loaded = match &mut self.loaded {
            Some(loaded) => loaded,
            empty => empty.insert(Loaded::load(&self.dir)?),
        };
        let tau = params
            .get("tau")
            .and_then(|tau| tau.parse::<f32>().ok())
            .filter(|tau| (0.0..=1.0).contains(tau))
            .unwrap_or(self.tau);
        let edited = by_line(text, |line| {
            let line = rule::clean(line, lang);
            edit(&line, tau, |words| loaded.logits(words))
        })?;
        remove_asked(edited, params)
    }
}

impl Model for Tagger {
    fn capability(&self) -> Capability {
        self.capability.clone()
    }

    fn title(&self) -> Option<String> {
        self.title.clone()
    }

    fn warm(&mut self, params: &Params, _: Instant) -> Result<(), Refused> {
        self.edit("Um, hello there.", params).map(drop)
    }

    fn run(&mut self, text: &str, params: &Params, _: Instant) -> Result<Output, Refused> {
        self.edit(text, params).map(Output::text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(text: &str) -> Vec<&str> {
        text.split_whitespace().collect()
    }

    fn tags_of(deleted: &[usize], len: usize) -> Vec<usize> {
        (0..len)
            .map(|i| if deleted.contains(&i) { DELETE } else { KEEP })
            .collect()
    }

    #[test]
    fn a_word_of_a_spoken_command_is_not_deleted() {
        let said = split("Hello, open quote, hi, new line, thanks.");
        let mut tags = tags_of(&[1, 2, 4], said.len());
        keep_commands(&said, &mut tags);
        assert_eq!(tags, tags_of(&[], said.len()));
        let said = split("a open quoted line");
        let mut tags = tags_of(&[2], said.len());
        keep_commands(&said, &mut tags);
        assert_eq!(tags, tags_of(&[2], said.len()));
    }

    #[test]
    fn a_deleted_run_with_nothing_taking_it_back_stays() {
        for said in [
            "I think, banana, we should go.",
            "I think, period, we should go.",
            "I think, honestly, we should go.",
        ] {
            let said = split(said);
            let mut tags = tags_of(&[0, 1], said.len());
            keep_unevidenced(&said, &mut tags);
            assert_eq!(tags, tags_of(&[], said.len()), "{said:?}");
        }
    }

    #[test]
    fn a_filler_a_cue_or_a_restart_is_deleted() {
        let said = split("We should, uh, ship it.");
        let mut tags = tags_of(&[2], said.len());
        keep_unevidenced(&said, &mut tags);
        assert_eq!(tags, tags_of(&[2], said.len()));
        let said = split("at eight, no, nine");
        let mut tags = tags_of(&[1, 2], said.len());
        keep_unevidenced(&said, &mut tags);
        assert_eq!(tags, tags_of(&[1, 2], said.len()));
        let said = split("We should, we could go");
        let mut tags = tags_of(&[0, 1], said.len());
        keep_unevidenced(&said, &mut tags);
        assert_eq!(tags, tags_of(&[0, 1], said.len()));
    }

    #[test]
    fn a_cue_word_used_as_a_word_is_not_a_cue() {
        for (said, run) in [
            ("I would be glad to wait, if necessary.", vec![5, 6]),
            ("She will be happy to wait, if you prefer.", vec![5, 6]),
            ("No wait times were reported.", vec![0, 1]),
            ("Please wait, the page is loading.", vec![1]),
        ] {
            let said = split(said);
            let mut tags = tags_of(&run, said.len());
            keep_unevidenced(&said, &mut tags);
            assert_eq!(tags, tags_of(&[], said.len()), "{said:?}");
        }
    }

    #[test]
    fn a_cue_after_a_pause_still_takes_it_back() {
        for (said, run) in [
            ("We need five, no wait, six chairs.", vec![2, 3, 4]),
            ("She lives in Leeds, I mean York.", vec![4, 5]),
            ("I will be there at six, make that seven.", vec![5, 6, 7]),
            ("Send it to Mark, I mean, to Maria.", vec![2, 3, 4, 5]),
            ("I like it, no, I love it.", vec![0, 1, 2, 3]),
            ("We had nine no, eight guests.", vec![2, 3]),
        ] {
            let said = split(said);
            let mut tags = tags_of(&run, said.len());
            keep_unevidenced(&said, &mut tags);
            assert_eq!(tags, tags_of(&run, said.len()), "{said:?}");
        }
    }

    #[test]
    fn text_with_no_punctuation_is_judged_on_its_words() {
        let said = split("we need five no wait six chairs");
        let mut tags = tags_of(&[2, 3, 4], said.len());
        keep_unevidenced(&said, &mut tags);
        assert_eq!(tags, tags_of(&[2, 3, 4], said.len()));
    }

    #[test]
    fn a_phrase_said_again_after_a_comma_is_said_on_purpose() {
        for (said, run) in [
            ("Come on, come on, we are late.", vec![0, 1]),
            ("I wish, I really wish, you would stay.", vec![0, 1]),
            ("She ran, and ran, and ran.", vec![1]),
        ] {
            let said = split(said);
            let mut tags = tags_of(&run, said.len());
            keep_unevidenced(&said, &mut tags);
            assert_eq!(tags, tags_of(&[], said.len()), "{said:?}");
        }
    }

    #[test]
    fn a_function_word_repeat_or_a_changed_restart_is_still_deleted() {
        for (said, run) in [
            ("I, I think so.", vec![0]),
            ("in the, in the house", vec![0, 1]),
            ("We should, we could go.", vec![0, 1]),
            ("Can you, could you would you close it?", vec![0, 1]),
        ] {
            let said = split(said);
            let mut tags = tags_of(&run, said.len());
            keep_unevidenced(&said, &mut tags);
            assert_eq!(tags, tags_of(&run, said.len()), "{said:?}");
        }
    }

    #[test]
    fn decode_applies_each_tag() {
        let words = ["um,", "so,", "we", "go", "home,", "bob"];
        let tags = [DELETE, CAP, KEEP, KEEP, STRIP, KEEP];
        assert_eq!(decode(&words, &tags), "So, we go home bob");
        assert_eq!(decode(&["a"], &[CAP]), "A");
        assert_eq!(decode(&["a,"], &[KEEP]), "a,");
        assert_eq!(decode(&[], &[]), "");
    }

    #[test]
    fn a_deleted_sentence_end_moves_to_the_last_kept_word() {
        assert_eq!(
            decode(&["we", "go", "uh."], &[KEEP, KEEP, DELETE]),
            "we go."
        );
        assert_eq!(
            decode(&["we", "go,", "uh!"], &[KEEP, KEEP, DELETE]),
            "we go!"
        );
        let ended = ["\"we", "go.\"", "uh."];
        assert_eq!(decode(&ended, &[KEEP, KEEP, DELETE]), "\"we go.\"");
    }

    #[test]
    fn what_now_opens_a_sentence_is_capitalised_and_only_that() {
        assert_eq!(
            decode(&["um", "we", "go."], &[DELETE, KEEP, KEEP]),
            "We go."
        );
        let tags = [KEEP, DELETE, KEEP, KEEP];
        assert_eq!(decode(&["Hi.", "uh", "we", "go."], &tags), "Hi. We go.");
        let iphone = ["um", "iPhone", "ok."];
        assert_eq!(decode(&iphone, &[DELETE, KEEP, KEEP]), "iPhone ok.");
        assert_eq!(
            decode(&["we", "uh", "go."], &[KEEP, DELETE, KEEP]),
            "we go."
        );
        let restart = ["So", "I", "just", "whenever", "you", "ask."];
        let tags = [KEEP, KEEP, CAP, CAP, KEEP, KEEP];
        assert_eq!(decode(&restart, &tags), "So I just whenever you ask.");
    }

    #[test]
    fn a_capital_goes_after_an_opening_mark() {
        let tags = [DELETE, KEEP, KEEP];
        assert_eq!(
            decode(&["um", "¿puedes", "venir?"], &tags),
            "¿Puedes venir?"
        );
        assert_eq!(decode(&["eh,", "«bonjour»", "a."], &tags), "«Bonjour» a.");
        assert_eq!(decode(&["um", "¿", "venir?"], &tags), "¿ venir?");
    }

    #[test]
    fn a_delete_needs_tau_or_falls_back_to_the_next_best() {
        let logits = [
            [0.0, 2.0, 1.0, 0.0],
            [0.0, 9.0, 0.0, 0.0],
            [5.0, 0.0, 0.0, 0.0],
        ];
        assert_eq!(pick(&logits, 0.0), [DELETE, DELETE, KEEP]);
        assert_eq!(pick(&logits, 0.9), [STRIP, DELETE, KEEP]);
    }

    /// Words `w0`, `w1`...: each is tagged as `plan` says, and every window
    /// asked for is recorded as (first word, length).
    fn fake<'a>(
        plan: impl Fn(usize, usize) -> usize + 'a,
        windows: &'a mut Vec<(usize, usize)>,
    ) -> impl FnMut(&[&str]) -> Result<Logits, Refused> + 'a {
        move |words| {
            let number = |w: &str| w.get(1..).unwrap().parse::<usize>().unwrap();
            let first = number(words[0]);
            windows.push((first, words.len()));
            Ok(words
                .iter()
                .map(|w| {
                    let mut row = [0.0; 4];
                    row[plan(number(w), first)] = 9.0;
                    row
                })
                .collect())
        }
    }

    fn words(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("w{i}")).collect()
    }

    #[test]
    fn up_to_eighty_words_go_in_one_pass_and_more_in_windows_covering_every_word() {
        let deleted = [0, 63, 64, 199];
        let plan = |w: usize, _| if deleted.contains(&w) { DELETE } else { KEEP };
        for (n, passes) in [(SINGLE, 1), (SINGLE + 1, 2), (200, 5)] {
            let (owned, mut windows) = (words(n), Vec::new());
            let words: Vec<&str> = owned.iter().map(String::as_str).collect();
            let tags = tag(&words, 0.9, fake(plan, &mut windows)).unwrap();
            let expected: Vec<usize> = (0..n).map(|w| plan(w, 0)).collect();
            assert_eq!(tags, expected);
            assert_eq!(windows.len(), passes, "{n} words");
            let widest = if n <= SINGLE { n } else { WINDOW };
            assert!(windows.iter().all(|&(_, len)| len <= widest));
        }
    }

    #[test]
    fn each_word_takes_the_tag_of_the_window_that_sees_it_most_centrally() {
        // Word 60 is 28.5 from the middle of window 0, 11.5 from window 40's.
        let plan = |w: usize, first: usize| match (w, first) {
            (60, first) if first >= 40 => DELETE,
            _ => KEEP,
        };
        let (owned, mut windows) = (words(200), Vec::new());
        let words: Vec<&str> = owned.iter().map(String::as_str).collect();
        let tags = tag(&words, 0.5, fake(plan, &mut windows)).unwrap();
        assert_eq!(tags[60], DELETE);
    }

    #[test]
    fn edit_rejoins_on_single_spaces_and_leaves_blank_text_alone() {
        let plan = |w: usize, _| if w == 0 { DELETE } else { KEEP };
        let mut windows = Vec::new();
        assert_eq!(
            edit("w0   w1\tw0 w2", 0.9, fake(plan, &mut windows)).unwrap(),
            "W1 w0 w2"
        );
        assert_eq!(edit("  ", 0.9, fake(plan, &mut windows)).unwrap(), "  ");
    }

    #[test]
    fn line_breaks_survive_editing_each_line() {
        let drop_x = |line: &str| Ok(line.replace('x', ""));
        assert_eq!(by_line("ax\n\nxb\n", drop_x).unwrap(), "a\n\nb\n");
    }

    #[test]
    fn what_the_user_asked_to_scratch_goes_after_the_model_and_a_bad_table_is_refused() {
        let with = |table: &str| Params::from([("remove".to_owned(), table.to_owned())]);
        let said = "That works. Yeah.".to_owned();
        assert_eq!(remove_asked(said.clone(), &Params::new()), Ok(said.clone()));
        assert_eq!(remove_asked(said.clone(), &with("")), Ok(said.clone()));
        assert_eq!(
            remove_asked(said.clone(), &with("Yeah. = end")),
            Ok("That works.".into())
        );
        assert_eq!(
            remove_asked(said, &with("(x = anywhere\ttrue")),
            Err(Refused("invalid setting".into()))
        );
    }
}
