//! `provider.env`: how the daemon finds this provider.

use std::io;
use std::path::Path;

use myna_core::provider_env::{Descriptor, ROLE_VOICE};

use crate::adapters::snap;

/// Writes `provider.env` beside `socket`. The id is `provider_id`, else the
/// snap's name; with neither, nothing is written.
pub fn share(socket: &Path, provider_id: Option<&str>) -> io::Result<()> {
    let id = provider_id
        .map(str::to_owned)
        .or_else(snap::provider_id)
        .ok_or_else(|| io::Error::other("--share-provider needs --provider-id"))?;
    write(socket, &id, &snap::legacy_fields())
}

fn write(socket: &Path, id: &str, legacy: &[(String, String)]) -> io::Result<()> {
    Descriptor {
        id,
        role: ROLE_VOICE,
        socket: "",
        protocol: None,
        extra: legacy,
    }
    .write_beside(socket)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(tag: &str, legacy: &[(String, String)]) -> String {
        let dir =
            std::env::temp_dir().join(format!("myna-piper-share-{tag}-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        write(&dir.join("s").join("voice.sock"), "p", legacy).expect("write");
        let text = std::fs::read_to_string(dir.join("s").join("provider.env")).expect("read");
        drop(std::fs::remove_dir_all(&dir));
        text
    }

    #[test]
    fn the_descriptor_is_neutral_and_names_its_role() {
        assert_eq!(
            written("neutral", &[]),
            "PROVIDER_ID=p\nROLE=voice\nUNIX_SOCKET=voice.sock\n"
        );
    }

    #[test]
    fn a_snaps_identity_lines_follow_the_neutral_ones() {
        let legacy = [("SNAP_NAME".to_owned(), "n".to_owned())];
        assert_eq!(
            written("snap", &legacy),
            "PROVIDER_ID=p\nROLE=voice\nUNIX_SOCKET=voice.sock\nSNAP_NAME=n\n"
        );
    }
}
