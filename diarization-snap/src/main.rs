mod engine;
mod protocol;
mod server;

use std::path::PathBuf;
use std::sync::Arc;

fn usage() -> ! {
    eprintln!(
        "usage: myna-diarization --socket <path> --model <onnx-path> [--threads <n>] [--share-provider] [--provider-id <id>]"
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
    let mut provider_id: Option<String> = None;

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
            "--provider-id" => provider_id = Some(args.next().unwrap_or_else(|| usage())),
            _ => usage(),
        }
    }

    let socket = socket.unwrap_or_else(|| usage());
    let model = model.unwrap_or_else(|| usage());

    // The snap can be installed before its model component. Exiting would
    // crash-loop into systemd's start limit, and nothing restarts the service
    // when the component arrives, so wait for the file instead.
    wait_for_model(&model).await;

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
        let _ = (socket, model, threads, share_provider, provider_id);
        eprintln!("myna-diarization built without sortformer feature");
        std::process::exit(1);
    }

    #[cfg(feature = "sortformer")]
    {
        if share_provider
            && let Err(e) = server::write_provider_env(&socket, provider_id.as_deref())
        {
            eprintln!("myna-diarization: failed to write provider.env: {e}");
            std::process::exit(1);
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

async fn wait_for_model(model: &std::path::Path) {
    if model.exists() {
        return;
    }
    eprintln!("myna-diarization: waiting for {}", model.display());
    while !model.exists() {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    eprintln!("myna-diarization: model arrived");
}
