//! Where the backend session socket is, resolved *per utterance*.
//!
//! The socket is shared in by an inference snap over the `backend` content
//! interface, so it is not a fixed path and it is not permanently present:
//! snapd appends the slot's source basename to the target (`backend/provider`,
//! and `provider-2`, `provider-3`, … for further connections), a `snap refresh`
//! of the backend re-creates it, and until a backend is connected there is no
//! socket at all. Resolving once at startup would therefore make the daemon's
//! whole lifetime hostage to the state of the mount at the moment the session
//! logged in.
//!
//! So resolution happens at each Press instead, and "no backend" is an error
//! the user sees on the indicator rather than a reason to exit.

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::os::unix::fs::FileTypeExt;
use std::path::{Component, Path, PathBuf};

use crate::i18n::tr;

/// The identity file every `inference-provider` share holds.
const PROVIDER_ENV: &str = "provider.env";

/// The `provider.env` key a Myna provider declares its role in; ignored
/// by other consumers of the `inference-provider` interface.
const ROLE_KEY: &str = "MYNA_ROLE";
const ROLE_TEXT: &str = "text";
const ROLE_VOICE: &str = "voice";

fn is_speech_role(role: Option<&str>) -> bool {
    matches!(role, None | Some("speech"))
}

/// A backend socket, and the snap providing it when a share named one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provider {
    pub socket: PathBuf,
    pub snap_name: Option<String>,
}

/// Connected shares that could not serve as the backend.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Unusable {
    /// `SNAP_NAME`s of providers with no `UNIX_SOCKET` (TCP-only).
    pub no_unix_socket: Vec<String>,
    /// `SNAP_NAME`s of providers whose socket is not there.
    pub not_serving: Vec<String>,
    /// Shares whose `provider.env` is unreadable, lacks `SNAP_NAME` or names a
    /// socket outside the share.
    pub malformed: usize,
    /// Shares connected after this process started, whose mount it cannot
    /// see: snapd mounts a new connection in the snap's mount namespace, but
    /// each app of a snap with user mounts runs in a namespace of its own,
    /// which only shows the empty mount point.
    pub unmounted: usize,
}

impl Unusable {
    fn is_empty(&self) -> bool {
        self.no_unix_socket.is_empty()
            && self.not_serving.is_empty()
            && self.malformed == 0
            && self.unmounted == 0
    }
}

/// Why no single backend socket could be named.
///
/// [`ResolveError::headline`] is what the user is told, translated through
/// this crate's gettext domain; `Display` is the untranslated detail, which
/// names the models involved. Diagnostics shows it, so it speaks of models in
/// plain words and names no command, plug or file: Myna Settings is where a
/// model is installed and connected, and [`resolve`] logs the internals.
#[derive(Debug)]
pub enum ResolveError {
    /// No usable backend is connected; carries what was connected instead.
    NotConnected(Unusable),
    /// More than one is connected, by `SNAP_NAME`. Which one answers would be
    /// decided by the order they were connected, and can change when a backend
    /// is reinstalled, so this is an error rather than a guess.
    Ambiguous(Vec<String>),
    /// The dictation graph names a model snap that is not serving here.
    Absent(String),
    /// A speech model is connected but its server is not: the component that
    /// holds the weights is missing, or the service has not started. The
    /// model is the thing to install, so the headline says so rather than
    /// "not running", which reads as something to wait out.
    ModelAbsent(String),
}

impl ResolveError {
    /// The short, translated message the user sees. With several unusable
    /// shares, the most likely and most fixable cause wins: an installed model
    /// whose server is down, then one that cannot serve dictation at all.
    pub fn headline(&self) -> String {
        match self {
            ResolveError::NotConnected(unusable) if unusable.is_empty() => {
                tr("Model not connected")
            }
            ResolveError::NotConnected(unusable) if unusable.unmounted > 0 => {
                tr("Model connected. Retry shortly")
            }
            ResolveError::NotConnected(unusable) if !unusable.not_serving.is_empty() => {
                tr("Model not running")
            }
            ResolveError::NotConnected(_) => tr("Model not compatible"),
            ResolveError::Ambiguous(_) => tr("Several models connected"),
            ResolveError::Absent(_) => tr("This setup's model is not connected"),
            ResolveError::ModelAbsent(_) => tr("The speech model is missing"),
        }
    }
}

