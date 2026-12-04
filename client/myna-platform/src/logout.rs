//! Logging out: asking the desktop's session manager to end the session, so
//! what only takes effect at the next login can start.

use async_trait::async_trait;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct LogoutError(pub String);

/// The desktop's own way out.
#[async_trait(?Send)]
pub trait Logout {
    /// Ask the session manager to log the user out, as its own menu entry
    /// does: it confirms with the user, and applications may refuse. Returns
    /// once the request is made, not when the session ends.
    async fn log_out(&self) -> Result<(), LogoutError>;
}
