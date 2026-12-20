//! Which connected providers the daemon takes text models and voices from.

/// What a packaging trusts: an allowlist of provider ids per role, or any
/// provider found in the configured provider directories.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProviderTrust {
    text: Option<&'static [&'static str]>,
    voice: Option<&'static [&'static str]>,
}

impl ProviderTrust {
    /// Every provider in the provider directories.
    pub const DIRECTORY: Self = Self {
        text: None,
        voice: None,
    };

    /// Only the listed providers.
    pub const fn curated(text: &'static [&'static str], voice: &'static [&'static str]) -> Self {
        Self {
            text: Some(text),
            voice: Some(voice),
        }
    }

    pub fn trusts_text(&self, id: &str) -> bool {
        self.text.is_none_or(|ids| ids.contains(&id))
    }

    pub fn trusts_voice(&self, id: &str) -> bool {
        self.voice.is_none_or(|ids| ids.contains(&id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_directory_trusts_any_provider() {
        assert!(ProviderTrust::DIRECTORY.trusts_text("anything"));
        assert!(ProviderTrust::DIRECTORY.trusts_voice("anything"));
    }

    #[test]
    fn a_curated_policy_trusts_its_role_only() {
        let trust = ProviderTrust::curated(&["t"], &["v"]);
        assert!(trust.trusts_text("t") && !trust.trusts_text("v"));
        assert!(trust.trusts_voice("v") && !trust.trusts_voice("t"));
    }
}
