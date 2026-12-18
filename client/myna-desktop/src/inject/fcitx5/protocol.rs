//! The wire between the daemon and the fcitx5 addon
//! (`client/fcitx5-addon/myna.cpp`): frames of a little-endian `u32` length,
//! one tag byte and a payload, numbers little-endian, text UTF-8.

use std::io::{Error, ErrorKind, Result};

use tokio::io::{AsyncRead, AsyncReadExt};

use crate::inject::lease::{
    ContentType, HINT_MULTILINE, PURPOSE_FREE_FORM, PURPOSE_PASSWORD, PURPOSE_TERMINAL,
};
use crate::inject::target::Wrote;

/// Bumped with any change to the frames. The addon and the daemon ship in
/// different packages, and fcitx5 keeps the addon it loaded at login.
pub(super) const PROTOCOL: u32 = 1;

/// More than any event carries.
const MAX_EVENT: u32 = 64 * 1024;

/// What the daemon asks of the addon, which answers each: `Done` for an acquire
/// and a release, `Wrote` or `Secure` for a write.
#[derive(Debug, Clone, Copy)]
pub(super) enum Request<'a> {
    /// Report the focused field, and focus from here on.
    Acquire,
    /// Type `text` if focus has not changed since `epoch`.
    Commit { epoch: u32, text: &'a str },
    /// Show `text` as the preedit, or clear it when empty.
    Preedit { epoch: u32, text: &'a str },
    /// Clear the preedit and stop reporting.
    Release,
}

impl Request<'_> {
    pub(super) fn frame(self) -> Vec<u8> {
        let (tag, epoch, text) = match self {
            Request::Acquire => (b'A', None, ""),
            Request::Commit { epoch, text } => (b'C', Some(epoch), text),
            Request::Preedit { epoch, text } => (b'P', Some(epoch), text),
            Request::Release => (b'R', None, ""),
        };
        let mut body = vec![tag];
        body.extend(epoch.into_iter().flat_map(u32::to_le_bytes));
        body.extend(text.as_bytes());
        let length = u32::try_from(body.len()).unwrap_or(u32::MAX);
        let mut frame = length.to_le_bytes().to_vec();
        frame.append(&mut body);
        frame
    }
}

/// What the addon says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Event {
    FocusIn {
        epoch: u32,
        content_type: ContentType,
        context: Vec<u8>,
        program: String,
    },
    FocusOut {
        epoch: u32,
    },
    /// The focused field's kind or the text before its cursor changed.
    Field {
        content_type: ContentType,
        before_cursor: Option<char>,
    },
    NoField,
    Done,
    Wrote(Wrote),
    Secure,
}

fn malformed(what: impl std::fmt::Display) -> Error {
    Error::new(ErrorKind::InvalidData, format!("malformed {what}"))
}

async fn read_frame(reader: &mut (impl AsyncRead + Unpin)) -> Result<(u8, Vec<u8>)> {
    let length = reader.read_u32_le().await?;
    if !(1..=MAX_EVENT).contains(&length) {
        return Err(malformed("frame length"));
    }
    let tag = reader.read_u8().await?;
    let mut payload = vec![0; usize::try_from(length - 1).map_err(malformed)?];
    reader.read_exact(&mut payload).await?;
    Ok((tag, payload))
}

/// The addon's first frame: the protocol it speaks.
pub(super) async fn read_hello(reader: &mut (impl AsyncRead + Unpin)) -> Result<u32> {
    match read_frame(reader).await? {
        (b'H', payload) => Payload(&payload).number(),
        (tag, _) => Err(malformed(format_args!("hello (tag {tag})"))),
    }
}

pub(super) async fn read_event(reader: &mut (impl AsyncRead + Unpin)) -> Result<Event> {
    let (tag, payload) = read_frame(reader).await?;
    let mut payload = Payload(&payload);
    Ok(match tag {
        b'I' => Event::FocusIn {
            epoch: payload.number()?,
            content_type: payload.content_type()?,
            context: payload.take(16)?.to_vec(),
            program: String::from_utf8_lossy(payload.0).into_owned(),
        },
        b'O' => Event::FocusOut {
            epoch: payload.number()?,
        },
        b'F' => Event::Field {
            content_type: payload.content_type()?,
            before_cursor: std::str::from_utf8(payload.0)
                .map_err(malformed)?
                .chars()
                .next(),
        },
        b'N' => Event::NoField,
        b'D' => Event::Done,
        b'K' => match payload.take(1)? {
            [0] => Event::Wrote(Wrote::Yes),
            [1] => Event::Wrote(Wrote::Stale),
            [2] => Event::Secure,
            _ => return Err(malformed("commit answer")),
        },
        _ => return Err(malformed("tag")),
    })
}

struct Payload<'a>(&'a [u8]);

impl<'a> Payload<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        let (head, tail) = self
            .0
            .split_at_checked(count)
            .ok_or_else(|| malformed("payload"))?;
        self.0 = tail;
        Ok(head)
    }

    fn number(&mut self) -> Result<u32> {
        let bytes = self.take(4)?.try_into().map_err(malformed)?;
        Ok(u32::from_le_bytes(bytes))
    }

    /// `secure, terminal, multiline`, as the content type `IBus` would give.
    fn content_type(&mut self) -> Result<ContentType> {
        let [secure, terminal, multiline] = self.take(3)? else {
            return Err(malformed("field"));
        };
        Ok(ContentType {
            purpose: match (secure, terminal) {
                (0, 0) => PURPOSE_FREE_FORM,
                (0, _) => PURPOSE_TERMINAL,
                _ => PURPOSE_PASSWORD,
            },
            hints: if *multiline == 0 { 0 } else { HINT_MULTILINE },
        })
    }
}
