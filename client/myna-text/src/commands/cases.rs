//! The eval sets in text-snap/evals/punctuation/ for the languages other than
//! English, and every row of every table, run against the engine with no
//! audio and no provider.

use super::{engine, table};

const LANGUAGES: [(&str, &str, &str); 10] = [
    (
        "ar",
        include_str!("../../data/builtin/punctuation/commands/ar.conf"),
        include_str!("../../../../text-snap/evals/punctuation/spoken-punctuation-ar.md"),
    ),
    (
        "bn",
        include_str!("../../data/builtin/punctuation/commands/bn.conf"),
        include_str!("../../../../text-snap/evals/punctuation/spoken-punctuation-bn.md"),
    ),
    (
        "es",
        include_str!("../../data/builtin/punctuation/commands/es.conf"),
        include_str!("../../../../text-snap/evals/punctuation/spoken-punctuation-es.md"),
    ),
    (
        "fr",
        include_str!("../../data/builtin/punctuation/commands/fr.conf"),
        include_str!("../../../../text-snap/evals/punctuation/spoken-punctuation-fr.md"),
    ),
    (
        "hi",
        include_str!("../../data/builtin/punctuation/commands/hi.conf"),
        include_str!("../../../../text-snap/evals/punctuation/spoken-punctuation-hi.md"),
    ),
    (
        "pt",
        include_str!("../../data/builtin/punctuation/commands/pt.conf"),
        include_str!("../../../../text-snap/evals/punctuation/spoken-punctuation-pt.md"),
    ),
    (
        "ru",
        include_str!("../../data/builtin/punctuation/commands/ru.conf"),
        include_str!("../../../../text-snap/evals/punctuation/spoken-punctuation-ru.md"),
    ),
    (
        "ur",
        include_str!("../../data/builtin/punctuation/commands/ur.conf"),
        include_str!("../../../../text-snap/evals/punctuation/spoken-punctuation-ur.md"),
    ),
    (
        "zh",
        include_str!("../../data/builtin/punctuation/commands/zh.conf"),
        include_str!("../../../../text-snap/evals/punctuation/spoken-punctuation-zh.md"),
    ),
    (
        "en",
        include_str!("../../data/builtin/punctuation/commands/en.conf"),
        "",
    ),
];

fn field<'a>(body: &'a str, key: &str) -> &'a str {
    body.lines()
        .find_map(|l| l.strip_prefix(&format!("{key}: ")))
        .unwrap_or_else(|| panic!("no {key} in {body}"))
}

#[test]
fn every_case_in_the_language_eval_sets_holds() {
    let mut failures = Vec::new();
    let mut total = 0;
    for (lang, conf, md) in LANGUAGES {
        let table = table::parse(conf).unwrap();
        for block in md.split("```case\n").skip(1) {
            let body = block.split("\n```").next().unwrap_or_default();
            let groups: Vec<String> = match field(body, "options") {
                "+sentence" => {
                    let mut g = table.default.clone();
                    g.push("sentence".to_owned());
                    g
                }
                _ => table.default.clone(),
            };
            total += 1;
            let got = engine::apply(&table, &groups, field(body, "prompt")).text;
            let wanted = field(body, "golden").replace("\\n", "\n");
            if got != wanted {
                failures.push(format!(
                    "{lang} {}: {:?} -> {got:?}, wanted {wanted:?}",
                    field(body, "id"),
                    field(body, "prompt")
                ));
            }
        }
    }
    assert!(total >= 90, "the eval sets shrank to {total} cases");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Each row of a layout, marks or sentence group fires between the speech
/// model's marks, and leaves nothing of its words in the text.
#[test]
fn every_row_of_every_table_fires() {
    let mut dead = Vec::new();
    for (lang, conf, _) in LANGUAGES {
        let table = table::parse(conf).unwrap();
        let groups: Vec<String> = table.groups.iter().map(|g| g.name.clone()).collect();
        let (before, after) = if table.spaces {
            ("alpha", "beta")
        } else {
            ("你好", "谢谢")
        };
        for group in &table.groups {
            if !matches!(group.name.as_str(), "layout" | "marks" | "sentence") {
                continue;
            }
            for entry in &group.entries {
                let phrase = entry.phrase(table.spaces);
                let said = if table.spaces {
                    format!("{before}, {phrase}. {after}")
                } else {
                    format!("{before}，{phrase}。{after}")
                };
                let got = engine::apply(&table, &groups, &said).text;
                if got == said || got.contains(&phrase) {
                    dead.push(format!("{lang} {}: {said:?} -> {got:?}", group.name));
                }
            }
        }
    }
    assert!(
        dead.is_empty(),
        "rows that never fire:\n{}",
        dead.join("\n")
    );
}

#[test]
fn a_spanish_question_or_exclamation_opener_does_not_hide_the_first_letter() {
    let table = table::parse(include_str!(
        "../../data/builtin/punctuation/commands/es.conf"
    ))
    .unwrap();
    let mut groups = table.default.clone();
    groups.push("sentence".to_owned());
    let said = |text: &str| engine::apply(&table, &groups, text).text;
    assert_eq!(
        said("Hola Ana, coma. ¿Puedes venir?"),
        "Hola Ana, ¿puedes venir?"
    );
    assert_eq!(said("Hola Ana, coma. ¡Vamos!"), "Hola Ana, ¡vamos!");
    assert_eq!(
        said("Gracias, punto. ¿puedes venir?"),
        "Gracias. ¿Puedes venir?"
    );
}
