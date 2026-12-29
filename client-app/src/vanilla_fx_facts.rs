// SPDX-License-Identifier: LGPL-3.0-or-later
//! Provenance-checked reader for `assets/vanilla_fx_facts_1211.json`.
//!
//! Vanilla owners:
//! * `EntityEvent` + `ClientPacketListener.handleEntityEvent` + every
//!   `net/minecraft/**/handleEntityEvent(byte)`.
//! * `LevelEvent` + `LevelRenderer.globalLevelEvent`/`levelEvent` and its
//!   delegates (`ComposterBlock`, `BrushableBlock`, `PointedDripstoneBlock`,
//!   `TrialSpawner`, `VaultBlockEntity`, `BoneMealItem`).
//! * `ParticleEngine` + `BlockMarker` + `TerrainParticle` +
//!   `BreakingItemParticle` for special block/item particle sprite bindings.
//!
//! Megu owner: this module is the single runtime loader for those facts. No
//! production table duplicates per-event sounds, particles, or sprite paths.

use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

use megu_core::json::{parse_json_with_limits, JsonLimits, JsonValue};

/// Artifact file name inside the host's `assets/` directory.
pub const ARTIFACT: &str = "vanilla_fx_facts_1211.json";
const ARTIFACT_RELATIVE: &str = "assets/vanilla_fx_facts_1211.json";
const FORMAT: u64 = 1;
const MINECRAFT: &str = "1.21.1";
const GENERATED_BY: &str = "tools/vanilla_fx_facts.py";
const MAX_BYTES: usize = 4 * 1024 * 1024;

/// One Vanilla 1.21.1 `EntityEvent` (S2C `0x1F`) FX descriptor.
#[derive(Clone, Debug, PartialEq)]
pub struct EntityEventFx {
    pub id: i8,
    pub name: String,
    pub sound: Option<String>,
    pub particle: Option<String>,
    pub particle_count: u16,
    pub spread: f32,
    pub anim_kind: String,
    pub overlay: String,
}

/// One Vanilla 1.21.1 `LevelEvent` (S2C `0x28`) FX descriptor.
#[derive(Clone, Debug, PartialEq)]
pub struct LevelEventFx {
    pub id: i32,
    pub name: String,
    pub sound: Option<String>,
    pub alt_sound: Option<String>,
    pub volume: f32,
    pub pitch: f32,
    pub particle: Option<String>,
    pub particle_count: u16,
    pub spread: f32,
    pub color_from_data: bool,
    pub direction_from_data: bool,
}

/// One special block/item particle sprite descriptor from `ParticleEngine`.
#[derive(Clone, Debug, PartialEq)]
pub struct SpecialParticleSprite {
    pub name: String,
    pub sheet: String,
    pub texture: Option<String>,
    pub dynamic_kind: String,
}

/// Loaded, provenance-verified contents of `assets/vanilla_fx_facts_1211.json`.
#[derive(Debug)]
pub struct VanillaFxFacts {
    entity_events: HashMap<i8, EntityEventFx>,
    level_events: HashMap<i32, LevelEventFx>,
    special_particle_sprites: HashMap<String, SpecialParticleSprite>,
}

