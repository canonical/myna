//! Reading text aloud over speech-dispatcher's SSIP socket.
//!
//! The daemon speaks SSIP itself: the snap has no speech interface, but the
//! connected `desktop-legacy` plug lets it open the user's speechd socket.
//! The service queues the text and speaks it after the connection closes.

use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use myna_platform::speech::{SpeakError, Speaker};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

/// The whole exchange, connect to queued; a wedged service must not hold a
/// dictation's end.
const WITHIN: Duration = Duration::from_secs(3);

/// The user's speechd socket. It is the real path under `/run/user`, not
/// `$XDG_RUNTIME_DIR`, which is private to a snap.
pub fn default_socket() -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let uid = std::fs::metadata("/proc/self").ok()?.uid();
    Some(PathBuf::from(format!(
        "/run/user/{uid}/speech-dispatcher/speechd.sock"
    )))
}

pub struct Ssip {
    socket: Option<PathBuf>,
}

impl Ssip {
    pub fn new(socket: Option<PathBuf>) -> Self {
        Self { socket }
    }

    /// Over the user's own speechd socket.
    pub fn user() -> Self {
        Self::new(default_socket())
    }
}

/// `text` as the SSIP data block: CRLF lines, a leading dot doubled, ended
/// by a line holding one dot.
pub fn frame(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(text.len() + 8);
    for line in text.split('\n') {
        if line.starts_with('.') {
            out.push('.');
        }
        out.push_str(line);
        out.push_str("\r\n");
    }
    out.push_str(".\r\n");
    out
}

/// A language code safe to put on a command line.
fn language_code(language: &str) -> String {
    language
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect()
}

/// The three-digit status of a reply line and whether more lines follow
/// (`230-` continues, `230 ` ends); none for a line that is no reply.
pub fn status(line: &str) -> Option<(u16, bool)> {
    let line = line.trim_end();
    let digits = line.get(..3)?;
    let code: u16 = digits.parse().ok()?;
    match line.as_bytes().get(3) {
        Some(b'-') => Some((code, true)),
        Some(b' ') | None => Some((code, false)),
        _ => None,
    }
}

fn unavailable(e: impl std::fmt::Display) -> SpeakError {
    SpeakError::Unavailable(e.to_string())
}

/// Read one whole reply and return its final status and line.
async fn reply<R: tokio::io::AsyncBufRead + Unpin>(
    from: &mut R,
) -> Result<(u16, String), SpeakError> {
    loop {
        let mut line = String::new();
        if from.read_line(&mut line).await.map_err(unavailable)? == 0 {
            return Err(unavailable("the connection closed"));
        }
        match status(&line) {
            Some((code, false)) => return Ok((code, line.trim_end().to_owned())),
            Some((_, true)) => {}
            None => return Err(unavailable(format!("unexpected reply {line:?}"))),
        }
    }
}

async fn expect<R: tokio::io::AsyncBufRead + Unpin>(
    from: &mut R,
    ok: u16,
) -> Result<(), SpeakError> {
    let (code, line) = reply(from).await?;
    if code == ok {
        Ok(())
    } else {
        Err(SpeakError::Refused(line))
    }
}

async fn send<W: tokio::io::AsyncWrite + Unpin>(to: &mut W, data: &str) -> Result<(), SpeakError> {
    to.write_all(data.as_bytes()).await.map_err(unavailable)
}

async fn exchange(socket: &PathBuf, text: &str, language: Option<&str>) -> Result<(), SpeakError> {
    let stream = UnixStream::connect(socket).await.map_err(unavailable)?;
    let (read, mut write) = stream.into_split();
    let mut read = BufReader::new(read);
    send(&mut write, "SET self CLIENT_NAME myna:dictation:main\r\n").await?;
    expect(&mut read, 208).await?;
    if let Some(code) = language.map(language_code).filter(|c| !c.is_empty()) {
        send(&mut write, &format!("SET self LANGUAGE {code}\r\n")).await?;
        // A language it has no voice for still speaks, in the default one.
        reply(&mut read).await?;
    }
    send(&mut write, "SPEAK\r\n").await?;
    expect(&mut read, 230).await?;
    send(&mut write, &frame(text)).await?;
    expect(&mut read, 225).await?;
    drop(send(&mut write, "QUIT\r\n").await);
    Ok(())
}