impl ResolveError {
    /// Whether only a fresh process can see the backend: one was connected
    /// after this one started (see [`Unusable::unmounted`]). Nothing failed,
    /// so the headline is a notice, not an error.
    pub fn needs_restart(&self) -> bool {
        matches!(self, ResolveError::NotConnected(unusable) if unusable.unmounted > 0)
    }
}

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ResolveError::NotConnected(unusable) if unusable.is_empty() => {
                write!(f, "no model is connected")
            }
            ResolveError::NotConnected(unusable) => {
                let mut parts = Vec::new();
                for name in &unusable.no_unix_socket {
                    parts.push(format!("{name} is connected but cannot serve dictation"));
                }
                for name in &unusable.not_serving {
                    parts.push(format!("{name} is connected but not running"));
                }
                match unusable.malformed {
                    0 => {}
                    1 => parts.push("a connected model could not be identified".to_string()),
                    n => parts.push(format!("{n} connected models could not be identified")),
                }
                if unusable.unmounted > 0 {
                    parts.push("a model was connected after Dictation started".to_string());
                }
                write!(f, "{}", parts.join("; "))
            }
            ResolveError::Ambiguous(names) => write!(
                f,
                "{} models are connected ({}); connect only one",
                names.len(),
                names.join(", ")
            ),
            ResolveError::Absent(name) => {
                write!(
                    f,
                    "the setup in use asks for {name}, which is not connected"
                )
            }
            ResolveError::ModelAbsent(name) => {
                write!(
                    f,
                    "the speech model {name} is not serving; it may not be installed"
                )
            }
        }
    }
}

impl std::error::Error for ResolveError {}

/// Find the one backend socket under `dir`, reading `dir/<entry>/provider.env`
/// for every subdirectory in name order. Missing `dir` reads as "not
/// connected": before the first `snap connect` there is no mount point at all.
pub fn resolve(dir: &Path) -> Result<Provider, ResolveError> {
    resolve_with(dir, None, is_mount_point)
}

/// [`resolve`], or with `wanted` the speech model snap a graph names: that
/// one, among however many are connected, and never another in its place.
pub fn resolve_for(dir: &Path, wanted: Option<&str>) -> Result<Provider, ResolveError> {
    resolve_with(dir, wanted, is_mount_point)
}

/// [`resolve_for`], asking `mounted` whether an empty share is a mount point.
fn resolve_with(
    dir: &Path,
    wanted: Option<&str>,
    mounted: impl Fn(&Path) -> bool,
) -> Result<Provider, ResolveError> {
    let (serving, unusable) = serving(dir, mounted)?;
    let found: Vec<Provider> = serving
        .into_iter()
        .filter_map(|(provider, role)| is_speech_role(role.as_deref()).then_some(provider))
        .collect();
    if let Some(wanted) = wanted {
        return found
            .into_iter()
            .find(|p| p.snap_name.as_deref() == Some(wanted))
            .ok_or_else(|| {
                if unusable.unmounted > 0 {
                    ResolveError::NotConnected(unusable)
                } else if unusable.not_serving.iter().any(|name| name == wanted) {
                    // Connected, but its server is not there: with the
                    // weights in a component, a missing model is the cause
                    // the user can fix from Settings.
                    ResolveError::ModelAbsent(wanted.to_owned())
                } else {
                    ResolveError::Absent(wanted.to_owned())
                }
            });
    }
    let mut iter = found.into_iter();
    match (iter.next(), iter.next()) {
        (None, _) => Err(absent_or_not_connected(unusable)),
        (Some(only), None) => Ok(only),
        (Some(first), Some(second)) => Err(ResolveError::Ambiguous(
            [first, second]
                .into_iter()
                .chain(iter)
                .filter_map(|p| p.snap_name)
                .collect(),
        )),
    }
}

/// Nothing served: one identifiable model that is connected but silent is
/// the missing model the HUD should name, unless a connection this process
/// cannot see yet needs a restart first.
fn absent_or_not_connected(unusable: Unusable) -> ResolveError {
    if unusable.unmounted > 0 {
        return ResolveError::NotConnected(unusable);
    }
    if unusable.no_unix_socket.is_empty() && unusable.malformed == 0 {
        if let [name] = unusable.not_serving.as_slice() {
            return ResolveError::ModelAbsent(name.clone());
        }
    }
    ResolveError::NotConnected(unusable)
}

/// The text model providers under `dir`: the shares whose `provider.env`
/// declares `MYNA_ROLE=text`. They share the speech snaps' plug, so the
/// speech lookup passes over them.
pub fn text_providers(dir: &Path) -> Vec<Provider> {
    providers_of(dir, ROLE_TEXT)
}

/// The voice providers under `dir` (`MYNA_ROLE=voice`), on the same plug.
pub fn voice_providers(dir: &Path) -> Vec<Provider> {
    providers_of(dir, ROLE_VOICE)
}

