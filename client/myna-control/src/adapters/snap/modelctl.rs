//! `modelctl`, the settings command each backend snap ships: what it prints
//! read into the neutral backend types, and the commands that apply a
//! change.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::backend_apply::{ApplyPreview, EngineChoice};
use crate::command::CommandRequest;
use crate::domain::{
    BackendConfiguration, BackendStatus, ConfigValue, EngineOption, EngineOptions, ModelOption,
    ModelOptions, ParseError, ServiceHealth, ServiceState,
};

pub fn parse_modelctl_config(input: &str) -> Result<BackendConfiguration, ParseError> {
    let mut output = BackendConfiguration::default();
    for (index, line) in input.lines().enumerate() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with(char::is_whitespace) {
            return Err(ParseError::new(
                "modelctl get",
                format!("nested content on line {}", index + 1),
            ));
        }
        let (key, raw) = line.split_once(':').ok_or_else(|| {
            ParseError::new("modelctl get", format!("missing ':' on line {}", index + 1))
        })?;
        let key = key.trim();
        if key.is_empty() {
            return Err(ParseError::new(
                "modelctl get",
                format!("empty key on line {}", index + 1),
            ));
        }
        output
            .values
            .insert(key.to_owned(), parse_scalar(raw.trim()));
    }
    Ok(output)
}

fn parse_scalar(raw: &str) -> ConfigValue {
    match raw {
        "true" => ConfigValue::Boolean(true),
        "false" => ConfigValue::Boolean(false),
        _ => raw
            .parse::<i64>()
            .map(ConfigValue::Integer)
            .or_else(|_| raw.parse::<f64>().map(ConfigValue::Number))
            .unwrap_or_else(|_| ConfigValue::Text(raw.to_owned())),
    }
}

#[derive(Deserialize)]
struct RawStatus {
    engine: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    services: BTreeMap<String, String>,
    #[serde(default, deserialize_with = "null_as_default")]
    entrypoints: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default, deserialize_with = "null_as_default")]
    notices: Vec<String>,
}

pub fn parse_status(input: &str) -> Result<BackendStatus, ParseError> {
    let raw: RawStatus =
        serde_json::from_str(input).map_err(|error| ParseError::json("modelctl status", error))?;
    let has_evidence = raw
        .engine
        .as_ref()
        .is_some_and(|engine| !engine.trim().is_empty())
        || !raw.services.is_empty()
        || !raw.entrypoints.is_empty();
    if !has_evidence {
        return Err(ParseError::new(
            "modelctl status",
            "missing engine, service, or entrypoint status evidence",
        ));
    }
    let services = raw
        .services
        .into_iter()
        .map(|(name, state)| ServiceHealth {
            name,
            state: match state.as_str() {
                "active" => ServiceState::Active,
                "inactive" => ServiceState::Inactive,
                "failed" => ServiceState::Failed,
                _ => ServiceState::Unknown(state),
            },
        })
        .collect();
    Ok(BackendStatus {
        services,
        notices: raw.notices,
    })
}

#[derive(Deserialize)]
struct RawModelOptions {
    #[serde(rename = "active-model")]
    active: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    models: Vec<RawModelOption>,
}

#[derive(Deserialize)]
struct RawModelOption {
    name: String,
}

pub fn parse_model_options(input: &str) -> Result<ModelOptions, ParseError> {
    let raw: RawModelOptions = serde_json::from_str(input)
        .map_err(|error| ParseError::json("modelctl list-models", error))?;
    Ok(ModelOptions {
        active: raw.active,
        options: raw
            .models
            .into_iter()
            .map(|model| ModelOption { name: model.name })
            .collect(),
    })
}

#[derive(Deserialize)]
struct RawEngineOptions {
    #[serde(rename = "active-engine")]
    active: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    engines: Vec<RawEngineOption>,
}

#[derive(Deserialize)]
struct RawEngineOption {
    name: String,
    #[serde(default, deserialize_with = "null_as_default")]
    compatible: bool,
    #[serde(default, deserialize_with = "null_as_default")]
    configurations: serde_json::Map<String, serde_json::Value>,
}

/// modelctl writes `null` rather than `{}` or `[]` for anything empty, and
/// serde's `default` only covers a *missing* field.
fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

