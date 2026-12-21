//! The voices Settings offers to install, GTK-free, and what a setup that
//! reads aloud lacks when no installed voice reads its language.
//!
//! Voices come from the `myna-piper` provider, one component per voice. The
//! daemon only sees a voice provider Myna is connected to, so whether one is
//! installed at all is the runtime's to say (`text_install::standings`).

use crate::text_install::Standing;

/// The voice provider Settings installs.
pub const SNAP: &str = "myna-piper";

/// A voice of [`SNAP`] that can be installed.
#[derive(Debug, PartialEq, Eq)]
pub struct Offer {
    /// Its component.
    pub component: &'static str,
    /// The id the provider serves it under.
    pub id: &'static str,
    /// The language it reads, as a tag such as `en-US`.
    pub language: &'static str,
    pub name: &'static str,
}

impl Offer {
    /// Whether it reads `language`, a bare code such as `en`.
    pub fn reads(&self, language: &str) -> bool {
        let own = self.language.split(['-', '_']).next().unwrap_or_default();
        own.eq_ignore_ascii_case(language)
    }
}

/// The components of the voice provider, in the order
/// a language's first is offered.
pub const OFFERS: [Offer; 8] = [
    Offer {
        component: "voice-en-us-ljspeech",
        id: "en_US-ljspeech-medium",
        language: "en-US",
        name: "LJ Speech",
    },
    Offer {
        component: "voice-en-us-norman",
        id: "en_US-norman-medium",
        language: "en-US",
        name: "Norman",
    },
    Offer {
        component: "voice-es-es-davefx",
        id: "es_ES-davefx-medium",
        language: "es-ES",
        name: "Davefx",
    },
    Offer {
        component: "voice-de-de-thorsten",
        id: "de_DE-thorsten-medium",
        language: "de-DE",
        name: "Thorsten",
    },
    Offer {
        component: "voice-fr-fr-siwis",
        id: "fr_FR-siwis-medium",
        language: "fr-FR",
        name: "Siwis",
    },
    Offer {
        component: "voice-it-it-paola",
        id: "it_IT-paola-medium",
        language: "it-IT",
        name: "Paola",
    },
    Offer {
        component: "voice-pt-br-cadu",
        id: "pt_BR-cadu-medium",
        language: "pt-BR",
        name: "Cadu",
    },
    Offer {
        component: "voice-ru-ru-denis",
        id: "ru_RU-denis-medium",
        language: "ru-RU",
        name: "Denis",
    },
];

/// The voice to install for `language`; with none known, the first.
pub fn offer_for(language: Option<&str>) -> Option<&'static Offer> {
    OFFERS
        .iter()
        .find(|offer| language.is_none_or(|l| offer.reads(l)))
}

/// Why a setup has no voice for its language, and so what its Voice row
/// offers.
#[derive(Debug, PartialEq, Eq)]
pub enum Missing {
    /// No voice provider is installed: install it with `offer`, when there is
    /// a voice for the language.
    NoSnap(Option<&'static Offer>),
    /// The voice provider is installed but Myna is not connected to it: connect
    /// it.
    NotConnected,
    /// Myna is connected to the voice provider, which has no voice for the
    /// language: install `offer`, when there is one.
    NoVoice(Option<&'static Offer>),
}

/// What is missing for `language`, given where [`SNAP`] stands.
pub fn missing(standing: Standing, language: Option<&str>) -> Missing {
    let offer = offer_for(language);
    match (standing.installed, standing.connected) {
        (false, _) => Missing::NoSnap(offer),
        (true, false) => Missing::NotConnected,
        (true, true) => Missing::NoVoice(offer),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn standing(installed: bool, connected: bool) -> Standing {
        Standing {
            installed,
            connected,
            network: false,
        }
    }

    #[test]
    fn without_the_provider_the_voice_for_the_language_is_offered_with_it() {
        let lacking = missing(standing(false, false), Some("es"));
        assert_eq!(lacking, Missing::NoSnap(Some(&OFFERS[2])));
        assert_eq!(
            missing(standing(false, false), Some("ja")),
            Missing::NoSnap(None),
            "no voice reads Japanese"
        );
        assert_eq!(
            missing(standing(false, false), None),
            Missing::NoSnap(Some(&OFFERS[0]))
        );
    }

    #[test]
    fn an_installed_provider_myna_is_not_connected_to_is_connected_first() {
        let lacking = missing(standing(true, false), Some("en"));
        assert_eq!(lacking, Missing::NotConnected);
    }

    #[test]
    fn a_connected_provider_lacking_the_language_offers_its_voice() {
        let lacking = missing(standing(true, true), Some("en"));
        assert_eq!(lacking, Missing::NoVoice(Some(&OFFERS[0])));
        let lacking = missing(standing(true, true), Some("ja"));
        assert_eq!(lacking, Missing::NoVoice(None));
    }

    #[test]
    fn every_interpreter_language_has_an_installable_voice() {
        for (language, id) in [
            ("fr", "fr_FR-siwis-medium"),
            ("de", "de_DE-thorsten-medium"),
            ("it", "it_IT-paola-medium"),
            ("pt", "pt_BR-cadu-medium"),
            ("ru", "ru_RU-denis-medium"),
        ] {
            let offer = offer_for(Some(language)).unwrap_or_else(|| panic!("{language}"));
            assert_eq!(offer.id, id);
        }
        assert_eq!(
            offer_for(Some("ja")),
            None,
            "no licensed voice reads Japanese"
        );
    }
}
