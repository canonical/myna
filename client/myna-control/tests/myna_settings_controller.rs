#![expect(clippy::unwrap_used, reason = "integration test helpers")]

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use myna_control::domain::{
    ClientSetting, ClientSettingKey, ClientSettingMetadata, ClientSettingValue, SettingRange,
};
use myna_control::myna_settings::{
    DebouncedTextCommit, ListEntryError, ListLimits, MynaSettingsController, PageState, Placement,
    SettingsEvent, WidgetKind, add_list_entry, choice_display_label, remove_list_entry,
    widget_plan,
};
use myna_control::ports::{
    ClientSettings, ClientSettingsCallback, ClientSettingsError, ClientSettingsSubscription,
};

#[derive(Default)]
struct FakeSettings {
    rows: RefCell<Vec<ClientSettingMetadata>>,
    values: RefCell<BTreeMap<String, ClientSettingValue>>,
    /// Keys holding a user value; the rest read their schema default.
    user_keys: RefCell<BTreeSet<String>>,
    callbacks: RefCell<Vec<ClientSettingsCallback>>,
    writes: RefCell<Vec<(String, ClientSettingValue)>>,
    list_error: RefCell<Option<ClientSettingsError>>,
    write_error: RefCell<Option<ClientSettingsError>>,
}

struct FakeSubscription;
impl ClientSettingsSubscription for FakeSubscription {}

impl FakeSettings {
    fn with_rows(rows: Vec<ClientSettingMetadata>) -> Rc<Self> {
        let values = rows
            .iter()
            .map(|row| (row.key().as_str().to_owned(), row.current_value().clone()))
            .collect();
        Rc::new(Self {
            rows: RefCell::new(rows),
            values: RefCell::new(values),
            ..Self::default()
        })
    }

    fn with_user_values(rows: Vec<ClientSettingMetadata>, keys: &[&str]) -> Rc<Self> {
        let fake = Self::with_rows(rows);
        fake.user_keys
            .borrow_mut()
            .extend(keys.iter().map(ToString::to_string));
        fake
    }

    /// `myna.config reset <key>`: the user value goes and the default shows.
    fn external_reset(&self, key: &str) {
        self.user_keys.borrow_mut().remove(key);
        let default = self
            .rows
            .borrow()
            .iter()
            .find(|row| row.key().as_str() == key)
            .unwrap()
            .default_value()
            .clone();
        self.notify(key, default);
    }

    fn external_change(&self, key: &str, value: ClientSettingValue) {
        self.user_keys.borrow_mut().insert(key.to_owned());
        self.notify(key, value);
    }

    fn notify(&self, key: &str, value: ClientSettingValue) {
        self.values
            .borrow_mut()
            .insert(key.to_owned(), value.clone());
        let change = ClientSetting::new(ClientSettingKey::new(key).unwrap(), value).unwrap();
        for callback in self.callbacks.borrow().iter() {
            callback(change.clone());
        }
    }
}

impl ClientSettings for FakeSettings {
    fn list(&self) -> Result<Vec<ClientSettingMetadata>, ClientSettingsError> {
        if let Some(error) = self.list_error.borrow_mut().take() {
            Err(error)
        } else {
            Ok(self.rows.borrow().clone())
        }
    }

    fn get(&self, key: &str) -> Result<ClientSettingValue, ClientSettingsError> {
        self.values
            .borrow()
            .get(key)
            .cloned()
            .ok_or_else(|| ClientSettingsError::UnknownKey {
                key: key.to_owned(),
            })
    }

    fn set(&self, key: &str, value: ClientSettingValue) -> Result<(), ClientSettingsError> {
        self.writes
            .borrow_mut()
            .push((key.to_owned(), value.clone()));
        if let Some(error) = self.write_error.borrow_mut().take() {
            return Err(error);
        }
        self.values.borrow_mut().insert(key.to_owned(), value);
        self.user_keys.borrow_mut().insert(key.to_owned());
        Ok(())
    }

    fn has_user_value(&self, key: &str) -> Result<bool, ClientSettingsError> {
        Ok(self.user_keys.borrow().contains(key))
    }

