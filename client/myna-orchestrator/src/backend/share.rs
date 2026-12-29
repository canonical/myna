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

use std::fmt;
use std::io;
use std::os::unix::fs::FileTypeExt;
use std::path::{Component, Path, PathBuf};

use myna_core::provider_env::{
    self, FILE as PROVIDER_ENV, ROLE_DIARIZATION, ROLE_SPEECH, ROLE_TEXT, ROLE_VOICE,
};

use super::adapters::snap;
use crate::i18n::tr;

/// The `provider.env` key a provider declares its role in.
const ROLE_KEY: &str = "ROLE";

/// The runtime-directory leaf Myna's providers publish under.
const PROVIDERS_LEAF: &str = "myna/providers";

/// The system-wide directory searched after the user's.
const SYSTEM_DIR: &str = "/run/myna/providers";

/// Where providers are searched for, and whether a directory that is empty
/// and not a mount point counts as a share connected after start. That
/// last check exists for snapd's content shares; it is off unless asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderDirs {
    dirs: Vec<PathBuf>,
    watch_mounts: bool,
    picks_first: bool,
}

impl ProviderDirs {
    pub fn new(dirs: Vec<PathBuf>) -> Self {
        Self {
            dirs,
            watch_mounts: false,
            picks_first: false,
        }
    }

    /// The directories to search: those named by flag, else `MYNA_PROVIDER_DIRS`
    /// (colon-separated), else the user's runtime directory and the system's.
    pub fn discover(flags: Vec<PathBuf>) -> Self {
        Self::discover_from(
            flags,
            std::env::var("MYNA_PROVIDER_DIRS").ok().as_deref(),
            std::env::var("XDG_RUNTIME_DIR").ok().as_deref(),
            std::env::var("FLATPAK_ID").ok().as_deref(),
        )
    }

    fn discover_from(
        flags: Vec<PathBuf>,
        env: Option<&str>,
        runtime: Option<&str>,
        flatpak_id: Option<&str>,
    ) -> Self {
        let sandboxed = flatpak_id.is_some_and(|id| !id.is_empty());
        Self::search(flags, env, runtime, flatpak_id).picking_first(sandboxed)
    }

    fn search(
        flags: Vec<PathBuf>,
        env: Option<&str>,
        runtime: Option<&str>,
        flatpak_id: Option<&str>,
    ) -> Self {
        if !flags.is_empty() {
            return Self::new(flags);
        }
        let from_env: Vec<PathBuf> = env
            .into_iter()
            .flat_map(|list| list.split(':'))
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
            .collect();
        if !from_env.is_empty() {
            return Self::new(from_env);
        }
        let runtime = runtime.filter(|dir| !dir.is_empty()).map(Path::new);
        // In a Flatpak the daemon's providers publish in the app's own runtime
        // directory, which every instance of the app shares: Settings and the
        // CLI find what the daemon started.
        let sandbox = runtime
            .zip(flatpak_id.filter(|id| !id.is_empty()))
            .map(|(dir, id)| dir.join("app").join(id).join("providers"));
        let user = runtime.map(|dir| dir.join(PROVIDERS_LEAF));
        Self::new(
            sandbox
                .into_iter()
                .chain(user)
                .chain([PathBuf::from(SYSTEM_DIR)])
                .collect(),
        )
    }

    /// Notice shares connected after this process started (snapd).
    #[must_use]
    pub fn watching_mounts(mut self, watch: bool) -> Self {
        self.watch_mounts = watch;
        self
    }

    /// With several speech models serving and none asked for, take the first
    /// in name order instead of failing. A packaging with no connect step (a
    /// Flatpak starts every engine its user installed) has no other way to
    /// choose; a setup that names a model still gets that one.
    #[must_use]
    pub fn picking_first(mut self, picks: bool) -> Self {
        self.picks_first = picks;
        self
    }

    pub fn dirs(&self) -> &[PathBuf] {
        &self.dirs
    }

    pub fn watch_mounts(&self) -> bool {
        self.watch_mounts
    }

    pub fn picks_first(&self) -> bool {
        self.picks_first
    }
}

