//! The speech providers connected under the snap's `backend` plug.
//!
//! An inference snap shares a directory over the `inference-provider`
//! interface; snapd mounts it at `$SNAP_DATA/backend/<entry>` and the
//! provider writes `provider.env` (its snap name and socket) beside the
//! socket. The daemon resolves the one it dictates through in
//! `myna_orchestrator::backend::share`, which only reports shares whose
//! socket is live. The confined Settings app needs the others too: a
//! backend whose model is not installed yet is installed but not serving,
//! and that is exactly when the model card offers the download. So this
//! reader keeps every speech share and leaves liveness to the RPC.
//!
//! The format is the daemon's: `KEY=value` lines, one pair of matching
//! quotes stripped, `#` comments, and `MYNA_ROLE` naming the non-speech
//! roles that share the plug.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use crate::ports::ProviderRef;

/// The identity file every `inference-provider` share holds.
pub const PROVIDER_ENV: &str = "provider.env";

/// The `provider.env` key a Myna provider declares its role in; ignored by
/// other consumers of the `inference-provider` interface.
const ROLE_KEY: &str = "MYNA_ROLE";

/// The snap's side of the plug: `$SNAP_DATA/backend`, where snapd mounts
/// each connected share. `None` in a tree build, which has no such mount.
pub fn backend_dir() -> Option<PathBuf> {
    backend_dir_in(std::env::var_os("SNAP_DATA"))
}

fn backend_dir_in(snap_data: Option<std::ffi::OsString>) -> Option<PathBuf> {
    snap_data
        .filter(|value| !value.is_empty())
        .map(|data| PathBuf::from(data).join("backend"))
}

/// Every speech provider under `dir`, in share-name order. A share is a
/// directory holding a `provider.env` that names a `SNAP_NAME` and a
/// `UNIX_SOCKET`; text and voice providers declare another role and are
/// passed over, as are shares that cannot be read. A missing `dir` reads as
/// no provider, which is the state before the first `snap connect`.
pub fn scan(dir: &Path) -> Vec<ProviderRef> {
    let mut shares: Vec<PathBuf> = match std::fs::read_dir(dir) {
        Ok(entries) => entries.flatten().map(|entry| entry.path()).collect(),
        Err(_) => return Vec::new(),
    };
    shares.retain(|path| path.is_dir());
    shares.sort();

    shares
        .into_iter()
        .filter_map(|share| provider_at(&share))
        .collect()
}

fn provider_at(share: &Path) -> Option<ProviderRef> {
    let text = std::fs::read_to_string(share.join(PROVIDER_ENV)).ok()?;
    let env = parse_env(&text)?;
    if !is_speech_role(env.get(ROLE_KEY).map(String::as_str)) {
        return None;
    }
    let snap = env
        .get("SNAP_NAME")
        .filter(|name| !name.is_empty())?
        .clone();
    // No Unix socket means the provider serves another transport (an LLM
    // snap on the same content id), which cannot be this socket's backend.
    let relative = env.get("UNIX_SOCKET").filter(|s| !s.is_empty())?;
    let relative = Path::new(relative);
    if !relative
        .components()
        .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
    {
        myna_core::info_log!(
            "settings",
            "{}/{PROVIDER_ENV}: UNIX_SOCKET outside the share",
            share.display()
        );
        return None;
    }
    Some(ProviderRef {
        snap,
        share: share.to_path_buf(),
        socket: Some(share.join(relative)),
    })
}

/// A share with no role, or one that declares speech, is a speech provider.
fn is_speech_role(role: Option<&str>) -> bool {
    matches!(role, None | Some("speech"))
}

