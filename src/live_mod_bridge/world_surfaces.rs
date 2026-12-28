// SPDX-License-Identifier: LGPL-3.0-or-later

// === Consolidated from live_mod_bridge_block_use.rs ===

// ---------------------------------------------------------------------------
// Generic mod-block `on_use` dispatch — one table every modded workstation
// routes through instead of bespoke per-mod handlers.
// ---------------------------------------------------------------------------

/// What [`live_mod_block_on_use`] resolved for the clicked cell.
#[cfg(feature = "mod-suite")]
#[derive(Clone, Debug, PartialEq)]
pub enum LiveModUseOutcome {
    /// A `*cooking_pot` workstation took `held_item` into its input slots;
    /// `gui` is the ready-to-send `megu:gui_v1` widget batch.
    CookingPot { accepted: u32, gui: Vec<u8> },
    /// A `*cutting_board`-style workstation ran `held_item` under
    /// `held_tool` through the shared cutting-recipe table.
    Cutting(CuttingOutcome),
    /// The cell's generic capability endpoint accepted `held_item`
    /// through the shared bus.
    CapabilityFeed { accepted: u32 },
    /// A fluid endpoint exchanged `held_item` (a `*_bucket` or plain
    /// `bucket`) for `fluid_mb` of `fluid_id`.
    FluidExchange {
        /// mB moved into (`fill`) or out of (`drain`) the endpoint.
        fluid_mb: u64,
        /// Namespaced fluid id exchanged, when known.
        fluid_id: Option<String>,
    },
}

/// Resolve the canonical block name for any live state id — JAR plan
/// blocks first, then the vanilla/Create-aware registry table.
#[cfg(feature = "mod-suite")]
fn live_mod_block_name_of(st: u32) -> String {
    live_mod_name_for_state(st)
        .or_else(|| breg().map(|reg| reg.name_of(st).to_string()))
        .unwrap_or_else(|| "minecraft:air".to_string())
}

/// Right-click a live cooking pot at `(dim, x, y, z)` with `held_item`:
/// pushes the stack through the shared bus endpoint (the same
/// simulate-then-commit path Create ducts use, so the canonical pot
/// state — not a shadow copy — receives it), then returns the accepted
/// count plus the pot's `megu:gui_v1` widget batch for the caller to
/// push over [`LIVE_MOD_GUI_V1_CHANNEL`]. `None` when no live pot
/// occupies the cell.
#[cfg(feature = "mod-suite")]
fn live_mod_cooking_pot_use(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    held_item: &str,
) -> Option<(u32, Vec<u8>)> {
    let batch = {
        let suite = live_mod_suite().lock_unpoison();
        if !suite.active {
            return None;
        }
        let adapter = suite.cooking_pots.get(&(dim, x, y, z))?;
        let guard = adapter.lock_unpoison();
        live_mod_gui_v1_cooking_pot_batch(guard.pot())
    };
    let accepted = live_cap_insert_item(dim, x, y, z, None, held_item, 1, &[], false);
    Some((accepted, batch))
}

