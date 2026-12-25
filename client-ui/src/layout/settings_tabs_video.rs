// SPDX-License-Identifier: LGPL-3.0-or-later
//! Video and shader settings tabs.

use crate::state::{AttackIndicator, FPS_CAP_STEPS, SettingKey, WidgetId, tr};
use crate::draw::palette as pal;
use super::*;

pub(crate) fn shaders_tab(ctx: &mut Ctx, y0: i32) {
    let lang = ctx.lang;
    let w = ctx.w;
    let cx = ctx.w / 2;
    let wide = |i: i32| lr(opt_col_x(w, 0), opt_row_y(y0, i), OPT_ROW_W, OPT_H);
    let mut i = 0;

    // Status lines take vanilla rows before the buttons: the active pack,
    // its profile and the selected pack, all centred like the descriptive
    // rows vanilla puts in a list.
    let name = if ctx.state.active_shaderpack_name.is_empty() {
        tr(lang, "Vanilla (Off)", "バニラ (オフ)")
    } else {
        &ctx.state.active_shaderpack_name
    };
    ctx.hud_ctext(
        cx,
        opt_row_y(y0, i) + (OPT_H - 8) / 2,
        1,
        pal::TEXT,
        &format!(
            "{}: {name}",
            tr(lang, "Current Shaderpack", "現在のシェーダーパック")
        ),
        44,
    );
    i += 1;
    if !ctx.state.active_shaderpack_profile.is_empty() {
        ctx.hud_ctext(
            cx,
            opt_row_y(y0, i) + (OPT_H - 8) / 2,
            1,
            pal::TEXT_DIM,
            &ctx.state.active_shaderpack_profile,
            44,
        );
        i += 1;
    }

    let shaders_enabled = ctx.state.settings.shader_quick.shaders_enabled;
    opt_wide_button(
        ctx,
        wide(i),
        WidgetId::ShadersEnabled,
        SettingKey::ShadersEnabled,
        if shaders_enabled {
            tr(lang, "Shaders: ON", "シェーダー: ON")
        } else {
            tr(lang, "Shaders: OFF", "シェーダー: OFF")
        },
    );
    i += 1;
    ctx.tr_btn(
        WidgetId::ShadersOpenOptions,
        wide(i),
        "Open Shader Options...",
        "シェーダー設定を開く...",
    );
    i += 1;
    if let Some(pack) = ctx.state.shader_packs.selected() {
        let label = if pack.title.is_empty() {
            &pack.id
        } else {
            &pack.title
        };
        ctx.hud_ctext(
            cx,
            opt_row_y(y0, i) + (OPT_H - 8) / 2,
            1,
            pal::TEXT_DIM,
            &format!("{}: {label}", tr(lang, "Selected", "選択中")),
            44,
        );
        i += 1;
    }

    // Visual style: an external shader pack always wins — it shows a clean
    // status line and every built-in visual shader yields to it.
    let vs = &ctx.state.settings.visual;
    if let Some(status) = vs.external_shader_status(lang) {
        ctx.hud_ctext(
            cx,
            opt_row_y(y0, i) + (OPT_H - 8) / 2,
            1,
            pal::ACCENT,
            &status,
            44,
        );
    } else {
        opt_wide_button(
            ctx,
            wide(i),
            WidgetId::VisualPreset,
            SettingKey::VisualStylePreset,
            &value_label(
                lang,
                "Visual Style",
                "ビジュアルスタイル",
                vs.preset.label(lang),
            ),
        );
    }
    i += 1;

    // Every toggle left on this page is backed by a live, persisted
    // `VisualStyleSettings` bool that defaults OFF under `Vanilla`. The
    // retired rows — `3D Blocks & Skins`, the duplicate `Night Sky` row and
    // the two unwired `3D Flora` / `3D Blocks` passes — kept their config
    // fields (`blocks_and_skins_3d`, `cubic_3d_flora`, `cubic_3d_blocks`,
    // `world_effects_detail`) so an existing `megu-client.toml` still
    // parses, but the page no longer paints a control it cannot honour.
    let rows = [
        (
            WidgetId::VisualWorldEffects,
            SettingKey::WorldEffects,
            "World Effects",
            "環境エフェクト",
            vs.world_effects,
        ),
        (
            WidgetId::VisualCameraMotion,
            SettingKey::CameraMicroMotion,
            "Camera Motion",
            "カメラの微揺れ",
            vs.camera_micro_motion,
        ),
        // Independent opt-in cubic passes: each is a plain OFF/ON bool on
        // `VisualStyleSettings`, default `false` under `Vanilla`, and never
        // gated by the `MeguNatural` preset — they compose with it freely.
        (
            WidgetId::VisualHybridCubicClouds,
            SettingKey::HybridCubicClouds,
            "Cubic Clouds",
            "立体リアル雲",
            vs.hybrid_cubic_clouds,
        ),
        (
            WidgetId::VisualStellarNightSky,
            SettingKey::StellarNightSky,
            "Stellar Sky",
            "天空の光",
            vs.stellar_night_sky,
        ),
    ];
    for (index, (id, key, en, ja, on)) in rows.iter().enumerate() {
        opt_wide_button(
            ctx,
            wide(i + index as i32),
            *id,
            *key,
            &toggle_label(lang, en, ja, *on),
        );
    }
}