#[async_trait]
impl Speaker for Ssip {
    async fn speak(&self, text: &str, language: Option<&str>) -> Result<(), SpeakError> {
        if text.trim().is_empty() {
            return Ok(());
        }
        let Some(socket) = &self.socket else {
            return Err(unavailable("no user runtime directory"));
        };
        tokio::time::timeout(WITHIN, exchange(socket, text, language))
            .await
            .ok()
            .ok_or_else(|| unavailable("it did not answer in time"))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myna_platform::conformance::speech::{run, Fixture, Said};
    use std::sync::{Arc, Mutex};
    use tokio::net::UnixListener;

    #[test]
    fn data_lines_are_crlf_and_dots_doubled() {
        assert_eq!(frame("Hi."), "Hi.\r\n.\r\n");
        assert_eq!(frame("a\n.\n.b\r\nc"), "a\r\n..\r\n..b\r\nc\r\n.\r\n");
        assert_eq!(frame("a\rb"), "a\r\nb\r\n.\r\n");
        assert!(frame("x").ends_with("\r\n.\r\n"));
    }

    #[test]
    fn replies_end_on_a_space_and_continue_on_a_dash() {
        assert_eq!(status("225-12\r\n"), Some((225, true)));
        assert_eq!(status("225 OK MESSAGE QUEUED\r\n"), Some((225, false)));
        assert_eq!(status("208\r\n"), Some((208, false)));
        assert_eq!(status("ok\r\n"), None);
        assert_eq!(status("22x OK"), None);
        assert_eq!(status("2255"), None);
    }

    #[test]
    fn a_language_cannot_carry_a_command() {
        assert_eq!(language_code("pt-BR"), "pt-BR");
        assert_eq!(language_code("en\r\nQUIT"), "enQUIT");
    }

    /// A speechd that takes the commands this client sends and records the
    /// text it is given.
    fn serve(path: PathBuf, heard: Arc<Mutex<Vec<Said>>>, language_ok: bool) {
        let listener = UnixListener::bind(&path).unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let heard = heard.clone();
                tokio::spawn(async move {
                    let (read, mut write) = stream.into_split();
                    let mut read = BufReader::new(read);
                    let (mut language, mut lines, mut data) = (None, Vec::new(), false);
                    let mut line = String::new();
                    while read.read_line(&mut line).await.unwrap_or(0) > 0 {
                        let text = line.trim_end_matches("\r\n").to_owned();
                        line.clear();
                        let answer = if data {
                            if text == "." {
                                data = false;
                                heard
                                    .lock()
                                    .unwrap()
                                    .push((lines.join("\n"), language.take()));
                                "225-1\r\n225 OK MESSAGE QUEUED\r\n"
                            } else {
                                lines.push(text.strip_prefix('.').unwrap_or(&text).to_owned());
                                continue;
                            }
                        } else if text.starts_with("SET self CLIENT_NAME") {
                            "208 OK CLIENT NAME SET\r\n"
                        } else if let Some(code) = text.strip_prefix("SET self LANGUAGE ") {
                            if language_ok {
                                language = Some(code.to_owned());
                                "201 OK LANGUAGE SET\r\n"
                            } else {
                                "404 ERROR INVALID LANGUAGE\r\n"
                            }
                        } else if text == "SPEAK" {
                            data = true;
                            "230 OK RECEIVING DATA\r\n"
                        } else if text == "QUIT" {
                            "231 HAPPY HACKING\r\n"
                        } else {
                            "500 ERROR INTERNAL\r\n"
                        };
                        if write.write_all(answer.as_bytes()).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
    }

    struct Desk {
        dir: PathBuf,
        heard: Arc<Mutex<Vec<Said>>>,
    }

    impl Fixture for Desk {
        fn setup(&mut self) -> Box<dyn Speaker> {
            self.heard.lock().unwrap().clear();
            let socket = self.dir.join("speechd.sock");
            drop(std::fs::remove_file(&socket));
            serve(socket.clone(), self.heard.clone(), true);
            Box::new(Ssip::new(Some(socket)))
        }

        fn said(&mut self) -> Vec<Said> {
            self.heard.lock().unwrap().clone()
        }
    }

    fn dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("myna-ssip-{tag}-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn ssip_passes_the_speech_suite() {
        let dir = dir("suite");
        let mut desk = Desk {
            dir: dir.clone(),
            heard: Arc::default(),
        };
        run(&mut desk).await;
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_language_without_a_voice_still_speaks() {
        let dir = dir("lang");
        let (socket, heard) = (dir.join("s.sock"), Arc::default());
        serve(socket.clone(), Arc::clone(&heard), false);
        Ssip::new(Some(socket))
            .speak("Hi.", Some("xx"))
            .await
            .unwrap();
        assert_eq!(*heard.lock().unwrap(), [("Hi.".to_owned(), None)]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn no_service_is_unavailable() {
        let none = Ssip::new(Some(std::env::temp_dir().join("myna-ssip-nobody.sock")));
        assert!(matches!(
            none.speak("Hi.", None).await,
            Err(SpeakError::Unavailable(_))
        ));
        assert!(matches!(
            Ssip::new(None).speak("Hi.", None).await,
            Err(SpeakError::Unavailable(_))
        ));
        assert_eq!(Ssip::new(None).speak("  ", None).await, Ok(()), "blank");
    }

    #[tokio::test]
    async fn a_service_that_says_no_refuses() {
        let dir = dir("refuse");
        let socket = dir.join("s.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            drop(stream.write_all(b"500 ERROR INTERNAL\r\n").await);
            tokio::time::sleep(Duration::from_secs(1)).await;
        });
        let result = Ssip::new(Some(socket)).speak("Hi.", None).await;
        assert!(matches!(result, Err(SpeakError::Refused(_))), "{result:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_wedged_service_is_given_up_on() {
        let dir = dir("wedge");
        let socket = dir.join("s.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        tokio::spawn(async move {
            let _held = listener.accept().await;
            tokio::time::sleep(Duration::from_secs(30)).await;
        });
        tokio::time::pause();
        let result = Ssip::new(Some(socket)).speak("Hi.", None).await;
        assert!(
            matches!(result, Err(SpeakError::Unavailable(_))),
            "{result:?}"
        );
    }

    #[test]
    fn the_default_socket_is_under_the_real_run_directory() {
        let path = default_socket().unwrap();
        assert!(path.starts_with("/run/user"), "{path:?}");
        assert!(path.ends_with("speech-dispatcher/speechd.sock"));
    }
}
