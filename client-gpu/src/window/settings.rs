// SPDX-License-Identifier: LGPL-3.0-or-later
//! Settings transport: `ClientSettings` <-> `UiSettings` mapping, `options.txt` merge helpers and boot env toggles.

use super::*;

/// The shipped binding model, for display-free callers (`route_key*`) and
/// tests that have no live [`ClientSettings`]. One owner: it is exactly
/// [`ClientSettings::default`].
pub(in crate::window) fn default_client_settings() -> &'static ClientSettings {
    static DEFAULTS: std::sync::OnceLock<ClientSettings> = std::sync::OnceLock::new();
    DEFAULTS.get_or_init(ClientSettings::default)
}

/// Every vanilla subtitle row is a `subtitles.<sound path>` translation key;
/// nothing else in the lang document is read by the overlay.
pub(in crate::window) const SUBTITLE_LANG_KEY_PREFIX: &str = "subtitles.";

/// Cap on one lang document read while collecting subtitle rows. 1.21.1's
/// `en_us.json` is well under a megabyte, so this leaves room for a translated
/// table plus a resource-pack layer without letting a malformed pack stream.
pub(in crate::window) const MAX_SUBTITLE_LANG_BYTES: usize = 8 * 1024 * 1024;

/// Load the active language's `subtitles.*` rows from the vanilla asset chain.
///
/// Vanilla `SubtitleOverlay` draws `sound.getSubtitleText()`, a
/// `Component.translatable("subtitles.…")` the loaded `LanguageManager`
/// resolves — `sounds.json` itself carries only the key. `LiveSession` owns the
/// session-side overlay, so the host hands it the table the UI translates
/// through: `minecraft/lang/<locale>.json` read through
/// [`crate::vanilla_bootstrap::AssetPackChain`], so resource packs and the
/// client JAR override the object store in vanilla lookup order.
///
/// `None` when no layer carries the document (a host with no local install).
/// The session then keeps rendering the key verbatim, which is exactly what
/// vanilla shows for a key its lang file lacks — a missing translation stays
/// visible instead of being humanized into a plausible-looking string.
pub(in crate::window) fn load_subtitle_lang_table(paths: &SessionPaths, locale: &str) -> Option<HashMap<String, String>> {
    let chain = crate::vanilla_bootstrap::AssetPackChain::for_session(paths);
    let bytes = chain.read_asset(
        &format!("minecraft/lang/{locale}.json"),
        MAX_SUBTITLE_LANG_BYTES,
    )?;
    let text = std::str::from_utf8(&bytes).ok()?;
    let doc = megu_core::json::parse_json(text).ok()?;
    let mut table = HashMap::new();
    for (key, value) in doc.as_object()? {
        if !key.starts_with(SUBTITLE_LANG_KEY_PREFIX) {
            continue;
        }
        if let Some(row) = value.as_str() {
            table.insert(key.clone(), row.to_owned());
        }
    }
    (!table.is_empty()).then_some(table)
}

/// Read the complete `resourcePacks` stack, preserving official built-in
/// ids while normalizing `file/<name>` entries to resourcepack directory
/// names. Missing or malformed options yield an empty stack (vanilla only).
pub(crate) fn configured_resource_pack_stack(game_dir: &std::path::Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(game_dir.join("options.txt")) else {
        return Vec::new();
    };
    resource_pack_stack_from_options_txt(&text)
}

/// Decode the `resourcePacks:` line of one `options.txt` body — the parser
/// behind the startup seed of the client-owned resource-pack stack.
pub(in crate::window) fn resource_pack_stack_from_options_txt(text: &str) -> Vec<String> {
    let Some(value) = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("resourcePacks:"))
    else {
        return Vec::new();
    };
    let Ok(parsed) = megu_core::json::parse_json(value) else {
        return Vec::new();
    };
    let megu_core::json::JsonValue::Array(entries) = parsed else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for raw in entries.iter().filter_map(|entry| entry.as_str()) {
        let normalized = raw.strip_prefix("file/").unwrap_or(raw);
        if normalized == "vanilla"
            || normalized == "fabric"
            || normalized.is_empty()
            || normalized.contains("..")
            || normalized.contains('\\')
            || normalized.starts_with('/')
        {
            continue;
        }
        if !out.iter().any(|existing| existing == normalized) {
            out.push(normalized.to_owned());
        }
    }
    out
}