/// Megu's `Video` tab (`Megu Settings...`): Megu-exclusive video extras only
/// (zero vanilla Minecraft video settings mixed in — those live exclusively
/// on Vanilla `Options -> Video Settings...`).
pub(crate) fn video_tab(ctx: &mut Ctx, y0: i32) {
    video_megu_rows(ctx, y0);
}

/// Vanilla 1.21.1 `VideoSettingsScreen` (`frl.m()`), in exact shipped order:
/// row 0 = wide `310×20` `Biome Blend` (`list.addBig`), followed by rows
/// 1..=12 (`list.addSmall`) ending on `Menu Background Blur`.
pub(crate) fn video_vanilla_rows(ctx: &mut Ctx, y0: i32) {
    let lang = ctx.lang;
    let v = ctx.state.settings.video.clone();
    let vanilla = ctx.state.settings.vanilla.clone();
    let gui_scale = ctx.state.settings.gui_scale;
    let gamma_pct = ctx.state.settings.gamma_pct;
    let fullscreen = ctx.state.settings.fullscreen;
    let w = ctx.w;
    let row = |i: i32, col: i32| opt_rect(w, y0, i, col);
    let wide = |i: i32| lr(opt_col_x(w, 0), opt_row_y(y0, i), OPT_ROW_W, OPT_H);

    // Row 0 (`list.addBig(biomeBlendRadius)`): `0` = OFF, `r` = `(2r+1)x(2r+1)`.
    let biome_blend_radius = vanilla.biome_blend_radius;
    let blend_text = if biome_blend_radius == 0 {
        ctx.vtr("options.off", "OFF", "オフ").to_owned()
    } else {
        let side = u32::from(biome_blend_radius) * 2 + 1;
        format!("{side}x{side}")
    };
    let biome_cap = ctx.vopt_value(
        "options.biomeBlendRadius",
        "Biome Blend",
        "バイオームの混色",
        &blend_text,
    );
    opt_slider_row(
        ctx,
        wide(0),
        OptSlot::Live(
            WidgetId::VideoBiomeBlendRadius,
            SettingKey::VideoBiomeBlendRadius,
        ),
        &biome_cap,
        f32::from(biome_blend_radius) / 7.0,
    );

    // Row 1: `(Graphics, Render Distance)`.
    let gfx_key = match vanilla.graphics_mode.min(2) {
        0 => "options.graphics.fast",
        2 => "options.graphics.fabulous",
        _ => "options.graphics.fancy",
    };
    let gfx_val = ctx
        .state
        .translate(gfx_key, graphics_mode_label(lang, vanilla.graphics_mode))
        .to_owned();
    opt_cycle_v(
        ctx,
        row(1, 0),
        OptSlot::Live(WidgetId::VideoGraphicsMode, SettingKey::VideoGraphicsMode),
        "options.graphics",
        ("Graphics", "グラフィック"),
        &gfx_val,
    );
    let rd_val = if ctx.state.translations.is_empty() {
        v.view_distance.to_string()
    } else {
        let n = v.view_distance.to_string();
        ctx.state.translate_fmt("options.chunks", "%s chunks", &[&n])
    };
    let rd_cap = ctx.vopt_value(
        "options.renderDistance",
        "Render Distance",
        "描画距離",
        &rd_val,
    );
    opt_slider_row(
        ctx,
        row(1, 1),
        OptSlot::Live(WidgetId::VideoViewDistance, SettingKey::VideoViewDistance),
        &rd_cap,
        v.view_distance.saturating_sub(2) as f32 / 30.0,
    );

    // Row 2: `(Chunk Builder, Simulation Distance)`.
    let pcu_key = match vanilla.prioritize_chunk_updates.min(2) {
        1 => "options.prioritizeChunkUpdates.byPlayer",
        2 => "options.prioritizeChunkUpdates.nearby",
        _ => "options.prioritizeChunkUpdates.none",
    };
    let pcu_val = ctx
        .state
        .translate(
            pcu_key,
            prioritize_chunk_updates_label(lang, vanilla.prioritize_chunk_updates),
        )
        .to_owned();
    opt_cycle_v(
        ctx,
        row(2, 0),
        OptSlot::Live(
            WidgetId::VideoPrioritizeChunkUpdates,
            SettingKey::VideoPrioritizeChunkUpdates,
        ),
        "options.prioritizeChunkUpdates",
        ("Chunk Builder", "チャンクビルダー"),
        &pcu_val,
    );
    let simulation_distance = vanilla.simulation_distance;
    let (sim_min, sim_max) = crate::vanilla_options::SIMULATION_DISTANCE_RANGE;
    let sim_val = if ctx.state.translations.is_empty() {
        simulation_distance.to_string()
    } else {
        let n = simulation_distance.to_string();
        ctx.state.translate_fmt("options.chunks", "%s chunks", &[&n])
    };
    let sim_cap = ctx.vopt_value(
        "options.simulationDistance",
        "Simulation Distance",
        "シミュレーション距離",
        &sim_val,
    );
    opt_slider_row(
        ctx,
        row(2, 1),
        OptSlot::Live(
            WidgetId::VideoSimulationDistance,
            SettingKey::VideoSimulationDistance,
        ),
        &sim_cap,
        (simulation_distance.saturating_sub(sim_min)) as f32
            / (sim_max.saturating_sub(sim_min)).max(1) as f32,
    );

    // Row 3: `(Smooth Lighting, Max Framerate)`.
    let smooth_val = ctx.vonoff(v.smooth_lighting).to_owned();
    opt_cycle_v(
        ctx,
        row(3, 0),
        OptSlot::Live(
            WidgetId::VideoSmoothLighting,
            SettingKey::VideoSmoothLighting,
        ),
        "options.ao",
        ("Smooth Lighting", "スムーズ照明"),
        &smooth_val,
    );
    let fps = match v.fps_cap {
        crate::state::FPS_CAP_UNLIMITED => {
            if ctx.state.translations.is_empty() {
                v.fps_cap_label(lang)
            } else {
                ctx.vtr("options.framerateLimit.max", "Unlimited", "無制限")
                    .to_owned()
            }
        }
        crate::state::FPS_CAP_MATCH_MONITOR => v.fps_cap_label(lang),
        cap => format!("{cap} fps"),
    };
    let fps_cap = ctx.vopt_value("options.framerateLimit", "Max Framerate", "最大FPS", &fps);
    opt_slider_row(
        ctx,
        row(3, 1),
        OptSlot::Live(WidgetId::VideoFpsSlider, SettingKey::VideoFpsCap),
        &fps_cap,
        v.fps_step_index() as f32 / (FPS_CAP_STEPS.len() - 1) as f32,
    );

    // Row 4: `(VSync, View Bobbing)`.
    let vsync_val = ctx.vonoff(v.vsync).to_owned();
    opt_cycle_v(
        ctx,
        row(4, 0),
        OptSlot::Live(WidgetId::VideoVsync, SettingKey::VideoVsync),
        "options.vsync",
        ("VSync", "垂直同期"),
        &vsync_val,
    );
    let bob_val = ctx.vonoff(vanilla.view_bobbing).to_owned();
    opt_cycle_v(
        ctx,
        row(4, 1),
        OptSlot::Live(WidgetId::VideoViewBobbing, SettingKey::VideoViewBobbing),
        "options.viewBobbing",
        ("View Bobbing", "視点の揺れ"),
        &bob_val,
    );

    // Row 5: `(GUI Scale, Attack Indicator)`.
    let scale = if gui_scale == 0 {
        ctx.vtr("options.guiScale.auto", "Auto", "自動").to_owned()
    } else {
        gui_scale.to_string()
    };
    opt_cycle_v(
        ctx,
        row(5, 0),
        OptSlot::Live(WidgetId::VideoGuiScale, SettingKey::DisplayGuiScale),
        "options.guiScale",
        ("GUI Scale", "GUIスケール"),
        &scale,
    );
    let atk_key = match vanilla.attack_indicator.min(2) {
        0 => "options.off",
        2 => "options.attack.hotbar",
        _ => "options.attack.crosshair",
    };
    let atk_val = ctx
        .state
        .translate(
            atk_key,
            AttackIndicator::from_id(vanilla.attack_indicator).label(lang),
        )
        .to_owned();
    opt_cycle_v(
        ctx,
        row(5, 1),
        OptSlot::Live(
            WidgetId::VideoAttackIndicator,
            SettingKey::VideoAttackIndicator,
        ),
        "options.attackIndicator",
        ("Attack Indicator", "攻撃表示"),
        &atk_val,
    );

    // Row 6: `(Brightness, Clouds)`.
    let gamma_cap = ctx.vopt_percent("options.gamma", "Brightness", "明るさ", i32::from(gamma_pct));
    opt_slider_row(
        ctx,
        row(6, 0),
        OptSlot::Live(WidgetId::VideoGamma, SettingKey::DisplayGamma),
        &gamma_cap,
        (gamma_pct as f32 / 100.0).clamp(0.0, 1.0),
    );
    let clouds_key = match v.clouds {
        crate::state::CloudSetting::Off => "options.off",
        crate::state::CloudSetting::Fast => "options.clouds.fast",
        crate::state::CloudSetting::Fancy => "options.clouds.fancy",
    };
    let clouds_val = ctx
        .state
        .translate(clouds_key, v.clouds.label(lang))
        .to_owned();
    opt_cycle_v(
        ctx,
        row(6, 1),
        OptSlot::Live(WidgetId::VideoClouds, SettingKey::VideoClouds),
        "options.renderClouds",
        ("Clouds", "雲"),
        &clouds_val,
    );

    // Row 7: `(Fullscreen, Particles)`.
    let fs_val = ctx.vonoff(fullscreen).to_owned();
    opt_cycle_v(
        ctx,
        row(7, 0),
        OptSlot::Live(WidgetId::VideoFullscreen, SettingKey::DisplayFullscreen),
        "options.fullscreen",
        ("Fullscreen", "フルスクリーン"),
        &fs_val,
    );
    let part_key = match vanilla.particles.min(2) {
        1 => "options.particles.decreased",
        2 => "options.particles.minimal",
        _ => "options.particles.all",
    };
    let part_val = ctx
        .state
        .translate(part_key, particles_label(lang, vanilla.particles))
        .to_owned();
    opt_cycle_v(
        ctx,
        row(7, 1),
        OptSlot::Live(WidgetId::VideoParticles, SettingKey::VideoParticles),
        "options.particles",
        ("Particles", "パーティクル"),
        &part_val,
    );

    // Row 8: `(Mipmap Levels, Entity Shadows)`.
    let mipmap_levels = vanilla.mipmap_levels;
    let mip_val = mipmap_levels.to_string();
    let mip_cap = ctx.vopt_value(
        "options.mipmapLevels",
        "Mipmap Levels",
        "ミップマップレベル",
        &mip_val,
    );
    opt_slider_row(
        ctx,
        row(8, 0),
        OptSlot::Live(WidgetId::VideoMipmapLevels, SettingKey::VideoMipmapLevels),
        &mip_cap,
        f32::from(mipmap_levels) / 4.0,
    );
    let es_val = ctx.vonoff(v.entity_shadows).to_owned();
    opt_cycle_v(
        ctx,
        row(8, 1),
        OptSlot::Live(WidgetId::VideoEntityShadows, SettingKey::VideoEntityShadows),
        "options.entityShadows",
        ("Entity Shadows", "エンティティの影"),
        &es_val,
    );

    // Row 9: `(Distortion Effects, Entity Distance)`.
    let screen_effect_scale = vanilla.screen_effect_scale;
    let screen_fx_cap = ctx.vopt_percent(
        "options.screenEffectScale",
        "Distortion Effects",
        "画面のひずみ",
        (screen_effect_scale * 100.0).round() as i32,
    );
    opt_slider_row(
        ctx,
        row(9, 0),
        OptSlot::Live(
            WidgetId::VideoScreenEffectScale,
            SettingKey::VideoScreenEffectScale,
        ),
        &screen_fx_cap,
        screen_effect_scale as f32,
    );
    // `Options.entityDistanceScaling()`: `0.5..=5.0` → `50%..=500%`.
    let entity_distance_scaling = vanilla.entity_distance_scaling;
    let ed_cap = ctx.vopt_percent(
        "options.entityDistanceScaling",
        "Entity Distance",
        "エンティティ距離",
        (entity_distance_scaling * 100.0).round() as i32,
    );
    opt_slider_row(
        ctx,
        row(9, 1),
        OptSlot::Live(
            WidgetId::VideoEntityDistanceScaling,
            SettingKey::VideoEntityDistanceScaling,
        ),
        &ed_cap,
        ((entity_distance_scaling - 0.5) / 4.5).clamp(0.0, 1.0) as f32,
    );

    // Row 10: `(FOV Effects, Autosave Indicator)`.
    let fov_effect_scale = vanilla.fov_effect_scale;
    let fov_fx_cap = ctx.vopt_percent(
        "options.fovEffectScale",
        "FOV Effects",
        "画角エフェクト",
        (fov_effect_scale * 100.0).round() as i32,
    );
    opt_slider_row(
        ctx,
        row(10, 0),
        OptSlot::Live(
            WidgetId::VideoFovEffectScale,
            SettingKey::VideoFovEffectScale,
        ),
        &fov_fx_cap,
        fov_effect_scale as f32,
    );
    let autosave_val = ctx.vonoff(vanilla.show_autosave_indicator).to_owned();
    opt_cycle_v(
        ctx,
        row(10, 1),
        OptSlot::Live(
            WidgetId::VideoAutosaveIndicator,
            SettingKey::VideoAutosaveIndicator,
        ),
        "options.autosaveIndicator",
        ("Autosave Indicator", "オートセーブ表示"),
        &autosave_val,
    );

    // Row 11: `(Glint Speed, Glint Strength)`.
    let glint_speed = vanilla.glint_speed;
    let gs_cap = ctx.vopt_percent(
        "options.glintSpeed",
        "Glint Speed",
        "グリントの速度",
        (glint_speed * 100.0).round() as i32,
    );
    opt_slider_row(
        ctx,
        row(11, 0),
        OptSlot::Live(WidgetId::VideoGlintSpeed, SettingKey::VideoGlintSpeed),
        &gs_cap,
        glint_speed as f32,
    );
    let glint_strength = vanilla.glint_strength;
    let gst_cap = ctx.vopt_percent(
        "options.glintStrength",
        "Glint Strength",
        "グリントの量",
        (glint_strength * 100.0).round() as i32,
    );
    opt_slider_row(
        ctx,
        row(11, 1),
        OptSlot::Live(
            WidgetId::VideoGlintStrength,
            SettingKey::VideoGlintStrength,
        ),
        &gst_cap,
        glint_strength as f32,
    );

    // Row 12: `(Menu Background Blur)` — `0` displays `"OFF"` like Vanilla.
    let blur_text = if v.menu_background_blurriness == 0 {
        ctx.vtr("options.off", "OFF", "オフ").to_owned()
    } else {
        v.menu_background_blurriness.to_string()
    };
    let blur_cap = ctx.vopt_value(
        "options.accessibility.menu_background_blurriness",
        "Menu Background Blur",
        "メニューのぼかし",
        &blur_text,
    );
    opt_slider_row(
        ctx,
        row(12, 0),
        OptSlot::Live(WidgetId::VideoMenuBlur, SettingKey::VideoMenuBlur),
        &blur_cap,
        v.menu_blur_frac(),
    );
}

