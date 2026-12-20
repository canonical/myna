//! `myna-diarization --socket PATH --model ONNX [--threads N]
//! [--share-provider] [--provider-id ID]`
//!
//! Serves speaker diarization on `PATH` until interrupted, waiting first for
//! the model file to appear. `--share-provider` writes `provider.env` beside
//! the socket, as a snap does on its `inference-provider` slot.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use myna_diarization::engine::DiarizerFactory;
use myna_diarization::{server, share};

const USAGE: &str = "usage: myna-diarization --socket <path> --model <onnx-path> \
                     [--threads <n>] [--share-provider] [--provider-id <id>]";

struct Args {
    socket: PathBuf,
    model: PathBuf,
    threads: usize,
    shared: bool,
    provider_id: Option<String>,
}

fn parse(mut args: impl Iterator<Item = String>) -> Option<Args> {
    let (mut socket, mut model, mut shared) = (None, None, false);
    let (mut threads, mut provider_id) = (1, None);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => socket = Some(PathBuf::from(args.next()?)),
            "--model" => model = Some(PathBuf::from(args.next()?)),
            "--threads" => threads = args.next()?.parse().ok()?,
            "--share-provider" => shared = true,
            "--provider-id" => provider_id = Some(args.next()?),
            _ => return None,
        }
    }
    Some(Args {
        socket: socket?,
        model: model?,
        threads,
        shared,
        provider_id,
    })
}

#[expect(
    clippy::print_stderr,
    reason = "CLI entrypoint prints usage and fatal startup errors to stderr"
)]
#[tokio::main]
async fn main() -> ExitCode {
    let Some(args) = parse(std::env::args().skip(1)) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    match run(args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("myna-diarization: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The snap can be installed before its model component. Exiting would
/// crash-loop into systemd's start limit, and nothing restarts the service
/// when the component arrives, so wait for the file instead.
#[expect(
    clippy::print_stderr,
    reason = "CLI entrypoint reports startup progress to stderr"
)]
async fn wait_for_model(model: &Path) {
    if model.exists() {
        return;
    }
    eprintln!("myna-diarization: waiting for {}", model.display());
    while !model.exists() {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    eprintln!("myna-diarization: model arrived");
}

#[expect(
    clippy::print_stderr,
    reason = "CLI entrypoint reports startup progress to stderr"
)]
async fn run(args: Args) -> Result<(), String> {
    wait_for_model(&args.model).await;
    let factory: Arc<dyn DiarizerFactory> = Arc::new(
        myna_diarization::engine::sortformer_impl::SortformerFactory::load(
            &args.model,
            args.threads,
        )?,
    );
    if args.shared {
        share::share(&args.socket, args.provider_id.as_deref())
            .map_err(|e| format!("failed to write provider.env: {e}"))?;
    }
    eprintln!("myna-diarization listening on {}", args.socket.display());
    let shutdown = async {
        drop(tokio::signal::ctrl_c().await);
    };
    server::serve_unix(&args.socket, factory, shutdown)
        .await
        .map_err(|e| format!("server error: {e}"))
}
