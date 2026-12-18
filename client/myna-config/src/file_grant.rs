//! Give the sandboxed daemon a file the user picked: the document portal
//! exports it to `snap.myna`, which sees it under `/run/user/UID/doc`.

use std::os::fd::{FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};

use gettextrs::gettext;
use gio::prelude::*;
use gtk4::glib::{self, variant::Handle};

/// The daemon's application id in the portal: a snap's is `snap.NAME`.
const APP_ID: &str = "snap.myna";
/// `reuse-existing` and `persistent`: one document per file, kept across logins.
const FLAGS: u32 = 1 | 2;
/// `export-directory`: the document is a folder and all it holds.
const FOLDER: u32 = 8;

/// What went wrong, in words for the person who picked.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum GrantError {
    NotAFile,
    NotAFolder,
    Unreachable(String),
    Refused(String),
    /// The portal answered, but the shared file is not there: its file
    /// system is not mounted, so the daemon could not reach it either.
    NotShared,
}

impl std::fmt::Display for GrantError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotAFile => f.write_str(&gettext("It is not a regular file.")),
            Self::NotAFolder => f.write_str(&gettext("It is not a folder.")),
            Self::Unreachable(e) => {
                f.write_str(&gettext("The file could not be opened: {error}").replace("{error}", e))
            }
            Self::Refused(e) => f.write_str(
                &gettext("The desktop would not share it: {error}").replace("{error}", e),
            ),
            Self::NotShared => f.write_str(&gettext(
                "The desktop's file sharing is not working. Log out and back in, then try again.",
            )),
        }
    }
}

/// Where the daemon opens document `id`'s file called `name`.
pub(crate) fn doc_path(mountpoint: &Path, id: &str, name: &std::ffi::OsStr) -> PathBuf {
    mountpoint.join(id).join(name)
}

/// Make `file` exist and share it read-write with the daemon; the path the
/// daemon opens. `empty` starts it empty (a name the person chose to
/// replace, or a new one); otherwise what is in it stays.
pub(crate) async fn grant(file: &Path, empty: bool) -> Result<PathBuf, GrantError> {
    let name = file.file_name().ok_or(GrantError::NotAFile)?.to_owned();
    if !file.is_absolute() || file.is_dir() {
        return Err(GrantError::NotAFile);
    }
    std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(empty)
        .open(file)
        .map_err(|e| GrantError::Unreachable(e.to_string()))?;
    share(file, &name, FLAGS).await
}

/// Share the folder `folder` read-write with the daemon; the path the daemon
/// finds it at.
pub(crate) async fn grant_folder(folder: &Path) -> Result<PathBuf, GrantError> {
    let name = folder.file_name().ok_or(GrantError::NotAFolder)?.to_owned();
    if !folder.is_absolute() || !folder.is_dir() {
        return Err(GrantError::NotAFolder);
    }
    share(folder, &name, FLAGS | FOLDER).await
}

