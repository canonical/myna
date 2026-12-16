//! Uniform layout and CPU-side packing for the wave ribbon shader.

use std::collections::BTreeMap;

use crate::ribbon::{DEFAULT_STRAND_COUNT, RibbonModel, StrandRole};

use super::palette::{RibbonPalette, resolve_ribbon_palette};

/// Upper bound on the number of strands the shader can draw (GLSL needs a
/// compile-time count; the model never returns more than this).
pub const MAX_STRANDS: usize = DEFAULT_STRAND_COUNT;

/// How many travelling dots the `morph` phase produces. Packed into a single
/// vec3, so this cannot exceed 4 without repacking.
pub const MAX_DOTS: usize = 3;

/// Numeric role tags, since GLSL has no strings.
pub fn role_tag(role: StrandRole) -> i32 {
    match role {
        StrandRole::Voice => 0,
        StrandRole::Secondary => 1,
        StrandRole::Base => 2,
    }
}

/// Painter's order, back to front: base (soft haze) → secondary (shadow
/// depth) → voice (the bright focal strand). The uniform upload sorts by it
/// so the shader can composite strand 0, 1, 2… in index order.
pub const PAINT_ORDER: [StrandRole; 3] =
    [StrandRole::Base, StrandRole::Secondary, StrandRole::Voice];

/// One declared uniform: its name and component count. All of them are
/// scalars or vec2/3/4 — kept scalar/vec-shaped to fit GLES uniform upload
/// cleanly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UniformSpec {
    pub name: &'static str,
    pub components: usize,
    /// Number of array slots, or 1 for a non-array uniform. The GLSL
    /// declaration is `<type> <name>[N];` for arrays and `<type> <name>;`
    /// otherwise. `glUniform*fv` uploads `count` array elements (not
    /// `components * count`), so the packed length is `components * count`
    /// but the upload `count` argument is just `count`.
    pub count: usize,
}

/// Every uniform the generated shader declares, with its component count
/// and array length (1 for non-arrays). The `GLArea` renderer uploads exactly
/// this set; `tests/shader.rs` asserts the two agree, so a uniform cannot
/// be added to the shader and forgotten in the uploader.
pub fn ribbon_uniforms() -> &'static [UniformSpec] {
    static SPECS: std::sync::OnceLock<Vec<UniformSpec>> = std::sync::OnceLock::new();
    SPECS.get_or_init(|| {
        vec![
            UniformSpec {
                name: "uSize",
                components: 2,
                count: 1,
            },
            UniformSpec {
                name: "uElapsedMs",
                components: 1,
                count: 1,
            },
            UniformSpec {
                name: "uActivity",
                components: 1,
                count: 1,
            },
            UniformSpec {
                name: "uEffectStrength",
                components: 1,
                count: 1,
            },
            UniformSpec {
                name: "uBrightnessBoost",
                components: 1,
                count: 1,
            },
            UniformSpec {
                name: "uStrandGeom",
                components: 4,
                count: MAX_STRANDS,
            },
            UniformSpec {
                name: "uStrandStyle",
                components: 3,
                count: MAX_STRANDS,
            },
            UniformSpec {
                name: "uVoice",
                components: 4,
                count: 1,
            },
            UniformSpec {
                name: "uMain",
                components: 3,
                count: 1,
            },
            UniformSpec {
                name: "uHighlight",
                components: 3,
                count: 1,
            },
            UniformSpec {
                name: "uShadow",
                components: 3,
                count: 1,
            },
            UniformSpec {
                name: "uDotX",
                components: MAX_DOTS,
                count: 1,
            },
            UniformSpec {
                name: "uDotAlpha",
                components: 1,
                count: 1,
            },
            UniformSpec {
                name: "uConvergence",
                components: 3,
                count: 1,
            },
        ]
    })
}

