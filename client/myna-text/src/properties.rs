//! Property tests over the text steps, for the inputs a speech model and a
//! user can produce that no example thought of: arbitrary Unicode, long
//! runs, and the steps' own vocabulary in any order. Whatever the text, a
//! step must not panic, must not make the text more than twice as long, and
//! where it claims to be done with a text, must leave it alone on a second
//! run.

use std::path::Path;

use proptest::prelude::*;

use crate::commands::table::{self, Table};
use crate::commands::{self, engine};
use crate::format;
use crate::removals;
use crate::rule::{self, Lang};

/// `PROPTEST_CASES` raises it for a long soak (`make fuzz-text`).
fn cases() -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(128)
}

/// Words the steps react to, so that random text is not mostly inert.
const VOCABULARY: &[&str] = &[
    "um",
    "uh",
    "erm",
    "hmm",
    "scratch",
    "that",
    "sorry",
    "no",
    "wait",
    "I",
    "mean",
    "one",
    "two",
    "twenty",
    "five",
    "hundred",
    "thousand",
    "million",
    "point",
    "oh",
    "first",
    "second",
    "dollars",
    "percent",
    "at",
    "dot",
    "com",
    "sam",
    "example",
    "dash",
    "underscore",
    "slash",
    "colon",
    "http",
    "www",
    "new",
    "line",
    "paragraph",
    "comma",
    "full",
    "stop",
    "period",
    "question",
    "mark",
    "open",
    "close",
    "quote",
    "brackets",
    "thumbs",
    "up",
    "emoji",
    "smiley",
    "face",
    "heart",
    "a",
    "the",
    "of",
    "p.m.",
    "a.m.",
    "and",
    "to",
    "literal",
    "tab",
];

const MARKS: &[&str] = &[
    "", "", "", ".", ",", "?", "!", ";", ":", "...", "\u{2026}", "\"", "'", "(", ")", "-",
];

const SPACES: &[&str] = &[" ", " ", " ", "  ", "\n", "\t", "\u{a0}", "\u{3000}", ""];

/// A transcript made of the steps' vocabulary, marks and spaces.
fn transcript() -> impl Strategy<Value = String> {
    let piece = (
        prop::sample::select(VOCABULARY),
        prop::sample::select(MARKS),
        prop::sample::select(SPACES),
        any::<bool>(),
    )
        .prop_map(|(word, mark, space, upper)| {
            let word = if upper {
                word.to_uppercase()
            } else {
                word.to_owned()
            };
            format!("{word}{mark}{space} ")
        });
    prop::collection::vec(piece, 0..60).prop_map(|pieces| pieces.concat())
}

/// Any text at all, Unicode included, and a mix with the vocabulary.
fn any_text() -> impl Strategy<Value = String> {
    prop_oneof![
        transcript(),
        any::<String>(),
        "\\PC{0,200}",
        (transcript(), "\\PC{0,20}", transcript()).prop_map(|(a, b, c)| format!("{a}{b}{c}")),
    ]
}

/// Input long enough to find a quadratic step or a recursion that does not
/// stop: a vocabulary word, repeated.
fn long_text() -> impl Strategy<Value = String> {
    (
        prop::sample::select(VOCABULARY),
        2_000usize..6_000,
        0usize..3,
    )
        .prop_map(|(word, n, sep)| {
            let sep = [" ", ", ", ". "][sep];
            vec![word; n].join(sep)
        })
}

/// A transcript of numbers, which no other input makes the number step do
/// much with.
fn numbers_text() -> impl Strategy<Value = String> {
    const WORDS: &[&str] = &[
        "zero",
        "one",
        "two",
        "three",
        "ten",
        "eleven",
        "twenty",
        "thirty",
        "ninety",
        "hundred",
        "thousand",
        "million",
        "billion",
        "and",
        "point",
        "oh",
        "dollars",
        "percent",
        "first",
        "second",
        "twenty-one",
        "a",
        "half",
        "minus",
        "negative",
        "o'clock",
        "p.m.",
        "to",
    ];
    prop::collection::vec(
        (prop::sample::select(WORDS), prop::sample::select(MARKS)),
        0..40,
    )
    .prop_map(|v| {
        v.iter()
            .map(|(w, m)| format!("{w}{m}"))
            .collect::<Vec<_>>()
            .join(" ")
    })
}