pub(in crate::window) fn json_string_literal(value: &str) -> String {
    let mut out = String::from("\"");
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch < ' ' => out.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

pub(in crate::window) fn resource_pack_option_json(selection: &[String]) -> String {
    let entries = selection
        .iter()
        .map(|entry| {
            if entry == "programmer_art"
                || entry == "high_contrast"
                || entry.starts_with("minecraft:")
            {
                json_string_literal(entry)
            } else {
                json_string_literal(&format!("file/{entry}"))
            }
        })
        .collect::<Vec<_>>()
        .join(",");
    format!("[{entries}]")
}

/// Build the `options.txt` body that carries `selection` in `resourcePacks:`
/// while preserving every other key of `old`. Pure: the disk lane owns the
/// file read and the atomic tmp+rename write.
pub(in crate::window) fn merge_resource_pack_stack(old: &str, selection: &[String]) -> String {
    let replacement = format!("resourcePacks:{}", resource_pack_option_json(selection));
    let mut replaced = false;
    let mut lines = Vec::new();
    for line in old.lines() {
        if line.trim_start().starts_with("resourcePacks:") {
            if !replaced {
                lines.push(replacement.clone());
                replaced = true;
            }
        } else {
            lines.push(line.to_owned());
        }
    }
    if !replaced {
        lines.push(replacement);
    }
    let mut body = lines.join("\n");
    body.push('\n');
    body
}

/// Merge the vanilla options sub-screens' `Options` fields into `old` —
/// `client-ui`'s codec owns the key set and value formats, so a vanilla file
/// round-trips byte-for-byte on the keys it shares and every unrelated key
/// survives untouched. `None` when the file already holds exactly that body.
pub(in crate::window) fn merge_vanilla_options(old: &str, settings: &UiSettings) -> Option<String> {
    let body = settings.merge_options_txt(old);
    (body != old).then_some(body)
}

pub(in crate::window) fn resolve_shaderpack_path(game_dir: Option<&std::path::Path>, pack: &str) -> String {
    let path = std::path::Path::new(pack);
    if path.is_absolute() {
        return path.display().to_string();
    }
    let root = game_dir.unwrap_or_else(|| std::path::Path::new("."));
    let joined = if path.components().count() == 1 {
        root.join("shaderpacks").join(path)
    } else {
        root.join(path)
    };
    joined.display().to_string()
}

/// Mirror the persisted `client-app` settings into `UiSettings` — every
/// UI-visible key the file defines (video/audio/camera/QoL/fair-play)
/// lands on its widget state so `apply_settings` activates it. UI-only
/// surfaces (visual style, locale, shader quick-toggle, language) stay
/// untouched.
pub(in crate::window) fn apply_client_settings_to_ui(src: &ClientSettings, ui: &mut UiSettings) {
    ui.fullscreen = src.fullscreen;
    ui.mouse_invert_y = src.mouse_invert_y;
    ui.gamma_pct = src.gamma_pct.clamp(50, 200);
    ui.gui_scale = src.gui_scale.min(4);
    ui.keys = megu_ui::state::KeyBindings {
        forward: src.keys.forward.clone(),
        back: src.keys.back.clone(),
        left: src.keys.left.clone(),
        right: src.keys.right.clone(),
        jump: src.keys.jump.clone(),
        sneak: src.keys.sneak.clone(),
        sprint: src.keys.sprint.clone(),
        inventory: src.keys.inventory.clone(),
        drop: src.keys.drop.clone(),
        swap_offhand: src.keys.swap_offhand.clone(),
        chat: src.keys.chat.clone(),
        command: src.keys.command.clone(),
        zoom: src.keys.zoom.clone(),
        camera_toggle: src.keys.camera_toggle.clone(),
        fullscreen: src.keys.fullscreen.clone(),
        advancements: src.keys.advancements.clone(),
        sort_inventory: src.keys.sort_inventory.clone(),
    };
    // The extra-keybind map is the second half of the binding model: every
    // vanilla action newer than the legacy seventeen (`key.attack`,
    // `key.hotbar.*`, `key.playerList`, ...) and every mod/Megu `KeyMapping`
    // lives here. Seed Megu's built-in defaults first so legacy/fresh settings
    // files inherit them, then let persisted entries (including explicit `""`
    // unbinds) override.
    ui.extra_keybinds = UiSettings::builtin_extra_keybinds();
    for (key, value) in &src.extra_keybinds {
        ui.extra_keybinds.insert(key.clone(), value.clone());
    }
    ui.shader_quick.shaders_enabled = src.shaders_enabled;
    ui.qol_looking_at_hud = src.builtin_looking_at_hud;
    ui.inventory_drag_controls = src.inventory_drag_controls;
    ui.qol_inventory_sort = src.builtin_inventory_sort;
    ui.zsh_command_bar = src.zsh_command_bar;
    ui.qol.show_support_links = src.show_support_links;
    ui.qol.show_subtitles = src.show_subtitles;
    ui.plamo_auto_translation_pack = src.plamo_auto_translation_pack;
    ui.qol.compact_debug_hud.enabled = src.compact_debug_hud_enabled;
    ui.qol.compact_debug_hud.show_fps = src.compact_debug_hud_segments & (1 << 0) != 0;
    ui.qol.compact_debug_hud.show_coords = src.compact_debug_hud_segments & (1 << 1) != 0;
    ui.qol.compact_debug_hud.show_biome = src.compact_debug_hud_segments & (1 << 2) != 0;
    ui.qol.compact_debug_hud.show_facing = src.compact_debug_hud_segments & (1 << 3) != 0;
    ui.qol.compact_debug_hud.show_ping = src.compact_debug_hud_segments & (1 << 4) != 0;
    ui.qol.compact_debug_hud.show_mspt_tps = src.compact_debug_hud_segments & (1 << 5) != 0;
    ui.qol.compact_debug_hud.show_light_level = src.compact_debug_hud_segments & (1 << 6) != 0;
    ui.qol.compact_debug_hud.show_chunks_entities = src.compact_debug_hud_segments & (1 << 7) != 0;
    ui.qol.compact_debug_hud.show_ram = src.compact_debug_hud_segments & (1 << 8) != 0;
    ui.video.preset = match src.preset {
        QualityPreset::Fast => VideoPreset::Fast,
        QualityPreset::Balanced => VideoPreset::Balanced,
        QualityPreset::High => VideoPreset::High,
        QualityPreset::Ultra => VideoPreset::Ultra,
        QualityPreset::Custom => VideoPreset::Custom,
    };
    ui.video.view_distance = src.view_distance;
    ui.video.lod = match src.distant_horizon {
        DistantHorizon::Off => LodMode::Off,
        DistantHorizon::Medium => LodMode::Medium,
        DistantHorizon::Far => LodMode::Far,
    };
    ui.video.gpu_backend = match src.gpu_backend {
        megu_client_mesh::RenderBackendPreference::Auto => GpuBackend::Auto,
        megu_client_mesh::RenderBackendPreference::MeshShader => GpuBackend::MeshShader,
        megu_client_mesh::RenderBackendPreference::ComputeIndirect => GpuBackend::ComputeIndirect,
        megu_client_mesh::RenderBackendPreference::Classic => GpuBackend::Classic,
        megu_client_mesh::RenderBackendPreference::ClassicLowSpec => GpuBackend::ClassicLowSpec,
    };
    ui.video.fps_cap = src.max_fps.unwrap_or(0);
    ui.video.background_fps = src.background_fps_limit;
    ui.video.vsync = src.vsync;
    ui.video.smooth_lighting = src.smooth_lighting;
    ui.video.clouds = match src.clouds {
        CloudMode::Off => megu_ui::state::CloudSetting::Off,
        CloudMode::Fast => megu_ui::state::CloudSetting::Fast,
        CloudMode::Fancy => megu_ui::state::CloudSetting::Fancy,
    };
    ui.video.entity_shadows = src.entity_shadows;
    ui.video.comfort_exposure = src.comfort_exposure;
    ui.video.dynamic_lights = src.dynamic_lights;
    ui.video.enchantment_glint = src.enchantment_glint;
    ui.video.indirect_light_bounce = src.indirect_light_bounce;
    ui.video.directional_shadow_gameplay = src.directional_shadow_gameplay;
    ui.video.lazy_catchup_gameplay = src.lazy_catchup_gameplay;
    ui.video.lazy_cave_meshing = src.lazy_cave_meshing;
    ui.video.ram_budget_mib = src.ram_budget_mib;
    // Refresh the detected host-RAM bound so the budget slider always
    // reflects the real machine, not a stale boot-time probe.
    ui.video.host_total_ram_mib = megu_ui::state::detect_host_total_ram_mib();
    ui.audio.master = src.volume_master;
    ui.audio.music = src.volume_music;
    // The five `avq` buses the first slice of the Sound screen shipped
    // without: `record` (`avq.c`), `weather` (`avq.d`), `player` (`avq.h`),
    // `ambient` (`avq.i`) and `voice` (`avq.j`), plus vanilla's HRTF toggle.
    ui.audio.record = src.volume_record;
    ui.audio.weather = src.volume_weather;
    ui.audio.blocks = src.volume_blocks;
    ui.audio.hostile = src.volume_hostile;
    ui.audio.friendly = src.volume_friendly;
    ui.audio.players = src.volume_players;
    ui.audio.ambient = src.volume_ambient;
    ui.audio.voice = src.volume_voice;
    ui.audio.directional_audio = src.directional_audio;
    // Opt-in proximity voice (`VCR1`): the file owns the switch and its three
    // companions, so a restart resumes the player's choice instead of the
    // `AudioSettings::default` "off / push-to-talk / unmuted / normal speech".
    ui.audio.proximity_voice_enabled = src.proximity_voice_enabled;
    ui.audio.voice_push_to_talk = src.voice_push_to_talk;
    ui.audio.voice_mic_muted = src.voice_mic_muted;
    ui.audio.voice_whisper = src.voice_whisper;
    ui.audio.max_volume_cap = (src.qol.max_volume_cap * 100.0).round() as u8;
    ui.audio.max_concurrent_same_sound = src.qol.max_concurrent_same_sound;
    ui.fov_deg = u16::from(src.fov);
    ui.mouse_sensitivity_pct = src.mouse_sensitivity_pct;
    ui.zoom_divisor_tenths = (src.qol.zoom_divisor * 10.0).round() as u16;
    ui.qol.tool_warn_percent = src.qol.tool_warn_percent;
    ui.qol.prevent_tool_break = src.qol.prevent_tool_break;
    ui.qol.smooth_zoom = src.smooth_zoom;
    ui.qol.chat_history_lines = src.qol.chat_history_lines;
    ui.qol.retain_chat_on_reconnect = src.qol.retain_chat_on_reconnect;
    ui.qol.recipe_overlay_enabled = src.seamless_qol.recipe_overlay_enabled;
    // The remaining opt-in "seamless" helpers, one line each: the settings
    // file owns them and the page mirrors them, so a toggle survives a save
    // instead of round-tripping through TOML unchanged.
    ui.qol.auto_reconnect = src.seamless_qol.auto_reconnect;
    ui.qol.auto_replenish = src.seamless_qol.auto_replenish;
    ui.qol.quick_stack_nearby = src.seamless_qol.quick_stack_nearby;
    ui.qol.food_saturation_preview = src.seamless_qol.food_saturation_preview;
    ui.qol.shulker_tooltip_peek = src.seamless_qol.shulker_tooltip_peek;
    ui.qol.chat_scroll_lock = src.seamless_qol.chat_scroll_lock;
    ui.qol.toast_notifications = src.seamless_qol.toast_notifications;
    // Built-in module #6: the Seamless Portals gate is one settings flag,
    // mirrored here so the Mods-screen toggle reaches the render gate.
    ui.qol.seamless_portals = src.seamless_qol.seamless_portals;
    ui.qol.crash_report_mode = match src.crash_report_mode {
        ClientCrashReportMode::Ask => UiCrashReportMode::Ask,
        ClientCrashReportMode::AutoCrashOnly => UiCrashReportMode::AutoCrashOnly,
        ClientCrashReportMode::Off => UiCrashReportMode::Off,
    };
    ui.fair_play.minimap_mode = match src.map_fair_play.minimap_mode {
        HostMinimapMode::Unrestricted => MinimapMode::Unrestricted,
        HostMinimapMode::FairPlay => MinimapMode::FairPlay,
        HostMinimapMode::Disabled => MinimapMode::Disabled,
    };
    ui.fair_play.allow_cave_map = src.map_fair_play.allow_cave_map;
    ui.fair_play.allow_mob_radar = src.map_fair_play.allow_mob_radar;
    ui.fair_play.player_radar_scope = match src.map_fair_play.player_radar_scope {
        HostPlayerRadarScope::All => PlayerRadarScope::All,
        HostPlayerRadarScope::PartyOnly => PlayerRadarScope::PartyOnly,
        HostPlayerRadarScope::None => PlayerRadarScope::None,
    };
    ui.fair_play.allow_waypoint_teleport = src.map_fair_play.allow_waypoint_teleport;
    ui.visual.preset = match src.visual.preset {
        megu_client::settings::ClientVisualPreset::Vanilla => VisualStylePreset::Vanilla,
        megu_client::settings::ClientVisualPreset::MeguNatural => VisualStylePreset::MeguNatural,
    };
    ui.visual.blocks_and_skins_3d = src.visual.blocks_and_skins_3d;
    ui.visual.world_effects = src.visual.world_effects;
    ui.visual.world_effects_detail.water_splash = src.visual.world_effects_detail.water_splash;
    ui.visual.world_effects_detail.ripples = src.visual.world_effects_detail.ripples;
    ui.visual.world_effects_detail.cherry_leaves = src.visual.world_effects_detail.cherry_leaves;
    ui.visual.world_effects_detail.autumn_leaves = src.visual.world_effects_detail.autumn_leaves;
    ui.visual.world_effects_detail.cold_breath = src.visual.world_effects_detail.cold_breath;
    ui.visual.world_effects_detail.night_sky = src.visual.world_effects_detail.night_sky;
    ui.visual.spatial_audio_3d = src.visual.spatial_audio_3d;
    ui.visual.camera_micro_motion = src.visual.camera_micro_motion;
    ui.visual.cubic_3d_flora = src.visual.cubic_3d_flora;
    ui.visual.cubic_3d_blocks = src.visual.cubic_3d_blocks;
    ui.visual.hybrid_cubic_clouds = src.visual.hybrid_cubic_clouds;
    ui.visual.stellar_night_sky = src.visual.stellar_night_sky;
    if let Some(code) = megu_ui::state::normalize_locale_code(&src.locale) {
        if let Some(locale) = megu_core::i18n::parse_locale_code(&code) {
            ui.locale = locale;
            ui.language = match locale {
                megu_core::i18n::BuiltinLocale::JaJp => megu_ui::state::LanguageSetting::Japanese,
                megu_core::i18n::BuiltinLocale::EnUs
                    if ui.language != megu_ui::state::LanguageSetting::Auto =>
                {
                    megu_ui::state::LanguageSetting::English
                }
                _ => megu_ui::state::LanguageSetting::Auto,
            };
            ui.locale_code = if locale == megu_core::i18n::BuiltinLocale::EnUs
                && ui.language == megu_ui::state::LanguageSetting::Auto
            {
                None
            } else {
                Some(code)
            };
        } else {
            ui.locale = megu_core::i18n::BuiltinLocale::EnUs;
            ui.language = megu_ui::state::LanguageSetting::Auto;
            ui.locale_code = Some(code);
        }
    }
    ui.custom_skin_path = src.custom_skin_path.clone();
    ui.skin_model = src.skin_model.clone();
}

/// `MEGU_DIRECTIONAL_SHADOW_LIGHT` value for the integrated/hosted
/// server spawn: the server-side `ops_bool_str` reader accepts the full
/// `1/true/yes/on` alphabet, but the env pair stays canonical `"1"` /
/// `"0"` like the other boot switches.
pub(in crate::window) fn directional_shadow_light_env_value(on: bool) -> &'static str {
    if on {
        "1"
    } else {
        "0"
    }
}

