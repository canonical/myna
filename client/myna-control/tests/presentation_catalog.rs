use myna_control::adapters::snap::modelctl::{
    parse_engine_options, parse_model_options, parse_modelctl_config,
};
use myna_control::domain::ConfigValue;
use myna_control::presentation::{
    ControlType, PresentationGroup, Sensitivity, Validation, metadata_for, present_configuration,
};

#[test]
fn every_shipped_backend_key_has_explicit_typed_metadata() {
    let cases = [
        (
            "model",
            ControlType::Choice,
            Validation::Any,
            PresentationGroup::General,
        ),
        (
            "engine",
            ControlType::Choice,
            Validation::Any,
            PresentationGroup::General,
        ),
        (
            "streaming",
            ControlType::Toggle,
            Validation::Boolean,
            PresentationGroup::General,
        ),
        (
            "sleep-idle-seconds",
            ControlType::Number,
            Validation::NonNegativeInteger,
            PresentationGroup::Runtime,
        ),
        (
            "verbose",
            ControlType::Toggle,
            Validation::Boolean,
            PresentationGroup::Advanced,
        ),
        (
            "ws.unix-socket",
            ControlType::Text,
            Validation::Text,
            PresentationGroup::Advanced,
        ),
        (
            "stream-arm-seconds",
            ControlType::Number,
            Validation::PositiveNumber,
            PresentationGroup::Advanced,
        ),
        (
            "stream-silence-cut-seconds",
            ControlType::Number,
            Validation::PositiveNumber,
            PresentationGroup::Advanced,
        ),
        (
            "stream-force-cut-seconds",
            ControlType::Number,
            Validation::PositiveNumber,
            PresentationGroup::Advanced,
        ),
        (
            "stream-partial-cadence-seconds",
            ControlType::Number,
            Validation::NonNegativeNumber,
            PresentationGroup::Advanced,
        ),
        (
            "stream-partial-tail-seconds",
            ControlType::Number,
            Validation::NonNegativeNumber,
            PresentationGroup::Advanced,
        ),
        (
            "compute-type",
            ControlType::Text,
            Validation::Text,
            PresentationGroup::Advanced,
        ),
        (
            "att-context-size",
            ControlType::Text,
            Validation::Text,
            PresentationGroup::Advanced,
        ),
    ];

    for (key, control, validation, group) in cases {
        let value = match control {
            ControlType::Toggle => ConfigValue::Boolean(false),
            ControlType::Number => ConfigValue::Integer(0),
            ControlType::Text | ControlType::Choice | ControlType::ReadOnly => {
                ConfigValue::Text(String::new())
            }
        };
        let metadata = metadata_for(key, &value);
        assert!(!metadata.title().is_empty(), "{key}");
        assert!(!metadata.explanation().is_empty(), "{key}");
        assert_eq!(metadata.control(), control, "{key}");
        assert_eq!(metadata.validation(), &validation, "{key}");
        assert_eq!(metadata.group(), group, "{key}");
    }
}

#[test]
fn duration_titles_name_their_unit() {
    for key in [
        "sleep-idle-seconds",
        "stream-arm-seconds",
        "stream-silence-cut-seconds",
        "stream-force-cut-seconds",
        "stream-partial-cadence-seconds",
        "stream-partial-tail-seconds",
    ] {
        let metadata = metadata_for(key, &ConfigValue::Integer(0));
        assert!(metadata.title().ends_with(" (seconds)"), "{key}");
    }
}

#[test]
fn validation_exactly_matches_current_configure_hooks() {
    let cases = [
        ("streaming", ConfigValue::Boolean(true), true),
        ("streaming", ConfigValue::Text("true".into()), false),
        ("stream-arm-seconds", ConfigValue::Number(0.1), true),
        ("stream-arm-seconds", ConfigValue::Integer(0), false),
        ("stream-arm-seconds", ConfigValue::Number(-0.1), false),
        ("stream-silence-cut-seconds", ConfigValue::Number(0.5), true),
        ("stream-force-cut-seconds", ConfigValue::Integer(60), true),
        (
            "stream-partial-cadence-seconds",
            ConfigValue::Integer(0),
            true,
        ),
        (
            "stream-partial-cadence-seconds",
            ConfigValue::Number(-0.1),
            false,
        ),
        (
            "stream-partial-tail-seconds",
            ConfigValue::Number(0.0),
            true,
        ),
        ("sleep-idle-seconds", ConfigValue::Integer(0), true),
        ("sleep-idle-seconds", ConfigValue::Number(0.5), false),
        ("sleep-idle-seconds", ConfigValue::Integer(-1), false),
        (
            "ws.unix-socket",
            ConfigValue::Text("/run/backend.sock".into()),
            true,
        ),
        ("ws.unix-socket", ConfigValue::Boolean(false), false),
        (
            "compute-type",
            ConfigValue::Text("backend-value".into()),
            true,
        ),
        ("compute-type", ConfigValue::Integer(1), false),
        ("att-context-size", ConfigValue::Text("70,0".into()), true),
    ];

    for (key, value, valid) in cases {
        assert_eq!(
            metadata_for(key, &value)
                .validation()
                .validate(&value)
                .is_ok(),
            valid,
            "{key} with {value:?}"
        );
    }
}

