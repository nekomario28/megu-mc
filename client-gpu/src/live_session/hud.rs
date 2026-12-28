// SPDX-License-Identifier: LGPL-3.0-or-later
//! HUD, scoreboard, tab list, titles, screens, crosshair and selection state.

use super::*;

pub(in crate::live_session) type TabListRow = ([u8; 16], String, u16, Option<[u8; 3]>);

/// Minimum accumulated frame time between `sample_host_metrics` calls while
/// the compact debug HUD is enabled. The `/proc` + DRM sysfs reads are throttled to
/// 2 Hz; frame-time statistics still update every frame and the latest
/// [`sys_metrics::HostMetricsSnapshot`] is reused between samples.
pub const COMPACT_DEBUG_HUD_SYS_SAMPLE_INTERVAL_MS: u64 = 500;

/// HUD-facing component-preserving hotbar/offhand stack summary. The legacy
/// [`HudState`] hotbar strings stay in place for the current renderer while
/// this richer feed preserves the authoritative `Slot` component metadata.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveHotbarStack {
    pub item_name: String,
    pub count: i32,
    pub damage: Option<i32>,
    pub max_damage: Option<i32>,
    pub custom_name: Option<String>,
    pub lore: Vec<String>,
    pub enchanted: bool,
}

/// Typed boss-bar metadata mirrored from `boss_event` add/update actions.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveBossBarView {
    pub title: String,
    pub health: f32,
    /// Protocol boss-bar color id (0 pink, 1 blue, 2 red, 3 green, 4 yellow,
    /// 5 purple, 6 white).
    pub color: i32,
    /// Division/overlay id (0 none, 1 six, 2 ten, 3 twelve, 4 twenty).
    pub divisions: i32,
    /// Vanilla flags byte: darken screen 0x01, fog 0x02, darken sky 0x04.
    pub flags: u8,
}

/// Component-preserving player status effect metadata for HUD consumers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveStatusEffectView {
    pub effect_id: i32,
    pub name: String,
    pub amplifier: i32,
    /// Remaining ticks; `-1` is the protocol's infinite sentinel.
    pub duration_ticks: i32,
    pub ambient: bool,
    pub show_particles: bool,
    pub show_icon: bool,
    pub beneficial: bool,
}

impl LiveStatusEffectView {
    /// Vanilla HUD icons appear for effects explicitly flagged with an
    /// icon, plus the legacy zero-flag form older servers still send.
    pub(crate) fn visible_in_hud(&self) -> bool {
        self.show_icon || (!self.ambient && !self.show_particles && !self.show_icon)
    }

    /// Convert the typed protocol view into the renderer's legacy HUD row.
    ///
    /// `display_name` starts as the registry path; a host that loaded the
    /// language table replaces it with `getEffectName`'s localized text
    /// before the inventory effect column paints it.
    pub(crate) fn as_hud_state(&self) -> megu_ui::state::LiveStatusEffect {
        megu_ui::state::LiveStatusEffect {
            effect_id: self.effect_id,
            name: self.name.clone(),
            display_name: self.name.clone(),
            amplifier: self.amplifier.clamp(0, u8::MAX as i32) as u8,
            duration_ticks: if self.duration_ticks < 0 {
                u32::MAX
            } else {
                self.duration_ticks as u32
            },
            ambient: self.ambient,
            beneficial: self.beneficial,
        }
    }
}

/// One advancement tree entry mirrored for the `L`-key overlay: display
/// text already extracted from the wire's anonymous-NBT components.
#[derive(Clone, Debug)]
pub struct LiveAdvancement {
    /// Resource-location key (`minecraft:adventure/root`).
    pub key: String,
    /// Parent key in the advancement tree.
    pub parent_id: Option<String>,
    /// Plain-text title (empty when the entry has no display block).
    pub title: String,
    /// Plain-text description.
    pub description: String,
    /// 0 = task, 1 = challenge, 2 = goal.
    pub frame_type: i32,
    /// `flags & 0x04` — hidden until unlocked.
    pub hidden: bool,
    /// Tab-grid coordinates from the display block.
    pub x: f32,
    /// Tab-grid coordinates from the display block.
    pub y: f32,
    /// Criteria required to complete (flattened OR-of-ANDs count).
    pub criteria_total: usize,
    /// Icon item resource id decoded from the display `icon` slot
    /// (`minecraft:grass_block`). `None` for an empty slot or an entropy-only
    /// advancement with no display block.
    pub icon_item_id: Option<String>,
    /// Background texture from the display flags' `0x01` bit
    /// (`minecraft:textures/gui/advancements/backgrounds/stone.png`). Only
    /// the five tab roots carry one.
    pub background: Option<String>,
}

/// Per-advancement progress mirror keyed by advancement id.
#[derive(Clone, Debug, Default)]
pub struct LiveAdvancementProgress {
    /// `(criterion_id, achieved)` — `true` entries are done.
    pub criteria: Vec<(String, bool)>,
    /// Criteria with an achieved timestamp (done count).
    pub done: usize,
}

/// Live view of the server's open-container instruction: the decoded
/// `open_screen` fields plus slot contents decoded as they arrive.
#[derive(Clone, Debug)]
pub struct LiveOpenScreen {
    pub window_id: i32,
    /// Protocol `menu_type` id — resolves through `menu_schema` on the UI
    /// side (`client-ui::container_screen`), with a generic 9×N fallback for
    /// modded ids the vanilla table does not model.
    pub menu_type: i32,
    /// Total wire slot count from the server's `container_set_content`
    /// (`None` until content arrives). Sizes the generic fallback grid for a
    /// modded `menu_type`.
    pub content_slot_count: Option<i32>,
    /// Raw anonymous-NBT title (text component) exactly as sent.
    pub title_nbt: Vec<u8>,
    /// Decoded plain text of the authoritative custom container title.
    pub title_text: Option<String>,
    /// `container_set_content` `state_id` sequence, echoed back on clicks.
    pub state_id: i32,
    /// Decoded slot patches keyed by window slot index.
    pub slots: BTreeMap<i32, ItemStackComponents>,
    /// Carried (cursor) item, decoded when the server sets one.
    pub carried: Option<ItemStackComponents>,
    /// `container_set_data` properties for this window — furnace burn
    /// time/cook progress, brewing progress, enchant hints — keyed by
    /// the vanilla property index.
    pub properties: BTreeMap<i16, i16>,
}

/// `(display_nbt, render_type, number_format_kind)` carried by `set_objective`.
pub type ScoreboardObjectiveMeta = (Option<Vec<u8>>, i32, Option<i32>);

/// Client-side mirror of the server's `player_abilities` sync (vanilla
/// `Abilities`): the flags byte plus fly/walk speeds. `toggle_flight`
/// flips bit 0x02 only while the server granted bit 0x04, matching
/// vanilla's double-jump creative flight.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LivePlayerAbilities {
    /// Raw vanilla flags byte: 0x01 invulnerable, 0x02 flying,
    /// 0x04 may-fly, 0x08 instabuild.
    pub flags: u8,
    /// `flying_speed` field of the last `player_abilities` packet
    /// (vanilla default 0.05). It is the creative-flight acceleration the
    /// kernel's `Player.getFlyingSpeed` branch applies, not just a mirror.
    pub flying_speed: f32,
    /// `walking_speed` field of the last `player_abilities` packet
    /// (vanilla default 0.1).
    pub walking_speed: f32,
}

/// Vanilla `Abilities` is constructed with `flyingSpeed = 0.05F` and
/// `walkingSpeed = 0.1F` before any `player_abilities` sync lands, so a
/// derived `Default` would hand the kernel a zero flight acceleration.
impl Default for LivePlayerAbilities {
    fn default() -> Self {
        Self {
            flags: 0,
            flying_speed: 0.05,
            walking_speed: 0.1,
        }
    }
}

impl LivePlayerAbilities {
    /// Vanilla `Abilities::flying` (flag 0x02).
    pub fn flying(self) -> bool {
        self.flags & 0x02 != 0
    }

    /// Vanilla `Abilities::mayfly` (flag 0x04) — double-jump toggling is
    /// legal only while the server keeps this set.
    pub fn may_fly(self) -> bool {
        self.flags & 0x04 != 0
    }

    /// Vanilla `Abilities::instabuild` (flag 0x08) — creative mode.
    pub fn instabuild(self) -> bool {
        self.flags & 0x08 != 0
    }

    /// Vanilla `Abilities::invulnerable` (flag 0x01).
    pub fn invulnerable(self) -> bool {
        self.flags & 0x01 != 0
    }
}

/// Session-side scoreboard mirror: objectives, scores, and sidebar pinning
/// exactly as the vanilla client tracks them for the sidebar overlay.
#[derive(Clone, Debug, Default)]
pub struct LiveScoreboard {
    /// `set_objective` upserts keyed by objective name: `(display_nbt,
    /// render_type, number_format_kind)`.
    pub objectives: BTreeMap<String, ScoreboardObjectiveMeta>,
    /// `set_score` lines keyed by `(objective, owner)` -> value.
    pub scores: BTreeMap<(String, String), i32>,
    /// `set_display_objective` slot -> objective name.
    pub display_slots: BTreeMap<i32, String>,
}

/// One live boss-bar row keyed by its packet UUID.
#[derive(Clone, Debug)]
pub struct LiveBossBar {
    /// Last `boss_event` action (0 add, 1 remove, else update-kind).
    pub action: i32,
    /// Action-dependent payload (title/health/color/dividers/flags) kept
    /// raw for the boss-bar renderer.
    pub raw_payload: Vec<u8>,
    /// Decoded plain-text title (actions 0 add / 3 update-name carry the
    /// NBT component).
    pub title: String,
    /// Fill fraction 0..=1 (actions 0 add / 2 update-health).
    pub health: f32,
    /// Protocol color id (add/update-style actions).
    pub color: i32,
    /// Division/overlay id (add/update-style actions).
    pub divisions: i32,
    /// Vanilla boss-bar flags byte (darken screen/fog/sky bits).
    pub flags: u8,
}