/// `MEGU_LAZY_CATCHUP` value for the integrated/hosted server spawn —
/// the same canonical `"1"` / `"0"` pair the server-side `ops_bool_str`
/// reader resolves.
pub(in crate::window) fn lazy_catchup_env_value(on: bool) -> &'static str {
    if on {
        "1"
    } else {
        "0"
    }
}

/// The `/megu` operator commands that carry a flipped
/// `(directional_shadow_gameplay, lazy_catchup_gameplay)` pair to an already
/// running integrated server, in a fixed order (shadow light first).
///
/// [`GpuApp::apply_integrated_server_env`] covers the *next* spawn, and the
/// server's `/megu shadowlight` / `/megu lazycatchup` live toggles cover the
/// session that is already running — this is the mapping between the two, kept
/// pure so the wire strings are pinned without a server. An unchanged lane
/// contributes no command.
pub(in crate::window) fn gameplay_toggle_commands(
    previous: (bool, bool),
    current: (bool, bool),
) -> Vec<&'static str> {
    let mut commands = Vec::new();
    if previous.0 != current.0 {
        commands.push(if current.0 {
            "/megu shadowlight on"
        } else {
            "/megu shadowlight off"
        });
    }
    if previous.1 != current.1 {
        commands.push(if current.1 {
            "/megu lazycatchup on"
        } else {
            "/megu lazycatchup off"
        });
    }
    commands
}

/// The `client_information` fields the vanilla options sub-screens own,
/// read off [`UiSettings::vanilla`] plus the active locale.
pub(in crate::window) fn client_information_options_from_ui(ui: &UiSettings) -> ClientInformationOptions {
    let info = ui.vanilla.client_information(ui.active_locale_code());
    ClientInformationOptions {
        language: info.language,
        chat_visibility: info.chat_visibility,
        chat_colors: info.chat_colors,
        skin_parts: info.skin_parts,
        main_hand: info.main_hand,
        allow_server_listings: info.allow_server_listings,
    }
}

/// Connect-time `client_information` for the startup paths that run
/// before `UiState` exists (`--connect`, `--quickPlaySingleplayer`):
/// hydrate a throwaway [`UiSettings`] exactly the way `GpuApp::new`
/// does — persisted `ClientSettings`, then the `options.txt` import —
/// so the configuration-phase packet announces the same values the
/// settings screen will later diff against.
pub(in crate::window) fn startup_client_information_options(
    settings: &ClientSettings,
    game_dir: Option<&std::path::Path>,
) -> ClientInformationOptions {
    let mut ui_settings = UiSettings::default();
    apply_client_settings_to_ui(settings, &mut ui_settings);
    if let Some(game_dir) = game_dir {
        if let Ok(text) = std::fs::read_to_string(game_dir.join("options.txt")) {
            ui_settings.apply_options_txt(&text);
        }
    }
    client_information_options_from_ui(&ui_settings)
}

