// SPDX-License-Identifier: LGPL-3.0-or-later
//! HUD painters: status effects, bossbars, crosshair, hotbar, vitals,
//! experience, chat, player list and the compact debug block.

use crate::state::{
    AttackIndicator, ChatTrustBadge, CompactDebugHudAnchor, HeartStyle, HudState, LiveStatusEffect,
    UiLang, UiState, WidgetId, tr,
};
use crate::draw::{UiColor, hud_sprite_ids, palette as pal, text_width};
use crate::hud_sprite_catalog::{
    CROSSHAIR_ATTACK_INDICATOR_BACKGROUND, CROSSHAIR_ATTACK_INDICATOR_PROGRESS, HeartAnimation,
    HeartFamily, HeartJitter, HOTBAR_ATTACK_INDICATOR_BACKGROUND, HOTBAR_ATTACK_INDICATOR_PROGRESS,
    blink_ticks, blink_visible, hunger_food_keys, regeneration_window_ticks,
};
use crate::hud_widgets::{
    HudWidgetsRenderer, TAB_HEAD_COLUMN, tab_face_sprite_key, tab_hat_sprite_key, tab_head_rect,
};
use crate::vanilla_metrics as vm;
use super::*;

/// Full-viewport screen tints (damage, fire, portal, freezing,
/// vignette) and the pumpkin blur, drawn under everything else.
///
/// The water tint is deliberately absent: vanilla's underwater look is
/// `ScreenEffectRenderer`'s biome fog + `underwater.png` composited by the
/// 3-D renderer (`GameplayScreenOverlay::underwater_alpha` ->
/// `world_env`), which knows the camera and the fluid. A flat 2-D
/// `rgb(20, 70, 180)` HUD rectangle was Megu's invention, painted over the
/// hotbar and chat and independent of the biome's own water colour.
pub(crate) fn hud_screen_overlay(ctx: &mut Ctx, hud: &HudState, w: i32, h: i32) {
    let overlay = hud.screen_overlay;
    for (alpha, color) in [
        (overlay.hurt_alpha, UiColor::rgb(180, 0, 0)),
        (overlay.fire_alpha, UiColor::rgb(255, 90, 0)),
        (overlay.portal_alpha, UiColor::rgb(110, 20, 150)),
        (overlay.freezing_alpha, UiColor::rgb(120, 210, 255)),
    ] {
        let a = (alpha.clamp(0.0, 1.0) * 100.0) as u8;
        if a > 0 {
            ctx.fill(0, 0, w, h, UiColor::rgba(color.r, color.g, color.b, a));
        }
    }
    if overlay.pumpkin_blur {
        ctx.fill(0, 0, w, h, UiColor::rgba(35, 20, 0, 28));
    }
    // World-border warning: a subtle red edge treatment that strengthens as
    // the player closes on the wall. Four nested edge bands keep the center
    // of vision clear instead of dimming the whole viewport.
    let warning = hud.world_border_warning_intensity.clamp(0.0, 1.0);
    if warning > 0.0 {
        for band in 0..6i32 {
            let alpha = ((warning * 92.0) * (1.0 - band as f32 / 7.0)) as u8;
            if alpha == 0 {
                continue;
            }
            let color = UiColor::rgba(190, 18, 18, alpha);
            let inset = band * 3;
            ctx.fill(inset, inset, w - inset * 2, 1, color);
            ctx.fill(inset, h - inset - 1, w - inset * 2, 1, color);
            ctx.fill(inset, inset, 1, h - inset * 2, color);
            ctx.fill(w - inset - 1, inset, 1, h - inset * 2, color);
        }
    }
}

/// Vanilla `Gui.renderEffects`: the status-effect HUD as two 24×24 plate
/// columns anchored at the top-right, each plate carrying its 18×18
/// `mob_effect/*` icon. Vanilla draws no text here — the `name MM:SS`
/// readout belongs to the inventory effect panel — so this emits sprite
/// commands only.
pub(crate) fn hud_status_effects(ctx: &mut Ctx, hud: &HudState, w: i32) {
    if hud.status_effects.is_empty() {
        return;
    }
    // Vanilla anchors the plates at the top-right corner; the F3 overlay's
    // right-hand column owns the same strip, so while it is up both columns
    // drop cleanly below whatever it actually rendered instead of hiding
    // underneath it.
    let debug_bottom =
        HudWidgetsRenderer::debug_right_column_bottom(&ctx.state.hud.debug_overlay, w, ctx.h);
    let top = if ctx.state.hud.debug_overlay.enabled && debug_bottom > 0 {
        debug_bottom + 2
    } else {
        0
    };
    // Vanilla orders the instances with `Ordering.natural().reverse()`; the
    // effect registry id is the stable natural key the snapshot carries.
    // `sort_by_key` is stable, so equal ids keep the host's order.
    let mut ordered: Vec<&LiveStatusEffect> = hud.status_effects.iter().collect();
    ordered.sort_by_key(|effect| std::cmp::Reverse(effect.effect_id));
    // Two counters, two columns: beneficial instances fill the first row
    // leftwards, harmful ones the second, each on its own 25 px pitch.
    let mut slots = Vec::with_capacity(ordered.len());
    let (mut beneficial, mut harmful) = (0, 0);
    for effect in ordered {
        let index = if effect.beneficial {
            beneficial += 1;
            beneficial - 1
        } else {
            harmful += 1;
            harmful - 1
        };
        let y = top
            + if effect.beneficial {
                vm::EFFECT_BENEFICIAL_Y
            } else {
                vm::EFFECT_HARMFUL_Y
            };
        slots.push((vm::effect_column_x(w, index), y, effect));
    }
    // Every plate first, every icon second: vanilla queues the icons as
    // `Runnable`s that run after the plate loop, so no neighbouring plate
    // can ever cover an icon.
    for (x, y, _) in &slots {
        if !ctx.hud_sprite(
            hud_sprite_ids::EFFECT_BACKGROUND,
            *x,
            *y,
            vm::EFFECT_CELL,
            vm::EFFECT_CELL,
        ) {
            effect_plate_fallback(ctx, *x, *y);
        }
    }
    for (x, y, effect) in slots {
        let icon_x = x + vm::EFFECT_ICON_INSET;
        let icon_y = y + vm::EFFECT_ICON_INSET;
        let (size, key) = (vm::EFFECT_ICON, effect.icon_sprite_key());
        let alpha = vm::effect_icon_alpha(effect.duration_ticks);
        let drawn = if alpha >= 1.0 {
            ctx.hud_sprite(&key, icon_x, icon_y, size, size)
        } else {
            // Vanilla composites the fading icon with `(1, 1, 1, alpha)`.
            let tint = UiColor::rgba(255, 255, 255, (alpha * 255.0).round() as u8);
            ctx.hud_sprite_tinted(&key, icon_x, icon_y, size, size, tint)
        };
        if !drawn {
            effect_icon_fallback(ctx, icon_x, icon_y, size, effect);
        }
    }
}