/// Per-entity scalar metadata surfaced from `set_entity_data` via
/// [`parse_entity_metadata`] — shared flags, air, custom name, pose,
/// living health, item-entity stacks and player absorption hearts.
#[derive(Clone, Debug, Default)]
pub struct LiveEntityMeta {
    /// Shared flags byte at index 0 (0x01 on-fire, 0x02 sneaking, 0x08
    /// sprinting, 0x40 glowing, 0x80 fall-flying).
    pub flags: Option<u8>,
    /// Index-1 air supply (vanilla default 300 = full).
    pub air: Option<i32>,
    /// Index-2 custom name — plain text of the optional component.
    pub custom_name: Option<String>,
    /// Index-3 custom-name-visible flag.
    pub name_visible: Option<bool>,
    /// Index-6 pose id.
    pub pose: Option<i32>,
    /// Index-7 `Entity.ticksFrozen` (`DATA_TICKS_FROZEN`) — the counter
    /// `getPercentFrozen()` and `isFullyFrozen()` derive from.
    pub ticks_frozen: Option<i32>,
    /// Index-9 living-entity health float when a float record lands
    /// there.
    pub living_health: Option<f32>,
    /// Index-14 player additional-hearts float — the HUD absorption row.
    pub absorption: Option<f32>,
    /// Index-8 item-entity stack decoded through
    /// [`decode_item_stack_components`].
    pub item_stack: Option<ItemStackComponents>,
    /// Guardian index-17 attack-target entity id (`cjz.e`,
    /// `DATA_ID_ATTACK_TARGET`); `0` means no synced target — the raw varint
    /// is kept so the attack-clock reset sees the transition.
    pub guardian_attack_target: Option<i32>,
}

/// One active mob-effect instance on a tracked entity
/// (`update_mob_effect` / `remove_mob_effect`).
#[derive(Clone, Copy, Debug)]
pub struct LiveMobEffect {
    pub amplifier: i32,
    /// Remaining ticks (`-1` = infinite until removed).
    pub duration: i32,
    /// Vanilla flag byte (ambient 0x01, particles 0x02, icon 0x04).
    pub flags: u8,
    /// `MobEffectInstance.BlendState.factor` / `factorPreviousFrame` — the
    /// pair `getBlendFactor(entity, partialTick)` lerps. Ticked at the 20 Hz
    /// accumulator exactly like `MobEffectInstance.tick` → `blendState.tick`;
    /// only `darkness` declares a nonzero `getBlendDurationTicks` (22 —
    /// `MobEffects.<clinit>` `setBlendDuration(22)`), every other effect's
    /// blend duration of 0 pins the factor at `1.0`.
    pub(in crate::live_session) blend_factor: f32,
    pub(in crate::live_session) blend_factor_previous: f32,
}

/// `MobEffects.BLINDNESS`/`DARKNESS` registry ids in `MobEffects.<clinit>`
/// order — the fallback when the graphics-facts artifact is absent;
/// [`LiveSession::fog_mob_effect_state`] resolves the live ids through
/// `effect_ordinal` first, the same convention `light_effect_lanes` uses
/// for its night-vision/darkness literals.
pub(in crate::live_session) const BLINDNESS_EFFECT_ID: i32 = 14;

pub(in crate::live_session) const DARKNESS_EFFECT_ID: i32 = 32;

/// The vanilla crosshair pick (`GameRenderer.pick`): entity hits win
/// only when strictly nearer than the traced block.
#[derive(Clone, Copy, Debug)]
pub enum CrosshairPick {
    /// Entity within attack/interact reach (ray hit + distance).
    Entity(EntityRayHit),
    /// Block face under the crosshair (dig/use hit record).
    Block(RayHit),
}

/// Owned snapshot of the server-driven HUD channels handed to the window's
/// UI sync each frame (`record_frame_and_refresh_compact_debug_hud` refreshes the
/// `looking_at_*` picks first).
#[derive(Clone, Debug)]
pub struct LiveHudFeed {
    pub scoreboard: LiveScoreboard,
    pub title_revision: u64,
    pub title_times: Option<[i32; 3]>,
    pub title_text: Option<String>,
    pub subtitle_text: Option<String>,
    pub looking_at_block: Option<([i32; 3], String)>,
    /// Component-preserving hotbar/offhand metadata parallel to the legacy
    /// string-only `HudState` feed.
    pub hotbar_stacks: [Option<LiveHotbarStack>; 9],
    pub offhand_stack: Option<LiveHotbarStack>,
    pub bossbars: Vec<LiveBossBarView>,
    pub status_effects: Vec<LiveStatusEffectView>,
}

/// Serialized `minecraft:mob_effect` name for one registry id, from
/// `MobEffects.<clinit>` registration order in `megu_client::visual_facts`.
pub(in crate::live_session) fn status_effect_name(id: i32) -> &'static str {
    visual_facts::active()
        .and_then(|facts| facts.effect_name(id))
        .unwrap_or("unknown")
}

/// `MobEffectCategory.BENEFICIAL` for one registry id; an id outside the
/// registry keeps the harmful styling the HUD used before.
pub(in crate::live_session) fn status_effect_beneficial(id: i32) -> bool {
    visual_facts::active()
        .and_then(|facts| facts.effect_is_beneficial(id))
        .unwrap_or(false)
}

/// `cooldown` S2C state for one item id: `remaining` ticks left of
/// `total` at the 20 Hz client tick — `hud.item_cooldowns` mirrors the
/// fraction for the hotbar wipe.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ItemCooldown {
    pub remaining_ticks: i32,
    pub total_ticks: i32,
}

pub(in crate::live_session) fn scoreboard_uuid(uuid: [u8; 16]) -> String {
    let [a, b, c, d, e, f, g, h, i, j, k, l, m, n, o, p] = uuid;
    format!(
        "{a:02x}{b:02x}{c:02x}{d:02x}-{e:02x}{f:02x}-{g:02x}{h:02x}-{i:02x}{j:02x}-{k:02x}{l:02x}{m:02x}{n:02x}{o:02x}{p:02x}"
    )
}

/// Short stable label for a player-info entry that arrived without a
/// profile name (vanilla shows nothing, but an unlabelled row is worse).
pub(in crate::live_session) fn uuid_label(uuid: &[u8; 16]) -> String {
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}",
        uuid[0], uuid[1], uuid[2], uuid[3], uuid[4], uuid[5], uuid[6], uuid[7],
    )
}

/// The canonical 8-4-4-4-12 text form of a wire uuid — what
/// `ClaimsWireCell::owner_id` and every other Megu payload carries, and what
/// `java.util.UUID.toString()` prints for the same bytes.
pub(in crate::live_session) fn canonical_uuid(uuid: [u8; 16]) -> String {
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        uuid[0],
        uuid[1],
        uuid[2],
        uuid[3],
        uuid[4],
        uuid[5],
        uuid[6],
        uuid[7],
        uuid[8],
        uuid[9],
        uuid[10],
        uuid[11],
        uuid[12],
        uuid[13],
        uuid[14],
        uuid[15],
    )
}

/// Pull the boss-bar fields the HUD needs out of a `boss_event`
/// action payload (add = title component + f32 health + color +
/// division + flags; update-health = f32; update-name = component).
pub(in crate::live_session) fn decode_boss_event_payload(bar: &mut LiveBossBar, payload: &[u8]) {
    let Ok(decoded) = decode_boss_bar_action(bar.action, payload) else {
        return;
    };
    match decoded {
        DecodedBossBarAction::Add {
            name_nbt,
            progress,
            color,
            divisions,
            flags,
        } => {
            if let Some(title) = nbt_text(&name_nbt) {
                bar.title = title;
            }
            bar.health = progress.clamp(0.0, 1.0);
            bar.color = color;
            bar.divisions = divisions;
            bar.flags = flags;
        }
        DecodedBossBarAction::Remove => {}
        DecodedBossBarAction::UpdateProgress(progress) => {
            bar.health = progress.clamp(0.0, 1.0);
        }
        DecodedBossBarAction::UpdateName(name_nbt) => {
            if let Some(title) = nbt_text(&name_nbt) {
                bar.title = title;
            }
        }
        DecodedBossBarAction::UpdateStyle { color, divisions } => {
            bar.color = color;
            bar.divisions = divisions;
        }
        DecodedBossBarAction::UpdateFlags(flags) => {
            bar.flags = flags;
        }
    }
}

/// Vanilla `ArmorMaterials` defense points for one equipped armor item
/// (helmet/chest/leg/boot rows 5..9 of the window-0 container; HUD
/// renders them as half-icons).
pub(in crate::live_session) fn armor_points_for(item_name: Option<&str>) -> u32 {
    let Some(name) = item_name else { return 0 };
    let (material, slot) = if let Some(m) = name.strip_suffix("_helmet") {
        (m, 0usize)
    } else if let Some(m) = name.strip_suffix("_chestplate") {
        (m, 1)
    } else if let Some(m) = name.strip_suffix("_leggings") {
        (m, 2)
    } else if let Some(m) = name.strip_suffix("_boots") {
        (m, 3)
    } else {
        return u32::from(name.ends_with("turtle_shell")) * 2;
    };
    let material = material.rsplit("minecraft:").next().unwrap_or(material);
    // (helmet, chestplate, leggings, boots) — vanilla ArmorMaterials.
    let row: [u32; 4] = match material {
        "leather" => [1, 3, 2, 1],
        "golden" => [2, 5, 3, 1],
        "chainmail" => [2, 5, 4, 1],
        "iron" => [2, 6, 5, 2],
        "diamond" | "netherite" => [3, 8, 6, 3],
        _ => return 0,
    };
    row[slot]
}

