#![cfg(test)]

use super::*;
use crate::processing_ui::tests::{all, installed, pump, type_keys};
use myna_control::secret_store::testing::Memory;
use myna_graphs::graphs::{Graph, GraphStep, Graphs};
use myna_graphs::text_wire::Served;

const SAMPLE: &str = r#"[
      {"key":"on","type":"boolean","label":"On","default":true},
      {"key":"pick","type":"choice","label":"Pick","default":"b",
       "choices":[{"value":"a","label":"A"},{"value":"b","label":"B"}]},
      {"key":"some","type":"set","label":"Some","default":"x y",
       "choices":[{"value":"x","label":"X"},{"value":"y","label":"Y"},{"value":"z","label":"Z"}]},
      {"key":"name","type":"string","label":"Name","default":"gemma"},
      {"key":"say","type":"text","label":"Say"},
      {"key":"n","type":"number","label":"N","min":0.5,"max":30,"step":0.5,"unit":"s","default":4},
      {"key":"url","type":"url","label":"Server"},
      {"key":"key","type":"secret","label":"API key"},
      {"key":"cmds","type":"table","label":"Commands","rows_from":"data",
       "columns":[{"key":"say","label":"You say","required":true},{"key":"types","label":"Types"}],
       "rows":{"en":[{"group":"layout","cells":["new line","~\\n~"]},{"group":"quotes","cells":["end quote","~x"]}]}},
      {"key":"adv","type":"group","label":"Advanced","collapsed":true,"options":[
         {"key":"deep","type":"boolean","label":"Deep"}]}
    ]"#;

/// A step's settings page over a made-up provider of every kind of
/// option, pushed on the setups list.
pub(crate) fn demo_page() -> (Rc<ProcessingUi>, adw::NavigationPage, Rc<StepSettings>) {
    let (ui, settings, _) = setup(&[]);
    (ui, settings.page.clone(), settings)
}

fn setup(params: &[(&str, &str)]) -> (Rc<ProcessingUi>, Rc<StepSettings>, Rc<Memory>) {
    setup_with(SAMPLE, params)
}

fn setup_with(
    sample: &str,
    params: &[(&str, &str)],
) -> (Rc<ProcessingUi>, Rc<StepSettings>, Rc<Memory>) {
    let mut step = GraphStep::new("text.demo");
    for (k, v) in params {
        step = step.with(k, v);
    }
    let graphs = Graphs {
        graphs: vec![Graph::new(
            "g",
            "Mine",
            vec![step, GraphStep::new("text.plain")],
        )],
        active: Some("g".into()),
    };
    let (ui, _page) = installed(&graphs);
    let task = |task: &str, options: &str| Task {
        task: task.into(),
        label: task.into(),
        description: "Demo.".into(),
        options: serde_json::from_str(options).unwrap(),
        ..Default::default()
    };
    *ui.served.borrow_mut() = vec![Served {
        provider: "myna-text".into(),
        models: Vec::new(),
        tasks: vec![task("text.demo", sample), task("text.plain", "[]")],
    }];
    let secrets = Rc::new(Memory::default());
    let secrets_dyn = Rc::clone(&secrets);
    let page = open_with(&ui, "g", 0, secrets_dyn).expect("a page");
    (ui, page, secrets)
}

fn named(page: &StepSettings, name: &str) -> gtk::Widget {
    let mut widgets = Vec::new();
    all(page.content.upcast_ref(), &mut widgets);
    widgets
        .into_iter()
        .find(|w| w.widget_name() == name)
        .unwrap_or_else(|| panic!("no widget {name}"))
}

fn stored(ui: &ProcessingUi) -> BTreeMap<String, String> {
    ui.processing().graph("g").unwrap().steps[0].params.clone()
}

