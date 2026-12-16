//! shader — GENERATES the wave ribbon's GLSL fragment shader from the shared
//! tuning constants (feature 004, 2026-08-21 GPU rasterization pass; R23:
//! the Cairo painter itself is deliberately NOT ported, GPU-only rendering).
//!
//! # Why a generator rather than a .glsl file
//!
//! The tuning tables (gradient stops, glow/feather pass tables, the billow
//! and taper shapes, the per-role thicknesses) are exactly where two
//! hand-maintained copies would silently drift apart — the same class of bug
//! [`compute_safe_scale`] was written to close. So this module reads the
//! constants from the one place they are defined and bakes them into the
//! shader source as `#define`s and unrolled expressions. There is no build
//! step: [`glsl_constant_defines`] returns a string, so a retune of either
//! side cannot quietly desynchronize them — `tests/shader.rs` asserts the
//! emitted `#define`s still equal their Rust originals.
//!
//! # What is NOT in the shader
//!
//! The model itself. [`crate::ribbon::compute_ribbon_model`] (phase state
//! machine, envelope smoothing, the amplitude response curve) stays pure,
//! stays headlessly testable, and stays the single authority for *what* to
//! draw. The shader only rasterizes, and it regenerates each strand's sine
//! analytically from the per-strand parameters the model reports
//! (`amplitude`, `phase_offset`, `delay_ms`, `speed_scale`) rather than from
//! constants of its own. Because the centreline is single-valued
//! (`y = f(x)`), no polyline SDF is needed — the vertical distance IS the
//! distance.
//!
//! # Profile
//!
//! GTK4 `GLArea` on Linux gives an OpenGL ES 3.2 context (T101), so the
//! shader targets GLSL ES 3.00. [`standalone_shader`] wraps the generated
//! fragment body in the preamble required by that profile.

mod glsl;
mod palette;
mod tuning;
mod uniforms;

pub use glsl::{
    GlProfile, POSITION_ATTRIBUTE, ShaderSource, build_ribbon_shader, glsl_constant_defines,
    standalone_shader, vertex_shader,
};
pub use palette::{ResolvedPalette, Rgb, RibbonPalette, hex_to_rgb, resolve_ribbon_palette};
pub use tuning::{
    ACTIVITY_RAMP, AMBER_HIGHLIGHT, AMBER_MAIN, ActivityRamp, BASE_CENTRELINE_FRACTION, BILLOW,
    Billow, EDGE_TAPER, EdgeTaper, FEATHER_PASSES, GLOW_PASSES, GaussianPass, GradientStop,
    GradientTone, MAX_BODY_BILLOW, OVERFLOW_BOOST, RIBBON_GRADIENT_STOPS, VOICE_THICKNESS_FRACTION,
    WISP, WISP_GRADIENT_STOPS, WISP_TENDRILS, WISP_THICKNESS_FRACTION, Wisp, WispTendril,
    activity_ramp, activity_ramp_bounds, compute_safe_scale, role_alpha_scale,
    role_thickness_fraction,
};
pub use uniforms::{
    MAX_DOTS, MAX_STRANDS, PAINT_ORDER, UniformSpec, pack_ribbon_uniforms, ribbon_uniforms,
    role_tag,
};
