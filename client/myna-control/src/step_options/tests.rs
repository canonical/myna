use super::*;
use myna_graphs::step_options::TableRow;

fn task(options: &str) -> Task {
    Task {
        task: "text.demo".into(),
        label: "Demo".into(),
        description: "Does a demo.".into(),
        options: serde_json::from_str(options).unwrap(),
        ..Default::default()
    }
}

fn values(pairs: &[(&str, &str)]) -> Values {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

const ALL: &str = r#"[
      {"key":"on","type":"boolean","label":"On","default":true},
      {"key":"pick","type":"choice","label":"Pick","default":"b",
       "choices":[{"value":"a","label":"A"},{"value":"b","label":"B"}]},
      {"key":"some","type":"set","label":"Some","default":"x y",
       "choices":[{"value":"x","label":"X"},{"value":"y","label":"Y","help":"why"},{"value":"z","label":"Z"}]},
      {"key":"name","type":"string","label":"Name","default":"gemma"},
      {"key":"say","type":"text","label":"Say","required":true},
      {"key":"n","type":"number","label":"N","min":0.5,"max":30,"step":0.5,"unit":"s","default":4},
      {"key":"url","type":"url","label":"Server"},
      {"key":"key","type":"secret","label":"API key"},
      {"key":"cmds","type":"table","label":"Commands","rows_from":"data",
       "columns":[{"key":"say","label":"You say","required":true},{"key":"types","label":"Types"}],
       "rows":{"en":[{"group":"layout","cells":["new line","~\\n~"]},{"group":"quotes","cells":["end quote","~”"]}]}},
      {"key":"adv","type":"group","label":"Group","options":[
         {"key":"deep","type":"boolean","label":"Deep","visible_if":{"key":"url","matches":"^https?://localhost"}}]}
    ]"#;

fn view(values: &Values) -> Page {
    page(&task(ALL), "Demo", values, "en", &|_| false)
}

fn row<'a>(page: &'a Page, key: &str) -> &'a Row {
    page.rows.iter().find(|r| r.key == key).unwrap()
}

#[test]
fn every_type_shows_its_value_or_its_default_and_is_unchanged_until_edited() {
    let page = view(&Values::new());
    assert!(!page.changed);
    assert_eq!(row(&page, "on").body, Body::Switch(true));
    let Body::Choice { selected, .. } = &row(&page, "pick").body else {
        panic!()
    };
    assert_eq!(*selected, 1);
    let Body::Set(items) = &row(&page, "some").body else {
        panic!()
    };
    assert_eq!(
        items.iter().map(|i| i.on).collect::<Vec<_>>(),
        [true, true, false]
    );
    assert_eq!(items[1].help, "why");
    assert!(
        matches!(&row(&page, "n").body, Body::Number { value, digits: 1, .. } if (*value - 4.0).abs() < f64::EPSILON)
    );
    assert!(matches!(
        &row(&page, "say").body,
        Body::Text {
            multiline: true,
            ..
        }
    ));
    let Body::Table(table) = &row(&page, "cmds").body else {
        panic!()
    };
    assert_eq!(table.rows.len(), 2);
    assert!(page.rows.iter().all(|r| !r.changed && r.error.is_none()));
    assert!(page.searchable, "ten settings, more than eight");
}

#[test]
fn a_hidden_option_waits_for_the_value_that_shows_it() {
    let hidden = view(&Values::new());
    let Body::Group { rows, .. } = &row(&hidden, "adv").body else {
        panic!()
    };
    assert_eq!(rows.as_slice(), []);
    let shown = view(&values(&[("url", "http://localhost:8080")]));
    let Body::Group { rows, .. } = &row(&shown, "adv").body else {
        panic!()
    };
    assert_eq!(rows.len(), 1);
}

#[test]
fn a_changed_value_is_stored_and_the_default_is_not() {
    let t = task(ALL);
    let set = |values: &Values, key: &str, value: &str| {
        apply(
            &t,
            "en",
            values,
            Change::Set {
                key: key.into(),
                value: value.into(),
            },
        )
    };
    let a = set(&Values::new(), "n", "7.5").unwrap();
    assert_eq!(a.values, values(&[("n", "7.5")]));
    assert!(view(&a.values).changed);
    assert!(row(&view(&a.values), "n").changed);
    let back = set(&a.values, "n", "4.0").unwrap();
    assert!(back.values.is_empty(), "the default is no difference");
    let sets = set(&Values::new(), "some", "y x").unwrap();
    assert!(
        sets.values.is_empty(),
        "a set is its members, not their order"
    );
    let sets = set(&Values::new(), "some", "x y z").unwrap();
    assert_eq!(sets.values["some"], "x y z");
}