/// Generic mod-block `on_use` dispatch — the single table every modded
/// workstation routes through instead of per-mod handlers. Consulted in
/// order: cooking-pot workstations (bus insert + `megu:gui_v1` batch),
/// cutting-board workstations (shared recipe arbitration), fluid
/// endpoints (`*_bucket` pour/drain), then any other capability endpoint
/// (generic item feed). `held_item`/`held_tool` are canonical `ns:path`
/// ids; an empty hand passes `""`. `seed` feeds the cutting recipe's
/// deterministic output roll. `None` means no mod handler claimed the
/// click — the caller falls through to vanilla placement/interact.
#[cfg(feature = "mod-suite")]
pub fn live_mod_block_on_use(
    dim: u32,
    x: i32,
    y: i32,
    z: i32,
    held_item: &str,
    held_tool: &str,
    seed: u64,
) -> Option<LiveModUseOutcome> {
    let dim = DimId::from_raw(dim);
    if !live_mod_suite()
        .lock_unpoison()
        .active
    {
        return None;
    }
    let block_id = live_mod_block_name_of(block_at_dim(dim, x, y, z));
    if block_id.ends_with("cooking_pot") {
        if let Some((accepted, gui)) = live_mod_cooking_pot_use(dim, x, y, z, held_item) {
            return Some(LiveModUseOutcome::CookingPot { accepted, gui });
        }
    }
    if block_id.ends_with("cutting_board") && !held_item.is_empty() {
        if let Some(outcome) = live_mod_cutting_board_use(held_item, held_tool, seed) {
            return Some(LiveModUseOutcome::Cutting(outcome));
        }
    }
    // Bucket interactions with fluid endpoints: a `ns:*_bucket` fills the
    // tank with its namesake fluid (`minecraft:water_bucket` -> `minecraft:water`);
    // a plain `minecraft:bucket` drains 1000 mB back out.
    if let Some(fluid_base) = held_item.strip_suffix("_bucket") {
        let namespaced = fluid_base.contains(':')
            && fluid_base.rsplit(':').next().is_some_and(|p| !p.is_empty());
        if namespaced {
            let accepted = live_cap_fill_fluid(dim, x, y, z, fluid_base, 1_000, &[], false);
            if accepted > 0 {
                return Some(LiveModUseOutcome::FluidExchange {
                    fluid_mb: accepted,
                    fluid_id: Some(fluid_base.to_string()),
                });
            }
        }
    } else if held_item == "minecraft:bucket" {
        if let Some(drained) = live_cap_drain_fluid(dim, x, y, z, 1_000, false) {
            return Some(LiveModUseOutcome::FluidExchange {
                fluid_mb: drained.amount_mb,
                fluid_id: Some(drained.fluid_id),
            });
        }
    }
    if !held_item.is_empty() {
        let accepted = live_cap_insert_item(dim, x, y, z, None, held_item, 1, &[], false);
        if accepted > 0 {
            return Some(LiveModUseOutcome::CapabilityFeed { accepted });
        }
    }
    None
}

// === Consolidated from live_mod_bridge_payloads.rs ===

/// Equip for a single player without affecting any other player's slots.
#[cfg(feature = "mod-suite")]
pub fn live_mod_equip_accessory(
    player: &str,
    slot_type: &str,
    index: usize,
    item: AccessoryItem,
) -> Result<(), AccessoryError> {
    let mut suite = live_mod_suite().lock_unpoison();
    suite
        .accessories
        .entry(player.to_string())
        .or_insert_with(AccessoryInventory::standard)
        .equip(slot_type, index, item)
}

/// Aggregate the three vanilla attribute-modifier stages for a player.
#[cfg(feature = "mod-suite")]
pub fn live_mod_accessory_attributes(player: &str) -> BTreeMap<String, AttributeTotals> {
    live_mod_suite()
        .lock_unpoison()
        .accessories
        .get(player)
        .map(AccessoryInventory::aggregate_attribute_modifiers)
        .unwrap_or_default()
}

/// Probe the armed manifest using the NET-3c MSH1 magic and 32-byte root.
#[cfg(feature = "mod-suite")]
pub fn live_mod_sync_root_hash_probe() -> Option<[u8; 36]> {
    live_mod_suite()
        .lock_unpoison()
        .mod_sync_root_hash
        .as_ref()
        .map(lmb_sync::encode_root_hash_probe)
}

/// A matching client MSH1 probe avoids a redundant MSY1 transfer. A missing
/// or invalid probe requires the full manifest for reconciliation.
#[cfg(feature = "mod-suite")]
pub fn live_mod_sync_manifest_for_client_probe(client_probe: Option<&[u8]>) -> Option<Vec<u8>> {
    let suite = live_mod_suite().lock_unpoison();
    if let (Some(expected), Some(probe)) = (suite.mod_sync_root_hash, client_probe) {
        if let Ok(actual) = lmb_sync::decode_root_hash_probe(probe) {
            if lmb_sync::digest_eq(&actual, &expected) {
                return None;
            }
        }
    }
    suite.mod_sync_body.clone()
}

/// The lifted bindings a [`MixinLiftVerdict`] carries — every binding when
/// fully liftable, the diagnostic `lifted` prefix otherwise. Mirrors the
/// adapter's internal selector; `auto_adapter` only promotes to Tier 2
/// when this slice covers every site.
#[cfg(feature = "mod-suite")]
fn live_lifted_bindings(verdict: &MixinLiftVerdict) -> &[LiftedBinding] {
    match verdict {
        MixinLiftVerdict::FullyLiftable(bindings) => bindings,
        MixinLiftVerdict::RequiresFallback { lifted, .. } => lifted,
    }
}

