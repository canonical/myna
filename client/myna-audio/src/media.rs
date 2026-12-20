//! Media files as the speech models take them: 16 kHz mono S16LE PCM.
//!
//! `GStreamer`'s command-line tools do the decoding, so no `GStreamer` library
//! is linked and the caller can be a GTK app, the daemon or a CLI.
//! [`probe_duration`] says how long a file is, and [`Decoder`] streams its
//! sound (never a video's pictures) as it is read. Nothing is written to
//! disk and nothing but PCM leaves the decoder.

use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};

/// Sample rate of the PCM a [`Decoder`] yields.
pub const SAMPLE_RATE: u32 = 16_000;

/// Bytes per second of that PCM: 16-bit mono.
pub const BYTES_PER_SECOND: u32 = SAMPLE_RATE * 2;

/// Why a file cannot be decoded.
#[derive(Debug)]
pub enum MediaError {
    /// `GStreamer`'s command-line tools are not installed.
    ToolsMissing(io::Error),
    /// The tools ran and found no media in the file.
    Unreadable,
}

impl std::fmt::Display for MediaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ToolsMissing(e) => write!(f, "GStreamer is missing: {e}"),
            Self::Unreadable => f.write_str("not a media file"),
        }
    }
}

impl std::error::Error for MediaError {}

fn hex(nibble: u8) -> char {
    char::from_digit(u32::from(nibble), 16).map_or('0', |c| c.to_ascii_uppercase())
}

/// The `file://` URI of `path`, made absolute and percent-encoded.
pub fn file_uri(path: &Path) -> io::Result<String> {
    use std::os::unix::ffi::OsStrExt;

    let absolute = std::path::absolute(path)?;
    let mut uri = String::from("file://");
    for &byte in absolute.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-_.~".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            uri.push('%');
            uri.push(hex(byte >> 4));
            uri.push(hex(byte & 15));
        }
    }
    Ok(uri)
}

/// The length of the media at `uri` in seconds; `None` when it is not media
/// or the tools are missing. Blocks while `gst-discoverer-1.0` runs.
pub fn probe_duration(uri: &str) -> Option<f64> {
    let out = Command::new("gst-discoverer-1.0")
        .arg(uri)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_duration(&String::from_utf8_lossy(&out.stdout))
}

/// The duration in seconds `gst-discoverer-1.0` reports, as
/// `Duration: 0:01:02.500000000`.
pub fn parse_duration(discoverer: &str) -> Option<f64> {
    let line = discoverer
        .lines()
        .find_map(|l| l.trim().strip_prefix("Duration:"))?;
    let mut seconds = 0.0;
    for part in line.trim().split(':') {
        seconds = seconds * 60.0 + part.trim().parse::<f64>().ok()?;
    }
    (seconds > 0.0).then_some(seconds)
}

/// The decoder's command for `uri`: the sound only, a video's pictures are
/// never decoded.
fn command(uri: &str) -> Command {
    let mut gst = Command::new("gst-launch-1.0");
    gst.args(["-q", "uridecodebin"])
        .arg(format!("uri={uri}"))
        .args([
            "caps=audio/x-raw",
            "!",
            "audioconvert",
            "!",
            "audioresample",
            "!",
            "audio/x-raw,format=S16LE,rate=16000,channels=1",
            "!",
            "fdsink",
            "fd=1",
        ]);
    gst
}

/// A running decode of one file; reading it yields the PCM, EOF is the end
/// of the file. Dropping it stops the decode.
#[derive(Debug)]
pub struct Decoder {
    child: Child,
    out: Option<ChildStdout>,
}

impl Decoder {
    /// Start decoding the media at `uri`.
    pub fn open(uri: &str) -> Result<Self, MediaError> {
        let mut child = command(uri)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(MediaError::ToolsMissing)?;
        let out = child.stdout.take();
        Ok(Self { child, out })
    }

    /// The pipe the PCM comes down, for an event loop to read; `None` once
    /// taken. Reading the decoder itself then yields nothing.
    pub fn take_pipe(&mut self) -> Option<OwnedFd> {
        self.out.take().map(OwnedFd::from)
    }

    /// Stop the decode now.
    pub fn stop(&mut self) {
        if let Err(why) = self.child.kill().and_then(|()| self.child.wait().map(drop)) {
            myna_core::dbg_log!("media", "decoder already gone: {why}");
        }
    }
}

impl Read for Decoder {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.out.as_mut().map_or(Ok(0), |out| out.read(buf))
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_discoverers_duration_reads_as_seconds() {
        let out = "Properties:\n  Duration: 0:01:02.500000000\n  Seekable: yes\n";
        assert_eq!(parse_duration(out), Some(62.5));
        assert_eq!(parse_duration("  Duration: 1:00:00.0"), Some(3600.0));
        assert_eq!(parse_duration("Duration: 0:00:00.000000000"), None);
        assert_eq!(parse_duration("nothing"), None);
    }

    #[test]
    fn the_pipeline_asks_for_what_the_models_take() {
        let argv = command("file:///a%20b.mp3")
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(argv.contains("uri=file:///a%20b.mp3 caps=audio/x-raw !"));
        assert!(argv.contains("format=S16LE,rate=16000,channels=1"));
        assert!(argv.ends_with("fdsink fd=1"));
    }

    #[test]
    fn a_path_becomes_an_absolute_encoded_uri() {
        assert_eq!(
            file_uri(Path::new("/home/a b/ä.mp3")).unwrap(),
            "file:///home/a%20b/%C3%A4.mp3"
        );
        assert!(
            file_uri(Path::new("x.wav"))
                .unwrap()
                .starts_with("file:///")
        );
    }

    #[test]
    fn media_bytes_match_the_pcm_format() {
        assert_eq!(BYTES_PER_SECOND, 32_000);
    }
}