impl From<PathBuf> for ProviderDirs {
    fn from(dir: PathBuf) -> Self {
        Self::new(vec![dir])
    }
}

fn is_speech_role(role: Option<&str>) -> bool {
    matches!(role, None | Some(ROLE_SPEECH))
}

/// A backend socket, and the snap providing it when a share named one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provider {
    pub socket: PathBuf,
    pub id: Option<String>,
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
        }
    }
}

impl std::error::Error for ResolveError {}

/// Find the one backend socket under `dir`, reading `dir/<entry>/provider.env`
/// for every subdirectory in name order. Missing `dir` reads as "not
/// connected": before the first `snap connect` there is no mount point at all.
pub fn resolve(dirs: &ProviderDirs) -> Result<Provider, ResolveError> {
    resolve_with(dirs, None, is_mount_point)
}

/// [`resolve`], or with `wanted` the speech model snap a graph names: that
/// one, among however many are connected, and never another in its place.
pub fn resolve_for(dirs: &ProviderDirs, wanted: Option<&str>) -> Result<Provider, ResolveError> {
    resolve_with(dirs, wanted, is_mount_point)
}

/// [`resolve_for`], asking `mounted` whether an empty share is a mount point.
fn resolve_with(
    dirs: &ProviderDirs,
    wanted: Option<&str>,
    mounted: impl Fn(&Path) -> bool,
) -> Result<Provider, ResolveError> {
    let (serving, unusable) = serving(dirs, mounted);
    let found: Vec<Provider> = serving
        .into_iter()
        .filter_map(|(provider, role)| is_speech_role(role.as_deref()).then_some(provider))
        .collect();
    if let Some(wanted) = wanted {
        return found
            .into_iter()
            .find(|p| p.id.as_deref() == Some(wanted))
            .ok_or_else(|| {
                if unusable.unmounted > 0 {
                    ResolveError::NotConnected(unusable)
                } else {
                    ResolveError::Absent(wanted.to_owned())
                }
            });
    }
    let mut iter = found.into_iter();
    match (iter.next(), iter.next()) {
        (None, _) => Err(ResolveError::NotConnected(unusable)),
        (Some(only), None) => Ok(only),
        (Some(first), Some(_)) if dirs.picks_first() => Ok(first),
        (Some(first), Some(second)) => Err(ResolveError::Ambiguous(
            [first, second]
                .into_iter()
                .chain(iter)
                .filter_map(|p| p.id)
                .collect(),
        )),
    }
}

/// The text model providers under `dir`: the shares whose `provider.env`
/// declares `ROLE=text`. They share the speech snaps' plug, so the
/// speech lookup passes over them.
pub fn text_providers(dirs: &ProviderDirs) -> Vec<Provider> {
    providers_of(dirs, ROLE_TEXT)
}

/// The voice providers under `dir` (`ROLE=voice`), on the same plug.
pub fn voice_providers(dirs: &ProviderDirs) -> Vec<Provider> {
    providers_of(dirs, ROLE_VOICE)
}

/// The diarization providers under `dirs` (`ROLE=diarization`).
pub fn diarization_providers(dirs: &ProviderDirs) -> Vec<Provider> {
    providers_of(dirs, ROLE_DIARIZATION)
}

fn providers_of(dirs: &ProviderDirs, wanted: &str) -> Vec<Provider> {
    serving(dirs, is_mount_point)
        .0
        .into_iter()
        .filter_map(|(provider, role)| (role.as_deref() == Some(wanted)).then_some(provider))
        .collect()
}

/// Every speech backend connected under `dir`, whichever the daemon runs a
/// setup on: the shares that declare no other role.
pub fn speech_providers(dirs: &ProviderDirs) -> Vec<Provider> {
    serving(dirs, is_mount_point)
        .0
        .into_iter()
        .filter_map(|(provider, role)| is_speech_role(role.as_deref()).then_some(provider))
        .collect()
}

/// A provider with a live socket, and the role it declares.
type Serving = (Provider, Option<String>);

