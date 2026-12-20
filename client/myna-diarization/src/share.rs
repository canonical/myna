//! `provider.env`: how the daemon finds this provider.

use std::io;
use std::path::Path;

use myna_core::diarization::DIARIZATION_PROTOCOL;
use myna_core::provider_env::{Descriptor, ROLE_DIARIZATION};

use crate::adapters::snap;

/// The id when neither `--provider-id` nor a packaging names one.
const DEFAULT_PROVIDER_ID: &str = "myna-diarization";

/// Writes `provider.env` beside `socket`. The id is `provider_id`, else the
/// packaging's, else a default.
pub fn share(socket: &Path, provider_id: Option<&str>) -> io::Result<()> {
    let id = provider_id
        .map(str::to_owned)
        .or_else(snap::provider_id)
        .unwrap_or_else(|| DEFAULT_PROVIDER_ID.to_owned());
    write(socket, &id, &snap::legacy_fields())
}

fn write(socket: &Path, id: &str, legacy: &[(String, String)]) -> io::Result<()> {
    Descriptor {
        id,
        role: ROLE_DIARIZATION,
        socket: "",
        protocol: Some(DIARIZATION_PROTOCOL),
        extra: legacy,
    }
    .write_beside(socket)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(tag: &str, legacy: &[(String, String)]) -> String {
        let dir =
            std::env::temp_dir().join(format!("myna-diar-share-{tag}-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        write(&dir.join("s").join("diarization.sock"), "d", legacy).expect("write");
        let text = std::fs::read_to_string(dir.join("s").join("provider.env")).expect("read");
        drop(std::fs::remove_dir_all(&dir));
        text
    }

    #[test]
    fn the_descriptor_is_neutral_and_names_its_role() {
        assert_eq!(
            written("neutral", &[]),
            format!(
                "PROVIDER_ID=d\nROLE=diarization\nUNIX_SOCKET=diarization.sock\nPROTOCOL={DIARIZATION_PROTOCOL}\n"
            )
        );
    }

    #[test]
    fn a_snaps_identity_lines_follow_the_neutral_ones() {
        let legacy = [
            ("SNAP_NAME".to_owned(), "n".to_owned()),
            ("SNAP_INSTANCE_NAME".to_owned(), "i".to_owned()),
        ];
        assert!(written("snap", &legacy).ends_with("SNAP_NAME=n\nSNAP_INSTANCE_NAME=i\n"));
    }
}
