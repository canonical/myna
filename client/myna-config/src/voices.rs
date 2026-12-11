//! The voices Settings offers to install, GTK-free, and what a setup that
//! reads aloud lacks when no installed voice reads its language.
//!
//! Voices come from the `myna-piper` snap, one component per voice. The
//! daemon only sees a voice snap Myna is connected to, so whether one is
//! installed at all is snapd's to say (`text_install::standings`).

use crate::text_install::Standing;

/// The voice snap Settings installs.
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

/// The components `piper-snap/snap/snapcraft.yaml` declares, in the order
/// a language's first is offered.
pub const OFFERS: [Offer; 3] = [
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
    /// No voice snap is installed: install it with `offer`, when there is
    /// a voice for the language.
    NoSnap(Option<&'static Offer>),
    /// The voice snap is installed but Myna is not connected to it: connect
    /// it.
    NotConnected,
    /// Myna is connected to the voice snap, which has no voice for the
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
    fn without_the_snap_the_voice_for_the_language_is_offered_with_it() {
        let lacking = missing(standing(false, false), Some("es"));
        assert_eq!(lacking, Missing::NoSnap(Some(&OFFERS[2])));
        assert_eq!(
            missing(standing(false, false), Some("fr")),
            Missing::NoSnap(None),
            "no voice reads French"
        );
        assert_eq!(
            missing(standing(false, false), None),
            Missing::NoSnap(Some(&OFFERS[0]))
        );
    }

    #[test]
    fn an_installed_snap_myna_is_not_connected_to_is_connected_first() {
        let lacking = missing(standing(true, false), Some("en"));
        assert_eq!(lacking, Missing::NotConnected);
    }

    #[test]
    fn a_connected_snap_lacking_the_language_offers_its_voice() {
        let lacking = missing(standing(true, true), Some("en"));
        assert_eq!(lacking, Missing::NoVoice(Some(&OFFERS[0])));
        let lacking = missing(standing(true, true), Some("de"));
        assert_eq!(lacking, Missing::NoVoice(None));
    }

    /// The offers are the snap's components, so an install never names one
    /// the store does not have. The deb's cut-down source has no snap
    /// directories; there is nothing to compare there.
    #[test]
    fn every_offer_is_a_component_of_the_voice_snap() {
        let manifest = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../piper-snap/snap/snapcraft.yaml"
        );
        let Ok(manifest) = std::fs::read_to_string(manifest) else {
            return;
        };
        let declared: Vec<&str> = manifest
            .lines()
            .skip_while(|line| *line != "components:")
            .skip(1)
            .take_while(|line| line.is_empty() || line.starts_with(' '))
            .filter_map(|line| line.strip_prefix("  voice-")?.strip_suffix(':'))
            .collect();
        let offered: Vec<&str> = OFFERS
            .iter()
            .map(|o| o.component.strip_prefix("voice-").unwrap())
            .collect();
        assert_eq!(declared, offered);
        for offer in &OFFERS {
            let mention = format!("Piper voice {}", offer.id);
            assert!(manifest.contains(&mention), "{mention}");
        }
    }
}