/// `hud/effect_background` as three concentric rings: the black outline, the
/// `#555555` bevel, then the `#212121` face the icon sits on. The face is
/// exactly the icon inset, so the plate reads the same as the vanilla sprite
/// minus its two-pixel corner chamfer. Only reached when the host atlas has
/// no plate sprite.
pub(crate) fn effect_plate_fallback(ctx: &mut Ctx, x: i32, y: i32) {
    let cell = vm::EFFECT_CELL;
    let (outline, bevel) = (1, 2);
    ctx.fill(
        x + outline,
        y + outline,
        cell - outline * 2,
        cell - outline * 2,
        pal::EFFECT_PLATE_OUTLINE,
    );
    ctx.fill(
        x + bevel,
        y + bevel,
        cell - bevel * 2,
        cell - bevel * 2,
        pal::EFFECT_PLATE_EDGE,
    );
    ctx.fill(
        x + vm::EFFECT_ICON_INSET,
        y + vm::EFFECT_ICON_INSET,
        vm::EFFECT_ICON,
        vm::EFFECT_ICON,
        pal::EFFECT_PLATE_FACE,
    );
}

/// Unbound `mob_effect/*` icon: the beneficial/harmful swatch plus the
/// effect's registry id, so the plate never renders an empty hole.
pub(crate) fn effect_icon_fallback(ctx: &mut Ctx, x: i32, y: i32, size: i32, effect: &LiveStatusEffect) {
    let color = if effect.beneficial {
        pal::EFFECT_BENEFICIAL
    } else {
        pal::EFFECT_HARMFUL
    };
    ctx.fill(x, y, size, size, color);
    let glyph_inset = (size - 8) / 2;
    ctx.text(
        x + glyph_inset,
        y + glyph_inset,
        1,
        pal::TEXT,
        &effect.effect_id.rem_euclid(10).to_string(),
    );
}

/// Procedural tint of one vanilla bossbar color, used when the host atlas
/// does not bind the textured `boss_bar/*` sprites.
pub(crate) fn bossbar_tint(color: crate::state::BossBarColor) -> UiColor {
    match color {
        crate::state::BossBarColor::Pink => UiColor::rgb(226, 76, 156),
        crate::state::BossBarColor::Blue => UiColor::rgb(74, 122, 226),
        crate::state::BossBarColor::Red => UiColor::rgb(210, 62, 62),
        crate::state::BossBarColor::Green => UiColor::rgb(86, 184, 82),
        crate::state::BossBarColor::Yellow => UiColor::rgb(232, 190, 62),
        crate::state::BossBarColor::Purple => UiColor::rgb(170, 60, 200),
        crate::state::BossBarColor::White => UiColor::rgb(226, 226, 226),
    }
}

/// Bossbars, stacked from the top (host names: sanitized + clipped).
/// Vanilla colors drive both the textured `boss_bar/*` sprites (when the
/// host atlas binds them) and the procedural fallback tint.
pub(crate) fn hud_bossbars(ctx: &mut Ctx, hud: &HudState, cx: i32, w: i32, h: i32) -> i32 {
    let limit = h / 3;
    for (i, (name, frac)) in hud.bossbars.iter().enumerate() {
        let y = vm::boss_bar_y(i);
        // Vanilla keeps stacking until the next bar would reach the upper
        // third of the screen; there is no fixed bar-count cap.
        if y >= limit {
            break;
        }
        // Only a viewport too narrow for the 182px sprite shrinks it.
        let bw = vm::BOSS_BAR_WIDTH.min((w - 8).max(8));
        let frac = frac.clamp(0.0, 1.0);
        let color = hud.bossbar_colors.get(i).copied().unwrap_or_default();
        // The name label sits in the 9px band directly above its bar.
        ctx.hud_ctext(cx, y - 9, 1, pal::TEXT, name, ((w - 8) / 8).max(0) as usize);
        let bar_x = cx - bw / 2;
        let bar = lr(bar_x, y, bw, vm::BOSS_BAR_HEIGHT);
        let bg_key = format!("boss_bar/{}_background", color.name());
        let fill_key = format!("boss_bar/{}_progress", color.name());
        if !ctx.sprite_bar(&bg_key, &fill_key, bar, frac) {
            ctx.progress(
                bar,
                frac,
                bossbar_tint(color),
                UiColor::rgb(30, 20, 34),
                pal::BUTTON_BORDER,
            );
        }
    }
    hud_bossbar_bottom(hud, h)
}

/// Crosshair plus the mode-specific `Options.attackIndicator` gauge.
///
/// `Gui.renderCrosshair`: the 15×15 crosshair at `((w-15)/2, (h-15)/2)` and,
/// only while `attackIndicator == CROSSHAIR` and the attack is recharging
/// (`getAttackStrengthScale() < 1`), a 16×4
/// `hud/crosshair_attack_indicator_background` plate at
/// `(w/2 - 8, h/2 - 7 + 16)` with `hud/crosshair_attack_indicator_progress`
/// cropped to `(int)(strength * 17)` pixels. `OFF` and `HOTBAR` draw no
/// plate here — `HOTBAR` moves the gauge beside the hotbar
/// ([`hud_hotbar`]). The full indicator needs `crosshairPickEntity` and the
/// item attack-speed delay, which the HUD snapshot does not carry, so this
/// pass never invents one.
pub(crate) fn hud_crosshair(ctx: &mut Ctx, hud: &HudState, cx: i32, w: i32, h: i32) {
    if hud.game_mode == 3 {
        return;
    }
    if !ctx.hud_sprite(hud_sprite_ids::CROSSHAIR, (w - 15) / 2, (h - 15) / 2, 15, 15) {
        let cc = UiColor::rgba(230, 230, 230, 190);
        ctx.fill(cx - 5, h / 2, 11, 1, cc);
        ctx.fill(cx, h / 2 - 5, 1, 11, cc);
    }
    let mode = AttackIndicator::from_id(ctx.state.settings.vanilla.attack_indicator);
    let strength = if hud.attack_cooldown.is_finite() {
        hud.attack_cooldown.clamp(0.0, 1.0)
    } else {
        1.0
    };
    if mode.draws_crosshair_plate() && strength < 1.0 {
        // `int l = screenHeight / 2 - 7 + 16; int i1 = screenWidth / 2 - 8;`
        let x = cx - 8;
        let y = h / 2 - 7 + 16;
        let cropped = (strength * 17.0) as i32;
        if !ctx.hud_sprite(CROSSHAIR_ATTACK_INDICATOR_BACKGROUND, x, y, 16, 4) {
            // Vector fallback for a host without the vanilla plate.
            ctx.fill(x, y, 16, 4, UiColor::rgb(35, 35, 35));
        }
        if cropped > 0 {
            if let Some(entry) = ctx
                .gui_atlas
                .and_then(|atlas| atlas.named_sprite(CROSSHAIR_ATTACK_INDICATOR_PROGRESS))
            {
                ctx.hud_sprite_entry(entry.subrect(0, 0, cropped as u32, 4), x, y, cropped, 4);
            } else {
                ctx.fill(x, y, cropped, 4, pal::TEXT);
            }
        }
    }
    // A held compass exposes the real spawn bearing received from
    // `set_default_spawn_position`. Vanilla has no such readout, so it is
    // part of the invented HUD and draws only behind a non-vanilla preset.
    if !invented_hud_opted_in(ctx.state) {
        return;
    }
    let selected_is_compass = hud
        .hotbar
        .get(hud.selected_slot)
        .and_then(|slot| slot.as_deref())
        .is_some_and(|name| name.to_ascii_lowercase().contains("compass"));
    if selected_is_compass {
        if let Some(bearing) = hud.spawn_compass_bearing_deg.filter(|v| v.is_finite()) {
            ctx.ctext(
                cx,
                h / 2 + 18,
                1,
                pal::ACCENT,
                &format!("Spawn {:.0}°", bearing.rem_euclid(360.0)),
            );
        }
    }
}