    fn subscribe(
        &self,
        callback: ClientSettingsCallback,
    ) -> Result<Box<dyn ClientSettingsSubscription>, ClientSettingsError> {
        self.callbacks.borrow_mut().push(callback);
        Ok(Box::new(FakeSubscription))
    }
}

fn metadata(
    key: &str,
    value: ClientSettingValue,
    range: SettingRange,
    writable: bool,
) -> ClientSettingMetadata {
    ClientSettingMetadata::new(
        ClientSettingKey::new(key).unwrap(),
        Some(format!("{key} summary")),
        Some(format!("{key} description")),
        value.clone(),
        range,
        value,
        writable,
    )
}

fn rows() -> Vec<ClientSettingMetadata> {
    vec![
        metadata(
            "streaming-mode",
            ClientSettingValue::Choice("streaming".into()),
            SettingRange::Choices(vec!["streaming".into(), "batch".into()]),
            true,
        ),
        metadata(
            "language",
            ClientSettingValue::Text(String::new()),
            SettingRange::Unrestricted,
            true,
        ),
    ]
}

fn load_controller(fake: &Rc<FakeSettings>) -> Rc<MynaSettingsController> {
    let settings = Rc::clone(fake);
    MynaSettingsController::load(settings)
}

#[test]
fn load_builds_rows_only_from_adapter_metadata() {
    let fake = FakeSettings::with_rows(rows());
    let controller = load_controller(&fake);

    let PageState::Ready(loaded) = controller.state() else {
        panic!("expected ready state");
    };
    assert_eq!(loaded.len(), 2);
    assert_eq!(loaded[0].metadata().key().as_str(), "streaming-mode");
    assert_eq!(loaded[1].metadata().key().as_str(), "language");
}

#[test]
fn dictation_rows_follow_the_designed_order_not_the_schema_order() {
    let text = |key| {
        metadata(
            key,
            ClientSettingValue::Text(String::new()),
            SettingRange::Unrestricted,
            true,
        )
    };
    let fake = FakeSettings::with_rows(
        [
            "a-future-key",
            "hud-style",
            "language",
            "silence-timeout",
            "sound-set",
            "sounds",
            "streaming-mode",
        ]
        .map(text)
        .to_vec(),
    );
    let controller = MynaSettingsController::load(fake);

    let PageState::Ready(loaded) = controller.state() else {
        panic!("expected ready state");
    };
    let keys: Vec<_> = loaded
        .iter()
        .map(|row| row.metadata().key().as_str().to_owned())
        .collect();
    assert_eq!(
        keys,
        [
            "streaming-mode",
            "hud-style",
            "sounds",
            "sound-set",
            "silence-timeout",
            "a-future-key",
            "language",
        ]
    );
}

#[test]
fn edit_saves_immediately_and_marks_only_that_row_pending() {
    let fake = FakeSettings::with_rows(rows());
    let controller = load_controller(&fake);
    let events = Rc::new(RefCell::new(Vec::new()));
    controller.observe({
        let events = Rc::clone(&events);
        move |event| events.borrow_mut().push(event)
    });

    let request = controller
        .set("streaming-mode", ClientSettingValue::Choice("batch".into()))
        .unwrap();

    assert!(fake.writes.borrow().is_empty());
    assert!(controller.row("streaming-mode").unwrap().pending());
    assert!(!controller.row("language").unwrap().pending());
    let result = request.persist(fake.as_ref());
    controller.complete(request, result);

    assert_eq!(
        fake.writes.borrow().as_slice(),
        &[(
            "streaming-mode".into(),
            ClientSettingValue::Choice("batch".into())
        )]
    );
    let events = events.borrow();
    assert!(matches!(
        events[0],
        SettingsEvent::RowChanged {
            ref key,
            pending: true,
            value: ClientSettingValue::Choice(ref value),
        } if key == "streaming-mode" && value == "batch"
    ));
    assert!(matches!(
        events.last().unwrap(),
        SettingsEvent::RowChanged {
            key,
            pending: false,
            value: ClientSettingValue::Choice(value),
        } if key == "streaming-mode" && value == "batch"
    ));
}