fn shipped_tables() -> Vec<(String, Table)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("data/builtin/punctuation/commands");
    let mut found: Vec<_> = commands::load(&dir).into_iter().collect();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    assert!(found.len() > 1, "the shipped tables did not load");
    found
}

fn english() -> Table {
    table::parse(include_str!("../data/builtin/punctuation/commands/en.conf")).unwrap()
}

/// Whether `output` is at most twice as long as `input`, in bytes.
fn bounded(input: &str, output: &str) -> bool {
    output.len() <= 2 * input.len()
}

fn cfg() -> ProptestConfig {
    ProptestConfig {
        cases: cases(),
        ..ProptestConfig::default()
    }
}

proptest! {
    #![proptest_config(cfg())]

    #[test]
    fn cleanup_never_panics_or_grows(text in any_text()) {
        for lang in [Lang::En, Lang::Any] {
            let out = rule::clean(&text, lang);
            prop_assert!(bounded(&text, &out), "{lang:?}: {text:?} -> {out:?}");
        }
    }

    #[test]
    fn cleanup_of_long_text_finishes_and_never_grows(text in long_text()) {
        let out = rule::clean(&text, Lang::En);
        prop_assert!(bounded(&text, &out));
    }

    #[test]
    fn stacked_retractions_never_grow_the_text(
        a in transcript(), b in transcript(), n in 1usize..8,
    ) {
        let said = format!("{a} scratch that {b}{}", " scratch that".repeat(n));
        let out = rule::clean(&said, Lang::En);
        prop_assert!(bounded(&said, &out), "{said:?} -> {out:?}");
    }

    #[test]
    fn formatting_steps_never_panic_or_grow(text in any_text()) {
        for name in ["numbers", "addresses", "emoji"] {
            let step = format::by_name(name).unwrap();
            let out = step(&text);
            prop_assert!(bounded(&text, &out), "{name}: {text:?} -> {out:?}");
        }
    }

    #[test]
    fn formatting_long_text_finishes(text in long_text()) {
        for name in ["numbers", "addresses", "emoji"] {
            let out = format::by_name(name).unwrap()(&text);
            prop_assert!(bounded(&text, &out), "{name}");
        }
    }

    #[test]
    fn numbers_are_written_once(text in numbers_text()) {
        let step = format::by_name("numbers").unwrap();
        let once = step(&text);
        prop_assert!(bounded(&text, &once));
        prop_assert_eq!(step(&once), once.clone(), "{:?}", text);
    }

    #[test]
    fn addresses_are_written_once(text in transcript()) {
        let step = format::by_name("addresses").unwrap();
        let once = step(&text);
        prop_assert_eq!(step(&once), once.clone(), "{:?}", text);
    }

    #[test]
    fn emoji_are_written_once(text in transcript()) {
        let step = format::by_name("emoji").unwrap();
        let once = step(&text);
        prop_assert_eq!(step(&once), once.clone(), "{:?}", text);
    }

    #[test]
    fn spoken_commands_never_panic_or_grow(text in any_text()) {
        let table = english();
        let out = engine::apply(&table, &table.default, &text).text;
        prop_assert!(bounded(&text, &out), "{text:?} -> {out:?}");
    }

    #[test]
    fn every_language_table_survives_any_text(text in any_text()) {
        for (tag, table) in shipped_tables() {
            let groups: Vec<String> = table.groups.iter().map(|g| g.name.clone()).collect();
            for on in [&table.default, &groups] {
                let out = engine::apply(&table, on, &text).text;
                prop_assert!(out.len() <= 2 * text.len() + 8, "{tag}: {text:?} -> {out:?}");
            }
        }
    }

    #[test]
    fn spoken_commands_in_long_text_finish(text in long_text()) {
        let table = english();
        let out = engine::apply(&table, &table.default, &text).text;
        prop_assert!(bounded(&text, &out));
    }

    #[test]
    fn removals_never_panic_or_grow(text in any_text()) {
        let table = "yeah = end\nso anyway = start\num =\n(oops =\na.c =\nthank you. = anywhere\n";
        let removals = removals::parse(table).unwrap();
        let out = removals::apply(&removals, &text);
        prop_assert!(bounded(&text, &out), "{text:?} -> {out:?}");
    }
}
