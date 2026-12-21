//! `myna-diarization --socket PATH --model ONNX... [--threads N]
//! [--share-provider] [--provider-id ID]`
//!
//! Serves speaker diarization on `PATH` until interrupted, waiting first for
//! a model file to appear: the first `--model` that exists, so a per-user and
//! a system install can both be named. `--share-provider` writes `provider.env` beside
//! the socket, as a snap does on its `inference-provider` slot.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use myna_diarization::engine::DiarizerFactory;
use myna_diarization::{server, share};

const USAGE: &str = "usage: myna-diarization --socket <path> --model <onnx-path>... \
                     [--threads <n>] [--share-provider] [--provider-id <id>]";

struct Args {
    socket: PathBuf,
    models: Vec<PathBuf>,
    threads: usize,
    shared: bool,
    provider_id: Option<String>,
}

fn parse(mut args: impl Iterator<Item = String>) -> Option<Args> {
    let (mut socket, mut models, mut shared) = (None, Vec::new(), false);
    let (mut threads, mut provider_id) = (1, None);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => socket = Some(PathBuf::from(args.next()?)),
            "--model" => models.push(PathBuf::from(args.next()?)),
            "--threads" => threads = args.next()?.parse().ok()?,
            "--share-provider" => shared = true,
            "--provider-id" => provider_id = Some(args.next()?),
            _ => return None,
        }
    }
    Some(Args {
        socket: socket?,
        models: (!models.is_empty()).then_some(models)?,
        threads,
        shared,
        provider_id,
    })
}

#[expect(
    clippy::print_stderr,
    reason = "CLI entrypoint prints usage and fatal startup errors to stderr"
)]
fn main() -> ExitCode {
    let Some(args) = parse(std::env::args().skip(1)) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("myna-diarization: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The model can be installed after the service starts (a unit is socket
/// activated, and a snap's component arrives separately). Exiting would
/// crash-loop into systemd's start limit, and nothing restarts the service
/// when the model arrives, so wait for the first candidate to appear.
#[expect(
    clippy::print_stderr,
    reason = "CLI entrypoint reports startup progress to stderr"
)]
async fn wait_for_model(models: &[PathBuf]) -> PathBuf {
    if let Some(found) = models.iter().find(|m| m.exists()) {
        return found.clone();
    }
    if let Some(first) = models.first() {
        eprintln!("myna-diarization: waiting for {}", first.display());
    }
    loop {
        tokio::time::sleep(Duration::from_millis(500)).await;
        if let Some(found) = models.iter().find(|m| m.exists()) {
            eprintln!("myna-diarization: model arrived");
            return found.clone();
        }
    }
}

fn run(args: Args) -> Result<(), String> {
    // Adopt a systemd-activated socket when present; otherwise stage one
    // atomically, open to the per-user daemon.
    #[expect(
        unsafe_code,
        reason = "socket activation before the runtime starts threads"
    )]
    // SAFETY: no thread has started yet; the runtime is built below.
    let bound = unsafe { myna_core::socket::listen_with_mode(&args.socket, Some(0o666)) }
        .map_err(|e| format!("cannot listen on {}: {e}", args.socket.display()))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("cannot start the runtime: {e}"))?;
    runtime.block_on(serve(args, bound))
}

#[expect(
    clippy::print_stderr,
    reason = "CLI entrypoint reports startup progress to stderr"
)]
async fn serve(args: Args, bound: myna_core::socket::BoundSocket) -> Result<(), String> {
    let model = wait_for_model(&args.models).await;
    let factory: Arc<dyn DiarizerFactory> = Arc::new(
        myna_diarization::engine::sortformer_impl::SortformerFactory::load(&model, args.threads)?,
    );
    if args.shared {
        share::share(&args.socket, args.provider_id.as_deref())
            .map_err(|e| format!("failed to write provider.env: {e}"))?;
    }
    eprintln!("myna-diarization listening on {bound}");
    let (listener, guard) = bound.into_parts();
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("cannot serve the socket: {e}"))?;
    let listener = tokio::net::UnixListener::from_std(listener)
        .map_err(|e| format!("cannot serve the socket: {e}"))?;
    let shutdown = async {
        drop(tokio::signal::ctrl_c().await);
    };
    let served = server::serve(listener, factory, shutdown).await;
    drop(guard);
    served.map_err(|e| format!("server error: {e}"))
}