/// Megu's exclusive video extras (starting at row 0 on `Megu Settings -> Video`):
/// preset, LOD, GPU backend, background FPS, host RAM budget, custom framerate
/// field, opt-in lighting/gameplay toggles, lazy cave meshing, and scope note.
/// Zero vanilla Minecraft video settings appear here.
pub(crate) fn video_megu_rows(ctx: &mut Ctx, y0: i32) {
    let lang = ctx.lang;
    let v = &ctx.state.settings.video;
    let row = row_slots(ctx, y0);

    opt_cycle(
        ctx,
        row(0, 0),
        OptSlot::Live(WidgetId::VideoPreset, SettingKey::VideoPreset),
        ("Preset", "プリセット"),
        v.preset.label(lang),
    );
    opt_cycle(
        ctx,
        row(0, 1),
        OptSlot::Live(WidgetId::VideoLod, SettingKey::VideoLod),
        ("Far Plane", "遠方距離"),
        v.lod.label(lang),
    );
    opt_cycle(
        ctx,
        row(1, 0),
        OptSlot::Live(WidgetId::VideoGpuBackend, SettingKey::VideoGpuBackend),
        ("GPU", "GPU"),
        v.gpu_backend.label(lang),
    );
    let bg_label = if v.background_fps == 0 {
        tr(lang, "OFF", "オフ").to_string()
    } else {
        format!("{} fps", v.background_fps)
    };
    opt_cycle(
        ctx,
        row(1, 1),
        OptSlot::Live(WidgetId::VideoBackgroundFps, SettingKey::VideoBackgroundFps),
        ("Background FPS", "バックFPS"),
        &bg_label,
    );
    opt_slider_row(
        ctx,
        row(2, 0),
        OptSlot::Live(WidgetId::VideoRamBudget, SettingKey::VideoRamBudget),
        &opt_value(
            lang,
            "Host RAM Budget",
            "RAM",
            v.ram_budget_label(lang),
        ),
        v.ram_budget_frac(),
    );
    ctx.textfield(
        WidgetId::VideoFpsField,
        row(2, 1),
        ctx.state.fps_field_text(),
        ctx.state.fps_field_active(),
        tr(lang, "custom framerate", "カスタムfps"),
    );
    opt_cycle(
        ctx,
        row(3, 0),
        OptSlot::Live(WidgetId::VideoDynamicLights, SettingKey::VideoDynamicLights),
        ("Dynamic Lights", "動くライト"),
        onoff(v.dynamic_lights),
    );
    opt_cycle(
        ctx,
        row(3, 1),
        OptSlot::Live(
            WidgetId::VideoComfortExposure,
            SettingKey::VideoComfortExposure,
        ),
        ("Eye-Comfort Exposure", "まぶしさ抑制"),
        onoff(v.comfort_exposure),
    );
    opt_cycle(
        ctx,
        row(4, 0),
        OptSlot::Live(
            WidgetId::VideoIndirectLightBounce,
            SettingKey::VideoIndirectLightBounce,
        ),
        ("Light Bounce", "間接光"),
        onoff(v.indirect_light_bounce),
    );
    opt_cycle(
        ctx,
        row(4, 1),
        OptSlot::Live(
            WidgetId::VideoEnchantmentGlint,
            SettingKey::VideoEnchantmentGlint,
        ),
        ("Enchantment Glint", "エンチャント輝き"),
        onoff(v.enchantment_glint),
    );
    opt_cycle(
        ctx,
        row(5, 0),
        OptSlot::Live(
            WidgetId::VideoDirectionalShadowGameplay,
            SettingKey::VideoDirectionalShadowGameplay,
        ),
        ("Shadow Gameplay", "影のゲームプレイ"),
        onoff(v.directional_shadow_gameplay),
    );
    opt_cycle(
        ctx,
        row(5, 1),
        OptSlot::Live(
            WidgetId::VideoLazyCatchupGameplay,
            SettingKey::VideoLazyCatchupGameplay,
        ),
        ("Unloaded Catch-Up", "未読込の追いつき"),
        onoff(v.lazy_catchup_gameplay),
    );
    opt_cycle(
        ctx,
        row(6, 0),
        OptSlot::Live(
            WidgetId::VideoLazyCaveMeshing,
            SettingKey::VideoLazyCaveMeshing,
        ),
        ("Lazy Cave Meshing", "洞窟メッシュ遅延"),
        onoff(v.lazy_cave_meshing),
    );

    let tail = row(7, 0);
    if ctx.state.fps_field_error() {
        ctx.text(
            tail.x,
            tail.y + 6,
            1,
            pal::DANGER,
            tr(lang, "use 0 or 10-2000", "0 または 10-2000"),
        );
    } else {
        ctx.text(
            tail.x,
            tail.y + 6,
            1,
            pal::TEXT_DIM,
            tr(
                lang,
                "Extra rows apply to local & hosted worlds",
                "追加の設定はローカル・フレンドワールドのみ",
            ),
        );
    }
}
