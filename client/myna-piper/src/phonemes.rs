//! Text to the phoneme ids a voice was trained on, as Piper makes them.
//!
//! Piper asks a patched espeak-ng library which punctuation ended each
//! clause. The distribution's espeak-ng cannot say, so the text is cut at
//! its punctuation here and each clause phonemized on its own.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use unicode_normalization::UnicodeNormalization;

const BOS: &str = "^";
const EOS: &str = "$";
const PAD: &str = "_";

/// A stretch of text up to the punctuation that ends it.
#[derive(Debug, PartialEq, Eq)]
pub struct Clause<'a> {
    pub text: &'a str,
    pub mark: Option<char>,
}

/// `text` as sentences of clauses. A mark counts only before a space or the
/// end, so `3.5` and `10:30` stay whole; a line break ends a sentence.
pub fn sentences(text: &str) -> Vec<Vec<Clause<'_>>> {
    let mut sentences = Vec::new();
    for line in text.lines() {
        let mut sentence = Vec::new();
        let mut rest = line;
        while !rest.is_empty() {
            let (clause, after) = cut(rest);
            rest = after;
            if clause.text.chars().any(char::is_alphanumeric) {
                sentence.push(clause);
            }
            if matches!(clause_end(&sentence), Some('.' | '!' | '?')) {
                sentences.push(std::mem::take(&mut sentence));
            }
        }
        if !sentence.is_empty() {
            sentences.push(sentence);
        }
    }
    sentences
}