fn providers_of(dir: &Path, wanted: &str) -> Vec<Provider> {
    serving(dir, is_mount_point).map_or_else(
        |_| Vec::new(),
        |(serving, _)| {
            serving
                .into_iter()
                .filter_map(|(provider, role)| {
                    (role.as_deref() == Some(wanted)).then_some(provider)
                })
                .collect()
        },
    )
}

/// Every speech backend connected under `dir`, whichever the daemon runs a
/// setup on: the shares that declare no other role.
pub fn speech_providers(dir: &Path) -> Vec<Provider> {
    serving(dir, is_mount_point).map_or_else(
        |_| Vec::new(),
        |(serving, _)| {
            serving
                .into_iter()
                .filter_map(|(provider, role)| is_speech_role(role.as_deref()).then_some(provider))
                .collect()
        },
    )
}

/// A provider with a live socket, and the role it declares.
type Serving = (Provider, Option<String>);

/// Every share under `dir` with a live socket, and the role its
/// `provider.env` declares; a share with none is a speech provider.
fn serving(
    dir: &Path,
    mounted: impl Fn(&Path) -> bool,
) -> Result<(Vec<Serving>, Unusable), ResolveError> {
    let mut shares: Vec<PathBuf> = match std::fs::read_dir(dir) {
        Ok(entries) => entries.flatten().map(|entry| entry.path()).collect(),
        // Absent before the first `snap connect`; a broken mount (EIO,
        // ENOTCONN) means the same thing to the user: nothing to dictate
        // through.
        Err(_) => return Err(ResolveError::NotConnected(Unusable::default())),
    };
    shares.retain(|path| path.is_dir());
    shares.sort();

    let mut found = Vec::new();
    let mut unusable = Unusable::default();
    for share in shares {
        let text = match std::fs::read_to_string(share.join(PROVIDER_ENV)) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // snapd removes the mount point on disconnect, so an empty one
                // outside this process's mounts is a connection it missed.
                // Mounted and empty is a backend yet to start: not counted.
                if is_empty_dir(&share) && !mounted(&share) {
                    myna_core::info_log!(
                        "backend",
                        "{} is empty and not mounted in this namespace: connected after start",
                        share.display()
                    );
                    unusable.unmounted += 1;
                }
                continue;
            }
            Err(e) => {
                malformed(&mut unusable, &share, &format!("unreadable: {e}"));
                continue;
            }
        };
        let Some(env) = parse_env(&text) else {
            malformed(&mut unusable, &share, "not KEY=value lines");
            continue;
        };
        let Some(snap_name) = env.get("SNAP_NAME").filter(|name| !name.is_empty()) else {
            malformed(&mut unusable, &share, "no SNAP_NAME");
            continue;
        };
        let snap_name = snap_name.clone();
        let Some(relative) = env.get("UNIX_SOCKET").filter(|s| !s.is_empty()) else {
            myna_core::info_log!("backend", "{snap_name}: {PROVIDER_ENV} has no UNIX_SOCKET");
            unusable.no_unix_socket.push(snap_name);
            continue;
        };
        let relative = Path::new(relative);
        if !relative
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
        {
            malformed(&mut unusable, &share, "UNIX_SOCKET outside the share");
            continue;
        }
        let socket = share.join(relative);
        if socket.metadata().is_ok_and(|m| m.file_type().is_socket()) {
            let provider = Provider {
                socket,
                snap_name: Some(snap_name),
            };
            found.push((provider, env.get(ROLE_KEY).cloned()));
        } else {
            myna_core::info_log!("backend", "{snap_name}: no socket at {}", socket.display());
            unusable.not_serving.push(snap_name);
        }
    }
    Ok((found, unusable))
}

fn malformed(unusable: &mut Unusable, share: &Path, why: &str) {
    myna_core::info_log!("backend", "{}/{PROVIDER_ENV}: {why}", share.display());
    unusable.malformed += 1;
}

fn is_empty_dir(path: &Path) -> bool {
    std::fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none())
}

/// Whether `path` is a mount point in this process's mount namespace.
fn is_mount_point(path: &Path) -> bool {
    let Ok(path) = std::fs::canonicalize(path) else {
        return false;
    };
    std::fs::read_to_string("/proc/self/mountinfo")
        .is_ok_and(|table| mount_points(&table).any(|point| point == path))
}

/// The mount points `/proc/self/mountinfo` lists, its octal escapes decoded.
fn mount_points(table: &str) -> impl Iterator<Item = PathBuf> + '_ {
    table
        .lines()
        .filter_map(|line| line.split(' ').nth(4))
        .map(unescape_mountinfo)
}

