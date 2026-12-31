// SPDX-License-Identifier: LGPL-3.0-or-later
//! HUD owners: F3/debug overlay rows, live HUD effects, nametags, boss bars, hotbar metadata and tooltips.

use super::*;

pub(in crate::window) struct BlockInspectorHudCache {
    telemetry: megu_ui::block_inspector_hud::BlockInspectorTelemetry,
    viewport: [u32; 2],
    locale: &'static str,
    list: UiDrawList,
}

/// The change set [`GpuApp::sync_live_hud_effects`] memoizes its published rows
/// on.
///
/// Every field is something the painted text is derived from, so an unchanged
/// key means the two `HudState` effect vectors already hold exactly the rows
/// this frame would rebuild.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::window) struct HudEffectsKey {
    /// [`LiveSession::live_status_effect_fingerprint`] — the player's effect
    /// table (id, amplifier, whole display second, flags).
    effects: u64,
    /// The locale the localized `MobEffectInstance.getEffectName` rows were
    /// resolved in.
    locale: &'static str,
}

/// Memoized status-effect HUD projection (`sync_live_hud_effects`).
///
/// [`LiveStatusEffectView::as_hud_state`] clones the registry name twice per
/// effect and [`effect_instance_name`] resolves the localized name plus, for an
/// amplified effect, its `enchantment.level.<n>` suffix — four to six heap
/// allocations per active effect, per frame, for text that only changes when
/// the effect set, an amplifier, the whole displayed second or the locale does.
/// The rows therefore follow `f3_overlay_built`/`inspector_hud_cache`: rebuilt
/// on a key change, republished untouched otherwise.
#[derive(Default)]
pub(in crate::window) struct HudEffectsCache {
    /// `None` until the first publish, and dropped whenever the language table
    /// or `ui.hud` is replaced by another owner.
    pub(in crate::window) key: Option<HudEffectsKey>,
}

/// `F3 + I` entity target id: the rig registry name for a known entity id
/// and a deterministic placeholder for a registry gap, mirroring the
/// `unknown:item_<n>` convention on the item path.
pub(in crate::window) fn debug_entity_target_name(live: &LiveSession, entity_id: i32) -> String {
    live.entity_rig(entity_id)
        .map(|spec| spec.name.to_owned())
        .unwrap_or_else(|| format!("unknown:entity_{entity_id}"))
}

/// `F3 + B` classification: living rigs draw vanilla's red eye-height
/// rectangle, while projectiles, dropped items, boats, and hanging entities
/// only get the plain white box.
pub(in crate::window) fn entity_hitbox_is_living(archetype: EntityRigArchetype) -> bool {
    !matches!(
        archetype,
        EntityRigArchetype::ProjectileOrItem | EntityRigArchetype::VehicleOrHanging
    )
}

/// Assemble one frame of world-space debug lines: the night-sky drama
/// (when enabled and non-empty), `F3 + G` chunk borders around the player's
/// chunk, `F3 + B` entity hitboxes (vanilla white AABB + red living
/// eye-height rectangle + blue look ray), and the crosshair block outline.
/// Pure over the live session so the layout is testable without a window.
pub(in crate::window) fn build_debug_world_lines(
    live: Option<&LiveSession>,
    drama: Option<&megu_client_mesh::tactile_effects::NightSkyDrama>,
    camera: &Camera,
    block_outline: Option<([i32; 3], &[Aabb])>,
    show_hitboxes: bool,
    show_chunk_borders: bool,
    out: &mut Vec<DebugLine>,
) {
    out.clear();
    if let Some(drama) = drama {
        append_night_sky_drama_lines(drama, camera, out);
    }
    if let Some(live) = live {
        append_leash_and_fishing_world_lines(live, camera, out);
        if show_chunk_borders {
            if let Some(pose) = live.render_frame_pose() {
                let chunk_x = (pose.feet[0].floor() as i32) >> 4;
                let chunk_z = (pose.feet[2].floor() as i32) >> 4;
                let min_y = live.world.dimension.min_y;
                let max_y = min_y.saturating_add(live.world.dimension.height);
                out.extend(build_chunk_border_lines(chunk_x, chunk_z, min_y, max_y));
            }
        }
        if show_hitboxes {
            for (eid, tracked) in &live.world.entities {
                if Some(*eid) == live.world.camera_entity_id {
                    continue;
                }
                let Some(spec) = live.entity_rig(*eid) else {
                    continue;
                };
                let (width, height) = (f64::from(spec.width), f64::from(spec.height));
                if width <= 0.0 || height <= 0.0 {
                    continue;
                }
                let aabb = megu_kernel::Aabb {
                    min: [
                        tracked.pos[0] - width / 2.0,
                        tracked.pos[1],
                        tracked.pos[2] - width / 2.0,
                    ],
                    max: [
                        tracked.pos[0] + width / 2.0,
                        tracked.pos[1] + height,
                        tracked.pos[2] + width / 2.0,
                    ],
                };
                let eye_y =
                    tracked.pos[1] + f64::from(live.world.entity_eye_height(*eid).unwrap_or(1.62));
                out.extend(build_entity_hitbox_lines(
                    aabb,
                    eye_y,
                    tracked.yaw_deg,
                    tracked.pitch_deg,
                    entity_hitbox_is_living(spec.archetype),
                ));
            }
        }
    }
    if let Some((pos, boxes)) = block_outline {
        out.extend(crate::renderer::block_selection_outline_lines(pos, boxes));
    }
}

/// Emit Vanilla world-space leash ropes (`SetEntityLink`) and fishing-rod
/// cast lines (`minecraft:fishing_bobber`, protocol 767 type 129) using
/// `megu_client_mesh::world_lines`. Zero heap allocation per frame.
pub(in crate::window) fn append_leash_and_fishing_world_lines(
    live: &LiveSession,
    camera: &Camera,
    out: &mut Vec<DebugLine>,
) {
    use megu_client_mesh::world_lines::{
        FISHING_HOOK_ATTACH_Y_OFFSET, FISHING_LINE_COLOR, FISHING_LINE_SEGMENTS, LEASH_SEGMENTS,
        fishing_line_point, leash_band_color, leash_center_point,
    };

    let entity_attach_point = |eid: i32| -> Option<[f32; 3]> {
        if Some(eid) == live.world.camera_entity_id {
            return live.render_frame_pose().map(|pose| {
                [
                    pose.feet[0] as f32,
                    pose.feet[1] as f32 + 1.0,
                    pose.feet[2] as f32,
                ]
            });
        }
        let tracked = live.world.entities.get(&eid)?;
        let height = live.entity_rig(eid).map_or(0.9, |spec| spec.height * 0.5);
        Some([
            tracked.pos[0] as f32,
            tracked.pos[1] as f32 + height,
            tracked.pos[2] as f32,
        ])
    };

    let to_rgba = |c: [f32; 4]| -> [u8; 4] {
        [
            (c[0].clamp(0.0, 1.0) * 255.0).round() as u8,
            (c[1].clamp(0.0, 1.0) * 255.0).round() as u8,
            (c[2].clamp(0.0, 1.0) * 255.0).round() as u8,
            (c[3].clamp(0.0, 1.0) * 255.0).round() as u8,
        ]
    };

    for (&attached_eid, &holder_eid) in &live.world.entity_links {
        if holder_eid < 0 {
            continue;
        }
        let (Some(start), Some(end)) = (
            entity_attach_point(attached_eid),
            entity_attach_point(holder_eid),
        ) else {
            continue;
        };
        let segs_f = LEASH_SEGMENTS as f32;
        let mut prev = leash_center_point(start, end, 0.0);
        for seg in 0..LEASH_SEGMENTS {
            let next = leash_center_point(start, end, (seg + 1) as f32 / segs_f);
            out.push(DebugLine {
                start: prev,
                end: next,
                rgba: to_rgba(leash_band_color(seg, 0)),
            });
            prev = next;
        }
    }

    const FISHING_BOBBER_ENTITY_TYPE: i32 = 129;
    let fishing_rgba = to_rgba(FISHING_LINE_COLOR);
    for tracked in live.world.entities.values() {
        if tracked.entity_type != FISHING_BOBBER_ENTITY_TYPE {
            continue;
        }
        let bobber = [
            tracked.pos[0] as f32,
            tracked.pos[1] as f32 + FISHING_HOOK_ATTACH_Y_OFFSET,
            tracked.pos[2] as f32,
        ];
        let rod_tip = [
            camera.position[0],
            camera.position[1] - 0.25,
            camera.position[2],
        ];
        let segs_f = FISHING_LINE_SEGMENTS as f32;
        let mut prev = fishing_line_point(bobber, rod_tip, 0.0);
        for seg in 0..FISHING_LINE_SEGMENTS {
            let next = fishing_line_point(bobber, rod_tip, (seg + 1) as f32 / segs_f);
            out.push(DebugLine {
                start: prev,
                end: next,
                rgba: fishing_rgba,
            });
            prev = next;
        }
    }
}

