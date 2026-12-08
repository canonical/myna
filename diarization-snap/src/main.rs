mod engine;
mod protocol;
mod server;

use std::path::PathBuf;
use std::sync::Arc;

fn usage() -> ! {
    eprintln!(
        "usage: myna-diarization --socket <path> --model <onnx-path> [--threads <n>] [--share-provider]"
    );
    std::process::exit(2);
}

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let mut socket: Option<PathBuf> = None;
    let mut model: Option<PathBuf> = None;
    let mut threads: usize = 1;
    let mut share_provider = false;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => socket = args.next().map(PathBuf::from),
            "--model" => model = args.next().map(PathBuf::from),
            "--threads" => {
                threads = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| usage());
            }
            "--share-provider" => share_provider = true,
            _ => usage(),
        }
    }

    let socket = socket.unwrap_or_else(|| usage());
    let model = model.unwrap_or_else(|| usage());

    #[cfg(feature = "sortformer")]
    let factory: Arc<dyn engine::DiarizerFactory> =
        match engine::sortformer_impl::SortformerFactory::load(&model, threads) {
            Ok(f) => Arc::new(f),
            Err(e) => {
                eprintln!("myna-diarization: {e}");
                std::process::exit(1);
            }
        };

    #[cfg(not(feature = "sortformer"))]
    {
        let _ = (socket, model, threads, share_provider);
        eprintln!("myna-diarization built without sortformer feature");
        std::process::exit(1);
    }

    #[cfg(feature = "sortformer")]
    {
        if share_provider {
            if let Err(e) = server::write_provider_env(&socket) {
                eprintln!("myna-diarization: failed to write provider.env: {e}");
                std::process::exit(1);
            }
        }
        eprintln!("myna-diarization listening on {}", socket.display());
        let shutdown = async {
            let _ = tokio::signal::ctrl_c().await;
        };
        if let Err(e) = server::serve_unix(&socket, factory, shutdown).await {
            eprintln!("myna-diarization: server error: {e}");
            std::process::exit(1);
        }
    }
}
