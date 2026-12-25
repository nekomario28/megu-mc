// SPDX-License-Identifier: LGPL-3.0-or-later

/// The season payload channel requested by the server bridge's wire contract.
#[cfg(feature = "mod-suite")]
pub const LIVE_MOD_SEASON_CHANNEL: &str = "megu:season";

// ---------------------------------------------------------------------------
// Season env signal → `block_overlay` weather/sunlight rule
// ---------------------------------------------------------------------------

/// The seasonal weather/snow-melt rules a season or snow mod armed through
/// the bridge.
///
/// `None` is the vanilla identity: [`live_mod_current_season_signal`] answers
/// [`SeasonSignal::vanilla_default`] and `block_overlay`'s weather/sunlight
/// pass stays disarmed, so vanilla snow melts by its own rules alone. A
/// mod-armed `Some` carries the melt cutoff it asked for plus the seasonal
/// offset the pass is currently armed with, so a calendar move re-arms in
/// place without the mod repeating its declaration.
#[cfg(feature = "mod-suite")]
#[derive(Clone, Copy, Debug, PartialEq)]
struct LiveModSeasonalWeather {
    /// `base_temp + season_temp_offset > melt_temp_threshold` is the melt
    /// cutoff the mod declared for its overlay layers.
    melt_temp_threshold: f32,
    /// The seasonal temperature offset the overlay pass is armed with right
    /// now — the `SeasonSignal::temp_offset` of the season it was armed in.
    armed_temp_offset: f32,
}

#[cfg(feature = "mod-suite")]
fn live_mod_seasonal_weather() -> &'static Mutex<Option<LiveModSeasonalWeather>> {
    static RULES: OnceLock<Mutex<Option<LiveModSeasonalWeather>>> = OnceLock::new();
    RULES.get_or_init(|| Mutex::new(None))
}

/// `true` while a season or snow mod has armed the seasonal weather lane.
#[cfg(feature = "mod-suite")]
fn live_mod_seasonal_weather_armed() -> bool {
    live_mod_seasonal_weather()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some()
}

/// The calendar → environment signal mapping, without the arm check.
///
/// A caller may hand a negative tick (a world whose clock has not been set
/// yet) — that clamps to the `EarlySpring` origin instead of wrapping the
/// calendar backwards through `u64` conversion.
#[cfg(feature = "mod-suite")]
fn live_mod_season_signal_at(world_ticks: i64) -> SeasonSignal {
    let ticks = u64::try_from(world_ticks).unwrap_or(0);
    SeasonSignal::from_season_state(&SeasonState::from_world_ticks(
        ticks,
        &SeasonCalendarConfig::default(),
    ))
}

/// The season → environment signal every render, audio and overlay consumer
/// reads: season phase, temperature offset, foliage/grass tints, snow-line
/// shift, particle rates and snow acoustic absorption in one `Copy` struct.
///
/// While no season mod has armed the lane this is exactly
/// [`SeasonSignal::vanilla_default`] — the identity, not a derived zero — so a
/// consumer's vanilla path stays bit-identical. `world_ticks` is the live
/// server tick clock (`TICK_IDX`); the calendar is
/// [`SeasonCalendarConfig::default`], the same one the `SSN1` season stream
/// encodes.
#[cfg(feature = "mod-suite")]
pub fn live_mod_current_season_signal(world_ticks: i64) -> SeasonSignal {
    if !live_mod_seasonal_weather_armed() {
        return SeasonSignal::vanilla_default();
    }
    let signal = live_mod_season_signal_at(world_ticks);
    if signal.is_finite() {
        signal
    } else {
        SeasonSignal::vanilla_default()
    }
}

/// Arm the seasonal weather/snow-melt lane: `melt_temp_threshold` is the
/// `base_temp + season_temp_offset > threshold` cutoff the mod's overlay
/// layers use, and `world_ticks` positions the calendar the rule is armed at.
///
/// This is the mod-facing entry into `block_overlay`'s weather/sunlight rule:
/// the armed rule is what makes the per-tick pass evaluate
/// `eval_sunny_snow_melt` at all, and until a declaration arrives the pass is
/// unarmed. A non-finite threshold is refused (it could only produce a rule
/// that never melts), and arming wakes the mod tick stage so a later season
/// change can re-arm in place.
///
/// Returns `false` when the declaration was rejected.
#[cfg(feature = "mod-suite")]
pub fn live_mod_arm_seasonal_weather_rules(world_ticks: i64, melt_temp_threshold: f32) -> bool {
    if !melt_temp_threshold.is_finite() {
        return false;
    }
    let signal = live_mod_season_signal_at(world_ticks);
    if !signal.is_finite() {
        return false;
    }
    *live_mod_seasonal_weather()
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(LiveModSeasonalWeather {
        melt_temp_threshold,
        armed_temp_offset: signal.temp_offset,
    });
    crate::block_overlay::arm_weather_sunlight_rule(
        signal.temp_offset,
        melt_temp_threshold,
    );
    live_mod_tick_arm();
    true
}