#[test]
fn custom_editors_dispatch_only_registered_ids_and_use_standard_validation() {
    crate::ui::on_gtk_thread(|| {
        let sample = r#"[
          {"key":"template","type":"custom","widget":"demo.template",
           "label":"Template","help":"Edit the template","default":"ok default",
           "validate":{"pattern":"^ok","message":"Start with ok"}},
          {"key":"future","type":"custom","widget":"missing.editor","label":"Future"},
          {"key":"group","type":"group","label":"Group","options":[
            {"key":"nested","type":"custom","widget":"missing.editor","label":"Nested"}]}
        ]"#;
        let (ui, omitted, secrets) = setup_with(
            sample,
            &[("future", "retained"), ("nested", "also retained")],
        );
        assert!(!all_named(&omitted, "opt-template"));
        assert!(!named(&omitted, "opt-reset-all").is_sensitive());
        assert!(!omitted.view().searchable);
        omitted.change(Change::ResetAll).unwrap();
        assert_eq!(stored(&ui)["future"], "retained");
        assert_eq!(stored(&ui)["nested"], "also retained");
        let mut editors = CustomEditors::new();
        editors.insert(
            "demo.template".into(),
            Rc::new(|row, apply| {
                let model::Body::Custom { value, .. } = &row.body else {
                    panic!("custom body")
                };
                let entry = adw::EntryRow::builder()
                    .title(&row.title)
                    .text(value)
                    .show_apply_button(true)
                    .build();
                entry.connect_apply(move |entry| {
                    if apply(entry.text().to_string()).is_err() {
                        entry.add_css_class("error");
                    }
                });
                entry.upcast()
            }),
        );
        let page = open_with_editors(&ui, "g", 0, secrets, editors).unwrap();
        assert!(!all_named(&page, "opt-future"));
        assert!(!all_named(&page, "opt-nested"));
        assert!(!named(&page, "opt-reset-all").is_sensitive());
        let entry = named(&page, "opt-template")
            .downcast::<adw::EntryRow>()
            .unwrap();
        assert_eq!(entry.text(), "ok default");
        entry.set_text("bad");
        entry.emit_by_name::<()>("apply", &[]);
        assert!(entry.has_css_class("error"));
        assert!(!stored(&ui).contains_key("template"));
        entry.set_text("ok changed");
        entry.emit_by_name::<()>("apply", &[]);
        assert_eq!(stored(&ui)["template"], "ok changed");
        assert_eq!(stored(&ui)["future"], "retained");
        page.change(Change::ResetAll).unwrap();
        assert_eq!(stored(&ui)["future"], "retained");
        assert_eq!(stored(&ui)["nested"], "also retained");
        assert!(!named(&page, "opt-reset-all").is_sensitive());
        assert!(!stored(&ui).contains_key("template"));
        assert_eq!(
            named(&page, "opt-template")
                .downcast::<adw::EntryRow>()
                .unwrap()
                .text(),
            "ok default"
        );
    });
}

#[test]
fn custom_editors_keep_accessibility_metadata_without_descriptor_text() {
    crate::ui::on_gtk_thread(|| {
        let sample = r#"[{"key":"custom","type":"custom","widget":"demo","label":""}]"#;
        let (ui, _, secrets) = setup_with(sample, &[]);
        let description = gtk::Label::new(Some("Editor instructions"));
        let mut editors = CustomEditors::new();
        editors.insert(
            "demo".into(),
            Rc::new(move |_, _| {
                let entry = gtk::Entry::new();
                entry.update_relation(&[gtk::accessible::Relation::DescribedBy(&[
                    description.upcast_ref()
                ])]);
                entry.upcast()
            }),
        );
        let page = open_with_editors(&ui, "g", 0, secrets, editors).unwrap();
        let entry = named(&page, "opt-custom");
        assert!(gtk::test_accessible_has_relation(
            &entry,
            gtk::AccessibleRelation::DescribedBy
        ));
        assert!(!gtk::test_accessible_has_property(
            &entry,
            gtk::AccessibleProperty::Label
        ));
        assert!(!gtk::test_accessible_has_property(
            &entry,
            gtk::AccessibleProperty::Description
        ));
    });
}

#[test]
fn the_page_keeps_working_when_the_caller_lets_go_of_it() {
    crate::ui::on_gtk_thread(|| {
        let (ui, page, _) = setup(&[]);
        let content = page.content.clone();
        drop(page);
        let mut widgets = Vec::new();
        all(content.upcast_ref(), &mut widgets);
        let on = widgets
            .into_iter()
            .find(|w| w.widget_name() == "opt-on")
            .unwrap()
            .downcast::<adw::SwitchRow>()
            .unwrap();
        on.set_active(false);
        assert_eq!(stored(&ui)["on"], "false");
    });
}

#[test]
fn a_sample_schema_of_every_type_is_drawn_as_its_row() {
    crate::ui::on_gtk_thread(|| {
        let (_ui, page, _) = setup(&[]);
        assert!(named(&page, "opt-on").is::<adw::SwitchRow>());
        assert!(named(&page, "opt-pick").is::<adw::ComboRow>());
        assert!(named(&page, "opt-some").is::<adw::ExpanderRow>());
        assert!(named(&page, "opt-name").is::<adw::EntryRow>());
        assert!(named(&page, "opt-say").is::<adw::PreferencesRow>());
        assert!(named(&page, "opt-n").is::<adw::SpinRow>());
        assert!(named(&page, "opt-url").is::<adw::EntryRow>());
        assert!(named(&page, "opt-key").is::<adw::PasswordEntryRow>());
        assert!(named(&page, "opt-cmds").is::<adw::ExpanderRow>());
        assert!(named(&page, "opt-adv").is::<adw::ExpanderRow>());
        assert!(
            !named(&page, "opt-adv")
                .downcast::<adw::ExpanderRow>()
                .unwrap()
                .is_expanded()
        );
        assert!(named(&page, "opt-cmds-new_line-say").is::<gtk::Entry>());
        assert!(named(&page, "opt-some-z").is::<adw::SwitchRow>());
        assert!(page.search_group.is_visible(), "ten settings: a search");
        assert!(
            !named(&page, "opt-reset-all").is_sensitive(),
            "nothing to reset yet"
        );
    });
}