#[test]
fn a_value_the_option_refuses_is_never_stored() {
    let t = task(ALL);
    let set = |key: &str, value: &str| {
        apply(
            &t,
            "en",
            &Values::new(),
            Change::Set {
                key: key.into(),
                value: value.into(),
            },
        )
    };
    assert!(matches!(set("n", "99"), Err(Invalid::OutOfRange { .. })));
    assert_eq!(set("url", "not a url"), Err(Invalid::NotUrl));
    assert_eq!(set("pick", "c"), Err(Invalid::NotChoice));
    assert!(set("nothing", "x").is_err());
    let bad = view(&values(&[("n", "99")]));
    assert!(row(&bad, "n").error.as_deref().unwrap().contains("Between"));
}

#[test]
fn reset_removes_one_and_reset_all_every_option_but_the_steps_own() {
    let t = task(ALL);
    let now = values(&[("n", "9"), ("name", "x"), ("to", "fr")]);
    let one = apply(&t, "en", &now, Change::Reset { key: "n".into() }).unwrap();
    assert_eq!(one.values, values(&[("name", "x"), ("to", "fr")]));
    assert!(one.undo && one.said.contains("reset"));
    let all = apply(&t, "en", &now, Change::ResetAll).unwrap();
    assert_eq!(all.values, values(&[("to", "fr")]));
    assert!(all.undo);
}

#[test]
#[expect(
    clippy::many_single_char_names,
    reason = "concise sequential test edit states (t, a..g)"
)]
fn a_table_keeps_only_the_users_difference_from_the_shipped_rows() {
    let t = task(ALL);
    let edit = |values: &Values, edit: TableEdit| {
        apply(
            &t,
            "en",
            values,
            Change::Table {
                key: "cmds".into(),
                edit,
            },
        )
    };
    let a = edit(
        &Values::new(),
        TableEdit::Set {
            was: "new line".into(),
            key: "new line".into(),
            value: "~\\n\\n~".into(),
        },
    )
    .unwrap();
    assert_eq!(a.values["cmds.en"], "[layout]\nnew line = ~\\n\\n~\n");
    let b = edit(
        &a.values,
        TableEdit::Add {
            key: "smiley".into(),
            value: "🙂".into(),
        },
    )
    .unwrap();
    let shown = view(&b.values);
    let Body::Table(table) = &row(&shown, "cmds").body else {
        panic!()
    };
    let states: Vec<_> = table.rows.iter().map(|r| r.state.clone()).collect();
    assert_eq!(
        states,
        [State::Changed("~\\n~".into()), State::Shipped, State::Yours]
    );
    let c = edit(&b.values, TableEdit::Delete("end quote".into())).unwrap();
    assert!(c.undo && c.said.contains("end quote"));
    assert!(c.values["cmds.en"].starts_with("-end quote\n"));
    let d = edit(&c.values, TableEdit::Restore("end quote".into())).unwrap();
    assert_eq!(d.values["cmds.en"], b.values["cmds.en"]);
    let e = edit(&d.values, TableEdit::Reset("new line".into())).unwrap();
    let f = edit(&e.values, TableEdit::Delete("smiley".into())).unwrap();
    assert!(f.values.is_empty(), "no difference left, nothing stored");
}

