//! `myna config`: the settings store, through the same `GSettings` schema and
//! keyfile the daemon and Settings read.

use gio::glib::{Variant, VariantTy};
use gio::prelude::*;
use myna_settings::settings::{SCHEMA_ID, Store, store_path};
use serde_json::{Value, json};

use crate::cli::{Args, Failure, Outcome, Report, push_line};

pub(crate) const USAGE: &str = "\
myna config - read and write Myna's settings

USAGE:
    myna config list [--json]
    myna config get <key> [--json]
    myna config set <key> <value> [--json]
    myna config reset <key> | --all [--json]

Values are GVariant text; a bare word is taken as a string where the key
holds one. The store is $MYNA_CONFIG_DIR (else $XDG_CONFIG_HOME, else
~/.config) /glib-2.0/settings/keyfile; the schema is found through
GSETTINGS_SCHEMA_DIR and the system schema directories.
";

#[expect(
    clippy::unused_async,
    reason = "every command shares one async signature"
)]
pub(crate) async fn run(args: &mut Args) -> Outcome {
    let all = args.flag("--all");
    let mut words = args.positionals()?.into_iter();
    let verb = words.next().ok_or_else(|| Failure::Usage(USAGE.into()))?;
    let words: Vec<String> = words.collect();
    let store = Store::open().ok_or_else(|| {
        Failure::failed(
            "no_schema",
            format!(
                "the {SCHEMA_ID} schema is not installed (GSETTINGS_SCHEMA_DIR, or `make install-schema`)"
            ),
        )
    })?;
    let settings = store.gio();
    match (verb.as_str(), words.as_slice(), all) {
        ("list", [], false) => Ok(list(settings)),
        ("get", [key], false) => get(settings, key),
        ("set", [key, value], false) => set(settings, key, value),
        ("reset", [key], false) => reset(settings, key),
        ("reset", [], true) => Ok(reset_all(settings)),
        _ => Err(Failure::Usage(USAGE.into())),
    }
}

fn keys(settings: &gio::Settings) -> Vec<String> {
    let mut keys: Vec<String> = settings
        .settings_schema()
        .map(|schema| schema.list_keys().iter().map(ToString::to_string).collect())
        .unwrap_or_default();
    keys.sort();
    keys
}

fn schema_key(settings: &gio::Settings, key: &str) -> Result<gio::SettingsSchemaKey, Failure> {
    let schema = settings
        .settings_schema()
        .ok_or_else(|| Failure::failed("no_schema", "the store has no schema"))?;
    if schema.has_key(key) {
        Ok(schema.key(key))
    } else {
        Err(Failure::failed(
            "unknown_key",
            format!("no such key: {key} (see `myna config list`)"),
        ))
    }
}

/// A value as JSON: strings, booleans, numbers, and arrays and tuples of
/// them. Anything else is its `GVariant` text.
fn to_json(value: &Variant) -> Value {
    if let Some(text) = value.str() {
        return json!(text);
    }
    if let Some(b) = value.get::<bool>() {
        return json!(b);
    }
    if let Some(n) = value.get::<i32>() {
        return json!(n);
    }
    if let Some(n) = value.get::<u32>() {
        return json!(n);
    }
    if let Some(n) = value.get::<i64>() {
        return json!(n);
    }
    if let Some(n) = value.get::<u64>() {
        return json!(n);
    }
    if let Some(n) = value.get::<f64>() {
        return json!(n);
    }
    if value.is_container() {
        return Value::Array(value.iter().map(|child| to_json(&child)).collect());
    }
    json!(value.print(false).to_string())
}

fn show(value: &Variant) -> String {
    value
        .str()
        .map_or_else(|| value.print(false).to_string(), str::to_owned)
}

fn entry(settings: &gio::Settings, key: &str) -> Value {
    let default = settings.default_value(key);
    let value = settings.value(key);
    let user = settings.user_value(key);
    json!({
        "key": key,
        "value": to_json(&value),
        "type": value.type_().as_str(),
        "default": default.as_ref().map(to_json),
        "set": user.is_some(),
    })
}

fn list(settings: &gio::Settings) -> Report {
    let mut text = String::new();
    let mut entries = Vec::new();
    for key in keys(settings) {
        let marker = if settings.user_value(&key).is_some() {
            '*'
        } else {
            ' '
        };
        push_line(
            &mut text,
            format_args!("{marker} {key} {}", show(&settings.value(&key))),
        );
        entries.push(entry(settings, &key));
    }
    Report::new(text, json!({"command": "config.list", "keys": entries}))
}

fn get(settings: &gio::Settings, key: &str) -> Outcome {
    schema_key(settings, key)?;
    let value = settings.value(key);
    Ok(Report::new(
        format!("{}\n", show(&value)),
        json!({"command": "config.get", "entry": entry(settings, key)}),
    ))
}

fn parse(key: &gio::SettingsSchemaKey, name: &str, text: &str) -> Result<Variant, Failure> {
    let ty = key.value_type();
    let parsed = Variant::parse(Some(&ty), text)
        .ok()
        .or_else(|| (ty.as_str() == VariantTy::STRING.as_str()).then(|| Variant::from(text)));
    let value = parsed.ok_or_else(|| {
        Failure::failed(
            "bad_value",
            format!("{text:?} is not a valid {} for {name}", ty.as_str()),
        )
    })?;
    if key.range_check(&value) {
        Ok(value)
    } else {
        Err(Failure::failed(
            "bad_value",
            format!("{text:?} is outside the range {name} accepts"),
        ))
    }
}

fn set(settings: &gio::Settings, key: &str, text: &str) -> Outcome {
    let schema_key = schema_key(settings, key)?;
    let value = parse(&schema_key, key, text)?;
    settings
        .set_value(key, &value)
        .map_err(|e| Failure::failed("not_writable", format!("{key}: {e}")))?;
    gio::Settings::sync();
    Ok(Report::new(
        format!("{key} {}\n", show(&settings.value(key))),
        json!({"command": "config.set", "entry": entry(settings, key)}),
    ))
}

fn reset(settings: &gio::Settings, key: &str) -> Outcome {
    schema_key(settings, key)?;
    settings.reset(key);
    gio::Settings::sync();
    Ok(Report::new(
        format!("{key} {}\n", show(&settings.value(key))),
        json!({"command": "config.reset", "entry": entry(settings, key)}),
    ))
}

fn reset_all(settings: &gio::Settings) -> Report {
    let keys = keys(settings);
    for key in &keys {
        settings.reset(key);
    }
    gio::Settings::sync();
    Report::new(
        format!("reset {} keys\n", keys.len()),
        json!({"command": "config.reset", "reset": keys}),
    )
}

/// Where the store lives, for `status`.
pub(crate) fn store_location() -> Option<String> {
    store_path().map(|p| p.display().to_string())
}