/// Offhand frame plus the nine hotbar slots (items, selection, cooldown wipes).
pub(crate) fn hud_hotbar(ctx: &mut Ctx, hud: &HudState, hotbar: HotbarLayout) {
    let panel = hotbar.panel_rect();
    let _hotbar_skinned = ctx.hud_sprite(
        hud_sprite_ids::HOTBAR,
        panel.x,
        panel.y,
        panel.w as i32,
        panel.h as i32,
    );
    // `Gui.renderItemHotbar` (`fhy.m` 16–23) docks the offhand frame opposite
    // the main hand (`humanoidarm = getMainArm().getOpposite()`): a
    // right-handed player's frame sits on the hotbar's left edge, a
    // left-handed player's on its right edge. The mirrored 29×24 sprite is why
    // the item cell is inset 3 px on the left frame and 10 px (the sprite's
    // border column moved to its left edge) on the right one.
    let main_hand_right = ctx.state.settings.vanilla.main_hand_right;
    let offhand = if main_hand_right {
        hotbar.offhand_rect()
    } else {
        hotbar.offhand_rect_right()
    };
    let offhand_item = hotbar.offhand_item_rect(main_hand_right);
    if let Some(item) = &hud.offhand {
        let offhand_sprite = if main_hand_right {
            "hud/hotbar_offhand_left"
        } else {
            "hud/hotbar_offhand_right"
        };
        let offhand_skinned = ctx.hud_sprite(
            offhand_sprite,
            offhand.x,
            offhand.y,
            offhand.w as i32,
            offhand.h as i32,
        );
        slot_cell(ctx, offhand, offhand_item, Some(item), None, offhand_skinned);
        if let Some(frac) = hud.item_cooldowns.get(item) {
            // Both branches draw the offhand item on the shared `h - 19` row,
            // exactly like the hotbar cells — never from the frame's own top
            // edge.
            slot_cooldown_wipe(ctx, offhand_item.x, offhand_item.y, *frac);
        }
    }
    for (i, item) in hud.hotbar.iter().enumerate() {
        let cell = hotbar.slot_rect(i);
        let selected = i == hud.selected_slot;
        // The hotbar's own 16x16 icon rect, not a re-derived inset.
        let icon = hotbar.item_rect(i);
        slot_cell(
            ctx,
            cell,
            icon,
            item.as_ref(),
            selected.then(|| hotbar.selection_rect(i)),
            _hotbar_skinned,
        );
        if let Some(frac) = item.as_ref().and_then(|n| hud.item_cooldowns.get(n)) {
            slot_cooldown_wipe(ctx, icon.x, icon.y, *frac);
        }
    }
    // `Options.attackIndicator == HOTBAR`: the 18×18
    // `hud/hotbar_attack_indicator_*` gauge beside the hotbar, on the
    // offhand side. Geometry is vanilla's (`Gui.renderItemHotbar`) and
    // lives in `hud_widgets::hotbar_attack_indicator`.
    if AttackIndicator::from_id(ctx.state.settings.vanilla.attack_indicator)
        .draws_hotbar_gauge()
    {
        if let Some(gauge) = crate::hud_widgets::hotbar_attack_indicator(
            ctx.w,
            ctx.h,
            hud.attack_cooldown,
            main_hand_right,
        ) {
            let background = gauge.background;
            if !ctx.hud_sprite(
                HOTBAR_ATTACK_INDICATOR_BACKGROUND,
                background.x,
                background.y,
                background.w as i32,
                background.h as i32,
            ) {
                ctx.fill(
                    background.x,
                    background.y,
                    background.w as i32,
                    background.h as i32,
                    UiColor::rgb(35, 35, 35),
                );
            }
            let (crop_v, crop_h) = gauge.progress_crop;
            if crop_h > 0 {
                let progress = gauge.progress;
                if let Some(entry) = ctx.gui_atlas.and_then(|atlas| {
                    atlas.named_sprite(HOTBAR_ATTACK_INDICATOR_PROGRESS)
                }) {
                    ctx.hud_sprite_entry(
                        entry.subrect(0, crop_v, progress.w, crop_h),
                        progress.x,
                        progress.y,
                        progress.w as i32,
                        crop_h as i32,
                    );
                } else {
                    ctx.fill(
                        progress.x,
                        progress.y,
                        progress.w as i32,
                        crop_h as i32,
                        pal::TEXT,
                    );
                }
            }
        }
    }
}