#[test]
fn failed_save_rolls_back_and_reports_actionable_error() {
    let fake = FakeSettings::with_rows(rows());
    *fake.write_error.borrow_mut() = Some(ClientSettingsError::StoreUnavailable {
        message: "disk is read-only".into(),
    });
    let controller = load_controller(&fake);
    let events = Rc::new(RefCell::new(Vec::new()));
    controller.observe({
        let events = Rc::clone(&events);
        move |event| events.borrow_mut().push(event)
    });

    let request = controller
        .set("language", ClientSettingValue::Text("fr".into()))
        .unwrap();
    let result = request.persist(fake.as_ref());
    let error_message = result.as_ref().unwrap_err().to_string();
    controller.complete(request, result);

    assert!(error_message.contains("disk is read-only"));
    assert_eq!(
        controller.row("language").unwrap().value(),
        &ClientSettingValue::Text(String::new())
    );
    assert!(events.borrow().iter().any(|event| matches!(
        event,
        SettingsEvent::SaveFailed { key, detail }
            if key == "language" && detail.contains("disk is read-only")
    )));
}

#[test]
fn external_change_updates_only_the_affected_row() {
    let fake = FakeSettings::with_rows(rows());
    let controller = load_controller(&fake);
    let original_language = controller.row("language").unwrap();

    fake.external_change("streaming-mode", ClientSettingValue::Choice("batch".into()));

    assert_eq!(
        controller.row("streaming-mode").unwrap().value(),
        &ClientSettingValue::Choice("batch".into())
    );
    assert_eq!(controller.row("language").unwrap(), original_language);
}

#[test]
fn matching_store_notification_does_not_clear_pending_before_completion() {
    let fake = FakeSettings::with_rows(rows());
    let controller = load_controller(&fake);
    let request = controller
        .set("language", ClientSettingValue::Text("fr".into()))
        .unwrap();

    fake.external_change("language", ClientSettingValue::Text("fr".into()));

    assert!(controller.row("language").unwrap().pending());
    let result = request.persist(fake.as_ref());
    controller.complete(request, result);
    assert!(!controller.row("language").unwrap().pending());
}

#[test]
fn delayed_local_notification_cannot_cancel_a_newer_save() {
    let fake = FakeSettings::with_rows(rows());
    let controller = load_controller(&fake);
    let first = controller
        .set("language", ClientSettingValue::Text("fr".into()))
        .unwrap();
    let result = first.persist(fake.as_ref());
    controller.complete(first, result);
    let latest = controller
        .set("language", ClientSettingValue::Text("de".into()))
        .unwrap();

    fake.external_change("language", ClientSettingValue::Text("fr".into()));
    assert!(controller.row("language").unwrap().pending());
    let result = latest.persist(fake.as_ref());
    controller.complete(latest, result);

    assert_eq!(
        fake.values.borrow().get("language"),
        Some(&ClientSettingValue::Text("de".into()))
    );
}

#[test]
fn stale_write_echo_reconciles_after_an_external_update() {
    let fake = FakeSettings::with_rows(rows());
    let controller = load_controller(&fake);
    let request = controller
        .set("language", ClientSettingValue::Text("fr".into()))
        .unwrap();
    let result = request.persist(fake.as_ref());

    fake.external_change("language", ClientSettingValue::Text("de".into()));
    controller.complete(request, result);
    fake.external_change("language", ClientSettingValue::Text("fr".into()));

    assert_eq!(
        controller.row("language").unwrap().value(),
        &ClientSettingValue::Text("fr".into())
    );
}

#[test]
fn missing_schema_produces_an_actionable_error_state() {
    let fake = FakeSettings::with_rows(Vec::new());
    *fake.list_error.borrow_mut() = Some(ClientSettingsError::SchemaUnavailable {
        schema_id: "com.canonical.Myna.Dictation",
        guidance: "Install the schema, then restart Myna Settings.",
    });

    let controller = MynaSettingsController::load(fake);

    let PageState::Error(message) = controller.state() else {
        panic!("expected error state");
    };
    assert!(message.contains("com.canonical.Myna.Dictation"));
    assert!(message.contains("Install"));
}