fn unescape_mountinfo(field: &str) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&current) = bytes.get(i) {
        let octal = bytes
            .get(i + 1..i + 4)
            .filter(|digits| current == b'\\' && digits.iter().all(|d| (b'0'..=b'7').contains(d)))
            .and_then(|digits| u8::from_str_radix(std::str::from_utf8(digits).ok()?, 8).ok());
        match octal {
            Some(byte) => {
                out.push(byte);
                i += 4;
            }
            None => {
                out.push(current);
                i += 1;
            }
        }
    }
    PathBuf::from(std::ffi::OsString::from_vec(out))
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
            .find_map(|&q| value.strip_prefix(q).and_then(|rest| rest.strip_suffix(q)))
            .unwrap_or(value);
        env.insert(key.to_string(), unquoted.to_string());
    }
    Some(env)
}

/// Either an explicit socket path (`--socket`, the dev/testbed path) or a
/// directory to resolve one out of at each Press (`--backend-dir`, how the
/// snap is wired).
#[derive(Debug, Clone)]
pub enum BackendSocket {
    /// A fixed path, used verbatim. Still allowed to be absent at startup -
    /// the connect happens per session, so a backend that starts later works.
    Fixed(PathBuf),
    /// A content-share target to search at each session start.
    Search(PathBuf),
}

impl BackendSocket {
    /// The backend a `--socket <path>` / `--backend-dir <dir>` pair names, or
    /// `None` when neither was given.
    pub fn from_flags(
        socket: Option<PathBuf>,
        backend_dir: Option<PathBuf>,
    ) -> Result<Option<Self>, String> {
        match (socket, backend_dir) {
            (Some(_), Some(_)) => {
                Err("--socket and --backend-dir are alternatives (pick one)".into())
            }
            (Some(path), None) => Ok(Some(Self::Fixed(path))),
            (None, Some(dir)) => Ok(Some(Self::Search(dir))),
            (None, None) => Ok(None),
        }
    }

    /// The socket to connect this utterance to.
    pub fn resolve(&self) -> Result<Provider, ResolveError> {
        self.resolve_for(None)
    }

    /// The socket for a graph that names its model snap, or any one model
    /// when it names none. A fixed socket is used whatever is named.
    pub fn resolve_for(&self, wanted: Option<&str>) -> Result<Provider, ResolveError> {
        match self {
            Self::Fixed(path) => Ok(Provider {
                socket: path.clone(),
                snap_name: None,
            }),
            Self::Search(dir) => resolve_for(dir, wanted),
        }
    }

    /// Every speech backend connected now: the share's, or the one fixed
    /// socket, whose snap is unknown.
    pub fn providers(&self) -> Vec<Provider> {
        match self {
            Self::Fixed(path) => vec![Provider {
                socket: path.clone(),
                snap_name: None,
            }],
            Self::Search(dir) => speech_providers(dir),
        }
    }

