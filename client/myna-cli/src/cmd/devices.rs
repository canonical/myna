//! `myna devices`: the `PipeWire` input devices, through `myna-audio`.

use std::time::Duration;

use serde_json::{Value, json};

use crate::cli::{Args, Failure, Outcome, Report, push_line};

pub(crate) const USAGE: &str = "\
myna devices - list the audio inputs

USAGE:
    myna devices [--json]

Each device is its stable node name (what `--target` takes) and its label.
";

fn report(devices: &[myna_audio::InputDevice]) -> Report {
    let mut text = String::new();
    let list: Vec<Value> = devices
        .iter()
        .map(|d| {
            push_line(&mut text, format_args!("{}\t{}", d.node_name, d.label));
            json!({"node_name": d.node_name, "label": d.label})
        })
        .collect();
    if list.is_empty() {
        text.push_str("(no input devices)\n");
    }
    Report::new(text, json!({"command": "devices", "devices": list}))
}

pub(crate) async fn run(args: &mut Args) -> Outcome {
    if !args.positionals()?.is_empty() {
        return Err(Failure::Usage(USAGE.into()));
    }
    let devices = myna_audio::InputDevices::new()
        .map_err(|e| Failure::failed("no_audio", format!("cannot enumerate input devices: {e}")))?;
    let mut watch = devices.watch();
    // The registry delivers the initial set a beat after connecting.
    drop(tokio::time::timeout(Duration::from_millis(500), watch.changed()).await);
    Ok(report(&devices.list()))
}
