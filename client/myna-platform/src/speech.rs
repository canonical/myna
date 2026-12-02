//! Speech: reading text aloud through the desktop's speech service.
//!
//! A [`Speaker`] queues text for the service and returns once it accepted
//! it, not when the voice has finished. Which words to show the user for a
//! failure stays with the caller.

use async_trait::async_trait;

/// Why text was not queued for speaking.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SpeakError {
    /// The speech service cannot be reached: absent, not running, or not
    /// permitted to this process.
    #[error("the speech service is unavailable: {0}")]
    Unavailable(String),
    /// The service answered but did not take the text.
    #[error("the speech service refused the text: {0}")]
    Refused(String),
}

#[async_trait]
pub trait Speaker: Send + Sync {
    /// Queue `text` to be read in the voice for `language` (a bare code such
    /// as `en`), or the service's default voice when none is given. Blank
    /// text queues nothing and succeeds. Text arrives intact whatever it
    /// holds: line breaks and lines that begin with a dot included.
    async fn speak(&self, text: &str, language: Option<&str>) -> Result<(), SpeakError>;
}