/// Unarm the seasonal weather/snow-melt lane: the overlay pass is disarmed, so
/// the next `weather_sunlight_tick` is a no-op again and vanilla snow stays
/// untouched.
///
/// Returns whether a rule was armed — an unarmed bridge is not a warning, it
/// is the default.
#[cfg(feature = "mod-suite")]
pub fn live_mod_disarm_seasonal_weather_rules() -> bool {
    let was_armed = live_mod_seasonal_weather()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .is_some();
    // Unconditional: the overlay pass is a process-global rule, and a test or
    // an earlier suite lifetime could have armed it without this state.
    crate::block_overlay::disarm_weather_sunlight_rule();
    was_armed
}

/// Per-tick season advance, wired from `live_mod_tick`: when the calendar
/// moved into a new season, re-arm the overlay pass with that season's
/// temperature offset so a winter rule never keeps melting a spring world.
///
/// Unarmed — the vanilla default — costs one mutex read and returns; the stage
/// only runs at all while something armed it (`live_mod_tick_has_work`).
#[cfg(feature = "mod-suite")]
fn live_mod_seasonal_weather_tick() {
    live_mod_seasonal_weather_tick_at(TICK_IDX.load(Ordering::Relaxed) as i64);
}

/// The calendar-tick half of [`live_mod_seasonal_weather_tick`], split out so
/// the re-arm is testable without moving the process-wide tick clock.
#[cfg(feature = "mod-suite")]
fn live_mod_seasonal_weather_tick_at(world_ticks: i64) {
    let Some(armed) = *live_mod_seasonal_weather()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
    else {
        return;
    };
    let signal = live_mod_current_season_signal(world_ticks);
    // `active` is false only for the vanilla identity, which is also what a
    // concurrent disarm yields — that must never re-arm the pass.
    if !signal.active || !signal.is_finite() || signal.temp_offset == armed.armed_temp_offset {
        return;
    }
    // Re-arm through the public entry so the stored offset and the rule the
    // pass consults can never disagree.
    let _ = live_mod_arm_seasonal_weather_rules(world_ticks, armed.melt_temp_threshold);
}

/// `MEGU_SEASON_MELT_THRESHOLD`: the operator-stand-in declaration a season or
/// snow mod's host sets before boot — one bare `f32`, the same cutoff
/// [`live_mod_arm_seasonal_weather_rules`] takes. Absent, non-finite or
/// unparseable leaves the lane unarmed, which is the vanilla default.
#[cfg(feature = "mod-suite")]
fn live_mod_season_melt_threshold_from_env() -> Option<f32> {
    let raw = std::env::var("MEGU_SEASON_MELT_THRESHOLD").ok()?;
    let threshold = raw.trim().parse::<f32>().ok()?;
    threshold.is_finite().then_some(threshold)
}