/// A `provider.env`: `KEY=value` lines, blank lines and `#` comments ignored,
/// one pair of matching quotes stripped. No interpolation, no escapes.
fn parse_env(text: &str) -> Option<HashMap<String, String>> {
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
            .find_map(|&quote| {
                value
                    .strip_prefix(quote)
                    .and_then(|rest| rest.strip_suffix(quote))
            })
            .unwrap_or(value);
        env.insert(key.to_string(), unquoted.to_string());
    }
    Some(env)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir() -> PathBuf {
        let base = std::env::temp_dir().join(format!(
            "myna-provider-share-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        drop(std::fs::remove_dir_all(&base));
        std::fs::create_dir_all(&base).expect("tmpdir");
        base
    }

    fn share(dir: &Path, name: &str, env: &str) -> PathBuf {
        let sub = dir.join(name);
        std::fs::create_dir_all(&sub).expect("subdir");
        std::fs::write(sub.join(PROVIDER_ENV), env).expect("provider.env");
        sub
    }

    fn env(snap: &str) -> String {
        format!("SNAP_NAME={snap}\nSNAP_INSTANCE_NAME={snap}\nUNIX_SOCKET=myna.sock\n")
    }

    /// A share laid out as a provider writes it: provider.env and its socket
    /// name, whether or not the server has created the socket.
    #[test]
    fn a_connected_provider_is_found_with_the_socket_it_declares() {
        let dir = tmpdir();
        let sub = share(&dir, "provider", &env("myna-parakeet"));
        assert_eq!(
            scan(&dir),
            [ProviderRef {
                snap: "myna-parakeet".into(),
                share: sub.clone(),
                socket: Some(sub.join("myna.sock")),
            }]
        );
    }

    /// A provider whose server is not up is still a provider: its model is
    /// what the card installs.
    #[test]
    fn a_share_without_a_live_socket_is_still_listed() {
        let dir = tmpdir();
        let sub = share(&dir, "provider", &env("myna-parakeet"));
        assert!(!sub.join("myna.sock").exists());
        assert_eq!(scan(&dir).len(), 1);
    }

    #[test]
    fn text_and_voice_providers_share_the_plug_but_are_not_speech() {
        let dir = tmpdir();
        share(
            &dir,
            "provider",
            &format!("{}MYNA_ROLE=text\n", env("myna-text")),
        );
        share(
            &dir,
            "provider-2",
            &format!("{}MYNA_ROLE=voice\n", env("myna-piper")),
        );
        let speech = share(&dir, "provider-3", &env("myna-parakeet"));
        let found = scan(&dir);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].snap, "myna-parakeet");
        assert_eq!(found[0].share, speech);
    }

    /// An explicit speech role is a speech provider; the role is additive.
    #[test]
    fn an_explicit_speech_role_is_a_speech_provider() {
        let dir = tmpdir();
        share(
            &dir,
            "provider",
            &format!("{}MYNA_ROLE=speech\n", env("myna-whisper")),
        );
        assert_eq!(scan(&dir).len(), 1);
    }

    /// An LLM snap on the same content id has no Unix socket, and cannot be
    /// the dictation backend.
    #[test]
    fn a_tcp_only_share_is_not_a_speech_provider() {
        let dir = tmpdir();
        share(
            &dir,
            "provider",
            "SNAP_NAME=smollm2\nSNAP_INSTANCE_NAME=smollm2\nOPENAI_BASE_URL=http://localhost:8080/v1\n",
        );
        assert_eq!(scan(&dir), Vec::new());
    }

    #[test]
    fn shares_are_read_in_name_order() {
        let dir = tmpdir();
        for (index, name) in ["provider-3", "provider", "provider-10"].iter().enumerate() {
            share(&dir, name, &env(&format!("snap-{index}")));
        }
        let snaps: Vec<String> = scan(&dir)
            .into_iter()
            .map(|provider| provider.snap)
            .collect();
        assert_eq!(snaps, ["snap-1", "snap-2", "snap-0"]);
    }

    #[test]
    fn a_missing_directory_is_no_provider() {
        assert_eq!(scan(&tmpdir().join("never-mounted")), Vec::new());
    }

    #[test]
    fn files_beside_the_shares_are_ignored() {
        let dir = tmpdir();
        std::fs::write(dir.join(PROVIDER_ENV), env("stray")).expect("file");
        let sub = share(&dir, "provider", &env("myna-whisper"));
        assert_eq!(
            scan(&dir),
            [ProviderRef {
                snap: "myna-whisper".into(),
                share: sub.clone(),
                socket: Some(sub.join("myna.sock")),
            }]
        );
    }

    #[test]
    fn malformed_or_incomplete_shares_are_skipped() {
        let dir = tmpdir();
        share(
            &dir,
            "provider",
            "SNAP_INSTANCE_NAME=x\nUNIX_SOCKET=myna.sock\n",
        );
        share(
            &dir,
            "provider-2",
            "SNAP_NAME=a\nthis is not an assignment\n",
        );
        share(&dir, "provider-3", "SNAP_NAME=\nUNIX_SOCKET=myna.sock\n");
        share(&dir, "provider-4", "SNAP_NAME=a\nUNIX_SOCKET=\n");
        std::fs::create_dir_all(dir.join("provider-5").join(PROVIDER_ENV)).expect("dir as file");
        assert_eq!(scan(&dir), Vec::new());
    }

    #[test]
    fn a_socket_outside_the_share_is_skipped() {
        let dir = tmpdir();
        share(
            &dir,
            "provider",
            "SNAP_NAME=a\nUNIX_SOCKET=../elsewhere/myna.sock\n",
        );
        share(
            &dir,
            "provider-2",
            &format!(
                "SNAP_NAME=b\nUNIX_SOCKET={}\n",
                dir.join("myna.sock").display()
            ),
        );
        assert_eq!(scan(&dir), Vec::new());
    }

    #[test]
    fn a_socket_in_a_subdirectory_of_the_share_resolves() {
        let dir = tmpdir();
        let sub = share(
            &dir,
            "provider",
            "SNAP_NAME=a\nUNIX_SOCKET=./run/myna.sock\n",
        );
        assert_eq!(scan(&dir)[0].socket, Some(sub.join("./run/myna.sock")));
    }

    /// The snap's mount is what `SNAP_DATA` names; a tree build has none.
    #[test]
    fn the_plug_directory_follows_snap_data() {
        assert_eq!(
            backend_dir_in(Some("/var/snap/myna/current".into())),
            Some(PathBuf::from("/var/snap/myna/current/backend"))
        );
        assert_eq!(backend_dir_in(None), None);
        assert_eq!(backend_dir_in(Some("".into())), None);
    }

    #[test]
    fn env_parsing() {
        let parsed = parse_env(
            "# written by myna-server\n\n  SNAP_NAME = myna-whisper \n\
             DOUBLE=\"a b\"\nSINGLE='c'\nMISMATCHED=\"d'\nLONE=\"\nURL=http://h/?x=1\n",
        )
        .expect("parses");
        assert_eq!(parsed["SNAP_NAME"], "myna-whisper");
        assert_eq!(parsed["DOUBLE"], "a b");
        assert_eq!(parsed["SINGLE"], "c");
        assert_eq!(parsed["MISMATCHED"], "\"d'");
        assert_eq!(parsed["LONE"], "\"");
        assert_eq!(parsed["URL"], "http://h/?x=1");
        assert_eq!(parse_env("NO_EQUALS\n"), None);
        assert_eq!(parse_env("=value\n"), None);
    }
}
