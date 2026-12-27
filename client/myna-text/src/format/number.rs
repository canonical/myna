//! Spoken numbers as digits. Small numbers stay words ("one of them", "a
//! second") unless a unit makes them a quantity: percent, money, a time of
//! day or a date.

use super::{Change, Tok, joined, splice, tokens};

const UNITS: [&str; 20] = [
    "zero",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "ten",
    "eleven",
    "twelve",
    "thirteen",
    "fourteen",
    "fifteen",
    "sixteen",
    "seventeen",
    "eighteen",
    "nineteen",
];
const TENS: [&str; 8] = [
    "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
];
const SCALES: [(&str, u64); 3] = [
    ("thousand", 1_000),
    ("million", 1_000_000),
    ("billion", 1_000_000_000),
];
/// Ordinals of 1 to 19, then of the tens.
const ORDINALS: [&str; 19] = [
    "first",
    "second",
    "third",
    "fourth",
    "fifth",
    "sixth",
    "seventh",
    "eighth",
    "ninth",
    "tenth",
    "eleventh",
    "twelfth",
    "thirteenth",
    "fourteenth",
    "fifteenth",
    "sixteenth",
    "seventeenth",
    "eighteenth",
    "nineteenth",
];
const ORDINAL_TENS: [&str; 2] = ["twentieth", "thirtieth"];
const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

fn unit(word: &str) -> Option<u64> {
    UNITS
        .iter()
        .position(|w| *w == word)
        .map(|n| u64::try_from(n).unwrap_or(0))
}

fn ten(word: &str) -> Option<u64> {
    TENS.iter()
        .position(|w| *w == word)
        .map(|n| (u64::try_from(n).unwrap_or(0) + 2) * 10)
}

/// The words of token `at`: "twenty-five" is two.
fn parts<'a>(tok: &'a Tok<'_>) -> impl Iterator<Item = &'a str> {
    tok.key.split('-')
}

/// A number below a hundred starting at `words[0]`, and the words it takes.
fn below_hundred(words: &[&str]) -> Option<(u64, usize)> {
    let first = *words.first()?;
    if let Some(tens) = ten(first) {
        return match words.get(1).and_then(|w| unit(w)) {
            Some(one @ 1..=9) => Some((tens + one, 2)),
            _ => Some((tens, 1)),
        };
    }
    unit(first).map(|n| (n, 1))
}

/// A cardinal such as "two hundred and five thousand", and the words it
/// takes. It never starts at "hundred" or a scale: "a thousand times".
fn cardinal(words: &[&str]) -> Option<(u64, usize)> {
    let (mut total, mut group, mut used) = (0u64, 0u64, 0usize);
    let (mut last_scale, mut after_scale) = (u64::MAX, true);
    loop {
        let rest = words.get(used..).unwrap_or_default();
        // "and" only links a hundred or a scale to what follows it.
        let and = usize::from(used > 0 && after_scale && rest.first() == Some(&"and"));
        if after_scale {
            if let Some((n, len)) = rest.get(and..).and_then(below_hundred) {
                group += n;
                used += and + len;
                after_scale = false;
                continue;
            }
        }
        let Some(&next) = rest.first() else { break };
        if next == "hundred" && !after_scale && (1..100).contains(&group) {
            group *= 100;
        } else if let Some(&(_, scale)) = SCALES.iter().find(|(w, _)| *w == next) {
            if used == 0 || group == 0 || scale >= last_scale {
                break;
            }
            total += group * scale;
            group = 0;
            last_scale = scale;
        } else {
            break;
        }
        used += 1;
        after_scale = true;
    }
    (used > 0).then_some((total + group, used))
}

/// An ordinal up to thirty-first, and the words it takes.
fn ordinal(words: &[&str]) -> Option<(u64, usize)> {
    let simple = |w: &str| {
        ORDINALS
            .iter()
            .position(|o| *o == w)
            .map(|n| u64::try_from(n).unwrap_or(0) + 1)
    };
    let first = *words.first()?;
    if let Some(n) = simple(first) {
        return Some((n, 1));
    }
    if let Some(n) = ORDINAL_TENS.iter().position(|o| *o == first) {
        return Some(((u64::try_from(n).unwrap_or(0) + 2) * 10, 1));
    }
    let tens = ten(first).filter(|t| *t <= 30)?;
    let one = simple(words.get(1)?).filter(|n| *n <= 9)?;
    Some((tens + one, 2))
}

fn suffixed(n: u64) -> String {
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

/// 12,500 but 2026: a comma from ten thousand up.
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    if n < 10_000 {
        return digits;
    }
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The words from token `at` on that no mark interrupts, each with the
/// token it came from.
struct Run<'a> {
    words: Vec<&'a str>,
    token: Vec<usize>,
}