#[test]
fn a_switch_applies_at_once_shows_changed_and_its_reset_puts_it_back() {
    crate::ui::on_gtk_thread(|| {
        let (ui, page, _) = setup(&[("to", "fr")]);
        let switch = named(&page, "opt-on").downcast::<adw::SwitchRow>().unwrap();
        switch.set_active(false);
        assert_eq!(stored(&ui)["on"], "false");
        assert_eq!(stored(&ui)["to"], "fr", "the step's own param stays");
        let reset = named(&page, "opt-on-reset");
        let name = reset.clone().downcast::<gtk::Button>().unwrap();
        assert!(name.tooltip_text().is_some());
        assert!(named(&page, "opt-reset-all").is_sensitive());
        name.emit_clicked();
        assert!(!stored(&ui).contains_key("on"));
    });
}

#[test]
fn a_rejected_value_is_marked_and_never_stored() {
    crate::ui::on_gtk_thread(|| {
        let (ui, page, _) = setup(&[]);
        let url = named(&page, "opt-url").downcast::<adw::EntryRow>().unwrap();
        url.set_text("not a url");
        url.emit_by_name::<()>("apply", &[]);
        assert!(!stored(&ui).contains_key("url"));
        assert!(url.has_css_class("error"));
        url.set_text("https://example.com");
        url.emit_by_name::<()>("apply", &[]);
        assert_eq!(stored(&ui)["url"], "https://example.com");
    });
}

#[test]
fn a_set_member_toggles_without_disturbing_the_others() {
    crate::ui::on_gtk_thread(|| {
        let (ui, page, _) = setup(&[]);
        let z = named(&page, "opt-some-z")
            .downcast::<adw::SwitchRow>()
            .unwrap();
        z.set_active(true);
        assert_eq!(stored(&ui)["some"], "x y z");
        let x = named(&page, "opt-some-x")
            .downcast::<adw::SwitchRow>()
            .unwrap();
        x.set_active(false);
        assert_eq!(stored(&ui)["some"], "y z");
    });
}

#[test]
fn a_table_row_edits_in_place_and_stores_only_the_difference() {
    crate::ui::on_gtk_thread(|| {
        let (ui, page, _) = setup(&[]);
        let types = named(&page, "opt-cmds-new_line-types")
            .downcast::<gtk::Entry>()
            .unwrap();
        types.set_text("~\\n\\n~");
        types.emit_activate();
        assert_eq!(stored(&ui)["cmds.en"], "[layout]\nnew line = ~\\n\\n~\n");
        named(&page, "opt-cmds-end_quote-delete")
            .downcast::<gtk::Button>()
            .unwrap()
            .emit_clicked();
        assert!(stored(&ui)["cmds.en"].starts_with("-end quote\n"));
        named(&page, "opt-cmds-end_quote-restore")
            .downcast::<gtk::Button>()
            .unwrap()
            .emit_clicked();
        assert_eq!(stored(&ui)["cmds.en"], "[layout]\nnew line = ~\\n\\n~\n");
        named(&page, "opt-cmds-new_line-reset")
            .downcast::<gtk::Button>()
            .unwrap()
            .emit_clicked();
        assert!(
            !stored(&ui).contains_key("cmds.en"),
            "nothing differs, nothing stored"
        );
    });
}

const COMMANDS: &str = r#"[
      {"key":"cmds","type":"table","label":"Commands","add_label":"Add Command",
       "columns":[{"key":"say","label":"You say","required":true},
                  {"key":"types","label":"Myna types","format":"command_output"}]}
    ]"#;

fn labels_under(widget: &gtk::Widget) -> Vec<String> {
    let mut all_widgets = Vec::new();
    all(widget, &mut all_widgets);
    all_widgets
        .iter()
        .filter_map(|w| {
            w.downcast_ref::<gtk::Label>()
                .map(|l| l.label().to_string())
        })
        .collect()
}

