//! `myna toggle`: the running daemon's `Toggle` / `ToggleSetup` methods.

use serde_json::json;

use super::daemon;
use crate::cli::{Args, Failure, Outcome, Report};

pub(crate) const USAGE: &str = "\
myna toggle - start dictation if idle, else stop it

USAGE:
    myna toggle [setup-id] [--json]

With a setup id, a dictation that starts runs that setup instead of the one
in use. Bind this command to a key where the desktop has no shortcut portal.
";

pub(crate) async fn run(args: &mut Args) -> Outcome {
    let mut words = args.positionals()?;
    if words.len() > 1 {
        return Err(Failure::Usage(USAGE.into()));
    }
    let setup = words.pop();
    let unreachable = |e: zbus::Error| {
        Failure::failed(
            "daemon_unreachable",
            format!("cannot reach the myna daemon on the session bus: {e}"),
        )
    };
    let connection = daemon::connect().await.map_err(unreachable)?;
    match &setup {
        Some(id) => daemon::call(&connection, "ToggleSetup", &(id.as_str(),)).await,
        None => daemon::call(&connection, "Toggle", &()).await,
    }
    .map_err(unreachable)?;
    Ok(Report::new(
        String::new(),
        json!({"command": "toggle", "toggled": true, "setup": setup}),
    ))
}