#[test]
fn choices_come_only_from_the_snapshot_and_rows_are_stably_ordered() {
    let configuration =
        parse_modelctl_config(include_str!("fixtures/modelctl-get-multi.txt")).unwrap();
    let models =
        parse_model_options(include_str!("fixtures/modelctl-list-models-multi.json")).unwrap();
    let engines =
        parse_engine_options(include_str!("fixtures/modelctl-list-engines-multi.json")).unwrap();

    let rows = present_configuration(&configuration, Some(&models), Some(&engines));
    let keys: Vec<_> = rows
        .iter()
        .map(myna_control::presentation::PresentationRow::key)
        .collect();
    assert_eq!(
        keys,
        [
            "model",
            "engine",
            "compute.precision",
            "nested.socket.path",
            "shared"
        ]
    );
    assert_eq!(rows[0].choices(), ["tiny", "base", "large"]);
    assert_eq!(rows[1].choices(), ["cpu", "gpu"]);
    assert_eq!(rows[0].value(), &ConfigValue::Text("large".into()));
    assert_eq!(rows[1].value(), &ConfigValue::Text("gpu".into()));
}

#[test]
fn unknown_scalars_and_nested_keys_remain_visible_with_honest_fallbacks() {
    let configuration = parse_modelctl_config(
        "future-bool: true\n\
         future-count: 3\n\
         future-ratio: 0.25\n\
         future-text: value\n\
         nested.tuning.mode: careful\n",
    )
    .unwrap();

    let rows = present_configuration(&configuration, None, None);
    assert_eq!(rows.len(), 5);
    let expected = [
        ("future-bool", ControlType::Toggle, Validation::Boolean),
        ("future-count", ControlType::Number, Validation::Number),
        ("future-ratio", ControlType::Number, Validation::Number),
        ("future-text", ControlType::Text, Validation::Text),
        ("nested.tuning.mode", ControlType::Text, Validation::Text),
    ];
    for (row, (key, control, validation)) in rows.iter().zip(expected) {
        assert_eq!(row.key(), key);
        assert_eq!(row.metadata().group(), PresentationGroup::Advanced);
        assert_eq!(row.metadata().control(), control);
        assert_eq!(row.metadata().validation(), &validation);
        assert!(
            row.metadata()
                .explanation()
                .contains("provides no description for this setting")
        );
    }
}

#[test]
fn internal_and_sensitive_mechanisms_are_never_promoted() {
    for key in ["verbose", "ws.unix-socket"] {
        let metadata = metadata_for(key, &ConfigValue::Text(String::new()));
        assert_eq!(metadata.group(), PresentationGroup::Advanced);
        assert_eq!(metadata.sensitivity(), Sensitivity::Internal);
        assert!(metadata.diagnostics_only());
    }

    for key in [
        "api-token",
        "api-key",
        "private-key",
        "credentials.password",
        "client-secret",
        "apiToken",
        "apiKey",
        "clientSecret",
    ] {
        let metadata = metadata_for(key, &ConfigValue::Text("hidden".into()));
        assert_eq!(metadata.group(), PresentationGroup::Sensitive);
        assert_eq!(metadata.sensitivity(), Sensitivity::Sensitive);
        assert_eq!(metadata.control(), ControlType::ReadOnly);
        assert_eq!(metadata.validation(), &Validation::ReadOnly);
        assert!(metadata.diagnostics_only());
    }
}

#[test]
fn unavailable_options_do_not_create_aspirational_selectors() {
    let configuration = parse_modelctl_config("verbose: false\n").unwrap();
    let empty_models = parse_model_options("{}").unwrap();
    let empty_engines = parse_engine_options("{}").unwrap();

    let rows = present_configuration(&configuration, Some(&empty_models), Some(&empty_engines));
    assert_eq!(
        rows.iter()
            .map(myna_control::presentation::PresentationRow::key)
            .collect::<Vec<_>>(),
        ["verbose"]
    );
    assert!(!rows.iter().any(|row| row.key().contains("microphone")));
}

#[test]
fn a_setting_only_some_engines_declare_is_hidden_under_the_others() {
    let engines = |active: &str| {
        parse_engine_options(&format!(
            r#"{{"active-engine": "{active}", "engines": [
                {{"name": "cpu", "compatible": true,
                  "configurations": {{"streaming": false, "sleep-idle-seconds": 300}}}},
                {{"name": "npu", "compatible": true,
                  "configurations": {{"sleep-idle-seconds": 300}}}}]}}"#
        ))
        .unwrap()
    };
    let configuration =
        parse_modelctl_config("streaming: true\nsleep-idle-seconds: 300\nverbose: false\n")
            .unwrap();
    let keys = |active: &str| -> Vec<String> {
        present_configuration(&configuration, None, Some(&engines(active)))
            .iter()
            .map(|row| row.key().to_owned())
            .collect()
    };

    assert!(keys("cpu").contains(&"streaming".to_owned()));
    let npu = keys("npu");
    assert!(!npu.contains(&"streaming".to_owned()), "{npu:?}");
    assert!(
        npu.contains(&"verbose".to_owned()),
        "a backend's own key stays"
    );
    assert!(npu.contains(&"sleep-idle-seconds".to_owned()));
}