/// Pack a ribbon model into the shader's uniform values. Pure — no GL — so
/// the `GLArea` renderer, the headless render test and the lab all upload the
/// *same* numbers rather than three hand-copied packings. That matters more
/// than it looks: the packing encodes the paint order and the role tags, so
/// a second copy is exactly where the renderers would silently diverge.
///
/// Returns uniform name → exactly `components` values, one entry per
/// [`ribbon_uniforms`] member.
pub fn pack_ribbon_uniforms(
    width: f64,
    height: f64,
    model: &RibbonModel,
    palette: &RibbonPalette,
) -> BTreeMap<String, Vec<f32>> {
    let resolved = resolve_ribbon_palette(model, palette);
    let mut values: BTreeMap<String, Vec<f32>> = BTreeMap::new();

    let ins = |v: f64| {
        #[expect(
            clippy::as_conversions,
            clippy::cast_possible_truncation,
            reason = "GLSL uniform upload requires f32"
        )]
        let narrowed = v as f32;
        narrowed
    };
    values.insert("uSize".into(), vec![ins(width), ins(height)]);
    values.insert("uElapsedMs".into(), vec![ins(model.elapsed_ms)]);
    values.insert("uActivity".into(), vec![ins(resolved.activity)]);
    values.insert(
        "uEffectStrength".into(),
        vec![ins(resolved.effect_strength)],
    );
    values.insert("uBrightnessBoost".into(), vec![ins(model.brightness_boost)]);
    values.insert(
        "uMain".into(),
        vec![
            ins(resolved.main_rgb.r),
            ins(resolved.main_rgb.g),
            ins(resolved.main_rgb.b),
        ],
    );
    values.insert(
        "uHighlight".into(),
        vec![
            ins(resolved.highlight_rgb.r),
            ins(resolved.highlight_rgb.g),
            ins(resolved.highlight_rgb.b),
        ],
    );
    values.insert(
        "uShadow".into(),
        vec![
            ins(resolved.shadow_rgb.r),
            ins(resolved.shadow_rgb.g),
            ins(resolved.shadow_rgb.b),
        ],
    );

    // Sorted back-to-front here rather than in the shader: the painter's
    // order is a CPU-side fact, and pre-sorting lets the shader composite
    // strand 0, 1, 2… in index order. The model never returns more strands
    // than the shader has slots, but clamping keeps a future strand-count
    // bump from silently dropping off the end unnoticed.
    let ordered: Vec<&crate::ribbon::Strand> = PAINT_ORDER
        .iter()
        .flat_map(|role| model.strands.iter().filter(move |s| s.role == *role))
        .take(MAX_STRANDS)
        .collect();

    // Two array uniforms: uStrandGeom[MAX_STRANDS] (vec4 each) and
    // uStrandStyle[MAX_STRANDS] (vec3 each). Unused slots are zero-padded
    // — the shader's `for (int i = 0; i < MAX_STRANDS; ++i)` skips inactive
    // slots via the third style component (the "active" flag).
    let mut geom = Vec::with_capacity(MAX_STRANDS * 4);
    let mut style = Vec::with_capacity(MAX_STRANDS * 3);
    for i in 0..MAX_STRANDS {
        if let Some(s) = ordered.get(i).copied() {
            geom.extend_from_slice(&[
                ins(s.amplitude),
                ins(s.phase_offset),
                ins(s.delay_ms),
                ins(s.speed_scale),
            ]);
            style.extend_from_slice(&[ins(s.alpha), ins(f64::from(role_tag(s.role))), 1.0]);
        } else {
            geom.extend_from_slice(&[0.0; 4]);
            style.extend_from_slice(&[0.0; 3]);
        }
    }
    values.insert("uStrandGeom".into(), geom);
    values.insert("uStrandStyle".into(), style);

    // The wisps curl off the voice strand specifically, so its parameters
    // are uploaded separately rather than searched for in the shader.
    let voice = model.strands.iter().find(|s| s.role == StrandRole::Voice);
    values.insert(
        "uVoice".into(),
        voice.map_or_else(
            || vec![0.0; 4],
            |s| {
                vec![
                    ins(s.amplitude),
                    ins(s.phase_offset),
                    ins(s.delay_ms),
                    ins(s.speed_scale),
                ]
            },
        ),
    );

    let dot_list = model.dots.as_deref().unwrap_or(&[]);
    values.insert(
        "uDotX".into(),
        (0..MAX_DOTS)
            .map(|i| dot_list.get(i).map_or(0.0, |d| ins(d.x)))
            .collect(),
    );
    values.insert(
        "uDotAlpha".into(),
        vec![dot_list.first().map_or(0.0, |d| ins(d.alpha))],
    );

    values.insert(
        "uConvergence".into(),
        model
            .convergence
            .map_or_else(|| vec![0.0; 3], |c| vec![ins(c.x), ins(c.y), ins(c.alpha)]),
    );

    values
}
