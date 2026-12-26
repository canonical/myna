#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "a probe: what it did is its output"
)]

//! Types text into the focused field through the platform layer's own `IBus`
//! injector, as `myna dictate --inject` does, with no speech in the way. It
//! proves a packaging can reach the host input method (`.kb/packaging-flatpak.md`).
//!
//! `myna-flatpak-probe [--wait SECONDS] TEXT`: waits, binds the focused field,
//! commits TEXT and releases. Exit 0 once committed, 1 with the reason else.

use std::process::ExitCode;
use std::time::Duration;

use myna_desktop::inject::{self, Injector};

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let mut wait = 0;
    let mut text = String::new();
    while let Some(arg) = args.next() {
        if arg == "--wait" {
            wait = args.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        } else {
            text = arg;
        }
    }
    myna_clock::sleep(Duration::from_secs(wait)).await;
    let mut injector = inject::for_process();
    let mut target = match injector.acquire().await {
        Ok(target) => target,
        Err(e) => {
            eprintln!("acquire: {e}");
            return ExitCode::FAILURE;
        }
    };
    let committed = target.commit(&text).await;
    let released = target.release().await;
    match (committed, released) {
        (Ok(()), Ok(())) => {
            println!("committed {} chars", text.chars().count());
            ExitCode::SUCCESS
        }
        (Err(e), _) | (_, Err(e)) => {
            eprintln!("commit: {e}");
            ExitCode::FAILURE
        }
    }
}