/// Overlay the UI-visible settings onto `base` (the last loaded file
/// state): every widget-owned key writes back, and file-only fields
/// (`shader_pack`, `shader_profile`, `report_endpoint`, `particles`)
/// survive untouched.
pub(in crate::window) fn ui_to_client_settings(ui: &UiSettings, base: &ClientSettings) -> ClientSettings {
    let mut out = base.clone();
    out.shaders_enabled = ui.shader_quick.shaders_enabled;
    out.builtin_looking_at_hud = ui.qol_looking_at_hud;
    out.inventory_drag_controls = ui.inventory_drag_controls;
    out.builtin_inventory_sort = ui.qol_inventory_sort;
    out.zsh_command_bar = ui.zsh_command_bar;
    out.show_support_links = ui.qol.show_support_links;
    out.show_subtitles = ui.qol.show_subtitles;
    out.plamo_auto_translation_pack = ui.plamo_auto_translation_pack;
    let compact_debug_hud = &ui.qol.compact_debug_hud;
    out.compact_debug_hud_enabled = compact_debug_hud.enabled;
    out.compact_debug_hud_segments = u16::from(compact_debug_hud.show_fps)
        | (u16::from(compact_debug_hud.show_coords) << 1)
        | (u16::from(compact_debug_hud.show_biome) << 2)
        | (u16::from(compact_debug_hud.show_facing) << 3)
        | (u16::from(compact_debug_hud.show_ping) << 4)
        | (u16::from(compact_debug_hud.show_mspt_tps) << 5)
        | (u16::from(compact_debug_hud.show_light_level) << 6)
        | (u16::from(compact_debug_hud.show_chunks_entities) << 7)
        | (u16::from(compact_debug_hud.show_ram) << 8);
    out.fullscreen = ui.fullscreen;
    out.mouse_invert_y = ui.mouse_invert_y;
    out.gamma_pct = ui.gamma_pct.clamp(50, 200);
    out.gui_scale = ui.gui_scale.min(4);
    out.keys = megu_client::settings::KeyBindings {
        forward: ui.keys.forward.clone(),
        back: ui.keys.back.clone(),
        left: ui.keys.left.clone(),
        right: ui.keys.right.clone(),
        jump: ui.keys.jump.clone(),
        sneak: ui.keys.sneak.clone(),
        sprint: ui.keys.sprint.clone(),
        inventory: ui.keys.inventory.clone(),
        drop: ui.keys.drop.clone(),
        swap_offhand: ui.keys.swap_offhand.clone(),
        chat: ui.keys.chat.clone(),
        command: ui.keys.command.clone(),
        zoom: ui.keys.zoom.clone(),
        camera_toggle: ui.keys.camera_toggle.clone(),
        fullscreen: ui.keys.fullscreen.clone(),
        advancements: ui.keys.advancements.clone(),
        sort_inventory: ui.keys.sort_inventory.clone(),
    };
    // Same map, other direction: a rebind the Controls screen wrote for a
    // non-legacy vanilla action or a mod `KeyMapping` must persist and reach
    // the dispatch model. `apply_client_settings_to_ui` mirrors it back, so the
    // two sides cannot drift.
    out.extra_keybinds = ui.extra_keybinds.clone();
    out.preset = match ui.video.preset {
        VideoPreset::Fast => QualityPreset::Fast,
        VideoPreset::Balanced => QualityPreset::Balanced,
        VideoPreset::High => QualityPreset::High,
        VideoPreset::Ultra => QualityPreset::Ultra,
        VideoPreset::Custom => QualityPreset::Custom,
    };
    out.view_distance = ui.video.view_distance;
    out.distant_horizon = match ui.video.lod {
        LodMode::Off => DistantHorizon::Off,
        LodMode::Medium => DistantHorizon::Medium,
        LodMode::Far => DistantHorizon::Far,
    };
    out.gpu_backend = match ui.video.gpu_backend {
        GpuBackend::Auto => megu_client_mesh::RenderBackendPreference::Auto,
        GpuBackend::MeshShader => megu_client_mesh::RenderBackendPreference::MeshShader,
        GpuBackend::ComputeIndirect => megu_client_mesh::RenderBackendPreference::ComputeIndirect,
        GpuBackend::Classic => megu_client_mesh::RenderBackendPreference::Classic,
        GpuBackend::ClassicLowSpec => megu_client_mesh::RenderBackendPreference::ClassicLowSpec,
    };
    out.max_fps = (ui.video.fps_cap > 0).then_some(ui.video.fps_cap);
    out.background_fps_limit = ui.video.background_fps;
    out.vsync = ui.video.vsync;
    out.smooth_lighting = ui.video.smooth_lighting;
    out.clouds = match ui.video.clouds {
        megu_ui::state::CloudSetting::Off => CloudMode::Off,
        megu_ui::state::CloudSetting::Fast => CloudMode::Fast,
        megu_ui::state::CloudSetting::Fancy => CloudMode::Fancy,
    };
    out.entity_shadows = ui.video.entity_shadows;
    out.comfort_exposure = ui.video.comfort_exposure;
    out.dynamic_lights = ui.video.dynamic_lights;
    out.enchantment_glint = ui.video.enchantment_glint;
    out.indirect_light_bounce = ui.video.indirect_light_bounce;
    out.directional_shadow_gameplay = ui.video.directional_shadow_gameplay;
    out.lazy_catchup_gameplay = ui.video.lazy_catchup_gameplay;
    out.lazy_cave_meshing = ui.video.lazy_cave_meshing;
    out.ram_budget_mib = ui.video.ram_budget_mib;
    out.volume_master = ui.audio.master;
    out.volume_music = ui.audio.music;
    // Same ten `SoundSource` buses in the other direction, so a slider drag
    // reaches `megu-client.toml` instead of staying UI-local.
    out.volume_record = ui.audio.record;
    out.volume_weather = ui.audio.weather;
    out.volume_blocks = ui.audio.blocks;
    out.volume_hostile = ui.audio.hostile;
    out.volume_friendly = ui.audio.friendly;
    out.volume_players = ui.audio.players;
    out.volume_ambient = ui.audio.ambient;
    out.volume_voice = ui.audio.voice;
    out.directional_audio = ui.audio.directional_audio;
    // Same four voice fields in the other direction, so the Audio page's
    // `Proximity Voice` / `Voice Mode` / `Microphone` rows and the
    // `KEYBIND_VOICE_MUTE` toggle reach `megu-client.toml`.
    out.proximity_voice_enabled = ui.audio.proximity_voice_enabled;
    out.voice_push_to_talk = ui.audio.voice_push_to_talk;
    out.voice_mic_muted = ui.audio.voice_mic_muted;
    out.voice_whisper = ui.audio.voice_whisper;
    out.qol.max_volume_cap = f32::from(ui.audio.max_volume_cap.min(100)) / 100.0;
    out.qol.max_concurrent_same_sound = ui.audio.max_concurrent_same_sound;
    out.fov = ui.fov_deg.clamp(30, 110) as u8;
    out.mouse_sensitivity_pct = ui.mouse_sensitivity_pct;
    out.qol.zoom_divisor = f32::from(ui.zoom_divisor_tenths) / 10.0;
    out.qol.tool_warn_percent = ui.qol.tool_warn_percent;
    out.qol.prevent_tool_break = ui.qol.prevent_tool_break;
    out.smooth_zoom = ui.qol.smooth_zoom;
    out.qol.chat_history_lines = ui.qol.chat_history_lines;
    out.qol.retain_chat_on_reconnect = ui.qol.retain_chat_on_reconnect;
    out.seamless_qol.recipe_overlay_enabled = ui.qol.recipe_overlay_enabled;
    // Same seven opt-in helpers in the other direction, so flipping them on
    // the QoL page reaches `megu-client.toml` instead of staying UI-local.
    out.seamless_qol.auto_reconnect = ui.qol.auto_reconnect;
    out.seamless_qol.auto_replenish = ui.qol.auto_replenish;
    out.seamless_qol.quick_stack_nearby = ui.qol.quick_stack_nearby;
    out.seamless_qol.food_saturation_preview = ui.qol.food_saturation_preview;
    out.seamless_qol.shulker_tooltip_peek = ui.qol.shulker_tooltip_peek;
    out.seamless_qol.chat_scroll_lock = ui.qol.chat_scroll_lock;
    out.seamless_qol.toast_notifications = ui.qol.toast_notifications;
    // …and the Seamless Portals gate the other way, so flipping module #6 on
    // the Mods screen persists to `megu-client.toml`.
    out.seamless_qol.seamless_portals = ui.qol.seamless_portals;
    out.crash_report_mode = match ui.qol.crash_report_mode {
        UiCrashReportMode::Ask => ClientCrashReportMode::Ask,
        UiCrashReportMode::AutoCrashOnly => ClientCrashReportMode::AutoCrashOnly,
        UiCrashReportMode::Off => ClientCrashReportMode::Off,
    };
    out.map_fair_play.minimap_mode = match ui.fair_play.minimap_mode {
        MinimapMode::Unrestricted => HostMinimapMode::Unrestricted,
        MinimapMode::FairPlay => HostMinimapMode::FairPlay,
        MinimapMode::Disabled => HostMinimapMode::Disabled,
    };
    out.map_fair_play.minimap_fair_play = ui.fair_play.minimap_mode != MinimapMode::Unrestricted;
    out.map_fair_play.allow_cave_map = ui.fair_play.allow_cave_map;
    out.map_fair_play.allow_mob_radar = ui.fair_play.allow_mob_radar;
    // `allow_entity_radar` mirrors `allow_mob_radar` (same restriction).
    out.map_fair_play.allow_entity_radar = ui.fair_play.allow_mob_radar;
    out.map_fair_play.player_radar_scope = match ui.fair_play.player_radar_scope {
        PlayerRadarScope::All => HostPlayerRadarScope::All,
        PlayerRadarScope::PartyOnly => HostPlayerRadarScope::PartyOnly,
        PlayerRadarScope::None => HostPlayerRadarScope::None,
    };
    out.map_fair_play.allow_waypoint_teleport = ui.fair_play.allow_waypoint_teleport;
    out.visual.preset = match ui.visual.preset {
        VisualStylePreset::Vanilla => megu_client::settings::ClientVisualPreset::Vanilla,
        VisualStylePreset::MeguNatural => megu_client::settings::ClientVisualPreset::MeguNatural,
    };
    out.visual.blocks_and_skins_3d = ui.visual.blocks_and_skins_3d;
    out.visual.world_effects = ui.visual.world_effects;
    out.visual.world_effects_detail.water_splash = ui.visual.world_effects_detail.water_splash;
    out.visual.world_effects_detail.ripples = ui.visual.world_effects_detail.ripples;
    out.visual.world_effects_detail.cherry_leaves = ui.visual.world_effects_detail.cherry_leaves;
    out.visual.world_effects_detail.autumn_leaves = ui.visual.world_effects_detail.autumn_leaves;
    out.visual.world_effects_detail.cold_breath = ui.visual.world_effects_detail.cold_breath;
    out.visual.world_effects_detail.night_sky = ui.visual.world_effects_detail.night_sky;
    out.visual.spatial_audio_3d = ui.visual.spatial_audio_3d;
    out.visual.camera_micro_motion = ui.visual.camera_micro_motion;
    out.visual.cubic_3d_flora = ui.visual.cubic_3d_flora;
    out.visual.cubic_3d_blocks = ui.visual.cubic_3d_blocks;
    out.visual.hybrid_cubic_clouds = ui.visual.hybrid_cubic_clouds;
    out.visual.stellar_night_sky = ui.visual.stellar_night_sky;
    // `ui.locale_code` is the explicit Vanilla locale override. When it is set
    // it *is* the code to persist; otherwise the builtin `locale`/`language`
    // pair decides, which is exactly what `active_locale_code` resolves.
    out.locale = match ui.locale_code.as_deref() {
        Some(code) if !code.is_empty() => code.to_owned(),
        _ => ui.active_locale_code().to_owned(),
    };
    out.custom_skin_path = ui.custom_skin_path.clone();
    out.skin_model = ui.skin_model.clone();
    out
}

