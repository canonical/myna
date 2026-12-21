#![expect(
    clippy::print_stdout,
    reason = "harness=false child probe prints test result line to stdout"
)]

//! Behaviour that depends on the process environment, which a shared test
//! process cannot set: the session locale and the installed schema. The parent starts this binary again
//! per case.

use std::env;
use std::error::Error;
use std::process::Command;

use myna_settings::{Settings, language};

type Outcome = Result<(), Box<dyn Error>>;

fn main() -> Outcome {
    let args: Vec<String> = env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("child-locale") => locale_child(),
        Some("child-store") => store_child(),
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
    let scratch = env::temp_dir().join(format!("myna-settings-store-{}", std::process::id()));
    let keyfile = scratch.join("elsewhere/keyfile");
    std::fs::create_dir_all(keyfile.parent().ok_or("no parent")?)?;
    std::fs::write(&keyfile, "[com/canonical/myna/dictation]\nsounds=false\n")?;
    let mut child = Command::new(exe()?);
    child
        .arg("child-store")
        .env_clear()
        // cargo llvm-cov collects the child's profile only through this.
        .envs(env::vars_os().filter(|(k, _)| k == "LLVM_PROFILE_FILE"))
        .env("HOME", scratch.join("home"))
        .env("GSETTINGS_SCHEMA_DIR", env!("MYNA_TEST_SCHEMA_DIR"))
        .env("KEYFILE", &keyfile);
    let outcome = run(child, "a store at another path");
    std::fs::remove_dir_all(&scratch)?;
    outcome
}

fn locale_child() -> Outcome {
    let expected = env::var("EXPECT")?;
    assert_eq!(language::spoken(None), expected);
    assert_eq!(language::spoken(Some("de")), "de");
    assert_eq!(language::spoken(Some("")), expected);
    Ok(())
}

fn store_child() -> Outcome {
    assert!(Settings::load().sounds, "the environment's store is empty");
    assert!(!Settings::load_from(env::var_os("KEYFILE").ok_or("KEYFILE")?.as_ref()).sounds);
    Ok(())
}
