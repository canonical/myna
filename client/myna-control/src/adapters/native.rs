//! The runtime of a Myna the system's own package manager installed and
//! configured: Settings reads it and changes nothing.

use async_trait::async_trait;

use crate::active_backend::SwitchPlan;
use crate::backend_apply::ApplyPreview;
use crate::command::CancellationToken;
use crate::domain::CommandResult;
use crate::ports::{SystemConfiguratorError, SystemConfiguratorFailure};
use crate::runtime::{PackageRuntime, RuntimeCapabilities, RuntimeKind, SetUpPlan};
use crate::snap_changes::ChangeInProgress;

#[derive(Clone, Copy, Debug, Default)]
pub struct NativeRuntime;

fn refused(operation: &str) -> SystemConfiguratorFailure {
    SystemConfiguratorFailure::new(Vec::new(), SystemConfiguratorError::unsupported(operation))
}

#[async_trait(?Send)]
impl PackageRuntime for NativeRuntime {
    fn kind(&self) -> RuntimeKind {
        RuntimeKind::Native
    }

    fn capabilities(&self) -> RuntimeCapabilities {
        RuntimeCapabilities::READ_ONLY
    }

    async fn switch_connection(
        &self,
        _plan: &SwitchPlan,
        _cancellation: CancellationToken,
    ) -> Result<Vec<CommandResult>, SystemConfiguratorFailure> {
        Err(refused("switch connection"))
    }

    async fn restart_daemon(
        &self,
        _cancellation: CancellationToken,
    ) -> Result<(), SystemConfiguratorError> {
        Err(SystemConfiguratorError::unsupported("restart"))
    }

    async fn configure_backend(
        &self,
        _preview: &ApplyPreview,
        _cancellation: CancellationToken,
    ) -> Result<Vec<CommandResult>, SystemConfiguratorFailure> {
        Err(refused("configure backend"))
    }

    async fn set_up(
        &self,
        _plan: &SetUpPlan,
        _cancellation: CancellationToken,
    ) -> Result<(), SystemConfiguratorError> {
        Err(SystemConfiguratorError::unsupported("set up"))
    }

    async fn install_provider(
        &self,
        provider: &str,
        _cancellation: CancellationToken,
    ) -> Result<Option<String>, SystemConfiguratorError> {
        Err(SystemConfiguratorError::unsupported(provider))
    }

    async fn activity(
        &self,
        activity: &str,
        _cancellation: CancellationToken,
    ) -> Result<ChangeInProgress, String> {
        Err(format!("{activity}: not supported here"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gio::glib::MainContext;

    fn block_on<T>(future: impl Future<Output = T>) -> T {
        MainContext::new().block_on(future)
    }

    #[test]
    fn a_native_runtime_offers_nothing_and_refuses_what_is_asked() {
        let runtime = NativeRuntime;
        assert_eq!(runtime.kind(), RuntimeKind::Native);
        assert_eq!(runtime.capabilities(), RuntimeCapabilities::READ_ONLY);
        assert_eq!(
            block_on(runtime.prerequisites(CancellationToken::new())).unwrap(),
            []
        );
        assert!(
            block_on(runtime.install_provider("myna-parakeet", CancellationToken::new())).is_err()
        );
        assert!(block_on(runtime.restart_daemon(CancellationToken::new())).is_err());
    }
}