#[test]
fn an_empty_schema_has_an_explicit_empty_state() {
    let controller = MynaSettingsController::load(FakeSettings::with_rows(Vec::new()));
    assert_eq!(controller.state(), PageState::Empty);
}

#[test]
fn read_only_rows_never_attempt_a_write() {
    let fake = FakeSettings::with_rows(vec![metadata(
        "managed",
        ClientSettingValue::Text("policy".into()),
        SettingRange::Unrestricted,
        false,
    )]);
    let controller = load_controller(&fake);

    assert!(matches!(
        controller.set("managed", ClientSettingValue::Text("changed".into())),
        Err(ClientSettingsError::NotWritable { .. })
    ));
    assert!(fake.writes.borrow().is_empty());
}

#[test]
fn widget_plans_map_schema_metadata_to_widget_kinds() {
    let unrestricted = ClientSettingMetadata::new(
        ClientSettingKey::new("unrelated").unwrap(),
        Some("Unrelated".into()),
        Some(String::new()),
        ClientSettingValue::Text(String::new()),
        SettingRange::Unrestricted,
        ClientSettingValue::Text(String::new()),
        true,
    );
    let fake = FakeSettings::with_rows({
        let mut rows = rows();
        rows.push(unrestricted.clone());
        rows
    });

    let plans: Vec<_> = fake.list().unwrap().iter().map(widget_plan).collect();

    assert_eq!(plans.len(), 3);
    assert_eq!(plans[0].kind, WidgetKind::Choice);
    assert_eq!(plans[1].kind, WidgetKind::Text);
    assert_eq!(widget_plan(&unrestricted).kind, WidgetKind::Text);
}

#[test]
fn the_spoken_language_sits_with_the_model_and_the_rest_with_dictation() {
    let placements: Vec<_> = rows()
        .iter()
        .map(|row| {
            let plan = widget_plan(row);
            (plan.key, plan.placement)
        })
        .collect();

    assert_eq!(
        placements,
        [
            ("streaming-mode".to_owned(), Placement::Dictation),
            ("language".to_owned(), Placement::ActiveModel),
        ]
    );
}

#[test]
fn superseded_debounced_edits_and_apply_cannot_commit_stale_or_duplicate_values() {
    let mut policy = DebouncedTextCommit::new("en");

    let stale = policy.changed("f").unwrap();
    let latest = policy.changed("fr").unwrap();
    assert_eq!(policy.take(stale), None);
    assert_eq!(policy.take(latest), Some("fr".into()));

    policy.committed("fr");
    assert_eq!(policy.apply("fr"), None);
    let scheduled = policy.changed("de").unwrap();
    assert_eq!(policy.apply("de"), Some("de".into()));
    assert_eq!(policy.take(scheduled), None);
}

#[test]
fn closing_before_debounce_flushes_the_latest_edit_once() {
    let mut policy = DebouncedTextCommit::new("en");

    let scheduled = policy.changed("fr").unwrap();
    assert_eq!(policy.flush(), Some("fr".into()));
    assert_eq!(policy.take(scheduled), None);
    assert_eq!(policy.flush(), None);
}

#[test]
fn stale_persistence_completion_cannot_overwrite_a_newer_edit() {
    let fake = FakeSettings::with_rows(rows());
    let controller = load_controller(&fake);
    let failures = Rc::new(RefCell::new(Vec::new()));
    controller.observe({
        let failures = Rc::clone(&failures);
        move |event| {
            if let SettingsEvent::SaveFailed { key, .. } = event {
                failures.borrow_mut().push(key);
            }
        }
    });

    let stale = controller
        .set("language", ClientSettingValue::Text("fr".into()))
        .unwrap();
    let latest = controller
        .set("language", ClientSettingValue::Text("de".into()))
        .unwrap();

    let latest_result = latest.persist(fake.as_ref());
    let stale_result = stale.persist(fake.as_ref());
    controller.complete(latest, latest_result);
    controller.complete(stale, stale_result);

    let row = controller.row("language").unwrap();
    assert_eq!(row.value(), &ClientSettingValue::Text("de".into()));
    assert!(!row.pending());
    assert!(failures.borrow().is_empty());
    assert_eq!(
        fake.writes.borrow().as_slice(),
        &[("language".into(), ClientSettingValue::Text("de".into()))]
    );
}