/// Vitals: hearts left, hunger right, armor and air on the upper row.
pub(crate) fn hud_vitals(ctx: &mut Ctx, hud: &HudState, vitals: HudVitalsGeometry) {
    // Dynamic max-health rows: each vanilla row carries at most ten heart
    // slots and additional rows stack upward. The damage family and the
    // hardcore flag are independent facts (`Gui$HeartType.a(cmx)` picks the
    // family, `a(hardcore, ...)` the sprite), so a poisoned hardcore player
    // keeps the poison tint over the dark container.
    let family = hud_heart_family(hud);
    let animation = hud_heart_animation(hud);
    let grid = vitals.hearts;
    let mut jitter = HeartJitter::new(animation.jitter_tick, hud.health);
    let health_paint = HeartPaint {
        family,
        // Vanilla's absorption layer is `heartType == WITHERED ? WITHERED :
        // ABSORBING`, so a withering player's absorption hearts darken with
        // the rest of the row instead of staying gold.
        absorption: if family == HeartFamily::Withered {
            HeartFamily::Withered
        } else {
            HeartFamily::Absorbing
        },
        hardcore: hud_hardcore(hud),
        vehicle: false,
        animation,
        color: hud_heart_color(family),
    };
    for row in 0..grid.rows() {
        let slice = HeartRowSlice {
            slots: grid.slots_in_row(row),
            // `p - row * 10`: negative once the health band has run out,
            // which is exactly when the absorption band owns the row.
            health_slots: grid.max_slots - row * VitalRow::MAX_ICONS,
            health: hud.health - row as f32 * 20.0,
            // Absorption is indexed from the global slot: vanilla draws
            // absorption half-heart `s - p` at slot `s`.
            absorption: hud.absorption,
        };
        heart_icon_row(
            ctx,
            vitals.health_row(row),
            slice,
            health_paint,
            &mut jitter,
        );
    }
    // Vanilla `Gui.renderArmor` returns before its loop when
    // `player.getArmorValue() <= 0`: the ten empty plates do not exist, so
    // neither the painter nor the occupancy mirror may reserve the row.
    if let Some(armor_row) = vitals.armor_row() {
        sprite_icon_row(
            ctx,
            armor_row,
            hud.armor as f32,
            20.0,
            pal::ARMOR,
            hud_sprite_ids::ARMOR_EMPTY,
            hud_sprite_ids::ARMOR_FULL,
            hud_sprite_ids::ARMOR_HALF,
        );
    }
    // Vanilla `Gui.renderFood` binds a second food trio while the Hunger
    // mob effect is up; the plain trio otherwise.
    let hunger_keys = hud_effect_active(hud, "hunger").then(hunger_food_keys);
    let (food_empty, food_half, food_full) = match &hunger_keys {
        Some([empty, half, full]) => (empty.as_str(), half.as_str(), full.as_str()),
        None => (
            hud_sprite_ids::FOOD_EMPTY,
            hud_sprite_ids::FOOD_HALF,
            hud_sprite_ids::FOOD_FULL,
        ),
    };
    sprite_icon_row(
        ctx,
        vitals.hunger_row(),
        hud.hunger as f32,
        20.0,
        pal::HUNGER,
        food_empty,
        food_full,
        food_half,
    );
    if let Some((health, max)) = hud.mount_health {
        let max_hp = max.max(1.0);
        let mount_paint = HeartPaint {
            vehicle: true,
            color: pal::HEALTH,
            ..health_paint
        };
        for row in 0..vitals.mount_rows {
            let row_hp = (health - row as f32 * 20.0).clamp(0.0, 20.0);
            let row_max = (max_hp - row as f32 * 20.0).clamp(1.0, 20.0);
            heart_icon_row(
                ctx,
                vitals.mount_row(row),
                HeartRowSlice {
                    slots: ((row_max / 2.0).ceil() as i32).clamp(0, VitalRow::MAX_ICONS),
                    health_slots: VitalRow::MAX_ICONS,
                    health: row_hp,
                    absorption: 0.0,
                },
                mount_paint,
                &mut jitter,
            );
        }
    }
    if let Some(air_row) = vitals.air_row() {
        // Vanilla air bubbles are discrete sprites rather than empty
        // containers; see [`air_bubble_sprites`] for the supply ratio.
        if !air_bubble_sprites(ctx, air_row, hud.air) {
            procedural_icon_row(ctx, air_row, hud.air as f32 / 15.0, 20.0, pal::AIR);
        }
    }
}

/// Fill family for this frame.
///
/// Vanilla `Gui$HeartType.a(cmx)` (`fhy$b.a`) tests
/// `player.hasEffect(MobEffects.WITHER)`, then `hasEffect(MobEffects.POISON)`,
/// then `player.isFullyFrozen()`, in that order. Hardcore is deliberately
/// *not* part of this answer — it is a draw-time boolean ([`hud_hardcore`])
/// that tints whichever family wins.
pub(crate) fn hud_heart_family(hud: &HudState) -> HeartFamily {
    match hud.heart_style {
        HeartStyle::Poisoned => return HeartFamily::Poisoned,
        HeartStyle::Withered => return HeartFamily::Withered,
        HeartStyle::Frozen => return HeartFamily::Frozen,
        // `HeartStyle::Hardcore` is the legacy spelling of "plain hearts in a
        // hardcore world": the flag is applied separately.
        HeartStyle::Normal | HeartStyle::Hardcore => {}
    }
    if hud_effect_active(hud, "wither") {
        HeartFamily::Withered
    } else if hud_effect_active(hud, "poison") {
        HeartFamily::Poisoned
    } else if hud_fully_frozen(hud) {
        HeartFamily::Frozen
    } else {
        HeartFamily::Normal
    }
}

/// Vanilla `Entity.isFullyFrozen()` (`bsr.cp`:
/// `getTicksFrozen() >= getTicksRequiredToFreeze()`, i.e. 140 ticks).
///
/// [`HudState::fully_frozen`] is the resolved fact. A host that mirrors only the
/// camera's powder-snow strength keeps that projection on
/// [`crate::state::HudScreenOverlay::freezing_alpha`] — vanilla
/// `getPercentFrozen()`, `min(ticksFrozen, 140) / 140` — where full frost is
/// exactly `>= 1.0`; the first frost pixel must not darken the hearts.
pub(crate) fn hud_fully_frozen(hud: &HudState) -> bool {
    hud.fully_frozen || hud.screen_overlay.freezing_alpha >= 1.0
}

/// Vanilla's orthogonal hardcore flag (`level.getLevelData().isHardcore()`).
///
/// The snapshot carries it both as the convenience boolean and as the legacy
/// heart style, so either marks the world hardcore.
pub(crate) fn hud_hardcore(hud: &HudState) -> bool {
    hud.hardcore || hud.heart_style == HeartStyle::Hardcore
}

/// Whether an active status effect is the vanilla effect with registry path
/// `effect` (`"wither"`, `"poison"`, `"hunger"`).
///
/// Vanilla tests `player.hasEffect(MobEffects.<X>)` by effect id;
/// [`LiveStatusEffect::name`] is the registry path the host fills from that id
/// (`minecraft:poison`, or the bare `poison` older snapshots use), so the
/// match is on the id — never a substring of the localized `display_name`,
/// where an unrelated effect's text could contain the English word.
pub(crate) fn hud_effect_active(hud: &HudState, effect: &str) -> bool {
    /// The only namespace this crate can name without an effect registry: the
    /// id the live snapshot always reports is a `minecraft:` path.
    const VANILLA_NAMESPACE: &str = "minecraft:";
    hud.status_effects.iter().any(|active| {
        let id = active.name.trim();
        if id.is_empty() {
            // Legacy fixtures predate the registry id and carry only the
            // display name; accept that shape, but only when there is no id.
            return contains_ignore_ascii_case(&active.display_name, effect);
        }
        let path = id.strip_prefix(VANILLA_NAMESPACE).unwrap_or(id);
        path.eq_ignore_ascii_case(effect)
    })
}

