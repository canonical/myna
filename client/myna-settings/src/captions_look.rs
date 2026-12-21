//! How the live captions look: font, background opacity and tint.
//!
//! Each part is `None` until the user sets it, and a look with nothing set
//! is the look the captions had before there were settings. The daemon is
//! the only reader of the store, so it carries the look to the shell
//! extension and the caption window as the `CaptionsLook` property, in
//! [`Look::to_wire`].

use crate::settings::Store;

pub const KEY_FONT: &str = "captions-font";
pub const KEY_OPACITY: &str = "captions-opacity";
pub const KEY_TINT: &str = "captions-tint";
/// Whether the box fades out some seconds after its source pauses. Not part
/// of how the captions look, but it travels with the look.
pub const KEY_FADE: &str = "captions-fade-on-pause";

/// What the shell's overlay and the caption window look like with nothing set.
pub const SHELL_TINT: Rgb = Rgb(0x2f, 0x2f, 0x2f);
pub const SHELL_OPACITY: u8 = 100;
pub const WINDOW_TINT: Rgb = Rgb(0, 0, 0);
pub const WINDOW_OPACITY: u8 = 55;
pub const DEFAULT_FONT: &str = "Ubuntu Sans Medium 26";

/// How far the guess may sit from the words towards the box: with white
/// words on the shell's tint, the grey the overlay always had.
const GUESS_MIX: f64 = 0.4;
/// The least contrast the guess keeps against the box.
const GUESS_CONTRAST: f64 = 3.0;

/// The words' colour moved towards the box as far as it stays readable.
fn guess(ink: Rgb, bg: Rgb) -> Rgb {
    (0..=8)
        .rev()
        .map(|step| ink.mix(bg, GUESS_MIX * f64::from(step) / 8.0))
        .find(|c| c.contrast(bg) >= GUESS_CONTRAST)
        .unwrap_or(ink)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub const WHITE: Rgb = Rgb(255, 255, 255);
    pub const BLACK: Rgb = Rgb(0, 0, 0);
    /// The dark words on a light box: not pure black, which glares.
    pub const DARK_INK: Rgb = Rgb(0x14, 0x14, 0x14);

    /// `#rrggbb`, any case.
    pub fn parse(text: &str) -> Option<Self> {
        let hex = text.strip_prefix('#')?;
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let part = |i: usize| {
            hex.get(i..i + 2)
                .and_then(|s| u8::from_str_radix(s, 16).ok())
        };
        Some(Self(part(0)?, part(2)?, part(4)?))
    }

    pub fn hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }

    /// WCAG relative luminance, 0 (black) to 1 (white).
    pub fn luminance(self) -> f64 {
        let linear = |v: u8| {
            let v = f64::from(v) / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(self.0) + 0.7152 * linear(self.1) + 0.0722 * linear(self.2)
    }

    /// WCAG contrast ratio, 1 (none) to 21.
    pub fn contrast(self, other: Rgb) -> f64 {
        let (a, b) = (self.luminance(), other.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// `self` moved `t` of the way to `other`.
    #[must_use]
    pub fn mix(self, other: Rgb, t: f64) -> Rgb {
        let part = |a: u8, b: u8| {
            #[expect(
                clippy::as_conversions,
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "interpolated channel in 0.0..=255.0 rounds to u8"
            )]
            let value = (f64::from(a) + (f64::from(b) - f64::from(a)) * t).round() as u8;
            value
        };
        Self(
            part(self.0, other.0),
            part(self.1, other.1),
            part(self.2, other.2),
        )
    }
}

/// The colours of the words on a tinted box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub ink: Rgb,
    /// The recogniser's guess, tellable from `ink` and still readable.
    pub tentative: Rgb,
    /// Behind the words, so they read over any picture at low opacity.
    pub shadow: Rgb,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Look {
    /// A Pango font description.
    pub font: Option<String>,
    /// Percent.
    pub opacity: Option<u8>,
    pub tint: Option<Rgb>,
    /// Whether the box fades when its source pauses; fading when unset.
    pub fade: Option<bool>,
}