#[test]
fn failed_latest_save_rolls_back_past_a_superseded_optimistic_edit() {
    let fake = FakeSettings::with_rows(rows());
    let controller = load_controller(&fake);
    let stale = controller
        .set("language", ClientSettingValue::Text("fr".into()))
        .unwrap();
    let latest = controller
        .set("language", ClientSettingValue::Text("de".into()))
        .unwrap();
    *fake.write_error.borrow_mut() = Some(ClientSettingsError::StoreUnavailable {
        message: "disk is read-only".into(),
    });

    let stale_result = stale.persist(fake.as_ref());
    let latest_result = latest.persist(fake.as_ref());
    controller.complete(stale, stale_result);
    controller.complete(latest, latest_result);

    assert_eq!(
        controller.row("language").unwrap().value(),
        &ClientSettingValue::Text(String::new())
    );
    assert!(!controller.row("language").unwrap().pending());
}

#[test]
fn a_choice_row_lists_the_schema_default_first_then_schema_order() {
    let hud_style = ClientSettingMetadata::new(
        ClientSettingKey::new("hud-style").unwrap(),
        Some("Indicator style".into()),
        None,
        ClientSettingValue::Choice("bar".into()),
        SettingRange::Choices(vec!["ribbon".into(), "vumeter".into(), "bar".into()]),
        ClientSettingValue::Choice("ribbon".into()),
        true,
    );

    assert_eq!(
        widget_plan(&hud_style).choices,
        ["bar", "ribbon", "vumeter"]
    );
}

#[test]
fn schema_choices_have_translated_labels_but_keep_raw_index_mapping() {
    let raw = [
        "streaming",
        "batch",
        "ribbon",
        "vumeter",
        "bar",
        "myna",
        "tine",
        "hum",
        "marimba",
        "drop",
        "radio",
        "koto",
        "dot",
        "future-mode",
    ];
    let labels: Vec<_> = raw
        .iter()
        .map(|choice| choice_display_label(choice))
        .collect();

    assert_eq!(
        labels,
        [
            "As you speak",
            "When you stop",
            "Ribbon",
            "VU meter",
            "Default",
            "Bird",
            "Chime",
            "Voice",
            "Marimba",
            "Water",
            "Radio",
            "Strings",
            "Dot",
            "future-mode",
        ]
    );
    assert_ne!(labels[0], raw[0]);
    assert_eq!(raw[4], "bar");
}

#[test]
fn enum_display_labels_are_extracted_into_the_gettext_template() {
    let pot = include_str!("../../myna-config/po/myna-config.pot");
    for label in [
        "As you speak",
        "When you stop",
        "Ribbon",
        "VU meter",
        "Default",
        "Bird",
        "Chime",
        "Voice",
        "Marimba",
        "Water",
        "Radio",
        "Strings",
        "Dot",
    ] {
        assert!(pot.contains(&format!("msgid \"{label}\"")), "{label}");
    }
}

fn batch() -> ClientSettingValue {
    ClientSettingValue::Choice("batch".into())
}

fn streaming() -> ClientSettingValue {
    ClientSettingValue::Choice("streaming".into())
}

fn shown_mode(controller: &MynaSettingsController) -> ClientSettingValue {
    controller.shown_value("streaming-mode").unwrap()
}