/// Every share under `dir` with a live socket, and the role its
/// `provider.env` declares; a share with none is a speech provider.
fn serving(dirs: &ProviderDirs, mounted: impl Fn(&Path) -> bool) -> (Vec<Serving>, Unusable) {
    // A directory absent before the first provider starts (or snap connect),
    // or a broken mount (EIO, ENOTCONN), has no shares: nothing to dictate
    // through.
    let mut shares: Vec<PathBuf> = dirs
        .dirs()
        .iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flat_map(|entries| entries.flatten().map(|entry| entry.path()))
        .collect();
    shares.retain(|path| path.is_dir());
    shares.sort();

    let mut found = Vec::new();
    let mut unusable = Unusable::default();
    for share in shares {
        let text = match std::fs::read_to_string(share.join(PROVIDER_ENV)) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // Opt-in (snapd): it removes the mount point on disconnect, so
                // an empty one outside this process's mounts is a connection
                // it missed. Mounted and empty is a backend yet to start.
                if dirs.watch_mounts() && is_empty_dir(&share) && !mounted(&share) {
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
        let Some(env) = provider_env::parse(&text) else {
            malformed(&mut unusable, &share, "not KEY=value lines");
            continue;
        };
        let id = env.get("PROVIDER_ID").filter(|id| !id.is_empty());
        let Some(provider_id) = id.or_else(|| snap::legacy_id(&env)).cloned() else {
            malformed(&mut unusable, &share, "no PROVIDER_ID");
            continue;
        };
        let Some(relative) = env.get("UNIX_SOCKET").filter(|s| !s.is_empty()) else {
            myna_core::info_log!(
                "backend",
                "{provider_id}: {PROVIDER_ENV} has no UNIX_SOCKET"
            );
            unusable.no_unix_socket.push(provider_id);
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
                id: Some(provider_id),
            };
            let role = env.get(ROLE_KEY);
            found.push((provider, role.cloned()));
        } else {
            myna_core::info_log!(
                "backend",
                "{provider_id}: no socket at {}",
                socket.display()
            );
            unusable.not_serving.push(provider_id);
        }
    }
    (found, unusable)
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
        if let Some(byte) = octal {
            out.push(byte);
            i += 4;
        } else {
            out.push(current);
            i += 1;
        }
    }
    PathBuf::from(std::ffi::OsString::from_vec(out))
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
    Search(ProviderDirs),
}