pub fn parse_engine_options(input: &str) -> Result<EngineOptions, ParseError> {
    let raw: RawEngineOptions = serde_json::from_str(input)
        .map_err(|error| ParseError::json("modelctl list-engines", error))?;
    Ok(EngineOptions {
        active: raw.active,
        options: raw
            .engines
            .into_iter()
            .map(|engine| EngineOption {
                name: engine.name,
                compatible: engine.compatible,
                keys: engine
                    .configurations
                    .into_iter()
                    .map(|(key, _)| key)
                    .collect(),
            })
            .collect(),
    })
}

/// The `snap` commands that apply `preview` to its backend: write the
/// settings, select the model and engine, restart the backend's services,
/// then drop the components the selection no longer uses. `None` when the
/// backend has no settings command.
pub fn apply_requests(preview: &ApplyPreview) -> Vec<CommandRequest> {
    let Some(app) = preview
        .backend()
        .config_handle()
        .filter(|app| !app.trim().is_empty())
    else {
        return Vec::new();
    };
    let mut operations = Vec::new();
    let selects = preview.model().is_some() || preview.engine().is_some();
    let assignments: Vec<String> = preview
        .assignments()
        .iter()
        .filter_map(|(key, value)| serialize_assignment(key, value).ok())
        .collect();
    if !assignments.is_empty() {
        operations.push(modelctl_set_operation(app, assignments));
    }
    if let Some(model) = preview.model() {
        operations.push(modelctl_operation(app, "use-model", Some(model.to_owned())));
    }
    match preview.engine() {
        Some(EngineChoice::Auto) => operations.push(modelctl_operation(app, "use-engine", None)),
        Some(EngineChoice::Named(engine)) => {
            operations.push(modelctl_operation(app, "use-engine", Some(engine.clone())));
        }
        None => {}
    }
    operations.push(CommandRequest::new(
        "snap".to_owned(),
        vec![
            "restart".to_owned(),
            preview.backend().provider().to_owned(),
        ],
    ));
    if selects {
        operations.push(modelctl_prune_operation(app));
    }
    operations
}

/// `modelctl set` writes the user layer of the backend's configuration, which
/// is the layer `modelctl get` reads back without privileges. The restart is
/// a separate, explicit operation so the plan stays inspectable.
fn modelctl_set_operation(app: &str, assignments: Vec<String>) -> CommandRequest {
    let mut arguments = vec!["run".to_owned(), app.to_owned(), "set".to_owned()];
    arguments.extend(assignments);
    arguments.extend(["--assume-yes".to_owned(), "--no-restart".to_owned()]);
    CommandRequest::new("snap".to_owned(), arguments)
}

fn modelctl_operation(app: &str, selector: &str, value: Option<String>) -> CommandRequest {
    let mut arguments = vec!["run".to_owned(), app.to_owned(), selector.to_owned()];
    match value {
        Some(value) => arguments.push(value),
        None => arguments.push("--auto".to_owned()),
    }
    arguments.extend(["--assume-yes".to_owned(), "--no-restart".to_owned()]);
    CommandRequest::new("snap".to_owned(), arguments)
}

/// Removes the components the selection no longer uses, which a switch
/// leaves installed (#61). It runs after the restart, once the server has let
/// go of them.
fn modelctl_prune_operation(app: &str) -> CommandRequest {
    CommandRequest::new(
        "snap".to_owned(),
        vec!["run".to_owned(), app.to_owned(), "prune-cache".to_owned()],
    )
}

fn serialize_assignment(key: &str, value: &ConfigValue) -> Result<String, String> {
    serialize_value(value).map(|serialized| format!("{key}={serialized}"))
}

fn serialize_value(value: &ConfigValue) -> Result<String, String> {
    match value {
        ConfigValue::Null => Ok("null".to_owned()),
        ConfigValue::Boolean(value) => Ok(value.to_string()),
        ConfigValue::Integer(value) => Ok(value.to_string()),
        ConfigValue::Number(value) => serde_json::Number::from_f64(*value)
            .map(|number| number.to_string())
            .ok_or_else(|| gettextrs::gettext("value must be a finite number")),
        ConfigValue::Text(value) => serde_json::to_string(value).map_err(|error| error.to_string()),
    }
}
