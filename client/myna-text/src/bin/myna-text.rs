//! `myna-text --socket PATH [--models DIR]... [--catalog DIR] [--share-provider] [--provider-id ID]`
//!
//! Serves the models under each `--models` directory on `PATH` until
//! killed, and lists the others `--catalog` ships manifests for. `--share-provider` writes `provider.env` beside the socket, as
//! a snap does on its `inference-provider` slot.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use myna_text::provider::{self, Provider};
use myna_text::{KINDS, models, share};

const USAGE: &str = "usage: myna-text --socket PATH [--models DIR]... [--catalog DIR] [--share-provider] \
     [--provider-id ID]";

#[expect(
    clippy::print_stderr,
    reason = "CLI entrypoint prints usage and fatal startup errors to stderr"
)]
fn main() -> ExitCode {
    let (mut socket, mut roots, mut shared, mut bad) = (None, Vec::new(), false, false);
    let (mut catalog, mut provider_id) = (None, None);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => socket = args.next().map(PathBuf::from),
            "--models" => match args.next() {
                Some(dir) => roots.push(PathBuf::from(dir)),
                None => bad = true,
            },
            "--catalog" => match args.next() {
                Some(dir) => catalog = Some(PathBuf::from(dir)),
                None => bad = true,
            },
            "--share-provider" => shared = true,
            "--provider-id" => match args.next() {
                Some(id) => provider_id = Some(id),
                None => bad = true,
            },
            _ => bad = true,
        }
    }
    let (Some(socket), false) = (socket, bad) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    match run(
        &socket,
        roots,
        catalog.as_deref(),
        shared,
        provider_id.as_deref(),
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("myna-text: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(
    socket: &Path,
    roots: Vec<PathBuf>,
    catalog: Option<&Path>,
    shared: bool,
    provider_id: Option<&str>,
) -> std::io::Result<()> {
    // Adopt a systemd-activated socket when present; otherwise stage atomically
    // with 0666 before rename (the daemon runs as the user, the provider as root).
    #[expect(
        unsafe_code,
        reason = "socket activation before starting provider threads"
    )]
    // SAFETY: main has not started threads; provider construction happens below.
    let bound = unsafe { myna_core::socket::listen_with_mode(socket, Some(0o666)) }?;
    if shared {
        share::share(socket, provider_id)?;
    }
    myna_core::info_log!("text", "serving {} from {roots:?}", bound);
    let catalog = catalog.map(models::catalog).unwrap_or_default();
    let provider = Provider::new(Box::new(move || models::scan(&roots, KINDS)), catalog);
    provider::serve(bound.listener(), &Arc::new(provider))
}
