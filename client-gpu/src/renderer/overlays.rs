// SPDX-License-Identifier: LGPL-3.0-or-later
//! Screen overlays (hurt/water tint, gameplay tints), the first-person
//! viewmodel descriptor, and entity outline rasterization.

use super::*;

/// First-person item use animation selected by the client HUD.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FirstPersonUseKind {
    #[default]
    None,
    Eat,
    Drink,
    BowDraw,
    CrossbowCharge,
    ShieldBlock,
    TridentThrow,
}

/// Snapshot of first-person hand and held-item animation inputs.
#[derive(Clone, Debug, PartialEq)]
pub struct FirstPersonViewmodel {
    /// `GameRenderer.renderLevel`'s frame gate: first person, not sleeping,
    /// game mode is not spectator. Vanilla also requires `!options.hideGui`;
    /// Megu has no F1 source yet, so the caller cannot supply that term.
    pub visible: bool,
    pub held_item_name: Option<String>,
    pub held_color_rgb: [f32; 3],
    pub is_block: bool,
    pub swing_progress: f32,
    /// The use clock in ticks — vanilla's
    /// `getUseDuration - (getUseItemRemainingTicks() - partial + 1)`.
    ///
    /// It is elapsed ticks, not a fraction of a fixed window, because each
    /// `ItemInHandRenderer` branch divides it by its own duration (20 for a
    /// bow, 10 for a spear, the crossbow's charge duration, or the elapsed
    /// stack's `getUseDuration` for food and drink).
    pub use_ticks: f32,
    /// `ItemStack.getUseDuration` of the stack being used, in ticks, or `0.0`
    /// when the client cannot resolve it.
    ///
    /// Only the `EAT`/`DRINK` branch reads it. The value is item data — the
    /// `minecraft:food` component's `eat_seconds * 20` for a plain consumable
    /// and a per-class override for every consumable and chargeable tool — which
    /// [`megu_client::visual_facts`] loads from the pinned graphics-facts
    /// artifact. A `0.0` here means the artifact is absent (or the item has no
    /// duration), so the branch draws "no eat pose" rather than a guessed value.
    pub use_duration_ticks: f32,
    pub using_kind: FirstPersonUseKind,
    /// `Player.isScoping()`: using a spyglass. Draws neither hand nor item.
    pub scoping: bool,
    pub walk_bob_x: f32,
    pub walk_bob_y: f32,
    pub equip_progress: f32,
    /// `Options.mainHand` resolved to a bool (`client_information`'s
    /// `main_hand == 0` means left). Vanilla `ItemInHandRenderer` draws the
    /// main hand on `options.mainHand().getArm()` and the off hand on its
    /// opposite, so this swaps which physical arm each `HandSide` lands on.
    pub main_hand_left: bool,
    /// `Options.ax()`'s model-part bitmask (`cmy` ordinal bits). The first-
    /// person arm reads the sleeve bits: bit 2 (`left_sleeve`) for the left
    /// arm, bit 3 (`right_sleeve`) for the right arm; `0x7f` is vanilla's
    /// all-on default.
    pub skin_parts: u8,
}

impl Default for FirstPersonViewmodel {
    fn default() -> Self {
        Self {
            visible: false,
            held_item_name: None,
            held_color_rgb: [1.0; 3],
            is_block: false,
            swing_progress: 0.0,
            use_ticks: 0.0,
            use_duration_ticks: 0.0,
            using_kind: FirstPersonUseKind::None,
            scoping: false,
            walk_bob_x: 0.0,
            walk_bob_y: 0.0,
            equip_progress: 0.0,
            main_hand_left: false,
            skin_parts: 0x7f,
        }
    }
}

/// Alpha values and clock for the vanilla gameplay screen overlays.
///
/// This is the vanilla set `ScreenEffectRenderer`/`Gui.renderCameraOverlays`
/// draw: fire, water, portal, powder snow, pumpkin, vignette darkening, nausea
/// and the spyglass scope. `hurt_alpha` is the one non-vanilla channel —
/// vanilla's hurt feedback is the entity model overlay plus `bobHurt`'s camera
/// tilt, never a screen tint — so the renderer publishes it only under an
/// opt-in style (`gameplay_overlay_for_style`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GameplayScreenOverlay {
    /// Invented red damage border strength, `MeguNatural` only; zeroed for
    /// `VisualStylePreset::Vanilla`.
    pub hurt_alpha: f32,
    pub fire_alpha: f32,
    pub underwater_alpha: f32,
    /// `Gui.renderPortalOverlay`'s post-curve alpha (`0` until a Nether
    /// portal transition state exists in the session).
    pub portal_alpha: f32,
    pub freezing_alpha: f32,
    pub pumpkin_alpha: f32,
    /// `Gui.vignetteBrightness`: the multiplicative darkening strength, not
    /// an alpha-over colour.
    pub vignette_alpha: f32,
    /// `GameRenderer.render`'s confusion blit intensity: additive
    /// `(0.2, 0.4, 0.2) * confusion_alpha` nausea texels, sampled through
    /// vanilla's `2.0 -> 1.0` pose scale.
    pub confusion_alpha: f32,
    pub time_secs: f32,
}