#[test]
fn a_command_output_says_its_spacing_in_words_and_edits_it_with_switches() {
    crate::ui::on_gtk_thread(|| {
        let (ui, page, _) = setup_with(
            COMMANDS,
            &[("cmds", "a = ~\\n~^\nb = \\u0041\nc = \u{201c}~\n")],
        );
        let shown = labels_under(&named(&page, "opt-cmds-a-types"));
        assert!(shown.contains(&"\u{23ce}".to_string()), "{shown:?}");
        assert!(
            shown.contains(
                &"No space before \u{b7} No space after \u{b7} Capitalise next word".to_string()
            ),
            "spacing in words: {shown:?}"
        );
        assert!(
            !shown
                .iter()
                .any(|t| t.contains('\\') || t.contains('\u{21e0}') || t.contains('\u{21e2}')),
            "no escape or arrow in view: {shown:?}"
        );
        let quote = labels_under(&named(&page, "opt-cmds-c-types"));
        assert!(
            quote.contains(&"\u{201c}".to_string())
                && quote.contains(&"No space after".to_string()),
            "{quote:?}"
        );
        let entry = named(&page, "opt-cmds-a-types-entry")
            .downcast::<gtk::Entry>()
            .unwrap();
        assert_eq!(entry.text(), "\u{23ce}", "marks are switches, not glyphs");
        let switch = |name: &str| {
            named(&page, &format!("opt-cmds-a-types-{name}"))
                .downcast::<gtk::CheckButton>()
                .unwrap()
        };
        assert!(switch("before").is_active() && switch("after").is_active());
        assert!(switch("capital").is_active());
        assert_eq!(switch("capital").label().unwrap(), "Capitalise next word");
        switch("capital").set_active(false);
        entry.set_text("\u{b6}");
        entry.emit_activate();
        assert_eq!(
            stored(&ui)["cmds"],
            "a = ~\\n\\n~\nb = \\u0041\nc = \u{201c}~\n"
        );
        let plain = named(&page, "opt-cmds-b-types-entry")
            .downcast::<gtk::Entry>()
            .unwrap();
        assert_eq!(
            plain.text(),
            "\\u0041",
            "a text that would change is shown as written"
        );
        assert!(
            named(&page, "opt-cmds-b-types")
                .downcast_ref::<gtk::Stack>()
                .is_some()
                && !all_named(&page, "opt-cmds-b-types-before"),
            "no switches beside a text shown as written"
        );
    });
}

fn all_named(page: &StepSettings, name: &str) -> bool {
    let mut widgets = Vec::new();
    all(page.content.upcast_ref(), &mut widgets);
    widgets.iter().any(|w| w.widget_name() == name)
}

#[test]
fn a_table_has_column_headers_its_own_add_label_and_a_filter_only_past_eight_rows() {
    crate::ui::on_gtk_thread(|| {
        let (_, page, _) = setup_with(COMMANDS, &[]);
        let mut all_widgets = Vec::new();
        all(page.content.upcast_ref(), &mut all_widgets);
        let labels = labels_under(page.content.upcast_ref());
        assert!(
            labels.contains(&"You say".to_string()),
            "header: {labels:?}"
        );
        assert!(labels.contains(&"Myna types".to_string()));
        assert!(
            all_widgets.iter().all(|w| !w.is::<gtk::SearchEntry>()
                || w.widget_name() == "opt-search"
                || !w.is_ancestor(&named(&page, "opt-cmds"))),
            "no table filter for an empty table"
        );
        let add = named(&page, "opt-cmds-add");
        assert_eq!(
            add.downcast_ref::<adw::ActionRow>().unwrap().title(),
            "Add Command"
        );
        let many = (0..9).fold(String::new(), |mut out, i| {
            use std::fmt::Write as _;
            writeln!(out, "w{i} = x").unwrap();
            out
        });
        let (_, many_page, _) = setup_with(COMMANDS, &[("cmds", &many)]);
        let mut found = Vec::new();
        all(many_page.content.upcast_ref(), &mut found);
        assert!(
            found.iter().any(
                |w| w.is::<gtk::SearchEntry>() && w.is_ancestor(&named(&many_page, "opt-cmds"))
            ),
            "nine rows get a filter"
        );
    });
}

const GROUPED: &str = r#"[
      {"key":"groups","type":"set","label":"Listen for","default":"layout",
       "choices":[{"value":"layout","label":"New lines"},{"value":"quotes","label":"Quotes"}]},
      {"key":"cmds","type":"table","label":"Commands","rows_from":"data","group_by":"groups",
       "columns":[{"key":"say","label":"You say"},{"key":"types","label":"Types"}],
       "rows":{"en":[
         {"group":"layout","cells":["new line","~\\n~"]},
         {"group":"quotes","cells":["open quote","“~"]},
         {"group":"quotes","cells":["end quote","~”"]}]}}
    ]"#;

