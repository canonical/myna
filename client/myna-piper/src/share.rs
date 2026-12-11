//! `provider.env`: how the daemon finds this provider on the
//! `inference-provider` content share it shares with the speech snaps.

use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// What the file says for a provider of snap `name`, instance `instance`,
/// serving on `socket`. `MYNA_ROLE=voice` keeps the daemon from taking it
/// for a speech backend.
pub fn render(name: &str, instance: &str, socket: &str) -> String {
    format!(
        "SNAP_NAME={name}\nSNAP_INSTANCE_NAME={instance}\nUNIX_SOCKET={socket}\nMYNA_ROLE=voice\n"
    )
}

/// Writes `provider.env` beside `socket` from the snap's identity, whole
/// or not at all, so a reader never sees half of it.
pub fn share(socket: &Path) -> io::Result<()> {
    let var = |key| {
        std::env::var(key).map_err(|err| io::Error::other(format!("{key} is not set: {err}")))
    };
    let name = socket.file_name().unwrap_or_default().to_string_lossy();
    let content = render(&var("SNAP_NAME")?, &var("SNAP_INSTANCE_NAME")?, &name);
    let dir = socket.parent().unwrap_or(Path::new("."));
    let tmp = dir.join("provider.env.tmp");
    std::fs::write(&tmp, content)?;
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644))?;
    std::fs::rename(tmp, dir.join("provider.env"))
}
