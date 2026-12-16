//! GLSL code generation and profile wrappers for the wave ribbon shader.

use std::f64::consts::PI;

use crate::ribbon::{FLOW_SPEED, SPATIAL_FREQUENCY, StrandRole};

use super::tuning::{
    ACTIVITY_RAMP, BASE_CENTRELINE_FRACTION, BILLOW, EDGE_TAPER, FEATHER_PASSES, GLOW_PASSES,
    GaussianPass, GradientStop, GradientTone, RIBBON_GRADIENT_STOPS, WISP, WISP_GRADIENT_STOPS,
    WISP_TENDRILS, WISP_THICKNESS_FRACTION, compute_safe_scale, role_alpha_scale,
    role_thickness_fraction,
};
use super::uniforms::MAX_STRANDS;

const UNIFORM_DECLARATIONS: &str = "\
uniform vec2 uSize;
uniform float uElapsedMs;
uniform float uActivity;
uniform float uEffectStrength;
uniform float uBrightnessBoost;
uniform vec4 uStrandGeom[MYNA_MAX_STRANDS];
uniform vec3 uStrandStyle[MYNA_MAX_STRANDS];
uniform vec4 uVoice;
uniform vec3 uMain;
uniform vec3 uHighlight;
uniform vec3 uShadow;
uniform vec3 uDotX;
uniform float uDotAlpha;
uniform vec3 uConvergence;";

const CORE_HELPERS_GLSL: &str = r"float clamp01(float x) {
    return clamp(x, 0.0, 1.0);
}

vec3 lightenRgb(vec3 c, float amount) {
    return c + (1.0 - c) * clamp01(amount);
}

// Premultiplied source-over. The renderer blends premultiplied, and
// accumulating in the same space keeps this a single add/lerp per layer.
vec4 over(vec4 dst, vec4 src) {
    return src + dst * (1.0 - src.a);
}

vec4 premul(vec3 rgb, float a) {
    float c = clamp01(a);
    return vec4(rgb * c, c);
}

// Mirrors the edge taper: a raised cosine, so there is no visible kink
// where the taper begins.
float edgeTaper(float t) {
    float v = 1.0;
    if (t < MYNA_TAPER_IN)
        v = min(v, (1.0 - cos((t / MYNA_TAPER_IN) * MYNA_PI)) / 2.0);
    if (t > 1.0 - MYNA_TAPER_OUT)
        v = min(v, (1.0 - cos(((1.0 - t) / MYNA_TAPER_OUT) * MYNA_PI)) / 2.0);
    return clamp01(v);
}

float driftWave(float t, float ms, float freq, float speed, float phase) {
    return sin(t * freq * MYNA_PI * 2.0 + ms * speed + phase);
}

float bodyThickness(float t, float ms, float baseThickness, float activity) {
    float billowAmount = MYNA_BILLOW_MIN + MYNA_BILLOW_ACTIVITY * activity;
    float billow = 1.0 + billowAmount *
        driftWave(t, ms, MYNA_BILLOW_FREQ, MYNA_BILLOW_SPEED, MYNA_BILLOW_PHASE);
    float activityScale = 0.5 + 0.5 * activity;
    float taper = MYNA_TAPER_FLOOR + (1.0 - MYNA_TAPER_FLOOR) * edgeTaper(t);
    return baseThickness * activityScale * taper * billow;
}

// The strand centreline, regenerated analytically from the same parameters
// that produced the model's sampled points (ribbon's generate_wave_points).
float strandY(float t, float amplitude, float phaseOffset, float delayMs, float speedScale) {
    float angle = t * MYNA_SPATIAL_FREQUENCY * MYNA_PI * 2.0 +
        phaseOffset + (uElapsedMs - delayMs) * MYNA_FLOW_SPEED * speedScale;
    return sin(angle) * amplitude;
}";