fn clause_end(sentence: &[Clause<'_>]) -> Option<char> {
    sentence.last().and_then(|clause| clause.mark)
}

fn is_mark(c: char) -> bool {
    matches!(c, '.' | '!' | '?' | ';' | ':' | ',' | '…')
}

/// The first clause of `text`, and what follows it.
fn cut(text: &str) -> (Clause<'_>, &str) {
    for (at, mark) in text.char_indices().filter(|&(_, c)| is_mark(c)) {
        let (before, from) = text.split_at(at);
        let after = from
            .trim_start_matches(is_mark)
            .trim_start_matches(['"', '\'', ')', ']', '»', '”', '’']);
        if after.chars().next().is_none_or(char::is_whitespace) {
            let mark = if mark == '…' { '.' } else { mark };
            let clause = Clause {
                text: before.trim(),
                mark: Some(mark),
            };
            return (clause, after);
        }
    }
    let clause = Clause {
        text: text.trim(),
        mark: None,
    };
    (clause, "")
}

/// What turns a clause into IPA.
pub trait Phonemize: Send + Sync {
    fn ipa(&self, voice: &str, clause: &str) -> io::Result<String>;
}

/// The `espeak-ng` program.
#[derive(Debug)]
pub struct Espeak(pub PathBuf);

impl Phonemize for Espeak {
    fn ipa(&self, voice: &str, clause: &str) -> io::Result<String> {
        let mut child = Command::new(&self.0)
            .args(["-q", "-b", "1", "--ipa", "--stdin", "-v", voice])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            // espeak-ng 1.51 misreads the last word without a line break.
            stdin.write_all(clause.as_bytes())?;
            stdin.write_all(b"\n")?;
        }
        let output = child.wait_with_output()?;
        if !output.status.success() {
            return Err(io::Error::other(format!("espeak-ng: {}", output.status)));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

/// The phonemes of one sentence: one per code point, decomposed, with the
/// voice's vowel clusters joined.
pub fn phonemes(
    phonemizer: &dyn Phonemize,
    voice: &str,
    sentence: &[Clause<'_>],
    clusters: &[Vec<String>],
) -> io::Result<Vec<String>> {
    let mut said = String::new();
    for clause in sentence {
        if !said.is_empty() && !said.ends_with(' ') {
            said.push(' ');
        }
        let ipa = phonemizer.ipa(voice, clause.text)?;
        let ipa = without_flags(&ipa);
        said.push_str(&ipa.split_whitespace().collect::<Vec<_>>().join(" "));
        if let Some(mark) = clause.mark {
            said.push(mark);
            if matches!(mark, ',' | ':' | ';') {
                said.push(' ');
            }
        }
    }
    let said: Vec<String> = said.trim_end().nfd().map(String::from).collect();
    Ok(joined(said, clusters))
}

/// Without the `(en)` espeak-ng puts around words of another language.
fn without_flags(ipa: &str) -> String {
    let mut inside = false;
    ipa.chars()
        .filter(|&c| {
            let flag = inside || c == '(';
            inside = flag && c != ')';
            !flag
        })
        .collect()
}

/// `phonemes` with each of the voice's vowel clusters as one, longest first.
fn joined(phonemes: Vec<String>, clusters: &[Vec<String>]) -> Vec<String> {
    let longest = clusters.iter().map(Vec::len).max().unwrap_or(0);
    let mut out = Vec::new();
    let mut rest = phonemes.as_slice();
    while let Some(first) = rest.first() {
        let taken = (2..=longest.min(rest.len()))
            .rev()
            .find(|&n| clusters.iter().any(|c| Some(c.as_slice()) == rest.get(..n)));
        let n = taken.unwrap_or(1);
        out.push(match rest.get(..n) {
            Some(parts) if n > 1 => parts.concat(),
            _ => first.clone(),
        });
        rest = rest.get(n..).unwrap_or_default();
    }
    out
}

/// `phonemes` as the voice's ids, padded between, as it was trained. One
/// the voice does not know is left out.
pub fn ids(phonemes: &[String], map: &BTreeMap<String, Vec<i64>>) -> Vec<i64> {
    let of = |symbol: &str| map.get(symbol).map(Vec::as_slice).unwrap_or_default();
    let mut ids = [of(BOS), of(PAD)].concat();
    for phoneme in phonemes.iter().filter_map(|p| map.get(p)) {
        ids.extend_from_slice(phoneme);
        ids.extend_from_slice(of(PAD));
    }
    ids.extend_from_slice(of(EOS));
    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clause(text: &str, mark: Option<char>) -> Clause<'_> {
        Clause { text, mark }
    }

    #[test]
    fn text_is_cut_at_its_punctuation() {
        assert_eq!(
            sentences("Hi, you. Pi is 3.5 at 10:30!\nOk"),
            [
                vec![clause("Hi", Some(',')), clause("you", Some('.'))],
                vec![clause("Pi is 3.5 at 10:30", Some('!'))],
                vec![clause("Ok", None)],
            ]
        );
        assert_eq!(
            sentences("¿Qué tal?... Bien…"),
            [
                vec![clause("¿Qué tal", Some('?'))],
                vec![clause("Bien", Some('.'))]
            ]
        );
        assert_eq!(
            sentences("one:\ntwo"),
            [vec![clause("one", Some(':'))], vec![clause("two", None)]]
        );
        assert!(sentences(" ... \n ").is_empty(), "nothing to say");
    }

    /// Answers each clause with itself, with a language switch flag and a
    /// line break as espeak-ng writes them.
    struct Echo;

    impl Phonemize for Echo {
        fn ipa(&self, voice: &str, clause: &str) -> io::Result<String> {
            Ok(format!("(en){clause}({voice})\n"))
        }
    }

    /// espeak-ng 1.51, the one the snap ships, misreads the last word of a
    /// stdin that does not end in a line break: "today" came out as
    /// "toader". This stand-in does the same.
    #[test]
    fn espeak_is_given_a_line_break_after_the_clause() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("myna-piper-espeak-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let program = dir.join("espeak-ng");
        std::fs::write(
            &program,
            "#!/bin/sh\nread -r line && echo ok || echo misread\n",
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let said = Espeak(program).ipa("en-us", "see me today").unwrap();
        assert_eq!(
            said.trim(),
            "ok",
            "the last word needs a line break after it"
        );
    }

    #[test]
    fn phonemes_are_decomposed_marked_and_clustered() {
        let sentence = [clause("aɪ ç", Some(',')), clause("b", Some('?'))];
        let clusters = [vec!["a".to_owned(), "ɪ".to_owned()]];
        let made = phonemes(&Echo, "es", &sentence, &clusters).unwrap();
        assert_eq!(made, ["aɪ", " ", "c", "\u{327}", ",", " ", "b", "?"]);
    }

    #[test]
    fn ids_are_padded_and_unknown_phonemes_dropped() {
        let map: BTreeMap<String, Vec<i64>> = [("_", 0), ("^", 1), ("$", 2), ("a", 14)]
            .map(|(k, v)| (k.to_owned(), vec![v]))
            .into();
        let phonemes = ["a".to_owned(), "§".to_owned(), "a".to_owned()];
        assert_eq!(ids(&phonemes, &map), [1, 0, 14, 0, 14, 0, 2]);
    }
}
