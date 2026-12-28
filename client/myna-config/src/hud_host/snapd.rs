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

/// Whether a test names a stand-in snapd.
pub fn named() -> bool {
    std::env::var_os(SOCKET_ENV).is_some_and(|path| !path.is_empty())
}

/// Whether the myna snap is installed: its mount is on disk, which asks
/// snapd nothing.
pub fn installed() -> bool {
    ["/snap/myna/current", "/var/lib/snapd/snap/myna/current"]
        .iter()
        .any(|mount| std::path::Path::new(mount).exists())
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

/// What waiting for snapd's next refresh-inhibit notice came to.
#[derive(Debug, PartialEq, Eq)]
pub enum Notice {
    /// snapd recorded one; the time it last repeated, to wait for the next.
    At(String),
    /// None came within the wait.
    Quiet,
    /// snapd could not be asked, or did not answer as expected.
    Unavailable,
}

/// The time of the newest notice in snapd's whole HTTP answer to
/// `GET /v2/notices`, and whether it answered as snapd does at all.
pub fn newest_notice(response: &str) -> Option<Option<String>> {
    let (_, body) = response.split_once("\r\n\r\n")?;
    let value = serde_json::from_str::<serde_json::Value>(body).ok()?;
    let notices = value.pointer("/result")?.as_array()?;
    Some(
        notices
            .iter()
            .filter_map(|n| n.get("last-repeated")?.as_str())
            .max()
            .map(str::to_owned),
    )
}

/// Wait up to `wait` for snapd to record that it holds a refresh back for
/// some snap, after `after` (a notice's time) when given. Its socket answers
/// notices to anyone, like the snap's own record; the notice names no snap
/// (its key is "-"), so it says only that the snap should be asked.
pub fn wait_inhibit_notice(socket: &str, after: Option<&str>, wait: Duration) -> Notice {
    let Ok(mut stream) = UnixStream::connect(socket) else {
        return Notice::Unavailable;
    };
    let timeout = Some(wait + Duration::from_secs(5));
    drop(stream.set_read_timeout(timeout));
    drop(stream.set_write_timeout(timeout));
    let after = after.map_or_else(String::new, |t| format!("&after={t}"));
    let request = format!(
        "GET /v2/notices?types=refresh-inhibit{after}&timeout={}s HTTP/1.0\r\nHost: localhost\r\n\r\n",
        wait.as_secs()
    );
    if stream.write_all(request.as_bytes()).is_err() {
        return Notice::Unavailable;
    }
    let mut response = String::new();
    drop(stream.read_to_string(&mut response));
    match newest_notice(&response) {
        Some(Some(at)) => Notice::At(at),
        Some(None) => Notice::Quiet,
        None => Notice::Unavailable,
    }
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
    fn the_newest_notice_is_read_from_snapds_answer() {
        assert_eq!(
            newest_notice(&reply(
                r#"[{"last-repeated":"2026-12-28T14:32:04.6Z"},{"last-repeated":"2026-12-28T15:00:00.1Z"}]"#
            )),
            Some(Some("2026-12-28T15:00:00.1Z".to_owned()))
        );
        assert_eq!(newest_notice(&reply("[]")), Some(None));
        assert_eq!(newest_notice(&reply(r#"{"name":"myna"}"#)), None);
        assert_eq!(newest_notice("HTTP/1.0 200 OK\r\n\r\nnot json"), None);
        assert_eq!(newest_notice(""), None);
    }

    #[test]
    fn a_notice_is_waited_for_over_snapds_socket() -> std::io::Result<()> {
        let path = std::env::temp_dir().join(format!("myna-notice-{}.socket", std::process::id()));
        drop(std::fs::remove_file(&path));
        let listener = UnixListener::bind(&path)?;
        let server = std::thread::spawn(move || -> std::io::Result<Vec<String>> {
            let mut asked = Vec::new();
            for answer in [
                reply(r#"[{"last-repeated":"2026-12-28T15:00:00Z"}]"#),
                reply("[]"),
                reply(r#"{"name":"myna"}"#),
            ] {
                let (mut conn, _) = listener.accept()?;
                let mut request = [0_u8; 512];
                let n = conn.read(&mut request)?;
                asked.push(String::from_utf8_lossy(&request[..n]).into_owned());
                conn.write_all(answer.as_bytes())?;
            }
            Ok(asked)
        });
        let path_str = path.to_string_lossy().into_owned();
        let wait = Duration::from_secs(30);
        assert_eq!(
            wait_inhibit_notice(&path_str, None, wait),
            Notice::At("2026-12-28T15:00:00Z".to_owned())
        );
        assert_eq!(
            wait_inhibit_notice(&path_str, Some("2026-12-28T15:00:00Z"), wait),
            Notice::Quiet
        );
        assert_eq!(
            wait_inhibit_notice(&path_str, None, wait),
            Notice::Unavailable
        );
        let asked = server
            .join()
            .map_err(|_panic| std::io::Error::other("the stand-in snapd panicked"))??;
        assert!(asked[0].starts_with("GET /v2/notices?types=refresh-inhibit&timeout=30s "));
        assert!(asked[1].contains("&after=2026-12-28T15:00:00Z&timeout=30s "));
        drop(std::fs::remove_file(&path));
        assert_eq!(
            wait_inhibit_notice(&path_str, None, wait),
            Notice::Unavailable
        );
        Ok(())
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