impl VanillaFxFacts {
    /// Parse and validate one artifact file.
    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
        if bytes.len() > MAX_BYTES {
            return Err(format!(
                "{}: artifact exceeds {MAX_BYTES} bytes",
                path.display()
            ));
        }
        let text =
            std::str::from_utf8(&bytes).map_err(|error| format!("{}: {error}", path.display()))?;
        let doc = parse_json_with_limits(text, JsonLimits::default(), true)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        Self::from_json(&doc).map_err(|error| format!("{}: {error}", path.display()))
    }

    fn from_json(doc: &JsonValue) -> Result<Self, String> {
        if doc.get("format").and_then(JsonValue::as_u64) != Some(FORMAT) {
            return Err("unsupported format".to_owned());
        }
        if doc.get_str("minecraft") != Some(MINECRAFT) {
            return Err("artifact is not for minecraft 1.21.1".to_owned());
        }
        if let Some(generated_by) = doc.get_str("generated_by") {
            if generated_by != GENERATED_BY {
                return Err(format!("unexpected generated_by {generated_by:?}"));
            }
        }
        let derivation = doc
            .get("derivation")
            .ok_or("derivation metadata is missing")?;
        for key in ["entity_events", "level_events", "special_particle_sprites"] {
            if derivation.get_str(key).is_none() {
                return Err(format!("derivation.{key} is missing"));
            }
        }

        let ee_rows = doc
            .get("entity_events")
            .and_then(JsonValue::as_array)
            .ok_or("entity_events is not an array")?;
        let mut entity_events = HashMap::with_capacity(ee_rows.len());
        for row in ee_rows {
            let fx = parse_entity_event(row)?;
            entity_events.insert(fx.id, fx);
        }

        let le_rows = doc
            .get("level_events")
            .and_then(JsonValue::as_array)
            .ok_or("level_events is not an array")?;
        let mut level_events = HashMap::with_capacity(le_rows.len());
        for row in le_rows {
            let fx = parse_level_event(row)?;
            level_events.insert(fx.id, fx);
        }

        let sps_entries = doc
            .get("special_particle_sprites")
            .and_then(JsonValue::as_object)
            .ok_or("special_particle_sprites is not an object")?;
        let mut special_particle_sprites = HashMap::with_capacity(sps_entries.len());
        for (name, row) in sps_entries {
            let sprite = parse_special_particle_sprite(name, row)?;
            special_particle_sprites.insert(name.clone(), sprite);
        }

        if let Some(counts) = doc.get("counts") {
            if counts.get("entity_events").and_then(JsonValue::as_u64)
                != Some(entity_events.len() as u64)
            {
                return Err("counts.entity_events mismatch".to_owned());
            }
            if counts.get("level_events").and_then(JsonValue::as_u64)
                != Some(level_events.len() as u64)
            {
                return Err("counts.level_events mismatch".to_owned());
            }
            if counts
                .get("special_particle_sprites")
                .and_then(JsonValue::as_u64)
                != Some(special_particle_sprites.len() as u64)
            {
                return Err("counts.special_particle_sprites mismatch".to_owned());
            }
        }

        Ok(Self {
            entity_events,
            level_events,
            special_particle_sprites,
        })
    }

    pub fn entity_event(&self, status: i8) -> Option<&EntityEventFx> {
        self.entity_events.get(&status)
    }

    pub fn level_event(&self, id: i32) -> Option<&LevelEventFx> {
        self.level_events.get(&id)
    }

    pub fn special_particle_sprite(&self, name: &str) -> Option<&SpecialParticleSprite> {
        let bare = name.strip_prefix("minecraft:").unwrap_or(name);
        self.special_particle_sprites.get(bare)
    }

    pub fn is_terrain_sheet_particle(&self, name: &str) -> bool {
        self.special_particle_sprite(name)
            .is_some_and(|sprite| sprite.sheet == "blocks")
    }

    pub fn entity_event_count(&self) -> usize {
        self.entity_events.len()
    }

    pub fn level_event_count(&self) -> usize {
        self.level_events.len()
    }

    pub fn special_particle_sprite_count(&self) -> usize {
        self.special_particle_sprites.len()
    }
}

fn opt_str(row: &JsonValue, key: &str) -> Option<String> {
    row.get_str(key).map(str::to_owned)
}

fn opt_f32(row: &JsonValue, key: &str, default: f32) -> f32 {
    row.get(key)
        .and_then(JsonValue::as_f64)
        .map(|value| value as f32)
        .filter(|value| value.is_finite())
        .unwrap_or(default)
}

fn parse_entity_event(row: &JsonValue) -> Result<EntityEventFx, String> {
    let raw_id = row
        .get("id")
        .and_then(JsonValue::as_i64)
        .ok_or("entity_event row missing integer id")?;
    let id = i8::try_from(raw_id).map_err(|_| format!("entity_event id out of range: {raw_id}"))?;
    let name = row
        .get_str("name")
        .ok_or("entity_event row missing name")?
        .to_owned();
    let count_raw = row
        .get("particle_count")
        .and_then(JsonValue::as_u64)
        .unwrap_or(0);
    let particle_count = u16::try_from(count_raw)
        .map_err(|_| format!("entity_event {id} particle_count overflow: {count_raw}"))?;
    Ok(EntityEventFx {
        id,
        name,
        sound: opt_str(row, "sound"),
        particle: opt_str(row, "particle"),
        particle_count,
        spread: opt_f32(row, "spread", 0.0),
        anim_kind: row.get_str("anim_kind").unwrap_or("none").to_owned(),
        overlay: row.get_str("overlay").unwrap_or("none").to_owned(),
    })
}

