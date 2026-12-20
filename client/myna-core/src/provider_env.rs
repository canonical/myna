//! `provider.env`: the descriptor a provider publishes beside its socket and
//! the daemon reads to find it, whatever packaging started either.
//!
//! Neutral keys: `PROVIDER_ID`, `ROLE`, `UNIX_SOCKET`, optional `PROTOCOL`.
//! A packaging adds its own lines through [`Descriptor::extra`].

use std::collections::HashMap;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// The descriptor's file name.
pub const FILE: &str = "provider.env";

pub const ROLE_SPEECH: &str = "speech";
pub const ROLE_TEXT: &str = "text";
pub const ROLE_VOICE: &str = "voice";
pub const ROLE_DIARIZATION: &str = "diarization";

/// What a provider says about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Descriptor<'a> {
    pub id: &'a str,
    pub role: &'a str,
    /// The socket's file name, relative to the descriptor's directory.
    pub socket: &'a str,
    pub protocol: Option<&'a str>,
    /// Further `KEY=value` lines, after the neutral ones.
    pub extra: &'a [(String, String)],
}

impl Descriptor<'_> {
    /// The file's text; a value with a line break is refused, as it would
    /// inject a key.
    pub fn render(&self) -> io::Result<String> {
        let mut fields = vec![
            ("PROVIDER_ID", self.id),
            ("ROLE", self.role),
            ("UNIX_SOCKET", self.socket),
        ];
        if let Some(protocol) = self.protocol {
            fields.push(("PROTOCOL", protocol));
        }
        fields.extend(self.extra.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        if let Some((key, _)) = fields.iter().find(|(_, v)| v.contains(['\n', '\r'])) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{key} contains a line break"),
            ));
        }
        Ok(fields
            .iter()
            .map(|(key, value)| [key, "=", value, "\n"].concat())
            .collect())
    }

    /// Writes `provider.env` beside `socket`, whole or not at all, so a
    /// reader never sees half of it. `socket` names the file; the descriptor's
    /// `socket` field is replaced by its file name.
    pub fn write_beside(&self, socket: &Path) -> io::Result<()> {
        let name = socket.file_name().unwrap_or_default().to_string_lossy();
        let content = Descriptor {
            socket: &name,
            ..self.clone()
        }
        .render()?;
        let dir = socket.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        let tmp = dir.join("provider.env.tmp");
        std::fs::write(&tmp, content)?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644))?;
        std::fs::rename(tmp, dir.join(FILE))
    }
}

/// A `provider.env`: `KEY=value` lines, blank lines and `#` comments ignored,
/// one pair of matching quotes stripped. No interpolation, no escapes.
pub fn parse(text: &str) -> Option<HashMap<String, String>> {
    let mut env = HashMap::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line.split_once('=')?;
        let key = key.trim();
        if key.is_empty() {
            return None;
        }
        let value = value.trim();
        let unquoted = ['"', '\'']
            .iter()
            .find_map(|&q| value.strip_prefix(q).and_then(|rest| rest.strip_suffix(q)))
            .unwrap_or(value);
        env.insert(key.to_string(), unquoted.to_string());
    }
    Some(env)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_neutral_keys_come_first_then_the_packagings_own() {
        let extra = [("SNAP_NAME".to_owned(), "x".to_owned())];
        let text = Descriptor {
            id: "p",
            role: ROLE_TEXT,
            socket: "t.sock",
            protocol: Some("v1"),
            extra: &extra,
        }
        .render()
        .expect("render");
        assert_eq!(
            text,
            "PROVIDER_ID=p\nROLE=text\nUNIX_SOCKET=t.sock\nPROTOCOL=v1\nSNAP_NAME=x\n"
        );
    }

    #[test]
    fn a_value_with_a_line_break_is_refused() {
        let d = Descriptor {
            id: "p\nROLE=speech",
            role: ROLE_TEXT,
            socket: "t.sock",
            protocol: None,
            extra: &[],
        };
        assert_eq!(
            d.render().expect_err("injection").kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn a_written_descriptor_reads_back_and_leaves_no_temp_file() {
        let dir = std::env::temp_dir().join(format!("myna-core-penv-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        let socket = dir.join("share").join("voice.sock");
        Descriptor {
            id: "myna-piper",
            role: ROLE_VOICE,
            socket: "ignored",
            protocol: None,
            extra: &[],
        }
        .write_beside(&socket)
        .expect("write");
        let env = parse(&std::fs::read_to_string(dir.join("share").join(FILE)).expect("read"))
            .expect("parse");
        assert_eq!(env["PROVIDER_ID"], "myna-piper");
        assert_eq!(env["UNIX_SOCKET"], "voice.sock");
        let names: Vec<_> = std::fs::read_dir(dir.join("share"))
            .expect("ls")
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(names, [std::ffi::OsString::from(FILE)]);
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn parsing() {
        let parsed = parse(
            "# written by myna-server\n\n  SNAP_NAME = myna-whisper \n\
             DOUBLE=\"a b\"\nSINGLE='c'\nMISMATCHED=\"d'\nLONE=\"\nURL=http://h/?x=1\nEMPTY=\n",
        )
        .expect("parses");
        assert_eq!(parsed["SNAP_NAME"], "myna-whisper");
        assert_eq!(parsed["DOUBLE"], "a b");
        assert_eq!(parsed["SINGLE"], "c");
        assert_eq!(parsed["MISMATCHED"], "\"d'");
        assert_eq!(parsed["LONE"], "\"");
        assert_eq!(parsed["URL"], "http://h/?x=1");
        assert_eq!(parsed["EMPTY"], "");
        assert_eq!(parsed.len(), 7);
        assert_eq!(parse("NO_EQUALS\n"), None);
        assert_eq!(parse("=value\n"), None);
    }
}