const LAYER_FUNCTIONS_GLSL: &str = r#"float roleThickness(float role) {
    if (role < 0.5)
        return MYNA_THICKNESS_VOICE;
    if (role < 1.5)
        return MYNA_THICKNESS_SECONDARY;
    return MYNA_THICKNESS_BASE;
}

float roleAlphaScale(float role) {
    if (role < 0.5)
        return MYNA_ALPHA_VOICE;
    if (role < 1.5)
        return MYNA_ALPHA_SECONDARY;
    return MYNA_ALPHA_BASE;
}

// A soft-edged disc, antialiased over one pixel.
vec4 disc(vec2 p, vec2 centre, float radius, vec3 rgb, float alpha) {
    float d = length(p - centre);
    float cov = 1.0 - smoothstep(radius - 1.0, radius + 1.0, d);
    return premul(rgb, alpha * cov);
}

// One strand, composited over the accumulator. Strands arrive already sorted
// back-to-front by the uploader (PAINT_ORDER: base -> secondary -> voice), so
// this is simply called in index order rather than running a role-matching
// pass per layer.
//
//   geom  = (amplitude, phaseOffset, delayMs, speedScale)
//   style = (alpha, roleTag, active)
vec4 drawStrand(vec4 geom, vec3 style, float t, float py,
                float centreY, float verticalScale, vec4 acc) {
    float role = style.y;
    if (style.z < 0.5)
        return acc;
    // Below a small activity threshold the depth layers are skipped rather
    // than faded - several near-flat strands stacked at nearly the same
    // position read as stripes, not depth.
    if (role >= 0.5 && uEffectStrength <= 0.0)
        return acc;

    float centre = centreY - strandY(t, geom.x, geom.y, geom.z, geom.w) * verticalScale;
    float d = abs(py - centre);
    float thickness = uSize.y * roleThickness(role) * MYNA_SAFE_SCALE;
    float halfBody = bodyThickness(t, uElapsedMs, thickness, uActivity) * 0.5;

    // The secondary strand is drawn in the shadow tone; the gradient's
    // "main" stops therefore carry that tone.
    vec3 baseRgb = (role > 0.5 && role < 1.5) ? uShadow : uMain;
    baseRgb = lightenRgb(baseRgb, uBrightnessBoost * 0.6);

    float depthActivity = (role < 0.5) ? 1.0 : uEffectStrength;
    float strandAlpha = style.x * roleAlphaScale(role) * depthActivity;

    vec4 grad = ribbonGradient(t, uShadow, baseRgb, uHighlight);

    // Glow sits behind the body, and only under the voice strand.
    if (role < 0.5 && uEffectStrength > 0.0) {
        float glow = glowStack(d, thickness * 0.5);
        acc = over(acc, premul(grad.rgb, grad.a * strandAlpha * uEffectStrength * glow));
    }

    // The body edge is feathered by widening its own falloff - which is
    // what the extra edge strokes were emulating.
    float feather = max(1.0, featherStack(0.0, thickness * 0.18) * thickness * uEffectStrength);
    float cov = 1.0 - smoothstep(halfBody - feather, halfBody + feather, d);
    return over(acc, premul(grad.rgb, grad.a * strandAlpha * cov));
}

vec4 wispLayer(float t, float py, float centreY, float verticalScale,
               float thickness, float seed, float ms, vec3 tone, float baseAlpha) {
    float centre = centreY - strandY(t, uVoice.x, uVoice.y, uVoice.z, uVoice.w) * verticalScale;
    float curlMagnitude = thickness * (MYNA_WISP_CURL_MIN + MYNA_WISP_CURL_ACTIVITY * uActivity);
    float curl = driftWave(t, ms,
        MYNA_WISP_FREQ_BASE + seed * MYNA_WISP_FREQ_SEED,
        MYNA_WISP_SPEED_BASE + seed * MYNA_WISP_SPEED_SEED,
        seed * MYNA_WISP_PHASE_SEED) *
        curlMagnitude * (MYNA_WISP_TAIL_FLOOR + (1.0 - MYNA_WISP_TAIL_FLOOR) * t);
    float d = abs(py - (centre + curl));
    float sigma = max(thickness * MYNA_WISP_LINE_WIDTH, 0.5);
    float fall = exp(-(d * d) / (2.0 * sigma * sigma));
    float alpha = baseAlpha * (MYNA_WISP_ALPHA_MIN + MYNA_WISP_ALPHA_ACTIVITY * uActivity);
    vec4 grad = wispGradient(t, tone, tone, tone);
    return premul(tone, alpha * grad.a * fall);
}"#;

