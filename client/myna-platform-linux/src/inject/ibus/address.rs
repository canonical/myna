//! `IBus` private-bus address discovery and socket liveness checks.

use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use zbus::Address;
use zbus::address::transport::{Transport, Unix, UnixSocket};

use crate::inject::InjectError;

// ── IBus address discovery ──────────────────────────────────────────────────

/// Candidate `ibus/bus` directories, best first. Ordinarily this is just
/// `$XDG_CONFIG_HOME/ibus/bus` / `~/.config/ibus/bus`; under snap confinement
/// the real home's (`$SNAP_REAL_HOME`) config dir is appended, since the
/// snap-private `$HOME` never contains the daemon's address file.
pub(super) fn candidate_dirs(env: &dyn Fn(&str) -> Option<String>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for (var, sub) in [
        ("XDG_CONFIG_HOME", "ibus/bus"),
        ("HOME", ".config/ibus/bus"),
        ("SNAP_REAL_HOME", ".config/ibus/bus"),
    ] {
        if let Some(base) = env(var).filter(|s| !s.is_empty()) {
            let dir = PathBuf::from(base).join(sub);
            if !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
    }
    dirs
}

/// In the address fcitx5 publishes as `IBus`'s. It serves applications there,
/// and no engine can register.
const FCITX5_MARK: &str = "fcitx_random_string";

/// Locate the `IBus` private-bus address: `$IBUS_ADDRESS` while its socket
/// exists, else the socket file
/// under `~/.config/ibus/bus/` (the file the daemon writes — every candidate
/// dir from [`candidate_dirs`] is searched). We pick the entry matching the
/// current display, and **validated** against liveness so a stale address file
/// (e.g. left by a crashed/replaced daemon) yields an actionable error rather
/// than a bare "connection refused".
pub(super) fn discover_address() -> Result<Address, InjectError> {
    let address = discover_address_in(&|k| std::env::var(k).ok())?;
    if address.contains(FCITX5_MARK) {
        return Err(InjectError::Unavailable(
            "fcitx5 is the input method and Myna's addon is not loaded in it \
             (install myna-config, then restart fcitx5)"
                .into(),
        ));
    }
    to_zbus_address(&address)
}

pub(super) fn discover_address_in(
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<String, InjectError> {
    let dead_env = match env("IBUS_ADDRESS").filter(|a| !a.is_empty()) {
        Some(addr) if gone_socket(&addr).is_none() => return Ok(addr),
        dead => dead,
    };
    discover_address_file(env).map_err(|e| match (dead_env, e) {
        (Some(addr), InjectError::Unavailable(why)) => InjectError::Unavailable(format!(
            "IBUS_ADDRESS {addr} has no socket (remove that override), and {why}"
        )),
        (_, e) => e,
    })
}

/// The unix socket path of a D-Bus address, when it names one that is missing.
pub(super) fn gone_socket(addr: &str) -> Option<&str> {
    addr.split("path=")
        .nth(1)
        .and_then(|s| s.split(',').next())
        .filter(|sp| !address_path(sp).exists())
}

pub(super) fn discover_address_file(
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<String, InjectError> {
    let dirs = candidate_dirs(env);
    let first = dirs
        .first()
        .cloned()
        .unwrap_or_else(|| PathBuf::from("~/.config/ibus/bus"));
    let mut files: Vec<PathBuf> = Vec::new();
    for dir in &dirs {
        if let Ok(entries) = std::fs::read_dir(dir) {
            files.extend(entries.filter_map(|e| e.ok().map(|e| e.path())));
        }
    }
    if files.is_empty() {
        let searched: Vec<String> = dirs.iter().map(|d| d.display().to_string()).collect();
        return Err(InjectError::Unavailable(format!(
            "no IBus address file in {} (is an IBus daemon running? try `ibus restart`)",
            searched.join(", ")
        )));
    }

    // Prefer a file whose name ends with the current Wayland/X display.
    let want = env("WAYLAND_DISPLAY")
        .map(|w| format!("unix-{w}"))
        .or_else(|| env("DISPLAY").map(|d| format!("unix{}", d.replace(':', "-"))));

    pick_address(files, want.as_deref(), &first)
}

/// Decode a D-Bus address value into a filesystem path.
///
/// The D-Bus address grammar percent-encodes every byte outside
/// `[-0-9A-Za-z_/.\]`, so an `@` in the user's home arrives as `%40`:
/// `unix:path=/home/first.last%40canonical.com/.cache/ibus/dbus-E7P10tya`.
/// `zbus` unescapes when it connects, so the socket is reachable; a literal
/// `Path::exists` on the raw value is not, and answered "missing socket" for
/// every account whose home is not plain ASCII-alphanumeric - every AD login
/// (root-caused 2026-09-04 on a `didier.roche@canonical.com` home, where the
/// daemon was alive and the address file fresh).
pub(super) fn address_path(value: &str) -> PathBuf {
    let raw = value.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(raw.len());
    let mut i = 0;
    while let Some(&current) = raw.get(i) {
        if let Some(byte) = value
            .get(i + 1..i + 3)
            .filter(|_| current == b'%')
            .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            out.push(byte);
            i += 3;
        } else {
            out.push(current);
            i += 1;
        }
    }
    PathBuf::from(std::ffi::OsString::from_vec(out))
}

/// Parse a D-Bus address for `zbus`, with the unix socket path percent-decoded.
///
/// `zbus` 5.18 parses `path=` with a plain `PathBuf::from` (`address/transport/
/// unix.rs:40`), so the `%40` ibus writes for an `@` in the home reaches
/// `connect(2)` verbatim and fails with `ENOENT`. Decoding into the typed
/// [`Address`] - rather than rewriting the address string - keeps a path that
/// legitimately contains `,` or `;` from being re-parsed as address options.
pub(super) fn to_zbus_address(raw: &str) -> Result<Address, InjectError> {
    let parsed = Address::try_from(raw)
        .map_err(|e| InjectError::Unavailable(format!("bad IBus address {raw}: {e}")))?;
    let Transport::Unix(unix) = parsed.transport() else {
        return Ok(parsed);
    };
    let UnixSocket::File(path) = unix.path() else {
        return Ok(parsed);
    };
    let decoded = address_path(&path.to_string_lossy());
    if decoded == *path {
        return Ok(parsed);
    }
    let rebuilt = Address::new(Transport::Unix(Unix::new(UnixSocket::File(decoded))));
    match parsed.guid() {
        Some(guid) => rebuilt
            .set_guid(guid.to_owned())
            .map_err(|e| InjectError::Unavailable(format!("bad IBus address guid: {e}"))),
        None => Ok(rebuilt),
    }
}

/// Rank the candidate address files (display match first, then newest) and
/// take the first whose daemon is alive and whose socket exists.
/// `searched` names the primary dir for error messages.
pub(super) fn pick_address(
    mut files: Vec<PathBuf>,
    want: Option<&str>,
    searched: &Path,
) -> Result<String, InjectError> {
    // Newest last, so the display match (if any) or the newest wins.
    files.sort_by_key(|p| p.metadata().and_then(|m| m.modified()).ok());
    // Rank display matches ahead of the rest, newest first within each group.
    let ranked: Vec<&PathBuf> = {
        let matches_display = |p: &&PathBuf| {
            want.is_some_and(|w| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.ends_with(w))
            })
        };
        let (mut hit, miss): (Vec<&PathBuf>, Vec<&PathBuf>) =
            files.iter().rev().partition(matches_display);
        hit.extend(miss);
        hit
    };

    // Walk candidates best-first; take the first whose daemon is alive and whose
    // socket exists. Remember why the *best* one was rejected: a dead PID and a
    // socket that is not there have different causes and different fixes, so the
    // message names the check that actually failed and the file it failed on.
    let tried = ranked.len();
    let mut stale: Option<(String, String)> = None;
    for path in ranked {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        let Some(addr) = text.lines().find_map(|l| l.strip_prefix("IBUS_ADDRESS=")) else {
            continue;
        };
        let addr = addr.to_string();
        let pid: Option<i64> = text
            .lines()
            .find_map(|l| l.strip_prefix("IBUS_DAEMON_PID="))
            .and_then(|p| p.trim().parse().ok());
        // The daemon PID is alive (Linux /proc) and the unix socket path exists?
        // Absent either field, that check has nothing to say and passes.
        let dead_pid = pid.filter(|p| !PathBuf::from(format!("/proc/{p}")).exists());
        let gone_sock = gone_socket(&addr).map(str::to_owned);
        if dead_pid.is_none() && gone_sock.is_none() {
            return Ok(addr);
        }
        let why = match (dead_pid, gone_sock) {
            (Some(p), Some(s)) => format!("PID {p} is gone and its socket {s} is missing"),
            (Some(p), None) => format!("PID {p} is gone (no /proc/{p})"),
            (None, Some(s)) => format!("its socket {s} is missing"),
            (None, None) => unreachable!("both checks passed above"),
        };
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned();
        stale.get_or_insert((name, why));
    }

    Err(match stale {
        Some((name, why)) => InjectError::Unavailable(format!(
            "no IBus daemon answers: tried {tried} address file(s), best is {name} where {why}. \
             Is IBus running in this session? Try `ibus restart`."
        )),
        None => InjectError::Unavailable(format!(
            "no usable IBus address in {} (is an IBus daemon running? try `ibus restart`)",
            searched.display()
        )),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    /// Write a fake `IBus` address file (+ its socket path, so liveness passes)
    /// into `dir`; returns the file path. Uses *this* test process's PID so
    /// the daemon-alive check holds.
    fn fake_address_file(dir: &Path, name: &str, addr_suffix: &str) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let sock = dir.join(format!("sock-{addr_suffix}"));
        std::fs::write(&sock, []).unwrap();
        let file = dir.join(name);
        std::fs::write(
            &file,
            format!(
                "IBUS_ADDRESS=unix:path={}\nIBUS_DAEMON_PID={}\n",
                sock.display(),
                std::process::id()
            ),
        )
        .unwrap();
        file
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("myna-ibus-test-{}-{}", std::process::id(), tag));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The daemon's address file is found in ANY candidate dir (feature 005 —
    /// under confinement the first dirs are snap-private and empty).
    #[test]
    fn address_found_in_later_candidate_dir() {
        let snap_private = temp_dir("snap");
        let real_home = temp_dir("real");
        let file = fake_address_file(&real_home, "abc-unix-wayland-0", "real");

        // Searching only the (empty) snap-private dir yields nothing…
        let files: Vec<PathBuf> = std::fs::read_dir(&snap_private)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        assert!(pick_address(files, Some("unix-wayland-0"), &snap_private).is_err());

        // …but with the real-home dir's entries included, the address is found.
        let files: Vec<PathBuf> = std::fs::read_dir(&real_home)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        let addr = pick_address(files, Some("unix-wayland-0"), &snap_private).unwrap();
        assert!(addr.starts_with("unix:path="), "{addr}");
        drop(std::fs::remove_dir_all(file.parent().unwrap()));
    }

    /// Under confinement the real home comes from snapd, not the user
    /// database: an SSSD/AD account has no /etc/passwd line, and NSS does not
    /// resolve it inside the snap either.
    #[test]
    fn snap_finds_address_under_real_home_of_nss_only_user() {
        let root = temp_dir("nss-only");
        let real_home = root.join("first.last@example.com");
        let snap_home = real_home.join("snap/myna/x1");
        let file = fake_address_file(
            &real_home.join(".config/ibus/bus"),
            "abc-unix-wayland-0",
            "real",
        );
        let vars: HashMap<&str, String> = HashMap::from([
            ("HOME", snap_home.display().to_string()),
            (
                "XDG_CONFIG_HOME",
                real_home
                    .join("snap/myna/common/.config")
                    .display()
                    .to_string(),
            ),
            ("SNAP_REAL_HOME", real_home.display().to_string()),
            ("WAYLAND_DISPLAY", "wayland-0".to_owned()),
        ]);

        let addr = discover_address_in(&|k| vars.get(k).cloned()).unwrap();

        let want = std::fs::read_to_string(&file).unwrap();
        assert!(want.contains(&addr), "{addr} not from {}", file.display());
        drop(std::fs::remove_dir_all(&root));
    }

    /// A service's environment is frozen at its start, so an inherited
    /// `IBUS_ADDRESS` outlives the daemon it named: every later press got
    /// "cannot connect to `IBus`: I/O error" though a live daemon was listed.
    #[test]
    fn dead_ibus_address_falls_back_to_address_file() {
        let home = temp_dir("dead-env");
        let file = fake_address_file(&home.join(".config/ibus/bus"), "abc-unix-wayland-0", "live");
        let vars: HashMap<&str, String> = HashMap::from([
            ("HOME", home.display().to_string()),
            (
                "IBUS_ADDRESS",
                format!("unix:path={}/gone,guid=x", home.display()),
            ),
        ]);

        let addr = discover_address_in(&|k| vars.get(k).cloned()).unwrap();

        let want = std::fs::read_to_string(&file).unwrap();
        assert!(want.contains(&addr), "{addr} not from {}", file.display());
        drop(std::fs::remove_dir_all(&home));
    }

    #[test]
    fn live_ibus_address_wins_over_address_file() {
        let home = temp_dir("live-env");
        fake_address_file(&home.join(".config/ibus/bus"), "abc-unix-wayland-0", "file");
        let sock = home.join("env-sock");
        std::fs::write(&sock, []).unwrap();
        let env_addr = format!("unix:path={}", sock.display());
        let vars: HashMap<&str, String> = HashMap::from([
            ("HOME", home.display().to_string()),
            ("IBUS_ADDRESS", env_addr.clone()),
        ]);

        assert_eq!(
            discover_address_in(&|k| vars.get(k).cloned()).unwrap(),
            env_addr
        );
        drop(std::fs::remove_dir_all(&home));
    }

    /// With nothing to fall back to, the error must name the dead override,
    /// not just "no address file": that is the setting to remove.
    #[test]
    fn dead_ibus_address_is_named_when_nothing_else_answers() {
        let vars: HashMap<&str, String> = HashMap::from([
            ("HOME", "/nonexistent/home".to_owned()),
            ("IBUS_ADDRESS", "unix:path=/nonexistent/sock".to_owned()),
        ]);

        let err = discover_address_in(&|k| vars.get(k).cloned())
            .unwrap_err()
            .to_string();

        assert!(err.contains("IBUS_ADDRESS"), "{err}");
        assert!(err.contains("/nonexistent/sock"), "{err}");
    }

    /// Naming only the first dir pointed at the snap-private one, which never
    /// holds the file, and hid that the real home was not searched at all.
    #[test]
    fn missing_address_names_every_dir_searched() {
        let vars: HashMap<&str, String> = HashMap::from([
            ("XDG_CONFIG_HOME", "/nonexistent/common/.config".to_owned()),
            ("HOME", "/nonexistent/x1".to_owned()),
            ("SNAP_REAL_HOME", "/nonexistent/real".to_owned()),
        ]);

        let err = discover_address_in(&|k| vars.get(k).cloned())
            .unwrap_err()
            .to_string();

        for dir in [
            "/nonexistent/common/.config/ibus/bus",
            "/nonexistent/x1/.config/ibus/bus",
            "/nonexistent/real/.config/ibus/bus",
        ] {
            assert!(err.contains(dir), "{dir} missing from: {err}");
        }
    }

    /// A dead daemon PID is reported as such, naming the file and the PID -
    /// the socket it left behind is still on disk, so only the PID check can
    /// catch this (the common case: ibus exited without cleaning up).
    #[test]
    fn stale_daemon_is_not_picked() {
        let dir = temp_dir("stale");
        let sock = dir.join("sock-left-behind");
        std::fs::write(&sock, []).unwrap();
        std::fs::write(
            dir.join("abc-unix-wayland-0"),
            // 4194303 is above the default pid_max: it cannot be alive. (PID 2
            // would be - kthreadd - which is why a "small pid" is no test.)
            format!(
                "IBUS_ADDRESS=unix:path={},guid=x\nIBUS_DAEMON_PID=4194303\n",
                sock.display()
            ),
        )
        .unwrap();
        let files: Vec<PathBuf> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        let err = pick_address(files, Some("unix-wayland-0"), &dir).unwrap_err();
        let msg = err.to_string();
        // The message must name the check that failed and the file it failed
        // on: `ibus restart` is the fix for a dead PID, and nothing but a
        // rewritten address file fixes a socket that is not there.
        assert!(msg.contains("PID 4194303 is gone"), "{msg}");
        assert!(msg.contains("abc-unix-wayland-0"), "{msg}");
        assert!(!msg.contains("socket"), "the socket is there: {msg}");
        drop(std::fs::remove_dir_all(&dir));
    }

    /// The socket path in an address file is D-Bus percent-encoded: a home with
    /// an `@` in it (every AD login) reaches us as `%40` and must be decoded
    /// before it is looked for on disk, or a live daemon is rejected forever.
    #[test]
    fn percent_encoded_socket_path_is_decoded() {
        let dir = temp_dir("percent");
        // The real thing: `/home/didier.roche@canonical.com/.cache/ibus/...`
        let home = dir.join("didier.roche@canonical.com");
        std::fs::create_dir_all(&home).unwrap();
        let sock = home.join("dbus-E7P10tya");
        std::fs::write(&sock, []).unwrap();
        std::fs::write(
            dir.join("abc-unix-wayland-0"),
            format!(
                "IBUS_ADDRESS=unix:path={},guid=x\nIBUS_DAEMON_PID={}\n",
                sock.display().to_string().replace('@', "%40"),
                std::process::id()
            ),
        )
        .unwrap();
        let files: Vec<PathBuf> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_file())
            .collect();
        let addr = pick_address(files, Some("unix-wayland-0"), &dir)
            .expect("a live daemon whose socket is there must be picked");
        // Handed to zbus still encoded: it unescapes the address itself.
        assert!(addr.contains("%40"), "{addr}");
        drop(std::fs::remove_dir_all(&dir));
    }

    /// The address handed to zbus carries the DECODED path: zbus 5.18 does not
    /// unescape `path=` itself, so an `@` home reaches `connect(2)` as `%40`
    /// and fails with ENOENT (reproduced against a live ibus-daemon 1.5.34 in a
    /// `/tmp/d.r@c` home, 2026-09-04). The guid survives the rebuild.
    #[test]
    fn zbus_address_carries_the_decoded_path() {
        let addr = to_zbus_address(
            "unix:path=/home/didier.roche%40canonical.com/.cache/ibus/dbus-E7P10tya,guid=c13b8599eb3c6db4e1e4a9006a9a78ca",
        )
        .expect("a valid address");
        let Transport::Unix(unix) = addr.transport() else {
            panic!("expected a unix transport");
        };
        let UnixSocket::File(path) = unix.path() else {
            panic!("expected a socket file path");
        };
        assert_eq!(
            path,
            &PathBuf::from("/home/didier.roche@canonical.com/.cache/ibus/dbus-E7P10tya")
        );
        assert_eq!(
            addr.guid().map(ToString::to_string),
            Some("c13b8599eb3c6db4e1e4a9006a9a78ca".to_owned())
        );
    }

    /// An address with nothing to decode is passed through untouched.
    #[test]
    fn zbus_address_without_encoding_is_unchanged() {
        let raw = "unix:abstract=/tmp/ibus/dbus-abcdef,guid=c13b8599eb3c6db4e1e4a9006a9a78ca";
        assert_eq!(to_zbus_address(raw).unwrap().to_string(), raw);
    }

    /// Percent-decoding is byte-wise, and leaves a bare `%` alone.
    #[test]
    fn address_path_decodes_bytes_not_characters() {
        assert_eq!(address_path("/home/a%40b/x"), PathBuf::from("/home/a@b/x"));
        assert_eq!(address_path("/tmp/100%"), PathBuf::from("/tmp/100%"));
        assert_eq!(address_path("/tmp/%2"), PathBuf::from("/tmp/%2"));
        assert_eq!(address_path("/tmp/%c3%a9"), PathBuf::from("/tmp/\u{e9}"));
    }

    /// A live daemon whose socket path is not there (an address file left by a
    /// session with a different home) is reported as a missing socket, not as a
    /// dead daemon - the two have different fixes.
    #[test]
    fn missing_socket_is_named_without_blaming_the_pid() {
        let dir = temp_dir("nosock");
        std::fs::write(
            dir.join("abc-unix-wayland-0"),
            format!(
                "IBUS_ADDRESS=unix:path={}/gone,guid=x\nIBUS_DAEMON_PID={}\n",
                dir.display(),
                std::process::id()
            ),
        )
        .unwrap();
        let files: Vec<PathBuf> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        let err = pick_address(files, Some("unix-wayland-0"), &dir).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("its socket"), "{msg}");
        assert!(msg.contains("/gone"), "{msg}");
        assert!(
            !msg.contains("is gone ("),
            "must not blame the live PID: {msg}"
        );
        drop(std::fs::remove_dir_all(&dir));
    }
}
