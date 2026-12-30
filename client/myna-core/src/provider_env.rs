//! `provider.env`: the descriptor a provider publishes beside its socket and
//! the daemon reads to find it, whatever packaging started either.
//!
//! Neutral keys: `PROVIDER_ID`, `ROLE`, `UNIX_SOCKET`, optional `PROTOCOL`.
//! A packaging adds its own lines through [`Descriptor::extra`].

use std::collections::HashMap;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// The descriptor's file name.
pub const FILE: &str = "provider.env";

/// The runtime-directory leaf Myna's providers publish under.
const USER_LEAF: &str = "myna/providers";

/// The system-wide directory searched after the user's.
const SYSTEM_DIR: &str = "/run/myna/providers";

/// The directories providers publish in: those `listed` (colon-separated,
/// `MYNA_PROVIDER_DIRS`), else the app's own in a Flatpak, the user's runtime
/// directory and the system's. The daemon and Settings both read this, so
/// they look in the same places.
pub fn search_dirs(
    listed: Option<&str>,
    runtime: Option<&str>,
    flatpak_id: Option<&str>,
) -> Vec<PathBuf> {
    let listed: Vec<PathBuf> = listed
        .into_iter()
        .flat_map(|list| list.split(':'))
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .collect();
    if !listed.is_empty() {
        return listed;
    }
    let runtime = runtime.filter(|dir| !dir.is_empty()).map(Path::new);
    // Every instance of a Flatpak shares its app's runtime directory, so
    // Settings and the CLI find what the daemon started.
    let sandbox = runtime
        .zip(flatpak_id.filter(|id| !id.is_empty()))
        .map(|(dir, id)| dir.join("app").join(id).join("providers"));
    sandbox
        .into_iter()
        .chain(runtime.map(|dir| dir.join(USER_LEAF)))
        .chain([PathBuf::from(SYSTEM_DIR)])
        .collect()
}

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
    fn the_search_goes_listed_dirs_then_the_flatpak_then_the_user_then_the_system() {
        let paths = |dirs: Vec<PathBuf>| -> Vec<String> {
            dirs.iter().map(|d| d.display().to_string()).collect()
        };
        assert_eq!(
            paths(search_dirs(
                Some("/a::/b"),
                Some("/run/user/1"),
                Some("x.Y")
            )),
            ["/a", "/b"]
        );
        assert_eq!(
            paths(search_dirs(None, Some("/run/user/1"), Some("x.Y"))),
            [
                "/run/user/1/app/x.Y/providers",
                "/run/user/1/myna/providers",
                "/run/myna/providers"
            ]
        );
        assert_eq!(
            paths(search_dirs(Some(""), Some("/run/user/1"), Some(""))),
            ["/run/user/1/myna/providers", "/run/myna/providers"]
        );
        assert_eq!(
            paths(search_dirs(None, None, Some("x.Y"))),
            ["/run/myna/providers"]
        );
    }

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