const FRAGMENT_BODY_BEFORE_WISPS: &str = r"vec2 uv = cogl_tex_coord_in[0].xy;
float t = clamp01(uv.x);
vec2 p = vec2(uv.x * uSize.x, uv.y * uSize.y);
float py = p.y;
float centreY = uSize.y * 0.5;
float verticalScale = (uSize.y * 0.5) * MYNA_BASE_CENTRELINE_FRACTION * MYNA_SAFE_SCALE;

vec4 acc = vec4(0.0);

// Strands are uploaded already sorted back-to-front (PAINT_ORDER), so the
// bright focal voice strand lands on top. A constant-bound `for` over the
// MAX_STRANDS array uniform — modern drivers unroll it.
for (int i = 0; i < MYNA_MAX_STRANDS; ++i) {
    acc = drawStrand(uStrandGeom[i], uStrandStyle[i], t, py, centreY, verticalScale, acc);
}

// Wispy trailing tendrils curling off the voice strand - soft falloff only,
// no solid body, evoking trailing smoke rather than a second ribbon.
if (uEffectStrength > 0.0) {
    float wispThickness = uSize.y * MYNA_WISP_THICKNESS_FRACTION * MYNA_SAFE_SCALE;";

const FRAGMENT_BODY_AFTER_WISPS: &str = r"}

// morph: three travelling dots crossfading in as the wave fades out.
if (uDotAlpha > 0.0) {
    vec3 rgb = lightenRgb(uMain, 0.3);
    float radius = uSize.y * 0.09;
    acc = over(acc, disc(p, vec2(uDotX.x * uSize.x, centreY), radius, rgb, uDotAlpha));
    acc = over(acc, disc(p, vec2(uDotX.y * uSize.x, centreY), radius, rgb, uDotAlpha));
    acc = over(acc, disc(p, vec2(uDotX.z * uSize.x, centreY), radius, rgb, uDotAlpha));
}

// complete: the convergence point, fading on the same curve as its pulse.
if (uConvergence.z > 0.0) {
    float radius = uSize.y * 0.12 * (1.0 + uBrightnessBoost);
    acc = over(acc, disc(p, vec2(uConvergence.x * uSize.x, centreY - uConvergence.y * verticalScale),
                         radius, lightenRgb(uMain, 0.5), uConvergence.z));
}

cogl_color_out = acc;";

/// Emit an f64 as a GLSL float literal (GLSL has no implicit int→float
/// conversion in expressions like `1 / 2`, so integers need a decimal).
/// Panics on non-finite input — a generator refusing to emit garbage, the
/// same contract the GJS `f()` exception enforced.
fn f(value: f64) -> String {
    assert!(
        value.is_finite(),
        "ribbon shader: refusing to emit non-finite {value}"
    );
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{value:.1}")
    } else {
        format!("{value}")
    }
}