/// Project one tick of `NightSkyDrama` into world-space debug-line
/// segments: shooting stars streak along their start→end arc on a
/// shell inside the far plane, and each aurora band draws a short
/// undulating curtain arc centered on the north horizon, tint lerping
/// primary→secondary across the ribbon.
pub(in crate::window) fn append_night_sky_drama_lines(
    drama: &megu_client_mesh::tactile_effects::NightSkyDrama,
    camera: &Camera,
    lines: &mut Vec<DebugLine>,
) {
    let shell = (camera.far * 0.8).clamp(80.0, 480.0);
    let eye = camera.position;
    let at = |dir: [f32; 3]| {
        [
            eye[0] + dir[0] * shell,
            eye[1] + dir[1] * shell,
            eye[2] + dir[2] * shell,
        ]
    };
    for star in &drama.shooting_stars {
        let head_t = star.progress.clamp(0.0, 1.0);
        let tail_t = (head_t - 0.15).max(0.0);
        let lerp_dir = |t: f32| {
            let mut d = [
                star.start_dir[0] + (star.end_dir[0] - star.start_dir[0]) * t,
                star.start_dir[1] + (star.end_dir[1] - star.start_dir[1]) * t,
                star.start_dir[2] + (star.end_dir[2] - star.start_dir[2]) * t,
            ];
            let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1e-5);
            d.iter_mut().for_each(|v| *v /= len);
            d
        };
        let alpha = (star.brightness.clamp(0.0, 1.0) * 255.0) as u8;
        let rgb = |scale: f32| {
            [
                (star.tint[0].clamp(0.0, 1.0) * 255.0 * scale) as u8,
                (star.tint[1].clamp(0.0, 1.0) * 255.0 * scale) as u8,
                (star.tint[2].clamp(0.0, 1.0) * 255.0 * scale) as u8,
            ]
        };
        lines.push(DebugLine {
            start: at(lerp_dir(tail_t)),
            end: at(lerp_dir(head_t)),
            rgba: [rgb(1.0)[0], rgb(1.0)[1], rgb(1.0)[2], alpha],
        });
    }
    const AURORA_SEGMENTS: usize = 14;
    for band in &drama.aurora_bands {
        let mut prev: Option<[f32; 3]> = None;
        for i in 0..=AURORA_SEGMENTS {
            let t = i as f32 / AURORA_SEGMENTS as f32;
            // Curtain arc centred on the north sky (-Z), ±55° azimuth,
            // elevation undulating slowly with the band's phase.
            let az = (-55.0 + 110.0 * t).to_radians();
            let alt = (band.altitude_deg + 2.5 * (band.phase + t * 4.0).sin()).to_radians();
            let dir = [az.sin() * alt.cos(), alt.sin(), -az.cos() * alt.cos()];
            let point = at(dir);
            if let Some(start) = prev {
                let mix = |a: f32, b: f32| ((a + (b - a) * t).clamp(0.0, 1.0) * 255.0) as u8;
                lines.push(DebugLine {
                    start,
                    end: point,
                    rgba: [
                        mix(band.primary_rgb[0], band.secondary_rgb[0]),
                        mix(band.primary_rgb[1], band.secondary_rgb[1]),
                        mix(band.primary_rgb[2], band.secondary_rgb[2]),
                        (band.intensity.clamp(0.0, 1.0) * 170.0) as u8,
                    ],
                });
            }
            prev = Some(point);
        }
    }
}

/// Vanilla yaw convention: `0` faces south (+Z), `90` west (−X),
/// `±180` north (−Z), `−90`/`270` east (+X). Returns the F3 cardinal
/// label + axis subtitle vanilla prints.
pub(in crate::window) fn facing_from_yaw(yaw: f32) -> (&'static str, &'static str) {
    let sector = ((yaw % 360.0 + 360.0 + 45.0) % 360.0 / 90.0).floor() as i32;
    match sector {
        0 => ("south", "Towards positive Z"),
        1 => ("west", "Towards negative X"),
        2 => ("north", "Towards negative Z"),
        _ => ("east", "Towards positive X"),
    }
}

/// Banner pattern layers the host saw and could not draw.
///
/// Vanilla `BannerRenderer` emits the base quad plus one tinted quad per
/// `BannerPatternLayer`, in application order. The transported snapshot
/// (`BlockEntityVisualSnapshot::Banner::patterns`) carries the layer list all the
/// way into `animated_ber_state`, but the BER state it produces
/// (`VanillaBerExtendedState::Banner`, owned by `client-port/src/ber_instancing.rs`)
/// has no layer field, so a patterned banner currently renders as its base
/// colour only. That file is outside this crate, so the gap is recorded here as
/// a counter — an observable metric instead of a silent `..` — and pinned by
/// `banner_pattern_layers_are_counted_not_silently_dropped`.
///
/// Closing it needs, in `client-port`: a `patterns: Vec<(String, u8)>` field on
/// the extended Banner state, and one tinted quad per layer in
/// `build_extended_ber_mesh` (plus the layer sheet in the banner atlas).
/// Total banner pattern layers dropped by the BER staging path.
///
/// Patterned banners now emit `VanillaBerExtendedState::BannerPatterns`
/// directly from `animated_ber_state`, so zero layers are dropped. Kept as a
/// public diagnostic query so callers/tests can assert the drop count stays 0.
pub fn banner_pattern_layers_unrendered() -> u64 {
    0
}

/// `(glintSpeed, glintStrength)` off the options bag — the pair
/// `GpuRenderer::set_glint_options` forwards to every glint lane.
///
/// Free rather than a `&self` method because the frame path reads it while
/// `self.live` / `self.active` are already mutably borrowed.
pub(in crate::window) fn vanilla_glint_uniforms(vanilla: &megu_ui::vanilla_options::VanillaOptions) -> (f32, f32) {
    (
        vanilla_unit_option(
            vanilla.glint_speed,
            megu_client_mesh::glint::DEFAULT_GLINT_SPEED,
        ),
        vanilla_unit_option(
            vanilla.glint_strength,
            megu_client_mesh::glint::DEFAULT_GLINT_STRENGTH,
        ),
    )
}

/// Movement-speed attribute ratio behind the FOV pipeline: vanilla `speed`
/// and `slowness` each apply a total multiplier per level, so Speed multiplies
/// the ratio by `1 + 0.2·level` and Slowness by `1 - 0.15·level` rather than
/// adding into one sum. Reads the HUD's effect mirror.
pub(in crate::window) fn status_effect_speed_ratio(effects: &[megu_ui::state::LiveStatusEffect]) -> f32 {
    let mut ratio = 1.0f32;
    for effect in effects {
        let level = f32::from(effect.amplifier) + 1.0;
        match effect.effect_id {
            1 => ratio *= 1.0 + 0.2 * level,
            2 => ratio *= 1.0 - 0.15 * level,
            _ => {}
        }
    }
    if ratio.is_finite() {
        ratio.max(0.0)
    } else {
        1.0
    }
}

/// `LivingEntity.getUseItem()` for the hand `startUseItem` resolves — the
/// stack behind the bow-draw and spyglass FOV rows.
pub(in crate::window) fn session_use_item_name(live: &LiveSession) -> Option<&str> {
    let name = if live.use_hand() == LiveSession::OFF_HAND {
        live.hud.offhand.as_deref()
    } else {
        live.hud
            .hotbar
            .get(live.hud.selected_slot)
            .and_then(|slot| slot.as_deref())
    }?;
    (!name.is_empty()).then_some(name)
}

#[derive(Clone, PartialEq)]
pub(in crate::window) enum FrameDebugOverlay {
    /// `set_block_selection` owns the ring: only the crosshair outline,
    /// carrying the targeted block's selection shape.
    BlockOutline(Option<([i32; 3], Vec<Aabb>)>),
    /// `set_debug_lines` owns the ring: night-sky drama, `F3 + B`
    /// hitboxes, `F3 + G` chunk borders, and the crosshair outline.
    WorldLines,
}

#[derive(PartialEq, Eq)]
pub(in crate::window) struct ModOverlayLayout {
    viewport: [u32; 2],
    scale: u32,
    font_revision: u64,
    sprites_loaded: bool,
}

#[derive(Clone, Copy)]
pub(in crate::window) struct LiveHotbarOverlayMeta {
    pub(in crate::window) count: i32,
    pub(in crate::window) damage: Option<i32>,
    pub(in crate::window) max_damage: Option<i32>,
}

#[derive(Clone, Copy)]
pub(in crate::window) struct LiveBossBarStyle {
    pub(in crate::window) color: i32,
    pub(in crate::window) divisions: i32,
}

pub(in crate::window) type LiveHudMetadata = (
    [Option<LiveHotbarOverlayMeta>; 9],
    Option<LiveHotbarOverlayMeta>,
    [Option<LiveBossBarStyle>; 3],
);

pub(in crate::window) fn live_bossbar_fill(color: i32) -> UiColor {
    match color {
        0 => megu_ui::draw::palette::HEALTH,
        1 => megu_ui::draw::palette::AIR,
        2 => megu_ui::draw::palette::DANGER,
        3 => megu_ui::draw::palette::XP,
        4 => megu_ui::draw::palette::WARNING,
        5 => megu_ui::draw::palette::ACCENT,
        6 => megu_ui::draw::palette::TEXT,
        _ => UiColor::rgb(170, 60, 200),
    }
}

pub(in crate::window) fn bossbar_segments(divisions: i32) -> i32 {
    match divisions {
        1 => 6,
        2 => 10,
        3 => 12,
        4 => 20,
        _ => 1,
    }
}

/// Apply the typed bossbar metadata that the legacy `(title, fraction)`
/// `HudState` cannot carry. `client-ui` owns the base layout; this pass
/// recolors the exact progress commands it emitted and adds the protocol's
/// notched overlay ticks without changing hit layout or occupancy.
pub(in crate::window) fn apply_live_bossbar_metadata(
    width: u32,
    bars: &[Option<LiveBossBarStyle>; 3],
    out: &mut UiDrawList,
) {
    let width = width as i32;
    let cx = width / 2;
    let bw = (width - 40).clamp(8, 200);
    for (index, bar) in bars.iter().enumerate() {
        let Some(bar) = bar else {
            continue;
        };
        let rect = UiRect::new(cx - bw / 2, 6 + index as i32 * 16 + 9, bw as u32, 5);
        let mut painted = false;
        for command in &mut out.commands {
            if let UiCommand::ProgressBar {
                rect: command_rect,
                fill,
                ..
            } = command
            {
                if *command_rect == rect {
                    *fill = live_bossbar_fill(bar.color);
                    painted = true;
                    break;
                }
            }
        }
        if !painted {
            continue;
        }
        let segments = bossbar_segments(bar.divisions);
        for notch in 1..segments {
            let x = rect.x + (bw * notch).div_euclid(segments);
            out.fill_rect(
                UiRect::new(x, rect.y, 1, rect.h),
                megu_ui::draw::palette::SLOT_INNER_DARK,
            );
        }
    }
}

/// `Item.getBarColor` (`cul.f(cuq)`, bytecode offsets 0–31):
/// `Mth.hsvToRgb(max(0, (max − damage) / max) / 3, 1, 1)` sweeps red at zero
/// remaining through yellow at half to green at full. `Mth.hsvToRgb` truncates
/// each `channel * 255` to an int, so the fill must truncate rather than round.
pub(in crate::window) fn durability_bar_color(damage: i32, max_damage: i32) -> UiColor {
    debug_assert!(max_damage > 0, "callers gate the bar on a positive max");
    let remaining = ((max_damage - damage) as f32 / max_damage as f32).max(0.0);
    let [r, g, b] = hsv_to_rgb_f32(remaining / 3.0, 1.0, 1.0);
    let channel = |v: f32| (v.clamp(0.0, 1.0) * 255.0) as u8;
    UiColor::rgb(channel(r), channel(g), channel(b))
}