#[test]
fn with_no_choice_the_mode_shown_is_the_backends_default() {
    let fake = FakeSettings::with_rows(rows());
    let controller = load_controller(&fake);
    let events = Rc::new(RefCell::new(Vec::new()));
    controller.observe({
        let events = Rc::clone(&events);
        move |event| events.borrow_mut().push(event)
    });
    assert_eq!(shown_mode(&controller), streaming(), "unknown backend");

    controller.set_backend_streams(Some(false));
    assert_eq!(shown_mode(&controller), batch());
    assert!(matches!(
        events.borrow().last(),
        Some(SettingsEvent::RowChanged { key, value, pending: false })
            if key == "streaming-mode" && *value == batch()
    ));

    controller.set_backend_streams(Some(true));
    assert_eq!(shown_mode(&controller), streaming());
    assert!(fake.writes.borrow().is_empty(), "displaying wrote a value");
    assert_eq!(
        controller.row("streaming-mode").unwrap().value(),
        &streaming()
    );
}

#[test]
fn a_stored_choice_is_shown_whatever_the_backend() {
    let fake = FakeSettings::with_user_values(rows(), &["streaming-mode"]);
    let controller = MynaSettingsController::load(fake);
    controller.set_backend_streams(Some(false));
    assert_eq!(shown_mode(&controller), streaming());
}

#[test]
fn live_text_a_model_cannot_write_is_noted_under_the_choice() {
    let fake = FakeSettings::with_user_values(rows(), &["streaming-mode"]);
    let controller = MynaSettingsController::load(fake);
    assert_eq!(controller.note("streaming-mode"), None, "not known yet");
    controller.set_backend_streams(Some(false));
    assert!(controller.note("streaming-mode").is_some());
    assert_eq!(controller.note("language"), None);
    controller.set_backend_streams(Some(true));
    assert_eq!(controller.note("streaming-mode"), None);

    // Unset, the row already reads "When you stop".
    let controller = load_controller(&FakeSettings::with_rows(rows()));
    controller.set_backend_streams(Some(false));
    assert_eq!(controller.note("streaming-mode"), None);
}

#[test]
fn choosing_writes_a_value_that_outlives_a_backend_switch() {
    let fake = FakeSettings::with_rows(rows());
    let controller = load_controller(&fake);
    controller.set_backend_streams(Some(true));

    let request = controller.set("streaming-mode", batch()).unwrap();
    let result = request.persist(fake.as_ref());
    controller.complete(request, result);
    controller.set_backend_streams(Some(false));
    controller.set_backend_streams(Some(true));

    assert_eq!(
        fake.writes.borrow().as_slice(),
        &[("streaming-mode".into(), batch())]
    );
    assert_eq!(shown_mode(&controller), batch());
}

#[test]
fn a_reset_hands_the_mode_back_to_the_backend() {
    let mut stored = rows();
    stored[0] = ClientSettingMetadata::new(
        ClientSettingKey::new("streaming-mode").unwrap(),
        None,
        None,
        streaming(),
        SettingRange::Choices(vec!["streaming".into(), "batch".into()]),
        batch(),
        true,
    );
    let fake = FakeSettings::with_user_values(stored, &["streaming-mode"]);
    let controller = load_controller(&fake);
    controller.set_backend_streams(Some(true));
    assert_eq!(shown_mode(&controller), batch());

    fake.external_reset("streaming-mode");
    assert_eq!(shown_mode(&controller), streaming());
    controller.set_backend_streams(Some(false));
    assert_eq!(shown_mode(&controller), batch());
}

#[test]
fn a_failed_choice_falls_back_to_the_backends_default() {
    let fake = FakeSettings::with_rows(rows());
    *fake.write_error.borrow_mut() = Some(ClientSettingsError::StoreUnavailable {
        message: "disk is read-only".into(),
    });
    let controller = load_controller(&fake);
    controller.set_backend_streams(Some(false));

    let request = controller.set("streaming-mode", streaming()).unwrap();
    let result = request.persist(fake.as_ref());
    controller.complete(request, result);

    assert_eq!(shown_mode(&controller), batch());
    controller.set_backend_streams(Some(true));
    assert_eq!(shown_mode(&controller), streaming());
}

#[test]
fn only_the_mode_follows_the_backend() {
    let fake = FakeSettings::with_rows(rows());
    let controller = MynaSettingsController::load(fake);
    controller.set_backend_streams(Some(false));
    assert_eq!(
        controller.shown_value("language").unwrap(),
        ClientSettingValue::Text(String::new())
    );
}

