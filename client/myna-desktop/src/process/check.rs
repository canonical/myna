//! What a model's answer must satisfy to be typed in place of its input,
//! decided by the step's class, never by the model.

use myna_core::text::Class;

/// The longest run of words an edit may drop at once.
const LONGEST_DROP: usize = 6;

/// Why an answer was not used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejected {
    Empty,
    /// An edit wrote a word that was not said, or reordered them.
    NewWord,
    DroppedNegation,
    LongDrop,
    TooManyDropped,
    /// A translation or conversion of an implausible length.
    OddLength,
}

/// Whether `answer` may replace `input` for a step of `class`.
pub fn verdict(class: Class, input: &str, answer: &str) -> Result<(), Rejected> {
    if answer.trim().is_empty() {
        return Err(Rejected::Empty);
    }
    match class {
        Class::Edit => conservative_edit(input, answer),
        Class::Translate | Class::Transcode => plausible_length(input, answer),
    }
}

/// Ideographs and kana, written without spaces: each is a word of its own.
fn is_unspaced(c: char) -> bool {
    matches!(c,
        '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}'
        | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{2fa1f}')
}

/// The words of `text`, lowercased, without punctuation; an apostrophe
/// inside a word stays, so "shouldn't" is not "should".
fn words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut flush = |word: &mut String| {
        let kept = word.trim_matches('\'');
        if !kept.is_empty() {
            out.push(kept.to_owned());
        }
        word.clear();
    };
    for c in text.chars().map(|c| if c == '\u{2019}' { '\'' } else { c }) {
        if is_unspaced(c) {
            flush(&mut word);
            word.push(c);
            flush(&mut word);
        } else if c.is_alphanumeric() || c == '\'' {
            word.extend(c.to_lowercase());
        } else if c.is_whitespace() {
            flush(&mut word);
        }
    }
    flush(&mut word);
    out
}

fn droppable(run: &[String]) -> Result<(), Rejected> {
    match run {
        [w] if matches!(w.as_str(), "not" | "never" | "cannot") || w.ends_with("n't") => {
            Err(Rejected::DroppedNegation)
        }
        _ if run.len() > LONGEST_DROP => Err(Rejected::LongDrop),
        _ => Ok(()),
    }
}

/// An edit only drops, recases and repunctuates: its words are the input's
/// in order, at most half of them (two always allowed) dropped, no more than
/// six in a row, and never a lone negation.
fn conservative_edit(input: &str, answer: &str) -> Result<(), Rejected> {
    let (heard, kept) = (words(input), words(answer));
    if kept.is_empty() {
        return Err(Rejected::Empty);
    }
    let n = heard.len();
    // fewest[i][j]: the fewest words dropped keeping kept[..j] with heard[i - 1]
    // the last used.
    let mut fewest = vec![vec![None::<usize>; kept.len() + 1]; n + 1];
    fewest[0][0] = Some(0);
    let mut why = Rejected::NewWord;
    let note = |w: Rejected, why: &mut Rejected| {
        if *why == Rejected::NewWord {
            *why = w;
        }
    };
    for j in 0..kept.len() {
        for i in 0..=n {
            let Some(so_far) = fewest[i][j] else { continue };
            // One past the longest drop, so a run just too long is named.
            for next in (i..n)
                .take(LONGEST_DROP + 2)
                .filter(|&k| heard[k] == kept[j])
            {
                match droppable(&heard[i..next]) {
                    Err(w) => note(w, &mut why),
                    Ok(()) => {
                        let total = so_far + next - i;
                        let cell = &mut fewest[next + 1][j + 1];
                        *cell = Some(cell.map_or(total, |best| best.min(total)));
                    }
                }
            }
        }
    }
    let mut best = None::<usize>;
    for (i, row) in fewest.iter().enumerate() {
        let Some(so_far) = row[kept.len()] else {
            continue;
        };
        match droppable(&heard[i..]) {
            Err(w) => note(w, &mut why),
            Ok(()) => best = Some(best.map_or(so_far + n - i, |b| b.min(so_far + n - i))),
        }
    }
    match best {
        Some(dropped) if dropped <= 2.max(n.div_ceil(2)) => Ok(()),
        Some(_) => Err(Rejected::TooManyDropped),
        None => Err(why),
    }
}

/// Within a quarter and four times the input's length.
fn plausible_length(input: &str, answer: &str) -> Result<(), Rejected> {
    let (said, got) = (input.trim().chars().count(), answer.trim().chars().count());
    if said == 0 || got * 4 < said || got > said * 4 {
        return Err(Rejected::OddLength);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(input: &str, answer: &str) -> Result<(), Rejected> {
        verdict(Class::Edit, input, answer)
    }

    #[test]
    fn an_edit_may_drop_recase_and_repunctuate() {
        assert_eq!(
            edit("um so I, I think we should go", "So I think we should go."),
            Ok(())
        );
        assert_eq!(
            edit("Let's meet Monday, no, Tuesday.", "Let's meet Tuesday."),
            Ok(())
        );
        assert_eq!(edit("呃 我 我们 走吧", "我们走吧"), Ok(()));
    }

    #[test]
    fn an_edit_may_not_add_reorder_or_gut_the_text() {
        assert_eq!(
            edit("we should go", "we should leave"),
            Err(Rejected::NewWord)
        );
        assert_eq!(edit("go home now", "now go home"), Err(Rejected::NewWord));
        assert_eq!(
            edit("I do not agree", "I do agree"),
            Err(Rejected::DroppedNegation)
        );
        assert_eq!(
            edit("I shouldn't go", "I go"),
            Err(Rejected::DroppedNegation)
        );
        assert_eq!(
            edit("one two three four five six seven eight nine", "one nine"),
            Err(Rejected::LongDrop)
        );
        assert_eq!(
            edit("one two three four five six", "one six"),
            Err(Rejected::TooManyDropped)
        );
        assert_eq!(edit("hi there", " "), Err(Rejected::Empty));
    }

    #[test]
    fn a_translation_must_be_of_a_plausible_length() {
        assert_eq!(
            verdict(Class::Translate, "hello there", "bonjour à tous"),
            Ok(())
        );
        assert_eq!(
            verdict(Class::Translate, "hello there friend", "a"),
            Err(Rejected::OddLength)
        );
        assert_eq!(verdict(Class::Transcode, "汉字", "漢字"), Ok(()));
    }
}
