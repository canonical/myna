//! Colour parsing and palette resolution for the wave ribbon shader.

use crate::ribbon::{RibbonModel, RibbonTint, StrandRole};

use super::tuning::{AMBER_HIGHLIGHT, AMBER_MAIN, activity_ramp, clamp01};

/// An RGB colour as 0..=1 floats (the shader's uniform space).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgb {
    pub r: f64,
    pub g: f64,
    pub b: f64,
}

impl From<myna_platform::appearance::Rgb> for Rgb {
    fn from(c: myna_platform::appearance::Rgb) -> Self {
        Self {
            r: c.r,
            g: c.g,
            b: c.b,
        }
    }
}

/// Parse a `#rrggbb` hex string; anything else degrades to white (the GJS
/// `colorToRgbFloat` string path, kept so a bad palette string can never
/// panic the renderer).
pub fn hex_to_rgb(color: &str) -> Rgb {
    let t = color.trim();
    let hex = t.strip_prefix('#').unwrap_or(t);
    if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Rgb {
            r: 1.0,
            g: 1.0,
            b: 1.0,
        };
    }
    let n = u32::from_str_radix(hex, 16).unwrap_or(0x00ff_ffff);
    Rgb {
        r: f64::from((n >> 16) & 0xff) / 255.0,
        g: f64::from((n >> 8) & 0xff) / 255.0,
        b: f64::from(n & 0xff) / 255.0,
    }
}

fn mix_rgb(a: Rgb, b: Rgb, t: f64) -> Rgb {
    let t = clamp01(t);
    Rgb {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
    }
}

fn darken_rgb(c: Rgb, amount: f64) -> Rgb {
    let a = clamp01(amount);
    Rgb {
        r: c.r * (1.0 - a),
        g: c.g * (1.0 - a),
        b: c.b * (1.0 - a),
    }
}

/// The caller-resolved ribbon palette (from the accent module; hex strings
/// parse through [`hex_to_rgb`] so tests and the lab can pass literals).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RibbonPalette {
    pub main: Rgb,
    pub highlight: Rgb,
    pub darker_complement: Rgb,
    pub translucent_alpha: f64,
}

impl RibbonPalette {
    /// From `#rrggbb` hex strings (the GJS test/literal shape).
    pub fn from_hex(
        main: &str,
        highlight: &str,
        darker_complement: &str,
        translucent_alpha: f64,
    ) -> Self {
        Self {
            main: hex_to_rgb(main),
            highlight: hex_to_rgb(highlight),
            darker_complement: hex_to_rgb(darker_complement),
            translucent_alpha,
        }
    }
}

/// The palette + activity state the shader consumes, resolved from the model
/// (amber tint override included).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedPalette {
    pub main_rgb: Rgb,
    pub highlight_rgb: Rgb,
    pub shadow_rgb: Rgb,
    /// How much audio is coming through right now, derived from the voice
    /// strand's own amplitude (~0 at idle, ~1 at loud).
    pub activity: f64,
    /// A smoothed 0-1 ramp of `activity` used to fade the glow/feather/wisp
    /// embellishments in/out.
    pub effect_strength: f64,
}

/// Resolve the model + palette into the shader's colour/activity state: the
/// amber tint overrides main/highlight/complement during a recoverable
/// notice; the shadow tone is the complement blended 60% toward the main
/// colour and darkened, so it reads as a warm undertone rather than a bold
/// second hue.
pub fn resolve_ribbon_palette(model: &RibbonModel, palette: &RibbonPalette) -> ResolvedPalette {
    let amber = model.tint == Some(RibbonTint::Amber);
    let main_rgb = if amber {
        hex_to_rgb(AMBER_MAIN)
    } else {
        palette.main
    };
    let highlight_rgb = if amber {
        hex_to_rgb(AMBER_HIGHLIGHT)
    } else {
        palette.highlight
    };
    let complement_rgb = if amber {
        hex_to_rgb(AMBER_MAIN)
    } else {
        palette.darker_complement
    };
    let shadow_rgb = darken_rgb(mix_rgb(complement_rgb, main_rgb, 0.6), 0.45);

    let activity = model
        .strands
        .iter()
        .find(|s| s.role == StrandRole::Voice)
        .map(|voice| voice.points.iter().map(|p| p.y.abs()).fold(0.0, f64::max))
        .map_or(1.0, clamp01);
    ResolvedPalette {
        main_rgb,
        highlight_rgb,
        shadow_rgb,
        activity,
        effect_strength: activity_ramp(activity),
    }
}