fn heading(page: &StepSettings, group: &str) -> adw::PreferencesRow {
    named(page, &format!("opt-cmds-group-{group}"))
        .downcast::<adw::PreferencesRow>()
        .unwrap()
}

#[test]
fn rows_sit_under_their_group_and_a_group_not_listened_for_says_off() {
    crate::ui::on_gtk_thread(|| {
        let (_ui, page, _) = setup_with(GROUPED, &[]);
        assert_eq!(heading(&page, "layout").title(), "New lines");
        assert_eq!(heading(&page, "quotes").title(), "Quotes, Off");
        let labels = labels_under(heading(&page, "quotes").upcast_ref());
        assert_eq!(labels, ["Quotes", "Off"]);
        let line = |say: &str| named(&page, &format!("opt-cmds-{}-say", say.replace(' ', "_")));
        let rows = |w: &gtk::Widget| w.ancestor(adw::PreferencesRow::static_type()).unwrap();
        assert!(rows(&line("open quote")).opacity() < 1.0);
        assert_eq!(rows(&line("new line")).opacity(), 1.0);
        page.change(Change::Set {
            key: "groups".into(),
            value: "layout quotes".into(),
        })
        .unwrap();
        assert_eq!(heading(&page, "quotes").title(), "Quotes");
        let line = named(&page, "opt-cmds-open_quote-say");
        let row = line.ancestor(adw::PreferencesRow::static_type()).unwrap();
        assert_eq!(row.opacity(), 1.0);
    });
}

#[test]
fn a_new_row_is_added_and_a_duplicate_is_flagged_as_typed() {
    crate::ui::on_gtk_thread(|| {
        let (ui, page, _) = setup(&[]);
        named(&page, "opt-cmds-add")
            .downcast::<adw::ActionRow>()
            .unwrap()
            .emit_by_name::<()>("activated", &[]);
        let say = named(&page, "opt-cmds-new-say")
            .downcast::<gtk::Entry>()
            .unwrap();
        let types = named(&page, "opt-cmds-new-types")
            .downcast::<gtk::Entry>()
            .unwrap();
        say.set_text("New line");
        types.set_text("x");
        named(&page, "opt-cmds-new-add")
            .downcast::<gtk::Button>()
            .unwrap()
            .emit_clicked();
        assert!(!stored(&ui).contains_key("cmds.en"));
        assert!(say.has_css_class("error"));
        say.set_text("smiley");
        types.set_text("🙂");
        named(&page, "opt-cmds-new-add")
            .downcast::<gtk::Button>()
            .unwrap()
            .emit_clicked();
        assert_eq!(stored(&ui)["cmds.en"], "smiley = 🙂\n");
        assert!(named(&page, "opt-cmds-smiley-say").is::<gtk::Entry>());
    });
}

/// `page` on screen, so its widgets can hold focus.
fn shown(ui: &Rc<ProcessingUi>, page: &StepSettings) -> gtk::Window {
    shown_at(ui, page, 900)
}

/// `shown`, with the window `height` tall from the first map. Resizing a
/// window that is already up waits on the display server, which a loaded
/// machine can take longer over than a test is willing to.
fn shown_at(ui: &Rc<ProcessingUi>, page: &StepSettings, height: i32) -> gtk::Window {
    let nav = ui.nav();
    let window = gtk::Window::builder()
        .child(&nav)
        .default_width(800)
        .default_height(height)
        .build();
    window.present();
    pump(500);
    assert_eq!(nav.visible_page().as_ref(), Some(&page.page));
    window
}

/// Focus field `name` with the caret at its end, as a click there does.
fn click_into(page: &StepSettings, name: &str) {
    let mut inside = vec![named(page, name)];
    all(&named(page, name), &mut inside);
    let field = inside
        .into_iter()
        .find_map(|w| w.downcast::<gtk::Text>().ok())
        .expect("a text field");
    assert!(field.grab_focus_without_selecting(), "{name} takes focus");
    field.set_position(-1);
    pump(100);
}

/// The text field of `name` as the page draws it now.
fn text_of(page: &StepSettings, name: &str) -> String {
    named(page, name)
        .downcast::<gtk::Editable>()
        .unwrap()
        .text()
        .into()
}

#[test]
fn typing_goes_into_a_new_command_row_at_once() {
    crate::ui::on_gtk_thread(|| {
        let (ui, page, _) = setup(&[]);
        let window = shown(&ui, &page);
        named(&page, "opt-cmds-add")
            .downcast::<adw::ActionRow>()
            .unwrap()
            .emit_by_name::<()>("activated", &[]);
        pump(200);
        type_keys(&window, "smiley");
        assert_eq!(text_of(&page, "opt-cmds-new-say"), "smiley");
        window.destroy();
    });
}