/// Procedural, texture-free variant of the gameplay screen overlay.
///
/// It has no production consumer — the live window/capture/offscreen paths all
/// encode [`TexturedGameplayOverlayPass`](crate::world_env_pass::TexturedGameplayOverlayPass),
/// which samples the vanilla `misc/*` sprites — so this module survives only as
/// the naga-compiled reference of the overlay uniform layout. Its `hurt` term
/// is the same invented damage border the renderer now gates out of
/// `VisualStylePreset::Vanilla`; nothing on the vanilla path can reach it.
pub const GAMEPLAY_OVERLAY_WGSL: &str = r#"
struct OverlayUniform { effects: vec4<f32>, extra: vec4<f32>, screen: vec4<f32> };
@group(0) @binding(0) var<uniform> overlay: OverlayUniform;
struct Out { @builtin(position) position: vec4<f32> };
@vertex fn vs_main(@builtin(vertex_index) i: u32) -> Out {
    var p = array<vec2<f32>, 3>(vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0));
    var o: Out; o.position = vec4<f32>(p[i], 0.0, 1.0); return o;
}
@fragment fn fs_main(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = frag.xy / max(overlay.screen.xy, vec2<f32>(1.0));
    let p = uv * 2.0 - 1.0;
    let edge = max(abs(p.x), abs(p.y));
    let t = overlay.extra.w;
    var color = vec3<f32>(0.0); var alpha = 0.0;
    let hurt = overlay.effects.x * smoothstep(0.42, 1.30, edge);
    color = mix(color, vec3<f32>(0.85, 0.015, 0.01), hurt); alpha = max(alpha, hurt * 0.62);
    let water = overlay.effects.z * (0.24 + 0.035 * sin(uv.x * 31.0 + sin(uv.y * 17.0 + t) * 2.0));
    color = mix(color, vec3<f32>(0.02, 0.33, 0.48), water); alpha = max(alpha, water * 0.58);
    let fire_edge = (1.0 - smoothstep(0.03, 0.50, 1.0 - uv.y)) * (0.72 + 0.28 * sin(uv.x * 43.0 + t * 4.0 + sin(uv.x * 15.0)));
    let fire = overlay.effects.y * fire_edge * 0.72;
    color = mix(color, vec3<f32>(1.0, 0.27 + 0.35 * fire_edge, 0.015), fire); alpha = max(alpha, fire);
    let radius = length(p); let angle = atan2(p.y, p.x);
    let portal = overlay.effects.w * (0.22 + 0.12 * sin(radius * 19.0 - angle * 4.0 + t * 1.7));
    color = mix(color, vec3<f32>(0.40, 0.055, 0.62), portal); alpha = max(alpha, portal * 0.55);
    let frost = overlay.extra.x * smoothstep(0.52, 1.16, edge) * 0.48;
    color = mix(color, vec3<f32>(0.53, 0.91, 1.0), frost); alpha = max(alpha, frost);
    let pumpkin = overlay.extra.y * smoothstep(0.50, 0.92, edge);
    color = mix(color, vec3<f32>(0.035, 0.018, 0.008), pumpkin); alpha = max(alpha, pumpkin * 0.88);
    let vignette = overlay.extra.z * smoothstep(0.28, 1.35, radius) * 0.50;
    color = mix(color, vec3<f32>(0.0), vignette); alpha = max(alpha, vignette);
    return vec4<f32>(color, clamp(alpha, 0.0, 0.92));
}
"#;

/// One screen-space triangle of a glowing entity's silhouette, in framebuffer
/// pixels (`x` right, `y` down), plus the colour that entity's outline is drawn
/// in.
///
/// Vanilla (`WorldRenderer.renderLevel`) draws every `Entity.isCurrentlyGlowing()`
/// entity into `OutlineBufferSource` during the world render and hands that
/// buffer to the `entity_outline` post chain as its `final` input, tinted with
/// `Entity.getTeamColor()`. This client's chain stage consumes a CPU mask
/// ([`GpuRenderer::set_entity_outline_mask`]), so the producer side is the
/// projected rig silhouette rather than the GPU outline buffer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntityOutlineTriangle {
    /// Vertex positions in framebuffer pixels.
    pub screen: [[f32; 2]; 3],
    /// `getTeamColor()` bytes written wherever the triangle covers a texel;
    /// the Sobel stage accumulates `rgb * a`, so this is the glow colour.
    pub rgb: [u8; 3],
}

