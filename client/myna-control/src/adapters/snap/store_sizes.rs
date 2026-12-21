//! The Snap Store's download sizes, components included, which snapd does
//! not pass on. The question is the one snapd asks before a download, so it
//! is answered for a channel's branch too. It names Myna's snaps and this
//! machine's architecture, and nothing else.

use gio::glib;
use serde::Deserialize;
use serde_json::json;
use soup::prelude::*;

use crate::adapters::snap::install::INSTALL_CHANNEL;
use crate::downloads::{ProviderSizes, StoreSizes, architecture};

const STORE: &str = "https://api.snapcraft.io/v2/snaps/refresh";

/// Seconds without a byte before the store is given up on.
const TIMEOUT: u32 = 15;

#[derive(Deserialize)]
struct Answer {
    results: Vec<Found>,
}

#[derive(Deserialize)]
struct Found {
    name: Option<String>,
    snap: Option<Snap>,
}

#[derive(Deserialize)]
struct Snap {
    download: Download,
    #[serde(default)]
    resources: Vec<Resource>,
}

#[derive(Deserialize)]
struct Resource {
    name: String,
    download: Download,
}

#[derive(Deserialize)]
struct Download {
    size: u64,
}

/// The sizes of `snaps` on the channel Settings installs from. One the store
/// does not have there is left out.
pub async fn sizes(snaps: &[&str]) -> Result<StoreSizes, String> {
    ask(STORE, snaps).await
}

async fn ask(url: &str, snaps: &[&str]) -> Result<StoreSizes, String> {
    let actions: Vec<_> = snaps
        .iter()
        .map(|snap| {
            json!({"action": "download", "instance-key": snap, "name": snap,
                "channel": INSTALL_CHANNEL})
        })
        .collect();
    let body = json!({"context": [], "actions": actions, "fields": ["download", "resources"]});
    let message = soup::Message::new("POST", url).map_err(|error| error.to_string())?;
    if let Some(headers) = message.request_headers() {
        headers.append("Snap-Device-Series", "16");
        headers.append("Snap-Device-Architecture", architecture());
    }
    message.set_request_body_from_bytes(
        Some("application/json"),
        Some(&glib::Bytes::from_owned(body.to_string())),
    );
    let session = soup::Session::new();
    session.set_timeout(TIMEOUT);
    // The store refuses a question without one.
    session.set_user_agent("myna-config");
    let answer = session
        .send_and_read_future(&message, glib::Priority::DEFAULT)
        .await
        .map_err(|error| error.to_string())?;
    if message.status() != soup::Status::Ok {
        let said = String::from_utf8_lossy(&answer);
        return Err(format!("the store answered {:?}: {said}", message.status()));
    }
    parse(&answer)
}

fn parse(answer: &[u8]) -> Result<StoreSizes, String> {
    let answer: Answer = serde_json::from_slice(answer).map_err(|error| error.to_string())?;
    let found = answer.results.into_iter().filter_map(|found| {
        let snap = found.snap?;
        let components = snap.resources.into_iter();
        Some((
            found.name?,
            ProviderSizes {
                provider: snap.download.size,
                components: components.map(|c| (c.name, c.download.size)).collect(),
            },
        ))
    });
    Ok(found.collect())
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    use super::*;

    /// What the store answers one question with, and the question.
    fn asked(status: &str, body: &str) -> (Result<StoreSizes, String>, String) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/refresh", listener.local_addr().unwrap());
        let reply = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let store = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut heard = Vec::new();
            let mut chunk = [0; 4096];
            while !heard.ends_with(b"}") {
                let n = stream.read(&mut chunk).unwrap();
                assert_ne!(n, 0, "the question ended early");
                heard.extend_from_slice(&chunk[..n]);
            }
            stream.write_all(reply.as_bytes()).unwrap();
            String::from_utf8(heard).unwrap()
        });
        let context = glib::MainContext::new();
        let answer = context
            .with_thread_default(|| context.block_on(ask(&url, &["myna", "myna-whisper"])))
            .unwrap();
        (answer, store.join().unwrap())
    }

    #[test]
    fn the_store_is_asked_for_the_channel_settings_installs_from() {
        let (sizes, question) = asked(
            "200 OK",
            r#"{"results": [
                {"result": "download", "name": "myna", "snap": {"download": {"size": 10}}},
                {"result": "download", "name": "myna-whisper", "snap": {
                    "download": {"size": 120},
                    "resources": [{"name": "model-base", "download": {"size": 150}}]}},
                {"result": "error", "name": "myna-gone", "error": {"code": "name-not-found"}}
            ]}"#,
        );
        let sizes = sizes.unwrap();
        assert_eq!(sizes.len(), 2);
        assert_eq!(sizes["myna"].provider, 10);
        assert_eq!(sizes["myna-whisper"].components["model-base"], 150);
        assert!(question.contains(&format!(r#""channel":"{INSTALL_CHANNEL}""#)));
        assert!(question.contains(&format!("Snap-Device-Architecture: {}", architecture())));
        assert!(question.contains("User-Agent: myna-config"), "{question}");
    }

    #[test]
    fn a_store_that_is_down_gives_no_sizes() {
        let (sizes, _) = asked("503 Service Unavailable", "down");
        assert!(sizes.unwrap_err().contains("ServiceUnavailable: down"));
        assert!(asked("200 OK", "not json").0.is_err());
    }
}