/// Filename-stem fallback for a JAR the adapter reported without a mod id:
/// the bare name lowercased, the same shape the old inferred-id fallback
/// produced.
#[cfg(feature = "mod-suite")]
fn live_mod_file_stem(file_name: &str) -> String {
    file_name
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(file_name)
        .to_lowercase()
}

/// `custom_payload` S2C body: `write_str(channel) + raw payload` — the same
/// frame shape `lod_v1_request`/`lod_v1_register` emit.
#[cfg(feature = "mod-suite")]
fn live_mod_payload_body(channel: &str, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(channel.len() + payload.len() + 8);
    write_str(&mut out, channel);
    out.extend_from_slice(payload);
    out
}

/// Local payload table exposed to NeoForge/Fabric loader negotiation.
///
/// The entries are derived from the same live runtime state that actually
/// emits or consumes each play channel: no per-mod hardcoded branch, and no
/// channel is advertised before the corresponding registry/manifest/native
/// runtime is armed. Bundle-declared channels remain bidirectional because a
/// declarative bundle does not encode directionality; every built-in sync
/// stream here is server-to-client and optional, so a vanilla client can still
/// join a server with optional mod support disabled client-side.
///
/// `c:version` stays `required` here because megu cannot speak common networking
/// without it, but it is a *builtin pre-negotiation* payload: NeoForge keeps it
/// in `NetworkRegistry.BUILTIN_PAYLOADS`, resolves it through `CommonVersionTask`
/// (megu's [`neoforge_negotiation::NeoForgeNegotiation::accept_common_version`]),
/// and no client ever lists it in its `neoforge:register` query. The negotiation
/// layer therefore never demands it from the query — see
/// [`neoforge_negotiation::BUILTIN_PRE_NEGOTIATION_CHANNELS`] — and `c:register`
/// advertises only the optional play channels below.
#[cfg(feature = "mod-suite")]
pub fn live_mod_loader_payload_registrations() -> Vec<neoforge_negotiation::LocalPayloadRegistration>
{
    use neoforge_negotiation::{ConnectionProtocol, LocalPayloadRegistration, PacketFlow};

    let mut channels = BTreeSet::new();
    let suite_has_registry;
    {
        let suite = live_mod_suite().lock_unpoison();
        suite_has_registry = suite.registry_plan.is_some();
        if suite.mod_sync_body.is_some() {
            channels.insert(lmb_sync::MOD_SYNC_CHANNEL.to_string());
        }
        if suite.active {
            channels.insert(LIVE_MOD_GUI_V1_CHANNEL.to_string());
            channels.insert(CHANNEL_APPLESKIN_EXHAUSTION.to_string());
            channels.insert(CHANNEL_APPLESKIN_SATURATION.to_string());
            channels.extend(suite.unified.custom_channels().iter().cloned());
            channels.insert(LIVE_MOD_SEASON_CHANNEL.to_string());
        }
    }
    if live_create_enabled() || suite_has_registry {
        // MRS1 carries whichever dynamic registry table is armed; an active
        // suite with no registry entries does not advertise an empty stream.
        channels.insert(MOD_REGISTRY_SYNC_CHANNEL.to_string());
    }
    if live_create_enabled() {
        channels.insert(create_adapter::neoforge_wire::CHANNEL_CREATE_KINETIC_SYNC.to_string());
    }
    let magic_has_content = {
        let magic = live_magic_state().lock_unpoison();
        !magic.registry.is_empty() || !magic.players.is_empty()
    };
    if magic_has_content {
        // Magic runs independently of the optional bundle suite; negotiate
        // its channel only when content or a player caster actually exists.
        channels.insert(lmb_magic::MAGIC_CHANNEL.to_string());
    }

    let mut registrations = Vec::with_capacity(channels.len() + 1);
    registrations.push(LocalPayloadRegistration::required(
        neoforge_negotiation::COMMON_VERSION_CHANNEL,
        "1",
        ConnectionProtocol::Configuration,
    ));
    registrations.extend(channels.into_iter().map(|channel| {
        let registration =
            LocalPayloadRegistration::optional(channel, "1", ConnectionProtocol::Play);
        if matches!(
            registration.id.as_str(),
            id if id == lmb_sync::MOD_SYNC_CHANNEL
                || id == lmb_sync::MOD_MANIFEST_CHANNEL
                || id == MOD_REGISTRY_SYNC_CHANNEL
                || id == create_adapter::neoforge_wire::CHANNEL_CREATE_KINETIC_SYNC
                || id == lmb_magic::MAGIC_CHANNEL
                || id == LIVE_MOD_SEASON_CHANNEL
                || id == CHANNEL_APPLESKIN_EXHAUSTION
                || id == CHANNEL_APPLESKIN_SATURATION
                || id == LIVE_MOD_GUI_V1_CHANNEL
        ) {
            registration.with_flow(PacketFlow::Clientbound)
        } else {
            registration
        }
    }));
    registrations
}