impl<'a> Run<'a> {
    fn at(toks: &'a [Tok<'_>], at: usize) -> Self {
        let (mut words, mut token) = (Vec::new(), Vec::new());
        for (i, tok) in toks.iter().enumerate().skip(at).take(16) {
            for word in parts(tok) {
                words.push(word);
                token.push(i);
            }
            if !joined(toks, i) {
                break;
            }
        }
        Self { words, token }
    }

    /// The tokens the first `used` words fill, or none when they end inside
    /// one.
    fn tokens(&self, used: usize) -> Option<usize> {
        let first = *self.token.first()?;
        let last = *self.token.get(used.checked_sub(1)?)?;
        (self.token.get(used) != Some(&last)).then(|| last - first + 1)
    }
}

/// Whether the token is a month a date can name; "may" and "march" only as
/// capitalised mid-sentence or before a day.
fn month(toks: &[Tok<'_>], at: usize) -> bool {
    let Some(tok) = toks.get(at) else {
        return false;
    };
    let ambiguous = matches!(tok.key.as_str(), "may" | "march");
    MONTHS.contains(&tok.key.as_str()) && (!ambiguous || tok.word.starts_with(char::is_uppercase))
}

/// "a hundred and fifty": the hundred stayed a word, so the rest does too.
fn after_a_scale_word_and(toks: &[Tok<'_>], at: usize) -> bool {
    let Some(before) = at.checked_sub(2) else {
        return false;
    };
    matches!(
        (toks.get(before), toks.get(at - 1)),
        (Some(scale), Some(and))
            if and.key == "and"
                && matches!(scale.key.as_str(), "hundred" | "thousand" | "million" | "billion")
                && joined(toks, before)
                && joined(toks, at - 1)
    )
}

/// "ten to ten": the minutes stayed words, so the hour does too.
fn hour_of_spoken_minutes(toks: &[Tok<'_>], at: usize) -> bool {
    (2..=4).any(|back| {
        let Some(from) = at.checked_sub(back) else {
            return false;
        };
        let run = Run::at(toks, from);
        let Some((_, used)) = cardinal(&run.words) else {
            return false;
        };
        run.token.get(used) == Some(&(at - 1))
            && run.token.get(used + 1) == Some(&at)
            && !SCALES.iter().any(|(w, _)| Some(w) == run.words.get(used))
            && left_as_said(&run, used)
    })
}

/// The change for what starts at token `at`, if any.
fn change(toks: &[Tok<'_>], at: usize) -> Option<Change> {
    if after_a_scale_word_and(toks, at) || hour_of_spoken_minutes(toks, at) {
        return None;
    }
    let run = Run::at(toks, at);
    ordinal_change(toks, at, &run).or_else(|| cardinal_change(toks, at, &run))
}

/// A day beside its month ("March third", "the third of March"), or an
/// ordinal from the tenth up that cannot be a count of seconds.
fn ordinal_change(toks: &[Tok<'_>], at: usize, run: &Run<'_>) -> Option<Change> {
    let (n, used) = ordinal(&run.words)?;
    let len = run.tokens(used)?;
    let end = at + len;
    let before_month = at > 0 && joined(toks, at - 1) && month(toks, at - 1);
    // "May first impressions" opens a sentence with a verb, not a date.
    let opens = at == 1 && toks.first().is_some_and(|t| t.key == "may");
    let of_month = toks.get(end).is_some_and(|t| t.key == "of")
        && joined(toks, end - 1)
        && joined(toks, end)
        && month(toks, end + 1);
    let seconds = used
        .checked_sub(1)
        .and_then(|i| run.words.get(i))
        .is_some_and(|&w| w == "second");
    let compound = used == 2 && n >= 21 && !seconds;
    ((before_month && !opens && n <= 31) || of_month || compound).then(|| Change {
        from: at,
        len,
        word: suffixed(n),
    })
}

/// "sixties" as 60: the decades said after a century ("nineteen sixties").
fn decade(word: &str) -> Option<u64> {
    let tens = word.strip_suffix("ties")?;
    ten(&format!("{tens}ty")).filter(|t| *t >= 20)
}

/// Numbers that the words after them make something else: a scale that rises
/// ("one thousand billion"), or minutes to an hour ("ten past two"), which
/// would otherwise be written half in digits.
fn left_as_said(run: &Run<'_>, used: usize) -> bool {
    let spoken = |i: usize| run.words.get(i).copied().unwrap_or_default();
    SCALES.iter().any(|(w, _)| *w == spoken(used))
        || (matches!(spoken(used), "past" | "after" | "till" | "to")
            && run
                .words
                .get(used + 1)
                .and_then(|w| unit(w))
                .is_some_and(|hour| (1..=12).contains(&hour))
            && !SCALES.iter().any(|(w, _)| *w == spoken(used + 2)))
}

fn cardinal_change(toks: &[Tok<'_>], at: usize, run: &Run<'_>) -> Option<Change> {
    let (mut n, mut used) = cardinal(&run.words)?;
    if left_as_said(run, used) {
        return None;
    }
    // "the nineteen sixties", "the twenty twenties".
    if matches!(n, 19 | 20) && used == 1 {
        if let Some(tens) = run.words.get(1).and_then(|w| decade(w)) {
            return Some(Change {
                from: at,
                len: run.tokens(2)?,
                word: format!("{}s", n * 100 + tens),
            });
        }
    }
    // "a twenty second delay" may be 20 seconds or a 22nd: leave it.
    // A compound ordinal after it ("twenty twenty first") is a number of
    // its own, and no part of this one.
    let compound = run
        .words
        .get(used..)
        .and_then(ordinal)
        .is_some_and(|(_, len)| len > 1);
    if matches!(n, 20 | 30)
        && used == 1
        && !compound
        && run.words.get(used..).and_then(ordinal).is_some()
    {
        return None;
    }
    // A year said in pairs: "twenty twenty six", "nineteen eighty four".
    let mut year = false;
    if matches!(n, 19 | 20) && used == 1 && !compound {
        if let Some((rest, len)) = run
            .words
            .get(used..)
            .and_then(below_hundred)
            .filter(|(r, _)| *r >= 10)
        {
            n = n * 100 + rest;
            used += len;
            year = true;
        }
    }
    let mut digits = if year { n.to_string() } else { grouped(n) };
    let word = |i: usize| run.words.get(i).copied().unwrap_or_default();
    // "three point one four"
    let mut decimal = false;
    if word(used) == "point" {
        let mut fraction = String::new();
        let mut next = used + 1;
        while let Some(d) = unit(word(next)).filter(|d| *d <= 9) {
            fraction.push_str(&d.to_string());
            next += 1;
        }
        // "at one point one of them left"
        let hedge = n == 1 && used == 1 && (word(next) == "of" || word(next).is_empty());
        if !fraction.is_empty() && !hedge {
            digits = format!("{digits}.{fraction}");
            used = next;
            decimal = true;
        }
    }
    let quantity = quantity(run, &digits, used);
    // A unit or clock suffix that ends inside a token ("pm-") is no unit:
    // the number is read on its own.
    if let Some((text, len)) = quantity.and_then(|(text, extra)| {
        let len = run.tokens(used + extra)?;
        Some((text, len))
    }) {
        return Some(Change {
            from: at,
            len,
            word: text,
        });
    }
    if let Some((text, len)) = time(run, n, used).and_then(|(text, words)| {
        let len = run.tokens(words)?;
        Some((text, len))
    }) {
        return Some(Change {
            from: at,
            len,
            word: text,
        });
    }
    // "March three" is a date; any other number below ten stays a word.
    let dated = at > 0 && joined(toks, at - 1) && month(toks, at - 1) && n <= 31 && n > 0;
    let large = n >= 10 || decimal;
    (large || (dated && toks.get(at - 1).is_some_and(|t| t.key != "may"))).then(|| {
        let len = run.tokens(used)?;
        Some(Change {
            from: at,
            len,
            word: digits,
        })
    })?
}

/// A number said with a unit that writes it as a quantity: "ten percent",
/// "five dollars and fifty cents". The text and how many words past `used`
/// the unit and its cents take.
fn quantity(run: &Run<'_>, digits: &str, used: usize) -> Option<(String, usize)> {
    let word = |i: usize| run.words.get(i).copied().unwrap_or_default();
    match word(used) {
        "percent" => Some((format!("{digits}%"), 1)),
        "per" if word(used + 1) == "cent" => Some((format!("{digits}%"), 2)),
        unit_word @ ("dollar" | "dollars" | "euro" | "euros") => {
            let sign = if unit_word.starts_with('d') {
                "$"
            } else {
                "€"
            };
            let cents = (word(used + 1) == "and")
                .then(|| run.words.get(used + 2..).and_then(below_hundred))
                .flatten()
                .filter(|(_, len)| matches!(word(used + 2 + len), "cent" | "cents"));
            Some(match cents {
                Some((cents, len)) => (format!("{sign}{digits}.{cents:02}"), len + 3),
                None => (format!("{sign}{digits}"), 1),
            })
        }
        _ => None,
    }
}

/// "five p.m.", "five thirty pm", "eleven o'clock": the text and the words
/// it takes. `used` words spelled the hour `n`.
fn time(run: &Run<'_>, n: u64, used: usize) -> Option<(String, usize)> {
    if used != 1 || !(1..=12).contains(&n) {
        return None;
    }
    let word = |i: usize| run.words.get(i).copied().unwrap_or_default();
    let (minutes, after) = if word(used) == "oh" {
        match unit(word(used + 1)).filter(|d| (1..=9).contains(d)) {
            Some(d) => (Some(d), used + 2),
            None => (None, used),
        }
    } else {
        match run
            .words
            .get(used..)
            .and_then(below_hundred)
            .filter(|(m, _)| (10..60).contains(m))
        {
            Some((m, len)) => (Some(m), used + len),
            None => (None, used),
        }
    };
    let suffix = word(after);
    let clock = match minutes {
        Some(m) => format!("{n}:{m:02}"),
        None => n.to_string(),
    };
    match suffix {
        "am" | "pm" | "a.m." | "p.m." | "a.m" | "p.m" => {
            Some((format!("{clock} {suffix}"), after + 1))
        }
        "o'clock" | "o\u{2019}clock" if minutes.is_none() => {
            Some((format!("{clock} {suffix}"), after + 1))
        }
        _ => None,
    }
}

pub(super) fn apply(text: &str) -> String {
    let toks = tokens(text);
    let mut changes = Vec::new();
    let mut at = 0;
    while at < toks.len() {
        if let Some(change) = change(&toks, at) {
            at += change.len;
            changes.push(change);
        } else {
            // Past the whole of a number left as words, so that no part of
            // it is read as another one.
            let run = Run::at(&toks, at);
            let whole = cardinal(&run.words).and_then(|(_, used)| run.tokens(used));
            at += whole.unwrap_or(1);
        }
    }
    splice(text, &toks, changes)
}

#[cfg(test)]
mod tests {
    use super::apply;

    fn check(cases: &[(&str, &str)]) {
        for (said, typed) in cases {
            assert_eq!(apply(said), *typed, "{said}");
        }
    }

    #[test]
    fn a_clock_suffix_ending_inside_a_token_leaves_the_number_to_be_read_alone() {
        assert_eq!(apply("ten twenty pm-"), "10 20 pm-");
        assert_eq!(apply(&apply("ten twenty pm-")), "10 20 pm-");
    }

    #[test]
    fn spoken_minutes_to_an_hour_keep_the_hour_as_said_too() {
        for said in [
            "ten to ten",
            "ten past ten",
            "twenty five to ten",
            "twenty-one to ten",
            "ten to two",
        ] {
            assert_eq!(apply(said), said);
            assert_eq!(apply(&apply(said)), said);
        }
        assert_eq!(apply("ten to ten thousand"), "10 to 10,000");
    }

    #[test]
    fn a_number_before_a_compound_ordinal_is_written_beside_it() {
        assert_eq!(apply("twenty twenty first"), "20 21st");
        assert_eq!(apply(&apply("twenty twenty first")), "20 21st");
        assert_eq!(apply("a twenty second delay"), "a twenty second delay");
    }

    #[test]
    fn quantities_dates_and_times_are_written_in_digits() {
        check(&[
            ("It costs twenty five euros.", "It costs €25."),
            (
                "It costs twenty-five dollars and fifty cents.",
                "It costs $25.50.",
            ),
            (
                "We sold two hundred and five, then left.",
                "We sold 205, then left.",
            ),
            (
                "About twelve thousand five hundred people.",
                "About 12,500 people.",
            ),
            ("Up three point five percent.", "Up 3.5%."),
            ("Give it five percent.", "Give it 5%."),
            ("Give it five per cent.", "Give it 5%."),
            ("In the nineteen sixties.", "In the 1960s."),
            (
                "Meet at five thirty p.m. tomorrow.",
                "Meet at 5:30 p.m. tomorrow.",
            ),
            ("Call me at nine a.m.", "Call me at 9 a.m."),
            ("Lunch is at twelve o'clock.", "Lunch is at 12 o'clock."),
            ("It is due on March third.", "It is due on March 3rd."),
            ("The twenty first of June works.", "The 21st of June works."),
            ("See you on the third of May.", "See you on the 3rd of May."),
            (
                "She was born in nineteen eighty four.",
                "She was born in 1984.",
            ),
            ("In twenty twenty six, maybe.", "In 2026, maybe."),
            ("I need fifteen minutes", "I need 15 minutes"),
        ]);
    }

    #[test]
    fn words_that_are_not_meant_as_figures_are_left_alone() {
        for said in [
            "One of them left.",
            "Wait a second.",
            "First, we need a plan.",
            "May I come in?",
            "May first impressions never decide.",
            "You may first want to sit down.",
            "They march first thing in the morning.",
            "I have told you a thousand times.",
            "A hundred percent.",
            "It costs five per person.",
            "I count five sixties.",
            "At one point one of them cried.",
            "We need five, six, seven.",
            "It was a twenty second delay.",
            "He lost ten, or so.",
            "Thanks a million.",
            "That is the one.",
            "  Already 25 euros.  ",
        ] {
            let expected = said.replace("lost ten,", "lost 10,");
            assert_eq!(apply(said), expected, "{said}");
        }
    }
}