/// The `#define` block: every shared constant, named after its Rust origin so
/// a grep for the constant name finds the shader's copy too.
pub fn glsl_constant_defines() -> String {
    let defines: [(&str, f64); 33] = [
        ("MYNA_PI", PI),
        ("MYNA_SPATIAL_FREQUENCY", SPATIAL_FREQUENCY),
        ("MYNA_FLOW_SPEED", FLOW_SPEED),
        ("MYNA_BASE_CENTRELINE_FRACTION", BASE_CENTRELINE_FRACTION),
        ("MYNA_SAFE_SCALE", compute_safe_scale()),
        ("MYNA_TAPER_IN", EDGE_TAPER.in_width),
        ("MYNA_TAPER_OUT", EDGE_TAPER.out_width),
        ("MYNA_BILLOW_MIN", BILLOW.min_amount),
        ("MYNA_BILLOW_ACTIVITY", BILLOW.activity_amount),
        ("MYNA_BILLOW_FREQ", BILLOW.freq),
        ("MYNA_BILLOW_SPEED", BILLOW.speed),
        ("MYNA_BILLOW_PHASE", BILLOW.phase),
        ("MYNA_TAPER_FLOOR", BILLOW.taper_floor),
        ("MYNA_ACTIVITY_LO", ACTIVITY_RAMP.lo),
        ("MYNA_ACTIVITY_HI", ACTIVITY_RAMP.hi),
        (
            "MYNA_THICKNESS_VOICE",
            role_thickness_fraction(StrandRole::Voice),
        ),
        (
            "MYNA_THICKNESS_SECONDARY",
            role_thickness_fraction(StrandRole::Secondary),
        ),
        (
            "MYNA_THICKNESS_BASE",
            role_thickness_fraction(StrandRole::Base),
        ),
        ("MYNA_ALPHA_VOICE", role_alpha_scale(StrandRole::Voice)),
        (
            "MYNA_ALPHA_SECONDARY",
            role_alpha_scale(StrandRole::Secondary),
        ),
        ("MYNA_ALPHA_BASE", role_alpha_scale(StrandRole::Base)),
        ("MYNA_WISP_THICKNESS_FRACTION", WISP_THICKNESS_FRACTION),
        ("MYNA_WISP_CURL_MIN", WISP.curl_min),
        ("MYNA_WISP_CURL_ACTIVITY", WISP.curl_activity),
        ("MYNA_WISP_TAIL_FLOOR", WISP.tail_floor),
        ("MYNA_WISP_FREQ_BASE", WISP.freq_base),
        ("MYNA_WISP_FREQ_SEED", WISP.freq_seed),
        ("MYNA_WISP_SPEED_BASE", WISP.speed_base),
        ("MYNA_WISP_SPEED_SEED", WISP.speed_seed),
        ("MYNA_WISP_PHASE_SEED", WISP.phase_seed),
        ("MYNA_WISP_ALPHA_MIN", WISP.alpha_min),
        ("MYNA_WISP_ALPHA_ACTIVITY", WISP.alpha_activity),
        ("MYNA_WISP_LINE_WIDTH", WISP.line_width_fraction),
    ];
    defines
        .iter()
        .map(|(name, value)| format!("#define {name} {}", f(*value)))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n#define MYNA_MAX_STRANDS "
        + &MAX_STRANDS.to_string()
}

/// Unroll a stop table into a piecewise `mix()` chain. `tone_of` names the
/// GLSL expression carrying each stop's colour. Panics on a non-increasing
/// table — the table is authored strictly increasing, so this guards a bad
/// retune.
fn emit_gradient(
    fn_name: &str,
    stops: &[GradientStop],
    tone_of: impl Fn(GradientTone) -> String,
) -> String {
    let mut lines = vec![format!(
        "vec4 {fn_name}(float t, vec3 shadowTone, vec3 mainTone, vec3 highlightTone) {{"
    )];
    if let Some(first) = stops.first() {
        lines.push(format!("    vec3 rgb = {};", tone_of(first.tone)));
        lines.push(format!("    float a = {};", f(first.alpha)));
    }
    for pair in stops.windows(2) {
        let [from, to] = pair else { continue };
        let span = to.pos - from.pos;
        assert!(
            span > 0.0,
            "ribbon shader: {fn_name} stops must strictly increase"
        );
        lines.push(format!(
            "    if (t >= {} && t <= {}) {{",
            f(from.pos),
            f(to.pos)
        ));
        lines.push(format!(
            "        float u = (t - {}) / {};",
            f(from.pos),
            f(span)
        ));
        lines.push(format!(
            "        rgb = mix({}, {}, u);",
            tone_of(from.tone),
            tone_of(to.tone)
        ));
        lines.push(format!(
            "        a = mix({}, {}, u);",
            f(from.alpha),
            f(to.alpha)
        ));
        lines.push("    }".into());
    }
    lines.push("    return vec4(rgb, a);".into());
    lines.push("}".into());
    lines.join("\n")
}

