//! Spoken layout and the marks a speech model cannot guess, from a data
//! file per language (`table`): new lines, quotes, brackets and, if a step
//! turns them on, marks. The engine (`engine`) knows no language; adding
//! one is adding a `<tag>.conf` beside the manifest. A table is offered
//! whatever its status: a draft only says no speaker has read it yet.
//!
//! Layout commands always produce their breaks, independent of the focused
//! field: the same result can feed files, captions or speech. The typing
//! boundary keeps them by default, folds them for chat-like fields when
//! the user turns them off, and always folds controls for terminals.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

use myna_graphs::step_options::TableRow;
use myna_graphs::text_wire::Capability;

use crate::models::Manifest;
use crate::provider::{Model, Output, Params, Refused};

mod engine;
pub(crate) mod table;

use table::Table;

struct Commands {
    capability: Capability,
    tables: BTreeMap<String, Table>,
}

/// The tables in `dir`'s `*.conf` files by language tag. One that does not
/// parse is logged by name and left out.
fn load(dir: &Path) -> BTreeMap<String, Table> {
    let mut found = BTreeMap::new();
    let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
    for file in files {
        let path = file.path();
        if path.extension().is_none_or(|e| e != "conf") {
            continue;
        }
        let tag = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let read = std::fs::read_to_string(&path).map_err(|e| e.to_string());
        match read.and_then(|source| table::parse(&source).map_err(|e| e.to_string())) {
            Ok(table) => {
                found.insert(tag, table);
            }
            Err(e) => myna_core::info_log!("text", "commands {tag}: not offered: {e}"),
        }
    }
    found
}

/// The model of a `commands` manifest, over the tables in its `commands`
/// directory. It covers every language with a table.
pub(crate) fn build(dir: &Path, manifest: Manifest) -> Result<Box<dyn Model>, String> {
    let tables = load(&dir.join("commands"));
    if tables.is_empty() {
        return Err("no table to offer".into());
    }
    let mut capability = manifest.capability;
    capability
        .covers
        .insert("language".into(), tables.keys().cloned().collect());
    Ok(Box::new(Commands { capability, tables }))
}

/// The primary language of a tag such as `zh-Hans`.
fn primary(tag: &str) -> String {
    tag.split(['-', '_'])
        .next()
        .unwrap_or_default()
        .to_lowercase()
}

impl Model for Commands {
    fn capability(&self) -> Capability {
        self.capability.clone()
    }

    fn warm(&mut self, _: &Params, _: Instant) -> Result<(), Refused> {
        Ok(())
    }

    fn option_rows(&self) -> Vec<(String, BTreeMap<String, Vec<TableRow>>)> {
        let by_language = self
            .tables
            .iter()
            .map(|(tag, table)| {
                let rows = table.groups.iter().flat_map(|group| {
                    group.entries.iter().map(|entry| {
                        let (said, typed) = entry.raw(table.spaces);
                        TableRow {
                            group: group.name.clone(),
                            cells: vec![said, typed],
                        }
                    })
                });
                (tag.clone(), rows.collect())
            })
            .collect();
        vec![("table".to_owned(), by_language)]
    }