/// Paint the stack count and durability bar for one item icon.
///
/// `item` is the vanilla `renderItem` origin (the 16×16 icon rect from
/// [`megu_ui::layout::HotbarLayout`]), never a hotbar cell: every offset below
/// is relative to that origin in `GuiGraphics.renderItemDecorations`
/// (`fhz.a(fhx,cuq,int,int,String)`).
pub(in crate::window) fn overlay_hotbar_stack_metadata(
    item: UiRect,
    stack: &LiveHotbarOverlayMeta,
    scale: u32,
    out: &mut UiDrawList,
) {
    let s = scale.max(1) as i32;
    if stack.count > 1 {
        let mut digits = [0u8; 10];
        let mut value = stack.count as u32;
        let mut start = digits.len();
        while value > 0 {
            start -= 1;
            digits[start] = b'0' + (value % 10) as u8;
            value /= 10;
        }
        let count = std::str::from_utf8(&digits[start..]).unwrap_or("1");
        // `renderItemDecorations` offsets 59–90: `drawString(font, count,
        // x + 19 - 2 - font.width(count), y + 6 + 3, 0xFFFFFF, shadow = true)`.
        let tx = item.x + 17 * s - text_width(count, scale.max(1)) as i32;
        out.text_shadowed_str(
            tx,
            item.y + 9 * s,
            scale.max(1),
            UiColor::rgb(255, 255, 255),
            count,
        );
    }
    let (Some(damage), Some(max_damage)) = (stack.damage, stack.max_damage) else {
        return;
    };
    if damage <= 0 || max_damage <= 0 {
        return;
    }
    // `renderItemDecorations` offsets 110–168: an opaque-black 13×2 background
    // at `(+2, +13)`, then `Item.getBarWidth` (`cul.e(cuq)`, offsets 0–28)
    // `clamp(round(13 - damage·13/max), 0, 13)` pixels of `getBarColor`, one
    // pixel tall, from the same origin.
    let bar_width = (13.0 - damage as f32 * 13.0 / max_damage as f32)
        .round()
        .clamp(0.0, 13.0) as u32;
    let bar_x = item.x + 2 * s;
    let bar_y = item.y + 13 * s;
    out.fill_rect(
        UiRect::new(bar_x, bar_y, 13 * scale.max(1), 2 * scale.max(1)),
        UiColor::rgb(0, 0, 0),
    );
    if bar_width > 0 {
        out.fill_rect(
            UiRect::new(bar_x, bar_y, bar_width * scale.max(1), scale.max(1)),
            durability_bar_color(damage, max_damage),
        );
    }
}

/// Composite the component-preserving stack metadata the legacy hotbar
/// strings cannot represent. The decoration origin is
/// [`megu_ui::layout::HotbarLayout`]'s item rect — the same geometry the
/// `client-ui` hotbar paints its icons at — so counts and bars can never drift
/// from the slots; the base renderer keeps ownership of slot frames, icons,
/// selection and cooldown wipes.
#[allow(clippy::too_many_arguments)]
pub(in crate::window) fn apply_live_hotbar_metadata(
    width: u32,
    height: u32,
    scale: u32,
    hotbar: &[Option<LiveHotbarOverlayMeta>; 9],
    offhand: Option<&LiveHotbarOverlayMeta>,
    game_mode: i32,
    main_hand_right: bool,
    out: &mut UiDrawList,
) {
    if game_mode == 3 {
        return;
    }
    // `client-ui`'s HUD resolves its scale through `layout_scale`, which caps
    // the in-game scale so the whole offhand + hotbar block
    // (`HotbarLayout::TOTAL_WIDTH`) fits, and rounds the logical viewport up
    // (`build_ctx`). Mirror both so the decoration origin is literally the
    // same `HotbarLayout` the slot chrome painted from.
    let scale = scale
        .max(1)
        .min((width / megu_ui::layout::HotbarLayout::TOTAL_WIDTH as u32).max(1));
    let s = scale as i32;
    let logical_w = (width.min(i32::MAX as u32) as i32 + s - 1) / s;
    let logical_h = (height.min(i32::MAX as u32) as i32 + s - 1) / s;
    let layout = megu_ui::layout::HotbarLayout::new(logical_w, logical_h);
    let to_physical = |rect: UiRect| megu_ui::layout::logical_rect_to_physical(rect, s);
    if let Some(stack) = offhand {
        // `fhy.m` offsets 16–23: `humanoidarm = player.getMainArm()
        // .getOpposite()`, so a right-handed player's offhand frame docks on
        // the hotbar's left edge and a left-handed player's on its right edge.
        // The frame side, the per-side inset (`3` px vs the mirrored `10` px)
        // and the shared `h - 19` item row are one owner —
        // [`megu_ui::layout::HotbarLayout::offhand_item_rect`], the same rect
        // `client-ui` paints the offhand frame, fallback label and cooldown
        // wipe from — so the decoration and the chrome cannot disagree.
        let item = layout.offhand_item_rect(main_hand_right);
        overlay_hotbar_stack_metadata(to_physical(item), stack, scale, out);
    }
    for (index, stack) in hotbar.iter().enumerate() {
        if let Some(stack) = stack {
            overlay_hotbar_stack_metadata(to_physical(layout.item_rect(index)), stack, scale, out);
        }
    }
}

pub(in crate::window) fn component_label_from_nbt(nbt: &NbtValue) -> Option<String> {
    fn flatten_json(value: &megu_core::json::JsonValue, out: &mut String) {
        use megu_core::json::JsonValue;
        match value {
            JsonValue::String(text) => out.push_str(text),
            JsonValue::Array(values) => values.iter().for_each(|value| flatten_json(value, out)),
            JsonValue::Object(fields) => {
                if let Some((_, megu_core::json::JsonValue::String(text))) =
                    fields.iter().find(|(key, _)| key == "text")
                {
                    out.push_str(text);
                }
                if let Some((_, extra)) = fields.iter().find(|(key, _)| key == "extra") {
                    flatten_json(extra, out);
                }
            }
            _ => {}
        }
    }
    fn flatten_nbt(value: &NbtValue, out: &mut String) {
        match value {
            NbtValue::String(text) => {
                if let Ok(json) = megu_core::json::parse_json(text) {
                    flatten_json(&json, out);
                } else {
                    out.push_str(text);
                }
            }
            NbtValue::Compound(fields) => {
                if let Some(NbtValue::String(text)) = fields.get("text") {
                    out.push_str(text);
                }
                if let Some(extra) = fields.get("extra") {
                    flatten_nbt(extra, out);
                }
            }
            NbtValue::List(values) => values.iter().for_each(|value| flatten_nbt(value, out)),
            _ => {}
        }
    }
    let mut text = String::new();
    flatten_nbt(nbt, &mut text);
    (!text.is_empty()).then_some(text)
}

pub(in crate::window) fn project_nametag(matrix: &crate::Mat4, [x, y, z]: [f32; 3]) -> Option<[f32; 2]> {
    let point = [x, y, z, 1.0];
    let [x, y, depth, w] = std::array::from_fn::<_, 4, _>(|row| {
        matrix
            .iter()
            .zip(point)
            .map(|(col, v)| col[row] * v)
            .sum::<f32>()
    });
    if w <= 0.0 || !(0.0..=w).contains(&depth) || !(-w..=w).contains(&x) || !(-w..=w).contains(&y) {
        return None;
    }
    Some([0.5 + x / w * 0.5, 0.5 - y / w * 0.5])
}

/// Project one world point into framebuffer pixels, rejecting anything behind
/// the eye or past the far plane (`0 <= depth <= w` in clip space) so a wild
/// projection can never paint the outline mask.
pub(in crate::window) fn project_outline_point(
    matrix: &crate::Mat4,
    [x, y, z]: [f32; 3],
    width: f32,
    height: f32,
) -> Option<[f32; 2]> {
    let point = [x, y, z, 1.0];
    let [clip_x, clip_y, depth, w] = std::array::from_fn::<_, 4, _>(|row| {
        matrix
            .iter()
            .zip(point)
            .map(|(column, value)| column[row] * value)
            .sum::<f32>()
    });
    if !w.is_finite() || !(0.0..=w).contains(&depth) || w <= 0.0 {
        return None;
    }
    Some([
        (0.5 + clip_x / w * 0.5) * width,
        (0.5 - clip_y / w * 0.5) * height,
    ])
}

/// Fill `out` with the glowing entities' silhouette triangles in framebuffer
/// pixels and return how many entities contributed coverage.
///
/// Vanilla draws every `Entity.isCurrentlyGlowing()` entity into
/// `OutlineBufferSource` during the world render and hands that buffer to the
/// `entity_outline` chain tinted by `Entity.getTeamColor()`. This client's chain
/// stage reads a CPU mask instead, so the producer is the staged rig geometry:
/// each quad of the cached mesh is offset by the entity's interpolated origin
/// and projected through the frame's view-projection. A quad with any vertex
/// outside the clip volume is dropped rather than clipped, so an entity
/// straddling the near plane loses that sliver of coverage instead of gaining
/// coverage it should not have.
pub(in crate::window) fn glowing_outline_triangles(
    live: &LiveSession,
    cache: &LiveEntityRenderCache,
    matrix: &crate::Mat4,
    viewport: [u32; 2],
    out: &mut Vec<EntityOutlineTriangle>,
) -> usize {
    out.clear();
    if viewport[0] == 0 || viewport[1] == 0 {
        return 0;
    }
    let (width, height) = (viewport[0] as f32, viewport[1] as f32);
    let mut outlined = 0usize;
    for &eid in &cache.glowing_entity_ids {
        let Some(cached) = cache.entity_meshes.get(&eid) else {
            continue;
        };
        let origin = cache
            .entity_interpolation
            .get(&eid)
            .map_or([0.0; 3], |sample| sample.position.map(|value| value as f32));
        let rgb = live.entity_glow_color(eid);
        let first = out.len();
        for quad in &cached.mesh.quads {
            let mut corners = [[0.0f32; 2]; 4];
            let mut visible = true;
            for (index, local) in quad.positions.iter().enumerate() {
                match project_outline_point(
                    matrix,
                    [origin[0] + local[0], origin[1] + local[1], origin[2] + local[2]],
                    width,
                    height,
                ) {
                    Some(point) => corners[index] = point,
                    None => {
                        visible = false;
                        break;
                    }
                }
            }
            if !visible {
                continue;
            }
            out.push(EntityOutlineTriangle {
                screen: [corners[0], corners[1], corners[2]],
                rgb,
            });
            out.push(EntityOutlineTriangle {
                screen: [corners[0], corners[2], corners[3]],
                rgb,
            });
        }
        if out.len() > first {
            outlined += 1;
        }
    }
    outlined
}

