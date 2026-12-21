//! `myna process`: stdin text through a processing setup, in this process.

use std::io::Read as _;

use myna_orchestrator::backend::share::ProviderDirs;
use myna_providers::text;
use serde_json::json;

use super::setup::{Setup, catalog, processing};
use crate::cli::{Args, Failure, Outcome, Report};

pub(crate) const USAGE: &str = "\
myna process - run text from stdin through a processing setup

USAGE:
    myna process [--setup <id>] [--language <code>] [--provider-dir <dir>]... [--json]

Reads stdin, runs the steps of the setup (--setup, else the one in use) on it
through the text providers found as `myna models` finds them, and prints the
result. A step whose model is missing or does not answer passes the text on;
--json says so under `processing`. Nothing is typed or stored.
";

pub(crate) async fn run(args: &mut Args) -> Outcome {
    let asked = args.values("--setup")?.pop();
    let language = args.values("--language")?.pop();
    let dirs = ProviderDirs::discover(
        args.values("--provider-dir")?
            .into_iter()
            .map(Into::into)
            .collect(),
    );
    if !args.positionals()?.is_empty() {
        return Err(Failure::Usage(USAGE.into()));
    }
    let setup = Setup::load(asked.as_deref())?;
    let input = read_stdin().await?;
    let language = language.or_else(|| setup.language());
    let found = catalog(&dirs).await;
    text::warm(&setup.graph, language.as_deref(), &found).await;
    let done = text::process(
        &setup.graph,
        language.as_deref(),
        &found,
        input.trim(),
        None,
    )
    .await;
    Ok(Report::new(
        format!("{}\n", done.text),
        json!({
            "setup": setup.id(asked.as_deref()),
            "language": language,
            "text": done.text,
            "processing": processing(&done),
        }),
    ))
}

async fn read_stdin() -> Result<String, Failure> {
    let read = tokio::task::spawn_blocking(|| {
        let mut input = String::new();
        std::io::stdin().read_to_string(&mut input).map(|_| input)
    })
    .await;
    match read {
        Ok(Ok(input)) => Ok(input),
        Ok(Err(e)) => Err(Failure::failed(
            "bad_input",
            format!("cannot read stdin: {e}"),
        )),
        Err(e) => Err(Failure::failed("bad_input", e.to_string())),
    }
}