    fn run(&mut self, text: &str, params: &Params, _: Instant) -> Result<Output, Refused> {
        let language = params
            .get("language")
            .map(|l| primary(l))
            .unwrap_or_default();
        let Some(table) = self.tables.get(&language) else {
            return Ok(Output::text(text.to_owned()));
        };
        let mut groups: Vec<String> = match params.get("groups") {
            Some(groups) => groups.split_whitespace().map(str::to_owned).collect(),
            None => table.default.clone(),
        };
        let own = params.get("table").filter(|t| !t.trim().is_empty());
        let applied = if let Some(own) = own {
            let invalid = |_: &dyn std::fmt::Display| Refused("invalid setting".into());
            let diff = myna_graphs::table_diff::parse(own).map_err(|e| invalid(&e))?;
            let mut table = table.clone();
            table.apply_diff(&diff).map_err(|e| invalid(&e))?;
            groups.push(table::CUSTOM.to_owned());
            engine::apply(&table, &groups, text)
        } else {
            engine::apply(table, &groups, text)
        };
        Ok(Output {
            text: applied.text,
            fired: applied.fired,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shipped() -> Option<std::path::PathBuf> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../text-snap/builtin/punctuation");
        dir.join("commands").is_dir().then_some(dir)
    }

    /// Every table the snap ships parses, and does what its own examples
    /// say; the manifest names them all.
    #[test]
    fn every_shipped_table_does_what_its_examples_say() {
        let Some(dir) = shipped() else {
            return eprintln!("skipped: no text-snap/builtin/punctuation");
        };
        let tables = load(&dir.join("commands"));
        let files = std::fs::read_dir(dir.join("commands")).unwrap().count();
        assert_eq!(tables.len(), files, "a table does not parse");
        for (tag, table) in &tables {
            assert!(!table.examples.is_empty(), "{tag} has no examples");
            for (said, typed) in &table.examples {
                let got = engine::apply(table, &table.default, said).text;
                assert_eq!(&got, typed, "{tag}: {said}");
            }
        }
        let manifest = std::fs::read_to_string(dir.join(crate::models::MANIFEST)).unwrap();
        let manifest: Manifest = serde_json::from_str(&manifest).unwrap();
        let tags: Vec<String> = tables.keys().cloned().collect();
        assert_eq!(manifest.capability.covers["language"], tags);
    }

    fn english() -> Table {
        let source = include_str!("../../../../text-snap/builtin/punctuation/commands/en.conf");
        table::parse(source).unwrap()
    }

    fn say(text: &str) -> String {
        let table = english();
        engine::apply(&table, &table.default, text).text
    }

    /// A later format step keeps the line break a spoken command made, in
    /// the chunk where it changes something.
    #[test]
    fn a_format_step_after_the_commands_keeps_their_line_breaks() {
        let mut lost = Vec::new();
        for (rule, said, typed) in [
            (
                "emoji",
                "Dear Sam, new line, thanks thumbs up emoji.",
                "Dear Sam\nThanks 👍.",
            ),
            (
                "numbers",
                "Dear Sam, new line, I owe you twenty five.",
                "Dear Sam\nI owe you 25.",
            ),
            (
                "addresses",
                "Dear Sam, new line, mail me at sam at example dot com.",
                "Dear Sam\nMail me at sam@example.com.",
            ),
        ] {
            let typed_by_commands = say(said);
            assert!(typed_by_commands.contains('\n'), "{typed_by_commands:?}");
            let step = crate::format::by_name(rule).unwrap();
            let got = step(&typed_by_commands);
            if got != typed {
                lost.push(format!("{rule}: {got:?} not {typed:?}"));
            }
        }
        assert!(lost.is_empty(), "{lost:#?}");
    }

    #[test]
    fn a_command_works_alone_between_the_models_marks() {
        for (said, typed) in [
            ("Hi Sam, new line. How are you?", "Hi Sam\nHow are you?"),
            ("New line new line. Fine.", "\n\nFine."),
            ("New paragraph.", "\n\n"),
            (" New line. Fine.", "\nFine."),
            ("Open brackets. Hi Peter. Close brackets.", "(Hi Peter.)"),
            ("Open quote. Hi. Close quote.", "\u{201c}Hi.\u{201d}"),
            ("Note, colon, buy milk", "Note: buy milk"),
        ] {
            assert_eq!(say(said), typed, "{said:?}");
        }
    }

    /// A quote or bracket pair is a command without the model's pauses
    /// around it, a few words apart in one sentence; half a pair, a pair
    /// split by a full stop or one holding a long stretch is words.
    #[test]
    fn a_pair_works_without_the_models_pauses() {
        for (said, typed) in [
            (
                "We could deliver a quote personalized end quote class pitched to each learner.",
                "We could deliver a \u{201c}personalized\u{201d} class pitched to each learner.",
            ),
            (
                "She said open quote I am late close quote and left.",
                "She said \u{201c}I am late\u{201d} and left.",
            ),
            (
                "Read it, quote, slowly, unquote, twice.",
                "Read it \u{201c}slowly\u{201d} twice.",
            ),
            (
                "See open bracket page two close bracket first.",
                "See (page two) first.",
            ),
            ("The quote was good.", "The quote was good."),
            ("Open bracket. Then nothing.", "(Then nothing."),
            (
                "A quote here. And end quote there.",
                "A quote here. And end quote there.",
            ),
            (
                "Quote one two three four five six seven eight nine ten eleven twelve thirteen end quote.",
                "Quote one two three four five six seven eight nine ten eleven twelve thirteen end quote.",
            ),
            ("Add a new line of products.", "Add a new line of products."),
        ] {
            assert_eq!(say(said), typed, "{said:?}");
        }
    }

    /// A spoken mark replaces the model's mark before it, even one that ends
    /// a sentence; a bracket after a full stop keeps it. From a real
    /// dictation, with the sentence group on.
    #[test]
    fn a_spoken_mark_replaces_the_models_mark() {
        let table = english();
        let mut groups = table.default.clone();
        groups.push("sentence".to_owned());
        let said = |text: &str| engine::apply(&table, &groups, text).text;
        assert_eq!(said("Tab. Comma. Good thanks."), "Tab, good thanks.");
        assert_eq!(said("Fine, full stop."), "Fine.");
        assert_eq!(
            say("Hello. Open brackets. Hi. Close brackets."),
            "Hello. (Hi.)"
        );
    }

    /// A closer keeps the model's full stop after it, a capital owed passes
    /// through it, and an opener glues to the opener after it.
    #[test]
    fn closers_and_openers_chain() {
        let table = english();
        let mut groups = table.default.clone();
        groups.push("sentence".to_owned());
        let mut wrong = Vec::new();
        for (said, typed) in [
            (
                "He shouted, open quote, Stop, exclamation mark, close quote, she stopped, full stop.",
                "He shouted \u{201c}Stop!\u{201d} She stopped.",
            ),
            (
                "The sign read, open quotes, Closed for lunch, full stop, close quotes.",
                "The sign read \u{201c}Closed for lunch.\u{201d}",
            ),
            (
                "Parking is free, open parenthesis, Saturdays only, end brackets.",
                "Parking is free (Saturdays only).",
            ),
            (
                "Lunch is free, open brackets, Friday only, end of brackets.",
                "Lunch is free (Friday only).",
            ),
            (
                "The note, open bracket, open quote, Back at noon, close quote, close bracket, was on the door.",
                "The note (\u{201c}Back at noon\u{201d}) was on the door.",
            ),
            (
                "He called it, open quote, Greenfield, open bracket, really a garage, close brackets, close quote.",
                "He called it \u{201c}Greenfield (really a garage)\u{201d}.",
            ),
        ] {
            let got = engine::apply(&table, &groups, said).text;
            if got != typed {
                wrong.push(format!("{said:?} gave {got:?}, not {typed:?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// A comma, semicolon or colon the speaker asked for takes the place of
    /// the sentence the model ended at the command, so the capital the model
    /// owed that sentence goes. From Charles' recordings, 2026-12-05.
    #[test]
    fn a_clause_mark_lowercases_the_word_the_model_capitalised() {
        let table = english();
        let mut groups = table.default.clone();
        groups.push("sentence".to_owned());
        let said = |text: &str| engine::apply(&table, &groups, text).text;
        for (heard, typed) in [
            (
                "I like tea, semicolon. My sister prefers coffee.",
                "I like tea; my sister prefers coffee.",
            ),
            (
                "Hi Priya, comma. Could you send it?",
                "Hi Priya, could you send it?",
            ),
            (
                "Running late, comma. Sorry. Exclamation mark. Be there soon.",
                "Running late, sorry! Be there soon.",
            ),
            (
                "Mix the flour, comma. Then add eggs, full stop. Stir.",
                "Mix the flour, then add eggs. Stir.",
            ),
            ("Note, colon. I will call.", "Note: I will call."),
            ("Note, colon. I'll call.", "Note: I'll call."),
            ("Note, colon. NASA called.", "Note: NASA called."),
            ("Note, colon, Tom called.", "Note: Tom called."),
            ("Fine, full stop. Then go.", "Fine. Then go."),
        ] {
            assert_eq!(said(heard), typed, "{heard:?}");
        }
    }

    /// An opener binds to what follows, so the model's pause is only before
    /// it. A closer does too when something is open, and not otherwise, or
    /// "Please, close quote requests" would close a quote.
    #[test]
    fn an_opener_needs_the_pause_only_before_it() {
        for (heard, typed) in [
            (
                "The station, open bracket Paddington, close bracket, is closed today.",
                "The station (Paddington) is closed today.",
            ),
            (
                "The station, open bracket Paddington, close bracket is closed today.",
                "The station (Paddington) is closed today.",
            ),
            (
                "Please, close quote requests sold out.",
                "Please, close quote requests sold out.",
            ),
            (
                "Open quote, hello Sam, close quote, was all it said.",
                "\u{201c}Hello Sam\u{201d} was all it said.",
            ),
        ] {
            assert_eq!(say(heard), typed, "{heard:?}");
        }
    }

    #[test]
    fn the_models_spellings_of_a_command_work() {
        for (heard, typed) in [
            (
                "We left early, semi-colon, the traffic was dreadful.",
                "We left early; the traffic was dreadful.",
            ),
            (
                "The rota, open parenthesis, Tuesday, closed parenthesis, starts.",
                "The rota (Tuesday) starts.",
            ),
        ] {
            assert_eq!(say(heard), typed, "{heard:?}");
        }
    }

    #[test]
    fn a_command_among_other_words_is_typed_as_said() {
        for said in [
            "Add a new line of products.",
            "The colon is part of the gut.",
            "Nothing to do here.",
            "Dear Sam new line thanks",
        ] {
            assert_eq!(say(said), said);
        }
    }

    #[test]
    fn literal_types_the_command_as_words() {
        assert_eq!(say("Type literal colon here"), "Type colon here");
        assert_eq!(say("Literal new line."), "new line.");
    }

    #[test]
    fn a_group_a_step_turns_on_adds_its_commands() {
        let table = english();
        let on = |groups: &[&str], said: &str| {
            let groups: Vec<String> = groups.iter().map(|g| (*g).to_owned()).collect();
            engine::apply(&table, &groups, said).text
        };
        let said = "Yes, comma, I am. Fine, question mark.";
        assert_eq!(on(&["layout"], said), said);
        assert_eq!(on(&["sentence"], said), "Yes, I am. Fine?");
    }

    #[test]
    fn a_language_without_a_table_or_a_group_is_left_alone() {
        let mut model = Commands {
            capability: Capability::default(),
            tables: BTreeMap::from([("en".to_owned(), english())]),
        };
        let run = |model: &mut Commands, language: &str| {
            let params = Params::from([("language".to_owned(), language.to_owned())]);
            model
                .run("A, new line. B", &params, Instant::now())
                .unwrap()
                .text
        };
        assert_eq!(run(&mut model, "en-GB"), "A\nB");
        assert_eq!(run(&mut model, "fr"), "A, new line. B");
        assert_eq!(run(&mut model, ""), "A, new line. B");
    }

    fn english_model() -> Commands {
        Commands {
            capability: Capability::default(),
            tables: BTreeMap::from([("en".to_owned(), english())]),
        }
    }

    fn run_with(extra: &[(&str, &str)], text: &str) -> Result<Output, Refused> {
        let mut params = Params::from([("language".to_owned(), "en".to_owned())]);
        params.extend(
            extra
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned())),
        );
        english_model().run(text, &params, Instant::now())
    }

    #[test]
    fn the_users_table_changes_what_a_phrase_types() {
        let said = "A, new line. B, smiley. C, open quote. D";
        let plain = run_with(&[], said).unwrap();
        assert_eq!(plain.text, "A\nB, smiley. C \u{201c}D");
        assert_eq!(plain.fired, ["new line", "open quote"]);
        let own = "-open quote\nsmiley = 🙂\n[layout]\nnew line = ~\\n\\n~\n";
        let got = run_with(&[("table", own)], said).unwrap();
        assert_eq!(got.text, "A\n\nB 🙂 C, open quote. D");
        assert_eq!(got.fired, ["new line", "smiley"]);
    }

    #[test]
    fn fired_commands_are_reported_in_order_and_omitted_for_plain_or_literal_text() {
        let fired = |text: &str| run_with(&[], text).unwrap().fired;
        assert_eq!(
            fired("Hi Sam, new paragraph. How are you?"),
            ["new paragraph"]
        );
        assert_eq!(fired("New line new line. Fine."), ["new line", "new line"]);
        assert_eq!(
            fired("She said open quote I am late close quote and left."),
            ["open quote", "close quote"]
        );
        assert_eq!(
            fired("Add a new line of products."),
            <[String; 0]>::default()
        );
        assert_eq!(fired("Type literal colon here"), <[String; 0]>::default());
        assert_eq!(fired("Literal new line."), <[String; 0]>::default());

        let unspaced =
            table::parse("[meta]\nstatus = draft\nspaces = no\n[l]\n换 行 = ~\\n~\n").unwrap();
        let applied = engine::apply(&unspaced, &["l".to_owned()], "你好，换行。再见");
        assert_eq!(applied.text, "你好\n再见");
        assert_eq!(applied.fired, ["换行"]);
    }

    #[test]
    fn a_table_that_does_not_read_is_refused_not_guessed() {
        assert_eq!(
            run_with(&[("table", "x = \\q")], "A, new line. B"),
            Err(Refused("invalid setting".into()))
        );
        assert_eq!(
            run_with(&[("table", "what")], "a"),
            Err(Refused("invalid setting".into()))
        );
    }

    #[test]
    fn the_shipped_rows_are_served_as_text_by_language() {
        let (key, rows) = english_model().option_rows().remove(0);
        assert_eq!(key, "table");
        let new_line = &rows["en"][0];
        assert_eq!(
            (new_line.group.as_str(), new_line.cells[0].as_str()),
            ("layout", "new line")
        );
        assert_eq!(new_line.cells[1], "~\\n~^");
    }

    /// What the snap declares as tunable is what its models read: every
    /// default is a value its own option accepts, the cleanup default is the
    /// tagger's shipped threshold, and the commands' group choices are the
    /// groups of the tables.
    #[test]
    fn the_shipped_options_match_what_the_models_read() {
        let Some(dir) = shipped() else {
            return eprintln!("skipped: no text-snap/builtin/punctuation");
        };
        let models = dir.join("../../models");
        let tasks = std::fs::read_to_string(models.join("tasks.json")).unwrap();
        let tasks: Vec<myna_graphs::text_wire::Task> = serde_json::from_str(&tasks).unwrap();
        let option = |task: &str, key: &str| {
            let task = tasks.iter().find(|t| t.task == task).unwrap();
            myna_graphs::step_options::find(&task.options, key)
                .unwrap()
                .clone()
        };
        for task in &tasks {
            for leaf in myna_graphs::step_options::leaves(&task.options) {
                assert_eq!(
                    leaf.check(&leaf.default_value()),
                    Ok(()),
                    "{}.{}",
                    task.task,
                    leaf.key
                );
            }
        }
        let manifest =
            std::fs::read_to_string(models.join("model-disfluency-en/myna-text-model.json"))
                .unwrap();
        let manifest: serde_json::Value = serde_json::from_str(&manifest).unwrap();
        let tau = option("text.cleanup", "tau")
            .default_value()
            .parse::<f64>()
            .unwrap();
        assert_eq!(manifest["tau"].as_f64(), Some(tau));

        let groups = option("text.punctuation", "groups");
        let chosen: Vec<&str> = groups.choices.iter().map(|c| c.value.as_str()).collect();
        for table in load(&dir.join("commands")).values() {
            let names: Vec<&str> = table.groups.iter().map(|g| g.name.as_str()).collect();
            assert_eq!(names, chosen);
            assert_eq!(table.default.join(" "), groups.default_value());
        }
        let table = option("text.punctuation", "table");
        let shipped_rows = Commands {
            capability: Capability::default(),
            tables: load(&dir.join("commands")),
        }
        .option_rows();
        assert_eq!(shipped_rows[0].0, table.key);
        assert_eq!(table.group_by, groups.key);
        for rows in shipped_rows[0].1.values() {
            for row in rows {
                let ok = |cell: &str, column: usize| {
                    let rule = table.columns[column].validate.as_ref();
                    rule.is_none_or(|r| regex_ok(&r.pattern, cell))
                };
                assert!(ok(&row.cells[1], 1), "{row:?}");
            }
        }
    }

    fn regex_ok(pattern: &str, cell: &str) -> bool {
        let o = myna_graphs::step_options::OptionSpec {
            validate: Some(myna_graphs::step_options::Validate {
                pattern: pattern.into(),
                message: String::new(),
                ..Default::default()
            }),
            ..Default::default()
        };
        o.check(cell).is_ok()
    }
}
