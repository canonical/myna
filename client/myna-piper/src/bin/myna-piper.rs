//! `myna-piper --socket PATH --voices DIR... [--espeak PATH] [--threads N]
//! [--share-provider] [--provider-id ID]`
//!
//! Serves the voices under each `--voices` directory on `PATH` until killed.
//! `--share-provider` writes `provider.env` beside the socket, as a snap
//! does on its `inference-provider` slot.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use myna_piper::phonemes::Espeak;
use myna_piper::server::Server;
use myna_piper::share;
use myna_piper::synth::Onnx;

const USAGE: &str = "usage: myna-piper --socket PATH --voices DIR... [--espeak PATH] \
                     [--threads N] [--share-provider] [--provider-id ID]";

struct Args {
    socket: PathBuf,
    voices: Vec<PathBuf>,
    espeak: PathBuf,
    threads: usize,
    shared: bool,
    provider_id: Option<String>,
}

fn parse(mut args: impl Iterator<Item = String>) -> Option<Args> {
    let (mut socket, mut voices, mut shared) = (None, Vec::new(), false);
    let mut provider_id = None;
    let (mut espeak, mut threads) = (PathBuf::from("espeak-ng"), 2);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => socket = Some(PathBuf::from(args.next()?)),
            "--voices" => voices.push(PathBuf::from(args.next()?)),
            "--espeak" => espeak = PathBuf::from(args.next()?),
            "--threads" => threads = args.next()?.parse().ok()?,
            "--share-provider" => shared = true,
            "--provider-id" => provider_id = Some(args.next()?),
            _ => return None,
        }
    }
    Some(Args {
        socket: socket?,
        voices,
        espeak,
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
            eprintln!("myna-piper: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: Args) -> std::io::Result<()> {
    // The daemon runs as the user, the provider as root.
    #[expect(
        unsafe_code,
        reason = "socket activation before starting provider threads"
    )]
    // SAFETY: main has not started threads; server construction happens below.
    let bound = unsafe { myna_core::socket::listen_with_mode(&args.socket, Some(0o666)) }?;
    if args.shared {
        share::share(&args.socket, args.provider_id.as_deref())?;
    }
    myna_core::info_log!("piper", "serving {} from {:?}", bound, args.voices);
    let server = Server::new(
        args.voices,
        Box::new(Espeak(args.espeak)),
        Box::new(Onnx {
            threads: args.threads,
        }),
    );
    Arc::new(server).serve(bound.listener())
}