impl Look {
    /// What the user stored; a store without the keys reads as nothing set.
    pub fn from_store(store: &Store) -> Self {
        Self {
            font: store
                .stored_text(KEY_FONT)
                .map(|f| f.trim().to_owned())
                .filter(|f| !f.is_empty()),
            opacity: store
                .stored_int(KEY_OPACITY)
                .map(|p| u8::try_from(p.clamp(0, 100)).unwrap_or(0)),
            tint: store.stored_text(KEY_TINT).as_deref().and_then(Rgb::parse),
            fade: store.stored_flag(KEY_FADE),
        }
    }

    /// Whether the box fades when its source pauses.
    pub fn fades(&self) -> bool {
        self.fade.unwrap_or(true)
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// The colours of the words, `None` while neither tint nor opacity is
    /// set. `fallback` is the tint of the surface that draws it.
    pub fn palette(&self, fallback: Rgb) -> Option<Palette> {
        if self.tint.is_none() && self.opacity.is_none() {
            return None;
        }
        let bg = self.tint.unwrap_or(fallback);
        let ink = if Rgb::WHITE.contrast(bg) >= Rgb::DARK_INK.contrast(bg) {
            Rgb::WHITE
        } else {
            Rgb::DARK_INK
        };
        Some(Palette {
            ink,
            tentative: guess(ink, bg),
            shadow: if ink == Rgb::WHITE {
                Rgb::BLACK
            } else {
                Rgb::WHITE
            },
        })
    }

    /// The property's JSON: the set parts, and for the shell, which cannot
    /// compute them, the colours of the words.
    pub fn to_wire(&self) -> String {
        serde_json::Value::Object(self.to_wire_map()).to_string()
    }

    /// [`to_wire`](Self::to_wire) as an object, for a carrier to add to.
    pub fn to_wire_map(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut wire = serde_json::Map::new();
        if let Some(font) = &self.font {
            wire.insert("font".into(), font.clone().into());
        }
        if let Some(percent) = self.opacity {
            wire.insert("opacity".into(), (f64::from(percent) / 100.0).into());
        }
        if let Some(tint) = self.tint {
            wire.insert("tint".into(), tint.hex().into());
        }
        if let Some(fade) = self.fade {
            wire.insert("fade".into(), fade.into());
        }
        if let Some(p) = self.palette(SHELL_TINT) {
            wire.insert("ink".into(), p.ink.hex().into());
            wire.insert("tentative".into(), p.tentative.hex().into());
            wire.insert("shadow".into(), p.shadow.hex().into());
        }
        wire
    }

    /// The look a property carries; nothing set for anything unreadable.
    pub fn from_wire(json: &str) -> Self {
        let wire: serde_json::Value = serde_json::from_str(json).ok().unwrap_or_default();
        Self {
            font: wire
                .get("font")
                .and_then(serde_json::Value::as_str)
                .map(|f| f.trim().to_owned())
                .filter(|f| !f.is_empty()),
            opacity: wire
                .get("opacity")
                .and_then(serde_json::Value::as_f64)
                .map(|o| {
                    #[expect(
                        clippy::as_conversions,
                        clippy::cast_possible_truncation,
                        clippy::cast_sign_loss,
                        reason = "opacity percentage clamped to 0.0..=100.0 fits in u8"
                    )]
                    let value = (o * 100.0).round().clamp(0.0, 100.0) as u8;
                    value
                }),
            tint: wire
                .get("tint")
                .and_then(serde_json::Value::as_str)
                .and_then(Rgb::parse),
            fade: wire.get("fade").and_then(serde_json::Value::as_bool),
        }
    }
}