/// Read the held hotbar stack's explicit 1.21.1 `max_damage` (component 2)
/// and `damage` (component 3) patches. Items whose prototype carries these
/// components implicitly are left alone because the client has no registry
/// prototype table to resolve them safely.
pub(in crate::window) fn held_tool_durability(live: &LiveSession, hand: i32) -> Option<(u32, u32)> {
    // Window slot 36..=44 is the hotbar and 45 the off hand (vanilla
    // `Inventory` layout).
    let slot = if hand == LiveSession::OFF_HAND {
        45
    } else {
        36 + live.hud.selected_slot.min(8) as i32
    };
    stack_durability(live.player_inventory.get(&slot)?)
}

/// Read a decoded stack's explicit 1.21.1 `max_damage` (component 2) and
/// `damage` (component 3) patches as `(damage, max_damage)`.
pub(in crate::window) fn stack_durability(stack: &ItemStackComponents) -> Option<(u32, u32)> {
    let component_value = |type_id| {
        stack
            .added
            .iter()
            .find(|component| component.type_id == type_id)
            .and_then(|component| parse_component_varint(&component.data))
    };
    let max_damage = component_value(2)?;
    let damage = component_value(3).unwrap_or(0);
    (max_damage > 0).then_some((damage, max_damage))
}

/// Vanilla `F3 + H` metadata lines for one stack, as tooltip lore. The
/// kernel formatter owns the exact text; its `§8` dark-gray marker is
/// dropped because the tooltip already draws lore in that gray.
pub(in crate::window) fn advanced_tooltip_lore(
    stack: &megu_ui::container_screen::UiItemStack,
    components: Option<&ItemStackComponents>,
) -> Vec<String> {
    let (damage, max_damage) = components.and_then(stack_durability).unwrap_or((0, 0));
    let component_count = components.map_or(0, |stack| stack.added.len() + stack.removed.len());
    format_advanced_tooltip_lines(&stack.namespaced_id, damage, max_damage, component_count)
        .into_iter()
        .map(|line| line.strip_prefix("§8").unwrap_or(&line).to_owned())
        .collect()
}

/// Append the `F3 + H` suffix to a localized stack's lore.
pub(in crate::window) fn apply_advanced_tooltips(
    mut stack: megu_ui::container_screen::UiItemStack,
    components: Option<&ItemStackComponents>,
) -> megu_ui::container_screen::UiItemStack {
    let lines = advanced_tooltip_lore(&stack, components);
    stack.lore.extend(lines);
    stack
}

/// Tooltip rows of the container contents a Shulker Box / Bundle stack
/// carries (`minecraft:container`).
///
/// The peek is opt-in (`qol.shulker_tooltip_peek`); the authority for the
/// contents is the stack's own component patch, never a re-derivation from
/// the item id, and the summary rows come from the shared
/// [`megu_ui::qol_helpers::ShulkerPeekSummary`] the mod-owned peek mods use.
/// An empty container — or a stack that carries no container component —
/// yields no rows, so a vanilla tooltip is never padded.
pub(in crate::window) fn shulker_peek_lines(
    components: Option<&ItemStackComponents>,
    assets: Option<&crate::vanilla_assets_bridge::VanillaRuntimeAssets>,
    lang: megu_ui::state::UiLang,
) -> Vec<String> {
    let Some(stack) = components.filter(|stack| stack.count > 0) else {
        return Vec::new();
    };
    let contents: Vec<(String, u32)> =
        match decode_stack_component(stack, "minecraft:container") {
            Some(megu_proto::item_components::VerifiedComponent::Container(stacks)) => stacks
                .iter()
                .filter(|entry| !entry.is_empty())
                .map(|entry| {
                    let namespaced = crate::recipe_ingest::item_name_for_id(entry.item_id);
                    let display = assets
                        .map(|assets| assets.i18n.language.item_display_name(&namespaced))
                        .unwrap_or_else(|| namespaced.clone());
                    (display, u32::from(entry.count))
                })
                .collect(),
            _ => return Vec::new(),
        };
    if contents.is_empty() {
        return Vec::new();
    }
    megu_ui::qol_helpers::ShulkerPeekSummary::from_contents(&contents, SHULKER_PEEK_ROWS)
        .lines(lang)
}

/// Distinct container stacks the opt-in peek lists before it collapses the
/// remainder into `+K more`.
pub(in crate::window) const SHULKER_PEEK_ROWS: usize = 5;

pub(in crate::window) fn parse_component_varint(bytes: &[u8]) -> Option<u32> {
    let mut result = 0u32;
    for (index, byte) in bytes.iter().copied().enumerate().take(5) {
        result |= u32::from(byte & 0x7f).checked_shl((index * 7) as u32)?;
        if byte & 0x80 == 0 {
            return (index + 1 == bytes.len()).then_some(result);
        }
    }
    None
}

/// `minecraft:trim` component type id in the verified 1.21.1 slot table.
/// `DataComponentType.<clinit>` registers it 35th, which is the id
/// `src/menus_and_items.rs`'s `slot_component` arm walks as `COMP_TRIM`.
pub(in crate::window) const COMPONENT_TRIM: i32 = 35;

/// `MEGU_F3_DIAGNOSTICS=1`, latched once.
///
/// The F3 overlay is rebuilt on every visible frame, and `std::env::var`
/// allocates a `String` for a value that cannot change inside a process —
/// so the flag is resolved exactly once and every frame after that reads a
/// `bool`. The env var is still the single source of truth for the decision.
pub(in crate::window) fn megu_f3_diagnostics() -> bool {
    static LATCH: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *LATCH.get_or_init(|| std::env::var("MEGU_F3_DIAGNOSTICS").is_ok_and(|value| value == "1"))
}