/// Heart tint per family: the colour the procedural fallback paints and the
/// colour the textured row's container takes over the Vanilla alpha.
pub(crate) fn hud_heart_color(family: HeartFamily) -> UiColor {
    match family {
        HeartFamily::Normal => pal::HEALTH,
        HeartFamily::Poisoned => UiColor::rgb(92, 150, 62),
        HeartFamily::Withered => UiColor::rgb(52, 48, 48),
        HeartFamily::Frozen => UiColor::rgb(132, 188, 226),
        HeartFamily::Absorbing => pal::ABSORPTION,
    }
}

/// Case-insensitive substring search that never allocates: this runs over
/// every active status effect on every frame, so it cannot build a
/// lowercased copy of each name.
pub(crate) fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    let haystack = haystack.as_bytes();
    let needle = needle.as_bytes();
    !needle.is_empty()
        && needle.len() <= haystack.len()
        && haystack
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle))
}

/// Ticks left on the player's Regeneration effect, when it is up.
///
/// The live HUD publishes that duration as a per-tick countdown, which makes
/// it the phase source for both the regeneration wave and the low-health
/// jitter — this crate never reads a clock, so the animation phases have to
/// come from counters the snapshot already carries.
pub(crate) fn regeneration_remaining_ticks(hud: &HudState) -> Option<i64> {
    hud.status_effects
        .iter()
        .find(|effect| contains_ignore_ascii_case(&effect.name, "regenerat"))
        .map(|effect| i64::from(effect.duration_ticks))
}

/// Resolve this frame's heart animation from the HUD snapshot: the damage
/// blink counts down from the hurt-flash alpha, and the regeneration wave
/// wraps the effect's remaining ticks over the Vanilla sweep period.
pub(crate) fn hud_heart_animation(hud: &HudState) -> HeartAnimation {
    let blink = blink_ticks(hud.screen_overlay.hurt_alpha);
    let sweep = regeneration_remaining_ticks(hud)
        .map(|ticks| ticks % regeneration_window_ticks(normalized_max_health(hud.max_health)));
    HeartAnimation {
        blinking: blink_visible(blink),
        sweep,
        jitter_tick: sweep.unwrap_or(blink),
    }
}