/// Selection-only fallback shapes for non-colliding small blocks. Ordinary
/// solid/shaped blocks use the registry table's geometry; these cover the
/// plant/torch cases whose collision boxes are intentionally empty.
pub(in crate::live_session) fn selection_fallback_boxes(block_path: &str) -> Vec<Aabb> {
    let path = block_state_base_name(block_path)
        .rsplit(':')
        .next()
        .unwrap_or(block_path);
    let one = |min: [f64; 3], max: [f64; 3]| Aabb { min, max };
    if path.contains("torch") {
        return vec![one(
            [7.0 / 16.0, 0.0, 7.0 / 16.0],
            [9.0 / 16.0, 10.0 / 16.0, 9.0 / 16.0],
        )];
    }
    // `TallGrassBlock.SHAPE` (`short_grass`/`fern`) and the double-plant
    // grasses: `Block.box(2.0, 0.0, 2.0, 14.0, 13.0, 14.0)`.
    if matches!(path, "short_grass" | "fern" | "tall_grass" | "large_fern") {
        return vec![one(
            [2.0 / 16.0, 0.0, 2.0 / 16.0],
            [14.0 / 16.0, 13.0 / 16.0, 14.0 / 16.0],
        )];
    }
    if path.contains("flower")
        || path.contains("sapling")
        || path.contains("mushroom")
        || path.contains("fungus")
        || path.contains("roots")
    {
        return vec![one(
            [5.0 / 16.0, 0.0, 5.0 / 16.0],
            [11.0 / 16.0, 10.0 / 16.0, 11.0 / 16.0],
        )];
    }
    Vec::new()
}

impl LiveSession {
    /// Drain the UI's spatial cue feed independently from audio-side logging.
    pub fn drain_subtitle_cues(&mut self) -> Vec<SpatialSubtitleCue> {
        // The dedicated mix thread stages cues on its telemetry queue —
        // fold them into the synchronous mixer's feeds first so this drain
        // sees one ordered stream regardless of which path voiced the sound.
        self.audio.service_mix_subtitles();
        self.audio.mixer.drain_spatial_subtitle_cues()
    }

    /// Install the loaded vanilla language table the subtitle overlay
    /// translates through.
    ///
    /// Vanilla `SubtitleOverlay` draws `sound.getSubtitleText()` — a
    /// `Component.translatable("subtitles.…")` the live `LanguageManager`
    /// resolves. The window loads `assets/minecraft/lang/<code>.json`
    /// (`crate::vanilla_i18n_data`) and hands the same table here, so one
    /// loaded map localizes every subtitle row and a language switch needs no
    /// restart. `&self`: this is a hand-off, not a state transition.
    pub fn set_subtitle_translations(&self, translations: Arc<HashMap<String, String>>) {
        *self.subtitle_translations.borrow_mut() = Some(translations);
    }

    /// The localized text for one `sounds.json` `subtitle` key.
    ///
    /// The loaded lang table wins; a key it does not carry stays verbatim
    /// (`subtitles.block.note_block`), which is exactly what vanilla renders
    /// for an untranslated key and what makes a missing lang asset visible
    /// instead of silently humanized.
    pub(in crate::live_session) fn subtitle_text(&self, key: &str) -> String {
        let translations = self.subtitle_translations.borrow();
        translations
            .as_ref()
            .and_then(|map| map.get(key))
            .cloned()
            .unwrap_or_else(|| key.to_owned())
    }

    /// The three `LightTexture` lanes the local player drives, as
    /// `(night vision, darkness, darken world)`:
    ///
    /// * night vision — `GameRenderer.getNightVisionScale`, the
    ///   `0.7 + 0.3 sin` fade over the effect's last 200 ticks;
    /// * darkness — `updateLightTexture`'s `f6`, i.e.
    ///   `getDarknessGamma(partialTick) * Options.darknessEffectScale`:
    ///   `MobEffectInstance.getBlendFactor(entity, partialTick)` — the
    ///   22-tick `BlendState` fade-in/fade-out ramp — times the accessibility
    ///   slider. The slider is not modelled here, so the lane reads the
    ///   blend factor alone (the slider's `1.0` default); the retired
    ///   `1.0`-whenever-present value skipped the ramp, so a Darkness effect
    ///   snapped the whole light map dark instead of fading in over 22 ticks
    ///   and fading back out over the last 22. [`Self::darkness_blend_factor`]
    ///   is the one owner of that ramp, shared with
    ///   [`Self::fog_mob_effect_state`]'s `ger$b` lane;
    /// * darken world — `GameRenderer.getDarkenWorldAmount`, the boss bars'
    ///   darken-sky flag (the per-frame lerp is not modelled).
    pub fn light_effect_lanes(&self) -> (f32, f32, f32) {
        /// `MobEffects.NIGHT_VISION` registry id.
        const NIGHT_VISION_ID: i32 = 15;
        /// Vanilla boss-bar flag for "darken sky".
        const DARKEN_SKY_FLAG: u8 = 0x04;
        let effects = self
            .player_entity_id
            .and_then(|id| self.mob_effects.get(&id));
        let night_vision = effects
            .and_then(|effects| effects.get(&NIGHT_VISION_ID))
            .map_or(0.0, |effect| {
                crate::lightmap::night_vision_scale(effect.duration, 0.0)
            });
        // `getDarknessGamma` returns `0.0` without the effect, so the lane is
        // dark-free rather than neutral-blended.
        let darkness = if effects
            .and_then(|effects| effects.get(&self.darkness_effect_id()))
            .is_some()
        {
            self.darkness_blend_factor()
        } else {
            0.0
        };
        let darken_world = if self
            .boss_bars
            .values()
            .any(|bar| bar.action != 1 && bar.flags & DARKEN_SKY_FLAG != 0)
        {
            1.0
        } else {
            0.0
        };
        (night_vision, darkness, darken_world)
    }

    /// The `MobEffects.DARKNESS` registry id: the graphics-facts artifact's
    /// `effect_ordinal("darkness")` when loaded, the `MobEffects.<clinit>`
    /// literal otherwise — one resolution shared by every darkness lane.
    pub(in crate::live_session) fn darkness_effect_id(&self) -> i32 {
        visual_facts::active()
            .and_then(|facts| facts.effect_ordinal("darkness"))
            .unwrap_or(DARKNESS_EFFECT_ID)
    }

    /// `MobEffectInstance.getBlendFactor(entity, partialTick)` for the local
    /// player's Darkness instance — the `Mth.lerp(partialTick,
    /// factorPreviousFrame, factor)` of the `BlendState` pair
    /// [`Self::tick_gameplay_frame`] advances, with `partialTick` read from
    /// the 50 ms status-effect accumulator the way vanilla's frame does.
    ///
    /// `1.0` (the neutral blend `BlendState` pins every other effect at, and
    /// the fully faded-in value) when the player carries no Darkness effect.
    /// Both consumers — `updateLightTexture`'s `f6`
    /// ([`Self::light_effect_lanes`]) and `ger$b`'s fog lerp
    /// ([`Self::fog_mob_effect_state`]) — read this one function, so the light
    /// map and the fog can never fade on different ramps.
    pub(in crate::live_session) fn darkness_blend_factor(&self) -> f32 {
        let partial_tick = (self.status_effect_accumulator / 0.05).clamp(0.0, 1.0);
        self.player_entity_id
            .and_then(|id| self.mob_effects.get(&id))
            .and_then(|effects| effects.get(&self.darkness_effect_id()))
            .map_or(1.0, |effect| {
                effect.blend_factor_previous
                    + (effect.blend_factor - effect.blend_factor_previous) * partial_tick
            })
    }

    /// `FogRenderer.setupFog`'s `MobEffectFogFunction` inputs for the local
    /// player — the `(blindness ticks, darkness ticks, darkness blend)`
    /// triple `GpuRenderer::set_fog_mob_effects` consumes.
    ///
    /// Blindness (`ger$a`) reads `min(1, duration / 20)` off the remaining
    /// ticks, `u32::MAX` for the infinite sentinel; darkness (`ger$b`) reads
    /// `MobEffectInstance.getBlendFactor(entity, partialTick)` —
    /// [`Self::darkness_blend_factor`]. Effect ids resolve through the
    /// graphics-facts artifact (`effect_ordinal`) with the
    /// `MobEffects.<clinit>` literals as fallback.
    pub fn fog_mob_effect_state(&self) -> (Option<u32>, Option<u32>, f32) {
        let effects = self
            .player_entity_id
            .and_then(|id| self.mob_effects.get(&id));
        let ordinal = |name: &str, fallback: i32| {
            visual_facts::active()
                .and_then(|facts| facts.effect_ordinal(name))
                .unwrap_or(fallback)
        };
        let ticks = |effect: &LiveMobEffect| {
            if effect.duration < 0 {
                u32::MAX
            } else {
                effect.duration.max(0) as u32
            }
        };
        let blindness = effects
            .and_then(|effects| effects.get(&ordinal("blindness", BLINDNESS_EFFECT_ID)))
            .map(ticks);
        let darkness = effects
            .and_then(|effects| effects.get(&self.darkness_effect_id()))
            .map(ticks);
        let blend = self.darkness_blend_factor();
        (blindness, darkness, blend)
    }