#[test]
fn a_string_list_key_plans_a_list_editor() {
    let words = metadata(
        "words",
        ClientSettingValue::List(vec!["kernel".into()]),
        SettingRange::Unrestricted,
        true,
    );

    let plan = widget_plan(&words);

    assert_eq!(plan.kind, WidgetKind::List);
    assert_eq!(plan.choices, <[String; 0]>::default());
    assert_eq!(plan.limits, None);
}

#[test]
fn the_vocabulary_editor_holds_the_limits_the_session_normalizes_to() {
    let vocabulary = metadata(
        "vocabulary",
        ClientSettingValue::List(Vec::new()),
        SettingRange::Unrestricted,
        true,
    );

    assert_eq!(
        widget_plan(&vocabulary).limits,
        Some(ListLimits {
            entries: myna_core::KEYWORDS_MAX_ENTRIES,
            entry_chars: myna_core::KEYWORDS_MAX_ENTRY_CHARS,
        })
    );
}

fn owned(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

const LIMITS: Option<ListLimits> = Some(ListLimits {
    entries: 3,
    entry_chars: 6,
});

#[test]
fn adding_a_list_entry_trims_it_and_appends_it() {
    assert_eq!(
        add_list_entry(&owned(&["kernel"]), "  Siobh ", LIMITS),
        Ok(owned(&["kernel", "Siobh"]))
    );
    assert_eq!(
        add_list_entry(&owned(&[]), "any length at all", None),
        Ok(owned(&["any length at all"]))
    );
}

#[test]
fn a_list_entry_past_a_limit_is_refused_rather_than_clamped() {
    let full = owned(&["a", "b", "c"]);
    assert_eq!(
        add_list_entry(&owned(&["a"]), " \t", LIMITS),
        Err(ListEntryError::Empty)
    );
    assert_eq!(
        add_list_entry(&owned(&["a"]), " a ", LIMITS),
        Err(ListEntryError::Duplicate)
    );
    assert_eq!(
        add_list_entry(&owned(&["a"]), "Mörkö", LIMITS),
        Ok(owned(&["a", "Mörkö"])),
        "the limit counts characters, not bytes"
    );
    assert_eq!(
        add_list_entry(&owned(&["a"]), "abcdef", LIMITS),
        Ok(owned(&["a", "abcdef"]))
    );
    assert_eq!(
        add_list_entry(&owned(&["a"]), "abcdefg", LIMITS),
        Err(ListEntryError::TooLong { limit: 6 })
    );
    assert_eq!(
        add_list_entry(&full, "d", LIMITS),
        Err(ListEntryError::Full { limit: 3 })
    );
    assert_eq!(
        add_list_entry(&owned(&["a", "b", "c", "d"]), "e", LIMITS),
        Err(ListEntryError::Full { limit: 3 })
    );
}

#[test]
fn list_entry_errors_say_what_to_do_and_name_the_limit() {
    assert_ne!(ListEntryError::Empty.message(), "");
    assert!(ListEntryError::Duplicate.message().contains("already"));
    assert!(
        ListEntryError::TooLong { limit: 64 }
            .message()
            .contains("64")
    );
    assert!(
        ListEntryError::Full { limit: 100 }
            .message()
            .contains("100")
    );
}

#[test]
fn removing_a_list_entry_drops_only_its_first_copy() {
    assert_eq!(
        remove_list_entry(&owned(&["a", "b", "a"]), "a"),
        owned(&["b", "a"])
    );
    assert_eq!(remove_list_entry(&owned(&["a"]), "z"), owned(&["a"]));
}

#[test]
fn the_vocabulary_sits_with_dictation_whatever_the_model() {
    let vocabulary = metadata(
        "vocabulary",
        ClientSettingValue::List(Vec::new()),
        SettingRange::Unrestricted,
        true,
    );
    assert_eq!(widget_plan(&vocabulary).placement, Placement::Dictation);
}
