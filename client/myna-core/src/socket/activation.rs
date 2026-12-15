//! Systemd socket activation (`LISTEN_PID` / `LISTEN_FDS`) without libsystemd.

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::fd::{FromRawFd as _, OwnedFd, RawFd};
use std::os::unix::net::UnixListener;
use std::process;
use std::sync::atomic::{AtomicBool, Ordering};

const LISTEN_PID: &str = "LISTEN_PID";
const LISTEN_FDS: &str = "LISTEN_FDS";
const LISTEN_FDNAMES: &str = "LISTEN_FDNAMES";
/// First file descriptor systemd passes (`SD_LISTEN_FDS_START`).
const FIRST_FD: RawFd = 3;

/// Ensures fd 3 is never adopted more than once in the same process.
static TAKEN: AtomicBool = AtomicBool::new(false);

/// Adopt the listening Unix stream socket systemd passed on fd 3, or return
/// `Ok(None)` when the process was not socket-activated.
///
/// # Safety
/// Must run before starting threads that could read the process environment.
#[expect(
    unsafe_code,
    reason = "clears systemd activation environment at startup"
)]
pub(super) unsafe fn take() -> io::Result<Option<UnixListener>> {
    let listen_pid = env::var_os(LISTEN_PID);
    let listen_fds = env::var_os(LISTEN_FDS);
    // SAFETY: the caller guarantees no concurrent environment readers.
    unsafe { clear_env() };
    if !activated(listen_pid.as_deref(), listen_fds.as_deref(), process::id())? {
        return Ok(None);
    }
    if TAKEN.swap(true, Ordering::SeqCst) {
        return Err(io::Error::other(
            "the socket systemd passed was already taken",
        ));
    }
    if !is_open_socket(FIRST_FD) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{LISTEN_FDS}=1 but fd {FIRST_FD} is not an open socket"),
        ));
    }
    #[expect(unsafe_code, reason = "taking ownership of the fd systemd passed")]
    // SAFETY: fd 3 is open and is a socket (verified via /proc/self/fd/3),
    // systemd hands ownership to this process, and TAKEN guarantees single
    // adoption.
    let fd = unsafe { OwnedFd::from_raw_fd(FIRST_FD) };
    adopt(fd).map(Some)
}

/// Whether `LISTEN_PID` and `LISTEN_FDS` advertise one socket for `own_pid`.
fn activated(
    listen_pid: Option<&OsStr>,
    listen_fds: Option<&OsStr>,
    own_pid: u32,
) -> io::Result<bool> {
    let (Some(listen_pid), Some(listen_fds)) = (listen_pid, listen_fds) else {
        return Ok(false);
    };
    if parse_u32(LISTEN_PID, listen_pid)? != own_pid {
        return Ok(false);
    }
    match parse_u32(LISTEN_FDS, listen_fds)? {
        0 => Ok(false),
        1 => Ok(true),
        count => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("systemd passed {count} sockets; expected at most 1"),
        )),
    }
}

fn parse_u32(name: &str, value: &OsStr) -> io::Result<u32> {
    value
        .to_str()
        .and_then(|text| text.parse().ok())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{name}={} is not a valid integer", value.to_string_lossy()),
            )
        })
}

#[expect(
    unsafe_code,
    reason = "clears systemd activation environment at startup"
)]
unsafe fn clear_env() {
    for name in [LISTEN_PID, LISTEN_FDS, LISTEN_FDNAMES] {
        if env::var_os(name).is_some() {
            // SAFETY: take's caller guarantees no concurrent environment readers.
            unsafe { env::remove_var(name) };
        }
    }
}

/// Checks whether `fd` is open and refers to a socket via `/proc/self/fd/<fd>`.
fn is_open_socket(fd: RawFd) -> bool {
    fs::read_link(format!("/proc/self/fd/{fd}")).is_ok_and(|target| {
        target
            .as_os_str()
            .as_encoded_bytes()
            .starts_with(b"socket:")
    })
}

/// Wrap an owned socket fd as a [`UnixListener`], verifying it is a Unix socket.
fn adopt(fd: OwnedFd) -> io::Result<UnixListener> {
    let listener = UnixListener::from(fd);
    // `local_addr()` queries getsockname with AF_UNIX validation.
    let _addr = listener.local_addr()?;
    Ok(listener)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsRawFd as _;

    #[test]
    fn activated_parses_pid_and_fd_counts() {
        assert!(!activated(None, None, 42).unwrap());
        assert!(!activated(Some(OsStr::new("42")), None, 42).unwrap());
        assert!(!activated(None, Some(OsStr::new("1")), 42).unwrap());
        assert!(!activated(Some(OsStr::new("7")), Some(OsStr::new("1")), 42).unwrap());
        assert!(!activated(Some(OsStr::new("42")), Some(OsStr::new("0")), 42).unwrap());
        assert!(activated(Some(OsStr::new("42")), Some(OsStr::new("1")), 42).unwrap());
        assert!(activated(Some(OsStr::new("42")), Some(OsStr::new("2")), 42).is_err());
        assert!(activated(Some(OsStr::new("bad")), Some(OsStr::new("1")), 42).is_err());
        assert!(activated(Some(OsStr::new("42")), Some(OsStr::new("bad")), 42).is_err());
    }

    #[test]
    fn adopt_accepts_unix_listener_fd_and_rejects_regular_file() {
        let dir = env::temp_dir().join(format!("myna-act-test-{}", process::id()));
        drop(fs::remove_dir_all(&dir));
        fs::create_dir_all(&dir).unwrap();
        let sock_path = dir.join("act.sock");
        let original = UnixListener::bind(&sock_path).unwrap();
        assert!(is_open_socket(original.as_raw_fd()));

        let owned: OwnedFd = original.into();
        let adopted = adopt(owned).expect("valid UnixListener fd adopted");
        let _client = std::os::unix::net::UnixStream::connect(&sock_path).unwrap();
        drop(adopted);

        let file_path = dir.join("not-a-socket");
        let file = fs::File::create(&file_path).unwrap();
        assert!(!is_open_socket(file.as_raw_fd()));
        let file_fd: OwnedFd = file.into();
        assert!(adopt(file_fd).is_err());

        drop(fs::remove_dir_all(&dir));
    }
}