#[test]
fn tab_after_renaming_a_phrase_keeps_typing_in_the_row() {
    crate::ui::on_gtk_thread(|| {
        let (ui, page, _) = setup(&[("cmds.en", "smiley = x\n")]);
        let window = shown(&ui, &page);
        click_into(&page, "opt-cmds-smiley-say");
        type_keys(&window, "s");
        window.child_focus(gtk::DirectionType::TabForward);
        pump(200);
        // Tab selects the next field's text, so this replaces it.
        type_keys(&window, "yz");
        assert_eq!(text_of(&page, "opt-cmds-smileys-types"), "yz");
        window.destroy();
    });
}

/// The shipped commands table, whose second column is not a plain entry.
#[test]
fn tab_after_renaming_a_command_stays_on_its_row() {
    crate::ui::on_gtk_thread(|| {
        let sample = SAMPLE.replace(
            r#""label":"Types"}"#,
            r#""label":"Types","command_output":true}"#,
        );
        let (ui, page, _) = setup_with(&sample, &[("cmds.en", "smiley = x\n")]);
        let window = shown(&ui, &page);
        click_into(&page, "opt-cmds-smiley-say");
        type_keys(&window, "s");
        window.child_focus(gtk::DirectionType::TabForward);
        pump(200);
        // Long enough for GTK to move focus off a widget that is gone.
        pump(1000);
        let cell = named(&page, "opt-cmds-smileys-types");
        let focus = GtkWindowExt::focus(&window).expect("focus");
        assert!(focus.is_ancestor(&cell), "focus is on {focus:?}");
        window.destroy();
    });
}