#[test]
fn rows_are_listed_under_the_groups_the_step_names_and_say_if_it_listens() {
    let t = task(
        r#"[{"key":"groups","type":"set","label":"Listen for","default":"layout",
                 "choices":[{"value":"layout","label":"New lines"},
                            {"value":"quotes","label":"Quotes"}]},
                {"key":"cmds","type":"table","label":"Commands","rows_from":"data",
                 "group_by":"groups",
                 "columns":[{"key":"say","label":"You say"},{"key":"types","label":"Types"}],
                 "rows":{"en":[{"group":"layout","cells":["new line","~"]},
                               {"group":"layout","cells":["newline","~"]},
                               {"group":"quotes","cells":["end quote","~"]},
                               {"group":"misc","cells":["odd","x"]}]}}]"#,
    );
    let table = |values: &Values| {
        let shown = page(&t, "Demo", values, "en", &|_| false);
        let Body::Table(table) = &row(&shown, "cmds").body else {
            panic!()
        };
        table.clone()
    };
    let plain = table(&Values::new());
    let groups: Vec<_> = plain
        .groups
        .iter()
        .map(|g| (g.name.as_str(), g.label.as_str(), g.on))
        .collect();
    assert_eq!(
        groups,
        [
            ("layout", "New lines", true),
            ("quotes", "Quotes", false),
            ("misc", "misc", false)
        ]
    );
    let rows: Vec<_> = plain.rows.iter().map(|r| r.group.as_str()).collect();
    assert_eq!(rows, ["layout", "layout", "quotes", "misc"]);
    let both = values(&[("groups", "layout quotes"), ("cmds.en", "smiley = x\n")]);
    let own = table(&both);
    assert!(own.groups[1].on);
    let last = own.groups.last().unwrap();
    assert_eq!(
        (last.name.as_str(), last.label.as_str(), last.on),
        ("", "Yours", true)
    );
    let flat = view(&Values::new());
    let Body::Table(ungrouped) = &row(&flat, "cmds").body else {
        panic!()
    };
    assert_eq!(ungrouped.groups, <[GroupView; 0]>::default());
}

#[test]
fn a_tables_difference_is_kept_for_the_language_it_was_made_in() {
    let t = task(ALL);
    let add = |values: &Values, language: &str, key: &str| {
        let edit = TableEdit::Add {
            key: key.into(),
            value: "x".into(),
        };
        let change = Change::Table {
            key: "cmds".into(),
            edit,
        };
        apply(&t, language, values, change).unwrap().values
    };
    let english = add(&Values::new(), "en-GB", "smiley");
    assert_eq!(english, values(&[("cmds.en", "smiley = x\n")]));
    let both = add(&english, "fr", "sourire");
    assert_eq!(
        both,
        values(&[("cmds.en", "smiley = x\n"), ("cmds.fr", "sourire = x\n")])
    );
    let yours = |values: &Values, language: &str| {
        let shown = page(&t, "Demo", values, language, &|_| false);
        let Body::Table(table) = &row(&shown, "cmds").body else {
            panic!()
        };
        let rows = table.rows.iter().filter(|r| r.state == State::Yours);
        rows.map(|r| r.key.clone()).collect::<Vec<_>>()
    };
    assert_eq!(yours(&both, "en"), ["smiley"]);
    assert_eq!(yours(&both, "fr"), ["sourire"]);
    assert_eq!(yours(&both, "de"), <[String; 0]>::default());
    assert!(changed(&t, &english));
    let reset = apply(&t, "fr", &both, Change::ResetAll).unwrap();
    assert_eq!(reset.values, values(&[("cmds.en", "smiley = x\n")]));
    let stale = values(&[("cmds", "old = x\n")]);
    assert_eq!(yours(&stale, "en"), <[String; 0]>::default());
    assert_eq!(add(&stale, "en", "a"), values(&[("cmds.en", "a = x\n")]));
}

#[test]
fn a_phrase_already_a_row_is_refused_as_typed() {
    let t = task(ALL);
    let edit = |edit: TableEdit| {
        apply(
            &t,
            "en",
            &Values::new(),
            Change::Table {
                key: "cmds".into(),
                edit,
            },
        )
    };
    let dup = edit(TableEdit::Add {
        key: "New  Line".into(),
        value: "x".into(),
    });
    assert_eq!(dup, Err(Invalid::Duplicate));
    let rename = edit(TableEdit::Set {
        was: "end quote".into(),
        key: "new line".into(),
        value: "x".into(),
    });
    assert_eq!(rename, Err(Invalid::Duplicate));
    assert_eq!(
        edit(TableEdit::Add {
            key: " ".into(),
            value: "x".into()
        }),
        Err(Invalid::Required)
    );
}

#[test]
fn saying_a_shipped_row_another_way_takes_the_shipped_phrase_away() {
    let t = task(ALL);
    let a = apply(
        &t,
        "en",
        &Values::new(),
        Change::Table {
            key: "cmds".into(),
            edit: TableEdit::Set {
                was: "end quote".into(),
                key: "close it".into(),
                value: "~”".into(),
            },
        },
    )
    .unwrap();
    assert_eq!(a.values["cmds.en"], "-end quote\nclose it = ~”\n");
}