/// A default build has no JVM payload table: nothing registered a channel, so
/// the configuration-phase negotiation declares only the frozen-registry trio
/// `play_protocol_session.rs` adds. Same call site, no emitted code.
#[cfg(not(feature = "mod-suite"))]
#[inline(always)]
pub(crate) fn live_mod_loader_payload_registrations(
) -> Vec<megu_proto::neoforge_negotiation::LocalPayloadRegistration> {
    Vec::new()
}

#[cfg(feature = "mod-suite")]
fn live_mod_send_payload(
    socket: &mut TcpStream,
    channel: &str,
    payload: &[u8],
) -> std::io::Result<()> {
    send_packet(
        socket,
        LIVE_MOD_S2C_CUSTOM_PAYLOAD_ID,
        live_mod_payload_body(channel, payload),
    )
}

// === Consolidated from live_mod_bridge_season.rs ===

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
    &mod_suite_stores_root().live_mod_seasonal_weather
}

/// `true` while a season or snow mod has armed the seasonal weather lane.
#[cfg(feature = "mod-suite")]
fn live_mod_seasonal_weather_armed() -> bool {
    live_mod_seasonal_weather()
        .lock_unpoison()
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
        .lock_unpoison() = Some(LiveModSeasonalWeather {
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
        .lock_unpoison()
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
        .lock_unpoison()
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
                .lock_unpoison()
                .as_ref()
                .map(|rules| rules.melt_temp_threshold),
            Some(0.15),
            "a rejected declaration must leave the armed rule untouched"
        );

        // Crossing into winter re-arms the overlay pass with winter's offset,
        // and the mirrored offset is what `arm_weather_sunlight_rule` got.
        live_mod_seasonal_weather_tick_at(winter);
        let rearmed = *live_mod_seasonal_weather()
            .lock_unpoison();
        assert_eq!(rearmed.map(|rules| rules.armed_temp_offset), Some(-0.70));
        assert_eq!(rearmed.map(|rules| rules.melt_temp_threshold), Some(0.15));
        // Idle ticks inside one season never re-arm.
        live_mod_seasonal_weather_tick_at(winter + 60_000);
        assert_eq!(
            live_mod_seasonal_weather()
                .lock_unpoison()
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
        let players = clients().lock_unpoison();
        players.iter().find(|player| player.eid == eid).cloned()
    };
    let Some(client) = client else {
        return false;
    };
    {
        let suite = live_mod_suite().lock_unpoison();
        if !suite.active || suite.season_sync.get(&eid) == Some(&(client.uuid, frame)) {
            return false;
        }
    }
    let sent = {
        let mut socket = client.sock.lock_unpoison();
        live_mod_send_payload(&mut socket, &channel, &payload).is_ok()
    };
    if sent {
        live_mod_suite()
            .lock_unpoison()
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

// === Consolidated from live_mod_bridge_magic.rs ===

/// Uncompressed protocol-767 Play packet frame: VarInt length, packet id
/// 0x19, channel identifier, and opaque custom payload. When writing to a
/// live socket, re-enter `send_packet` so compression/encryption are honored.
#[cfg(feature = "mod-suite")]
fn live_mod_custom_payload_frame(channel: &str, payload: &[u8]) -> Vec<u8> {
    let body = live_mod_payload_body(channel, payload);
    let mut packet = Vec::with_capacity(body.len() + 5);
    write_varint(&mut packet, LIVE_MOD_S2C_CUSTOM_PAYLOAD_ID);
    packet.extend_from_slice(&body);
    let mut frame = Vec::with_capacity(packet.len() + 5);
    write_varint(&mut frame, packet.len() as i64);
    frame.extend_from_slice(&packet);
    frame
}

/// Each connected UUID owns one caster and status table. The spell definition
/// remains available until its delayed completion so its declared cooldown
/// can be armed exactly once. `last_sync` suppresses identical MAG1 snapshots.
#[cfg(feature = "mod-suite")]
#[derive(Clone, Debug)]
struct LiveMagicPlayer {
    caster: lmb_magic::SpellCaster,
    effects: lmb_magic::ActiveStatusEffects,
    pending_spell: Option<lmb_magic::SpellDefinition>,
    last_sync: Option<lmb_magic::MagicSyncState>,
}

#[cfg(feature = "mod-suite")]
impl LiveMagicPlayer {
    fn new(attributes: lmb_magic::MagicAttributes) -> Self {
        Self {
            caster: lmb_magic::SpellCaster::new(lmb_magic::ManaPool::new(attributes), 0),
            effects: lmb_magic::ActiveStatusEffects::default(),
            pending_spell: None,
            last_sync: None,
        }
    }

    fn snapshot(&self) -> lmb_magic::MagicSyncState {
        lmb_magic::MagicSyncState {
            mana: self.caster.mana.current_mana,
            max_mana: self.caster.mana.attributes.max_mana,
            cast: self
                .caster
                .active
                .as_ref()
                .map(|active| lmb_magic::WireCastProgress {
                    spell_id: active.spell_id.clone(),
                    state: active.state.clone(),
                }),
            cooldowns: self.caster.cooldowns.entries().clone(),
            statuses: self
                .effects
                .entries()
                .into_iter()
                .map(|status| lmb_magic::WireStatus {
                    id: status.def_id,
                    amplifier: status.amplifier,
                    remaining_ticks: status.remaining_ticks,
                    absorption_remaining: status.absorption_remaining,
                })
                .collect(),
        }
    }
}

/// The table is bounded even when callers attempt to initialize disconnected
/// UUIDs. `live_mod_tick` prunes disconnected entries on each game tick.
#[cfg(feature = "mod-suite")]
#[derive(Default)]
struct LiveMagicState {
    players: HashMap<[u8; 16], LiveMagicPlayer>,
    registry: lmb_magic::CustomStatusRegistry,
}

#[cfg(feature = "mod-suite")]
const LIVE_MAGIC_MAX_PLAYERS: usize = 1024;

#[cfg(feature = "mod-suite")]
fn live_magic_state() -> &'static Mutex<LiveMagicState> {
    &mod_suite_stores_root().live_magic_state
}

#[cfg(feature = "mod-suite")]
impl LiveMagicState {
    fn player_mut(&mut self, uuid: [u8; 16]) -> Result<&mut LiveMagicPlayer, LiveMagicError> {
        if !self.players.contains_key(&uuid) && self.players.len() >= LIVE_MAGIC_MAX_PLAYERS {
            return Err(LiveMagicError::PlayerLimit);
        }
        Ok(self
            .players
            .entry(uuid)
            .or_insert_with(|| LiveMagicPlayer::new(lmb_magic::MagicAttributes::default())))
    }
}

#[cfg(feature = "mod-suite")]
#[derive(Debug, PartialEq)]
pub enum LiveMagicError {
    PlayerLimit,
    CooldownLimit,
    Silenced,
    InvalidSpell(lmb_magic::SpellValidationError),
    Cast(lmb_magic::CastError),
    Execute(lmb_magic::SpellExecutionError),
    UnknownStatus,
    ApplyStatus(lmb_magic::ApplyStatusError),
}

/// Events and effect plans are returned to the server host for application.
/// `frame` is a complete uncompressed protocol-767 0x19 packet, if changed.
#[cfg(feature = "mod-suite")]
#[derive(Debug, Default)]
pub struct LiveMagicTick {
    pub cast_events: Vec<lmb_magic::CastEvent>,
    pub spell_plans: Vec<lmb_magic::SpellExecutionResult>,
    pub execution_errors: Vec<lmb_magic::SpellExecutionError>,
    pub statuses: lmb_magic::StatusTickReport,
    pub crowd_control: lmb_magic::CcFlags,
    pub mana_delta: f32,
    pub cooldowns_changed: bool,
    pub frame: Option<Vec<u8>>,
}

#[cfg(feature = "mod-suite")]
#[derive(Debug, Default)]
pub struct LiveMagicCast {
    pub events: Vec<lmb_magic::CastEvent>,
    pub spell_plans: Vec<lmb_magic::SpellExecutionResult>,
}

/// Configure a player without wiping casts, cooldowns, or statuses on repeat
/// calls. Current mana is clamped to the new maximum.
#[cfg(feature = "mod-suite")]
pub fn live_mod_magic_set_attributes(
    uuid: [u8; 16],
    attributes: lmb_magic::MagicAttributes,
) -> Result<(), LiveMagicError> {
    let mut magic = live_magic_state().lock_unpoison();
    let player = magic.player_mut(uuid)?;
    let current = player.caster.mana.current_mana;
    player.caster.mana = lmb_magic::ManaPool::with_mana(attributes, current);
    live_mod_tick_arm();
    Ok(())
}

#[cfg(feature = "mod-suite")]
pub fn live_mod_magic_register_status(
    definition: lmb_magic::StatusEffectDefinition,
) -> Result<(), lmb_magic::StatusDefError> {
    let registered = live_magic_state()
        .lock_unpoison()
        .registry
        .register(definition);
    if registered.is_ok() {
        live_mod_tick_arm();
    }
    registered
}

#[cfg(feature = "mod-suite")]
pub fn live_mod_magic_apply_status(
    uuid: [u8; 16],
    id: &str,
    amplifier: u8,
    duration_ticks: u32,
) -> Result<(), LiveMagicError> {
    let mut magic = live_magic_state().lock_unpoison();
    let def = magic
        .registry
        .get(id)
        .ok_or(LiveMagicError::UnknownStatus)?
        .clone();
    let applied = magic
        .player_mut(uuid)?
        .effects
        .apply(&def, amplifier, duration_ticks)
        .map_err(LiveMagicError::ApplyStatus);
    if applied.is_ok() {
        live_mod_tick_arm();
    }
    applied
}

/// Consume active absorption pools before the host applies remaining damage.
#[cfg(feature = "mod-suite")]
pub fn live_mod_magic_absorb_damage(uuid: [u8; 16], damage: f32) -> f32 {
    let mut magic = live_magic_state().lock_unpoison();
    magic
        .players
        .get_mut(&uuid)
        .map_or(damage, |player| player.effects.absorb_damage(damage))
}

/// Refuse invalid, silenced or unaffordable casts atomically. Instants return
/// their resolved effect plans now; timed/channeled casts resolve on ticks.
#[cfg(feature = "mod-suite")]
pub fn live_mod_magic_cast(
    uuid: [u8; 16],
    spell: &lmb_magic::SpellDefinition,
) -> Result<LiveMagicCast, LiveMagicError> {
    spell.validate().map_err(LiveMagicError::InvalidSpell)?;
    let mut magic = live_magic_state().lock_unpoison();
    let silenced = magic
        .players
        .get(&uuid)
        .is_some_and(|player| player.effects.crowd_control(&magic.registry).silenced);
    if silenced {
        return Err(LiveMagicError::Silenced);
    }
    let player = magic.player_mut(uuid)?;
    if !player.caster.cooldowns.entries().contains_key(&spell.id)
        && player.caster.cooldowns.entries().len() >= lmb_magic::MAX_WIRE_COOLDOWNS
    {
        return Err(LiveMagicError::CooldownLimit);
    }
    let mut caster = player.caster.clone();
    let events = caster.begin_cast(spell).map_err(LiveMagicError::Cast)?;
    let completed = events
        .iter()
        .any(|event| matches!(event, lmb_magic::CastEvent::Completed { .. }));
    let spell_plans = if completed {
        vec![spell
            .execute(&caster.mana.attributes, &lmb_magic::CastContext::default())
            .map_err(LiveMagicError::Execute)?]
    } else {
        Vec::new()
    };
    player.caster = caster;
    player.pending_spell = (!completed).then(|| spell.clone());
    live_mod_tick_arm();
    Ok(LiveMagicCast {
        events,
        spell_plans,
    })
}

/// Tick players opted into magic by a cast or explicit configuration.
/// A server-wide status registry also enables magic for joining players.
#[cfg(feature = "mod-suite")]
fn live_mod_magic_tick_player(uuid: [u8; 16]) -> Option<LiveMagicTick> {
    let mut magic = live_magic_state().lock_unpoison();
    if !magic.registry.is_empty() {
        magic.player_mut(uuid).ok()?;
    }
    let LiveMagicState { players, registry } = &mut *magic;
    let player = players.get_mut(&uuid)?;
    let before_mana = player.caster.mana.current_mana;
    let before_cooldowns = player.caster.cooldowns.clone();
    let cast_events = player.caster.tick();
    let mut spell_plans = Vec::new();
    let mut execution_errors = Vec::new();
    for event in &cast_events {
        match event {
            lmb_magic::CastEvent::Completed { spell_id } => {
                if let Some(spell) = player.pending_spell.take() {
                    if spell.id == *spell_id {
                        player.caster.complete_cooldown(&spell);
                        match spell.execute(
                            &player.caster.mana.attributes,
                            &lmb_magic::CastContext::default(),
                        ) {
                            Ok(plan) => spell_plans.push(plan),
                            Err(error) => execution_errors.push(error),
                        }
                    }
                }
            }
            lmb_magic::CastEvent::Interrupted { .. } => {
                player.pending_spell = None;
            }
            lmb_magic::CastEvent::Pulse { .. } => {}
        }
    }
    let statuses = player.effects.tick(registry);
    let crowd_control = player.effects.crowd_control(registry);
    let snapshot = player.snapshot();
    let frame = if player.last_sync.as_ref() == Some(&snapshot) {
        None
    } else {
        lmb_magic::encode_magic_sync(&snapshot)
            .ok()
            .map(|bytes| live_mod_custom_payload_frame(lmb_magic::MAGIC_CHANNEL, &bytes))
    };
    if frame.is_some() {
        player.last_sync = Some(snapshot);
    }
    Some(LiveMagicTick {
        cast_events,
        spell_plans,
        execution_errors,
        statuses,
        crowd_control,
        mana_delta: player.caster.mana.current_mana - before_mana,
        cooldowns_changed: player.caster.cooldowns != before_cooldowns,
        frame,
    })
}

/// Disconnect cleanup is safe to repeat, including for unknown UUIDs.
#[cfg(feature = "mod-suite")]
pub fn live_mod_magic_remove_player(uuid: [u8; 16]) -> bool {
    live_magic_state()
        .lock_unpoison()
        .players
        .remove(&uuid)
        .is_some()
}

/// The disconnect seam `play_protocol_session.rs` runs from the play session's
/// teardown guard: drop this connection's magic player state so caster
/// attributes, pending spells and status effects can never be inherited by the
/// next session under the same UUID. `false` when the player held no magic
/// state, which is the vanilla and no-cast path.
#[cfg(feature = "mod-suite")]
#[inline]
fn live_mod_magic_forget_player(uuid: [u8; 16]) -> bool {
    live_mod_magic_remove_player(uuid)
}

#[cfg(not(feature = "mod-suite"))]
#[inline(always)]
fn live_mod_magic_forget_player(_uuid: [u8; 16]) -> bool {
    false
}

/// Feed a pre-framed uncompressed payload through the existing socket layer,
/// which owns compression and encryption negotiation.
#[cfg(feature = "mod-suite")]
fn live_mod_magic_send_frame(client: &Client, frame: &[u8]) {
    let mut bytes = frame;
    let Some(len) = read_varint(&mut bytes) else {
        return;
    };
    if len < 1 || len as usize != bytes.len() {
        return;
    }
    if read_varint(&mut bytes) != Some(LIVE_MOD_S2C_CUSTOM_PAYLOAD_ID) {
        return;
    }
    let mut socket = client.sock.lock_unpoison();
    let _ = send_packet(&mut socket, LIVE_MOD_S2C_CUSTOM_PAYLOAD_ID, bytes.to_vec());
}