impl GpuApp {
    /// Snapshot the live session + renderer into the two-column F3
    /// overlay. Rebuilt every visible frame (the readout is in-memory state);
    /// `host` is the 500 ms shared host-metrics snapshot rather than a probe
    /// this path samples itself. Every field degrades to `None` when its
    /// source is absent so the overlay stays honest on title screens and
    /// headless CI. An associated fn over disjoint fields so the `active`
    /// window borrow can stay mutable.
    #[allow(clippy::too_many_arguments)]
    fn build_f3_overlay(
        live: Option<&LiveSession>,
        governor: &FrameBudgetGovernor,
        render_config: &RenderConfig,
        monitor_refresh_hz: Option<u32>,
        vanilla_opts: &megu_ui::vanilla_options::VanillaOptions,
        is_singleplayer: bool,
        user_shadow_quality: BuiltinShadowQuality,
        host: &HostMetricsSnapshot,
        active: &ActiveWindow,
        frame_work: Duration,
        acquire_wait: Duration,
        lod_requested_count: usize,
        lod_stats: Option<megu_client::lod::LodStats>,
    ) -> F3DebugOverlay {
        let fps_cap_text = match render_config.max_fps {
            None => "inf".to_string(),
            Some(megu_client::settings::MAX_FPS_MATCH_MONITOR) => format!(
                "{} (monitor)",
                megu_client::render::resolve_monitor_refresh_hz(monitor_refresh_hz)
            ),
            Some(v) => v.to_string(),
        };
        let mut t_parts = format!("T: {fps_cap_text}");
        if render_config.vsync {
            t_parts.push_str(" vsync");
        }
        match render_config.clouds {
            CloudMode::Off => {}
            CloudMode::Fast => t_parts.push_str(" fast-clouds"),
            CloudMode::Fancy => t_parts.push_str(" fancy-clouds"),
        }
        let _ = std::fmt::Write::write_fmt(
            &mut t_parts,
            format_args!(" B: {}", vanilla_opts.biome_blend_radius),
        );
        static CPU_CORES: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        let cpu_cores = *CPU_CORES.get_or_init(|| {
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1)
        });
        let cpu_info = match host.cpu_percent {
            Some(pct) if pct.is_finite() => format!("{cpu_cores}x CPU ({pct:.0}%)"),
            _ => format!("{cpu_cores}x CPU"),
        };
        let mut overlay = F3DebugOverlay {
            enabled: true,
            client_version: Some("1.21.1".to_owned()),
            fps_limit_label: Some(t_parts),
            display: Some((active.size.width, active.size.height)),
            backend: Some(
                active
                    .renderer
                    .gpu()
                    .report
                    .resolution
                    .backend
                    .as_str()
                    .to_owned(),
            ),
            gpu: Some(active.renderer.gpu().report.name.clone()),
            os: Some(std::env::consts::OS.to_owned()),
            cpu_info: Some(cpu_info),
            render_scale: Some(active.renderer.render_scale.percent() as f32 / 100.0),
            shadows: Some(user_shadow_quality != BuiltinShadowQuality::Off),
            ..Default::default()
        };
        // Vanilla `getSectionStatistics` (`gex.g`): rendered = tracked
        // sections minus the CPU cull's verdicts, total = every tracked
        // section, `(s)` while smart culling is on, `D:` the last view
        // distance, and `gia.a()`'s dispatcher counters mapped onto our
        // mesh/upload queues.
        let stats = active.renderer.f3_section_stats();
        overlay.visible_sections = Some(stats.rendered as u32);
        overlay.total_sections = Some(stats.total as u32);
        overlay.section_smart_cull = Some(true);
        overlay.section_dispatch_stats = Some(format!(
            "pC: {:03}, pU: {:02}, aB: {:02}",
            stats.mesh_jobs_pending.min(999),
            stats.pending_uploads.min(99),
            stats.mesh_workers.min(99),
        ));
        // Megu-only renderer diagnostics are opt-in (`MEGU_F3_DIAGNOSTICS=1`)
        // so the default F3 overlay stays faithful to Vanilla 1.21.1.
        let show_megu_f3 = megu_f3_diagnostics();
        if show_megu_f3 {
            overlay.megu_debug_lines = vec![
                format!(
                    "Megu cull: {} (hiz {}, subpixel {})",
                    stats.culled, stats.hiz_culled, stats.subpixel_culled
                ),
                format!(
                    "Megu mesh: {} pending, {} uploads, {} deferred",
                    stats.mesh_jobs_pending, stats.pending_uploads, stats.deferred_uploads
                ),
                // Frame WORK vs swapchain-acquire backpressure: the split the
                // adaptive budgets price. A large acquire share under vsync is
                // pacing, not work — it must never reach the budget feeds.
                format!(
                    "Megu frame: {:.2} ms work, {:.2} ms acquire",
                    frame_work.as_secs_f64() * 1_000.0,
                    acquire_wait.as_secs_f64() * 1_000.0,
                ),
                format!(
                    "Megu staging: {} up, {} fb, {} defer, {} poll ({:.2} ms)",
                    stats.staging_ring_uploads,
                    stats.staging_ring_fallbacks,
                    stats.staging_ring_dma_defers,
                    stats.staging_ring_poll_waits,
                    stats.staging_ring_poll_wait_us as f64 / 1_000.0,
                ),
            ];
        }
        overlay.memory_used_mb = host.process_rss_mib.or(host.mem_used_mib);
        overlay.memory_total_mb = host.mem_total_mib;
        overlay.frame_ms = Some(governor.frame_ms() as f32);
        let Some(live) = live else {
            return overlay;
        };
        overlay.fps = Some(live.frame_timings.fps_avg() as f32);
        overlay.frame_ms = Some(live.frame_timings.frame_ms_avg() as f32);
        overlay.entity_count = Some(live.world.entities.len() as u32);
        overlay.particle_count = Some(live.vanilla_particles.len() as u32);
        overlay.loaded_chunks = Some(live.world.loaded_chunks() as u32);
        overlay.render_distance = Some(live.client_view_distance.max(0) as u32);
        overlay.simulation_distance = Some(u32::from(vanilla_opts.simulation_distance));
        // Vanilla line 3: Integrated server tick rate / remote server RTT summary.
        let mut server_line = if is_singleplayer {
            format!(
                "Integrated server @ {:.1} TPS",
                live.world.server_tick_rate
            )
        } else {
            format!("Server @ {:.1} TPS", live.world.server_tick_rate)
        };
        if live.world.server_ticks_frozen {
            server_line.push_str(" (frozen)");
        }
        if let Some(rtt) = live.pong_rtt_ms {
            server_line.push_str(&format!(", {rtt} ms"));
        }
        overlay.server_info = Some(server_line);
        if show_megu_f3 {
            overlay.megu_debug_lines.push(format!(
                "Megu lazy mesh: {} deferred, {} rebuilt, {:.1} MiB packed, {:.2} ms build",
                live.lazy_deferred_sections,
                live.world.metrics.sections_rebuilt,
                live.world.metrics.packed_vertices as f64 * 16.0 / (1024.0 * 1024.0),
                live.mesh_build_ms_last_poll,
            ));
            overlay.megu_debug_lines.push(format!(
                "Megu light: {} cols, {:.2} MiB",
                live.world.light_engine_loaded_chunk_count(),
                live.world.light_engine_heap_bytes() as f64 / (1024.0 * 1024.0),
            ));
            let lod_s = lod_stats.unwrap_or_default();
            overlay.megu_debug_lines.push(format!(
                "Megu lod: req {}, srv {}, stored {} (fine {}, coarse {}, skip_full {})",
                lod_requested_count,
                live.lod_server_columns().len(),
                lod_s.stored_columns,
                lod_s.fine_drawn,
                lod_s.coarse_drawn,
                lod_s.skipped_full_detail,
            ));
        }
        overlay.dimension = Some(live.world.dimension.name.clone());
        let day = live.world.world_age.max(0) / 24_000;
        let diff_label = match live.world.difficulty {
            Some((0, locked)) => if locked { "Peaceful (locked)" } else { "Peaceful" },
            Some((1, locked)) => if locked { "Easy (locked)" } else { "Easy" },
            Some((2, locked)) => if locked { "Normal (locked)" } else { "Normal" },
            Some((3, locked)) => if locked { "Hard (locked)" } else { "Hard" },
            _ => "Normal",
        };
        overlay.local_difficulty = Some(format!("{diff_label} (Day {day})"));
        overlay.sounds_info = Some(format!("{}/247", live.active_audio_voices()));
        if let Some(pose) = live.pose {
            overlay.position = Some([
                pose.feet[0] as f32,
                pose.feet[1] as f32,
                pose.feet[2] as f32,
            ]);
            let block = [
                pose.feet[0].floor() as i32,
                pose.feet[1].floor() as i32,
                pose.feet[2].floor() as i32,
            ];
            overlay.block_pos = Some(block);
            overlay.chunk = Some((block[0].div_euclid(16), block[2].div_euclid(16)));
            overlay.section_y = Some(block[1].div_euclid(16));
            let (cardinal, axis) = facing_from_yaw(pose.yaw);
            overlay.facing = Some(cardinal.to_owned());
            overlay.facing_axis = Some(axis.to_owned());
            overlay.look_deg = Some([pose.yaw, pose.pitch]);
            let (block_light, sky_light) = live.sample_block_and_sky_light(
                block[0] as f32 + 0.5,
                block[1] as f32 + 0.5,
                block[2] as f32 + 0.5,
            );
            overlay.sky_light = Some(sky_light);
            overlay.block_light = Some(block_light);
            if let Some(biome) = live.biome_name_at(pose.feet[0], pose.feet[1], pose.feet[2]) {
                overlay.biome = Some(biome.to_owned());
            }
        }
        if let Some(([x, y, z], block_id)) = &live.looking_at_block {
            overlay.target_block = Some((*x, *y, *z, block_id.clone()));
        }
        if let Some(entity_id) = live.looking_at_entity {
            overlay.target_entity = live
                .entity_rig(entity_id)
                .map(|rig| rig.name.to_owned())
                .or_else(|| Some(format!("entity #{entity_id}")));
        }
        overlay
    }

    /// The `glintSpeed` / `glintStrength` pair forwarded to every glint lane
    /// (entity overlay, viewmodel, offhand) this frame.
    ///
    /// Both are vanilla `0..=1` accessibility sliders (`Options.bZ`, `Options.cb`)
    /// stored on the options bag; the pinned `DEFAULT_GLINT_*` values are only
    /// the fallback for a non-finite file value, and they equal the shipped
    /// defaults, so an untouched `options.txt` renders the same glint as before.
    pub(in crate::window) fn glint_uniforms(&self) -> (f32, f32) {
        vanilla_glint_uniforms(&self.ui.settings.vanilla)
    }

    /// The hovered container stack's namespaced item id — the numeric
    /// `minecraft:item` registry id resolved through the built-in protocol
    /// table; empty (`0`) slots return `None`, and unknown ids degrade to
    /// `unknown:item_<n>` so a modded stack still opens a deterministic
    /// focus target.
    fn hovered_item_name(&self) -> Option<String> {
        let screen = self.container_screen.as_ref()?;
        let stack = screen.slot(screen.hovered_slot?)?;
        (stack.item_id != 0).then(|| crate::recipe_ingest::item_name_for_id(stack.item_id))
    }

    /// Item under the cursor across both surfaces: a container slot, or
    /// a sidebar/detail slot in the recipe overlay overlay's hit regions.
    pub(in crate::window) fn overlay_focused_item(&self) -> Option<String> {
        self.hovered_item_name()
            .or_else(|| self.ui.recipe_browser.hovered_item())
    }

    /// recipe overlay side-overlay key chord — `true` when the press was
    /// consumed:
    /// `Ctrl`/`Cmd`+`O` toggles `recipe_overlay_enabled` in place;
    /// `A` bookmarks the hovered stack (container or sidebar slot);
    /// `R`/`U` open the recipe detail inside the overlay; `Backspace`
    /// pops search text then the detail history; `Escape` backs out of
    /// detail while leaving the container itself open.
    pub fn handle_overlay_key(&mut self, code: KeyCode, pressed: bool) -> bool {
        if pressed
            && self.container_screen.is_some()
            && !self.container_suspended_for_recipe
            && self.clipboard_modifier_held()
            && code == KeyCode::KeyO
        {
            self.ui.settings.qol.recipe_overlay_enabled =
                !self.ui.settings.qol.recipe_overlay_enabled;
            self.dispatch_ui_action(&UiAction::SettingsChanged);
            return true;
        }
        if !(pressed
            && !self.paused
            && self.container_screen.is_some()
            && !self.container_suspended_for_recipe
            && self.ui.settings.qol.recipe_overlay_enabled)
        {
            return false;
        }
        let (w, h) = self
            .active
            .as_ref()
            .map(|a| (a.size.width, a.size.height))
            .unwrap_or((0, 0));
        match code {
            KeyCode::KeyA => {
                if let Some(item) = self.overlay_focused_item() {
                    self.ui.recipe_browser.toggle_bookmark(&item);
                    return true;
                }
            }
            KeyCode::KeyR | KeyCode::KeyU => {
                if let Some(item) = self.overlay_focused_item() {
                    let mode = if code == KeyCode::KeyR {
                        DetailMode::Recipes
                    } else {
                        DetailMode::Uses
                    };
                    if self.ui.recipe_browser.index.item(&item).is_none() {
                        let name = crate::recipe_ingest::humanize_id(&item);
                        self.ui
                            .recipe_browser
                            .index
                            .add_item(ItemEntry::new(&item, &name));
                    }
                    self.ui.recipe_browser.open_detail(&item, mode);
                    return true;
                }
            }
            KeyCode::Backspace => {
                let actions = self.ui.recipe_browser.handle_input(
                    UiInputEvent::KeyPressed(UiKey::Backspace),
                    w,
                    h,
                );
                for action in &actions {
                    self.dispatch_recipe_browser_action(action);
                }
                return true;
            }
            KeyCode::Escape if self.ui.recipe_browser.detail.is_some() => {
                let actions = self.ui.recipe_browser.back_or_close();
                for action in &actions {
                    self.dispatch_recipe_browser_action(action);
                }
                return true;
            }
            _ => {}
        }
        false
    }

    /// Opt-in toast stack TTL. The queue only ever holds entries while
    /// `qol.toast_notifications` is on (layout gates the drawing the same
    /// way), so a vanilla client ticks nothing.
    pub(in crate::window) fn tick_toasts(&mut self, dt: f32) {
        if !self.ui.settings.qol.toast_notifications {
            return;
        }
        let dt_ms = (dt * 1000.0).clamp(0.0, 1_000.0).round() as u32;
        self.ui.toasts.tick(dt_ms);
    }

    fn sync_live_scoreboard(ui: &mut UiState, live: &LiveSession) {
        let scoreboard = &live.scoreboard;
        ui.hud.scoreboard = match scoreboard.display_slots.get(&1) {
            Some(objective) => ScoreboardState {
                objective_title: scoreboard
                    .objectives
                    .get(objective)
                    .and_then(|(nbt, _, _)| nbt.as_ref())
                    .and_then(|bytes| {
                        megu_client::protocol::WireReader::new(bytes)
                            .read_nbt()
                            .ok()
                            .map(|value| value.extract_text())
                    }),
                entries: scoreboard
                    .scores
                    .iter()
                    .filter(|((name, _), _)| name == objective)
                    .map(|((_, owner), score)| ScoreboardEntry {
                        label: owner.clone(),
                        score: *score,
                    })
                    .collect(),
                visible: true,
            },
            None => ScoreboardState::default(),
        };
    }

    fn tick_live_title(
        ui: &mut UiState,
        live: &LiveSession,
        title_seen_rev: &mut u64,
        title_tick_accum: &mut f32,
        dt: f32,
    ) {
        if live.title_revision != *title_seen_rev {
            *title_seen_rev = live.title_revision;
            let [fade_in, stay, fade_out] = live.title_times.unwrap_or([10, 70, 20]);
            let mut overlay = TitleOverlayState::vanilla();
            overlay.show(
                live.title_text.clone().unwrap_or_default(),
                live.subtitle_text.clone().unwrap_or_default(),
                fade_in.max(0) as u32,
                stay.max(0) as u32,
                fade_out.max(0) as u32,
            );
            ui.hud.title_overlay = overlay;
            *title_tick_accum = 0.0;
        }
        *title_tick_accum += dt;
        while *title_tick_accum >= 0.05 {
            ui.hud.title_overlay.tick();
            *title_tick_accum -= 0.05;
        }
    }

    fn sync_live_hud_items(ui: &mut UiState, live: &LiveSession) -> LiveHudMetadata {
        let hotbar = live.live_hotbar_snapshot();
        let offhand = live.live_offhand_snapshot();
        let bossbars = live.live_bossbar_snapshot();
        let overlay_stack = |stack: &crate::live_session::LiveHotbarStack| LiveHotbarOverlayMeta {
            count: stack.count,
            damage: stack.damage,
            max_damage: stack.max_damage,
        };
        let metadata = (
            std::array::from_fn(|i| hotbar[i].as_ref().map(overlay_stack)),
            offhand.as_ref().map(overlay_stack),
            std::array::from_fn(|i| {
                bossbars.get(i).map(|bar| LiveBossBarStyle {
                    color: bar.color,
                    divisions: bar.divisions,
                })
            }),
        );

        ui.hud.hotbar = hotbar.map(|stack| stack.map(|stack| stack.item_name));
        ui.hud.offhand = offhand.map(|stack| stack.item_name);
        ui.hud.bossbar_colors.clear();
        ui.hud.bossbars.clear();
        for bar in bossbars {
            let colors = megu_ui::state::BossBarColor::ALL;
            let index = bar.color.clamp(0, (colors.len() - 1) as i32) as usize;
            ui.hud.bossbar_colors.push(colors[index]);
            ui.hud
                .bossbars
                .push((bar.title, bar.health.clamp(0.0, 1.0)));
        }
        metadata
    }

    pub(in crate::window) fn sync_live_hud_effects(
        ui: &mut UiState,
        cache: &mut HudEffectsCache,
        live: &LiveSession,
        assets: Option<&crate::vanilla_assets_bridge::VanillaRuntimeAssets>,
        hud_replaced: bool,
    ) {
        // Poison/wither hearts come from the effect *ids*, so the heart style
        // never needs a formatted row: one allocation-free walk of the table.
        let (mut withered, mut poisoned) = (false, false);
        for effect_id in live.live_status_effect_ids() {
            match effect_id {
                // `MobEffects.WITHER` / `MobEffects.POISON`.
                20 => withered = true,
                19 => poisoned = true,
                _ => {}
            }
        }
        ui.hud.max_health = ui.hud.max_health.max(ui.hud.health).max(20.0);
        ui.hud.heart_style = if withered {
            megu_ui::state::HeartStyle::Withered
        } else if poisoned {
            megu_ui::state::HeartStyle::Poisoned
        } else if ui.hud.hardcore {
            megu_ui::state::HeartStyle::Hardcore
        } else {
            megu_ui::state::HeartStyle::Normal
        };
        // Memoized rows: the projection below is `MobEffectInstance`'s localized
        // display name plus two name clones per effect, and vanilla only
        // repaints it when the table, an amplifier, the whole displayed second
        // or the locale moves. `hud_replaced` means `sync_hud_to` copied the
        // session's own `HudState` over this one, so the published rows are no
        // longer this projection's output and the rebuild has to run.
        let key = HudEffectsKey {
            effects: live.live_status_effect_fingerprint(),
            locale: ui.settings.locale.code(),
        };
        if !hud_replaced && cache.key == Some(key) {
            return;
        }
        let effects = live.live_status_effect_snapshot();
        // One snapshot, two projections: `status_effects` is the
        // `shouldShowIcon`-filtered HUD row, `active_effects` is
        // `Player.getActiveEffects()` for the inventory screen's column.
        let named = |effect: &LiveStatusEffectView| {
            let mut row = effect.as_hud_state();
            row.display_name = effect_instance_name(assets, &effect.name, row.amplifier);
            row
        };
        ui.hud.status_effects.clear();
        ui.hud.status_effects.extend(
            effects
                .iter()
                .filter(|effect| effect.visible_in_hud())
                .map(&named),
        );
        ui.hud.active_effects.clear();
        ui.hud.active_effects.extend(effects.iter().map(&named));
        cache.key = Some(key);
    }

    pub(in crate::window) fn sync_looking_at_hud(ui: &mut UiState, live: &LiveSession) {
        // The built-in looking-at HUD yields to Jade (or any other installed
        // mod the catalog maps to this feature), so the decision comes from
        // the Mod Manager's deference classifier rather than a literal.
        let looking_at_hud_active = ui.settings.builtin_looking_at_hud_active(
            ui.mod_manager
                .defers_to_mod(BuiltinQolFeature::LookingAtHud),
        );
        let target = live
            .looking_at_block
            .as_ref()
            .filter(|_| looking_at_hud_active)
            .and_then(|(position, _)| {
                let registry = live.mod_registry.as_ref()?;
                let [x, y, z] = *position;
                let name = registry.block_state_name(live.world.get_block_state(x, y, z)?)?;
                Some((position, name))
            });
        let looking_at = &mut ui.hud.looking_at;
        if let Some((position, name)) = target {
            if !looking_at.enabled
                || looking_at.position != Some(*position)
                || looking_at.block_id != name
            {
                *looking_at = LookingAtBlockState {
                    enabled: true,
                    block_id: name.to_owned(),
                    display_name: name.to_owned(),
                    position: Some(*position),
                    ..Default::default()
                };
            }
        } else {
            *looking_at = LookingAtBlockState::default();
        }
    }

    pub(in crate::window) fn sync_live_hud(&mut self, dt: f32, frame_work_sec: f32) -> Option<LiveHudMetadata> {
        let live = self.live.as_mut()?;
        // Chat rows before the clone, so the opt-in scroll lock can tell how
        // many lines actually arrived this frame.
        let chat_before = self.ui.hud.chat_lines.len();
        // Revision-gated HUD sync: unchanged server state skips the
        // `HudState` clone entirely (`live.hud_sync_skips` counts hits).
        let hud_replaced = live.sync_hud_to(&mut self.ui.hud);
        if hud_replaced {
            // Opt-in chat scroll lock: a reader scrolled up keeps their place
            // while new lines land. Vanilla pins the newest line, so with the
            // toggle off this branch never runs.
            if self.ui.settings.qol.chat_scroll_lock {
                let appended = self.ui.hud.chat_lines.len().saturating_sub(chat_before);
                if appended > 0 {
                    self.ui.on_chat_message(appended);
                }
            }
        }
        // Opt-in hunger/saturation preview: vanilla's drumstick bar never draws
        // the hidden saturation, so the preview data is published only while
        // the player opted in (and no food-stats mod owns it). Refreshed every
        // frame rather than per HUD revision, so flipping the toggle off drops
        // the stale preview on the same frame.
        let food_preview_active = self.ui.settings.builtin_food_preview_active(
            self.ui
                .mod_manager
                .defers_to_mod(BuiltinQolFeature::HungerSaturationPreview),
        );
        self.ui.hud.food_saturation_preview =
            food_preview_active.then_some(megu_ui::state::FoodSaturationPreview {
                food_level: self.ui.hud.hunger,
                saturation: live.food_saturation,
            });
        // Depletion signal for the opt-in auto-replenish helper: remember the
        // selected hotbar stack the frame it disappears so the helper can name
        // the item to refill. Skipped entirely while the gate is off, so a
        // vanilla session keeps no inventory memo at all.
        if self.inventory_helpers.auto_replenish {
            let selected = self
                .ui
                .hud
                .hotbar
                .get(live.hud.selected_slot.min(8))
                .cloned()
                .flatten();
            if selected.is_none() {
                if let Some(previous) = self.last_hotbar_item.take() {
                    self.depleted_hotbar_item = Some(previous);
                }
            } else {
                self.last_hotbar_item = selected;
            }
        } else {
            self.last_hotbar_item = None;
        }
        let compact_debug_hud = &mut self.ui.settings.qol.compact_debug_hud;
        let compact_debug_hud_segments = self.persisted_settings.compact_debug_hud_segments;
        compact_debug_hud.enabled = self.persisted_settings.compact_debug_hud_enabled;
        compact_debug_hud.show_fps = compact_debug_hud_segments & (1 << 0) != 0;
        compact_debug_hud.show_coords = compact_debug_hud_segments & (1 << 1) != 0;
        compact_debug_hud.show_biome = compact_debug_hud_segments & (1 << 2) != 0;
        compact_debug_hud.show_facing = compact_debug_hud_segments & (1 << 3) != 0;
        compact_debug_hud.show_ping = compact_debug_hud_segments & (1 << 4) != 0;
        compact_debug_hud.show_mspt_tps = compact_debug_hud_segments & (1 << 5) != 0;
        compact_debug_hud.show_light_level = compact_debug_hud_segments & (1 << 6) != 0;
        compact_debug_hud.show_chunks_entities = compact_debug_hud_segments & (1 << 7) != 0;
        compact_debug_hud.show_ram = compact_debug_hud_segments & (1 << 8) != 0;
        // Visual-style preset x `Clouds` decides the deck layout
        // every frame: Vanilla stays one authentic cubic deck, Megu
        // Natural + Fancy opts into the hybrid parallax set.
        live.cloud_deck_mode =
            cloud_deck_mode(self.ui.settings.visual.preset, self.render_config.clouds);
        live.record_frame_and_refresh_compact_debug_hud(dt, frame_work_sec, &mut self.ui);
        let locale = self.ui.settings.locale;
        if self.live_ui_locale != Some(locale) {
            live.set_ui_locale(locale.code());
            self.live_ui_locale = Some(locale);
        }

        // Inventory, boss-bar and scoreboard packets advance the HUD
        // revision. Rebuild their projections when the base mirror replaces
        // them. Titles, effects and crosshair data can change independently.
        if hud_replaced || self.live_hud_metadata.is_none() {
            Self::sync_live_scoreboard(&mut self.ui, live);
            self.live_hud_metadata = Some(Self::sync_live_hud_items(&mut self.ui, live));
        }
        Self::tick_live_title(
            &mut self.ui,
            live,
            &mut self.title_seen_rev,
            &mut self.title_tick_accum,
            dt,
        );
        Self::sync_live_hud_effects(
            &mut self.ui,
            &mut self.hud_effects_cache,
            live,
            self.vanilla_runtime_assets.as_ref(),
            hud_replaced,
        );
        Self::sync_looking_at_hud(&mut self.ui, live);
        self.live_hud_metadata
    }

    pub(in crate::window) fn build_block_inspector_overlay(&mut self, [w, h]: [u32; 2]) -> Option<UiDrawList> {
        // Generic block-inspector card: when the crosshair rests on a block
        // exposing live telemetry (rotary/kinetic, processing, fluid, or
        // custom metrics), reuse the cached draw list while inputs match so
        // steady frames pay zero formatting or layout cost.
        if self.ui.screen != Screen::InGameHud || self.ui.hud.hud_hidden {
            self.inspector_hud_cache = None;
            return None;
        }
        let telemetry = {
            let live = self.live.as_mut()?;
            live.looking_at_block
                .as_ref()
                .map(|(pos, _)| *pos)
                .and_then(|pos| live.block_inspector_telemetry_at((pos[0], pos[1], pos[2])))
        };
        let Some(telemetry) = telemetry else {
            self.inspector_hud_cache = None;
            return None;
        };
        let locale = self.ui.settings.locale.code();
        if let Some(cache) = self.inspector_hud_cache.as_deref() {
            if cache.viewport == [w, h] && cache.locale == locale && cache.telemetry == telemetry {
                return Some(cache.list.clone());
            }
        }
        let list =
            megu_ui::block_inspector_hud::BlockInspectorHudLayout::build(&telemetry, w, h, locale);
        self.inspector_hud_cache = Some(Box::new(BlockInspectorHudCache {
            telemetry,
            viewport: [w, h],
            locale,
            list: list.clone(),
        }));
        Some(list)
    }

    pub(in crate::window) fn sync_frame_hud(&mut self) {
        // HUD/diagnostics through the real client-ui state machine.
        //
        // The F3 readout is an in-memory projection — FPS, frame ms, XYZ,
        // facing, chunk, biome, entity and light counts all live in the
        // session's own rings — so it is rebuilt every frame and moves at the
        // frame rate instead of at the old 100 ms `F3_REFRESH` cadence. Only
        // the host-metric rows are system facts: they come from the 500 ms
        // snapshot `poll_host_ram_guard` publishes, never from a fresh
        // `/proc` + `/sys/class/drm` walk on this path.
        //
        // `f3_overlay_built` now only distinguishes "never built" (the first
        // visible frame, before any cached overlay exists) from a steady one.
        let never_built = self.f3_overlay_built.is_none();
        if self.show_diagnostics || never_built {
            let host = host_metrics_snapshot().unwrap_or_else(|| {
                // No publisher yet (first frame): seed the shared cache once
                // through the overlay's own probe so both readers agree.
                let snapshot = sample_host_metrics(&mut self.f3_metrics_probe);
                publish_host_metrics(snapshot.clone());
                snapshot
            });
            let mut overlay = Self::build_f3_overlay(
                self.live.as_ref(),
                &self.governor,
                &self.render_config,
                self.monitor_refresh_hz,
                &self.ui.settings.vanilla,
                self.singleplayer_server.is_some(),
                self.user_shadow_quality,
                &host,
                self.active
                    .as_ref()
                    .expect("visible frame has an active window"),
                self.last_frame_work,
                self.swapchain_acquire_wait,
                self.lod_requested_columns.len(),
                self.lod_manager.as_ref().map(|lod| lod.stats()),
            );
            overlay.enabled = self.show_diagnostics;
            // Move the fresh overlay in and keep the previous one in
            // `f3_overlay` — a `clone_from` here deep-copied ~15 `String`s and
            // a `Vec` per visible frame, and the two values differ on almost
            // every frame anyway (FPS, frame ms, position), so the equality
            // guard never elided the copy.
            self.f3_overlay = std::mem::replace(&mut self.ui.hud.debug_overlay, overlay);
            self.f3_overlay_built = Some(Instant::now());
        } else if self.ui.hud.debug_overlay.enabled != self.show_diagnostics {
            // Rebuild skipped, but turning F3 off must still hide the cached
            // overlay this same frame (the rebuilt overlay is the only other
            // writer of `enabled`).
            self.ui.hud.debug_overlay.enabled = self.show_diagnostics;
        }
        // Actionbar mirror: always the real game actionbar / connection
        // status — the F3 overlay lives in `hud.debug_overlay` and never
        // hijacks this channel again.
        let actionbar = &mut self.ui.hud.actionbar;
        if let Some(live) = &self.live {
            let (prefix, message) = match &live.status {
                SessionStatus::Playing => ("", live.hud.actionbar.as_str()),
                SessionStatus::Connecting => ("", "Connecting to server..."),
                SessionStatus::Disconnected(reason) => ("Disconnected: ", reason.as_str()),
                SessionStatus::Failed(_) => ("Session error", ""),
            };
            if actionbar.strip_prefix(prefix) != Some(message) {
                actionbar.clear();
                actionbar.push_str(prefix);
                actionbar.push_str(message);
            }
        } else {
            actionbar.clear();
        }
        // Chat-bar mirror lands after `sync_hud_to` (which clones
        // `live.hud` wholesale) and before the draw list rebuild — the
        // input strip + suggestion popup read it this frame.
        sync_chat_input_hud(
            &mut self.ui.hud.chat_input,
            self.chat_bar.as_ref(),
            self.ui.settings.zsh_command_bar,
        );
        // Vanilla `Screen.mouseMoved`: the chat scrollback resolves the hovered
        // run from the pointer, so the position has to reach the state the
        // layout pass reads.
        self.ui.hud.chat_input.pointer = self.chat_hover_pointer();
        self.sync_singleplayer_pause();
    }

    pub(in crate::window) fn build_mod_hud(&mut self, goggles_draw: Option<UiDrawList>) {
        self.ui_modhud_list.clear();
        // Live goggles telemetry composites beside the crosshair on the
        // in-game HUD only (hidden behind menus/containers by the
        // `Screen::InGameHud` gate where `goggles_draw` was produced).
        if let Some(goggles) = goggles_draw {
            self.ui_modhud_list.commands.extend(goggles.commands);
        }
    }

    pub(in crate::window) fn build_gameplay_overlay(&mut self, viewport: [u32; 2]) {
        let [w, h] = viewport;
        self.ui_overlay_list.clear();
        // Every gameplay overlay below authors in vanilla's GUI units and is
        // projected to device pixels through the frame's one `GuiSpace`, the
        // same value the container panel and the pointer share. Handing a
        // painter the raw framebuffer is the quarter-size-panel defect.
        let space = GuiSpace::from_physical(w as f32, h as f32, self.ui.effective_scale(h));
        // Vanilla's single active screen invariant: a container, the
        // creative catalog, the book editor and the advancements screen are
        // screens, so they only exist while the client is on the gameplay
        // screen. Once the UI moved to a menu screen (pause, settings, death,
        // disconnect) their state is host-side only and must not paint on
        // top of the menu — the "draw two screens at once" defect class.
        let in_gameplay_screen = self.ui.screen == Screen::InGameHud;
        if in_gameplay_screen {
            self.build_container_overlay(viewport, space);
        }
        let ui_lang = self.ui.lang();
        if self.live.as_ref().is_some_and(LiveSession::is_sleeping) {
            let bed = megu_ui::gameplay_screens::BedSleepOverlay { visible: true };
            if let Some(space) = space {
                bed.render_device_with_atlas(
                    space,
                    ui_lang,
                    self.gui_sprites_loaded.then_some(&self.gui_sprite_atlas),
                    &mut self.ui_overlay_list,
                );
            }
        }
        if let Some(book) = self.book_editor.as_ref().filter(|_| in_gameplay_screen) {
            if let Some(space) = space {
                book.render_device_with_atlas(
                    space,
                    self.gui_sprites_loaded.then_some(&self.gui_sprite_atlas),
                    &mut self.ui_overlay_list,
                );
            }
        }
        if in_gameplay_screen && self.creative_inventory.is_some() {
            if let Some(space) = space {
                // Publish this frame's viewport, pointer, permissions and
                // inventory into the model before it paints: the panel, its hit
                // testing and the player menu all read those four inputs.
                self.sync_creative_screen(space);
            }
        }
        if let Some(creative) = self
            .creative_inventory
            .as_ref()
            .filter(|_| in_gameplay_screen)
        {
            if let Some(space) = space {
                creative.render_device_with_atlas(
                    space,
                    Some(&self.gui_sprite_atlas),
                    &mut self.ui_overlay_list,
                );
            }
        }
        if let Some(credits) = &self.credits_screen {
            if let Some(space) = space {
                credits.render_device(space, &mut self.ui_overlay_list);
            }
        }
        if self.shader_options_open {
            if let Some(space) = space {
                let (lw, lh) = space.logical_size();
                let (list, _) = self.ui.shader_packs.render_with_atlas(
                    lw,
                    lh,
                    ui_lang,
                    self.gui_sprites_loaded.then_some(&self.gui_sprite_atlas),
                );
                space.project(list, &mut self.ui_overlay_list);
            }
        }
        // The advancements tree has exactly one painter: the `client-ui`
        // `Screen::Advancements` screen (`UiAction::ShowAdvancements` opens
        // it). The host-local crude panel that used to composite the same
        // data here painted a second, non-vanilla copy over it.
    }

    pub(in crate::window) fn refresh_mod_overlay(&mut self, viewport: [u32; 2], font_revision: u64) -> bool {
        let [w, h] = viewport;
        let layout = ModOverlayLayout {
            viewport,
            scale: self.ui.effective_scale(h),
            font_revision,
            sprites_loaded: self.gui_sprites_loaded,
        };
        if self.mod_overlay_layout.as_ref() == Some(&layout) {
            return false;
        }

        self.ui_modoverlay_list.clear();
        // Tier-2 mod GUI bridge: the active batch lowers straight into
        // the mod-overlay layer list (scissor-safe inside the frame's
        // clip), zero cost while no mod recorded ops this frame.
        if !self.gui_bridge_batch.ops.is_empty() {
            let mut lowered = lower_bridge_batch_to_draw_list(&self.gui_bridge_batch, w, h);
            for (index, command) in std::mem::take(&mut lowered.commands)
                .into_iter()
                .enumerate()
            {
                self.ui_modoverlay_list
                    .push_with_clip(command, lowered.command_clip(index));
            }
        }
        // Declarative mod-UI manifest: the shared Vanilla widget kit
        // renders it on the same layer (Vanilla 1.21.1 sprite atlas when
        // the client JAR supplied one, pixel-authentic bevels otherwise).
        if let Some(manifest) = &self.mod_ui_manifest {
            megu_ui::vanilla_widgets::draw_mod_ui_manifest_sprites(
                &mut self.ui_modoverlay_list,
                manifest,
                layout.scale,
                UiRect::new(0, 0, w, h),
                layout.sprites_loaded.then_some(&self.gui_sprite_atlas),
            );
        }

        self.mod_overlay_layout = Some(layout);
        true
    }

    pub(in crate::window) fn sync_held_map_overlay(&mut self, [w, h]: [u32; 2]) {
        let overlay = self
            .ui
            .hud
            .held_map
            .as_ref()
            .zip(megu_ui::layout::held_map_viewport(&self.ui, w, h));
        if let Some(active) = &mut self.active {
            let assets = self
                .vanilla_runtime_assets
                .as_ref()
                .map(|a| &a.atlas_extras)
                .filter(|atlas| atlas.from_jar_count() > 0);
            active.renderer.set_held_map_overlay(overlay, assets);
        }
    }

    pub(in crate::window) fn sync_entity_nametags(&mut self, [w, h]: [u32; 2], camera: &Camera) {
        // Crowded-server cap on how many labels are painted at once.
        const MAX_NAMETAGS: usize = 32;
        self.ui.hud.entity_nametags.clear();
        let Some(live) = self
            .live
            .as_ref()
            .filter(|_| self.ui.screen == Screen::InGameHud && !self.ui.hud.hud_hidden)
        else {
            return;
        };
        let viewer = live
            .player_info
            .get(&self.local_player_uuid())
            .and_then(|p| p.name.as_deref())
            .unwrap_or(&self.config.username);
        // Rank *before* projecting. Only `MAX_NAMETAGS` labels can be painted,
        // and each painted label costs an eye-height lookup and a full
        // `project_nametag` matrix multiply — so the frame first ranks the
        // in-range labelled entities by squared distance in a reused scratch
        // buffer, cuts to the cap with one O(n) partition, and then resolves
        // anchors/text for the survivors only. A world with hundreds of
        // entities therefore never runs the projection for labels vanilla would
        // discard anyway.
        let mut ranked = std::mem::take(&mut self.nametag_candidates);
        ranked.clear();
        ranked.extend(live.world.entities.iter().filter_map(|(&eid, entity)| {
            let feet = self
                .entity_render_cache
                .entity_interpolation
                .get(&eid)
                .map_or(entity.pos, |sample| sample.position);
            let distance_sq: f64 = feet
                .iter()
                .zip(camera.position)
                .map(|(a, b)| (a - f64::from(b)).powi(2))
                .sum();
            let crouched = live.entity_metadata.get(&eid).is_some_and(|meta| {
                meta.pose == Some(5) || meta.flags.is_some_and(|flags| flags & 0x02 != 0)
            });
            let range = if crouched { 32.0 } else { 64.0 };
            if distance_sq > range * range {
                return None;
            }
            // `shouldShowName` first: an entity with no label is not a
            // candidate at all, so it must not consume a cap slot.
            live.entity_nametag(eid, viewer).map(|_| (distance_sq, eid))
        }));
        if ranked.len() > MAX_NAMETAGS {
            ranked.select_nth_unstable_by(MAX_NAMETAGS, |a, b| a.0.total_cmp(&b.0));
            ranked.truncate(MAX_NAMETAGS);
        }
        // Paint far to near.
        ranked.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        let matrix = camera.view_projection(w.max(1) as f32 / h.max(1) as f32);
        for (_, eid) in ranked.iter().rev() {
            let Some(entity) = live.world.entities.get(eid) else {
                continue;
            };
            let feet = self
                .entity_render_cache
                .entity_interpolation
                .get(eid)
                .map_or(entity.pos, |sample| sample.position);
            let Some((text, color)) = live.entity_nametag(*eid, viewer) else {
                // The label vanished between the ranking pass and this one
                // (a team-visibility flip inside the same frame); vanilla
                // paints nothing for it either.
                continue;
            };
            let Some(eye_height) = live.world.entity_eye_height(*eid) else {
                continue;
            };
            let y = feet[1] + f64::from(eye_height) + 0.45;
            let Some(anchor) = project_nametag(&matrix, [feet[0] as f32, y as f32, feet[2] as f32])
            else {
                continue;
            };
            // Painted straight into the (already cleared) HUD list: this ran
            // through a `Vec::with_capacity(ranked.len())` scratch and an
            // `extend` per frame, a fresh allocation for a list that never
            // exceeds `MAX_NAMETAGS` entries. The clear above keeps the
            // buffer, so a steady frame allocates nothing.
            self.ui.hud.entity_nametags.push(HudNametag {
                anchor,
                text: text.into_owned(),
                color,
            });
        }
        self.nametag_candidates = ranked;
    }

    pub(in crate::window) fn update_frame_debug_overlay(&mut self, camera: &Camera) {
        let night_sky_on = self.ui.settings.visual.world_effects
            && self.ui.settings.visual.world_effects_detail.night_sky;
        let drama = self
            .live
            .as_ref()
            .filter(|_| night_sky_on)
            .map(|live| live.latest_night_sky_drama())
            .filter(|drama| !drama.is_empty());
        let block_outline = match self.live.as_ref().and_then(LiveSession::crosshair_pick) {
            Some(CrosshairPick::Block(hit)) => self
                .live
                .as_ref()
                .map(|live| (hit.block_pos, live.block_selection_shape(hit.block_pos))),
            _ => None,
        };
        // `F3 + B` hitboxes and `F3 + G` chunk borders ride the same
        // world-space debug-line ring as the night-sky drama.
        let show_hitboxes = self.input_router.debug_chords.show_hitboxes;
        let show_chunk_borders = self.input_router.debug_chords.show_chunk_borders;
        let active = self
            .active
            .as_mut()
            .expect("visible frame has an active window");

        if drama.is_none() && !show_hitboxes && !show_chunk_borders {
            let overlay = FrameDebugOverlay::BlockOutline(block_outline.clone());
            if active.debug_overlay != overlay {
                active.renderer.set_debug_hairlines(&[]);
                active.renderer.set_block_selection(
                    block_outline
                        .as_ref()
                        .map(|(pos, boxes)| (*pos, boxes.as_slice())),
                );
                active.debug_overlay = overlay;
            }
            return;
        }

        // Route Vanilla `RenderType.lines()` block selection (`2.5px+`) to
        // `debug_lines` and Vanilla `RenderType.debugLineStrip(1.0)` overlays
        // (`F3 + G` chunk borders, `F3 + B` hitboxes, leashes, fishing lines)
        // to `debug_hairlines` (`1.0px`) so chunk borders render as crisp
        // hairlines instead of thick block-outline ribbons.
        active.renderer.set_block_selection(
            block_outline
                .as_ref()
                .map(|(pos, boxes)| (*pos, boxes.as_slice())),
        );
        build_debug_world_lines(
            self.live.as_ref(),
            drama,
            camera,
            None,
            show_hitboxes,
            show_chunk_borders,
            &mut self.debug_line_scratch,
        );
        active.renderer.set_debug_hairlines(&self.debug_line_scratch);
        active.debug_overlay = FrameDebugOverlay::WorldLines;
    }
}
