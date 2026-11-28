//! `myna-text --socket PATH [--models DIR]... [--share-provider]`
//!
//! Serves the models under each `--models` directory on `PATH` until
//! killed. `--share-provider` writes `provider.env` beside the socket, as
//! a snap does on its `inference-provider` slot.

use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use myna_text::provider::{self, Provider};
use myna_text::{models, share, KINDS};

const USAGE: &str = "usage: myna-text --socket PATH [--models DIR]... [--share-provider]";

fn main() -> ExitCode {
    let (mut socket, mut roots, mut shared, mut bad) = (None, Vec::new(), false, false);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => socket = args.next().map(PathBuf::from),
            "--models" => match args.next() {
                Some(dir) => roots.push(PathBuf::from(dir)),
                None => bad = true,
            },
            "--share-provider" => shared = true,
            _ => bad = true,
        }
    }
    let (Some(socket), false) = (socket, bad) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    match run(socket, roots, shared) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("myna-text: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(socket: PathBuf, roots: Vec<PathBuf>, shared: bool) -> std::io::Result<()> {
    if let Some(dir) = socket.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // A socket left by a killed provider makes bind fail.
    let _ = std::fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket)?;
    // The daemon runs as the user, the provider as root.
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o666))?;
    if shared {
        share::share(&socket)?;
    }
    myna_core::info_log!("text", "serving {} from {roots:?}", socket.display());
    let provider = Provider::new(Box::new(move || models::scan(&roots, KINDS)));
    provider::serve(&listener, &Arc::new(provider))
}
