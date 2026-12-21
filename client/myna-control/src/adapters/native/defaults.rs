//! What a provider would run with, as its server says it: the provider's
//! own `--print-config`, run the way its unit runs the server. The defaults
//! live in `server/src/myna/server/profiles.py` and nowhere else.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::command::{CancellationToken, CommandRequest, CommandRunner};
use crate::domain::ConfigValue;

/// The settings `provider` would run with, by key. None when the unit or the
/// server cannot be run: the page then shows the file's keys alone.
pub async fn read(
    runner: &dyn CommandRunner,
    provider: &str,
) -> Option<BTreeMap<String, ConfigValue>> {
    let family = super::family(provider);
    let unit = super::provider_unit(provider);
    let shown = run(
        runner,
        "systemctl",
        &["--user", "show", "-p", "ExecStart", "--value", &unit],
    )
    .await?;
    let python = exec_path(&shown)?;
    let printed = run(
        runner,
        &python,
        &[
            "-m",
            "myna.server",
            "--adapter",
            family,
            "--provider-id",
            provider,
            "--print-config",
        ],
    )
    .await?;
    parse(&printed)
}

async fn run(runner: &dyn CommandRunner, program: &str, arguments: &[&str]) -> Option<String> {
    let request = CommandRequest::new(
        program.to_owned(),
        arguments.iter().map(|&a| a.to_owned()).collect(),
    );
    let output = runner.run(request, CancellationToken::new()).await.ok()?;
    (output.exit_status() == Some(0)).then(|| output.stdout().to_owned())
}

/// The program of `systemctl show -p ExecStart --value`'s
/// `{ path=/usr/lib/myna/whisper/bin/python ; argv[]=... }`.
fn exec_path(shown: &str) -> Option<String> {
    let rest = shown.split_once("path=")?.1;
    let path = rest.split(" ;").next()?.trim();
    (!path.is_empty()).then(|| path.to_owned())
}

fn parse(printed: &str) -> Option<BTreeMap<String, ConfigValue>> {
    let Value::Object(settings) = serde_json::from_str(printed).ok()? else {
        return None;
    };
    Some(
        settings
            .into_iter()
            .filter_map(|(key, value)| Some((key, config_value(&value)?)))
            .collect(),
    )
}

fn config_value(value: &Value) -> Option<ConfigValue> {
    match value {
        Value::Bool(flag) => Some(ConfigValue::Boolean(*flag)),
        Value::String(text) => Some(ConfigValue::Text(text.clone())),
        Value::Number(number) => number.as_i64().map(ConfigValue::Integer).or_else(|| {
            let float = number.as_f64()?;
            #[expect(
                clippy::as_conversions,
                clippy::cast_possible_truncation,
                reason = "a whole number a server printed as a float, well inside i64"
            )]
            let whole = (float.fract() == 0.0 && float.abs() < 1e15).then_some(float as i64);
            Some(whole.map_or(ConfigValue::Number(float), ConfigValue::Integer))
        }),
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::{CommandError, CommandOutput, FakeCommandRunner};

    fn block_on<T>(future: impl Future<Output = T>) -> T {
        gio::glib::MainContext::new().block_on(future)
    }

    #[expect(
        clippy::unnecessary_wraps,
        reason = "the scripted outcomes of a fake runner are results"
    )]
    fn said(stdout: &str) -> Result<CommandOutput, CommandError> {
        Ok(CommandOutput::new(Some(0), stdout, ""))
    }

    #[test]
    fn the_program_is_the_one_the_unit_runs() {
        let shown = "{ path=/usr/lib/myna/whisper/bin/python ; argv[]=/usr/lib/myna/whisper/bin/python -m myna.server ; ignore_errors=no ; start_time=[n/a] }\n";
        assert_eq!(
            exec_path(shown).as_deref(),
            Some("/usr/lib/myna/whisper/bin/python")
        );
        assert_eq!(exec_path(""), None);
    }

    #[test]
    fn the_server_prints_the_defaults_and_whole_floats_read_as_integers() {
        let runner = FakeCommandRunner::scripted([
            said("{ path=/p/python ; argv[]=/p/python ; }\n"),
            said(
                r#"{"streaming": false, "sleep-idle-seconds": 300.0, "stream-cadence-seconds": 2.5, "compute-type": "int8"}"#,
            ),
        ]);
        let got = block_on(read(&runner, "myna-whisper")).unwrap();
        assert_eq!(got["sleep-idle-seconds"], ConfigValue::Integer(300));
        assert_eq!(got["stream-cadence-seconds"], ConfigValue::Number(2.5));
        assert_eq!(got["streaming"], ConfigValue::Boolean(false));
        assert_eq!(got["compute-type"], ConfigValue::Text("int8".into()));
        let calls = runner.calls();
        assert_eq!(
            calls[0].arguments().last().unwrap(),
            "myna-server@whisper.service"
        );
        assert_eq!(calls[1].executable(), "/p/python");
        assert!(calls[1].arguments().contains(&"--print-config".to_owned()));
    }

    #[test]
    fn a_unit_or_server_that_cannot_run_leaves_no_defaults() {
        let refused = FakeCommandRunner::scripted([Ok(CommandOutput::new(Some(1), "", "no unit"))]);
        assert_eq!(block_on(read(&refused, "myna-whisper")), None);
        let broken = FakeCommandRunner::scripted([said("{ path=/p/python ; }"), said("Traceback")]);
        assert_eq!(block_on(read(&broken, "myna-whisper")), None);
    }
}
