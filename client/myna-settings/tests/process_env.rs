#![expect(
    clippy::print_stdout,
    reason = "harness=false child probe prints test result line to stdout"
)]

//! Behaviour that depends on the process environment, which a shared test
//! process cannot set: the session locale. The parent starts this binary again
//! per case.

use std::env;
use std::error::Error;
use std::process::Command;

use myna_settings::language;

type Outcome = Result<(), Box<dyn Error>>;

fn main() -> Outcome {
    let args: Vec<String> = env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("child-locale") => locale_child(),
        _ => parent(),
    }
}

fn exe() -> Result<String, Box<dyn Error>> {
    Ok(env::current_exe()?.to_string_lossy().into_owned())
}

fn run(mut command: Command, case: &str) -> Outcome {
    let status = command.status()?;
    assert!(status.success(), "{case}: {status}");
    println!("{case}: ok");
    Ok(())
}

fn parent() -> Outcome {
    for (language_names, expected) in [("fr_FR:de", "fr"), ("pt_BR", "pt"), ("C", "en")] {
        let mut child = Command::new(exe()?);
        child
            .arg("child-locale")
            .env_remove("LC_ALL")
            .env_remove("LC_MESSAGES")
            .env_remove("LANG")
            .env("LANGUAGE", language_names)
            .env("EXPECT", expected);
        run(child, &format!("session language {language_names}"))?;
    }
    Ok(())
}

fn locale_child() -> Outcome {
    let expected = env::var("EXPECT")?;
    assert_eq!(language::spoken(None), expected);
    assert_eq!(language::spoken(Some("de")), "de");
    assert_eq!(language::spoken(Some("")), expected);
    Ok(())
}