#[test]
fn a_search_appears_past_eight_options_and_finds_inside_groups() {
    let many: Vec<String> = (0..9)
        .map(|i| format!(r#"{{"key":"k{i}","type":"boolean","label":"Setting {i}"}}"#))
        .collect();
    let t = task(&format!("[{}]", many.join(",")));
    let p = page(&t, "T", &Values::new(), "en", &|_| false);
    assert!(p.searchable);
    assert!(matches(&p.rows[3], "setting 3") && !matches(&p.rows[3], "setting 4"));
    let all = view(&Values::new());
    assert!(matches(row(&all, "cmds"), "end quote"), "a row of a table");
    assert!(matches(row(&all, "some"), "why"), "a choice's help");
    let local = view(&values(&[("url", "http://localhost")]));
    assert!(matches(row(&local, "adv"), "deep"), "an option in a group");
    assert!(
        !matches(row(&all, "adv"), "deep"),
        "a hidden one is not searched"
    );
    assert!(all.searchable);
}

#[test]
fn advanced_options_go_under_more_options_and_a_secret_shows_only_whether_it_is_set() {
    let t = task(
        r#"[{"key":"a","type":"boolean","label":"A"},
                         {"key":"b","type":"boolean","label":"B","advanced":true},
                         {"key":"key","type":"secret","label":"Key"}]"#,
    );
    let p = page(&t, "T", &Values::new(), "en", &|k| k == "key");
    let keys: Vec<&str> = p.rows.iter().map(|r| r.key.as_str()).collect();
    assert_eq!(keys, ["a", "key", "more-options"]);
    assert!(matches!(
        &p.rows[2].body,
        Body::Group {
            collapsed: true,
            ..
        }
    ));
    assert_eq!(p.rows[1].body, Body::Secret { is_set: true });
    assert!(p.rows[1].changed && p.changed);
    assert_eq!(secret_keys(&t), ["key"]);
}

#[test]
fn a_table_without_rows_for_the_language_still_takes_the_users_own() {
    let mut t = task(ALL);
    t.options[8].rows.insert(
        "fr".into(),
        vec![TableRow {
            group: String::new(),
            cells: vec!["a".into(), "b".into()],
        }],
    );
    let a = apply(
        &t,
        "de",
        &Values::new(),
        Change::Table {
            key: "cmds".into(),
            edit: TableEdit::Add {
                key: "hi".into(),
                value: "x".into(),
            },
        },
    )
    .unwrap();
    assert_eq!(a.values["cmds.de"], "hi = x\n");
}

const TIDY: &str = r#"[
      {"key":"model","type":"choice","label":"Model","choices_from":"models","plugins":"task",
       "choices":[{"value":"m1","label":"Model one"},{"value":"m2","label":"Model two"}]},
      {"key":"remove","type":"table","label":"Remove these","columns":[
        {"key":"pattern","label":"Remove","required":true,"validate":{"regex_when":"regex","message":"Not valid"}},
        {"key":"where","label":"Where","type":"choice","default":"anywhere",
         "choices":[{"value":"anywhere","label":"Anywhere"},{"value":"end","label":"At the end"}]},
        {"key":"regex","label":"Regular expression","type":"boolean","default":false}]}]"#;

