#![expect(
    clippy::print_stdout,
    reason = "harness=false child probe prints test result line to stdout"
)]

//! Behaviour that depends on the process environment, which a shared test
//! process cannot set: socket activation (`LISTEN_PID`, `LISTEN_FDS`, fd 3)
//! and the session locale. The parent starts this binary again per case.

use std::env;
use std::error::Error;
use std::fs;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::{Command, Stdio};

use myna_core::{language, socket};

type Outcome = Result<(), Box<dyn Error>>;

fn main() -> Outcome {
    let args: Vec<String> = env::args().collect();
    let path = args.get(2).map(String::as_str).unwrap_or_default();
    match args.get(1).map(String::as_str) {
        Some("child-activated") => activated_child(path),
        Some("child-direct") => direct_child(path),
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
    let dir = env::temp_dir().join(format!("myna-process-env-{}", std::process::id()));
    drop(fs::remove_dir_all(&dir));
    fs::create_dir_all(&dir)?;

    let path = dir.join("activated.sock");
    let listener = UnixListener::bind(&path)?;
    let mut sh = Command::new("sh");
    sh.args([
        "-c",
        r#"exec 3<&0 0</dev/null; LISTEN_PID=$$ LISTEN_FDS=1 LISTEN_FDNAMES=x exec "$0" child-activated "$1""#,
        &exe()?,
    ])
    .arg(&path)
    .stdin(Stdio::from(std::os::fd::OwnedFd::from(listener)));
    run(
        sh,
        "a socket passed by systemd is adopted and never unlinked",
    )?;

    let mut child = Command::new(exe()?);
    child.arg("child-direct").arg(dir.join("direct.sock"));
    for name in ["LISTEN_PID", "LISTEN_FDS", "LISTEN_FDNAMES"] {
        child.env_remove(name);
    }
    run(child, "listen binds directly when not socket-activated")?;

    let mut sh = Command::new("sh");
    sh.args([
        "-c",
        r#"LISTEN_PID=1 LISTEN_FDS=1 exec "$0" child-direct "$1""#,
        &exe()?,
    ])
    .arg(dir.join("wrong-pid.sock"));
    run(sh, "a socket meant for another process is not adopted")?;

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

    drop(fs::remove_dir_all(&dir));
    Ok(())
}

fn activated_child(path: &str) -> Outcome {
    #[expect(unsafe_code, reason = "single-threaded process environment probe")]
    // SAFETY: this harness-free child process has not started any threads.
    let bound = unsafe { socket::listen(Path::new("/nonexistent/never-bound.sock")) }?;
    assert!(bound.is_systemd_activated());
    assert!(bound.to_string().ends_with("(from systemd)"));
    for name in ["LISTEN_PID", "LISTEN_FDS", "LISTEN_FDNAMES"] {
        assert!(env::var_os(name).is_none(), "{name} left for children");
    }
    drop(bound);
    assert!(Path::new(path).exists(), "systemd's socket was unlinked");
    Ok(())
}

fn direct_child(path: &str) -> Outcome {
    #[expect(unsafe_code, reason = "single-threaded process environment probe")]
    // SAFETY: this harness-free child process has not started any threads.
    let bound = unsafe { socket::listen(Path::new(path)) }?;
    assert!(!bound.is_systemd_activated());
    assert!(bound.to_string().contains(path));
    for name in ["LISTEN_PID", "LISTEN_FDS", "LISTEN_FDNAMES"] {
        assert!(env::var_os(name).is_none(), "{name} left for children");
    }
    drop(bound);
    assert!(!Path::new(path).exists());
    Ok(())
}

fn locale_child() -> Outcome {
    let expected = env::var("EXPECT")?;
    assert_eq!(language::spoken(None), expected);
    assert_eq!(language::spoken(Some("de")), "de");
    assert_eq!(language::spoken(Some("")), expected);
    Ok(())
}