impl GpuApp {
    /// Camera values can also be updated by a settings source with FOV,
    /// sensitivity and zoom-divisor controls; `sensitivity` is the UI slider
    /// percent / 100 (`1.0` = vanilla's `100 %` default).
    pub fn apply_camera_settings(&mut self, fov_deg: f32, sensitivity: f32, zoom_divisor: f32) {
        self.camera_controller
            .apply_settings(fov_deg, sensitivity, zoom_divisor);
        self.render_config.fov_deg = f64::from(self.camera_controller.base_fov_deg());
    }

    /// Latch the built-in inventory-sort gate for `settings`: the player's
    /// opt-in AND the absence of an installed mod that already owns sorting.
    /// The installed set is read through the Mod Manager's curated catalog
    /// classifier, so the client never keeps a second mod list. (Drag controls
    /// and the looking-at HUD read the same classifier live at their own use
    /// sites; sorting is latched here because `InventorySortState::enabled` is
    /// the field its dispatch site reads.)
    ///
    /// `apply_settings` calls this for every settings change; the Mod Manager
    /// calls it after committing an enable/disable, because that changes the
    /// installed set without going through a settings change.
    pub(in crate::window) fn arm_builtin_qol_gates(&mut self, settings: &UiSettings) {
        // One classifier read arms every built-in inventory helper: an
        // installed inventory-management mod owns sorting, refilling and quick
        // stacking, so the built-ins stay disarmed instead of double-managing
        // the inventory.
        let inventory_mod_installed = self
            .ui
            .mod_manager
            .defers_to_mod(BuiltinQolFeature::InventorySort);
        self.inventory_sort.enabled =
            settings.builtin_inventory_sort_active(inventory_mod_installed);
        // The joined server's strict fair-play policy has no channel into this
        // host yet (the fair-play screen configures *hosted* worlds), so the
        // host passes `false` rather than inventing a strictness signal the
        // session never negotiated; the flags are opt-in regardless, so a
        // vanilla client never arms them at all.
        let fair_play_strict = false;
        self.inventory_helpers = InventoryHelperGates {
            auto_replenish: settings
                .builtin_auto_replenish_active(inventory_mod_installed, fair_play_strict),
            quick_stack_nearby: settings
                .builtin_quick_stack_active(inventory_mod_installed, fair_play_strict),
        };
        if !self.inventory_helpers.auto_replenish {
            self.depleted_hotbar_item = None;
        }
    }

    /// Publish the external-shaderpack identity every built-in visual producer
    /// gates on, from what the device actually did with the pack.
    ///
    /// `VisualStyleSettings::external_shader_pack_name` is the one owner of
    /// "a pack draws this frame": `builtin_shaders_yielded()` reads it, the
    /// shader screen's status line names it, and the opt-in stellar night sky
    /// and hybrid cubic clouds stand down while it is set. Claiming it from the
    /// *request* instead of the *verdict* is what used to disable both
    /// producers for a pack that never loaded — the settings state said "pack
    /// active" while the built-in terrain pipeline drew every frame.
    ///
    /// * `attempt: Some(Active)` — the pack owns the frame; publish its file
    ///   name.
    /// * `attempt: Some(Fallback)` — the device kept the built-in pipeline;
    ///   publish no name (so the built-in producers stay armed) and return the
    ///   fallback notice.
    /// * `attempt: None` — the selection did not move; the standing name
    ///   (`accepted`) is still the device's verdict, so it is republished
    ///   unchanged rather than re-derived from the requested path.
    ///
    /// The returned notice is the same string the renderer recorded on
    /// [`GpuRenderer::notice`] for this attempt, so production surfaces it
    /// through the single consumer
    /// ([`Self::surface_renderer_notice`]) instead of publishing it here — a
    /// second publication would double the line.
    pub(in crate::window) fn publish_external_shader_pack(
        visual: &mut VisualStyleSettings,
        active_pack_name: &mut String,
        path: Option<&str>,
        attempt: Option<&ShaderpackAttempt>,
        accepted: &str,
    ) -> Option<String> {
        let name = match attempt {
            Some(ShaderpackAttempt::Active { .. }) => path.map(|path| {
                std::path::Path::new(path)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map_or_else(|| path.to_owned(), str::to_owned)
            }),
            Some(ShaderpackAttempt::Fallback { .. }) => None,
            None if path.is_some() => Some(accepted.to_owned()).filter(|name| !name.is_empty()),
            None => None,
        };
        active_pack_name.clear();
        active_pack_name.push_str(name.as_deref().unwrap_or_default());
        visual.external_shader_pack_name = name;
        match attempt {
            Some(ShaderpackAttempt::Fallback { notice }) => Some(notice.clone()),
            _ => None,
        }
    }

    /// Canonical Vanilla locale code of the active display language — covers
    /// all 145 official Vanilla 1.21.1 `pack.mcmeta` languages (`en_us`,
    /// `ja_jp`, `uk_ua`, `tok`, ...).
    fn active_lang_locale(&self) -> String {
        self.ui.active_locale_code().to_owned()
    }

    /// Discover all installed Vanilla 1.21.1 languages from `pack.mcmeta`
    /// (`assets/indexes/17.json`) and load the active locale's full
    /// `minecraft/lang/<code>.json` translation table into [`UiState`].
    ///
    /// Cheap to call on boot and settings apply: once the active locale's
    /// translation table is loaded, subsequent calls short-circuit on the
    /// `ui_translations_locale` latch.
    pub(in crate::window) fn refresh_vanilla_locales_and_translations(&mut self) {
        if self.ui.available_locales.len() <= megu_core::i18n::ALL_BUILTIN_LOCALES.len() {
            let discovered =
                crate::vanilla_i18n_data::discover_session_vanilla_locales(&self.session_paths);
            if !discovered.is_empty() {
                let entries = discovered
                    .into_iter()
                    .map(|meta| megu_ui::state::AvailableLocale {
                        display_name: meta.display_name(),
                        code: meta.code,
                    })
                    .collect();
                self.ui.set_available_locales(entries);
            }
        }
        let locale = self.active_lang_locale();
        if self.ui_translations_locale.as_deref() == Some(locale.as_str()) {
            return;
        }
        if let Some(table) =
            crate::vanilla_i18n_data::load_session_ui_translations(&self.session_paths, &locale)
        {
            self.ui.set_translations(table);
            self.ui_translations_locale = Some(locale);
        }
    }

    /// Push the active language's `subtitles.*` rows into the session.
    ///
    /// Cheap to call on every settings apply: the locale latch means the lang
    /// document is read once per display language, and a failed load (no local
    /// install yet, or a host bootstrapping its assets) leaves the latch clear
    /// so the next apply retries. The loaded table is retained on the app so a
    /// session attached later is seeded without re-reading it.
    pub(in crate::window) fn refresh_subtitle_translations(&mut self) {
        let locale = self.active_lang_locale();
        if self.subtitle_lang_locale.as_deref() == Some(locale.as_str()) {
            return;
        }
        let Some(table) = load_subtitle_lang_table(&self.session_paths, &locale) else {
            return;
        };
        self.subtitle_lang_locale = Some(locale);
        let table = Arc::new(table);
        if let Some(live) = &self.live {
            live.set_subtitle_translations(Arc::clone(&table));
        }
        self.subtitle_translations = Some(table);
    }