/// Experience bar plus its level number, painted directly under the
/// vitals rows: the `182×5` bar at `(w/2 - 91, h - 29)` with a
/// `(progress × 183)`-pixel filled crop, and the green level text in the
/// empty centre of the hearts/hunger band. Creative and spectator hosts
/// gate this pass off (vanilla's `canHurtPlayer`/`hasExperience`).
pub(crate) fn hud_experience(ctx: &mut Ctx, hud: &HudState) {
    let progress = if hud.xp_progress.is_finite() {
        hud.xp_progress.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (w, h) = (ctx.w, ctx.h);
    let cx = w / 2;
    let bar = lr(
        vm::xp_bar_x(w),
        vm::xp_bar_y(h),
        vm::XP_BAR_WIDTH,
        vm::XP_BAR_HEIGHT,
    );
    // The textured bar crops its fill in source pixels; the procedural bar
    // is the clean fallback.
    if !ctx.sprite_bar(
        hud_sprite_ids::EXPERIENCE_BAR_BACKGROUND,
        hud_sprite_ids::EXPERIENCE_BAR_PROGRESS,
        bar,
        progress,
    ) {
        ctx.fill(
            bar.x,
            bar.y,
            bar.w as i32,
            bar.h as i32,
            UiColor::rgb(20, 30, 14),
        );
        ctx.fill(
            bar.x,
            bar.y,
            vm::xp_bar_fill(progress),
            vm::XP_BAR_HEIGHT,
            pal::XP,
        );
    }
    if let Some(charge) = hud.mount_jump_charge {
        ctx.progress(
            lr(bar.x, bar.y, vm::XP_BAR_WIDTH, 3),
            charge.clamp(0.0, 1.0),
            pal::XP,
            UiColor::rgb(20, 30, 14),
            pal::BUTTON_BORDER,
        );
    }
    if hud.xp_level > 0 {
        // Vanilla `Gui.renderExperienceLevel`: the number sits at
        // `y = h - 31 - 4`, not on the hearts row, painted as four passes
        // through `Iconst_0` (which `Font.adjustColor` makes opaque black)
        // at `(x±1, y)` / `(x, y±1)` and then `0xFF80FF20` at `(x, y)` —
        // all five with `shadow = false`. See GUI-XP-1.
        let level = hud.xp_level.to_string();
        let y = h - vm::XP_LEVEL_Y_OFFSET;
        let outline = UiColor::rgb(0, 0, 0);
        ctx.ctext_flat(cx + 1, y, 1, outline, &level);
        ctx.ctext_flat(cx - 1, y, 1, outline, &level);
        ctx.ctext_flat(cx, y + 1, 1, outline, &level);
        ctx.ctext_flat(cx, y - 1, 1, outline, &level);
        ctx.ctext_flat(cx, y, 1, UiColor::rgb(0x80, 0xff, 0x20), &level);
    }
}

/// Left-bar tint for a chat line's [`ChatTrustBadge`]: `Secure` green,
/// `Modified` yellow, `NotSecure` gray; `System` lines get no bar.
pub(crate) fn chat_badge_color(badge: ChatTrustBadge) -> Option<UiColor> {
    match badge {
        ChatTrustBadge::Secure => Some(pal::ACCENT),
        ChatTrustBadge::Modified => Some(pal::WARNING),
        ChatTrustBadge::NotSecure => Some(pal::TEXT_DIM),
        ChatTrustBadge::System => None,
    }
}

/// Bottom-left stack: actionbar, subtitles, conflict switcher, chat
/// scrollback (+ scroll-lock badge), and the open chat/command input.
pub(crate) fn hud_lower_stack(ctx: &mut Ctx, hud: &HudState, stack: &HudStackGeom) {
    // `Options.accessibility.text_background` (`backgroundForChatOnly`):
    // `true` (default) shows the text background behind chat only, `false`
    // draws it behind every text overlay — the actionbar included.
    let text_bg_everywhere = !ctx.state.settings.vanilla.background_for_chat_only;
    let text_bg_alpha = |opacity: f64| (110.0 * opacity.clamp(0.0, 1.0)) as u8;
    if let Some(text) = &stack.abar_text {
        // Vanilla `Gui.renderOverlayMessage` pins the actionbar to
        // `screenHeight - 68`, independent of the hotbar's own row.
        let y = stack.h - ACTIONBAR_Y_FROM_BOTTOM;
        if text_bg_everywhere {
            let tw = text_width(text, 1) as i32;
            let x = (stack.cx - tw / 2 - 3).max(0);
            ctx.fill(
                x,
                y - 1,
                tw + 6,
                10,
                UiColor::rgba(
                    0,
                    0,
                    0,
                    text_bg_alpha(ctx.state.settings.vanilla.text_background_opacity),
                ),
            );
        }
        ctx.ctext(stack.cx, y, 1, pal::TEXT, text);
    }
    for (label, y, left) in &stack.subtitle_rows {
        let rw = stack.w - 4 - left;
        ctx.fill(*left, *y, rw, 10, UiColor::rgba(0, 0, 0, 110));
        ctx.text(left + 3, y + 1, 1, pal::TEXT, label);
    }
    if let Some((label, r)) = &stack.conflict {
        ctx.btn(WidgetId::CraftConflictNext, *r, label);
    }
    // `textBackgroundOpacity` scales the chat-row background and
    // `chatOpacity` (whose usable floor is 10% — `v * 0.9 + 0.1`) scales
    // the text alpha, matching `ChatComponent`'s own math.
    let van = &ctx.state.settings.vanilla;
    let chat_bg = UiColor::rgba(
        0,
        0,
        0,
        text_bg_alpha(van.text_background_opacity),
    );
    let chat_fg =
        pal::TEXT.with_alpha(((van.chat_opacity * 0.9 + 0.1).clamp(0.0, 1.0) * 255.0) as u8);
    // Styled log, only while it mirrors `hud.chat_lines` index for index.
    let styled_lines = chat_span_lines(hud);
    for row in &stack.chat_rows {
        ctx.fill(2, row.y - 1, row.width + 6, stack.chat_pitch, chat_bg);
        // Vanilla `MessageSignature` trust badge: a subtle 2px left bar
        // on every wrapped row of the line (Secure green, Modified
        // yellow, NotSecure gray; System lines carry no bar).
        if let Some(color) = row.badge.and_then(chat_badge_color) {
            ctx.fill(2, row.y - 1, 2, stack.chat_pitch, color);
        }
        // Style runs paint one span at a time (`ChatComponent` styles are
        // per-run); a row with no runs is the plain text mirror.
        let styled = styled_lines
            .and_then(|lines| lines.get(row.line_index))
            .filter(|line| !line.spans.is_empty())
            .filter(|_| !row.runs.is_empty());
        match styled {
            Some(line) => {
                for run in &row.runs {
                    let Some(span) = line.spans.get(run.span) else {
                        continue;
                    };
                    let color = span.color_or(chat_fg);
                    ctx.text(CHAT_TEXT_X + run.x, row.y, 1, color, &run.text);
                    let run_w = text_width(&run.text, 1) as i32;
                    if span.bold {
                        // The bitmap font has no bold face: vanilla re-blits the
                        // glyphs one pixel right, which is the same ink.
                        ctx.text(CHAT_TEXT_X + run.x + 1, row.y, 1, color, &run.text);
                    }
                    if span.underlined {
                        ctx.fill(CHAT_TEXT_X + run.x, row.y + 8, run_w, 1, color);
                    }
                    if span.strikethrough {
                        ctx.fill(CHAT_TEXT_X + run.x, row.y + 4, run_w, 1, color);
                    }
                }
            }
            None => ctx.text(CHAT_TEXT_X, row.y, 1, chat_fg, &row.text),
        }
    }
    // `Screen.renderComponentHoverEffect`: the hovered run's tooltip, drawn
    // above the whole chat stack so it is never clipped by a later row.
    if hud.chat_input.open {
        hud_chat_tooltip(ctx, hud, stack);
    }
    if let Some((badge, y, bw)) = &stack.chat_badge {
        ctx.fill(2, y - 1, bw + 2, 10, UiColor::rgba(0, 0, 0, 110));
        ctx.text(4, *y, 1, pal::WARNING, badge);
    }
    hud_chat_input(ctx, hud, stack.w, stack.h);
}

/// Vanilla `Screen.renderComponentHoverEffect`: the tooltip for the chat run
/// under the pointer.
///
/// The box is vanilla's dark-purple-bordered plate positioned beside the
/// cursor and clamped inside the viewport, so a tooltip on the last row can
/// never be cut off by the screen edge. An open chat screen with no
/// `hoverEvent` under the pointer paints nothing at all.
pub(crate) fn hud_chat_tooltip(ctx: &mut Ctx, hud: &HudState, stack: &HudStackGeom) {
    let Some([px, py]) = hud.chat_input.pointer else {
        return;
    };
    let Some(hit) = stack.chat_span_at(px, py) else {
        return;
    };
    let span = chat_span_lines(hud)
        .and_then(|lines| lines.get(hit.line_index))
        .and_then(|line| line.spans.get(hit.span_index));
    let Some(hover) = span.and_then(|span| span.hover.as_ref()) else {
        return;
    };
    let lines = crate::hud_widgets::chat_hover_tooltip_lines(hover);
    if lines.is_empty() {
        return;
    }
    let (tw, th) = crate::hud_widgets::chat_tooltip_size(&lines);
    let x = (px + 8).clamp(2, (stack.w - 2 - tw).max(2));
    let y = (py - 4 - th).clamp(2, (stack.h - 2 - th).max(2));
    ctx.fill(x, y, tw, th, pal::TOOLTIP_BG);
    // `GuiGraphics.renderTooltip`'s gradient border: the purple plate edge.
    ctx.border(x, y, tw, th, UiColor::rgb(80, 0, 255));
    for (index, line) in lines.iter().enumerate() {
        ctx.text(x + 4, y + 3 + index as i32 * 10, 1, pal::TEXT, line);
    }
}

/// Vanilla `Screen.handleComponentClicked` / `renderComponentHoverEffect`'s hit
/// test: the chat run under a logical-px point, while the chat screen is open.
///
/// This rebuilds the same [`HudStackGeom`] the painter builds, so a click or a
/// hover can never resolve a different run than the one on screen.
pub fn chat_span_at(state: &UiState, w: i32, h: i32, x: i32, y: i32) -> Option<ChatSpanHit> {
    if state.hud.hud_hidden
        || !state.hud.chat_input.open
        || state.hud.chat_input.screen_lines.len() != state.hud.chat_lines.len()
    {
        return None;
    }
    let hotbar = HotbarLayout::new(w, h);
    let show_vitals = state.hud.game_mode != 1 && state.hud.game_mode != 3;
    let stack = HudStackGeom::new(state, w, h, hotbar, show_vitals, "");
    stack.chat_span_at(x, y)
}

/// Chat/command input bar (open chat screen): a dark input strip at the
/// bottom-left with a caret, plus the vanilla-style suggestion popup
/// stacked above it listing `completions` with the applied candidate
/// highlighted.
pub(crate) fn hud_chat_input(ctx: &mut Ctx, hud: &HudState, w: i32, h: i32) {
    if !hud.chat_input.open {
        return;
    }
    // Clamp bounds in safe order: at ultra-narrow logical widths the
    // maximum can be below the preferred 80px minimum, and reversing
    // those operands panics in `clamp`.
    let max_w = (w - 8).max(16);
    let min_w = 80.min(max_w);
    let box_w = ((w * 3) / 5).clamp(min_w, max_w);
    let box_y = h - 13;
    ctx.fill(2, box_y, box_w, 11, UiColor::rgba(0, 0, 0, 160));
    ctx.border(2, box_y, box_w, 11, pal::PANEL_BORDER);
    let avail_px = (box_w - 8).max(0) as usize;
    let full = hud_str(
        &hud.chat_input.text,
        crate::hud_widgets::MAX_CHAT_INPUT_CELLS,
    );
    let (text, caret_px) = chat_input_window(&full, hud.chat_input.cursor(), avail_px);
    ctx.text(4, box_y + 2, 1, pal::TEXT, &text);
    let caret_x = (4 + caret_px).min(2 + box_w - 3);
    ctx.fill(caret_x, box_y + 2, 1, 7, pal::TEXT);

    // `ChatSession`'s `CommandSuggestions` state is the authoritative
    // source: its `suggestion_rows()` window is vanilla `SuggestionsList`'s
    // 10-row scroll window with the Tab-selected entry highlighted. The
    // legacy `hud.chat_input.completions` popup stays as the fallback
    // while the session has no candidates.
    // `options.autoSuggestCommands` (`autoSuggestions`, default ON) gates
    // the whole `CommandSuggestions` popup; the completion state itself is
    // untouched, so re-enabling restores the pending matches.
    if !ctx.state.settings.vanilla.auto_suggest_commands {
        return;
    }
    let session: &crate::state::ChatSession = &ctx.state.chat_session;
    let (s_start, s_end) = session.suggestion_rows();
    if s_end > s_start {
        chat_session_suggestions_popup(ctx, session, s_start, s_end, w, box_y);
        return;
    }
    let rows = hud.chat_input.completions.len().min(10);
    if rows > 0 {
        let widest = hud
            .chat_input
            .completions
            .iter()
            .take(rows)
            .map(|cand| crate::draw::text_width(&hud_str(cand, 40), 1) as i32)
            .max()
            .unwrap_or(0);
        let pop_w = (widest + 8).min(w - 8);
        let pop_h = rows as i32 * 10 + 2;
        let pop_y = (box_y - 2 - pop_h).max(2);
        let selected = hud.chat_input.selected_completion();
        ctx.fill(4, pop_y, pop_w, pop_h, UiColor::rgba(8, 10, 14, 220));
        ctx.border(4, pop_y, pop_w, pop_h, pal::PANEL_BORDER);
        for (i, cand) in hud.chat_input.completions.iter().take(rows).enumerate() {
            let ry = pop_y + 1 + i as i32 * 10;
            if Some(i) == selected {
                ctx.fill(5, ry, pop_w - 2, 10, UiColor::rgba(80, 88, 110, 120));
            }
            ctx.hud_scratch.clear();
            write_hud_str(cand, 40, &mut ctx.hud_scratch);
            ctx.paint_hud_text(7, ry + 1, 1, pal::TEXT, pop_w - 6);
        }
    }
}

/// Vanilla `SuggestionsList` popup for [`crate::state::ChatSession`]:
/// the dark translucent `start..end` window (at most
/// [`crate::state::CHAT_SUGGESTION_MAX_ROWS`] rows) stacked above the
/// chat input bar, selected entry highlighted yellow.
pub(crate) fn chat_session_suggestions_popup(
    ctx: &mut Ctx,
    session: &crate::state::ChatSession,
    start: usize,
    end: usize,
    w: i32,
    box_y: i32,
) {
    let candidates = &session.suggestions()[start..end];
    let rows = candidates.len();
    if rows == 0 {
        return;
    }
    let widest = candidates
        .iter()
        .map(|cand| crate::draw::text_width(&hud_str(cand, 40), 1) as i32)
        .max()
        .unwrap_or(0);
    let pop_w = (widest + 8).min(w - 8);
    let pop_h = rows as i32 * 10 + 2;
    let pop_y = (box_y - 2 - pop_h).max(2);
    let selected = session.selected_suggestion();
    ctx.fill(4, pop_y, pop_w, pop_h, UiColor::rgba(8, 10, 14, 220));
    ctx.border(4, pop_y, pop_w, pop_h, pal::PANEL_BORDER);
    for (i, cand) in candidates.iter().enumerate() {
        let ry = pop_y + 1 + i as i32 * 10;
        let is_selected = selected == Some(start + i);
        if is_selected {
            ctx.fill(5, ry, pop_w - 2, 10, UiColor::rgba(255, 255, 85, 48));
        }
        ctx.hud_scratch.clear();
        write_hud_str(cand, 40, &mut ctx.hud_scratch);
        ctx.paint_hud_text(
            7,
            ry + 1,
            1,
            if is_selected { pal::WARNING } else { pal::TEXT },
            pop_w - 6,
        );
    }
}

/// Player list overlay (hold-Tab): vanilla-style column-major rows
/// below the bossbars, height-capped to the viewport with a "+N more"
/// tail only when even the widest fitting column set cannot show all.
pub(crate) fn hud_player_list(
    ctx: &mut Ctx,
    hud: &HudState,
    stack: &HudStackGeom,
    boss_bottom: i32,
    lang: UiLang,
) {
    if !hud.show_player_list {
        return;
    }
    let geo = player_list_geometry(hud, stack.w, stack.h, boss_bottom);
    let (px, py, pw, ph) = (geo.panel_x, geo.panel_y, geo.panel_w, geo.panel_h);
    ctx.panel(px, py, pw, ph);
    for (index, line) in hud.tab_header.lines().take(geo.header_rows).enumerate() {
        ctx.ctext(
            stack.cx,
            py + 4 + index as i32 * TAB_LINE_H,
            1,
            pal::TEXT,
            line,
        );
    }
    let title_y = py + 4 + geo.header_rows as i32 * TAB_LINE_H;
    let roster_y = title_y + 10;
    ctx.ctext(
        stack.cx,
        title_y,
        1,
        pal::TEXT,
        &format!(
            "{} ({})",
            tr(lang, "Players", "プレイヤー"),
            hud.players.len()
        ),
    );
    let rows_per_col = geo.stride.max(1);
    for (i, (name, ping)) in hud.players.iter().take(geo.shown).enumerate() {
        let col = i / rows_per_col;
        let row = i % rows_per_col;
        let x = px + 6 + col as i32 * (geo.col_w + 4);
        let y = roster_y + row as i32 * TAB_LINE_H;
        player_head_icon(ctx, name, x, y);
        let tint = hud_color(hud.player_colors.get(i).copied().flatten());
        ctx.hud_scratch.clear();
        write_hud_str(name, 32, &mut ctx.hud_scratch);
        // Name box stops one latency-icon column short of the right edge so the
        // ping bars can never overlap the label.
        ctx.paint_hud_text(
            x + TAB_HEAD_COLUMN,
            y,
            1,
            tint,
            geo.col_w - 30 - TAB_HEAD_COLUMN,
        );
        ping_bars(ctx, x + geo.col_w - 24, y, *ping);
    }
    if geo.extra > 0 {
        let slot = geo.shown;
        let col = slot / rows_per_col;
        let row = slot % rows_per_col;
        ctx.text(
            px + 6 + col as i32 * (geo.col_w + 4) + TAB_HEAD_COLUMN,
            roster_y + row as i32 * TAB_LINE_H,
            1,
            pal::TEXT_DIM,
            &format!("+{} more", geo.extra),
        );
    }
    let footer_y = roster_y + geo.rows_used as i32 * TAB_LINE_H;
    for (index, line) in hud.tab_footer.lines().take(geo.footer_rows).enumerate() {
        ctx.ctext(
            stack.cx,
            footer_y + index as i32 * TAB_LINE_H,
            1,
            pal::TEXT,
            line,
        );
    }
}

/// Vanilla `PlayerTabOverlay.render`'s 8x8 player face, plus the hat layer
/// drawn over it (`PlayerFaceRenderer.render`).
///
/// The pixels come from the GUI sprite atlas: the host packs one face and one
/// hat sprite per listed player under [`tab_face_sprite_key`] /
/// [`tab_hat_sprite_key`], keyed by the same display label this row prints. A
/// label with no binding — an atlas that never loaded, or a roster that arrived
/// after the last pack — gets a visibly distinct placeholder instead of a
/// transparent hole, because a silently blank head column reads as a layout bug
/// rather than as missing assets.
pub(crate) fn player_head_icon(ctx: &mut Ctx, label: &str, row_x: i32, row_y: i32) {
    let (x, y, w, h) = tab_head_rect(row_x, row_y);
    let face = tab_face_sprite_key(label);
    if !ctx.hud_sprite(&face, x, y, w, h) {
        ctx.fill(x, y, w, h, UiColor::rgb(48, 52, 60));
        ctx.border(x, y, w, h, pal::TEXT_DIM);
        return;
    }
    // Hat layer: its own binding, drawn over the face. Absent is legitimate
    // (the player's skin has no hat pixels), so a missing hat key draws nothing.
    let hat = tab_hat_sprite_key(label);
    ctx.hud_sprite(&hat, x, y, w, h);
}

/// Compact Debug HUD box: clipped lines in the configured corner, capped
/// against every other HUD element so nothing is ever drawn on top of
/// another element.
pub(crate) fn hud_compact_debug(
    ctx: &mut Ctx,
    hud: &HudState,
    anchor: CompactDebugHudAnchor,
    stack: &HudStackGeom,
    lines: &[String],
    boss_bottom: i32,
) {
    let pad = 3;
    let mut max_box_w = (stack.w - 8).max(8);
    if hud.show_player_list {
        max_box_w = max_box_w.min(stack.cx - 106).max(8);
    }
    let max_chars = ((max_box_w - 2 * pad) / 8).max(1) as usize;
    let clipped: Vec<String> = lines.iter().map(|line| hud_str(line, max_chars)).collect();
    let text_w = clipped
        .iter()
        .map(|line| text_width(line, 1) as i32)
        .max()
        .unwrap_or(0);
    let box_w = (text_w + 2 * pad).min(max_box_w);
    let left = |box_w: i32| match anchor {
        CompactDebugHudAnchor::TopLeft | CompactDebugHudAnchor::BottomLeft => 4,
        CompactDebugHudAnchor::TopRight | CompactDebugHudAnchor::BottomRight => {
            (stack.w - 4 - box_w).max(4)
        }
    };
    let bx = left(box_w);
    let box_x = bx..(bx + box_w);

    // Nothing may cross below these elements:
    let mut top_edge = 4;
    // Bossbars sit centered at the top.
    if box_x.start < stack.cx + 104 && box_x.end > stack.cx - 104 {
        top_edge = top_edge.max(boss_bottom + 2);
    }
    let mut bottom_edge = match anchor {
        CompactDebugHudAnchor::TopLeft | CompactDebugHudAnchor::TopRight => stack.h - 4,
        CompactDebugHudAnchor::BottomLeft => stack.hotbar_top,
        CompactDebugHudAnchor::BottomRight => stack.stack_bottom,
    };
    // The right stack (subtitles + conflict button) bounds anything
    // reaching its column on the right.
    if box_x.end > stack.stack_left && box_x.start < stack.w - 4 {
        bottom_edge = bottom_edge.min(stack.stack_bottom);
    }
    // Vitals icon columns.
    if box_x.start < stack.vl.end && box_x.end > stack.vl.start {
        bottom_edge = bottom_edge.min(stack.vtop_l - 2);
    }
    if box_x.start < stack.vr.end && box_x.end > stack.vr.start {
        bottom_edge = bottom_edge.min(stack.vtop_r - 2);
    }
    // Hotbar slot cells + XP bar + actionbar band are center-bottom.
    if box_x.start < stack.vitals_right_x && box_x.end > stack.hotbar_block.x {
        bottom_edge = bottom_edge.min(if stack.abar.is_some() {
            stack.hy - 46
        } else {
            stack.hy - 2
        });
    }
    // Chat occupies the left band up to its widest drawn line.
    if stack.chat_right > 0 && box_x.start < stack.chat_right {
        bottom_edge = bottom_edge.min(stack.chat_top - 2);
    }
    let avail = bottom_edge - top_edge;
    let max_lines = ((avail - 2 * pad + 2) / 10).max(0) as usize;
    if max_lines == 0 {
        return;
    }
    let shown: Vec<&String> = clipped.iter().take(max_lines).collect();
    let text_w = shown
        .iter()
        .map(|line| text_width(line, 1) as i32)
        .max()
        .unwrap_or(0);
    let box_w = (text_w + 2 * pad).min(max_box_w);
    let bx = left(box_w);
    let box_h = 2 * pad + shown.len() as i32 * 10 - 2;
    let by = match anchor {
        CompactDebugHudAnchor::TopLeft | CompactDebugHudAnchor::TopRight => top_edge,
        _ => bottom_edge - box_h,
    };
    ctx.fill(bx, by, box_w, box_h, UiColor::rgba(0, 0, 0, 110));
    for (i, line) in shown.iter().enumerate() {
        ctx.text(bx + pad, by + pad + i as i32 * 10, 1, pal::TEXT, line);
    }
}
