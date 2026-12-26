//! The runtimes behind [`crate::runtime::PackageRuntime`] and the composition
//! root's one way to get them.

use std::rc::Rc;
use std::sync::{Arc, OnceLock};

use crate::command::{CommandRunner, GioCommandRunner};
use crate::ports::{BackendRepository, RuntimeObserver};
use crate::runtime::{PackageRuntime, RuntimeKind};

pub mod client_settings;
pub mod native;
pub mod snap;

/// Myna's model as the settings hold it, which a discovery marks active
/// among several connected.
pub type PreferredModel = Box<dyn Fn() -> Option<String> + 'static>;

/// The environment variable that names the runtime: `snap` or `native`.
pub const RUNTIME_VAR: &str = "MYNA_RUNTIME";

static CHOSEN: OnceLock<RuntimeKind> = OnceLock::new();

/// The packaging `name` (`--runtime`, `MYNA_RUNTIME`) stands for.
pub fn parse_runtime(name: &str) -> Result<RuntimeKind, String> {
    match name {
        "snap" => Ok(RuntimeKind::Snap),
        "native" => Ok(RuntimeKind::Native),
        other => Err(format!("unknown runtime {other}: expected snap or native")),
    }
}

/// Fix the runtime for this process, before anything composes one. The first
/// choice stands.
pub fn choose(kind: RuntimeKind) {
    // The first choice stands; a later one is ignored.
    let _first = CHOSEN.set(kind);
}

/// Which runtime operates this machine's Myna: the one `--runtime` chose,
/// else `MYNA_RUNTIME`, else the packaging the running daemon advertises. A
/// daemon that says nothing or is not running reads as the snap where snapd
/// is on the machine, as `daemon_packaging` has it, and as native where it
/// is not. Asked once; every adapter then agrees.
pub fn selected() -> RuntimeKind {
    *CHOSEN.get_or_init(|| {
        let named = std::env::var(RUNTIME_VAR)
            .ok()
            .and_then(|name| parse_runtime(&name).ok());
        named.unwrap_or_else(advertised)
    })
}

fn advertised() -> RuntimeKind {
    let said = gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>)
        .ok()
        .and_then(|bus| crate::daemon_packaging::said_on(&bus));
    kind_of(said.as_deref(), snap::daemon::snapd_present())
}

/// The runtime for what the daemon said about itself and whether the
/// machine has snapd to fall back on.
fn kind_of(said: Option<&str>, snapd: bool) -> RuntimeKind {
    match said.and_then(myna_core::packaging::Packaging::from_wire) {
        Some(packaging) => packaging.kind,
        None if snapd => RuntimeKind::Snap,
        None => RuntimeKind::Native,
    }
}

/// Everything that is not the snap is operated as files and the daemon's own
/// bus: a Flatpak's providers are extensions the user installs with
/// `flatpak`, so Settings reads them as it reads any directory of providers.
fn is_native() -> bool {
    selected() != RuntimeKind::Snap
}

/// The runtime that operates this machine's Myna.
pub fn runtime() -> Rc<dyn PackageRuntime> {
    if is_native() {
        let store = client_settings::GioClientSettings::open().ok();
        let mut runtime = native::NativeRuntime::from_env();
        if let Some(store) = store {
            let store = store.gio().clone();
            runtime = runtime.with_default_model(Rc::new(move |provider| {
                myna_settings::graphs::set_speech_model_in(&store, provider)
            }));
        }
        return Rc::new(runtime);
    }
    let runner: Arc<dyn CommandRunner> = Arc::new(GioCommandRunner);
    Rc::new(snap::system_configurator::SnapRuntime::new(runner))
}

/// What is installed and connected, read-only, for the surfaces that show it.
pub fn observer() -> Arc<dyn RuntimeObserver> {
    if is_native() {
        return Arc::new(native::repository::NativeObserver::new(
            native::repository::Sources::from_env(),
        ));
    }
    Arc::new(snap::snapd_client::UnixSocketSnapdClient::new())
}

/// The backends the runtime knows and what each reports.
pub fn repository(preferred: Option<PreferredModel>) -> Rc<dyn BackendRepository> {
    if is_native() {
        return native::repository::repository(native::repository::Sources::from_env(), preferred);
    }
    let runner: Arc<dyn CommandRunner> = Arc::new(GioCommandRunner);
    let snapd = Arc::new(snap::snapd_client::UnixSocketSnapdClient::new());
    let repository = snap::backend::SnapBackendRepository::new(runner, snapd);
    match preferred {
        Some(preferred) => Rc::new(repository.preferring(preferred)),
        None => Rc::new(repository),
    }
}

/// The settings store Settings shares with the daemon it configures: the
/// daemon's own keyfile when it is native, the snap's private one otherwise.
pub fn keyfile_path() -> Option<std::path::PathBuf> {
    if is_native() {
        myna_core::store::keyfile_path()
    } else {
        snap::store::keyfile_path()
    }
}

/// The dictation record beside that store.
pub fn history_path() -> Option<std::path::PathBuf> {
    keyfile_path().map(|keyfile| myna_core::store::history_beside(&keyfile))
}

/// Bytes of memory the services of `provider` use now, where it can be told.
pub fn provider_memory(provider: &str) -> Option<u64> {
    (!is_native())
        .then(|| snap::usage::memory_in_use(provider))
        .flatten()
}

/// Bytes the files of `provider` take on disk, where it can be told.
pub fn provider_disk(provider: &str) -> Option<u64> {
    (!is_native())
        .then(|| snap::usage::disk_in_use(provider))
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_daemon_that_says_nothing_is_the_snap_only_where_snapd_is() {
        assert_eq!(kind_of(None, true), RuntimeKind::Snap);
        assert_eq!(kind_of(None, false), RuntimeKind::Native);
        assert_eq!(
            kind_of(Some("{\"kind\":\"nix\"}"), false),
            RuntimeKind::Native
        );
    }

    #[test]
    fn what_the_daemon_says_wins_over_what_is_installed() {
        assert_eq!(
            kind_of(Some(r#"{"kind":"native"}"#), true),
            RuntimeKind::Native
        );
        let snap = myna_core::packaging::Packaging {
            kind: RuntimeKind::Snap,
            ..Default::default()
        };
        assert_eq!(kind_of(Some(&snap.to_wire()), false), RuntimeKind::Snap);
    }
}