/// Boot head for the season lane: reset the rule a previous suite lifetime may
/// have armed, report the datapack custom-biome layer, then arm the lane from
/// the operator/mod-host declaration.
///
/// Wired from `live_mod_suite_boot`, which `main` runs before the datapack
/// reload, so the biome report names the packs present on disk rather than a
/// disable list the reload has not computed yet. Disarming first is what keeps
/// a re-arm from inheriting a stale seasonal rule.
#[cfg(feature = "mod-suite")]
fn live_mod_seasonal_weather_boot() {
    live_mod_disarm_seasonal_weather_rules();
    let custom_biomes = live_mod_datapack_custom_biomes();
    if !custom_biomes.is_empty() {
        eprintln!(
            "[live-mods] datapack custom biomes: {} ({})",
            custom_biomes.len(),
            custom_biomes
                .keys()
                .take(8)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    let Some(threshold) = live_mod_season_melt_threshold_from_env() else {
        return;
    };
    if live_mod_arm_seasonal_weather_rules(TICK_IDX.load(Ordering::Relaxed) as i64, threshold) {
        eprintln!("[live-mods] seasonal weather rule armed: overlays melt above {threshold}");
    }
}

/// Every custom-namespace `worldgen/biome` the enabled datapacks contribute,
/// keyed by canonical `ns:path` in deterministic order.
///
/// This is the datapack half of the biome layer — the mod registry plan covers
/// the other half — so a bridge consumer reaches Terralith/BoP-style biome ids
/// through one call instead of re-walking `datapacks/` itself.
#[cfg(feature = "mod-suite")]
pub fn live_mod_datapack_custom_biomes() -> BTreeMap<String, crate::DatapackCustomBiome> {
    crate::datapack_custom_biomes()
}

#[cfg(all(test, feature = "mod-suite"))]
mod live_mod_seasonal_weather_tests {
    use super::*;

    /// First tick of sub-season `index` (0 = `EarlySpring`), derived from the
    /// calendar the bridge itself arms with — never a hand-computed tick.
    fn sub_season_start(index: u64) -> i64 {
        let cfg = SeasonCalendarConfig::default();
        (index * cfg.sub_season_days() * cfg.ticks_per_day) as i64
    }

    fn reset() {
        live_mod_disarm_seasonal_weather_rules();
    }

    /// Unarmed is the whole vanilla contract: every tick answers the exact
    /// identity, so a consumer's vanilla path is bit-identical to no signal.
    #[test]
    fn live_mod_current_season_signal_is_vanilla_default_while_unarmed() {
        let _guard = crate::world_guard();
        reset();
        for world_ticks in [
            0,
            sub_season_start(4),
            sub_season_start(9),
            sub_season_start(12),
            -1,
        ] {
            let signal = live_mod_current_season_signal(world_ticks);
            assert_eq!(
                signal,
                SeasonSignal::vanilla_default(),
                "unarmed must stay the vanilla identity at tick {world_ticks}"
            );
            assert!(signal.is_vanilla_identity());
            assert!(!signal.active);
            assert_eq!(signal.temp_offset, 0.0);
            assert_eq!(signal.foliage_tint_mul, [1.0, 1.0, 1.0]);
            assert_eq!(signal.grass_tint_mul, [1.0, 1.0, 1.0]);
            assert_eq!(signal.leaf_fall_rate_mul, 1.0);
            assert_eq!(signal.dust_mote_mul, 1.0);
            assert_eq!(signal.firefly_mul, 1.0);
            assert_eq!(signal.snow_line_offset_y, 0);
            assert_eq!(signal.snow_acoustic_absorption, 0.0);
        }
    }

    /// Armed, the signal is the armed calendar's: summer warms, winter cools
    /// and lowers the snow line, and the melt rule re-arms in place when the
    /// calendar crosses a season boundary.
    #[test]
    fn live_mod_current_season_signal_reads_the_armed_calendar() {
        let _guard = crate::world_guard();
        reset();
        let summer = sub_season_start(4);
        let winter = sub_season_start(9);
        assert!(live_mod_arm_seasonal_weather_rules(summer, 0.15));

        let signal = live_mod_current_season_signal(summer);
        assert!(signal.active && signal.is_finite());
        assert_eq!(signal.temp_offset, 0.30);
        assert!(signal.firefly_mul > 1.0, "summer nights swarm fireflies");
        assert!(signal.snow_line_offset_y > 0, "summer raises the snow line");
        assert_ne!(signal, SeasonSignal::vanilla_default());
        assert!(signal.season_phase > 0.30 && signal.season_phase < 0.40);

        let cold = live_mod_current_season_signal(winter);
        assert_eq!(cold.temp_offset, -0.70);
        assert!(cold.snow_line_offset_y < 0, "winter lowers the snow line");
        assert_eq!(cold.snow_acoustic_absorption, 0.6);
        assert_eq!(cold.firefly_mul, 0.0);
        assert!(cold.season_phase > 0.70 && cold.season_phase < 0.80);

        // A non-finite threshold is refused and never clobbers the live rule.
        assert!(!live_mod_arm_seasonal_weather_rules(winter, f32::NAN));
        assert!(!live_mod_arm_seasonal_weather_rules(winter, f32::INFINITY));
        assert_eq!(
            live_mod_seasonal_weather()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .map(|rules| rules.melt_temp_threshold),
            Some(0.15),
            "a rejected declaration must leave the armed rule untouched"
        );

        // Crossing into winter re-arms the overlay pass with winter's offset,
        // and the mirrored offset is what `arm_weather_sunlight_rule` got.
        live_mod_seasonal_weather_tick_at(winter);
        let rearmed = *live_mod_seasonal_weather()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        assert_eq!(rearmed.map(|rules| rules.armed_temp_offset), Some(-0.70));
        assert_eq!(rearmed.map(|rules| rules.melt_temp_threshold), Some(0.15));
        // Idle ticks inside one season never re-arm.
        live_mod_seasonal_weather_tick_at(winter + 60_000);
        assert_eq!(
            live_mod_seasonal_weather()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .map(|rules| rules.armed_temp_offset),
            Some(-0.70)
        );

        // Unarming restores the vanilla identity and is idempotent.
        assert!(live_mod_disarm_seasonal_weather_rules());
        assert_eq!(
            live_mod_current_season_signal(summer),
            SeasonSignal::vanilla_default()
        );
        assert_eq!(
            live_mod_current_season_signal(winter),
            SeasonSignal::vanilla_default()
        );
        assert!(!live_mod_disarm_seasonal_weather_rules());
        reset();
    }
}

/// Assemble the deterministic SSN1 season snapshot for the selected biome
/// temperature. Tints use the representative plains biome because the bridge
/// currently receives only the temperature, rather than a biome identifier.
#[cfg(feature = "mod-suite")]
pub fn live_mod_season_sync_frame(world_ticks: u64, biome_temp: f32) -> Option<(String, Vec<u8>)> {
    if !biome_temp.is_finite() {
        return None;
    }
    let state = SeasonState::from_world_ticks(world_ticks, &SeasonCalendarConfig::default());
    let climate = BiomeClimateRules::default().classify_biome("minecraft:plains", biome_temp);
    let tints = SeasonalTintRules::default();
    let foliage = seasonal_foliage_tint(&state, climate, "minecraft:plains", &tints);
    let grass = seasonal_grass_tint(&state, climate, &tints);
    let tropical = matches!(climate, BiomeClimateClass::Tropical);
    let wire = SeasonSyncState::from_state(&state, foliage, grass, tropical, false, !tropical);
    Some((LIVE_MOD_SEASON_CHANNEL.to_string(), encode_ssn1(&wire)))
}

/// Send a new SSN1 snapshot as the protocol-767 S2C custom payload (0x19).
/// Per-eid caches additionally pin the UUID to prevent a reused eid from
/// inheriting the previous session's frame.
#[cfg(feature = "mod-suite")]
pub fn live_mod_emit_season_sync(cid: u64, world_ticks: u64, biome_temp: f32) -> bool {
    let Ok(eid) = i32::try_from(cid) else {
        return false;
    };
    let Some((channel, payload)) = live_mod_season_sync_frame(world_ticks, biome_temp) else {
        return false;
    };
    let Ok(frame): Result<[u8; SSN1_FRAME_LEN], _> = payload.as_slice().try_into() else {
        return false;
    };
    let client = {
        let players = clients().lock().unwrap_or_else(|e| e.into_inner());
        players.iter().find(|player| player.eid == eid).cloned()
    };
    let Some(client) = client else {
        return false;
    };
    {
        let suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
        if !suite.active || suite.season_sync.get(&eid) == Some(&(client.uuid, frame)) {
            return false;
        }
    }
    let sent = {
        let mut socket = client.sock.lock().unwrap_or_else(|e| e.into_inner());
        live_mod_send_payload(&mut socket, &channel, &payload).is_ok()
    };
    if sent {
        live_mod_suite()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .season_sync
            .insert(eid, (client.uuid, frame));
    }
    sent
}

#[cfg(feature = "mod-suite")]
pub fn live_mod_roll_halloween_headgear(
    entity_id: &str,
    month: u8,
    day: u8,
    roll: f32,
) -> Option<(&'static str, f32)> {
    let date = CalendarDate::new(month, day)?;
    let headgear = roll_halloween_headgear(entity_id, date, &HolidayConfig::default(), roll)?;
    let id = match headgear.kind {
        HalloweenHeadgearKind::JackOLantern => "minecraft:jack_o_lantern",
        HalloweenHeadgearKind::CarvedPumpkin => "minecraft:carved_pumpkin",
    };
    Some((id, headgear.head_drop_chance))
}

#[cfg(feature = "mod-suite")]
pub fn live_mod_chest_holiday_variant(block_id: &str, month: u8, day: u8) -> &'static str {
    let Some(date) = CalendarDate::new(month, day) else {
        return "standard";
    };
    match chest_holiday_variant(block_id, date, &HolidayConfig::default()) {
        ChestVisualVariant::Standard => "standard",
        ChestVisualVariant::ChristmasPresent => "christmas_present",
    }
}

#[cfg(feature = "mod-suite")]
#[allow(clippy::too_many_arguments)]
pub fn live_mod_try_qol_right_click_harvest(
    enabled: bool,
    block_id: &str,
    age: u8,
    max_age: u8,
    drop_item: &str,
    seed_item: &str,
    raw_drops: u32,
    seed_drops: u32,
) -> Option<(u8, u32, u32)> {
    let config = QuarkCompatQolConfig {
        right_click_harvest: enabled,
        ..Default::default()
    };
    let plan = evaluate_right_click_harvest(block_id, age, max_age, &config)?;
    // Replanting consumes an actual seed from the loot. If seeds are also
    // represented by the main drop, deduct from that bucket instead.
    if seed_drops >= plan.seeds_deducted {
        Some((plan.reset_age, raw_drops, seed_drops - plan.seeds_deducted))
    } else if drop_item == seed_item && raw_drops >= plan.seeds_deducted {
        Some((plan.reset_age, raw_drops - plan.seeds_deducted, seed_drops))
    } else {
        None
    }
}