/// Run the main loop until `done`, which a fixed pump cannot promise on a
/// loaded machine.
fn until(what: &str, done: impl Fn() -> bool) {
    let context = glib::MainContext::default();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !done() {
        assert!(std::time::Instant::now() < end, "never happened: {what}");
        if !context.iteration(false) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

#[test]
fn a_scroll_waits_for_the_page_to_grow_tall_enough() {
    crate::ui::on_gtk_thread(|| {
        let page = gtk::Adjustment::new(0.0, 0.0, 100.0, 1.0, 10.0, 50.0);
        let before_the_layout = gtk::Adjustment::new(0.0, 0.0, 100.0, 1.0, 10.0, 50.0);
        before_the_layout.set_value(200.0);
        assert_eq!(
            before_the_layout.value(),
            50.0,
            "setting it on the short page, as the redraw once did, stops at the old end"
        );
        focus::scroll_back(&page, 200.0);
        assert_eq!(page.value(), 0.0, "a page this short cannot reach it");
        page.set_upper(400.0);
        assert_eq!(page.value(), 200.0);
        page.set_value(30.0);
        page.set_upper(500.0);
        assert_eq!(page.value(), 30.0, "the wait ends once it has scrolled");
    });
}

#[test]
fn a_scroll_to_a_reachable_place_is_immediate() {
    crate::ui::on_gtk_thread(|| {
        let page = gtk::Adjustment::new(0.0, 0.0, 400.0, 1.0, 10.0, 50.0);
        focus::scroll_back(&page, 200.0);
        assert_eq!(page.value(), 200.0);
    });
}

#[test]
fn a_redraw_stays_scrolled_where_it_was() {
    crate::ui::on_gtk_thread(|| {
        let (ui, page, _) = setup(&[]);
        let window = shown_at(&ui, &page, 300);
        let scroll = scrolled(page.content.upcast_ref()).expect("a scrolled page");
        let adjustment = scroll.vadjustment();
        // A page that still fits clamps the scroll to the top.
        until("the page scrolls by more than 200", || {
            adjustment.upper() > adjustment.page_size() + 200.0
        });
        adjustment.set_value(200.0);
        until("the page rests where it was scrolled", || {
            (adjustment.value() - 200.0).abs() < 0.5
        });
        click_into(&page, "opt-url");
        until("the field is scrolled into view", || {
            adjustment.value() > 0.0
        });
        let before = adjustment.value();
        page.change(Change::Set {
            key: "on".into(),
            value: "false".into(),
        })
        .unwrap();
        pump(500);
        let now = scroll.vadjustment();
        assert_eq!(
            now.value(),
            before,
            "upper {}, page {}, lower {}",
            now.upper(),
            now.page_size(),
            now.lower()
        );
        window.destroy();
    });
}

#[test]
fn applying_a_text_setting_keeps_the_caret_in_it() {
    crate::ui::on_gtk_thread(|| {
        let (ui, page, _) = setup(&[]);
        let window = shown(&ui, &page);
        click_into(&page, "opt-name");
        type_keys(&window, "1");
        // Enter.
        GtkWindowExt::focus(&window)
            .unwrap()
            .emit_by_name::<()>("activate", &[]);
        pump(200);
        assert_eq!(stored(&ui)["name"], "gemma1");
        type_keys(&window, "2");
        assert_eq!(text_of(&page, "opt-name"), "gemma12");
        window.destroy();
    });
}

#[test]
fn stepping_a_number_keeps_focus_in_it() {
    crate::ui::on_gtk_thread(|| {
        let (ui, page, _) = setup(&[]);
        let window = shown(&ui, &page);
        click_into(&page, "opt-n");
        named(&page, "opt-n")
            .downcast::<adw::SpinRow>()
            .unwrap()
            .set_value(5.0);
        pump(200);
        assert_eq!(stored(&ui)["n"], "5.0");
        assert_eq!(page.focus_name().as_deref(), Some("opt-n"));
        window.destroy();
    });
}

#[test]
fn a_secret_goes_to_the_keyring_and_never_to_the_graph() {
    crate::ui::on_gtk_thread(|| {
        let (ui, page, keyring) = setup(&[]);
        let entry = named(&page, "opt-key")
            .downcast::<adw::PasswordEntryRow>()
            .unwrap();
        entry.set_text("s3cret");
        entry.emit_by_name::<()>("apply", &[]);
        assert_eq!(keyring.0.borrow().len(), 1);
        assert_eq!(keyring.0.borrow()[0].0.key, "key");
        let graph = serde_json::to_string(&ui.processing().graph("g").unwrap().steps).unwrap();
        assert!(!graph.contains("s3cret"));
        assert!(
            named(&page, "opt-key-reset").is::<gtk::Button>(),
            "set, so it can be reset"
        );
        named(&page, "opt-key-reset")
            .downcast::<gtk::Button>()
            .unwrap()
            .emit_clicked();
        assert!(keyring.0.borrow().is_empty());
    });
}

#[test]
fn reset_all_puts_every_setting_back_and_leaves_the_steps_own() {
    crate::ui::on_gtk_thread(|| {
        let (ui, page, _) = setup(&[("on", "false"), ("n", "9"), ("to", "fr")]);
        named(&page, "opt-reset-all")
            .downcast::<gtk::Button>()
            .unwrap()
            .emit_clicked();
        assert_eq!(
            stored(&ui),
            BTreeMap::from([("to".to_owned(), "fr".to_owned())])
        );
    });
}

#[test]
fn the_editor_offers_a_steps_settings_only_when_it_has_some() {
    crate::ui::on_gtk_thread(|| {
        let (ui, page, _) = setup(&[]);
        drop(page);
        crate::graph_editor_ui::open(&ui, "g");
        let (button, none) = {
            let editor = ui.editor().unwrap();
            let page = &editor.page;
            let mut widgets = Vec::new();
            all(page.upcast_ref(), &mut widgets);
            let find = |name: &str| widgets.iter().find(|w| w.widget_name() == name).cloned();
            (find("step-0-settings"), find("step-1-settings"))
        };
        let button = button.expect("a Settings button");
        assert!(none.is_none(), "a step without options has none");
        button.downcast::<gtk::Button>().unwrap().emit_clicked();
        let visible = ui.nav().visible_page().unwrap();
        assert_eq!(visible.title(), "text.demo");
    });
}

const TIDY: &str = r#"[
      {"key":"model","type":"choice","label":"Model","choices_from":"models","plugins":"task",
       "choices":[{"value":"m1","label":"Model one"},{"value":"m2","label":"Model two"}]},
      {"key":"remove","type":"table","label":"Remove these","columns":[
        {"key":"pattern","label":"Remove","required":true,"validate":{"regex_when":"regex","message":"Not valid"}},
        {"key":"where","label":"Where","type":"choice","default":"anywhere",
         "choices":[{"value":"anywhere","label":"Anywhere"},{"value":"end","label":"At the end"}]},
        {"key":"regex","label":"Regular expression","type":"boolean","default":false}]}]"#;

fn tidy(params: &[(&str, &str)]) -> (Rc<ProcessingUi>, Rc<StepSettings>) {
    let mut step = GraphStep::new("text.demo");
    for (k, v) in params {
        step = step.with(k, v);
    }
    let graphs = Graphs {
        graphs: vec![Graph::new("g", "Mine", vec![step])],
        active: Some("g".into()),
    };
    let (ui, _page) = installed(&graphs);
    let task = Task {
        task: "text.demo".into(),
        label: "Tidy".into(),
        description: "Demo.".into(),
        options: serde_json::from_str(TIDY).unwrap(),
        ..Default::default()
    };
    *ui.served.borrow_mut() = vec![Served {
        provider: "myna-text".into(),
        models: Vec::new(),
        tasks: vec![task],
    }];
    let page = open_with(&ui, "g", 0, Rc::new(Memory::default())).expect("a page");
    (ui, page)
}

#[test]
fn a_removal_is_added_with_its_place_and_a_bad_regular_expression_is_flagged_in_its_row() {
    crate::ui::on_gtk_thread(|| {
        let (ui, page) = tidy(&[]);
        assert!(named(&page, "opt-model").is::<adw::ComboRow>());
        assert!(named(&page, "opt-manage-plugins").is::<gtk::Button>());
        named(&page, "opt-remove-add")
            .downcast::<adw::ActionRow>()
            .unwrap()
            .emit_by_name::<()>("activated", &[]);
        let say = named(&page, "opt-remove-new-pattern")
            .downcast::<gtk::Entry>()
            .unwrap();
        let place = named(&page, "opt-remove-new-where")
            .downcast::<gtk::DropDown>()
            .unwrap();
        let regex = named(&page, "opt-remove-new-regex")
            .downcast::<gtk::CheckButton>()
            .unwrap();
        say.set_text("(oops");
        regex.set_active(true);
        named(&page, "opt-remove-new-add")
            .downcast::<gtk::Button>()
            .unwrap()
            .emit_clicked();
        assert!(!stored(&ui).contains_key("remove"));
        assert!(say.has_css_class("error"));
        regex.set_active(false);
        say.set_text("Yeah.");
        place.set_selected(1);
        named(&page, "opt-remove-new-add")
            .downcast::<gtk::Button>()
            .unwrap()
            .emit_clicked();
        assert_eq!(stored(&ui)["remove"], "Yeah. = end\n");
        let shown = named(&page, "opt-remove-Yeah.-where")
            .downcast::<gtk::DropDown>()
            .unwrap();
        assert_eq!(shown.selected(), 1);
        shown.set_selected(0);
        assert_eq!(stored(&ui)["remove"], "Yeah. = \n");
    });
}

#[test]
fn choosing_another_model_stores_it_and_the_first_is_no_change() {
    crate::ui::on_gtk_thread(|| {
        let (ui, page) = tidy(&[]);
        let combo = named(&page, "opt-model")
            .downcast::<adw::ComboRow>()
            .unwrap();
        combo.set_selected(1);
        assert_eq!(stored(&ui)["model"], "m2");
        let combo = named(&page, "opt-model")
            .downcast::<adw::ComboRow>()
            .unwrap();
        combo.set_selected(0);
        assert!(!stored(&ui).contains_key("model"));
    });
}

#[test]
fn a_table_is_one_tab_stop_with_arrows_between_its_cells() {
    crate::ui::on_gtk_thread(|| {
        let (ui, page) = tidy(&[("remove", "um = \nuh = end\nerm = \n")]);
        let window = shown(&ui, &page);
        let table = named(&page, "opt-remove");
        let mut stops = Vec::new();
        table::cell_stops(&table, &mut stops);
        assert_eq!(
            stops.len(),
            12,
            "a text, a drop-down, a check and a menu per row"
        );
        let press = |key, shift| table::table_key(&table, key, shift);
        let focused = || RootExt::focus(&window).unwrap();
        let name = || focused().widget_name().to_string();
        let mut all_w = Vec::new();
        all(table.upcast_ref(), &mut all_w);
        let head = all_w.iter().find(|w| w.is::<adw::ActionRow>()).unwrap();
        assert!(head.grab_focus());
        press(gtk::gdk::Key::Down, false);
        assert_eq!(focused(), stops[0], "Down from the header enters the rows");
        press(gtk::gdk::Key::Down, false);
        assert_eq!(focused(), stops[1]);
        press(gtk::gdk::Key::Up, false);
        assert_eq!(focused(), stops[0]);
        press(gtk::gdk::Key::Tab, false);
        assert_eq!(name(), "opt-remove-add", "one Tab leaves the rows for Add");
        press(gtk::gdk::Key::Tab, false);
        assert_eq!(name(), "opt-reset-all", "and Add goes on past the table");
        stops[5].grab_focus();
        press(gtk::gdk::Key::ISO_Left_Tab, true);
        assert_eq!(name(), "opt-remove-reset", "Shift+Tab leaves the rows");
        press(gtk::gdk::Key::ISO_Left_Tab, true);
        assert_eq!(&focused(), head);
        press(gtk::gdk::Key::ISO_Left_Tab, true);
        assert_eq!(
            name(),
            "opt-manage-plugins",
            "and the header goes on before the table"
        );
    });
}
