//! Atomic local Unix-domain socket staging and systemd socket activation.
//!
//! [`listen`] adopts a systemd-activated listening Unix stream socket when
//! `LISTEN_PID` / `LISTEN_FDS` match this process; otherwise it stages a new
//! socket in a `0700` parent directory, sets its permissions (`0600` for user
//! processes, `0666` when running as root so user clients can connect) before
//! visibility, and atomically renames it into place.

mod activation;

use std::fmt;
use std::fs::{self, DirBuilder, Permissions};
use std::io;
use std::os::unix::fs::{
    DirBuilderExt as _, FileTypeExt as _, MetadataExt as _, PermissionsExt as _,
};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

/// A bound Unix-domain listener paired with its lifecycle guard.
///
/// Dropping the [`BoundSocket`] (or the [`SocketGuard`] returned by
/// [`BoundSocket::into_parts`]) deletes the socket file if this process bound
/// it, and leaves it alone if systemd owns it.
#[derive(Debug)]
pub struct BoundSocket {
    listener: UnixListener,
    guard: SocketGuard,
}

/// Removes a process-bound socket file on drop, unless something other than a
/// socket has taken its place. A systemd-owned socket is never unlinked.
#[derive(Debug)]
pub struct SocketGuard {
    origin: Origin,
}

#[derive(Debug)]
enum Origin {
    Bound(PathBuf),
    Systemd,
}

impl Drop for SocketGuard {
    fn drop(&mut self) {
        let path = match &self.origin {
            Origin::Bound(path) => path.as_path(),
            Origin::Systemd => return,
        };
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.file_type().is_socket() => {
                if let Err(error) = fs::remove_file(path) {
                    crate::dbg_log!("socket", "could not remove {}: {error}", path.display());
                }
            }
            Ok(_) => {
                crate::dbg_log!(
                    "socket",
                    "not removing {}: no longer a socket",
                    path.display()
                );
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                crate::dbg_log!("socket", "could not inspect {}: {error}", path.display());
            }
        }
    }
}

impl BoundSocket {
    /// Borrow the underlying standard-library listener.
    pub fn listener(&self) -> &UnixListener {
        &self.listener
    }

    /// Whether the listener was inherited from systemd socket activation.
    pub fn is_systemd_activated(&self) -> bool {
        matches!(self.guard.origin, Origin::Systemd)
    }

    /// Split into the raw [`UnixListener`] and its drop cleanup [`SocketGuard`],
    /// e.g. to wrap the listener in `tokio::net::UnixListener::from_std`.
    pub fn into_parts(self) -> (UnixListener, SocketGuard) {
        (self.listener, self.guard)
    }
}

impl fmt::Display for BoundSocket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.guard.origin {
            Origin::Bound(path) => write!(f, "{}", path.display()),
            Origin::Systemd => match self.listener.local_addr() {
                Ok(addr) => match addr.as_pathname() {
                    Some(path) => write!(f, "{} (from systemd)", path.display()),
                    None => write!(f, "{addr:?} (from systemd)"),
                },
                Err(_) => write!(f, "a socket from systemd"),
            },
        }
    }
}

/// Adopt a systemd-activated socket if `LISTEN_PID`/`LISTEN_FDS` target this
/// process; otherwise atomically stage and bind `path`.
///
/// # Safety
/// Call during single-threaded startup, before any threads could read the
/// process environment: this clears systemd's activation variables.
#[expect(
    unsafe_code,
    reason = "socket activation clears the environment at startup"
)]
pub unsafe fn listen(path: &Path) -> io::Result<BoundSocket> {
    // SAFETY: the caller guarantees single-threaded startup.
    unsafe { listen_with_mode(path, None) }
}

/// Like [`listen`], with an explicit permission mode when binding directly.
///
/// # Safety
/// Same single-threaded startup requirement as [`listen`].
#[expect(
    unsafe_code,
    reason = "socket activation clears the environment at startup"
)]
pub unsafe fn listen_with_mode(path: &Path, explicit_mode: Option<u32>) -> io::Result<BoundSocket> {
    // SAFETY: the caller guarantees no concurrent environment readers.
    if let Some(listener) = unsafe { activation::take() }? {
        return Ok(BoundSocket {
            listener,
            guard: SocketGuard {
                origin: Origin::Systemd,
            },
        });
    }
    bind_with_mode(path, explicit_mode)
}

/// Atomically stage and bind a Unix-domain stream listener at `path`.
///
/// Creates any missing parent directories (`0700`, or `0755` when the socket
/// is open to others, so they can reach it), clears a stale
/// socket left by a crashed process (refusing live sockets and non-socket
/// files), binds `<path>.tmp`, sets mode `0600` (or `0666` when running as
/// root), and atomically renames it onto `path`.
pub fn bind(path: &Path) -> io::Result<BoundSocket> {
    bind_with_mode(path, None)
}

