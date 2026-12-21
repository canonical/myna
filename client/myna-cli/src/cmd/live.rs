//! What `dictate`, `captions` and `speak` share: the backend flags, the
//! stop condition of a live run and the check for a busy daemon.

use std::path::PathBuf;
use std::time::Duration;

use myna_orchestrator::backend::share::{BackendSocket, ProviderDirs};

use super::daemon;
use crate::cli::{Args, Failure};

/// The speech backend named by `--socket` or `--provider-dir`, else the
/// providers discovered on this machine.
pub(crate) fn backend(args: &mut Args) -> Result<BackendSocket, Failure> {
    let sockets = args.values("--socket")?;
    let dirs = args.values("--provider-dir")?;
    let dirs = (!dirs.is_empty() || sockets.is_empty())
        .then(|| ProviderDirs::discover(dirs.into_iter().map(Into::into).collect()));
    BackendSocket::from_flags(sockets.into_iter().next().map(Into::into), dirs)
        .map_err(Failure::Usage)?
        .ok_or_else(|| Failure::Usage("no backend".into()))
}

/// The socket of the speech model `wanted` names, else the only one.
pub(crate) fn socket(backend: &BackendSocket, wanted: Option<&str>) -> Result<PathBuf, Failure> {
    backend
        .resolve_for(wanted)
        .map(|provider| provider.socket)
        .map_err(|e| Failure::failed("no_backend", format!("{} ({e})", e.headline())))
}

/// `--seconds <n>`: how long a live run lasts at most.
pub(crate) fn seconds(args: &mut Args) -> Result<Option<Duration>, Failure> {
    let Some(value) = args.values("--seconds")?.pop() else {
        return Ok(None);
    };
    value
        .parse::<f64>()
        .ok()
        .filter(|s| s.is_finite() && *s > 0.0)
        .map(Duration::from_secs_f64)
        .map(Some)
        .ok_or_else(|| Failure::Usage(format!("--seconds wants a positive number, not {value}")))
}

/// A single `--name value`, the last one given.
pub(crate) fn value(args: &mut Args, name: &str) -> Result<Option<String>, Failure> {
    Ok(args.values(name)?.pop())
}

/// Resolves on the first Ctrl-C or SIGTERM, or after `limit`: the run then
/// ends gracefully and says what it heard. A second signal ends the process.
pub(crate) fn stop_signal(
    limit: Option<Duration>,
) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> {
    Box::pin(async move {
        let timer = async {
            match limit {
                Some(limit) => tokio::time::sleep(limit).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = timer => {}
            () = interrupted() => {
                tokio::spawn(async {
                    interrupted().await;
                    std::process::exit(130);
                });
            }
        }
    })
}

async fn interrupted() {
    use tokio::signal::unix::{SignalKind, signal};
    let (Ok(mut term), Ok(mut int)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
    ) else {
        return std::future::pending().await;
    };
    tokio::select! {
        _ = term.recv() => {}
        _ = int.recv() => {}
    }
}

/// Dictation owns the microphone and the input method while the daemon is
/// recording: refuse then, say so, and leave an idle daemon alone (it
/// captures only when its shortcut is pressed).
pub(crate) async fn refuse_if_daemon_busy() -> Result<(), Failure> {
    let Ok(connection) = daemon::connect().await else {
        return Ok(());
    };
    let Ok(all) = daemon::properties(&connection).await else {
        return Ok(());
    };
    match daemon::text(&all, "State").as_str() {
        "" | "idle" => Ok(()),
        busy => Err(Failure::failed(
            "daemon_busy",
            format!(
                "the Myna daemon is dictating right now (state {busy}); stop it first or try again"
            ),
        )),
    }
}
