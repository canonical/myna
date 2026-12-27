//! The eval sets in text-snap/evals/format/, run against the rules with no
//! audio and no provider: each case's `golden` is what the rule must return
//! for its `prompt`, and `literal` ones must come back unchanged.

use super::by_name;

const SETS: [(&str, &str, &str); 3] = [
    (
        "numbers",
        "numbers",
        include_str!("../../../../text-snap/evals/format/numbers-en.md"),
    ),
    (
        "emoji",
        "emoji",
        include_str!("../../../../text-snap/evals/format/emoji-en.md"),
    ),
    (
        "addresses",
        "addresses",
        include_str!("../../../../text-snap/evals/format/addresses-en.md"),
    ),
];

struct Case {
    id: String,
    tags: String,
    prompt: String,
    golden: String,
}

fn cases(text: &str) -> Vec<Case> {
    text.split("```case\n")
        .skip(1)
        .map(|block| {
            let body = block.split("\n```").next().unwrap_or_default();
            let field = |key: &str| {
                body.lines()
                    .find_map(|l| l.strip_prefix(&format!("{key}: ")))
                    .unwrap_or_else(|| panic!("no {key} in {body}"))
                    .replace("\\n", "\n")
            };
            Case {
                id: field("id"),
                tags: field("tags"),
                prompt: field("prompt"),
                golden: field("golden"),
            }
        })
        .collect()
}

#[test]
fn every_case_in_the_format_eval_sets_holds() {
    let mut failures = Vec::new();
    let mut total = 0;
    for (name, rule, text) in SETS {
        let rule = by_name(rule).unwrap_or_else(|| panic!("no rule {name}"));
        for case in cases(text) {
            total += 1;
            let got = rule(&case.prompt);
            if got != case.golden {
                failures.push(format!(
                    "{name} {} [{}]: {:?} -> {:?}, wanted {:?}",
                    case.id, case.tags, case.prompt, got, case.golden
                ));
            }
        }
    }
    assert!(total >= 60, "the eval sets shrank to {total} cases");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn whitespace_is_kept_as_written() {
    let numbers = by_name("numbers").unwrap();
    assert_eq!(numbers("one\ttwo\nthree percent"), "one\ttwo\n3%");
    assert_eq!(numbers("ten  percent  of it"), "10%  of it");
    let addresses = by_name("addresses").unwrap();
    assert_eq!(
        addresses("john at example dot com\nwww dot example dot org"),
        "john@example.com\nwww.example.org"
    );
}

#[test]
fn a_long_utterance_is_linear() {
    for (rule, unit) in [
        ("numbers", "twenty five percent of one "),
        ("addresses", "john at example dot com and "),
        ("emoji", "thumbs up emoji and "),
    ] {
        let text = unit.repeat(4_000);
        let started = std::time::Instant::now();
        let out = by_name(rule).unwrap()(&text);
        assert_ne!(out, "");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "{rule} took {:?} for {} bytes",
            started.elapsed(),
            text.len()
        );
    }
}
