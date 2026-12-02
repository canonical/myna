//! Spoken layout and the marks a speech model cannot guess, from a data
//! file per language (`table`): new lines, quotes, brackets and, if a step
//! turns them on, marks. The engine (`engine`) knows no language; adding
//! one is adding a `<tag>.conf` beside the manifest. A table is offered
//! whatever its status: a draft only says no speaker has read it yet.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

use myna_core::text_wire::Capability;

use crate::models::Manifest;
use crate::provider::{Model, Params, Refused};

mod engine;
pub mod table;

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
pub fn build(dir: &Path, manifest: Manifest) -> Result<Box<dyn Model>, String> {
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

    fn run(&mut self, text: &str, params: &Params, _: Instant) -> Result<String, Refused> {
        let language = params
            .get("language")
            .map(|l| primary(l))
            .unwrap_or_default();
        let Some(table) = self.tables.get(&language) else {
            return Ok(text.to_owned());
        };
        let groups: Vec<String> = match params.get("groups") {
            Some(groups) => groups.split_whitespace().map(str::to_owned).collect(),
            None => table.default.clone(),
        };
        Ok(engine::apply(table, &groups, text))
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
                let got = engine::apply(table, &table.default, said);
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
        engine::apply(&table, &table.default, text)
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

    /// A spoken mark replaces the model's mark before it, even one that ends
    /// a sentence; a bracket after a full stop keeps it. From a real
    /// dictation, with the sentence group on.
    #[test]
    fn a_spoken_mark_replaces_the_models_mark() {
        let table = english();
        let mut groups = table.default.clone();
        groups.push("sentence".to_owned());
        let said = |text: &str| engine::apply(&table, &groups, text);
        assert_eq!(said("Tab. Comma. Good thanks."), "Tab, Good thanks.");
        assert_eq!(said("Fine, full stop."), "Fine.");
        assert_eq!(
            say("Hello. Open brackets. Hi. Close brackets."),
            "Hello. (Hi.)"
        );
    }

    #[test]
    fn a_command_among_other_words_is_typed_as_said() {
        for said in [
            "Add a new line of products.",
            "He said open quote hi close quote.",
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
            engine::apply(&table, &groups, said)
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
        };
        assert_eq!(run(&mut model, "en-GB"), "A\nB");
        assert_eq!(run(&mut model, "fr"), "A, new line. B");
        assert_eq!(run(&mut model, ""), "A, new line. B");
    }
}
