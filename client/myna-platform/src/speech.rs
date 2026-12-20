//! Speech: reading text aloud.
//!
//! A [`Speaker`] queues text for a speech service and returns once it accepted
//! it, not when the voice has finished. Which words to show the user for a
//! failure stays with the caller.

use async_trait::async_trait;

/// Why text was not queued for speaking.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SpeakError {
    /// Myna has no voices at all: no voice provider is installed, or Myna is
    /// not connected to it.
    #[error("no voice provider is connected")]
    NoVoiceProvider,
    /// No installed voice reads the text's language.
    #[error("no installed voice reads this language")]
    NoVoice,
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
    /// Queue `text` to be read in `language` (a bare code such as `en`), by
    /// the `voice` the user chose when it reads that language, else by one
    /// that does. Blank text queues nothing and succeeds. Text arrives
    /// intact whatever it holds: line breaks and lines that begin with a dot
    /// included.
    async fn speak(
        &self,
        text: &str,
        language: Option<&str>,
        voice: Option<&str>,
    ) -> Result<(), SpeakError>;

    /// [`speak`](Self::speak) at `speed` times the voice's own pace, when the
    /// service can: one that cannot reads at its own pace.
    async fn speak_at(
        &self,
        text: &str,
        language: Option<&str>,
        voice: Option<&str>,
        speed: f32,
    ) -> Result<(), SpeakError> {
        let _ = speed;
        self.speak(text, language, voice).await
    }

    /// Stop reading, what plays and what waits: the user is about to talk,
    /// and the microphone would hear it.
    fn hush(&self) {}

    /// How many accepted texts have not finished playing. A caller that
    /// must not fall behind holds its text back until this is none.
    fn backlog(&self) -> usize {
        0
    }
}
