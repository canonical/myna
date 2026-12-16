//! Shared tuning constants and curves for the wave ribbon shader.

use crate::ribbon::StrandRole;

/// The amber palette used when a recoverable notice tints the ribbon.
pub const AMBER_MAIN: &str = "#F5A623";
pub const AMBER_HIGHLIGHT: &str = "#FFE0A6";

/// Paint's own per-role thickness — referenced by [`compute_safe_scale`] so
/// the overflow guard stays honest if the body's billow is ever retuned.
pub const VOICE_THICKNESS_FRACTION: f64 = 0.85;
/// The un-clamped verticalScale factor.
pub const BASE_CENTRELINE_FRACTION: f64 = 0.82;
/// `body_thickness`'s ceiling (activity = 1).
pub const MAX_BODY_BILLOW: f64 = 1.0 + 0.12 + 0.32;
/// The wisp thickness (scales with `safe_scale`; not part of its budget).
pub const WISP_THICKNESS_FRACTION: f64 = 0.5;

/// Per-role body thickness, as a fraction of the canvas height.
pub fn role_thickness_fraction(role: StrandRole) -> f64 {
    match role {
        StrandRole::Voice => VOICE_THICKNESS_FRACTION,
        StrandRole::Secondary => 0.4,
        StrandRole::Base => 0.32,
    }
}

/// Per-role extra alpha multiplier (the base strand reads as soft haze).
pub fn role_alpha_scale(role: StrandRole) -> f64 {
    match role {
        StrandRole::Voice | StrandRole::Secondary => 1.0,
        StrandRole::Base => 0.5,
    }
}

/// A gradient stop's tone, indexing the resolved palette rather than naming
/// a colour, so the amber-tint and accent-coloured paths reuse the identical
/// stop positions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GradientTone {
    Shadow,
    Main,
    Highlight,
}

/// One stop of a left→right gradient: position, tone, alpha.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GradientStop {
    pub pos: f64,
    pub tone: GradientTone,
    pub alpha: f64,
}

/// The left→right ribbon gradient: shifts tone (shadow → main → highlight →
/// main → shadow) while fading alpha in/out at the ends.
pub const RIBBON_GRADIENT_STOPS: [GradientStop; 7] = [
    GradientStop {
        pos: 0.0,
        tone: GradientTone::Shadow,
        alpha: 0.0,
    },
    GradientStop {
        pos: 0.08,
        tone: GradientTone::Shadow,
        alpha: 0.45,
    },
    GradientStop {
        pos: 0.32,
        tone: GradientTone::Main,
        alpha: 0.9,
    },
    GradientStop {
        pos: 0.52,
        tone: GradientTone::Highlight,
        alpha: 0.95,
    },
    GradientStop {
        pos: 0.72,
        tone: GradientTone::Main,
        alpha: 0.85,
    },
    GradientStop {
        pos: 0.92,
        tone: GradientTone::Shadow,
        alpha: 0.35,
    },
    GradientStop {
        pos: 1.0,
        tone: GradientTone::Shadow,
        alpha: 0.0,
    },
];

/// One pass of a glow/feather stack: progressively wider, fainter strokes;
/// the shader evaluates the same table as that many summed Gaussians.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GaussianPass {
    pub scale: f64,
    pub alpha_scale: f64,
}

/// The glow passes (a fake bloom — the stack these approximate).
pub const GLOW_PASSES: [GaussianPass; 3] = [
    GaussianPass {
        scale: 4.6,
        alpha_scale: 0.10,
    },
    GaussianPass {
        scale: 2.8,
        alpha_scale: 0.17,
    },
    GaussianPass {
        scale: 1.6,
        alpha_scale: 0.24,
    },
];

/// The body-edge feathering passes (same idea, applied to each edge curve).
pub const FEATHER_PASSES: [GaussianPass; 2] = [
    GaussianPass {
        scale: 2.2,
        alpha_scale: 0.12,
    },
    GaussianPass {
        scale: 1.3,
        alpha_scale: 0.18,
    },
];

/// One wisp tendril curling off the voice strand.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WispTendril {
    pub seed: f64,
    pub alpha: f64,
    pub time_offset_ms: f64,
    pub mix: f64,
    pub from_shadow: bool,
}

/// The two wisp tendrils.
pub const WISP_TENDRILS: [WispTendril; 2] = [
    WispTendril {
        seed: 0.7,
        alpha: 0.5,
        time_offset_ms: 0.0,
        mix: 0.4,
        from_shadow: false,
    },
    WispTendril {
        seed: 1.9,
        alpha: 0.35,
        time_offset_ms: 240.0,
        mix: 0.5,
        from_shadow: true,
    },
];