    /// What to show the user when nothing is wired up yet.
    pub fn describe(&self) -> String {
        match self {
            Self::Fixed(path) => path.display().to_string(),
            Self::Search(dir) => format!("{}/*/{PROVIDER_ENV}", dir.display()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    fn tmpdir() -> PathBuf {
        let base = std::env::temp_dir().join(format!(
            "myna-backend-test-{}-{:?}",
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

    /// A share laid out as myna-server writes it: provider.env and a live socket.
    fn serving(dir: &Path, name: &str, snap: &str) -> UnixListener {
        let sub = share(dir, name, &env(snap));
        UnixListener::bind(sub.join("myna.sock")).expect("bind")
    }

    fn not_connected(result: Result<Provider, ResolveError>) -> Unusable {
        match result {
            Err(ResolveError::NotConnected(unusable)) => unusable,
            other => panic!("expected NotConnected, got {other:?}"),
        }
    }

    /// A graph that names its model gets that one among several connected,
    /// never another in its place; naming none keeps the one-model rule.
    #[test]
    fn a_named_model_is_picked_among_several_and_never_substituted() {
        let dir = tmpdir();
        let _parakeet = serving(&dir, "provider", "myna-parakeet");
        let _whisper = serving(&dir, "provider-2", "myna-whisper");
        let picked = resolve_with(&dir, Some("myna-whisper"), |_| true).expect("named");
        assert_eq!(picked.snap_name.as_deref(), Some("myna-whisper"));
        assert!(matches!(
            resolve_with(&dir, None, |_| true),
            Err(ResolveError::Ambiguous(_))
        ));
        let absent = resolve_with(&dir, Some("myna-funasr"), |_| true).expect_err("absent");
        assert!(matches!(&absent, ResolveError::Absent(name) if name == "myna-funasr"));
        assert!(!absent.needs_restart());
    }

    /// A text provider shares the plug but is never the speech backend.
    #[test]
    fn a_text_provider_is_passed_over_for_speech_and_listed_as_text() {
        let dir = tmpdir();
        let _speech = serving(&dir, "provider", "myna-parakeet");
        let text = share(
            &dir,
            "provider-2",
            &format!("{}MYNA_ROLE=text\n", env("myna-text")),
        );
        let _text = UnixListener::bind(text.join("myna.sock")).expect("bind");
        let voice = share(
            &dir,
            "provider-3",
            &format!("{}MYNA_ROLE=voice\n", env("myna-piper")),
        );
        let _voice = UnixListener::bind(voice.join("myna.sock")).expect("bind");
        let speech = resolve_with(&dir, None, |_| true).expect("one speech backend");
        assert_eq!(speech.snap_name.as_deref(), Some("myna-parakeet"));
        let voices = voice_providers(&dir);
        assert_eq!(voices.len(), 1);
        assert_eq!(voices[0].snap_name.as_deref(), Some("myna-piper"));
        let speeches = speech_providers(&dir);
        assert_eq!(speeches.len(), 1);
        assert_eq!(speeches[0].snap_name.as_deref(), Some("myna-parakeet"));
        let texts = text_providers(&dir);
        assert_eq!(texts.len(), 1);
        assert_eq!(texts[0].snap_name.as_deref(), Some("myna-text"));
    }

    /// The fixed socket is the one provider, and no snap is known for it.
    #[test]
    fn a_fixed_socket_is_the_only_provider_and_names_no_snap() {
        let socket = PathBuf::from("/run/chosen/myna.sock");
        let providers = BackendSocket::Fixed(socket.clone()).providers();
        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].socket, socket);
        assert_eq!(providers[0].snap_name, None);
    }

    /// Only a backslash opens an escape: digits after an ordinary character
    /// stay text, and a backslash not followed by three octal digits stays.
    #[test]
    fn mountinfo_escapes_decode_only_after_a_backslash() {
        let table = [
            "36 35 98:0 / /mnt/a123 rw - ext3 /dev/x rw",
            "37 35 98:0 / /mnt/sp\\040ace rw - ext3 /dev/x rw",
            "38 35 98:0 / /mnt/b\\08x rw - ext3 /dev/x rw",
        ]
        .join("\n");
        let points: Vec<PathBuf> = mount_points(&table).collect();
        assert_eq!(
            points,
            [
                PathBuf::from("/mnt/a123"),
                PathBuf::from("/mnt/sp ace"),
                PathBuf::from("/mnt/b\\08x"),
            ]
        );
    }

    /// A target that was never mounted is "not connected", not an IO error the
    /// daemon should die on.
    #[test]
    fn missing_target_is_not_connected() {
        let dir = tmpdir().join("never-mounted");
        assert_eq!(not_connected(resolve(&dir)), Unusable::default());
    }

    #[test]
    fn one_provider_resolves_to_its_socket_and_snap() {
        let dir = tmpdir();
        let _held = serving(&dir, "provider", "myna-parakeet");
        assert_eq!(
            resolve(&dir).expect("resolved"),
            Provider {
                socket: dir.join("provider/myna.sock"),
                snap_name: Some("myna-parakeet".into()),
            }
        );
    }

    /// The socket alone is not a provider: a share is identified by its
    /// provider.env, so an old-style share reads as nothing connected.
    #[test]
    fn socket_without_provider_env_is_not_connected() {
        let dir = tmpdir();
        std::fs::create_dir_all(dir.join("run")).expect("subdir");
        let _held = UnixListener::bind(dir.join("run/myna.sock")).expect("bind");
        assert_eq!(not_connected(resolve(&dir)), Unusable::default());
    }

    /// What a running app of the snap sees after a `snap connect`: the mount
    /// point snapd made, empty, because the mount went to another namespace.
    #[test]
    fn an_empty_share_this_process_cannot_see_mounted_needs_a_restart() {
        let dir = tmpdir();
        std::fs::create_dir_all(dir.join("provider")).expect("mount point");
        let error = resolve_with(&dir, None, |_| false).expect_err("nothing to connect to");
        assert!(error.needs_restart(), "{error:?}");
        assert_eq!(
            not_connected(Err(error)),
            Unusable {
                unmounted: 1,
                ..Unusable::default()
            }
        );
        let error = resolve_with(&dir, None, |_| false).expect_err("still nothing");
        assert_eq!(error.headline(), "Model connected. Retry shortly");
        assert_eq!(
            error.to_string(),
            "a model was connected after Dictation started"
        );
    }

    /// Mounted but empty is a backend that has not written its share yet.
    #[test]
    fn an_empty_mounted_share_is_not_a_missed_connection() {
        let dir = tmpdir();
        std::fs::create_dir_all(dir.join("provider")).expect("mount point");
        let error = resolve_with(&dir, None, |_| true).expect_err("nothing to connect to");
        assert!(!error.needs_restart());
        assert_eq!(not_connected(Err(error)), Unusable::default());
    }

    #[test]
    fn mount_points_are_read_from_mountinfo_with_escapes_decoded() {
        let table =
            "36 35 98:0 /mnt1 /mnt/with\\040space rw,noatime master:1 - ext3 /dev/root rw\n\
                     40 30 0:5 / /var/snap/myna/x5/backend/provider rw - ext4 /dev/sda1 rw\n";
        let points: Vec<PathBuf> = mount_points(table).collect();
        assert_eq!(
            points,
            [
                PathBuf::from("/mnt/with space"),
                PathBuf::from("/var/snap/myna/x5/backend/provider")
            ]
        );
        assert!(is_mount_point(Path::new("/")), "the root is always one");
        assert!(!is_mount_point(&tmpdir()), "a plain directory is not");
    }

    #[test]
    fn files_beside_the_shares_are_ignored() {
        let dir = tmpdir();
        std::fs::write(dir.join(PROVIDER_ENV), env("stray")).expect("file");
        let _held = serving(&dir, "provider", "myna-whisper");
        assert_eq!(
            resolve(&dir).expect("resolved").snap_name.as_deref(),
            Some("myna-whisper")
        );
    }

    /// An LLM snap on the same content id shares over TCP only. It is named in
    /// the message rather than silently missing from it.
    #[test]
    fn tcp_only_provider_is_skipped_and_named() {
        let dir = tmpdir();
        share(
            &dir,
            "provider",
            "SNAP_NAME=smollm2\nSNAP_INSTANCE_NAME=smollm2\nOPENAI_BASE_URL=http://localhost:8080/v1\n",
        );
        share(&dir, "provider-2", "SNAP_NAME=gemma\nUNIX_SOCKET=\n");
        let err = resolve(&dir).expect_err("no unix socket");
        assert_eq!(
            err.to_string(),
            "smollm2 is connected but cannot serve dictation; gemma is connected but cannot serve dictation"
        );
        assert_eq!(
            not_connected(Err(err)),
            Unusable {
                no_unix_socket: vec!["smollm2".into(), "gemma".into()],
                ..Unusable::default()
            }
        );
    }

    /// A mounted share whose server is not up yet reads as not connected - and,
    /// because resolution is per Press, the same daemon picks the socket up
    /// once it appears.
    #[test]
    fn provider_without_socket_is_not_serving() {
        let dir = tmpdir();
        share(&dir, "provider", &env("myna-parakeet"));
        let plain = share(&dir, "provider-2", &env("myna-whisper"));
        std::fs::write(plain.join("myna.sock"), "").expect("regular file");
        let err = resolve(&dir).expect_err("not serving");
        assert_eq!(
            err.to_string(),
            "myna-parakeet is connected but not running; myna-whisper is connected but not running"
        );
        assert_eq!(
            not_connected(Err(err)).not_serving,
            vec!["myna-parakeet".to_string(), "myna-whisper".to_string()]
        );
    }

    /// One connected model whose server is not there is the missing model
    /// the HUD names, not "Model not running": with the weights in a
    /// component, installing it is the fix.
    #[test]
    fn a_single_silent_model_is_named_as_missing() {
        let dir = tmpdir();
        share(&dir, "provider", &env("myna-parakeet"));
        let err = resolve(&dir).expect_err("not serving");
        assert!(matches!(&err, ResolveError::ModelAbsent(name) if name == "myna-parakeet"));
        assert_eq!(err.headline(), "The speech model is missing");
        assert!(!err.needs_restart());
        assert_eq!(
            err.to_string(),
            "the speech model myna-parakeet is not serving; it may not be installed"
        );
    }

    /// A setup that names its model gets the same answer when that model's
    /// share is there but silent.
    #[test]
    fn a_named_silent_model_is_named_as_missing() {
        let dir = tmpdir();
        share(&dir, "provider", &env("myna-parakeet"));
        let err = resolve_for(&dir, Some("myna-parakeet")).expect_err("not serving");
        assert!(matches!(&err, ResolveError::ModelAbsent(name) if name == "myna-parakeet"));
        assert_eq!(err.headline(), "The speech model is missing");
    }

    /// A model that is not connected at all is still "not connected": there
    /// is nothing to install, only something to connect.
    #[test]
    fn a_model_with_no_share_stays_not_connected() {
        let dir = tmpdir();
        share(&dir, "provider", &env("myna-parakeet"));
        let err = resolve_for(&dir, Some("myna-funasr")).expect_err("absent");
        assert!(matches!(&err, ResolveError::Absent(name) if name == "myna-funasr"));
        assert_eq!(err.headline(), "This setup's model is not connected");
    }

    /// A connection this process cannot see yet wins over the missing-model
    /// reading: the model may be fine, and a restart would show it.
    #[test]
    fn a_missed_connection_needs_a_restart_before_it_is_called_missing() {
        let dir = tmpdir();
        std::fs::create_dir_all(dir.join("provider")).expect("mount point");
        let err = resolve_with(&dir, None, |_| false).expect_err("nothing to connect to");
        assert!(err.needs_restart());
        assert_eq!(err.headline(), "Model connected. Retry shortly");
    }

    #[test]
    fn malformed_provider_env_is_skipped_and_counted() {
        let dir = tmpdir();
        share(
            &dir,
            "provider",
            "SNAP_INSTANCE_NAME=x\nUNIX_SOCKET=myna.sock\n",
        );
        share(
            &dir,
            "provider-2",
            "SNAP_NAME=myna-a\nthis is not an assignment\n",
        );
        share(&dir, "provider-3", "SNAP_NAME=\nUNIX_SOCKET=myna.sock\n");
        std::fs::create_dir_all(dir.join("provider-4").join(PROVIDER_ENV)).expect("dir as file");
        let err = resolve(&dir).expect_err("all malformed");
        assert_eq!(
            err.to_string(),
            "4 connected models could not be identified"
        );
        assert_eq!(not_connected(Err(err)).malformed, 4);

        let _held = serving(&dir, "provider-5", "myna-parakeet");
        assert_eq!(
            resolve(&dir).expect("malformed never fatal").socket,
            dir.join("provider-5/myna.sock")
        );
    }

    #[test]
    fn unix_socket_outside_the_share_is_rejected() {
        let dir = tmpdir();
        std::fs::create_dir_all(dir.join("elsewhere")).expect("subdir");
        let _outside = UnixListener::bind(dir.join("elsewhere/myna.sock")).expect("bind");
        share(
            &dir,
            "provider",
            "SNAP_NAME=a\nUNIX_SOCKET=../elsewhere/myna.sock\n",
        );
        let absolute = dir.join("elsewhere/myna.sock");
        share(
            &dir,
            "provider-2",
            &format!("SNAP_NAME=b\nUNIX_SOCKET={}\n", absolute.display()),
        );
        assert_eq!(
            not_connected(resolve(&dir)),
            Unusable {
                malformed: 2,
                ..Unusable::default()
            }
        );
    }

    #[test]
    fn socket_in_a_subdirectory_of_the_share_resolves() {
        let dir = tmpdir();
        let sub = share(
            &dir,
            "provider",
            "SNAP_NAME=a\nUNIX_SOCKET=./run/myna.sock\n",
        );
        std::fs::create_dir_all(sub.join("run")).expect("run");
        let _held = UnixListener::bind(sub.join("run/myna.sock")).expect("bind");
        assert_eq!(
            resolve(&dir).expect("resolved").socket,
            sub.join("./run/myna.sock")
        );
    }

    /// Two connected backends is an error, not a coin flip: which one answers
    /// would depend on connect order and would change under a reinstall.
    #[test]
    fn two_providers_are_ambiguous() {
        let dir = tmpdir();
        let _a = serving(&dir, "provider", "myna-parakeet");
        let _b = serving(&dir, "provider-2", "myna-whisper");
        let err = resolve(&dir).expect_err("ambiguous");
        assert_eq!(
            err.to_string(),
            "2 models are connected (myna-parakeet, myna-whisper); connect only one"
        );
        assert!(matches!(err, ResolveError::Ambiguous(names) if names.len() == 2));
    }

    /// Shares are read in name order, so messages do not reshuffle with the
    /// filesystem's directory order.
    #[test]
    fn shares_are_read_in_name_order() {
        let dir = tmpdir();
        let order = [
            "provider-3",
            "provider",
            "provider-10",
            "provider-2",
            "provider-4",
        ];
        let _held: Vec<_> = order
            .iter()
            .map(|name| serving(&dir, name, &format!("snap-{name}")))
            .collect();
        match resolve(&dir) {
            Err(ResolveError::Ambiguous(names)) => assert_eq!(
                names,
                [
                    "snap-provider",
                    "snap-provider-10",
                    "snap-provider-2",
                    "snap-provider-3",
                    "snap-provider-4"
                ]
            ),
            other => panic!("expected Ambiguous, got {other:?}"),
        }
    }

    #[test]
    fn no_backend_detail_says_no_model_is_connected() {
        let err = ResolveError::NotConnected(Unusable::default());
        assert_eq!(err.headline(), "Model not connected");
        assert_eq!(err.to_string(), "no model is connected");
    }

    /// One headline for any mix of unusable shares: a model whose server is
    /// down beats one that cannot serve, and the detail keeps every cause.
    #[test]
    fn unusable_shares_are_headlined_by_the_most_fixable_cause() {
        let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let cases = [
            (names(&["a"]), names(&[]), 0, "Model not compatible"),
            (names(&[]), names(&["b"]), 0, "Model not running"),
            (names(&[]), names(&[]), 1, "Model not compatible"),
            (names(&["a"]), names(&["b"]), 0, "Model not running"),
            (names(&["a"]), names(&[]), 2, "Model not compatible"),
            (names(&[]), names(&["b"]), 3, "Model not running"),
            (names(&["a"]), names(&["b"]), 1, "Model not running"),
        ];
        for (no_unix_socket, not_serving, malformed, headline) in cases {
            let err = ResolveError::NotConnected(Unusable {
                no_unix_socket: no_unix_socket.clone(),
                not_serving: not_serving.clone(),
                malformed,
                unmounted: 0,
            });
            assert_eq!(err.headline(), headline, "{err:?}");
            let detail = err.to_string();
            for name in no_unix_socket.iter().chain(&not_serving) {
                assert!(detail.contains(name.as_str()), "{detail}");
            }
            assert_eq!(detail.contains("identified"), malformed > 0, "{detail}");
        }
    }

    #[test]
    fn several_models_are_headlined_as_such() {
        let err = ResolveError::Ambiguous(vec!["a".into(), "b".into()]);
        assert_eq!(err.headline(), "Several models connected");
    }

    /// Diagnostics shows the detail: plain words, no packaging internals.
    #[test]
    fn details_name_no_snapd_internals() {
        let errors = [
            ResolveError::NotConnected(Unusable::default()),
            ResolveError::NotConnected(Unusable {
                no_unix_socket: vec!["a".into()],
                not_serving: vec!["b".into()],
                malformed: 1,
                unmounted: 1,
            }),
            ResolveError::NotConnected(Unusable {
                malformed: 2,
                ..Unusable::default()
            }),
            ResolveError::Ambiguous(vec!["a".into(), "b".into()]),
            ResolveError::ModelAbsent("a".into()),
        ];
        for err in errors {
            let detail = err.to_string();
            for banned in [
                "snap",
                "plug",
                "backend",
                "socket",
                "share",
                "provider",
                "namespace",
                "mount",
            ] {
                assert!(!detail.contains(banned), "{detail:?} has {banned:?}");
            }
        }
        let one = ResolveError::NotConnected(Unusable {
            malformed: 1,
            ..Unusable::default()
        });
        assert_eq!(one.to_string(), "a connected model could not be identified");
    }

    #[test]
    fn env_parsing() {
        let parsed = parse_env(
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
        assert_eq!(parse_env("NO_EQUALS\n"), None);
        assert_eq!(parse_env("=value\n"), None);
    }

    #[test]
    fn flags_name_at_most_one_backend() {
        let socket = || Some(PathBuf::from("/run/x.sock"));
        let dir = || Some(PathBuf::from("/var/snap/myna/x1/backend"));

        assert!(matches!(
            BackendSocket::from_flags(socket(), None),
            Ok(Some(BackendSocket::Fixed(path))) if path == Path::new("/run/x.sock")
        ));
        assert!(matches!(
            BackendSocket::from_flags(None, dir()),
            Ok(Some(BackendSocket::Search(path))) if path == Path::new("/var/snap/myna/x1/backend")
        ));
        assert!(matches!(BackendSocket::from_flags(None, None), Ok(None)));
        assert_eq!(
            BackendSocket::from_flags(socket(), dir()).unwrap_err(),
            "--socket and --backend-dir are alternatives (pick one)"
        );
    }

    #[test]
    fn fixed_socket_is_used_verbatim() {
        let fixed = BackendSocket::Fixed(PathBuf::from("/run/x.sock"));
        assert_eq!(
            fixed.resolve().expect("fixed"),
            Provider {
                socket: PathBuf::from("/run/x.sock"),
                snap_name: None,
            }
        );
        assert_eq!(fixed.describe(), "/run/x.sock");
        assert_eq!(
            BackendSocket::Search(PathBuf::from("/var/snap/myna/x1/backend")).describe(),
            "/var/snap/myna/x1/backend/*/provider.env"
        );
    }
}