#[test]
fn a_choice_the_provider_lists_starts_at_its_first_and_offers_the_plugins_page() {
    let t = task(TIDY);
    let p = page(&t, "Tidy", &Values::new(), "en", &|_| false);
    let Body::Choice { selected, choices } = &row(&p, "model").body else {
        panic!()
    };
    assert_eq!((*selected, choices.len()), (0, 2));
    assert!(row(&p, "model").plugins && !row(&p, "model").changed);
    let second = apply(
        &t,
        "en",
        &Values::new(),
        Change::Set {
            key: "model".into(),
            value: "m2".into(),
        },
    )
    .unwrap();
    assert_eq!(second.values["model"], "m2");
    let first = apply(
        &t,
        "en",
        &second.values,
        Change::Set {
            key: "model".into(),
            value: "m1".into(),
        },
    )
    .unwrap();
    assert!(first.values.is_empty(), "the first listed is the default");
    let none = task(r#"[{"key":"model","type":"choice","label":"M","choices_from":"models"}]"#);
    let p = page(&none, "T", &Values::new(), "en", &|_| false);
    let Body::Choice { choices, selected } = &p.rows[0].body else {
        panic!("the model row stays so the way to Manage Plugins does")
    };
    assert_eq!(
        (choices.len(), *selected, p.rows[0].plugins),
        (1, 0, false),
        "one placeholder, nothing to choose"
    );
    assert_eq!(choices[0].0, "");
}

#[test]
fn a_command_output_is_spoken_in_words_not_escapes() {
    assert_eq!(
        output_spoken("~\\n~^"),
        "No space before, New line, No space after, Capitalise next word"
    );
    assert_eq!(output_spoken("\u{201c}~"), "\u{201c}, No space after");
    let marks = |raw: &str| myna_graphs::command_output::split_marks(raw).0;
    assert_eq!(
        mark_words(marks("\u{21e0}x\u{21e7}")),
        "No space before \u{b7} Capitalise next word"
    );
    assert_eq!(mark_words(marks("x")), "");
    assert_eq!(
        output_spoken("\\q"),
        "\\q",
        "what is not understood is read as written"
    );
}

#[test]
fn a_table_words_its_add_button_from_the_schema_and_filters_past_eight_rows() {
    let spec = |extra: &str| {
        task(&format!(
            r#"[{{"key":"t","type":"table","label":"T",{extra}
                    "columns":[{{"key":"a","label":"A","type":"string"}},
                               {{"key":"b","label":"B","type":"string","format":"command_output"}}]}}]"#
        ))
    };
    let body = |t: &Task, value: &str| {
        let p = page(
            t,
            "T",
            &Values::from([("t".to_string(), value.to_string())]),
            "en",
            &|_| false,
        );
        let Body::Table(b) = p.rows[0].body.clone() else {
            panic!()
        };
        b
    };
    let named = body(&spec(r#""add_label":"Add Phrase","#), "");
    assert_eq!(named.add_label, "Add Phrase");
    assert_eq!(
        body(&spec(""), "").add_label,
        "Add Row",
        "generic when absent"
    );
    assert!(!named.columns[0].command_output && named.columns[1].command_output);
    let rows = |n: usize| {
        use std::fmt::Write as _;
        (0..n).fold(String::new(), |mut out, i| {
            writeln!(out, "w{i} = x").unwrap();
            out
        })
    };
    assert!(
        !body(&spec(""), &rows(8)).searchable(),
        "eight is not past eight"
    );
    assert!(body(&spec(""), &rows(9)).searchable());
}

#[test]
fn a_removal_row_keeps_where_and_the_regex_flag_only_when_they_differ() {
    let t = task(TIDY);
    let edit = |values: &Values, key: &str, value: &str| {
        apply(
            &t,
            "en",
            values,
            Change::Table {
                key: "remove".into(),
                edit: TableEdit::Add {
                    key: key.into(),
                    value: value.into(),
                },
            },
        )
    };
    let a = edit(&Values::new(), "Yeah.", "end").unwrap();
    assert_eq!(a.values["remove"], "Yeah. = end\n");
    let p = page(&t, "Tidy", &a.values, "en", &|_| false);
    let Body::Table(table) = &row(&p, "remove").body else {
        panic!()
    };
    assert_eq!(table.rows[0].cells, ["Yeah.", "end", "false"]);
    assert_eq!(table.rows[0].state, State::Yours);
    assert_eq!(table.value(&["anywhere".into(), "false".into()]), "");
    assert_eq!(table.value(&["end".into(), "true".into()]), "end\ttrue");
    let b = edit(&Values::new(), "um+", "anywhere\ttrue").unwrap();
    assert_eq!(b.values["remove"], "um+ = anywhere\ttrue\n");
}

#[test]
fn an_invalid_regular_expression_is_refused_with_a_readable_reason() {
    let t = task(TIDY);
    let add = |value: &str| {
        apply(
            &t,
            "en",
            &Values::new(),
            Change::Table {
                key: "remove".into(),
                edit: TableEdit::Add {
                    key: "(oops".into(),
                    value: value.into(),
                },
            },
        )
    };
    assert!(add("end").is_ok(), "as plain text it is only a phrase");
    let Err(why) = add("end\ttrue") else {
        panic!("refused")
    };
    assert!(
        invalid_text(&why).contains("unclosed group"),
        "{}",
        invalid_text(&why)
    );
}