/// Fill every mask texel whose center lies inside `triangle` with the
/// triangle's colour at full alpha.
///
/// Winding is ignored on purpose: the mask is the *union* of an entity's
/// projected quads, so a front and a back face of the same model have to cover
/// the same texels. Degenerate and non-finite triangles write nothing.
pub(super) fn rasterize_outline_triangle(
    mask: &mut [u8],
    width: u32,
    height: u32,
    triangle: &EntityOutlineTriangle,
) {
    let [a, b, c] = triangle.screen;
    if !a
        .iter()
        .chain(b.iter())
        .chain(c.iter())
        .all(|value| value.is_finite())
    {
        return;
    }
    let area = (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1]);
    if !area.is_finite() || area == 0.0 {
        return;
    }
    let (mut min_x, mut max_x, mut min_y, mut max_y) = (a[0], a[0], a[1], a[1]);
    for point in [b, c] {
        min_x = min_x.min(point[0]);
        max_x = max_x.max(point[0]);
        min_y = min_y.min(point[1]);
        max_y = max_y.max(point[1]);
    }
    // `f32 as i64` saturates, so a wild projection clips instead of wrapping.
    let x0 = min_x.max(0.0).floor() as i64;
    let y0 = min_y.max(0.0).floor() as i64;
    let x1 = (max_x.ceil() as i64).min(i64::from(width));
    let y1 = (max_y.ceil() as i64).min(i64::from(height));
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let winding = if area < 0.0 { -1.0 } else { 1.0 };
    let edge = |from: [f32; 2], to: [f32; 2], x: f32, y: f32| {
        (to[0] - from[0]) * (y - from[1]) - (to[1] - from[1]) * (x - from[0])
    };
    let stride = width as usize;
    for py in y0..y1 {
        let sample_y = py as f32 + 0.5;
        for px in x0..x1 {
            let sample_x = px as f32 + 0.5;
            if edge(a, b, sample_x, sample_y) * winding < 0.0
                || edge(b, c, sample_x, sample_y) * winding < 0.0
                || edge(c, a, sample_x, sample_y) * winding < 0.0
            {
                continue;
            }
            let offset = (py as usize * stride + px as usize) * 4;
            let Some(texel) = mask.get_mut(offset..offset + 4) else {
                continue;
            };
            texel[0] = triangle.rgb[0];
            texel[1] = triangle.rgb[1];
            texel[2] = triangle.rgb[2];
            texel[3] = u8::MAX;
        }
    }
}

/// `env.tone.y` wetness lane: live rain wetness reaches the Wave-7
/// wet-rock specular ONLY under `MeguNatural`; `Vanilla` is pinned to
/// `0.0` so no invented sheen can reach a vanilla frame. Non-finite
/// input degrades to dry.
pub(super) fn env_tone_wetness(style: VisualStylePreset, wetness: f32) -> f32 {
    if style != VisualStylePreset::MeguNatural {
        return 0.0;
    }
    if wetness.is_finite() {
        wetness.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// The `CompositeEnvUniforms::optics` lane for one frame: the live
/// Settings -> Video terrain-light toggles plus the drifting cloud deck's
/// state.
///
/// Section terrain is the receiver that had no comfort roll-off, no indirect
/// bounce and no cloud shadow at all — those facts only ever reached the
/// shadow-mapped `MEGU_TERRAIN_LIT_WGSL`. They travel this lane through the
/// one existing `env` uniform instead: the same
/// [`pack_lighting_feature_flags`] bits the shadow UBO carries, so a single
/// settings write drives both receivers and `0.0` stays the vanilla receiver.
/// The deck coverage is `0.0` unless the opt-in hybrid deck is live, so a
/// frame with no clouds — and every `Vanilla` frame — publishes no cloud
/// shadow at all.
pub(super) fn composite_optics_lane(
    style: VisualStylePreset,
    comfort_exposure: bool,
    indirect_light_bounce: bool,
    cloud_coverage: f32,
    world_time_ticks: u64,
) -> [f32; 4] {
    let flags = pack_lighting_feature_flags(comfort_exposure, indirect_light_bounce);
    let deck = if style == VisualStylePreset::MeguNatural && cloud_coverage.is_finite() {
        cloud_coverage.clamp(0.0, 1.0)
    } else {
        0.0
    };
    [
        flags,
        deck,
        (world_time_ticks % 24_000) as f32 / 24_000.0,
        0.0,
    ]
}

/// The invented red damage border's alpha for one preset.
///
/// Vanilla's hurt feedback is `LivingEntity.animateHurt` (the entity model
/// overlay) plus `GameRenderer.bobHurt`'s camera tilt — there is no damage
/// tint anywhere in `Gui`/`ScreenEffectRenderer`, which draw only pumpkin,
/// powder snow, water, fire, portal, vignette and nausea. The border is
/// therefore a `MeguNatural` invention and `Vanilla` pins it to `0.0`; every
/// other channel of [`GameplayScreenOverlay`] is vanilla and passes through
/// untouched.
pub(super) fn gameplay_overlay_hurt_alpha(style: VisualStylePreset, hurt_alpha: f32) -> f32 {
    match style {
        VisualStylePreset::Vanilla => 0.0,
        VisualStylePreset::MeguNatural => hurt_alpha,
    }
}

/// The overlay the gameplay overlay pass encodes for `style` — the vanilla
/// set verbatim plus the style-gated invented hurt border. Factored out of
/// [`GpuRenderer`] so the isolation is unit-testable without a device.
pub(super) fn gameplay_overlay_for_style(
    style: VisualStylePreset,
    overlay: GameplayScreenOverlay,
) -> GameplayScreenOverlay {
    GameplayScreenOverlay {
        hurt_alpha: gameplay_overlay_hurt_alpha(style, overlay.hurt_alpha),
        ..overlay
    }
}