/// The glow/feather stacks become summed Gaussians — which is what a stack
/// of progressively wider, fainter round strokes was approximating all
/// along, only without the discrete banding.
fn emit_gaussian_stack(fn_name: &str, passes: &[GaussianPass]) -> String {
    let mut lines = vec![
        format!("float {fn_name}(float d, float strokeWidth) {{"),
        "    float total = 0.0;".into(),
        "    float sigma;".into(),
    ];
    for pass in passes {
        lines.push(format!(
            "    sigma = max(strokeWidth * {} * 0.5, 0.5);",
            f(pass.scale)
        ));
        lines.push(format!(
            "    total += {} * exp(-(d * d) / (2.0 * sigma * sigma));",
            f(pass.alpha_scale)
        ));
    }
    lines.push("    return total;".into());
    lines.push("}".into());
    lines.join("\n")
}

/// The wisp tendrils, unrolled from [`WISP_TENDRILS`] (a loop would need the
/// per-tendril tone mix as an array too, for no gain at two entries).
fn emit_wisps() -> String {
    let mut lines = Vec::new();
    for tendril in &WISP_TENDRILS {
        let tone = if tendril.from_shadow {
            format!("mix(uShadow, uMain, {})", f(tendril.mix))
        } else {
            format!("mix(uMain, uHighlight, {})", f(tendril.mix))
        };
        lines.push(format!(
            "    acc = over(acc, wispLayer(t, py, centreY, verticalScale, wispThickness, {}, uElapsedMs + {}, {}, {} * uEffectStrength));",
            f(tendril.seed),
            f(tendril.time_offset_ms),
            tone,
            f(tendril.alpha)
        ));
    }
    lines.join("\n")
}

/// The generated shader: the declarations block plus the fragment body.
#[derive(Clone, Debug, PartialEq)]
pub struct ShaderSource {
    pub declarations: String,
    pub code: String,
}

/// Build the fragment shader. The body alone — wrap with
/// [`standalone_shader`] for a complete, compilable ES 3.00 fragment.
pub fn build_ribbon_shader() -> ShaderSource {
    let defines = glsl_constant_defines();
    let ribbon_gradient = emit_gradient(
        "ribbonGradient",
        &RIBBON_GRADIENT_STOPS,
        |tone| match tone {
            GradientTone::Shadow => "shadowTone".into(),
            GradientTone::Highlight => "highlightTone".into(),
            GradientTone::Main => "mainTone".into(),
        },
    );
    let wisp_gradient = emit_gradient("wispGradient", &WISP_GRADIENT_STOPS, |_| "mainTone".into());
    let glow_stack = emit_gaussian_stack("glowStack", &GLOW_PASSES);
    let feather_stack = emit_gaussian_stack("featherStack", &FEATHER_PASSES);

    let declarations = [
        defines.as_str(),
        UNIFORM_DECLARATIONS,
        CORE_HELPERS_GLSL,
        ribbon_gradient.as_str(),
        wisp_gradient.as_str(),
        glow_stack.as_str(),
        feather_stack.as_str(),
        LAYER_FUNCTIONS_GLSL,
    ]
    .join("\n\n");

    let wisps = emit_wisps();
    let code = format!("{FRAGMENT_BODY_BEFORE_WISPS}\n{wisps}\n{FRAGMENT_BODY_AFTER_WISPS}");

    ShaderSource { declarations, code }
}