fn parse_level_event(row: &JsonValue) -> Result<LevelEventFx, String> {
    let raw_id = row
        .get("id")
        .and_then(JsonValue::as_i64)
        .ok_or("level_event row missing integer id")?;
    let id = i32::try_from(raw_id).map_err(|_| format!("level_event id out of range: {raw_id}"))?;
    let name = row
        .get_str("name")
        .ok_or("level_event row missing name")?
        .to_owned();
    let count_raw = row
        .get("particle_count")
        .and_then(JsonValue::as_u64)
        .unwrap_or(0);
    let particle_count = u16::try_from(count_raw)
        .map_err(|_| format!("level_event {id} particle_count overflow: {count_raw}"))?;
    Ok(LevelEventFx {
        id,
        name,
        sound: opt_str(row, "sound"),
        alt_sound: opt_str(row, "alt_sound"),
        volume: opt_f32(row, "volume", 1.0),
        pitch: opt_f32(row, "pitch", 1.0),
        particle: opt_str(row, "particle"),
        particle_count,
        spread: opt_f32(row, "spread", 0.0),
        color_from_data: row.get_bool("color_from_data", false),
        direction_from_data: row.get_bool("direction_from_data", false),
    })
}

fn parse_special_particle_sprite(
    name: &str,
    row: &JsonValue,
) -> Result<SpecialParticleSprite, String> {
    let sheet = row
        .get_str("sheet")
        .ok_or_else(|| format!("special_particle_sprites.{name} missing sheet"))?
        .to_owned();
    let dynamic_kind = row.get_str("source").unwrap_or("none").to_owned();
    Ok(SpecialParticleSprite {
        name: name.to_owned(),
        sheet,
        texture: opt_str(row, "texture"),
        dynamic_kind,
    })
}

/// Per-entity client animation timers driven by `EntityEvent` `anim_kind`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EntityFxAnim {
    pub death_ticks: u16,
    pub attack_anim_ticks: u8,
    pub wobble_ticks: u8,
    pub offer_flower_ticks: u16,
    pub warden_shiver_ticks: u8,
    pub sonic_charge_ticks: u8,
    pub eat_grass_ticks: u8,
    pub honey_slide_ticks: u8,
    pub ravager_stunned_ticks: u8,
    pub squid_sync_ticks: u8,
    pub silverfish_merge_ticks: u8,
}

impl EntityFxAnim {
    /// Start the timer corresponding to `EntityEventFx::anim_kind`.
    pub fn apply_anim_kind(&mut self, anim_kind: &str) {
        match anim_kind {
            "death" => self.death_ticks = 20,
            "attack" => self.attack_anim_ticks = 10,
            "armorstand_wobble" => self.wobble_ticks = 5,
            "offer_flower" => self.offer_flower_ticks = 400,
            "stop_offer_flower" => self.offer_flower_ticks = 0,
            "warden_shiver" => self.warden_shiver_ticks = 10,
            "sonic_charge" => self.sonic_charge_ticks = 40,
            "eat_grass" => self.eat_grass_ticks = 40,
            "honey_slide" => self.honey_slide_ticks = 5,
            "ravager_stunned" => self.ravager_stunned_ticks = 40,
            "squid_sync" => self.squid_sync_ticks = 10,
            "silverfish_merge" => self.silverfish_merge_ticks = 10,
            _ => {}
        }
    }

    /// Advance all timers by one 20 Hz game tick; returns `true` if any remain active.
    pub fn tick(&mut self) -> bool {
        self.death_ticks = self.death_ticks.saturating_sub(1);
        self.attack_anim_ticks = self.attack_anim_ticks.saturating_sub(1);
        self.wobble_ticks = self.wobble_ticks.saturating_sub(1);
        self.offer_flower_ticks = self.offer_flower_ticks.saturating_sub(1);
        self.warden_shiver_ticks = self.warden_shiver_ticks.saturating_sub(1);
        self.sonic_charge_ticks = self.sonic_charge_ticks.saturating_sub(1);
        self.eat_grass_ticks = self.eat_grass_ticks.saturating_sub(1);
        self.honey_slide_ticks = self.honey_slide_ticks.saturating_sub(1);
        self.ravager_stunned_ticks = self.ravager_stunned_ticks.saturating_sub(1);
        self.squid_sync_ticks = self.squid_sync_ticks.saturating_sub(1);
        self.silverfish_merge_ticks = self.silverfish_merge_ticks.saturating_sub(1);
        self.death_ticks > 0
            || self.attack_anim_ticks > 0
            || self.wobble_ticks > 0
            || self.offer_flower_ticks > 0
            || self.warden_shiver_ticks > 0
            || self.sonic_charge_ticks > 0
            || self.eat_grass_ticks > 0
            || self.honey_slide_ticks > 0
            || self.ravager_stunned_ticks > 0
            || self.squid_sync_ticks > 0
            || self.silverfish_merge_ticks > 0
    }
}

