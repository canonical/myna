//! Whether snapd holds a refresh of the myna snap back because an app of it
//! is running (#38). snapd records it on the snap: `GET /v2/snaps/myna`
//! carries `refresh-inhibit` while an auto-refresh waits for the snap's apps
//! to quit. Its socket answers reads to anyone, so the host reads it; the
//! confined daemon could not without a store-approved interface
//! (`snap-refresh-observe` is for snapd-desktop-integration). The Shell
//! extension reads the same thing (`snapdWatch.js`).

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

pub const SOCKET: &str = "/run/snapd.socket";
pub const SOCKET_ENV: &str = "MYNA_SNAPD_SOCKET";
pub const SNAP: &str = "myna";
pub const POLL_ENV: &str = "MYNA_SNAPD_POLL_S";

/// How often the host asks: every five minutes, or the environment's whole
/// seconds for a test.
pub fn poll() -> Duration {
    let secs = std::env::var(POLL_ENV)
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|s| *s > 0)
        .unwrap_or(300);
    Duration::from_secs(secs)
}

/// The socket to ask: the environment's, for a test's snapd, else snapd's.
pub fn socket() -> String {
    std::env::var(SOCKET_ENV)
        .ok()
        .filter(|path| !path.is_empty())
        .unwrap_or_else(|| SOCKET.to_owned())
}

/// Whether snapd's whole HTTP answer says a refresh is held back. Anything
/// it cannot read is no.
pub fn held(response: &str) -> bool {
    let Some((_, body)) = response.split_once("\r\n\r\n") else {
        return false;
    };
    serde_json::from_str::<serde_json::Value>(body).is_ok_and(|v| {
        v.pointer("/result/refresh-inhibit")
            .is_some_and(|i| !i.is_null())
    })
}

/// Ask snapd once. False when it cannot be asked.
pub fn query(socket: &str, snap: &str) -> bool {
    let Ok(mut stream) = UnixStream::connect(socket) else {
        return false;
    };
    let timeout = Some(Duration::from_secs(2));
    drop(stream.set_read_timeout(timeout));
    drop(stream.set_write_timeout(timeout));
    let request = format!("GET /v2/snaps/{snap} HTTP/1.0\r\nHost: localhost\r\n\r\n");
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let mut response = String::new();
    drop(stream.read_to_string(&mut response));
    held(&response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    fn reply(result: &str) -> String {
        format!("HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n{{\"result\":{result}}}")
    }

    #[test]
    fn a_refresh_held_back_reads_as_held() {
        assert!(held(&reply(
            r#"{"name":"myna","refresh-inhibit":{"proceed-time":"x"}}"#
        )));
    }

    #[test]
    fn nothing_held_or_nothing_readable_is_no() {
        assert!(!held(&reply(r#"{"name":"myna"}"#)));
        assert!(!held(&reply(r#"{"refresh-inhibit":null}"#)));
        assert!(!held(
            "HTTP/1.0 404 Not Found\r\n\r\n{\"result\":{\"message\":\"no\"}}"
        ));
        assert!(!held("HTTP/1.0 200 OK\r\n\r\n{\"res"));
        assert!(!held(""));
    }

    #[test]
    fn a_snapd_of_our_own_is_asked_over_its_socket() -> std::io::Result<()> {
        let path = std::env::temp_dir().join(format!("myna-snapd-{}.socket", std::process::id()));
        drop(std::fs::remove_file(&path));
        let listener = UnixListener::bind(&path)?;
        let server = std::thread::spawn(move || -> std::io::Result<()> {
            for answer in [
                reply(r#"{"refresh-inhibit":{"proceed-time":"x"}}"#),
                reply(r#"{"name":"myna"}"#),
            ] {
                let (mut conn, _) = listener.accept()?;
                let mut request = [0_u8; 256];
                drop(conn.read(&mut request));
                conn.write_all(answer.as_bytes())?;
            }
            Ok(())
        });
        let path = path.to_string_lossy().into_owned();
        assert!(query(&path, "myna"), "held");
        assert!(!query(&path, "myna"), "let go");
        server
            .join()
            .map_err(|_panic| std::io::Error::other("the stand-in snapd panicked"))??;
        drop(std::fs::remove_file(&path));
        assert!(!query(&path, "myna"), "no snapd");
        Ok(())
    }
}