async fn share(file: &Path, name: &std::ffi::OsStr, flags: u32) -> Result<PathBuf, GrantError> {
    let raw = {
        use std::os::unix::ffi::OsStrExt;
        let c = std::ffi::CString::new(file.as_os_str().as_bytes())
            .ok()
            .ok_or(GrantError::NotAFile)?;
        #[expect(
            unsafe_code,
            reason = "open O_PATH descriptor for xdg-desktop-portal document grant"
        )]
        // SAFETY: a valid C string; the result is checked.
        unsafe {
            libc::open(c.as_ptr(), libc::O_PATH | libc::O_CLOEXEC)
        }
    };
    if raw < 0 {
        return Err(GrantError::Unreachable(
            std::io::Error::last_os_error().to_string(),
        ));
    }
    #[expect(unsafe_code, reason = "wrap freshly opened O_PATH fd in OwnedFd")]
    // SAFETY: `raw` is a fresh descriptor nobody else owns.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    let list = gio::UnixFDList::new();
    let index = list
        .append(&fd)
        .map_err(|e| GrantError::Unreachable(e.to_string()))?;
    let bus = gio::bus_get_future(gio::BusType::Session)
        .await
        .map_err(|e| GrantError::Refused(e.to_string()))?;
    let params = (vec![Handle(index)], flags, APP_ID, vec!["read", "write"]).to_variant();
    let (reply, _) = bus
        .call_with_unix_fd_list_future(
            Some("org.freedesktop.portal.Documents"),
            "/org/freedesktop/portal/documents",
            "org.freedesktop.portal.Documents",
            "AddFull",
            Some(&params),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            Some(&list),
        )
        .await
        .map_err(|e| GrantError::Refused(e.to_string()))?;
    let ids = reply
        .child_value(0)
        .get::<Vec<String>>()
        .unwrap_or_default();
    let id = ids
        .first()
        .ok_or_else(|| GrantError::Refused("no document".into()))?;
    let mountpoint = glib::VariantDict::new(Some(&reply.child_value(1)))
        .lookup::<Vec<u8>>("mountpoint")
        .ok()
        .flatten()
        .map(|b| b.into_iter().take_while(|c| *c != 0).collect::<Vec<u8>>())
        .map_or_else(
            || {
                #[expect(
                    unsafe_code,
                    reason = "query effective uid for fallback document portal path"
                )]
                // SAFETY: getuid(2) has no preconditions and cannot fail.
                let uid = unsafe { libc::getuid() };
                PathBuf::from(format!("/run/user/{uid}/doc"))
            },
            |b| {
                use std::os::unix::ffi::OsStringExt;
                PathBuf::from(std::ffi::OsString::from_vec(b))
            },
        );
    shared(doc_path(&mountpoint, id, name))
}

/// `doc`, if the portal's file system shows it: a portal whose mount is gone
/// still hands out documents, and the daemon would find out only after
/// transcribing the whole recording.
fn shared(doc: PathBuf) -> Result<PathBuf, GrantError> {
    if doc.exists() {
        Ok(doc)
    } else {
        Err(GrantError::NotShared)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_daemon_opens_the_file_under_its_document() {
        assert_eq!(
            doc_path(
                Path::new("/run/user/1000/doc"),
                "de7d0897",
                "caps.txt".as_ref()
            ),
            PathBuf::from("/run/user/1000/doc/de7d0897/caps.txt")
        );
    }

    #[test]
    fn a_document_the_portal_does_not_show_is_refused_at_once() {
        let file = std::env::temp_dir().join(format!("myna-grant-{}", std::process::id()));
        std::fs::write(&file, "").unwrap();
        assert_eq!(shared(file.clone()), Ok(file.clone()));
        std::fs::remove_file(&file).unwrap();
        assert_eq!(shared(file), Err(GrantError::NotShared));
    }

    #[test]
    fn a_folder_or_a_relative_name_is_not_a_file_to_share() {
        let done = futures_lite_block(async {
            (
                grant(Path::new("/tmp"), false).await,
                grant(Path::new("notes.txt"), false).await,
            )
        });
        assert_eq!(done.0, Err(GrantError::NotAFile));
        assert_eq!(done.1, Err(GrantError::NotAFile));
        let file = std::env::current_exe().unwrap();
        for not in [Path::new("/"), Path::new("notes"), &file] {
            let refused = futures_lite_block(grant_folder(not));
            assert_eq!(refused, Err(GrantError::NotAFolder), "{not:?}");
        }
    }

    fn futures_lite_block<T>(f: impl Future<Output = T>) -> T {
        let ctx = glib::MainContext::new();
        ctx.block_on(f)
    }

    #[test]
    fn each_refusal_says_what_the_person_can_act_on() {
        assert_eq!(
            GrantError::NotAFile.to_string(),
            "It is not a regular file."
        );
        assert_eq!(
            GrantError::Unreachable("no space".into()).to_string(),
            "The file could not be opened: no space"
        );
        assert_eq!(
            GrantError::Refused("denied".into()).to_string(),
            "The desktop would not share it: denied"
        );
    }
}