/// The words on the caption window's controls. The daemon says them in
/// the user's language, as the window and the shell extension translate
/// nothing themselves; these English ones stand in for a daemon too old to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Labels {
    /// The button that switches the setup off for good, and its tooltip.
    pub turn_off: String,
    pub turn_off_tip: String,
    /// The close button's tooltip: it only hides the box.
    pub hide_tip: String,
    /// Said in the box after Turn Off, before it goes.
    pub off_notice: String,
}

impl Default for Labels {
    fn default() -> Self {
        Self {
            turn_off: "Turn Off".into(),
            turn_off_tip: "Turn these captions off, also in Myna Settings".into(),
            hide_tip: "Hide until the next sound".into(),
            off_notice: "Captions are off. Turn them on again in Myna Settings.".into(),
        }
    }
}

impl Labels {
    /// The `labels` object of the `CaptionsLook` property.
    pub fn to_wire(&self) -> serde_json::Value {
        serde_json::json!({
            "turn_off": self.turn_off,
            "turn_off_tip": self.turn_off_tip,
            "hide_tip": self.hide_tip,
            "off_notice": self.off_notice,
        })
    }

    /// The labels a property carries; the English ones for any it lacks.
    pub fn from_wire(json: &str) -> Self {
        let wire: serde_json::Value = serde_json::from_str(json).ok().unwrap_or_default();
        let said = |key: &str, then: String| {
            wire.get("labels")
                .and_then(|l| l.get(key))
                .and_then(serde_json::Value::as_str)
                .filter(|t| !t.is_empty())
                .map_or(then, str::to_owned)
        };
        let english = Self::default();
        Self {
            turn_off: said("turn_off", english.turn_off),
            turn_off_tip: said("turn_off_tip", english.turn_off_tip),
            hide_tip: said("hide_tip", english.hide_tip),
            off_notice: said("off_notice", english.off_notice),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tint(hex: &str) -> Look {
        Look {
            tint: Rgb::parse(hex),
            ..Look::default()
        }
    }

    #[test]
    fn labels_travel_with_the_look_and_fall_back_to_english() {
        let said = Labels {
            turn_off: "Apagar".into(),
            ..Labels::default()
        };
        let mut wire = Look::default().to_wire_map();
        wire.insert("labels".into(), said.to_wire());
        let wire = serde_json::Value::Object(wire).to_string();
        assert_eq!(Labels::from_wire(&wire), said);
        assert_eq!(Labels::from_wire("{}"), Labels::default());
        assert_eq!(Labels::from_wire("nonsense"), Labels::default());
        assert_eq!(Look::from_wire(&wire), Look::default());
    }

    #[test]
    fn colours_round_trip_as_hex_and_refuse_anything_else() {
        assert_eq!(Rgb::parse("#2F2f2f"), Some(SHELL_TINT));
        assert_eq!(SHELL_TINT.hex(), "#2f2f2f");
        for bad in [
            "", "2f2f2f", "#2f2f2", "#2f2f2f0", "#gggggg", "red", "#+12345",
        ] {
            assert_eq!(Rgb::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn contrast_follows_wcag() {
        assert!((Rgb::WHITE.contrast(Rgb::BLACK) - 21.0).abs() < 1e-9);
        assert!((Rgb::WHITE.contrast(Rgb::WHITE) - 1.0).abs() < 1e-9);
        assert_eq!(Rgb::BLACK.mix(Rgb::WHITE, 0.5), Rgb(128, 128, 128));
    }

    #[test]
    fn nothing_set_is_the_look_before_settings_existed() {
        let look = Look::default();
        assert!(look.is_default());
        assert_eq!(look.palette(SHELL_TINT), None);
        assert_eq!(look.to_wire(), "{}");
        assert!(!tint("#ffffff").is_default());
    }

    #[test]
    fn words_turn_dark_on_a_light_tint_and_light_on_a_dark_one() {
        let on = |hex| tint(hex).palette(SHELL_TINT).unwrap();
        assert_eq!(on("#ffffff").ink, Rgb::DARK_INK);
        assert_eq!(on("#fff3b0").ink, Rgb::DARK_INK);
        assert_eq!(on("#000000").ink, Rgb::WHITE);
        assert_eq!(on("#1b3a6b").ink, Rgb::WHITE);
        assert_eq!(on("#ffffff").shadow, Rgb::WHITE);
        assert_eq!(on("#000000").shadow, Rgb::BLACK);
    }

    #[test]
    fn every_tint_reads_and_the_guess_stays_tellable_from_the_settled_words() {
        for r in (0..=255).step_by(51) {
            for g in (0..=255).step_by(51) {
                for b in (0..=255).step_by(51) {
                    let bg = Rgb(r, g, b);
                    let p = tint(&bg.hex()).palette(SHELL_TINT).unwrap();
                    assert!(
                        p.ink.contrast(bg) >= 4.0,
                        "{} words on {}",
                        p.ink.hex(),
                        bg.hex()
                    );
                    assert!(
                        p.tentative.contrast(bg) >= 3.0,
                        "{} guess on {}",
                        p.tentative.hex(),
                        bg.hex()
                    );
                    assert!(
                        p.ink.contrast(p.tentative) >= 1.1,
                        "{} guess against {} on {}",
                        p.tentative.hex(),
                        p.ink.hex(),
                        bg.hex()
                    );
                }
            }
        }
    }

    #[test]
    fn the_default_tint_gives_the_guess_the_overlay_always_had() {
        let p = Look {
            opacity: Some(80),
            ..Look::default()
        }
        .palette(SHELL_TINT)
        .unwrap();
        assert_eq!(p.ink, Rgb::WHITE);
        let old = Rgb::parse("#a9a9a9").unwrap();
        assert!(p.tentative.contrast(old) < 1.05, "{}", p.tentative.hex());
    }

    #[test]
    fn the_wire_carries_what_is_set_and_the_colours_the_shell_needs() {
        let look = Look {
            font: Some("Serif Italic 30".into()),
            opacity: Some(30),
            tint: Rgb::parse("#ffffff"),
            fade: Some(false),
        };
        let json: serde_json::Value = serde_json::from_str(&look.to_wire()).unwrap();
        assert_eq!(json["font"], "Serif Italic 30");
        assert_eq!(json["opacity"], 0.3);
        assert_eq!(json["tint"], "#ffffff");
        assert_eq!(json["fade"], false);
        assert_eq!(json["ink"], "#141414");
        assert_eq!(json["shadow"], "#ffffff");
        assert!(json["tentative"].is_string());
        assert_eq!(Look::from_wire(&look.to_wire()), look);

        let font_only = Look {
            font: Some("Serif 12".into()),
            ..Look::default()
        };
        let json: serde_json::Value = serde_json::from_str(&font_only.to_wire()).unwrap();
        assert_eq!(json, serde_json::json!({"font": "Serif 12"}));
    }

    #[test]
    fn an_unreadable_wire_is_nothing_set_and_bad_parts_are_dropped() {
        for bad in ["", "{", "[]", "3", "null"] {
            assert_eq!(Look::from_wire(bad), Look::default(), "{bad}");
        }
        let look = Look::from_wire(r##"{"font":3,"opacity":"x","tint":"#12"}"##);
        assert_eq!(look, Look::default());
        let look = Look::from_wire(r#"{"opacity":7,"fade":"no"}"#);
        assert_eq!(look.opacity, Some(100));
        assert_eq!(look.fade, None);
        assert!(look.fades());
        assert!(!Look::from_wire(r#"{"fade":false}"#).fades());
    }

    #[test]
    fn luminance_runs_from_black_to_white_through_the_dark_linear_part() {
        assert!(Rgb(0, 0, 0).luminance().abs() < 1e-9);
        assert!((Rgb(255, 255, 255).luminance() - 1.0).abs() < 1e-9);
        assert!((Rgb(10, 10, 10).luminance() - 0.003_035).abs() < 1e-5);
        assert!((Rgb(128, 128, 128).luminance() - 0.2159).abs() < 1e-3);
    }
}
