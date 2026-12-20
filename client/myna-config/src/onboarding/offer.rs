use myna_core::speech_models::ModelFamily;

use crate::downloads::{DownloadSize, Downloads};

/// A model to install and what that downloads. Its snap's install hook picks
/// an engine and fetches that engine's model, so a plain install is a
/// working backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelOffer {
    pub family: ModelFamily,
    /// None until the store has said.
    pub size: Option<DownloadSize>,
    /// A component to install with the snap, which its hook then uses
    /// instead of fetching its own.
    pub component: Option<&'static str>,
}

impl ModelOffer {
    pub fn snap(&self) -> &'static str {
        self.family.snap_name()
    }

    /// `snap install`'s target, also accepted by the snapd adapter.
    pub fn install_target(&self) -> String {
        match self.component {
            Some(component) => format!("{}+{component}", self.snap()),
            None => self.snap().to_owned(),
        }
    }
}

/// Whether the catalog has Settings install `component` with `snap`.
pub(crate) fn is_model_component(snap: &str, component: &str) -> bool {
    ModelFamily::from_snap_name(snap).is_some_and(|family| {
        let mut named = family.component_for_language.values();
        named.any(|named| *named == component)
    })
}

/// `family` for someone who speaks `language`. An unknown or automatic one
/// may be any, so it takes the component for those not named.
pub fn family_offer(
    family: ModelFamily,
    downloads: &Downloads,
    language: Option<&str>,
) -> ModelOffer {
    let language = language.and_then(|language| myna_core::language::user_language(&[language]));
    let component = family.component_for(language.as_deref());
    ModelOffer {
        family,
        size: downloads.model(family, component),
        component,
    }
}

/// The family recommended for `preferred` languages, most preferred first.
pub fn model_offer<S: AsRef<str>>(preferred: &[S], downloads: &Downloads) -> ModelOffer {
    let language = myna_core::language::user_language(preferred);
    family_offer(
        myna_core::language::recommend(preferred),
        downloads,
        language.as_deref(),
    )
}

/// The spoken language to set once `offer` is installed: the user's first
/// language, when the family decodes in a set language and covers it.
pub fn spoken_language<S: AsRef<str>>(offer: &ModelOffer, preferred: &[S]) -> Option<String> {
    let family = offer.family;
    let language = myna_core::language::user_language(preferred)?;
    (family.takes_spoken_language && family.languages().contains(&language.as_str()))
        .then_some(language)
}

/// Set `language` as the spoken language unless the user chose one; whether
/// it was set.
pub fn seed_spoken_language(
    settings: &dyn crate::ports::ClientSettings,
    language: &str,
) -> Result<bool, crate::ports::ClientSettingsError> {
    use myna_settings::settings::KEY_LANGUAGE;
    if settings.has_user_value(KEY_LANGUAGE)? {
        return Ok(false);
    }
    settings.set(
        KEY_LANGUAGE,
        crate::domain::ClientSettingValue::Text(language.to_owned()),
    )?;
    Ok(true)
}