    /// Mirror the tab-list roster into `hud.players` (name + ping rows
    /// the hold-Tab overlay renders; `listed = false` entries hide like
    /// vanilla).
    /// The listed tab-list roster as `(uuid, display label, ping, team tint)`.
    ///
    /// One builder feeds both `hud.players` and the HUD's 8x8 face column, so a
    /// row's head sprite and its name can never disagree about which player they
    /// stand for.
    pub(in crate::live_session) fn tab_list_rows(&self) -> Vec<TabListRow> {
        let mut players: Vec<_> = self
            .player_info
            .values()
            .filter(|entry| entry.listed != Some(false))
            .map(|entry| {
                let (label, color) =
                    if let Some(label) = entry.display_name_nbt.as_deref().and_then(nbt_text) {
                        // A server-supplied display name overrides the team-formatted profile name.
                        (label, None)
                    } else if let Some(name) = entry.name.as_deref() {
                        let (label, color) = self.team_label(name, name);
                        (label.into_owned(), color)
                    } else {
                        (uuid_label(&entry.uuid), None)
                    };
                (
                    entry.uuid,
                    label,
                    entry.latency.unwrap_or(0).clamp(0, i32::from(u16::MAX)) as u16,
                    color,
                )
            })
            .collect();
        players.sort_by_cached_key(|(_, label, _, _)| label.to_lowercase());
        players
    }

    pub(in crate::live_session) fn sync_hud_players(&mut self) {
        let players = self.tab_list_rows();
        self.hud.players = players
            .iter()
            .map(|(_, label, ping, _)| (label.clone(), *ping))
            .collect();
        self.hud.player_colors = players.into_iter().map(|(_, _, _, color)| color).collect();
    }

    /// `(uuid, display label)` for every listed tab-list player, aligned with
    /// `hud.players` — the roster the HUD's 8x8 face column resolves its
    /// atlas sprites by.
    pub fn tab_list_identities(&self) -> Vec<([u8; 16], String)> {
        self.tab_list_rows()
            .into_iter()
            .map(|(uuid, label, _, _)| (uuid, label))
            .collect()
    }

    pub(in crate::live_session) fn sync_hud_tab_list(&mut self) {
        self.hud.tab_header.clone_from(&self.world.tab_header);
        self.hud.tab_footer.clone_from(&self.world.tab_footer);
    }

    pub(in crate::live_session) fn sync_hud_combat(&mut self) {
        let combat = HudCombat {
            in_combat: self.world.combat.in_combat,
            ticks: self.world.combat.ticks,
            last_attacker_id: self.world.combat.last_attacker_id,
        };
        if self.hud.combat != combat {
            self.hud.combat = combat;
            self.bump_hud_revision();
        }
    }

    /// Mirror the decoded boss bars into `hud.bossbars` (`(title,
    /// fraction)` rows the HUD draws top-of-screen).
    pub(in crate::live_session) fn sync_hud_bossbars(&mut self) {
        self.hud.bossbars = self
            .boss_bars
            .values()
            .map(|bar| (bar.title.clone(), bar.health.clamp(0.0, 1.0)))
            .collect();
    }

    /// Mirror the window-0 player inventory into `hud.hotbar` /
    /// `hud.offhand` / `hud.armor` (container slots 36..45 hotbar, 45
    /// offhand, 5..9 armor — vanilla `InventoryMenu` layout).
    pub(in crate::live_session) fn sync_hud_inventory(&mut self) {
        let name_of = |inventory: &BTreeMap<i32, ItemStackComponents>, slot: i32| {
            inventory
                .get(&slot)
                .filter(|stack| stack.item_id > 0 && stack.count > 0)
                .map(|stack| crate::recipe_ingest::item_name_for_id(stack.item_id as u32))
        };
        let hotbar =
            std::array::from_fn(|index| name_of(&self.player_inventory, 36 + index as i32));
        let offhand = name_of(&self.player_inventory, 45);
        let armor = (5..9)
            .map(|slot| armor_points_for(name_of(&self.player_inventory, slot).as_deref()))
            .sum::<u32>()
            .min(255) as u8;
        self.hud.hotbar = hotbar;
        self.hud.offhand = offhand;
        self.hud.armor = armor;
        self.sync_hud_map();
    }

    pub(in crate::live_session) fn held_map_id(&self) -> Option<i32> {
        const COMP_MAP_ID: i32 = megu_proto::component_ids::MAP_ID as i32;
        [36 + self.hud.selected_slot.min(8) as i32, 45]
            .into_iter()
            .filter_map(|slot| self.player_inventory.get(&slot))
            .filter(|stack| stack.count > 0 && stack.item_id > 0)
            .filter(|stack| {
                crate::recipe_ingest::item_name_for_id(stack.item_id as u32)
                    == "minecraft:filled_map"
            })
            .find_map(|stack| component_varint_value(stack, COMP_MAP_ID))
    }

    pub fn sync_hud_map(&mut self) {
        let Some((id, map)) = self
            .held_map_id()
            .and_then(|id| Some((id, self.world.maps.get(&id)?)))
        else {
            self.hud.held_map = None;
            return;
        };
        let icons = map
            .icons
            .iter()
            .map(|icon| HudMapIcon {
                kind: icon.kind,
                x: icon.x,
                z: icon.z,
                direction: icon.direction,
                label: icon.name_nbt.as_deref().and_then(nbt_text),
            })
            .collect();
        if self.hud.held_map.as_ref().is_some_and(|old| {
            old.id == id
                && old.scale == map.scale
                && old.locked == map.locked
                && Arc::ptr_eq(&old.pixels, &map.pixels)
                && old.icons == icons
        }) {
            return;
        }
        self.hud.held_map = Some(Arc::new(HudMap {
            id,
            scale: map.scale,
            locked: map.locked,
            pixels: map.pixels.clone(),
            icons,
        }));
    }

    /// The vanilla crosshair pick — entity hits win only when strictly
    /// nearer than the traced block (`GameRenderer.pick` order).
    pub fn crosshair_pick(&self) -> Option<CrosshairPick> {
        match (self.crosshair_entity_hit(), self.crosshair_block_hit()) {
            (Some(entity), Some(block)) => Some(if entity.distance < block.distance {
                CrosshairPick::Entity(entity)
            } else {
                CrosshairPick::Block(block)
            }),
            (Some(entity), None) => Some(CrosshairPick::Entity(entity)),
            (None, Some(block)) => Some(CrosshairPick::Block(block)),
            (None, None) => None,
        }
    }

    /// `true` while the local player is dead — the window locks gameplay
    /// input and shows `Screen::Death` on this.
    pub fn is_dead(&self) -> bool {
        self.death.is_dead()
    }

    /// Whether the active `JoinGame` session is in Hardcore mode.
    pub fn is_hardcore(&self) -> bool {
        self.death.hardcore()
    }

    /// Snapshot for `Screen::Death` while dead (`None` while alive) —
    /// cause text, hardcore flag, and the XP-total "Score" line straight
    /// from the [`DeathLoopState`].
    pub fn death_screen_state(&self) -> Option<DeathScreenState> {
        self.death.is_dead().then(|| DeathScreenState {
            cause_message: self.death.cause_message().map(str::to_owned).or_else(|| {
                let eid = self.world.combat.last_attacker_id?;
                let attacker = self.world.entities.get(&eid)?;
                self.player_info
                    .get(&attacker.uuid)
                    .and_then(|entry| entry.name.as_ref())
                    .or_else(|| self.entity_metadata.get(&eid)?.custom_name.as_ref())
                    .map(|name| format!("Last attacker: {name}"))
            }),
            score: self.death.score(),
            hardcore: self.death.hardcore(),
            // The server does not gate respawn; the tracker's own
            // pending flag prevents request spam instead.
            respawn_cooldown_ticks: 0,
        })
    }

    /// Death-screen `Respawn` click: queue `client_command(0)` —
    /// `PERFORM_RESPAWN` on the wire — when the tracker says a request
    /// is legitimate (dead, non-hardcore, none pending). Returns `true`
    /// only when the worker queue accepted it; the screen stays up until
    /// the server's `respawn`/`set_health(>0)` clears `death`.
    pub fn request_respawn(&mut self) -> bool {
        if !matches!(self.status, SessionStatus::Playing) || !self.death.can_request_respawn() {
            return false;
        }
        if self.send_cmd(WorkerCommand::ClientCommand { action: 0 }) {
            self.death.note_respawn_sent();
            true
        } else {
            false
        }
    }

    /// `StatsScreen` open: queue `client_command(1)` — `REQUEST_STATS` on the
    /// wire — so the server replies with its full `award_stats` counters.
    /// Returns `true` only when the worker queue accepted it; the screen paints
    /// the counters that already synced either way.
    pub fn request_statistics(&mut self) -> bool {
        if !matches!(self.status, SessionStatus::Playing) {
            return false;
        }
        self.send_cmd(WorkerCommand::ClientCommand { action: 1 })
    }

    /// Entity under the crosshair ray (vanilla 3.0-block survival / 5.0-block
    /// creative attack reach, matching `Player.entityInteractionRange` /
    /// `GameRenderer.pick`).
    pub fn crosshair_entity(&self) -> Option<(i32, f64)> {
        self.crosshair_entity_hit()
            .map(|hit| (hit.entity_id, hit.distance))
    }

    /// Full [`EntityRayHit`] behind [`Self::crosshair_entity`] — the
    /// `qol_gameplay` looking-at projection needs the hit record, not
    /// just the id/distance pair.
    pub(in crate::live_session) fn crosshair_entity_hit(&self) -> Option<EntityRayHit> {
        let pose = self.render_frame_pose()?;
        let eye = pose.eye;
        let direction = pose.look;
        let mut targets: Vec<(i32, Aabb)> = Vec::with_capacity(self.world.entities.len().min(256));
        for (eid, tracked) in self.world.entities.iter().take(4096) {
            if Some(*eid) == self.player_entity_id {
                continue;
            }
            let (w, h) = self
                .entity_rigs
                .get(eid)
                .map(|spec| (f64::from(spec.width), f64::from(spec.height)))
                .unwrap_or((0.6, 1.8));
            targets.push((
                *eid,
                Aabb {
                    min: [
                        tracked.pos[0] - w / 2.0,
                        tracked.pos[1],
                        tracked.pos[2] - w / 2.0,
                    ],
                    max: [
                        tracked.pos[0] + w / 2.0,
                        tracked.pos[1] + h,
                        tracked.pos[2] + w / 2.0,
                    ],
                },
            ));
        }
        let reach = self.entity_interaction_range();
        raycast_entities(eye, direction, reach, &targets)
    }