/// Like [`bind`], with an explicit permission mode (e.g. `0o600` or `0o666`).
pub fn bind_with_mode(path: &Path, explicit_mode: Option<u32>) -> io::Result<BoundSocket> {
    let mode = match explicit_mode {
        Some(mode) => mode,
        // /proc/self belongs to the effective user.
        None if fs::metadata("/proc/self")?.uid() == 0 => 0o666,
        None => 0o600,
    };
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        // A root provider's 0666 socket in a 0700 directory is out of the
        // user daemon's reach.
        let dir_mode = if mode & 0o007 == 0 { 0o700 } else { 0o755 };
        DirBuilder::new()
            .recursive(true)
            .mode(dir_mode)
            .create(dir)?;
    }
    clear_stale_socket(path)?;

    let mut staging_os = path.as_os_str().to_owned();
    staging_os.push(".tmp");
    let staging = PathBuf::from(staging_os);
    clear_stale_socket(&staging)?;

    let listener = UnixListener::bind(&staging)?;
    if let Err(error) = fs::set_permissions(&staging, Permissions::from_mode(mode))
        .and_then(|()| fs::rename(&staging, path))
    {
        drop(listener);
        drop(fs::remove_file(&staging));
        return Err(error);
    }

    Ok(BoundSocket {
        listener,
        guard: SocketGuard {
            origin: Origin::Bound(path.to_path_buf()),
        },
    })
}

/// Remove a stale socket at `path`; refuse live listeners and non-socket files.
fn clear_stale_socket(path: &Path) -> io::Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if !metadata.file_type().is_socket() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} exists and is not a socket", path.display()),
        ));
    }
    match UnixStream::connect(path) {
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            format!("{} is already served by another process", path.display()),
        )),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
            ) =>
        {
            match fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(err) => Err(err),
            }
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("myna-socket-test-{tag}-{}-{n}", std::process::id()));
        drop(fs::remove_dir_all(&dir));
        dir
    }

    #[test]
    fn bind_creates_0700_dir_and_0600_socket_and_cleans_up_on_drop() {
        let dir = temp_dir("private");
        let path = dir.join("nested").join("control.sock");
        {
            let bound = bind(&path).expect("bind succeeds");
            assert!(!bound.is_systemd_activated());
            let dir_mode = fs::metadata(path.parent().expect("parent"))
                .expect("dir meta")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);
            let sock_mode = fs::metadata(&path).expect("sock meta").permissions().mode() & 0o777;
            assert_eq!(sock_mode, 0o600);
            assert!(!path.with_extension("sock.tmp").exists());
            let _client = UnixStream::connect(&path).expect("client connects");
        }
        assert!(!path.exists(), "socket file removed on drop");
        drop(fs::remove_dir_all(&dir));
    }

    #[test]
    fn a_socket_open_to_others_gets_parents_they_can_reach() {
        let dir = temp_dir("shared");
        let path = dir.join("share").join("provider").join("text.sock");
        let _bound = bind_with_mode(&path, Some(0o666)).expect("bind succeeds");
        for parent in [dir.join("share"), dir.join("share").join("provider")] {
            let mode = fs::metadata(&parent)
                .expect("dir meta")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o755, "{}", parent.display());
        }
        drop(fs::remove_dir_all(&dir));
    }

    #[test]
    fn bind_replaces_stale_socket_and_refuses_live_socket_or_regular_file() {
        let dir = temp_dir("stale");
        fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("svc.sock");

        // Regular file is refused.
        fs::write(&path, b"not a socket").expect("write");
        let err = bind(&path).expect_err("regular file refused");
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        fs::remove_file(&path).expect("rm");

        // Live socket is refused.
        let live = bind(&path).expect("first bind");
        let err = bind(&path).expect_err("live socket refused");
        assert_eq!(err.kind(), io::ErrorKind::AddrInUse);
        let (listener, guard) = live.into_parts();
        // Simulate a crashed process that left the socket file behind.
        std::mem::forget(guard);
        drop(listener);
        assert!(path.exists(), "stale socket remains");

        // Stale socket is replaced cleanly.
        let rebound = bind(&path).expect("rebind replaces stale socket");
        let _client = UnixStream::connect(&path).expect("rebound socket accepts");
        drop(rebound);
        assert!(!path.exists());
        drop(fs::remove_dir_all(&dir));
    }

    #[test]
    fn bind_with_explicit_mode_sets_requested_permissions() {
        let dir = temp_dir("mode");
        let path = dir.join("shared.sock");
        let bound = bind_with_mode(&path, Some(0o660)).expect("bind 0660");
        let mode = fs::metadata(&path).expect("sock meta").permissions().mode() & 0o777;
        assert_eq!(mode, 0o660);
        drop(bound);
        drop(fs::remove_dir_all(&dir));
    }

    #[test]
    fn listen_falls_back_to_direct_bind_when_not_activated() {
        let dir = temp_dir("listen");
        let path = dir.join("direct.sock");
        let bound = bind(&path).expect("direct bind");
        assert!(!bound.is_systemd_activated());
        assert!(bound.to_string().contains("direct.sock"));
        drop(bound);
        drop(fs::remove_dir_all(&dir));
    }

    #[test]
    fn dropping_the_guard_leaves_a_file_that_replaced_the_socket() {
        let dir = temp_dir("replaced");
        let path = dir.join("svc.sock");
        let bound = bind(&path).expect("bind");
        fs::remove_file(&path).expect("rm");
        fs::write(&path, b"someone else's").expect("write");
        drop(bound);
        assert_eq!(fs::read(&path).expect("file kept"), b"someone else's");
        drop(fs::remove_dir_all(&dir));
    }

    #[test]
    fn a_socket_that_cannot_be_probed_is_not_taken_over() {
        let dir = temp_dir("unprobeable");
        let path = dir.join("svc.sock");
        let (listener, guard) = bind_with_mode(&path, Some(0o000))
            .expect("bind")
            .into_parts();
        std::mem::forget(guard);
        drop(listener);
        let err = bind(&path).expect_err("a refused probe is not a stale socket");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(path.exists(), "the socket is left alone");
        drop(fs::remove_dir_all(&dir));
    }
}