/// The wisp's own left→right alpha gradient (fades in and out along x).
pub const WISP_GRADIENT_STOPS: [GradientStop; 4] = [
    GradientStop {
        pos: 0.0,
        tone: GradientTone::Main,
        alpha: 0.0,
    },
    GradientStop {
        pos: 0.25,
        tone: GradientTone::Main,
        alpha: 0.5,
    },
    GradientStop {
        pos: 0.55,
        tone: GradientTone::Main,
        alpha: 0.32,
    },
    GradientStop {
        pos: 1.0,
        tone: GradientTone::Main,
        alpha: 0.0,
    },
];

/// The wisp tendril's curl magnitude, drift wave and stroke width.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wisp {
    pub curl_min: f64,
    pub curl_activity: f64,
    pub tail_floor: f64,
    pub freq_base: f64,
    pub freq_seed: f64,
    pub speed_base: f64,
    pub speed_seed: f64,
    pub phase_seed: f64,
    pub alpha_min: f64,
    pub alpha_activity: f64,
    pub line_width_fraction: f64,
}

pub const WISP: Wisp = Wisp {
    curl_min: 0.12,
    curl_activity: 1.5,
    tail_floor: 0.25,
    freq_base: 4.4,
    freq_seed: 1.3,
    speed_base: 0.0017,
    speed_seed: 0.0004,
    phase_seed: 2.1,
    alpha_min: 0.12,
    alpha_activity: 0.88,
    line_width_fraction: 0.16,
};

/// `body_thickness`'s billow shape, and the drift wave that produces it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Billow {
    pub min_amount: f64,
    pub activity_amount: f64,
    pub freq: f64,
    pub speed: f64,
    pub phase: f64,
    pub taper_floor: f64,
}

pub const BILLOW: Billow = Billow {
    min_amount: 0.12,
    activity_amount: 0.32,
    freq: 2.3,
    speed: 0.0009,
    phase: 0.6,
    taper_floor: 0.32,
};

/// `edge_taper`'s raised-cosine in/out widths.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EdgeTaper {
    pub in_width: f64,
    pub out_width: f64,
}

pub const EDGE_TAPER: EdgeTaper = EdgeTaper {
    in_width: 0.16,
    out_width: 0.3,
};

/// `activity_ramp`'s smoothstep bounds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActivityRamp {
    pub lo: f64,
    pub hi: f64,
}

pub const ACTIVITY_RAMP: ActivityRamp = ActivityRamp { lo: 0.08, hi: 0.3 };

/// How much intentional overflow to allow beyond the guaranteed-no-clip
/// budget (`1` keeps the original guarantee; `> 1` relaxes it proportionally,
/// trading some of that guarantee for a bigger, more dramatic wave that may
/// occasionally graze or clip at extreme, sustained loudness). Capped at
/// `min(1, …)` in [`compute_safe_scale`] regardless.
pub const OVERFLOW_BOOST: f64 = 1.3;

/// The overflow guard (2026-07-31 cropping-bug fix, relaxed via
/// [`OVERFLOW_BOOST`]): derives the scale factor from the SAME ceilings the
/// body's billow actually reaches, so a retune cannot silently drift it out
/// of sync. Returns `1` (no shrink) once the boosted budget already covers
/// the worst case.
pub fn compute_safe_scale() -> f64 {
    let worst_case_extent_fraction =
        BASE_CENTRELINE_FRACTION + (VOICE_THICKNESS_FRACTION * MAX_BODY_BILLOW) / 2.0;
    (0.5 * OVERFLOW_BOOST / worst_case_extent_fraction).min(1.0)
}

pub(super) fn clamp01(x: f64) -> f64 {
    x.clamp(0.0, 1.0)
}

/// Smoothstep ramp in `[0,1]`: 0 at/below `lo`, 1 at/above `hi`, smooth in
/// between (no kink) — used to fade the glow/feather/wisp effects in as
/// activity rises, rather than a hard on/off that would visibly "pop".
pub fn activity_ramp(activity: f64) -> f64 {
    activity_ramp_bounds(activity, ACTIVITY_RAMP.lo, ACTIVITY_RAMP.hi)
}

pub fn activity_ramp_bounds(activity: f64, lo: f64, hi: f64) -> f64 {
    if activity <= lo {
        return 0.0;
    }
    if activity >= hi {
        return 1.0;
    }
    let t = (activity - lo) / (hi - lo);
    t * t * (3.0 - 2.0 * t)
}
