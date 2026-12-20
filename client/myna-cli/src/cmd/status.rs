//! `myna status`: the daemon's published state, the providers and the store.

use serde_json::{Value, json};

use super::{config, daemon, models};
use crate::cli::{Args, Failure, Outcome, Report, push_line};
use myna_orchestrator::backend::share::ProviderDirs;

pub(crate) const USAGE: &str = "\
myna status - what dictation is doing

USAGE:
    myna status [--provider-dir <dir>]... [--watch-mounts] [--json]

Reads the running daemon over the session bus, the providers it could use
(see `myna models`) and where the settings store is. A daemon that is not
running is an answer, not an error: the exit status is 0.
";

pub(crate) async fn run(args: &mut Args) -> Outcome {
    let dirs = args.values("--provider-dir")?;
    let watch = args.flag("--watch-mounts");
    if !args.positionals()?.is_empty() {
        return Err(Failure::Usage(USAGE.into()));
    }
    let dirs =
        ProviderDirs::discover(dirs.into_iter().map(Into::into).collect()).watching_mounts(watch);

    let (daemon_json, daemon_text) = read_daemon().await;
    let providers = models::listing(&dirs);
    let store = config::store_location();
    let text = format!(
        "daemon     {}\n{daemon_text}\nproviders\n{}\nstore      {}\n",
        daemon::BUS_NAME,
        indent(&providers.text),
        store.as_deref().unwrap_or("(none: no HOME)"),
    );
    Ok(Report::new(
        text,
        json!({
            "command": "status",
            "daemon": daemon_json,
            "providers": providers.data.get("models"),
            "store": {"path": store},
        }),
    ))
}

fn indent(text: &str) -> String {
    text.lines().fold(String::new(), |mut out, l| {
        push_line(&mut out, format_args!("  {l}"));
        out
    })
}

async fn read_daemon() -> (Value, String) {
    let all = match daemon::connect().await {
        Ok(connection) => daemon::properties(&connection).await,
        Err(e) => Err(e),
    };
    match all {
        Ok(all) => {
            let state = daemon::text(&all, "State");
            let message = daemon::text(&all, "StatusMessage");
            let packaging = serde_json::from_str::<Value>(&daemon::text(&all, "Packaging"))
                .unwrap_or(Value::Null);
            let text = format!(
                "  {:<11}{state}\n  {:<11}{}\n",
                "state",
                "status",
                if message.is_empty() {
                    "(none)"
                } else {
                    &message
                },
            );
            (
                json!({
                    "reachable": true,
                    "state": state,
                    "status_message": message,
                    "activation": daemon::text(&all, "Activation"),
                    "last_error": daemon::text(&all, "LastError"),
                    "backend_warning": daemon::text(&all, "BackendWarning"),
                    "packaging": packaging,
                }),
                text,
            )
        }
        Err(e) => (
            json!({"reachable": false, "error": e.to_string()}),
            format!("  {:<11}not reachable ({e})\n", "state"),
        ),
    }
}