// ── Standalone wrapping (GL profiles) ─────────────────────────────────────

/// The GL profile a [`standalone_shader`] target compiles as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlProfile {
    /// Desktop GLSL 1.20 (the original Cogl-era target).
    Gl120,
    /// GLSL ES 1.00.
    Es100,
    /// GLSL ES 3.00 — `GLArea`'s context profile on Wayland/GLES.
    Es300,
}

/// The vertex attribute carrying the fullscreen quad's corners, in `[0, 1]`.
/// Bound to location 0 so the renderer needs no attribute query.
pub const POSITION_ATTRIBUTE: &str = "aPosition";

/// The varying carrying the quad's `[0, 1]` UV to the fragment stage, where
/// it feeds `cogl_tex_coord_in[0]` — the coordinate Cogl used to supply.
const UV_VARYING: &str = "vUv";

/// The vertex shader for a [`standalone_shader`] fragment: a fullscreen quad
/// whose corners double as the UV Cogl used to hand the snippet.
///
/// The quad is drawn in `[0, 1]` space (mapped to clip space here) so `vUv`
/// is the position unmodified — matching the former Python GPU lab's
/// `ribbon_gl.py`, and therefore the orientation the ribbon was tuned in.
pub fn vertex_shader(profile: GlProfile) -> String {
    let (preamble, attribute, varying_out) = match profile {
        GlProfile::Gl120 => ("#version 120", "attribute", "varying"),
        GlProfile::Es100 => ("#version 100", "attribute", "varying"),
        GlProfile::Es300 => ("#version 300 es", "in", "out"),
    };
    format!(
        "{preamble}\n\
         {attribute} vec2 {POSITION_ATTRIBUTE};\n\
         {varying_out} vec2 {UV_VARYING};\n\
         void main() {{\n\
         {UV_VARYING} = {POSITION_ATTRIBUTE};\n\
         gl_Position = vec4({POSITION_ATTRIBUTE} * 2.0 - 1.0, 0.0, 1.0);\n\
         }}\n"
    )
}

/// Wrap the generated snippet in the surrounding declarations Cogl itself
/// provided, so the fragment is a complete, compilable shader for the target
/// profile. (`cogl_color_in` is declared but unused — the original had it
/// too; glslang does not warn by default.)
///
/// Crucially this also *feeds* `cogl_tex_coord_in[0]` from the vertex
/// stage's UV. Cogl spliced that assignment in itself; without it the
/// snippet still compiles — every strand simply samples x = 0 and the ribbon
/// renders as a degenerate smear — so the wrapper must supply it, and
/// [`vertex_shader`] must be the paired vertex stage.
pub fn standalone_shader(source: &ShaderSource, profile: GlProfile) -> String {
    let (preamble, varying_in, out_assignment) = match profile {
        GlProfile::Gl120 => (
            "#version 120".to_string(),
            format!("varying vec2 {UV_VARYING};"),
            "gl_FragColor = cogl_color_out;".to_string(),
        ),
        GlProfile::Es100 => (
            "#version 100\nprecision highp float;".to_string(),
            format!("varying vec2 {UV_VARYING};"),
            "gl_FragColor = cogl_color_out;".to_string(),
        ),
        GlProfile::Es300 => (
            "#version 300 es\nprecision highp float;\nout vec4 myna_frag_color;".to_string(),
            format!("in vec2 {UV_VARYING};"),
            "myna_frag_color = cogl_color_out;".to_string(),
        ),
    };
    format!(
        "{preamble}\n{varying_in}\nvec4 cogl_color_out;\nvec4 cogl_color_in;\nvec4 cogl_tex_coord_in[4];\n{declarations}\nvoid main() {{\ncogl_tex_coord_in[0] = vec4({UV_VARYING}, 0.0, 1.0);\n{code}\n{out_assignment}\n}}\n",
        declarations = source.declarations,
        code = source.code,
    )
}