    /// Effective entity reach (`minecraft:player.entity_interaction_range`),
    /// with the canonical registry default and Creative-mode modifier.
    pub fn entity_interaction_range(&self) -> f64 {
        let base = self
            .world
            .local_player_attribute("minecraft:player.entity_interaction_range")
            .filter(|v| v.is_finite() && *v >= 0.0)
            .or_else(|| {
                megu_core::attributes::attribute_default("player.entity_interaction_range")
            })
            .unwrap_or(0.0);
        megu_core::attributes::effective_entity_interaction_range(
            base,
            self.hud.game_mode == 1,
        )
    }

    /// Effective block reach (`minecraft:player.block_interaction_range`),
    /// with the canonical registry default and Creative-mode modifier.
    pub fn block_interaction_range(&self) -> f64 {
        let base = self
            .world
            .local_player_attribute("minecraft:player.block_interaction_range")
            .filter(|v| v.is_finite() && *v >= 0.0)
            .or_else(|| {
                megu_core::attributes::attribute_default("player.block_interaction_range")
            })
            .unwrap_or(0.0);
        megu_core::attributes::effective_block_interaction_range(
            base,
            self.hud.game_mode == 1,
        )
    }

    /// Block under the crosshair ray (`raycast_blocks`) using the live pose's
    /// eye height, per-state selection geometry from the block-shape table,
    /// and bucket-aware source-fluid clipping. Shaped blocks therefore expose
    /// their empty space correctly — for example a ray through the empty upper
    /// half of a bottom slab continues to the block behind it.
    pub fn crosshair_block(&self) -> Option<([i32; 3], f64)> {
        self.crosshair_block_hit()
            .map(|hit| (hit.block_pos, hit.distance))
    }

    /// Full [`RayHit`] behind [`Self::crosshair_block`] — the
    /// `qol_gameplay` looking-at projection consumes the face and
    /// cursor-in-block detail too.
    pub(in crate::live_session) fn crosshair_block_hit(&self) -> Option<RayHit> {
        let pose = self.render_frame_pose()?;
        let eye = pose.eye;
        let direction = pose.look;
        let reach = self.block_interaction_range();
        let fluid_mode = self.selection_fluid_clip_mode();
        raycast_blocks(eye, direction, reach, fluid_mode, |x, y, z| {
            match self.world.get_block_state(x, y, z) {
                Some(0) | None => RayBlockShapes::default(),
                Some(state) => {
                    let fluid = self.world.fluid_cell_at(x, y, z);
                    RayBlockShapes {
                        boxes: self.selection_shape_boxes(state, [x, y, z]),
                        is_fluid: fluid.kind.is_some(),
                        is_fluid_source: fluid.kind.is_some()
                            && fluid.amount == 8
                            && !fluid.falling,
                    }
                }
            }
        })
    }

    /// The selection shape of the block at `pos` in local voxel coordinates —
    /// the geometry `LevelRenderer.renderHitOutline` hands to `renderShape`.
    pub fn block_selection_shape(&self, pos: [i32; 3]) -> Vec<Aabb> {
        match self.world.get_block_state(pos[0], pos[1], pos[2]) {
            Some(0) | None => Vec::new(),
            Some(state) => self.selection_shape_boxes(state, pos),
        }
    }

    /// `state.getShape(level, pos, CollisionContext.of(cameraEntity))` in local
    /// voxel coordinates: the state's collision boxes clipped into the cell,
    /// or the extracted per-block shape when the state carries none.
    pub(in crate::live_session) fn selection_shape_boxes(
        &self,
        state: u32,
        pos: [i32; 3],
    ) -> Vec<Aabb> {
        let [x, y, z] = pos;
        let mut world_boxes = Vec::new();
        self.world
            .blocks
            .push_collision_aabbs(state, x, y, z, &mut world_boxes);
        let mut boxes: Vec<Aabb> = world_boxes
            .into_iter()
            .filter_map(|bounds| {
                // Collision bounds can exceed the voxel vertically
                // (notably fences/walls). Selection outlines remain
                // clipped to the voxel cell even when the collision
                // shape extends upward for entity movement.
                let min = [
                    bounds.min[0] - f64::from(x),
                    bounds.min[1] - f64::from(y),
                    bounds.min[2] - f64::from(z),
                ];
                let max = [
                    bounds.max[0] - f64::from(x),
                    bounds.max[1] - f64::from(y),
                    bounds.max[2] - f64::from(z),
                ];
                let min = min.map(|v| v.clamp(0.0, 1.0));
                let max = max.map(|v| v.clamp(0.0, 1.0));
                (min[0] < max[0] && min[1] < max[1] && min[2] < max[2]).then_some(Aabb { min, max })
            })
            .collect();
        if boxes.is_empty() {
            boxes = selection_fallback_boxes(
                state_block_name(&self.world, self.mod_registry.as_ref(), state).unwrap_or(""),
            );
        }
        boxes
    }

    /// Vanilla fluid clipping for the held item: empty buckets target liquid
    /// source cells; ordinary blocks/tools ignore fluids. Filled buckets and
    /// milk do not re-pick their liquid.
    pub(in crate::live_session) fn selection_fluid_clip_mode(&self) -> FluidClipMode {
        let hotbar_slot = 36 + self.hud.selected_slot as i32;
        let Some(stack) = self.player_inventory.get(&hotbar_slot) else {
            return FluidClipMode::None;
        };
        let item = crate::recipe_ingest::item_name_for_id(stack.item_id as u32);
        let path = item.rsplit(':').next().unwrap_or(&item);
        if path == "bucket" {
            FluidClipMode::SourceOnly
        } else {
            FluidClipMode::None
        }
    }

    /// Refresh the crosshair targets plus the `qol_gameplay`
    /// looking-at HUD projection for this frame.
    pub(in crate::live_session) fn refresh_looking_at(&mut self) {
        let entity_hit = self.crosshair_entity_hit();
        let block_hit = self.crosshair_block_hit();
        self.looking_at_entity = entity_hit.map(|hit| hit.entity_id);
        self.looking_at_block =
            block_hit.map(|hit| (hit.block_pos, self.block_name_at(hit.block_pos)));
        self.looking_at_hud = self.evaluate_looking_at(entity_hit, block_hit);
    }

    /// Run `megu_kernel::qol_gameplay::evaluate_looking_at_hud` over the
    /// live crosshair target — the entity wins only when strictly nearer,
    /// matching the vanilla pick order. Block detail lines carry the real
    /// break-progress fraction when a tracked destruction covers the
    /// block; harvest-tool hints come from the block's generated
    /// `#minecraft:mineable/<tool>` class ([`preferred_harvest_tool`]), and
    /// crop/container/furnace lines stay absent while the session does not
    /// mirror those properties.
    pub(in crate::live_session) fn evaluate_looking_at(
        &self,
        entity_hit: Option<EntityRayHit>,
        block_hit: Option<RayHit>,
    ) -> Option<LookingAtHudInfo> {
        let entity_first = match (entity_hit, block_hit) {
            (Some(entity), Some(block)) => entity.distance < block.distance,
            (Some(_), None) => true,
            _ => false,
        };
        if entity_first {
            let hit = entity_hit?;
            let tracked = self.world.entities.get(&hit.entity_id)?;
            let type_id = format!("minecraft:entity_{}", tracked.entity_type);
            return evaluate_looking_at_hud(
                LookingAtTarget::Entity(LookingAtEntity {
                    hit,
                    entity_type_id: &type_id,
                    display_name: None,
                    health: None,
                    max_health: None,
                    armor: None,
                    owner: None,
                    tamed: None,
                    mod_namespace: None,
                }),
                None,
            );
        }
        let hit = block_hit?;
        let name = self.block_name_at(hit.block_pos);
        let break_progress = self
            .world
            .block_destructions
            .values()
            .find(|progress| progress.pos == hit.block_pos)
            .map(|progress| f32::from(progress.stage.min(10)) / 10.0);
        evaluate_looking_at_hud(
            LookingAtTarget::Block(LookingAtBlock {
                hit,
                block_id: &name,
                display_name: None,
                properties: &[],
                harvestable: None,
                preferred_tool: preferred_harvest_tool(&name),
                break_progress,
                crop_growth: None,
                container_fill: None,
                furnace_progress: None,
            }),
            None,
        )
    }

    /// Component-preserving hotbar snapshot parallel to the legacy
    /// string-only [`HudState::hotbar`]. Slots follow window-0 indices 36..45.
    pub fn live_hotbar_snapshot(&self) -> [Option<LiveHotbarStack>; 9] {
        std::array::from_fn(|index| {
            self.player_inventory
                .get(&(36 + index as i32))
                .and_then(live_stack_summary)
        })
    }

    /// Component-preserving offhand stack summary (window-0 slot 45).
    pub fn live_offhand_snapshot(&self) -> Option<LiveHotbarStack> {
        self.player_inventory.get(&45).and_then(live_stack_summary)
    }