enum Slot {
    Loaded(&'static VanillaFxFacts),
    Missing(String),
}

static ACTIVE: OnceLock<Slot> = OnceLock::new();

/// Process-wide Vanilla 1.21.1 FX facts loaded from `assets/vanilla_fx_facts_1211.json`.
pub fn vanilla_fx_facts() -> Option<&'static VanillaFxFacts> {
    match install() {
        Slot::Loaded(facts) => Some(facts),
        Slot::Missing(_) => None,
    }
}

/// Diagnostic reason when the process-wide FX facts artifact is missing or invalid.
pub fn missing_reason() -> Option<&'static str> {
    match install() {
        Slot::Loaded(_) => None,
        Slot::Missing(reason) => Some(reason.as_str()),
    }
}

fn install() -> &'static Slot {
    ACTIVE.get_or_init(|| {
        let Some(path) = crate::world::world_asset_file(ARTIFACT) else {
            let reason = format!("{ARTIFACT_RELATIVE} not found");
            eprintln!("megu-client: vanilla fx facts: {reason}");
            return Slot::Missing(reason);
        };
        match VanillaFxFacts::load(&path) {
            Ok(facts) => Slot::Loaded(Box::leak(Box::new(facts))),
            Err(error) => {
                let reason = format!("{}: {error}", path.display());
                eprintln!("megu-client: vanilla fx facts: {reason}");
                Slot::Missing(reason)
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn artifact_facts() -> Option<VanillaFxFacts> {
        let path = crate::world::world_asset_file(ARTIFACT)?;
        VanillaFxFacts::load(&path).ok()
    }

    #[test]
    fn loads_full_vanilla_fx_facts_artifact() {
        let Some(facts) = artifact_facts() else {
            return;
        };
        assert_eq!(facts.entity_event_count(), 58);
        assert_eq!(facts.level_event_count(), 82);
        assert_eq!(facts.special_particle_sprite_count(), 6);

        let totem = facts.entity_event(35);
        assert!(totem.is_some());
        if let Some(totem) = totem {
            assert_eq!(totem.name, "TALISMAN_ACTIVATE");
            assert_eq!(totem.overlay, "totem_activate");
            assert_eq!(totem.sound.as_deref(), Some("item.totem.use"));
            assert_eq!(totem.particle.as_deref(), Some("totem_of_undying"));
            assert_eq!(totem.particle_count, 30);
        }

        let potion = facts.level_event(2002);
        assert!(potion.is_some());
        if let Some(potion) = potion {
            assert!(potion.color_from_data);
            assert_eq!(potion.sound.as_deref(), Some("entity.splash_potion.break"));
            assert_eq!(potion.particle.as_deref(), Some("effect"));
        }

        let shriek = facts.level_event(3007);
        assert!(shriek.is_some());
        if let Some(shriek) = shriek {
            assert_eq!(shriek.sound.as_deref(), Some("block.sculk_shrieker.shriek"));
            assert_eq!(shriek.particle.as_deref(), Some("shriek"));
        }

        let bm = facts.special_particle_sprite("block_marker");
        assert!(bm.is_some());
        if let Some(bm) = bm {
            assert_eq!(bm.sheet, "blocks");
            assert_eq!(bm.dynamic_kind, "block_state_particle_icon");
        }

        let slime = facts.special_particle_sprite("item_slime");
        assert!(slime.is_some());
        if let Some(slime) = slime {
            assert_eq!(slime.sheet, "blocks");
            assert_eq!(slime.texture.as_deref(), Some("item/slime_ball"));
        }
    }

    #[test]
    fn rejects_bad_provenance_format_and_minecraft_version() {
        let bad_format = r#"{"format": 2, "minecraft": "1.21.1"}"#;
        let doc = parse_json_with_limits(bad_format, JsonLimits::default(), true);
        assert!(doc.is_ok());
        if let Ok(doc) = doc {
            assert!(VanillaFxFacts::from_json(&doc).is_err());
        }

        let bad_mc = r#"{"format": 1, "minecraft": "1.20.4"}"#;
        let doc = parse_json_with_limits(bad_mc, JsonLimits::default(), true);
        assert!(doc.is_ok());
        if let Ok(doc) = doc {
            assert!(VanillaFxFacts::from_json(&doc).is_err());
        }
    }
}