    /// Apply settings immediately, including the active swapchain and GPU.
    /// Video/visual presets ride the render config; camera values (FOV,
    /// sensitivity, zoom divisor) and the audio volume sliders apply here
    /// too, so every `SettingsChanged` action is fully live.
    pub fn apply_settings(&mut self, settings: &UiSettings) {
        let video = &settings.video;
        let smooth_lighting_changed = self.render_config.smooth_lighting != video.smooth_lighting;
        let view_distance_changed =
            self.render_config.view_distance != Some(i32::from(video.view_distance));
        self.ui.ui_scale = settings.gui_scale.min(4);
        self.sync_local_skin_settings(settings);
        self.camera_controller
            .set_smooth_zoom(settings.qol.smooth_zoom);
        self.apply_camera_settings(
            settings.fov_f32(),
            settings.mouse_sensitivity_f32(),
            settings.zoom_divisor_f32(),
        );
        let prev_vsync = self.render_config.vsync;
        let prev_fps_capped = self
            .render_config
            .effective_fps_cap_for_monitor(self.focused, self.monitor_refresh_hz)
            > 0;
        let fps_cap = (video.fps_cap > 0).then_some(video.fps_cap);
        if self.render_config.max_fps != fps_cap {
            let governor_cap = match fps_cap {
                Some(megu_client::settings::MAX_FPS_MATCH_MONITOR) => Some(
                    megu_client::render::resolve_monitor_refresh_hz(self.monitor_refresh_hz),
                ),
                other => other,
            };
            self.governor = FrameBudgetGovernor::new(governor_cap);
        }
        self.render_config.max_fps = fps_cap;
        self.render_config.background_fps_limit = video.background_fps;
        self.render_config.vsync = video.vsync;
        let new_fps_capped = self
            .render_config
            .effective_fps_cap_for_monitor(self.focused, self.monitor_refresh_hz)
            > 0;
        let swapchain_mode_changed =
            prev_vsync != self.render_config.vsync || prev_fps_capped != new_fps_capped;
        self.render_config.smooth_lighting = video.smooth_lighting;
        self.render_config.view_distance = Some(i32::from(video.view_distance));
        // `options.particles` lives on the vanilla options bag, and the render
        // config is its live consumer: a density change applies without a
        // restart.
        self.render_config.particles = particle_level_from_vanilla(settings.vanilla.particles);
        // `options.clouds` is the cloud deck's only knob — `RenderConfig::clouds`
        // is what `cloud_deck_mode` reads each frame, so `Off`/`Fast`/`Fancy`
        // apply without a restart instead of waiting for the next world load.
        self.render_config.clouds = cloud_mode_from_setting(video.clouds);
        // Front-end font options: vanilla re-resolves the font provider chain
        // (`flb`) when Force Unicode Font or Japanese glyph variants change, so
        // publish the new state and drop the boot latch that keeps
        // `maybe_load_vanilla_fonts` from re-probing. Idempotent — once the
        // probe reinstalls, the stored state matches and this is a no-op.
        let desired_font_options = crate::vanilla_font::VanillaFontOptions {
            force_unicode_font: settings.vanilla.force_unicode_font,
            japanese_glyph_variants: settings.vanilla.japanese_glyph_variants,
        };
        if crate::vanilla_font::font_options() != desired_font_options {
            crate::vanilla_font::set_font_options(desired_font_options);
            // Dropping the latches only helps if something re-probes:
            // Vanilla re-resolves the provider chain (`flb`) on this exact
            // change, so run the probe now. It commits the glyph atlas,
            // baked sheet and GPU upload together and defers itself while
            // no renderer exists (boot apply before `init_gpu`).
            self.reload_vanilla_font_pack();
        }
        // Built-in sorting stays off unless the player opted in *and* no
        // installed mod already owns the feature: the Mod Manager's deference
        // classifier is the one place that knows which community mod provides
        // it, so this read can never drift from what the Mods screen shows.
        self.arm_builtin_qol_gates(settings);
        // The renderer's frustum and section culler read `camera.far`, and the
        // `LodManager` owns the coarse/fine distant-column budget when opted in
        // (`LodMode::Off` stays `None` — zero allocation, zero CPU cost).
        self.camera.far = effective_camera_far(video.view_distance, video.lod);
        match resolve_lod_config(video.view_distance, video.lod) {
            None => {
                self.lod_manager = None;
                self.lod_last_camera_chunk = None;
                self.lod_full_detail_epoch_seen = 0;
                self.lod_vertices_scratch.clear();
                self.lod_indices_scratch.clear();
                self.lod_column_meshes.clear();
                self.lod_mesh_pending = false;
                if let Some(active) = &mut self.active {
                    if active.renderer.lod_index_count() > 0 {
                        active.renderer.stage_lod_mesh(&[], &[]);
                    }
                }
            }
            Some(cfg) => {
                if self
                    .lod_manager
                    .as_ref()
                    .map(megu_client::lod::LodManager::config)
                    != Some(cfg)
                {
                    self.lod_manager = Some(megu_client::lod::LodManager::new(cfg));
                    self.lod_last_camera_chunk = None;
                    self.lod_full_detail_epoch_seen = 0;
                    // A re-configured manager stores different columns, so no
                    // cached ring geometry can outlive it.
                    self.lod_column_meshes.clear();
                    self.lod_mesh_pending = false;
                }
            }
        }
        if let Some(active) = &self.active {
            let should_fullscreen = settings.fullscreen;
            if active.window.fullscreen().is_some() != should_fullscreen {
                active
                    .window
                    .set_fullscreen(should_fullscreen.then_some(Fullscreen::Borderless(None)));
            }
        }
        let selected_backend = ui_gpu_backend(video.gpu_backend);
        if selected_backend != self.render_config.gpu_backend {
            self.status_line("GPU backend change requires restart".to_owned());
        }

        let desired_shaderpack = settings
            .shader_quick
            .shaders_enabled
            .then(|| {
                self.persisted_settings
                    .shader_pack
                    .as_deref()
                    .map(|pack| resolve_shaderpack_path(self.config.game_dir.as_deref(), pack))
            })
            .flatten();
        // The pack identity is decided by what the device *accepted*, never by
        // what the settings asked for: `publish_external_shader_pack` runs
        // after the load below and leaves `external_shader_pack_name` empty for
        // a pack that fell back, so the enhanced built-in stages the player
        // enabled keep drawing over the terrain the device actually uses.
        let accepted_shaderpack_name = self
            .ui
            .settings
            .visual
            .external_shader_pack_name
            .clone()
            .unwrap_or_default();
        // Realistic shadows ride the Megu Natural style only, and only while a
        // shadow consumer is on: the dedicated `Shadows` toggle or the local
        // shadow-light gameplay opt-in. The `VideoPreset` then picks the rung
        // of `BuiltinShadowQuality`'s own ladder (cascades, map resolution,
        // PCF taps, dynamic lights), so `Balanced`/`High`/`Ultra` really are
        // three different shadow configurations. The adaptive frame-time
        // governor can still force `Off` under load on top of this
        // player-facing quality, and it restores this value from
        // `user_shadow_quality` — which is recorded even before a renderer
        // exists, so the intent survives a device re-create.
        let shadow_quality = match settings.visual.preset {
            VisualStylePreset::MeguNatural => megu_natural_shadow_quality(
                video.preset,
                video.view_distance,
                video.entity_shadows || video.directional_shadow_gameplay,
            ),
            VisualStylePreset::Vanilla => BuiltinShadowQuality::Off,
        };
        self.user_shadow_quality = shadow_quality;
        // Render scale rides the same pre-renderer contract as shadow quality:
        // record the user's intent even when no renderer exists yet, so the
        // adaptive frame governor restores the chosen scale after activation.
        let render_scale = match video.preset {
            VideoPreset::Fast => RenderScalePreset::Performance67,
            VideoPreset::Balanced | VideoPreset::High | VideoPreset::Ultra => {
                RenderScalePreset::Native100
            }
            VideoPreset::Custom => self
                .active
                .as_ref()
                .map_or(self.user_render_scale, |active| active.renderer.render_scale),
        };
        self.user_render_scale = render_scale;
        // The water tier the previous passes staged section geometry against.
        // `set_visual_style` reports a change once (the preset owns the tier
        // unless `MEGU_FLUID_SURFACE` pinned one), and the loaded sections have
        // to be re-meshed below because their quad set depends on it.
        let mut fluid_surface_changed = false;
        if let Some(active) = &mut self.active {
            active.renderer.set_gamma_pct(settings.gamma_pct);
            active.renderer.set_smooth_lighting(video.smooth_lighting);
            active
                .renderer
                .set_mipmap_levels(settings.vanilla.mipmap_levels);
            active
                .renderer
                .set_graphics_mode(settings.vanilla.graphics_mode);
            active.renderer.set_clouds_mode(self.render_config.clouds);
            // Offer the pack (or the toggle-off) only when the selection
            // actually moved: re-reading an unchanged pack from disk on every
            // unrelated settings change would re-compile every module for a
            // verdict already known.
            let attempt = if desired_shaderpack != self.active_shaderpack_path {
                match desired_shaderpack.as_deref() {
                    Some(path) => {
                        Some(active.renderer.load_shaderpack(std::path::Path::new(path)))
                    }
                    None => {
                        active.renderer.disable_shaderpack();
                        None
                    }
                }
            } else {
                None
            };
            // The verdict decides the identity; the *notice* half of the return
            // value is not published here, because the renderer already recorded
            // the same string and `surface_renderer_notice` below is its single
            // consumer — publishing both would double the line.
            let _ = Self::publish_external_shader_pack(
                &mut self.ui.settings.visual,
                &mut self.ui.active_shaderpack_name,
                desired_shaderpack.as_deref(),
                attempt.as_ref(),
                &accepted_shaderpack_name,
            );
            self.active_shaderpack_path = desired_shaderpack;
            let builtin_shaders_yielded = self.ui.settings.visual.builtin_shaders_yielded();
            active.renderer.set_shadow_quality(shadow_quality);
            active.renderer.set_render_scale(render_scale);
            // Sky-dome star field + night drama ride the same toggle
            // pair: `World Effects` is the master switch, `Night Sky`
            // the sub-toggle — both must be on for stars to draw.
            active.renderer.set_night_sky(
                (settings.visual.world_effects && settings.visual.world_effects_detail.night_sky)
                    || settings.visual.stellar_night_sky,
            );
            // W9 live style/menu bridges: the visual preset owns the HDR/
            // volumetric stages (`Vanilla` clears both), and the menu blur
            // gate mirrors `GameRenderer.processBlurEffect` every frame.
            active.renderer.set_visual_style(settings.visual.preset);
            // The `MeguNatural` grade follows the video preset: the
            // recommended tiers keep `HdrTonemapConfig::default` (zero
            // divergence from the reference grade) and the top tiers spend the
            // headroom they exist for. Dirty-checked by the renderer, so an
            // unchanged grade never rebuilds the post pipeline.
            active
                .renderer
                .set_hdr_tonemap_config(hdr_tonemap_config_for(video.preset));
            // A `Vanilla` <-> `MeguNatural` switch moves the water tier, and a
            // section's quad set is decoded against that tier — so the loaded
            // sections are staged again below, exactly like an AO-policy
            // change.
            if active.renderer.take_fluid_surface_changed() {
                fluid_surface_changed = true;
            }
            let (blur_active, blur_radius) = self.ui.menu_blur_state();
            active.renderer.set_menu_blur(blur_active, blur_radius);
            // W11 opt-in visual producers: the procedural stellar night
            // sky and the hybrid cubic-cloud ground shadows are
            // independent of the preset — `Vanilla` + both toggles off
            // stays pixel-pure (zero allocations, bit-identical sky).
            //
            // An external shader pack owns the frame
            // (`builtin_shaders_yielded`), so every built-in enhanced
            // producer stands down rather than drawing over it. No pack —
            // the vanilla default — keeps the toggles exactly as set.
            active.renderer.set_stellar_night_sky(
                settings.visual.stellar_night_sky && !builtin_shaders_yielded,
            );
            active
                .renderer
                .set_hybrid_cubic_clouds(
                    settings.visual.hybrid_cubic_clouds && !builtin_shaders_yielded,
                );
        }
        // Every renderer notice — the shaderpack verdict above and the
        // HDR/outline/blur post-chain failures recorded mid-frame — reaches the
        // status line exactly once, through its single consumer. Nothing the
        // renderer refused can be swallowed.
        self.surface_renderer_notice();
        // Load all 145 Vanilla languages & the active locale's UI table, and
        // push subtitle translations into the session.
        self.refresh_vanilla_locales_and_translations();
        self.refresh_subtitle_translations();
        let mut biome_blend_changed = false;
        let mut leaves_changed = false;
        if let Some(live) = &mut self.live {
            live.set_vanilla_gameplay_options(&settings.vanilla);
            biome_blend_changed = live
                .world
                .set_biome_blend_radius(settings.vanilla.biome_blend_radius);
            leaves_changed = live.world.set_fancy_leaves(
                settings.vanilla.graphics_mode != megu_ui::vanilla_options::GRAPHICS_MODE_FAST,
            );
            if view_distance_changed {
                live.resend_client_information(video.view_distance.clamp(2, 32) as i8);
            }
        }
        // `3D Blocks & Skins` owns the inventory-icon raster: a flip re-stages
        // the retained vanilla atlas pixels on the next frame instead of
        // waiting for a resource reload.
        if self.item_icon_atlas_3d_applied != settings.visual.blocks_and_skins_3d {
            self.item_icon_atlas_uploaded = false;
        }
        if swapchain_mode_changed {
            if let Some(size) = self.active.as_ref().map(|active| active.size) {
                self.reconfigure(size);
            }
        }

        // Live-session surfaces (QUAL-4): the 3D blocks/skins and nature
        // packs, the tactile weather/touch sim, and the spatial-audio
        // mixer preset all take the same toggles the settings screen
        // exposes.
        if let Some(live) = &mut self.live {
            // Smooth lighting, the visual style's water tier, biome blend and
            // fancy leaves all change the mesh a loaded section decodes to, so
            // one rebuild covers every policy change in this apply.
            if smooth_lighting_changed
                || fluid_surface_changed
                || biome_blend_changed
                || leaves_changed
            {
                live.rebuild_loaded_sections_for_lighting(
                    self.camera.position,
                    video.view_distance,
                );
            }
            // Vanilla `SoundEngine`'s directional attenuation is the
            // `directionalAudio` option; the session owns the mixer (sync and
            // the dedicated mix thread), so the toggle is forwarded rather than
            // read per voice.
            live.set_directional_audio(settings.audio.directional_audio);
            live.set_chat_history_limit(settings.qol.chat_history_lines);
            let skins_and_blocks_3d = settings.visual.blocks_and_skins_3d;
            let flora_3d = settings.visual.cubic_3d_flora;
            let blocks_3d = settings.visual.cubic_3d_blocks;
            live.vanilla_plus_cfg.three_d.enabled =
                skins_and_blocks_3d || flora_3d || blocks_3d;
            live.vanilla_plus_cfg.three_d.crops_and_flora =
                skins_and_blocks_3d || flora_3d;
            live.vanilla_plus_cfg.three_d.crystals_and_clusters =
                skins_and_blocks_3d || blocks_3d;
            live.vanilla_plus_cfg.three_d.rails_and_ladders =
                skins_and_blocks_3d || blocks_3d;
            live.vanilla_plus_cfg.three_d.fixtures_and_chains =
                skins_and_blocks_3d || blocks_3d;
            live.vanilla_plus_cfg.three_d.ores_3d_relief =
                skins_and_blocks_3d || blocks_3d;
            live.vanilla_plus_cfg.three_d.celestial_3d = skins_and_blocks_3d;
            live.vanilla_plus_cfg.visuals.block_relief_3d =
                skins_and_blocks_3d || blocks_3d;
            live.vanilla_plus_cfg.visuals.skin_3d_layers = skins_and_blocks_3d;
            live.vanilla_plus_cfg.nature.enabled =
                settings.visual.world_effects || settings.visual.hybrid_cubic_clouds;
            live.vanilla_plus_cfg.nature.layered_voxel_clouds =
                settings.visual.hybrid_cubic_clouds;
            live.vanilla_plus_cfg.nature.nature_ambience = settings.visual.world_effects;
            live.vanilla_plus_cfg.nature.gentle_wind_sway = settings.visual.world_effects;
            live.vanilla_plus_cfg.nature.emissive_mob_eyes = settings.visual.world_effects;
            live.vanilla_plus_cfg.nature.cloud_layers = cloud_layers_for_settings(settings);
            let detail = &settings.visual.world_effects_detail;
            let tactile = live.tactile_config().clone();
            live.set_tactile_config(TactileEffectsConfig {
                preset: if settings.visual.world_effects {
                    TactilePreset::Fancy
                } else {
                    TactilePreset::Off
                },
                water_and_lava_reactions: detail.water_splash || detail.ripples,
                tree_shake_and_footsteps: detail.cherry_leaves || detail.autumn_leaves,
                cold_breath_and_embers: detail.cold_breath,
                shooting_stars_and_aurora: detail.night_sky,
                subtle_camera_motion: settings.visual.camera_micro_motion,
                ..tactile
            });
            let preset = if settings.visual.spatial_audio_3d {
                SpatialAudioPreset::Realistic
            } else {
                SpatialAudioPreset::Off
            };
            live.set_spatial_audio_preset(preset);
            // Lazy cave meshing gates the session's mesh drains; a flip
            // takes effect on the next poll (the wanted filter clears
            // back to admit-everything when off).
            live.lazy_cave_meshing = video.lazy_cave_meshing;
            // After the preset (it replaces the mixer wholesale): master
            // + per-category gains and the limiter ceiling apply live on
            // both the sync mixer and the dedicated mix thread.
            live.set_audio_volumes(&settings.audio);
            // Render-distance and vanilla-options changes while
            // connected re-announce the whole `client_information`
            // packet — view distance re-centers the chunk view, the
            // sub-screen fields carry skin parts/main hand/chat flags
            // (no-op unless the tuple actually moved).
            live.sync_client_information(
                video.view_distance as i8,
                client_information_options_from_ui(settings),
            );
        }
        self.forward_gameplay_toggles(settings);
    }

