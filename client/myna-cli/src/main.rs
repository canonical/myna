#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "the CLI prints its answers and errors"
)]

//! `myna` - the command line over Myna's core crates. Each subcommand is a
//! module under `cmd/` and a row in `COMMANDS`; `--json` on any of them
//! prints the versioned object documented in `.kb/cli-contract.md`.

mod cli;
mod cmd;

use std::process::ExitCode;

use cli::{Args, Command, Failure, Outcome, json_error, json_object, push_line};

macro_rules! command {
    ($name:literal, $summary:literal, $module:ident) => {
        Command {
            name: $name,
            summary: $summary,
            usage: cmd::$module::USAGE,
            run: |args| Box::pin(cmd::$module::run(args)),
        }
    };
}

const COMMANDS: &[Command] = &[
    command!("config", "read and write Myna's settings", config),
    command!(
        "status",
        "what dictation is doing: the daemon, the providers, the store",
        status
    ),
    command!(
        "toggle",
        "start or stop dictation in the running daemon",
        toggle
    ),
    command!("devices", "list the audio inputs", devices),
    command!(
        "dictate",
        "dictate from the microphone to stdout or the focused field",
        dictate
    ),
    command!("captions", "print live captions of what is heard", captions),
    command!("speak", "read text aloud, or write it to a WAV", speak),
    command!(
        "models",
        "list the providers discovered on this machine",
        models
    ),
    command!(
        "transcribe",
        "transcribe an audio or video file, in this process",
        transcribe
    ),
    command!(
        "process",
        "run text from stdin through a processing setup",
        process
    ),
];

fn usage() -> String {
    let mut text = String::from(
        "myna - offline speech-to-text for the desktop\n\nUSAGE:\n    myna <command> [options]\n\nCOMMANDS:\n",
    );
    for command in COMMANDS {
        push_line(
            &mut text,
            format_args!("    {:<11} {}", command.name, command.summary),
        );
    }
    text.push_str("    testbed     drive a provider from WAV clips, a corpus or the microphone\n");
    text.push_str(
        "\nEvery command takes --json (a versioned object, see the contract) and --help.\n    myna --version\n",
    );
    text
}

#[tokio::main]
async fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let Some(name) = args.first().cloned() else {
        print!("{}", usage());
        return ExitCode::from(2);
    };
    args.remove(0);
    match name.as_str() {
        "-h" | "--help" | "help" => {
            match args
                .first()
                .and_then(|n| COMMANDS.iter().find(|c| c.name == *n))
            {
                Some(command) => print!("{}", command.usage),
                None => print!("{}", usage()),
            }
            ExitCode::SUCCESS
        }
        "-V" | "--version" | "version" => {
            println!("myna {}", env!("MYNA_VERSION"));
            ExitCode::SUCCESS
        }
        "testbed" => cmd::testbed::run(args).await,
        _ => {
            if let Some(command) = COMMANDS.iter().find(|c| c.name == name) {
                run(command, args).await
            } else {
                eprintln!("myna: unknown command {name}\n");
                eprint!("{}", usage());
                ExitCode::from(2)
            }
        }
    }
}

async fn run(command: &Command, rest: Vec<String>) -> ExitCode {
    let mut args = Args::new(rest);
    if args.flag("--help") || args.flag("-h") {
        print!("{}", command.usage);
        return ExitCode::SUCCESS;
    }
    let json = args.flag("--json");
    args.json = json;
    let outcome: Outcome = (command.run)(&mut args).await;
    match outcome {
        Ok(report) => {
            if json {
                println!("{}", json_object(command.name, &report));
            } else {
                print!("{}", report.text);
            }
            ExitCode::SUCCESS
        }
        Err(failure) => fail(command.name, json, &failure),
    }
}

fn fail(name: &str, json: bool, failure: &Failure) -> ExitCode {
    if json {
        println!("{}", json_error(name, failure));
    } else {
        eprintln!("myna {name}: {}", failure.message());
    }
    ExitCode::from(failure.exit_code())
}
