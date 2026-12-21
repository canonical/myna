//! The runtimes behind [`crate::runtime::PackageRuntime`] and the composition
//! root's one way to get them.

use std::rc::Rc;
use std::sync::Arc;

use crate::command::{CommandRunner, GioCommandRunner};
use crate::ports::{BackendRepository, RuntimeObserver};
use crate::runtime::PackageRuntime;

pub mod client_settings;
pub mod native;
pub mod snap;

/// Myna's model as the settings hold it, which a discovery marks active
/// among several connected.
pub type PreferredModel = Box<dyn Fn() -> Option<String> + 'static>;

/// The runtime that operates this machine's Myna.
pub fn runtime() -> Rc<dyn PackageRuntime> {
    // A tree build can pose as a package-managed install to show how
    // Settings reads one.
    #[cfg(debug_assertions)]
    if std::env::var("MYNA_CONFIG_RUNTIME").is_ok_and(|runtime| runtime == "native") {
        return Rc::new(native::NativeRuntime::default());
    }
    let runner: Arc<dyn CommandRunner> = Arc::new(GioCommandRunner);
    Rc::new(snap::system_configurator::SnapRuntime::new(runner))
}

/// What is installed and connected, read-only, for the surfaces that show it.
pub fn observer() -> Arc<dyn RuntimeObserver> {
    Arc::new(snap::snapd_client::UnixSocketSnapdClient::new())
}

/// The backends the runtime knows and what each reports.
pub fn repository(preferred: Option<PreferredModel>) -> Rc<dyn BackendRepository> {
    let runner: Arc<dyn CommandRunner> = Arc::new(GioCommandRunner);
    let snapd = Arc::new(snap::snapd_client::UnixSocketSnapdClient::new());
    let repository = snap::backend::SnapBackendRepository::new(runner, snapd);
    match preferred {
        Some(preferred) => Rc::new(repository.preferring(preferred)),
        None => Rc::new(repository),
    }
}

/// Bytes of memory the services of `provider` use now, where it can be told.
pub fn provider_memory(provider: &str) -> Option<u64> {
    snap::usage::memory_in_use(provider)
}

/// Bytes the files of `provider` take on disk, where it can be told.
pub fn provider_disk(provider: &str) -> Option<u64> {
    snap::usage::disk_in_use(provider)
}