    /// Typed boss-bar rows with title/fill plus color, division and flags.
    pub fn live_bossbar_snapshot(&self) -> Vec<LiveBossBarView> {
        self.boss_bars
            .values()
            .map(|bar| LiveBossBarView {
                title: bar.title.clone(),
                health: bar.health.clamp(0.0, 1.0),
                color: bar.color,
                divisions: bar.divisions,
                flags: bar.flags,
            })
            .collect()
    }

    /// The local player's active effect ids, in the session's own table
    /// order — `MobEffects` ids only, so a caller that needs to know *which*
    /// effects are live (the HUD's poisoned/withered heart pick) never
    /// allocates a row for each one.
    pub fn live_status_effect_ids(&self) -> impl Iterator<Item = i32> + '_ {
        self.player_entity_id
            .and_then(|eid| self.mob_effects.get(&eid))
            .into_iter()
            .flat_map(|effects| effects.keys().copied())
    }

    /// Allocation-free fingerprint of the local player's effect table: every
    /// `(id, amplifier, whole display second, flags)` row plus the player id,
    /// folded into one FNV-1a `u64`.
    ///
    /// It is the memo key for the HUD's formatted effect rows
    /// ([`Self::live_status_effect_snapshot`] allocates a `Vec` and one
    /// `String` per effect, and the localized row name adds two more), so a
    /// steady frame costs one table walk instead of the whole projection. The
    /// resolution is the whole second, not the tick: `MobEffectInstance`'s
    /// countdown text is whole seconds, so a half-second refill of the row
    /// would repaint the same glyphs.
    pub fn live_status_effect_fingerprint(&self) -> u64 {
        const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
        const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
        fn mix(hash: &mut u64, word: u32) {
            *hash ^= u64::from(word);
            *hash = hash.wrapping_mul(FNV_PRIME);
        }
        let mut hash = FNV_OFFSET_BASIS;
        let Some(eid) = self.player_entity_id else {
            return hash;
        };
        mix(&mut hash, eid as u32);
        for (id, effect) in self.mob_effects.get(&eid).into_iter().flatten() {
            mix(&mut hash, *id as u32);
            mix(&mut hash, effect.amplifier as u32);
            // `-1` is the protocol's infinite sentinel; every other duration
            // is whole display seconds (`remainingTicks / 20`).
            mix(
                &mut hash,
                if effect.duration < 0 {
                    u32::MAX
                } else {
                    effect.duration as u32 / 20
                },
            );
            mix(&mut hash, u32::from(effect.flags));
        }
        hash
    }

    /// Typed local-player status effects, preserving duration, amplifier,
    /// ambient/particle/icon flags, and beneficial classification.
    pub fn live_status_effect_snapshot(&self) -> Vec<LiveStatusEffectView> {
        let Some(eid) = self.player_entity_id else {
            return Vec::new();
        };
        self.mob_effects
            .get(&eid)
            .into_iter()
            .flat_map(|effects| effects.iter())
            .map(|(id, effect)| LiveStatusEffectView {
                effect_id: *id,
                name: status_effect_name(*id).to_string(),
                amplifier: effect.amplifier,
                duration_ticks: effect.duration,
                ambient: effect.flags & 0x01 != 0,
                show_particles: effect.flags & 0x02 != 0,
                show_icon: effect.flags & 0x04 != 0,
                beneficial: status_effect_beneficial(*id),
            })
            .collect()
    }

    /// Snapshot the server-driven HUD channels for `GpuApp::sync_live_hud`.
    pub fn hud_feed(&self) -> LiveHudFeed {
        LiveHudFeed {
            hotbar_stacks: self.live_hotbar_snapshot(),
            offhand_stack: self.live_offhand_snapshot(),
            bossbars: self.live_bossbar_snapshot(),
            status_effects: self.live_status_effect_snapshot(),
            scoreboard: self.scoreboard.clone(),
            title_revision: self.title_revision,
            title_times: self.title_times,
            title_text: self.title_text.clone(),
            subtitle_text: self.subtitle_text.clone(),
            looking_at_block: self.looking_at_block.clone(),
        }
    }

    /// Mirror `self.hud` into `hud` only when it changed since the last
    /// call — server packets and local edits bump `hud_revision`, idle
    /// frames hit the revision gate and cost one counter increment
    /// (`hud_sync_skips`) instead of a full `HudState` clone.
    /// Returns `true` when the clone ran.
    ///
    /// `game_mode` is a level fact, not panel content: the window rebuilds
    /// `ui.hud` from `HudState::default()` when it attaches a session or
    /// changes dimension, and the survival layout's vitals gate reads the
    /// copy. It is therefore re-asserted from the session — the authoritative
    /// `LiveSession::game_mode` — on every call, including the frames the
    /// revision gate skips, so a creative session can never keep painting
    /// survival hearts, food, armour or the XP bar after such a reset.
    pub fn sync_hud_to(&mut self, hud: &mut HudState) -> bool {
        if self.hud.game_mode != self.game_mode {
            self.hud.game_mode = self.game_mode;
            self.bump_hud_revision();
        }
        // The attack indicator is a *clock*, not panel content: it moves every
        // frame while the charge fills, so it is copied outside the revision
        // gate — the gate exists to skip the `HudState` clone, not to freeze an
        // animation. Without this the bar only moved on frames some other
        // packet happened to bump the revision, which is the "stuck cooldown"
        // half of the report.
        hud.attack_cooldown = self.hud.attack_cooldown;
        if self.hud_revision == self.last_synced_hud_revision {
            if hud.game_mode != self.game_mode {
                hud.game_mode = self.game_mode;
            }
            self.hud_sync_skips += 1;
            return false;
        }
        let hud_hidden = hud.hud_hidden;
        *hud = self.hud.clone();
        hud.hud_hidden = hud_hidden;
        self.last_synced_hud_revision = self.hud_revision;
        true
    }

    /// Live block-inspector telemetry for the kinetic/machine part at `pos`.
    /// Dynamic mod block-state ids resolve their real `namespace:block`
    /// through the `MRS1` registry, and their `display_name` comes from
    /// the loaded mod lang table (`ui_locale`, English fallback).
    pub fn block_inspector_telemetry_at(
        &mut self,
        pos: (i32, i32, i32),
    ) -> Option<BlockInspectorTelemetry> {
        let record = self.kinetic_telemetry.get(&pos)?.clone();
        let state = self.world.get_block_state(pos.0, pos.1, pos.2);
        let resolved = state.and_then(|state| {
            state_block_name(&self.world, self.mod_registry.as_ref(), state)
                .filter(|name| !name.is_empty())
                .map(|name| (state, name))
        });
        let (block_id, dynamic) = resolved
            .map(|(state, name)| {
                let dynamic = self.world.blocks.dynamic_light_fact(state).is_some();
                (name.to_owned(), dynamic)
            })
            .unwrap_or_else(|| ("megu:kinetic_part".to_owned(), false));
        let display_name = if dynamic {
            self.ensure_mod_translations();
            let overlay_key = format!("block.{}", block_id.replace(':', "."));
            self.auto_translation_overlay
                .as_ref()
                .and_then(|overlay| overlay.get(&overlay_key).cloned())
                .or_else(|| {
                    self.mod_translations
                        .as_ref()
                        .map(|table| table.translate_block(&block_id))
                })
                .filter(|name| !name.is_empty())
        } else {
            None
        };
        Some(BlockInspectorTelemetry {
            block_id,
            display_name,
            rpm: record.speed_rpm,
            stress_impact: 0.0,
            network_stress_used: record.stress_load,
            network_stress_capacity: record.stress_capacity,
            overstressed: record.overstressed,
            processing_item: None,
            processing_progress: None,
            fluid_mb: None,
            extra_metrics: Vec::new(),
        })
    }

    /// Record frame timing and advance visual transitions before HUD rendering.
    ///
    /// `frame_dt_sec` is the frame PERIOD (begin-to-begin wall time) — it
    /// drives animation clocks, the HUD fps ring and the compact-HUD sampler.
    /// `frame_work_sec` is the frame WORK (render-loop elapsed minus
    /// swapchain-acquire backpressure) and is the only honest input for the
    /// adaptive work budgets below: under vsync or an fps cap the period is
    /// pinned at the pacing interval no matter how cheap the frame was, so a
    /// period-fed P95 sits inside every controller's hold band forever and
    /// the budget PID's wound-up integral ratchets `budget_scale` to its
    /// floor — the chronic mesh-starvation behind visible "gaku-gaku".
    /// A non-positive/non-finite work sample skips the controller feeds
    /// (first frame, headless callers that only know the period).
    pub fn record_frame_and_refresh_compact_debug_hud(
        &mut self,
        frame_dt_sec: f32,
        frame_work_sec: f32,
        ui: &mut UiState,
    ) {
        self.sync_kinetic_live_parts(frame_dt_sec);
        let frame_us = f64::from(frame_dt_sec) * 1_000_000.0;
        let frame_ms = frame_us / 1_000.0;
        self.frame_timings.push_frame_ms(frame_ms);
        // P² streaming quantiles over the live frame-WORK stream: P95 prices
        // the budget PID and the window's upload edge, P99 is the
        // 1%-low telemetry — O(1) memory, no heap per sample.
        if frame_work_sec.is_finite() && frame_work_sec > 0.0 {
            let work_ms = f64::from(frame_work_sec) * 1_000.0;
            self.frame_p2_p95.observe(work_ms);
            self.frame_p2_p99.observe(work_ms);
            // Feed the adaptive kernel autotuner real frame-time feedback; the
            // controller discards out-of-range samples itself. The sample
            // credits the mode the poll actually dispatched under — during a
            // challenger probe that is the probed arm, not the incumbent.
            let frame_ns = (f64::from(frame_work_sec) * 1_000_000_000.0) as u64;
            let kernel_mode = self.executed_kernel_mode;
            self.kernel_autotuner.observe_sample(kernel_mode, frame_ns);
            self.autotuner_sample_count += 1;
            // The discounted-UCB bandit prices the drain profile this poll
            // actually ran — `select_arm` in `poll` picked it, this frame's
            // measured cost scores it.
            self.ducb.observe(self.ducb_arm_selected, frame_ns);
            self.ducb_sample_count += 1;
            // Anti-windup PID consumes the streaming P95 once the five-marker
            // bootstrap lands; `mesh_rebuild_budget` multiplies by the scale.
            if let Some(p95_ms) = self.frame_p2_p95.estimate() {
                self.budget_scale = self.pid_budget.update(p95_ms);
            }
        }
        if frame_dt_sec.is_finite() && frame_dt_sec > 0.0 {
            self.compact_debug_hud_sys_accum_ms += frame_dt_sec * 1_000.0;
        }
        self.chunk_fades.tick(frame_dt_sec);
        self.atmosphere_blender.advance(frame_dt_sec);
        self.refresh_subtitle_hud(frame_dt_sec, &mut ui.hud);
        self.refresh_looking_at();
        // The asset bundle compiles on the `megu-asset-bundle` worker: the
        // first visible frame arms it, every later frame takes one
        // non-blocking `try_recv`. World join therefore never pays the JAR
        // decode, atlas pack or block-model parse on the frame thread — the
        // finished bundle lands through the same
        // `asset_bundle_pending_upload` handoff the synchronous path used.
        self.request_asset_bundle();
        self.poll_asset_bundle();
        self.refresh_voxel_clouds();

        if ui.settings.qol.compact_debug_hud_preset() == CompactDebugHudPreset::Off {
            return;
        }

        // `/proc` + DRM sysfs reads are throttled to
        // `COMPACT_DEBUG_HUD_SYS_SAMPLE_INTERVAL_MS` of accumulated frame time; the
        // cached snapshot feeds every frame's telemetry below.
        if self.compact_debug_hud_host.is_none()
            || self.compact_debug_hud_sys_accum_ms
                >= COMPACT_DEBUG_HUD_SYS_SAMPLE_INTERVAL_MS as f32
        {
            self.compact_debug_hud_host = Some(sample_host_metrics(&mut self.metrics_probe));
            self.sys_sample_count += 1;
            self.compact_debug_hud_sys_accum_ms = 0.0;
        }
        let host = self
            .compact_debug_hud_host
            .as_ref()
            .expect("host metrics sampled above");
        let telemetry = CompactDebugHudData::from_telemetry(host, &self.frame_timings);
        let hud = &mut ui.hud.compact_debug_hud_data;
        hud.fps = telemetry.fps;
        hud.fps_one_percent_low = telemetry.fps_one_percent_low;
        hud.mspt = telemetry.mspt;
        hud.tps = telemetry.tps;
        hud.ram_used_mib = telemetry.ram_used_mib;
        hud.ram_total_mib = telemetry.ram_total_mib;
        hud.cpu_percent = telemetry.cpu_percent;
        hud.gpu_name = telemetry.gpu_name;
        hud.gpu_busy_percent = telemetry.gpu_busy_percent;
        hud.vram_used_mib = telemetry.vram_used_mib;
        hud.vram_total_mib = telemetry.vram_total_mib;
        hud.loaded_chunks = Some(self.world.loaded_chunks().min(u32::MAX as usize) as u32);
        hud.coords = self
            .pose
            .map(|pose| (pose.feet[0], pose.feet[1], pose.feet[2]));
    }

    /// Drain the mixer's spatial subtitle feed into the live HUD state.
    ///
    /// Vanilla `SubtitleOverlay.onPlaySound` asks the sound's own definition
    /// for a `subtitle` key and returns early when there is none — `uir.button.click`
    /// and most UI sounds are never subtitled. [`AudioRuntime::subtitle_key`]
    /// is that fact for this client: no key, no row. A row that *has* a key is
    /// translated through the live `assets/minecraft/lang/<lang>.json` table
    /// (vanilla `Component.translatable`), falling back to the raw key only
    /// when the loaded lang lacks it.
    ///
    /// Every admitted sound already arrives with the event label stamped by
    /// the mixer; `SubtitleHudState` dedups repeat plays of the same event
    /// onto one row. `self.hud` stays the canonical store — the window
    /// clones `live.hud` into `ui.hud` before this runs each frame — so the
    /// post-clone `hud` gets the updated snapshot mirrored back.
    pub(in crate::live_session) fn refresh_subtitle_hud(
        &mut self,
        frame_dt_sec: f32,
        hud: &mut HudState,
    ) {
        self.hud.subtitle_hud.tick(frame_dt_sec);
        let mut pushed = false;
        for cue in self.drain_subtitle_cues() {
            let event = if cue.label.is_empty() {
                "sound.event".to_owned()
            } else {
                cue.label
            };
            let Some(key) = self.audio.subtitle_key(&event) else {
                continue;
            };
            let label = self.subtitle_text(&key);
            let arrow = match cue.direction {
                SubtitleDirection::Left => SubtitleArrow::Left,
                SubtitleDirection::Center => SubtitleArrow::Center,
                SubtitleDirection::Right => SubtitleArrow::Right,
                SubtitleDirection::Behind => SubtitleArrow::Behind,
            };
            self.hud
                .subtitle_hud
                .push(key, label, arrow, DEFAULT_TTL_SECS);
            pushed = true;
        }
        if pushed {
            self.hud_revision += 1;
        }
        // Keep the legacy row mirror fed for embedders/tests that still read
        // `HudState::subtitles`; layout suppresses those rows whenever the
        // richer spatial panel is populated, so this never double-draws.
        self.hud.subtitles = self
            .hud
            .subtitle_hud
            .entries()
            .iter()
            .map(|entry| HudSubtitle {
                label: entry.label.clone(),
                direction: match entry.arrow {
                    SubtitleArrow::Left => megu_ui::state::SubtitleDirection::Left,
                    SubtitleArrow::Center => megu_ui::state::SubtitleDirection::Center,
                    SubtitleArrow::Right => megu_ui::state::SubtitleDirection::Right,
                    SubtitleArrow::Behind => megu_ui::state::SubtitleDirection::Behind,
                },
            })
            .collect();
        hud.subtitle_hud = self.hud.subtitle_hud.clone();
        hud.subtitles = self.hud.subtitles.clone();
    }

    /// Compute the protocol look-at orientation and arm the smooth camera
    /// turn consumed by `window.rs` once per frame.
    pub(in crate::live_session) fn apply_player_look_at(
        &mut self,
        anchor: i32,
        mut target: [f64; 3],
        entity: Option<(i32, i32)>,
    ) {
        let Some(pose) = self.pose else {
            return;
        };
        if let Some((entity_id, entity_anchor)) = entity {
            let Some(tracked) = self.world.entities.get(&entity_id) else {
                return;
            };
            let mut base = tracked.pos;
            if entity_anchor == 1 {
                base[1] += f64::from(self.world.entity_eye_height(entity_id).unwrap_or(1.62));
            }
            // Entity-target packets resolve against the entity's current
            // feet/eye position client-side; the serialized XYZ is the
            // sender-time position, not an offset to add onto it.
            target = base;
        }
        let eye_y = if anchor == 1 {
            pose.feet[1] + f64::from(self.local_eye_height())
        } else {
            pose.feet[1]
        };
        let dx = target[0] - pose.feet[0];
        let dy = target[1] - eye_y;
        let dz = target[2] - pose.feet[2];
        let horizontal = (dx * dx + dz * dz).sqrt();
        if horizontal < 1.0e-9 && dy.abs() < 1.0e-9 {
            return;
        }
        let yaw = (-dx).atan2(dz).to_degrees() as f32;
        let pitch = (-dy).atan2(horizontal).to_degrees() as f32;
        if yaw.is_finite() && pitch.is_finite() {
            self.player_look_at_target = Some((yaw.rem_euclid(360.0), pitch.clamp(-90.0, 90.0)));
        }
    }

    /// Advance the server-directed look-at turn from the current camera
    /// orientation. Returns the replacement `(pose yaw, pitch)` while active.
    pub fn poll_player_look_at(
        &mut self,
        current_yaw: f32,
        current_pitch: f32,
        dt_secs: f32,
    ) -> Option<(f32, f32)> {
        let (target_yaw, target_pitch) = self.player_look_at_target?;
        let dt = if dt_secs.is_finite() {
            dt_secs.clamp(0.0, 0.25)
        } else {
            0.0
        };
        let alpha = (dt * 8.0).clamp(0.0, 1.0);
        let yaw_delta = (target_yaw - current_yaw + 540.0).rem_euclid(360.0) - 180.0;
        let pitch_delta = target_pitch - current_pitch;
        if yaw_delta.abs() < 0.05 && pitch_delta.abs() < 0.05 {
            self.player_look_at_target = None;
            return Some((target_yaw, target_pitch));
        }
        let next_yaw = (current_yaw + yaw_delta * alpha).rem_euclid(360.0);
        let next_pitch = (current_pitch + pitch_delta * alpha).clamp(-90.0, 90.0);
        Some((next_yaw, next_pitch))
    }

    /// Real protocol-statistic summary for the Statistics action. Protocol
    /// ids are retained verbatim because `registries.json` does not carry a
    /// runtime statistic-name table for every server revision.
    pub fn statistics_summary(&self) -> String {
        if self.world.statistics.is_empty() {
            return "Statistics: no server statistics received yet".to_owned();
        }
        const CATEGORIES: [&str; 9] = [
            "mined",
            "crafted",
            "used",
            "broken",
            "picked up",
            "dropped",
            "killed",
            "killed by",
            "custom",
        ];
        let mut per_category = [0usize; 9];
        let mut other = 0usize;
        let mut top: ((i32, i32), i32) = ((0, 0), 0);
        for (&key, &value) in &self.world.statistics {
            if usize::try_from(key.0).is_ok_and(|idx| idx < per_category.len()) {
                per_category[key.0 as usize] += 1;
            } else {
                other += 1;
            }
            if value.abs() > top.1.abs() {
                top = (key, value);
            }
        }
        let mut parts: Vec<String> = CATEGORIES
            .iter()
            .zip(per_category)
            .filter(|(_, count)| *count > 0)
            .map(|(name, count)| format!("{name} {count}"))
            .collect();
        if other > 0 {
            parts.push(format!("other {other}"));
        }
        format!(
            "Statistics: {} entries ({}); largest {}#{}={}",
            self.world.statistics.len(),
            parts.join(", "),
            top.0 .0,
            top.0 .1,
            top.1
        )
    }

    pub(in crate::live_session) fn bump_hud_revision(&mut self) {
        self.hud_revision += 1;
    }

    pub(in crate::live_session) fn bump_title_revisions(&mut self) {
        self.title_revision += 1;
        self.bump_hud_revision();
    }

    /// Vanilla titles the mount screen with the entity's display name:
    /// its custom name when set, else the entity-type name ("Horse",
    /// "Donkey", "Llama", ...). `None` lets the schema fallback render.
    pub(in crate::live_session) fn mount_screen_title(&self, entity_id: i32) -> Option<String> {
        let entity = self.world.entities.get(&entity_id)?;
        if let Some(name) = self
            .entity_metadata
            .get(&entity_id)
            .and_then(|meta| meta.custom_name.as_deref())
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            return Some(name.to_owned());
        }
        let registry = megu_proto::ProtocolTable::v767_builtin();
        let name = registry.registry_name(
            "minecraft:entity_type",
            u32::try_from(entity.entity_type).ok()?,
        )?;
        let short = name.strip_prefix("minecraft:").unwrap_or(name);
        let mut title = short.replace('_', " ");
        if let Some(first) = title.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        (!title.is_empty()).then_some(title)
    }

    pub(in crate::live_session) fn sync_hud_status_effects(&mut self) {
        self.hud.status_effects = self
            .live_status_effect_snapshot()
            .into_iter()
            .filter(|effect| effect.visible_in_hud())
            .map(|effect| effect.as_hud_state())
            .collect();
        self.hud_revision = self.hud_revision.wrapping_add(1);
    }

    /// The local player's `MobEffects.CONFUSION` instance, if any. Effect id
    /// `8` is the protocol 767 `minecraft:nausea` registry entry.
    pub(in crate::live_session) fn confusion_effect(&self) -> Option<&LiveMobEffect> {
        const CONFUSION_EFFECT_ID: i32 = 8;
        self.player_entity_id
            .and_then(|id| self.mob_effects.get(&id))
            .and_then(|effects| effects.get(&CONFUSION_EFFECT_ID))
    }

    /// Per-tick inputs for [`megu_ui::screen_effects::ScreenEffectsState`]:
    /// the portal transition flag, the confusion effect, and the darkness
    /// target from the eye block's light.
    pub(in crate::live_session) fn screen_effect_input(
        &self,
    ) -> megu_ui::screen_effects::ScreenEffectInput {
        let confusion = self.confusion_effect();
        let pose = self.pose;
        let (block_light, sky_light) = pose.map_or((0, 15), |pose| {
            self.sample_block_and_sky_light(
                pose.feet[0] as f32,
                (pose.feet[1] + 1.62) as f32,
                pose.feet[2] as f32,
            )
        });
        // `Level.getRawBrightness` is `max(blockLight, skyLight - skyDarken)`
        // over the integer `Level.skyDarken` (`0..=11`); this session tracks
        // the `0..=1` brightness twin, so invert it back onto the `11` steps.
        let sky_darken = crate::lightmap::vanilla_sky_darken(
            self.world_time_ticks(),
            self.world.rain_level,
            self.world.thunder_level,
        );
        let sky_darken_level = ((1.0 - sky_darken).clamp(0.0, 1.0) * 11.0).round() as u8;
        let raw_light = block_light.max(sky_light.saturating_sub(sky_darken_level));
        let brightness = crate::lightmap::get_brightness(
            crate::lightmap::dimension_ambient_light(self.dimension_kind()),
            raw_light,
        );
        megu_ui::screen_effects::ScreenEffectInput {
            in_nether_portal: pose.is_some_and(|pose| {
                self.block_is_named(
                    [
                        pose.feet[0].floor() as i32,
                        pose.feet[1].floor() as i32,
                        pose.feet[2].floor() as i32,
                    ],
                    "minecraft:nether_portal",
                )
            }),
            has_confusion: confusion.is_some(),
            confusion_duration_ticks: confusion.map_or(0, |effect| effect.duration),
            vignette_target: megu_ui::screen_effects::vignette_target_from_brightness(brightness),
        }
    }

    /// This frame's vanilla screen-overlay values, from real gameplay state.
    ///
    /// `first_person` and `scoping` are camera facts the window owns
    /// (`Options.getCameraType()` and `LocalPlayer.isScoping()`), so they are
    /// passed in rather than mirrored here.
    pub fn gameplay_screen_overlay(
        &self,
        first_person: bool,
        scoping: bool,
    ) -> GameplayScreenOverlay {
        let overlay = self.hud.screen_overlay;
        GameplayScreenOverlay {
            // Raw session value: the renderer applies the
            // `VisualStylePreset` gate (`gameplay_overlay_for_style`) so the
            // invented red border is `Vanilla`-invisible without this producer
            // having to know the preset.
            hurt_alpha: overlay.hurt_alpha,
            fire_alpha: overlay.fire_alpha,
            underwater_alpha: overlay.underwater_alpha,
            portal_alpha: overlay.portal_alpha,
            freezing_alpha: overlay.freezing_alpha,
            // The blur needs the first-person camera and loses to a spyglass
            // scope in the same branch, so the shared vanilla gate runs here
            // with the window's camera facts.
            pumpkin_alpha: megu_ui::screen_effects::pumpkin_blur_alpha(
                overlay.pumpkin_blur.then_some("minecraft:carved_pumpkin"),
                first_person,
                scoping,
            ),
            vignette_alpha: overlay.vignette_alpha,
            confusion_alpha: megu_ui::screen_effects::confusion_overlay_alpha(
                self.screen_effects.spinning_effect_intensity(),
                self.confusion_effect().is_some(),
                megu_ui::screen_effects::SCREEN_EFFECT_SCALE_DEFAULT,
            ),
            time_secs: self.ambient_bgm_clock,
        }
    }

    /// This frame's `HudScreenOverlay` from the session's real state. Every
    /// field has a production writer; the one vanilla channel that still has
    /// no live source is pinned to its documented zero rather than faked: the
    /// portal alpha curve needs `PortalProcessor` (absent — audit OVL-2, so
    /// the portal channel is driven off the sampled portal block instead).
    pub(in crate::live_session) fn hud_screen_overlay(&self) -> megu_ui::state::HudScreenOverlay {
        let flags = self
            .player_entity_id
            .and_then(|id| self.entity_metadata.get(&id))
            .and_then(|meta| meta.flags)
            .unwrap_or(0);
        let confusion = self.confusion_effect();
        let spinning = self.screen_effects.spinning_effect_intensity();
        // Container slot 5 is `PlayerInventory`'s helmet (`InventoryMenu`
        // layout: 5..9 armour, head first).
        let head_item = self
            .player_inventory
            .get(&5)
            .filter(|stack| stack.item_id > 0 && stack.count > 0)
            .map(|stack| crate::recipe_ingest::item_name_for_id(stack.item_id as u32));
        let helmet = head_item.as_deref();
        megu_ui::state::HudScreenOverlay {
            // The 10-tick `hurt_animation` window, decaying at `1.8/s`. Two
            // consumers read it: `Gui.renderHearts`' damage blink (vanilla)
            // and, only in `GameplayScreenOverlay`, the invented red border
            // the renderer gates out of `VisualStylePreset::Vanilla` (vanilla
            // has no damage tint). The gate lives at the renderer's overlay
            // seam on purpose — zeroing it here would also stop the vanilla
            // heart blink.
            hurt_alpha: self.hurt_flash_alpha,
            fire_alpha: if flags & 0x01 != 0 { 0.75 } else { 0.0 },
            // `ScreenEffectRenderer.renderScreenEffect` gates the water
            // overlay on the *player eye* (`isEyeInFluid(WATER)`), not the
            // camera, so this stays the physics-state flag.
            underwater_alpha: if self.physics_state.eye_in_water {
                1.0
            } else {
                0.0
            },
            portal_alpha: megu_ui::screen_effects::portal_overlay_alpha(
                spinning,
                confusion.is_some(),
            ),
            // `Gui.renderCameraOverlays` draws the powder-snow outline at
            // `player.getPercentFrozen()` (`Mth.clamp(ticksFrozen, 0, 140) /
            // 140`); `megu_ui::screen_effects` owns that curve, so this only
            // carries the live counter.
            freezing_alpha: megu_ui::screen_effects::powder_snow_outline_alpha(self.ticks_frozen),
            // Helmet state only: the first-person/scoping gate is vanilla's,
            // and the window applies it through
            // `megu_ui::state::pumpkin_blur_alpha`.
            pumpkin_blur: helmet == Some("minecraft:carved_pumpkin"),
            vignette_alpha: self.screen_effects.vignette_brightness(),
            confusion_alpha: megu_ui::screen_effects::confusion_overlay_alpha(
                spinning,
                confusion.is_some(),
                megu_ui::screen_effects::SCREEN_EFFECT_SCALE_DEFAULT,
            ),
        }
    }
}
