//! Binding the sockets Myna's processes serve on.

use std::path::Path;
use std::time::Duration;

use tokio::net::UnixListener;

/// First socket bind retry delay; doubles per failure up to [`RETRY_MAX`].
const RETRY_START: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(30);

/// [`bind`] `path`, however long it takes to be there.
pub async fn bind_retrying(
    tag: &'static str,
    what: &str,
    path: &Path,
) -> (UnixListener, myna_core::socket::SocketGuard) {
    let mut delay = RETRY_START;
    loop {
        match bind(path) {
            Ok(bound) => return bound,
            Err(e) if delay == RETRY_START => myna_core::info_log!(
                tag,
                "cannot bind {what} {} ({e}); retrying, backing off to {RETRY_MAX:?}",
                path.display()
            ),
            Err(e) => myna_core::dbg_log!(tag, "still cannot bind {what} {} ({e})", path.display()),
        }
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(RETRY_MAX);
    }
}

/// Atomically stage (0700 dir, 0600 mode before rename) and bind `path`,
/// replacing a stale socket a crashed daemon left behind.
fn bind(path: &Path) -> std::io::Result<(UnixListener, myna_core::socket::SocketGuard)> {
    let (std_listener, guard) = myna_core::socket::bind(path)?.into_parts();
    std_listener.set_nonblocking(true)?;
    Ok((UnixListener::from_std(std_listener)?, guard))
}
