//! What a model's answer must satisfy to be typed in place of its input,
//! decided by the step's class, never by the model.

use myna_graphs::text::Class;

/// The longest run of words an edit may drop at once.
const LONGEST_DROP: usize = 6;

/// Why an answer was not used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Rejected {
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
pub(super) fn verdict(class: Class, input: &str, answer: &str) -> Result<(), Rejected> {
    let breaks = class == Class::Format && answer.contains('\n');
    let all_retracted = class == Class::Edit && retracted(input).iter().all(|&r| r);
    if answer.trim().is_empty() && !breaks && !all_retracted {
        return Err(Rejected::Empty);
    }
    match class {
        Class::Edit => conservative_edit(input, answer),
        Class::Format => formatted(input, answer),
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

/// Per word of `text`, whether the speaker took it back with a "scratch
/// that": dropping those is what the speaker asked, not the model's call,
/// so it counts toward no limit.
fn retracted(text: &str) -> Vec<bool> {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    tokens
        .iter()
        .zip(myna_core::retraction::keep(&tokens))
        .flat_map(|(token, keep)| vec![!keep; words(token).len()])
        .collect()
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
    let taken_back = retracted(input);
    let said = |i: usize, k: usize| -> Vec<String> {
        let free = |w: usize| taken_back.get(w).copied().unwrap_or(false);
        (i..k)
            .filter(|&w| !free(w))
            .filter_map(|w| heard.get(w).cloned())
            .collect()
    };
    if kept.is_empty() {
        return if taken_back.iter().all(|&r| r) {
            Ok(())
        } else {
            Err(Rejected::Empty)
        };
    }
    let n = heard.len();
    // fewest[i][j]: the fewest words dropped keeping kept[..j] with heard[i - 1]
    // the last used.
    let mut fewest = vec![vec![None::<usize>; kept.len() + 1]; n + 1];
    if let Some(cell) = fewest.first_mut().and_then(|row| row.first_mut()) {
        *cell = Some(0);
    }
    let mut why = Rejected::NewWord;
    let note = |w: Rejected, why: &mut Rejected| {
        if *why == Rejected::NewWord {
            *why = w;
        }
    };
    for (j, kept_word) in kept.iter().enumerate() {
        for i in 0..=n {
            let Some(so_far) = fewest.get(i).and_then(|row| row.get(j)).copied().flatten() else {
                continue;
            };
            // One past the longest drop, so a run just too long is named.
            for next in (i..n)
                .take_while(|&k| said(i, k).len() <= LONGEST_DROP + 1)
                .filter(|&k| heard.get(k) == Some(kept_word))
            {
                if let Err(w) = droppable(&said(i, next)) {
                    note(w, &mut why);
                } else {
                    let total = so_far + said(i, next).len();
                    if let Some(cell) = fewest.get_mut(next + 1).and_then(|row| row.get_mut(j + 1))
                    {
                        *cell = Some(cell.map_or(total, |best| best.min(total)));
                    }
                }
            }
        }
    }
    let mut best = None::<usize>;
    for (i, row) in fewest.iter().enumerate() {
        let Some(so_far) = row.get(kept.len()).copied().flatten() else {
            continue;
        };
        let rest = said(i, n);
        if let Err(w) = droppable(&rest) {
            note(w, &mut why);
        } else {
            let total = so_far + rest.len();
            best = Some(best.map_or(total, |b| b.min(total)));
        }
    }
    match best {
        Some(dropped) if dropped <= 2.max(said(0, n).len().div_ceil(2)) => Ok(()),
        Some(_) => Err(Rejected::TooManyDropped),
        None => Err(why),
    }
}

/// A format may drop words and write digits and symbols, but every word it
/// writes was said, in that order, and it does not grow the text.
fn formatted(input: &str, answer: &str) -> Result<(), Rejected> {
    let split = |text: &str| -> Vec<String> {
        text.split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '\u{2019}')
            .map(|word| word.trim_matches(['\'', '\u{2019}']).to_lowercase())
            .filter(|word| !word.is_empty())
            .collect()
    };
    let mut heard = split(input).into_iter();
    let invented = split(answer)
        .into_iter()
        .filter(|word| !word.chars().any(|c| c.is_ascii_digit()))
        .any(|word| !heard.any(|said| said == word));
    if invented {
        return Err(Rejected::NewWord);
    }
    if answer.chars().count() > input.chars().count() * 2 + 8 {
        return Err(Rejected::OddLength);
    }
    Ok(())
}

/// Within a quarter and four times the input's length, an ideograph or kana
/// weighing three letters: English runs about that much longer than Chinese.
fn plausible_length(input: &str, answer: &str) -> Result<(), Rejected> {
    let weight = |text: &str| -> usize {
        text.trim()
            .chars()
            .map(|c| if is_unspaced(c) { 3 } else { 1 })
            .sum()
    };
    let (said, got) = (weight(input), weight(answer));
    if said == 0 || got * 4 < said || got > said * 4 {
        return Err(Rejected::OddLength);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_format_may_write_digits_and_symbols_but_no_new_words() {
        fn format(input: &str, answer: &str) -> Result<(), Rejected> {
            verdict(Class::Format, input, answer)
        }
        for (input, answer) in [
            ("It costs twenty five euros.", "It costs €25."),
            (
                "Mail john at example dot com today",
                "Mail john@example.com today",
            ),
            ("Great, thumbs up emoji.", "Great, 👍."),
            ("New paragraph.", "\n\n"),
            ("Hello comma how are you", "Hello, how are you"),
        ] {
            assert_eq!(format(input, answer), Ok(()), "{input} -> {answer:?}");
        }
        assert_eq!(
            format("twenty five", "twenty five apples"),
            Err(Rejected::NewWord)
        );
        assert_eq!(format("one two", "two one"), Err(Rejected::NewWord));
        assert_eq!(format("hi", &"9".repeat(40)), Err(Rejected::OddLength));
        assert_eq!(format("hi", "  "), Err(Rejected::Empty));
    }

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
    fn what_a_scratch_that_took_back_may_go_however_long() {
        let said = "It ships in the GStreamer plugins bad package. Sorry, scratch that. \
                    It is in the plugins good package.";
        assert_eq!(edit(said, "It is in the plugins good package."), Ok(()));
        let parakeet = "The fix ships in the Gstreamer plugins bad sorry scratch that, \
                        it ships in the Gstreamer plugins good package.";
        assert_eq!(
            edit(parakeet, "It ships in the Gstreamer plugins good package."),
            Ok(())
        );
        assert_eq!(
            edit(
                "Meet me on Monday. Scratch that. Tuesday.",
                "Meet me on Tuesday."
            ),
            Ok(())
        );
        assert_eq!(edit("Hello there. Scratch that.", ""), Ok(()));
        assert_eq!(edit("Hello there. Scratch that.", "  "), Ok(()));
        assert_eq!(
            edit(
                "One two three four five six seven eight. Scratch that. Nine.",
                "Nine."
            ),
            Ok(())
        );
    }

    #[test]
    fn a_retraction_does_not_excuse_other_drops() {
        assert_eq!(
            edit("One. Scratch that. a b c d e f g h i j.", "a j."),
            Err(Rejected::NewWord)
        );
        assert_eq!(
            edit("Please don't delete that now ok.", ""),
            Err(Rejected::Empty)
        );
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

    #[test]
    fn an_ideograph_weighs_as_much_as_a_short_word() {
        let english = "And now the translation is going to go into Chinese.";
        assert_eq!(
            verdict(Class::Translate, english, "現在翻譯要翻成中文了。"),
            Ok(())
        );
        assert_eq!(verdict(Class::Translate, "中國", "China"), Ok(()));
        assert_eq!(
            verdict(Class::Translate, english, "好"),
            Err(Rejected::OddLength)
        );
    }
}