    /// Forward a flipped `directional_shadow_gameplay`/`lazy_catchup_gameplay`
    /// toggle to the running integrated server.
    ///
    /// Both values also reach the *next* server spawn through
    /// [`Self::apply_integrated_server_env`], and the server owns live
    /// `/megu shadowlight on|off` and `/megu lazycatchup on|off` commands for
    /// exactly this case — so a mid-session flip has to be forwarded to the
    /// session that is already running instead of waiting for a world restart.
    ///
    /// Deduped on [`Self::forwarded_gameplay_toggles`]: the first apply only
    /// records the pair (nothing to forward at boot), an unchanged pair is one
    /// compare, and forwarding needs both an integrated host and a session that
    /// is actually playing — a remote server owns its own switch.
    pub(in crate::window) fn forward_gameplay_toggles(&mut self, settings: &UiSettings) {
        let current = (
            settings.video.directional_shadow_gameplay,
            settings.video.lazy_catchup_gameplay,
        );
        let Some(previous) = self.forwarded_gameplay_toggles.replace(current) else {
            return;
        };
        if previous == current || self.singleplayer_server.is_none() {
            return;
        }
        let Some(live) = self.live.as_mut() else {
            return;
        };
        for command in gameplay_toggle_commands(previous, current) {
            live.send_chat(command);
        }
    }