impl BackendSocket {
    /// The backend a `--socket <path>` / `--backend-dir <dir>` pair names, or
    /// `None` when neither was given.
    pub fn from_flags(
        socket: Option<PathBuf>,
        dirs: Option<ProviderDirs>,
    ) -> Result<Option<Self>, String> {
        match (socket, dirs) {
            (Some(_), Some(_)) => {
                Err("--socket and --provider-dir are alternatives (pick one)".into())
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
                id: None,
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
                id: None,
            }],
            Self::Search(dir) => speech_providers(dir),
        }
    }

    /// What to show the user when nothing is wired up yet.
    pub fn describe(&self) -> String {
        match self {
            Self::Fixed(path) => path.display().to_string(),
            Self::Search(dirs) => dirs
                .dirs()
                .iter()
                .map(|dir| format!("{}/*/{PROVIDER_ENV}", dir.display()))
                .collect::<Vec<_>>()
                .join(", "),
        }
    }

    /// Why this backend may be unreachable from this process, when its
    /// packaging says.
    pub fn unreachable_hint(&self) -> Option<&'static str> {
        snap::unreachable_hint(&self.describe(), |name| std::env::var_os(name).is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    /// The tests' directories are single and watched, as a snap's is.
    fn watched(dir: &Path) -> ProviderDirs {
        ProviderDirs::from(dir.to_path_buf()).watching_mounts(true)
    }

    fn resolve_with(
        dir: &Path,
        wanted: Option<&str>,
        mounted: impl Fn(&Path) -> bool,
    ) -> Result<Provider, ResolveError> {
        super::resolve_with(&watched(dir), wanted, mounted)
    }

    fn resolve(dir: &Path) -> Result<Provider, ResolveError> {
        super::resolve(&watched(dir))
    }

    fn text_providers(dir: &Path) -> Vec<Provider> {
        super::text_providers(&watched(dir))
    }

    fn voice_providers(dir: &Path) -> Vec<Provider> {
        super::voice_providers(&watched(dir))
    }

    fn speech_providers(dir: &Path) -> Vec<Provider> {
        super::speech_providers(&watched(dir))
    }

    /// Sockets bind here, so the path must fit `SUN_LEN`: under the runtime
    /// directory, never a long `TMPDIR`.
    fn tmpdir() -> PathBuf {
        let root = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|dir| dir.is_dir())
            .or_else(|| Some(PathBuf::from("/dev/shm")).filter(|dir| dir.is_dir()))
            .unwrap_or_else(std::env::temp_dir);
        let base = root.join(format!(
            "mbt-{}-{:?}",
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
        assert_eq!(picked.id.as_deref(), Some("myna-whisper"));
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
            &format!("{}ROLE=text\n", env("myna-text")),
        );
        let _text = UnixListener::bind(text.join("myna.sock")).expect("bind");
        let voice = share(
            &dir,
            "provider-3",
            &format!("{}ROLE=voice\n", env("myna-piper")),
        );
        let _voice = UnixListener::bind(voice.join("myna.sock")).expect("bind");
        let speech = resolve_with(&dir, None, |_| true).expect("one speech backend");
        assert_eq!(speech.id.as_deref(), Some("myna-parakeet"));
        let voices = voice_providers(&dir);
        assert_eq!(voices.len(), 1);
        assert_eq!(voices[0].id.as_deref(), Some("myna-piper"));
        let speeches = speech_providers(&dir);
        assert_eq!(speeches.len(), 1);
        assert_eq!(speeches[0].id.as_deref(), Some("myna-parakeet"));
        let texts = text_providers(&dir);
        assert_eq!(texts.len(), 1);
        assert_eq!(texts[0].id.as_deref(), Some("myna-text"));
    }

    /// The fixed socket is the one provider, and no snap is known for it.
    #[test]
    fn a_fixed_socket_is_the_only_provider_and_names_no_snap() {
        let socket = PathBuf::from("/run/chosen/myna.sock");
        let providers = BackendSocket::Fixed(socket.clone()).providers();
        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].socket, socket);
        assert_eq!(providers[0].id, None);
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
                id: Some("myna-parakeet".into()),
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
        let table = "36 35 98:0 /mnt1 /mnt/with\\040space rw,noatime master:1 - ext3 /dev/root rw\n\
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
            resolve(&dir).expect("resolved").id.as_deref(),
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

    /// A Flatpak has no connect step to choose with: with two engines
    /// installed it dictates with the first by name, and a setup that names
    /// the other still gets the other.
    #[test]
    fn a_sandbox_with_two_providers_takes_the_first() {
        let path = tmpdir();
        let _a = serving(&path, "provider", "myna-parakeet");
        let _b = serving(&path, "provider-2", "myna-whisper");
        let dir = ProviderDirs::from(path).picking_first(true);
        assert_eq!(
            super::resolve(&dir).expect("the first").id.as_deref(),
            Some("myna-parakeet")
        );
        let asked = resolve_for(&dir, Some("myna-whisper")).expect("the one asked for");
        assert_eq!(asked.id.as_deref(), Some("myna-whisper"));
    }

    /// The shipped Exec: the daemon discovers from the published directory it
    /// was handed as a flag, inside a Flatpak, with both engines serving.
    #[test]
    fn the_shipped_launch_dictates_with_the_first_engine() {
        let path = tmpdir();
        let _a = serving(&path, "provider", "myna-parakeet");
        let _b = serving(&path, "provider-2", "myna-whisper");
        let dirs = ProviderDirs::discover_from(
            vec![path],
            None,
            Some("/run/user/1000"),
            Some("com.canonical.Myna"),
        )
        .watching_mounts(false);
        assert_eq!(
            super::resolve(&dirs).expect("the first").id.as_deref(),
            Some("myna-parakeet")
        );
    }

    #[test]
    fn a_flatpak_picks_first_and_the_rest_do_not() {
        let id =
            |flatpak_id| ProviderDirs::discover_from(Vec::new(), None, Some("/rt"), flatpak_id);
        assert!(id(Some("com.x.App")).picks_first());
        assert!(!id(None).picks_first());
        let flagged = ProviderDirs::discover_from(
            vec![PathBuf::from("/d")],
            None,
            Some("/rt"),
            Some("com.x.App"),
        );
        assert!(
            flagged.picks_first(),
            "a flag names where, not how to choose"
        );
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
        let names = |n: &[&str]| n.iter().map(ToString::to_string).collect::<Vec<_>>();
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
    fn flags_name_at_most_one_backend() {
        let socket = || Some(PathBuf::from("/run/x.sock"));
        let dir = || {
            Some(ProviderDirs::from(PathBuf::from(
                "/var/snap/myna/x1/backend",
            )))
        };

        assert!(matches!(
            BackendSocket::from_flags(socket(), None),
            Ok(Some(BackendSocket::Fixed(path))) if path == Path::new("/run/x.sock")
        ));
        assert!(matches!(
            BackendSocket::from_flags(None, dir()),
            Ok(Some(BackendSocket::Search(found))) if found.dirs() == [PathBuf::from("/var/snap/myna/x1/backend")]
        ));
        assert!(matches!(BackendSocket::from_flags(None, None), Ok(None)));
        assert_eq!(
            BackendSocket::from_flags(socket(), dir()).unwrap_err(),
            "--socket and --provider-dir are alternatives (pick one)"
        );
    }

    #[test]
    fn fixed_socket_is_used_verbatim() {
        let fixed = BackendSocket::Fixed(PathBuf::from("/run/x.sock"));
        assert_eq!(
            fixed.resolve().expect("fixed"),
            Provider {
                socket: PathBuf::from("/run/x.sock"),
                id: None,
            }
        );
        assert_eq!(fixed.describe(), "/run/x.sock");
        assert_eq!(
            BackendSocket::Search(PathBuf::from("/var/snap/myna/x1/backend").into()).describe(),
            "/var/snap/myna/x1/backend/*/provider.env"
        );
    }

    /// Each role's provider, written as its server writes it (the neutral
    /// descriptor), is found by the reader for that role and no other.
    #[test]
    fn neutral_descriptors_of_all_four_roles_are_read_back() {
        use myna_core::provider_env::{
            Descriptor, ROLE_DIARIZATION, ROLE_SPEECH, ROLE_TEXT, ROLE_VOICE,
        };
        let dir = tmpdir();
        let mut sockets = Vec::new();
        for (role, id) in [
            (ROLE_SPEECH, "s"),
            (ROLE_TEXT, "t"),
            (ROLE_VOICE, "v"),
            (ROLE_DIARIZATION, "d"),
        ] {
            let socket = dir.join(id).join(format!("{id}.sock"));
            Descriptor {
                id,
                role,
                socket: "",
                protocol: None,
                extra: &[],
            }
            .write_beside(&socket)
            .expect("write");
            sockets.push(UnixListener::bind(&socket).expect("bind"));
        }
        let dirs = ProviderDirs::from(dir.clone());
        let ids = |found: Vec<Provider>| -> Vec<Option<String>> {
            found.into_iter().map(|p| p.id).collect()
        };
        assert_eq!(ids(super::speech_providers(&dirs)), [Some("s".to_owned())]);
        assert_eq!(ids(super::text_providers(&dirs)), [Some("t".to_owned())]);
        assert_eq!(ids(super::voice_providers(&dirs)), [Some("v".to_owned())]);
        assert_eq!(ids(diarization_providers(&dirs)), [Some("d".to_owned())]);
        assert_eq!(
            super::resolve(&dirs).expect("one speech").id.as_deref(),
            Some("s")
        );
    }

    /// A share an earlier release's snap wrote: `SNAP_NAME` names it, and no
    /// role means speech.
    #[test]
    fn a_legacy_snap_descriptor_is_a_speech_provider_named_by_snap_name() {
        let dir = tmpdir();
        let _held = serving(&dir, "provider", "myna-parakeet");
        let found = super::speech_providers(&ProviderDirs::from(dir));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id.as_deref(), Some("myna-parakeet"));
    }

    #[test]
    fn provider_id_wins_over_snap_name() {
        let dir = tmpdir();
        let sub = share(
            &dir,
            "p",
            "PROVIDER_ID=neutral\nSNAP_NAME=legacy\nUNIX_SOCKET=myna.sock\n",
        );
        let _held = UnixListener::bind(sub.join("myna.sock")).expect("bind");
        let found = super::speech_providers(&ProviderDirs::from(dir));
        assert_eq!(found[0].id.as_deref(), Some("neutral"));
    }

    #[test]
    fn the_traversal_check_covers_a_neutral_descriptor() {
        let dir = tmpdir();
        share(
            &dir,
            "p",
            "PROVIDER_ID=a\nUNIX_SOCKET=../elsewhere/myna.sock\n",
        );
        let unusable = not_connected(super::resolve(&ProviderDirs::from(dir)));
        assert_eq!(unusable.malformed, 1);
    }

    /// Without the opt-in, an empty directory is a provider yet to start,
    /// never a share this process cannot see.
    #[test]
    fn an_empty_share_is_never_unmounted_unless_mounts_are_watched() {
        let dir = tmpdir();
        std::fs::create_dir_all(dir.join("provider")).expect("empty share");
        let off = ProviderDirs::from(dir.clone());
        let unusable = not_connected(super::resolve_with(&off, None, |_| false));
        assert_eq!(unusable.unmounted, 0);
        let on = off.watching_mounts(true);
        let unusable = not_connected(super::resolve_with(&on, None, |_| false));
        assert_eq!(unusable.unmounted, 1);
    }

    #[test]
    fn providers_are_found_across_every_directory() {
        let (a, b) = (tmpdir().join("a"), tmpdir().join("b"));
        let _x = serving(&a, "provider", "myna-parakeet");
        let _y = serving(&b, "provider", "myna-whisper");
        let dirs = ProviderDirs::new(vec![a, b]);
        let found = super::speech_providers(&dirs);
        assert_eq!(found.len(), 2);
        assert!(matches!(
            super::resolve(&dirs),
            Err(ResolveError::Ambiguous(_))
        ));
        let named = resolve_for(&dirs, Some("myna-whisper")).expect("named");
        assert_eq!(named.id.as_deref(), Some("myna-whisper"));
    }

    #[test]
    fn directories_come_from_flags_then_the_environment_then_the_xdg_defaults() {
        let flag = vec![PathBuf::from("/f")];
        let discover = |flags, env, runtime| ProviderDirs::discover_from(flags, env, runtime, None);
        assert_eq!(
            discover(flag.clone(), Some("/e1:/e2"), Some("/rt")).dirs(),
            flag
        );
        assert_eq!(
            discover(Vec::new(), Some("/e1::/e2"), Some("/rt")).dirs(),
            [PathBuf::from("/e1"), PathBuf::from("/e2")]
        );
        assert_eq!(
            discover(Vec::new(), None, Some("/rt")).dirs(),
            [
                PathBuf::from("/rt/myna/providers"),
                PathBuf::from("/run/myna/providers")
            ]
        );
        assert_eq!(
            discover(Vec::new(), Some(""), None).dirs(),
            [PathBuf::from("/run/myna/providers")]
        );
        assert!(!discover(Vec::new(), None, None).watch_mounts());
    }

    #[test]
    fn a_flatpak_searches_the_apps_own_runtime_directory_first() {
        let dirs = ProviderDirs::discover_from(Vec::new(), None, Some("/rt"), Some("com.x.App"));
        assert_eq!(
            dirs.dirs(),
            [
                PathBuf::from("/rt/app/com.x.App/providers"),
                PathBuf::from("/rt/myna/providers"),
                PathBuf::from("/run/myna/providers")
            ]
        );
        let outside = ProviderDirs::discover_from(Vec::new(), None, Some("/rt"), None);
        assert_eq!(outside.dirs().len(), 2);
    }
}