    /// `(try, fallback)` grab modes for mouselook. On Linux the detected
    /// [`crate::linux_desktop::TilingGrabPolicy`] picks the compositor's
    /// preferred order: `Locked`→`Confined` for native Wayland
    /// compositors (`zwp_locked_pointer_v1` + `zwp_relative_pointer_v1`
    /// unaccelerated raw deltas, so the invisible cursor can never hit
    /// the window borders), `Confined`→`Locked` for X11 WMs and
    /// Gamescope, where XI2 `DeviceEvent::MouseMotion` already delivers
    /// unaccelerated raw deltas and pointer lock trips cursor quirks.
    /// Other OSes keep the display-policy order (`Locked` first —
    /// macOS/Windows raw input). The second mode is always the fallback.
    #[cfg(all(unix, not(target_os = "macos")))]
    fn cursor_grab_order(&self) -> (CursorGrabMode, CursorGrabMode) {
        match self.tiling_grab_policy.preferred_grabs()[0] {
            crate::linux_desktop::PointerGrab::Locked => {
                (CursorGrabMode::Locked, CursorGrabMode::Confined)
            }
            crate::linux_desktop::PointerGrab::Confined => {
                (CursorGrabMode::Confined, CursorGrabMode::Locked)
            }
        }
    }

    /// Non-Linux grab order: the display policy's
    /// `prefer_locked_pointer_first` flag (see the Unix sibling).
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    fn cursor_grab_order(&self) -> (CursorGrabMode, CursorGrabMode) {
        if self.policy.prefer_locked_pointer_first {
            (CursorGrabMode::Locked, CursorGrabMode::Confined)
        } else {
            (CursorGrabMode::Confined, CursorGrabMode::Locked)
        }
    }

    pub(in crate::window) fn set_cursor_grab(&mut self, grab: bool) {
        let Some(active) = &self.active else {
            return;
        };
        if grab && !self.cursor_grabbed {
            let (first, second) = self.cursor_grab_order();
            let grabbed = active
                .window
                .set_cursor_grab(first)
                .or_else(|_| active.window.set_cursor_grab(second));
            match grabbed {
                Ok(()) => {
                    active.window.set_cursor_visible(false);
                    self.cursor_grabbed = true;
                }
                Err(err) => {
                    // Never claim the pointer is grabbed when both modes were
                    // rejected: raw mouse deltas would spin the camera while
                    // the OS cursor is still free. Keep the cursor visible and
                    // log the unavailable mode once instead of per frame.
                    static CURSOR_GRAB_UNAVAILABLE_LOGGED: AtomicBool = AtomicBool::new(false);
                    active.window.set_cursor_visible(true);
                    self.cursor_grabbed = false;
                    if !CURSOR_GRAB_UNAVAILABLE_LOGGED.swap(true, Ordering::Relaxed) {
                        eprintln!("[megu-client] cursor grab unavailable: {err}");
                    }
                }
            }
            self.last_grabbed_cursor_pos = None;
        } else if !grab && self.cursor_grabbed {
            active.window.set_cursor_grab(CursorGrabMode::None).ok();
            active.window.set_cursor_visible(true);
            self.cursor_grabbed = false;
            self.last_grabbed_cursor_pos = None;
        }
    }

    /// True when the pointer should be captured for mouselook: in-game,
    /// unpaused, no chat bar, no sign editor, no container/inventory
    /// screen, no advancements overlay.
    pub(in crate::window) fn wants_cursor_grab(&self) -> bool {
        self.ui.screen == Screen::InGameHud && !self.has_gameplay_modal() && self.focused
    }

    /// Re-apply the grab decision after an overlay/screen transition.
    pub(in crate::window) fn maybe_regrab(&mut self) {
        let grab = self.wants_cursor_grab();
        self.set_cursor_grab(grab);
    }

    /// `F3 + P` (`pauseOnLostFocus`): pause a singleplayer game when the
    /// window loses focus. Multiplayer stays unpaused — the server keeps
    /// ticking — and an already-paused game is left alone.
    ///
    /// Vanilla 1.21.1 `Minecraft.pauseGame` opens the pause menu only while
    /// `this.screen == null`. Every Megu gameplay modal (container,
    /// inventory, creative catalog, book editor, advancements, sign editor,
    /// claims map, chat bar) *is* that screen, so losing focus with one open
    /// must leave it alone instead of stacking a pause menu behind it — the
    /// two-painters-at-once defect class this invariant exists to kill.
    /// [`Self::has_gameplay_modal`] is that check and
    /// [`Self::active_gameplay_screen`] decides its screen half.
    pub(in crate::window) fn pause_for_lost_focus(&mut self) {
        if !self.input_router.debug_chords.pause_on_lost_focus
            || self.paused
            || self.singleplayer_server.is_none()
            || self.has_gameplay_modal()
        {
            return;
        }
        // Nothing reaches the pause transition with a screen already up: a
        // viewport that stopped honouring the guard above would trip here
        // instead of silently stacking two screens.
        debug_assert_eq!(
            self.active_gameplay_screen(),
            crate::window::screens::ActiveGameplayScreen::Hud,
            "focus loss must not stack a pause menu behind a gameplay screen"
        );
        self.paused = true;
        self.camera_controller.set_zoomed(false);
        if let Some(event) = self.input_router.release_held_keys() {
            self.apply_window_input(event);
        }
        self.transition_to_ui_screen(Screen::Pause);
    }
}
