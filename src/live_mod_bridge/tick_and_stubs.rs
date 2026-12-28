// SPDX-License-Identifier: LGPL-3.0-or-later

// === Consolidated from live_mod_bridge_tick.rs ===

/// Vanilla's only multi-part entity — the bridge registers its part
/// layout once at suite boot so melee rays are tested against real
/// sub-part AABBs instead of the whole-entity box.
const LIVE_ENDER_DRAGON_ID: &str = "minecraft:ender_dragon";

/// `EnderDragon`'s part layout mirrored into bone-local offsets
/// `(left, up, forward)`: head/neck forward of the body centre, thin
/// wing plates out to the sides and three tail segments trailing back.
#[cfg(feature = "mod-suite")]
fn live_ender_dragon_hitbox() -> MultiPartHitbox {
    let part =
        |kind: PartKind, lx: f64, uy: f64, fz: f64, hx: f64, hy: f64, hz: f64| PartOffsetSpec {
            kind,
            local_offset: [lx, uy, fz],
            half_extents: [hx, hy, hz],
            damage_multiplier: None,
        };
    MultiPartHitbox {
        parts: vec![
            part(PartKind::Head, 0.0, 1.0, 6.0, 0.5, 0.5, 0.5),
            part(PartKind::Neck, 0.0, 0.9, 4.5, 0.5, 0.5, 1.0),
            part(PartKind::Torso, 0.0, 0.5, 0.0, 1.5, 1.0, 2.5),
            part(PartKind::LeftWing, -4.5, 1.2, 0.0, 2.5, 0.2, 1.0),
            part(PartKind::RightWing, 4.5, 1.2, 0.0, 2.5, 0.2, 1.0),
            part(PartKind::Tail(0), 0.0, 0.4, -4.0, 0.6, 0.6, 1.5),
            part(PartKind::Tail(1), 0.0, 0.3, -7.0, 0.5, 0.5, 1.5),
            part(PartKind::Tail(2), 0.0, 0.2, -10.0, 0.4, 0.4, 1.5),
        ],
    }
}

/// `true` when `dir` is a readable directory containing at least one
/// `.jar` mod or `.bundle.json` mod bundle — the "is this a real mods
/// folder" probe for the conventional `./mods` fallback so an absent,
/// empty, or unrelated `mods/` directory keeps vanilla's zero-mod boot.
#[cfg(feature = "mod-suite")]
fn live_mod_conventional_mods_dir(dir: &std::path::Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        name.ends_with(".jar") || name.ends_with(".bundle.json")
    })
}

/// Startup entry wired from `main`: scans `MEGU_MODS_DIR` when set, else
/// the conventional `./mods` directory when it actually holds mod
/// artifacts, then arms the optional operator manifest (`MEGU_MOD_SYNC`)
/// and progression rules (`MEGU_PROGRESSION`). Without any mods to scan
/// or manifest to arm the bridge stays completely inert — same as a
/// default build.
///
/// The resolved `MEGU_MOD_RUNTIME` decision owns this boot: with the embedded
/// JVM selected the Tier-2 bridge is the wrong engine for the same JAR, so it
/// returns before scanning, adapting, lifting or arming anything. `main` asks
/// the same predicate before `wasm_host_bridge::boot`, so the two arms cannot
/// disagree about which runtime runs a mod.
#[cfg(feature = "mod-suite")]
fn live_mod_suite_boot() {
    if !mod_runtime_wants_wasm() {
        return;
    }
    // Season lane head: the weather/snow-melt rule a previous suite lifetime
    // armed is disarmed here (a re-arm must never inherit it), the datapack
    // custom-biome layer is reported, and the lane is armed from the
    // operator/mod-host declaration when one is present.
    live_mod_seasonal_weather_boot();
    // The optimizer's memoizer/coalescer/batcher state is per-boot, and
    // `MEGU_LAZY_CATCHUP` is re-read so a config flip on re-arm takes
    // effect without a process restart.
    live_auto_optimizer_reset();
    live_mod_lazy_catchup_set_enabled(
        std::env::var("MEGU_LAZY_CATCHUP")
            .map(|v| {
                matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes" | "on"
                )
            })
            .unwrap_or(false),
    );
    // Vanilla's canonical multi-part entity arms the colossal/breath
    // surface: the ender dragon's part layout feeds
    // `live_colossal_hit_test`, its fire breath feeds
    // `live_breath_evaluate`/`live_forge_apply_breath`.
    live_colossal_unregister_hitbox(LIVE_ENDER_DRAGON_ID);
    live_colossal_register_hitbox(LIVE_ENDER_DRAGON_ID, live_ender_dragon_hitbox());
    live_breath_register(LIVE_ENDER_DRAGON_ID, ElementalBreathSpec::fire());
    // Conventional server layout: with `MEGU_MODS_DIR` unset, a `./mods`
    // directory holding `.jar`/`.bundle.json` artifacts is scanned — the
    // same place Fabric/Forge servers look — while an absent or empty
    // one preserves the zero-mod early return below.
    let mods_dir = std::env::var_os("MEGU_MODS_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            let conventional = std::path::PathBuf::from("mods");
            live_mod_conventional_mods_dir(&conventional).then_some(conventional)
        });
    let sync_path = std::env::var_os("MEGU_MOD_SYNC");
    let progression_path = std::env::var_os("MEGU_PROGRESSION");
    if mods_dir.is_none() && sync_path.is_none() && progression_path.is_none() {
        LIVE_MOD_APPLESKIN_ACTIVE.store(false, Ordering::Relaxed);
        LIVE_MOD_BLOCK_HOOKS_ACTIVE.store(false, Ordering::Relaxed);
        return;
    }
    let mut suite = LiveModSuite::new();
    if let Some(dir) = mods_dir.as_deref() {
        suite.scan_mods_dir(dir);
    }
    if let Some(path) = sync_path.as_deref() {
        suite.arm_mod_sync_json(std::path::Path::new(path));
    }
    if let Some(path) = progression_path.as_deref() {
        suite.load_progression_json(std::path::Path::new(path));
    }
    suite.active = true;
    *live_mod_suite().lock_unpoison() = suite;
    // A fresh boot never inherits capability endpoints from a previous
    // suite lifetime.
    live_cap_reset();
    live_mod_refresh_hook_gate();
}

/// Per-tick AppleSkin QoL sync, wired from `game_tick` next to the vanilla
/// hunger update: emits `appleskin:exhaustion_sync` /
/// `appleskin:saturation_sync` `0x19` payloads whenever a player's values move
/// by at least the adapter's delta epsilon. All suite/client state locks are
/// released before the socket is touched.
#[cfg(feature = "mod-suite")]
fn live_mod_appleskin_sync(client: &Client) {
    if !LIVE_MOD_APPLESKIN_ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    let bodies = {
        let Ok(mut suite) = live_mod_suite().lock() else {
            return;
        };
        if !suite.active {
            return;
        }
        let (exhaustion, saturation) = {
            let v = client.vitals.lock_unpoison();
            (v.hunger.walk_acc as f32, v.hunger.sat)
        };
        let tracker = suite
            .appleskin
            .entry(client.eid)
            .or_insert_with(AppleSkinDeltaTracker::new);
        let mut bodies = Vec::with_capacity(2);
        if let Some(payload) = tracker.poll_exhaustion(exhaustion) {
            bodies.push(live_mod_payload_body(
                CHANNEL_APPLESKIN_EXHAUSTION,
                &payload,
            ));
        }
        if let Some(payload) = tracker.poll_saturation(saturation) {
            bodies.push(live_mod_payload_body(
                CHANNEL_APPLESKIN_SATURATION,
                &payload,
            ));
        }
        bodies
    };
    if bodies.is_empty() {
        return;
    }
    // AUTO-OPT: the delta coalescer suppresses byte-identical repeats the
    // per-player trackers let through — keyed per (player, channel order)
    // so exhaustion and saturation each keep their own cadence.
    let tick = TICK_IDX.load(Ordering::Relaxed);
    if let Ok(mut sock) = client.sock.lock() {
        for (order, body) in bodies.into_iter().enumerate() {
            let source = ((client.eid as u64) << 8) | order as u64;
            if !live_mod_delta_should_emit(source, &body, tick, 0) {
                continue;
            }
            let _ = send_packet(&mut sock, LIVE_MOD_S2C_CUSTOM_PAYLOAD_ID, body);
        }
    }
}

/// `true` while the capability layer owns a cell that can originate work:
/// Create duct/fluid endpoints or generic mod storage/generator cells.
/// Passive foreign endpoints (pots, forges, direct inventories) are targets
/// only and do not by themselves make the transfer pass hot.
#[cfg(feature = "mod-suite")]
fn live_cap_bus_work_bits() -> (bool, bool) {
    let state = live_cap_state().lock_unpoison();
    (
        !state.create_cells.is_empty(),
        !state.generic_cells.is_empty(),
    )
}

#[cfg(feature = "mod-suite")]
fn live_cap_bus_has_work() -> bool {
    let (create, generic) = live_cap_bus_work_bits();
    create || generic
}

/// `true` while the Create runtime contains state the per-tick factory or
/// transport pass can advance. Dormant water wheels stay visible in `placed`
/// but register neither kinetic nodes nor machines, so they correctly read as
/// idle until the water-edge event path re-evaluates them.
#[cfg(feature = "mod-suite")]
fn live_create_tick_has_work() -> bool {
    if !live_create_enabled() {
        return false;
    }
    live_create_with(|rt| {
        rt.factory.kinetic_node_count() != 0
            || rt.factory.pending_update_deltas() != 0
            || !rt.held.is_empty()
            || !rt.duct_machines.is_empty()
    })
    .unwrap_or(false)
}

/// Conservative whole-bridge liveness scan, run only while a gate is already
/// awake (first tick, immediately after a mutation, or continuously while a
/// live suite/machine keeps it awake). When this reaches `false` the gate is
/// parked and the steady-state vanilla tick is one atomic load.
#[cfg(feature = "mod-suite")]
fn live_mod_tick_has_work() -> bool {
    if HAS_LIVE_MOD_HOOKS.load(Ordering::Relaxed) {
        return true;
    }
    if live_mod_seasonal_weather_armed() {
        return true;
    }
    if live_mod_suite()
        .lock_unpoison()
        .active
    {
        return true;
    }
    if live_cap_bus_has_work() || live_create_tick_has_work() {
        return true;
    }
    let lazy_has_work = {
        let lazy = live_lazy_catchup_state()
            .lock_unpoison();
        lazy.limits.enabled && !lazy.factories.is_empty()
    };
    if lazy_has_work {
        return true;
    }
    if !live_auto_optimizer()
        .lock_unpoison()
        .batcher
        .is_empty()
    {
        return true;
    }
    if !live_colossal_registry()
        .lock_unpoison()
        .forges
        .is_empty()
    {
        return true;
    }
    let magic = live_magic_state().lock_unpoison();
    !magic.players.is_empty() || !magic.registry.is_empty()
}

/// Per-game-tick entry wired into `game_tick` as `run("live_mods", ...)`.
/// The `Arc`s are cloned before any socket write. Magic players are advanced
/// independently of the optional AppleSkin suite and expired on disconnect.
#[cfg(feature = "mod-suite")]
fn live_mod_tick() {
    // Orbital transitions belong to the offload bridge, not the mod suite, so
    // this drain runs ahead of the mod-work gate: `mod_offload_tick` fired them
    // earlier in this same tick, and a parked mod gate must not let them
    // accumulate. Without `create-offload` the call is the inline no-op stub.
    live_mod_orbital_step();
    if !live_mod_gate_active(&LIVE_MOD_TICK_ACTIVE) {
        return;
    }
    let word_before_scan = LIVE_MOD_TICK_ACTIVE.load(Ordering::Acquire);
    if !live_mod_tick_has_work() {
        live_mod_park_gate_when_idle(&LIVE_MOD_TICK_ACTIVE, word_before_scan);
        return;
    }
    // The seasonal weather/snow-melt rule tracks the calendar: when the season
    // moved, the `block_overlay` pass is re-armed with the new temperature
    // offset. Unarmed — the vanilla default — this is one mutex read, and the
    // stage only reaches here at all while something armed it.
    live_mod_seasonal_weather_tick();
    // Registered `ServerTickPre` bindings observe the tick head behind the
    // same one-atomic gate as damage dispatch; cooking pots advance on
    // their armed deadlines (empty scheduler = no work).
    live_mod_fire_hook(StandardEventHook::ServerTickPre);
    #[cfg(feature = "neoforge-events")]
    live_mod_dispatch_server_tick(true);
    let _completed = live_mod_tick_cooking_pots(TICK_IDX.load(Ordering::Relaxed));
    {
        let mut suite = live_mod_suite().lock_unpoison();
        let mut pot_deltas = Vec::new();
        suite.pot_cluster.drain_sync_deltas(&mut pot_deltas);
        if !suite.creatures.is_empty() {
            let input = mod_adapter_core::creature_primitives::LifecycleInput::default();
            for (spec, state) in &mut suite.creatures {
                let _ = mod_adapter_core::creature_primitives::tick_lifecycle(state, spec, &input);
            }
        }
    }
    // XMOD1 duct transfers run in the independently scheduled
    // `live_cap_bus` stage earlier in the same game tick. Calling that pass
    // here as well duplicated every transfer scan (and could move two items
    // per game tick); this stage only owns the generic-cell equalization
    // that has no separate scheduler slot.
    // Generic capability cells: JAR-declared `*tank*`/`*generator*`/`*chest*`
    // blocks equalize cargo with each other and generators feed their own
    // buffers — bounded scan, empty table costs one lock + is_empty.
    live_cap_generic_step();
    // AUTO-OPT: headless factory nodes advance one tick — empty registry
    // and disabled limits both cost a single map-length probe.
    let _ = live_mod_headless_factory_step(1);
    // Burst writes recorded through `live_block_changed` flush once per
    // tick: each surviving section cell ships its net light delta to the
    // engine as one note instead of one edit per write.
    for batch in live_mod_bulk_drain() {
        if !batch.dirty_light {
            continue;
        }
        let dim = DimId::from_raw(batch.key.dim as u32);
        for cell in &batch.cells {
            let x = batch.key.cx * 16 + i32::from(cell.index & 15);
            let z = batch.key.cz * 16 + i32::from((cell.index >> 4) & 15);
            let y = batch.key.sy * 16 + i32::from(cell.index >> 8);
            note_light_edit(dim, Position::new(x, y, z), cell.old_state, cell.new_state);
        }
    }
    // Registered mod forges tick their idle heat decay / smelt advance once
    // per server tick — bounded by the endpoint count, not the world size.
    for coord in live_forge_cores(|_| true) {
        if let Some(dim) = live_dim_for_coord(&coord) {
            let _ = live_forge_tick(dim, coord.x, coord.y, coord.z);
        }
    }
    // Periodic optimizer diagnostic — every five minutes at 20 tps.
    let tick = TICK_IDX.load(Ordering::Relaxed);
    if tick.is_multiple_of(6000) {
        let (stale_chunks, compacted_bytes, projection_p99, overlay_p99, overlay_entries) =
            live_server_opt_summary();
        eprintln!(
            "[live-mods] auto-optimizer: {} headless endpoints, stats {:?}; server-opt stale_chunks={} compacted_bytes={} projection_p99={:.3}ms overlay_p99={:.3}ms overlay_entries={}",
            live_mod_headless_factory_len(),
            live_mod_auto_optimizer_stats(),
            stale_chunks,
            compacted_bytes,
            projection_p99,
            overlay_p99,
            overlay_entries,
        );
    }
    let players = clients().lock_unpoison().to_vec();
    let connected: HashSet<[u8; 16]> = players.iter().map(|client| client.uuid).collect();
    {
        let connected_sessions: HashSet<(i32, [u8; 16])> = players
            .iter()
            .map(|client| (client.eid, client.uuid))
            .collect();
        let mut suite = live_mod_suite().lock_unpoison();
        suite
            .season_sync
            .retain(|eid, (uuid, _)| connected_sessions.contains(&(*eid, *uuid)));
    }
    {
        let mut magic = live_magic_state().lock_unpoison();
        magic.players.retain(|uuid, _| connected.contains(uuid));
    }
    for client in &players {
        if let Some(frame) = live_mod_magic_tick_player(client.uuid).and_then(|tick| tick.frame) {
            live_mod_magic_send_frame(client, &frame);
        }
        live_mod_appleskin_sync(client);
    }
    live_mod_fire_hook(StandardEventHook::ServerTickPost);
    #[cfg(feature = "neoforge-events")]
    live_mod_dispatch_server_tick(false);
}

/// Serve the armed `megu:mod_sync_v1` (`MSY1`) manifest to a client that
/// just entered play, wired from the join path. A no-op until an operator
/// manifest validates — vanilla joins send nothing new.
#[cfg(feature = "mod-suite")]
fn live_mod_sync_on_join(s: &mut TcpStream) {
    if let Some(msy1) = live_mod_sync_manifest_for_client_probe(None) {
        let _ = live_mod_send_payload(s, lmb_sync::MOD_SYNC_CHANNEL, &msy1);
    }
}

/// Encode the live dynamic mod registry as one `MRS1`
/// (`megu:mod_registry_sync_v1`) frame for a joining client: every modded block
/// state (one id space from `DEFAULT_BASE_STATE_ID`, taken from the JAR-first
/// plan when a `MEGU_MODS_DIR` scan built one, else from the dense Create
/// table) plus the modded item ids (Create items at `LIVE_CREATE_ITEM_BASE`+,
/// plan items at `LIVE_MRS_GENERIC_ITEM_BASE`+). `None` when nothing modded is
/// registered, so a vanilla or unarmed server emits zero extra packets.
///
/// The encoded frame is cached inside the suite keyed by `Mrs1FrameKey` —
/// registry revision plus the shape of every contributing table — so repeat
/// joins hand back the same `Arc` instead of re-sorting and re-encoding the
/// whole registry. `scan_mods_dir` bumps `registry_revision` and drops the
/// cache, so a content change forces exactly one rebuild.
#[cfg(feature = "mod-suite")]
fn live_mod_registry_sync_frame() -> Option<Arc<[u8]>> {
    let mut block_states: Vec<DynamicBlockStateEntry> = Vec::new();
    let mut items: BTreeMap<u32, String> = BTreeMap::new();
    let mut bytecode_facts = BTreeMap::new();

    // Resolved before the suite lock: `breg()` builds the dense vanilla table,
    // and the only lock order this bridge allows is suite→authority.
    let attached_create_registry = if live_create_enabled() {
        breg()
            .and_then(|reg| reg.create_registry_arc())
            .map(std::sync::Arc::clone)
    } else {
        None
    };
    if live_create_enabled() {
        for (index, (name, _)) in live_create_item_table().iter().enumerate() {
            let id = u32::try_from(LIVE_CREATE_ITEM_BASE + index as i64).ok()?;
            items.insert(id, name.clone());
        }
    }

    let mut suite = live_mod_suite().lock_unpoison();
    // The plan owns every modded block state whenever it has any: it is a
    // projection of the same frozen table `BReg::extend_create_registry`
    // appended, so emitting the dense registry's states as well would put two
    // different ids for one `namespace:path` in one frame (the decoder refuses
    // a non-monotonic id list). With no plan, the dense registry is the only
    // source and is used as before.
    let plan_owns_blocks = suite
        .registry_plan
        .as_ref()
        .is_some_and(|plan| !plan.block_states.is_empty());
    if !plan_owns_blocks {
        if let Some(registry) = attached_create_registry.as_ref() {
            for entry in registry.states() {
                let mut properties = entry.properties.clone();
                properties.sort_by(|a, b| a.0.cmp(&b.0));
                block_states.push(DynamicBlockStateEntry {
                    state_id: entry.state_id,
                    block_id: entry.block_id.clone(),
                    properties,
                    facts_override: None,
                });
            }
        }
    } else if let (Some(registry), Some(plan)) = (
        attached_create_registry.as_ref(),
        suite.registry_plan.as_ref(),
    ) {
        // Observable divergence: the dense table must be the same frozen table
        // the plan projects. A different state count means `BReg` was built
        // before the scan published it, so the two would disagree on ids.
        if registry.state_count() != plan.block_states.len() {
            eprintln!(
                "[live-mods] MRS1: dense block table carries {} states but the JAR-first plan owns {} ({})",
                registry.state_count(),
                plan.block_states.len(),
                live_mod_block_registry_provenance().map_or_else(
                    || "no published block registry".to_string(),
                    |provenance| provenance.summary()
                )
            );
        }
    }

    let key = Mrs1FrameKey {
        registry_revision: suite.registry_revision,
        create_enabled: live_create_enabled(),
        create_state_count: block_states.len(),
        plan_state_count: suite
            .registry_plan
            .as_ref()
            .map_or(0, |plan| plan.block_states.len()),
        plan_item_count: suite
            .registry_plan
            .as_ref()
            .map_or(0, |plan| plan.items.len()),
    };
    if let Some(cache) = suite.mrs1_cache.as_ref() {
        if cache.key == key {
            return cache.frame.clone();
        }
    }

    if let Some(plan) = suite.registry_plan.as_ref() {
        // The plan's states are the frame's states whenever it owns them; when
        // it does not (`plan_owns_blocks` false) it has none, so the dense
        // registry collected above stays authoritative.
        block_states.extend(plan.block_states.iter().cloned());
        items.extend(plan.items.iter().map(|(id, name)| (*id, name.clone())));
        bytecode_facts.extend(plan.bytecode_facts.iter().map(|(k, v)| (k.clone(), *v)));
    }

    let frame = if block_states.is_empty() && items.is_empty() {
        None
    } else {
        block_states.sort_by_key(|entry| entry.state_id);
        let base_block_state_id = block_states.first().map_or(0, |entry| entry.state_id);
        let base_item_id = items.keys().next().copied().unwrap_or(0);
        let plan = UnifiedModRegistryPlan {
            base_block_state_id,
            base_item_id,
            block_states,
            items,
            content: RegistryContentIndex::default(),
            bytecode_facts,
        };
        // v2 is the default wire shape — it carries the luminance/opacity
        // facts clients need to render modded blocks. `MEGU_MRS1_LEGACY_V1=1`
        // pins the pre-v2 frame for deployments whose clients cannot parse
        // the v2 tail; `decode_registry_sync_frame` accepts either.
        let frame_bytes = if std::env::var("MEGU_MRS1_LEGACY_V1").is_ok_and(|v| v == "1") {
            plan.encode_registry_sync_frame()
        } else {
            plan.encode_registry_sync_frame_v2()
        };
        Some(frame_bytes.into())
    };
    suite.mrs1_cache = Some(Mrs1FrameCache {
        key,
        frame: frame.clone(),
    });
    frame
}

/// Serve the `megu:mod_registry_sync_v1` (`MRS1`) dynamic registry frame to
/// a client that just entered play, wired next to the Create kinetic
/// snapshot. A no-op on vanilla/unarmed servers — `None` frame, no packet.
#[cfg(feature = "mod-suite")]
fn live_mod_registry_sync_on_join(s: &mut TcpStream) {
    if let Some(frame) = live_mod_registry_sync_frame() {
        let _ = live_mod_send_payload(s, MOD_REGISTRY_SYNC_CHANNEL, &frame);
    }
}

/// Evaluate the armed progression gates for a player at `biome` in
/// `dimension` holding `player_advancements`. Creative/spectator players are
/// always allowed, mirroring the engine contract.
#[cfg(feature = "mod-suite")]
fn live_check_progression_barrier(
    dim: &str,
    biome: &str,
    player_advancements: &BTreeSet<String>,
    is_creative_or_spectator: bool,
) -> LiveProgressionVerdict {
    let Ok(suite) = live_mod_suite().lock() else {
        return LiveProgressionVerdict::Allowed;
    };
    match suite.barriers.check_progression(
        dim,
        biome,
        player_advancements,
        is_creative_or_spectator,
    ) {
        ProgressionVerdict::Allowed => LiveProgressionVerdict::Allowed,
        ProgressionVerdict::Locked {
            rule_id,
            missing_advancements,
            block_break_blocked,
            block_place_blocked,
            effects,
            periodic_damage,
        } => LiveProgressionVerdict::Locked {
            rule_id,
            missing_advancements,
            block_break_blocked,
            block_place_blocked,
            effects,
            periodic_damage,
        },
    }
}

/// Advancement ids `player` provably completed under the vanilla tree — the
/// seed set `live_progression_denies_break` merges bridge-side extra grants
/// into before checking the barrier engine.
#[cfg(feature = "mod-suite")]
fn live_player_advancement_set(player: &str) -> BTreeSet<String> {
    let tracker = player_advancements();
    tracker
        .definitions
        .iter()
        .filter(|def| tracker.completed(player, def.id))
        .map(|def| def.id.to_string())
        .collect()
}

/// Record an advancement id outside the vanilla tree for `player` — modded
/// progression the vanilla tracker can never `completed()`, granted by a
/// Tier 2 shim event hook or an operator. Returns `false` on lock failure.
#[cfg(feature = "mod-suite")]
pub fn live_progression_grant(player: &str, advancement_id: &str) -> bool {
    live_mod_suite()
        .lock()
        .map(|mut suite| {
            suite
                .extra_advancements
                .insert((player.to_string(), advancement_id.to_string()))
        })
        .unwrap_or(false)
}

/// Live dig gate wired into `finish_block_break`: an armed progression rule
/// sealing this dimension/biome denies the break and resyncs the cell so the
/// client sees the block reappear — the same response the adventure-mode
/// recheck produces. Zero cost while no rules are armed.
#[cfg(feature = "mod-suite")]
fn live_progression_denies_break(me: &Client, dim: DimId, x: i32, y: i32, z: i32) -> bool {
    {
        let Ok(suite) = live_mod_suite().lock() else {
            return false;
        };
        if suite.barriers.rules().is_empty() {
            return false;
        }
    }
    let dim_id = dim.dimension_id().to_string();
    // An unknown/ungenerated biome names `""`: rules must opt into matching
    // it, so a world without a generator can never silently unlock a gate.
    let biome = worldgen::with_gen_dim(dim, |g| g.biome_name_at(x, y, z))
        .flatten()
        .unwrap_or_default();
    let mut advancements = live_player_advancement_set(&me.name);
    {
        let Ok(suite) = live_mod_suite().lock() else {
            return false;
        };
        for (player, advancement) in &suite.extra_advancements {
            if player == &me.name {
                advancements.insert(advancement.clone());
            }
        }
    }
    let creative = matches!(me.gm.get(), 1 | 3);
    match live_check_progression_barrier(&dim_id, &biome, &advancements, creative) {
        LiveProgressionVerdict::Locked {
            block_break_blocked: true,
            ..
        } => {
            ac_resync_block(me, dim, (x, y, z));
            true
        }
        _ => false,
    }
}

// ---------- operator-file JSON readers ----------

#[cfg(feature = "mod-suite")]
fn live_mod_json_rows<T>(
    bytes: &[u8],
    key: &str,
    mut parse: impl FnMut(usize, &J) -> Result<T, String>,
) -> Result<Vec<T>, String> {
    let root = jparse(bytes).ok_or_else(|| "invalid JSON".to_string())?;
    let rows = json::jarr(&root, key).ok_or_else(|| format!("missing '{key}' array"))?;
    let mut out = Vec::with_capacity(rows.len());
    for (index, row) in rows.iter().enumerate() {
        out.push(parse(index, row)?);
    }
    Ok(out)
}

/// Parse the mod-sync manifest JSON described at `arm_mod_sync_json`.
#[cfg(feature = "mod-suite")]
fn live_mod_sync_manifest_from_json(bytes: &[u8]) -> Result<lmb_sync::SyncManifest, String> {
    let entries = live_mod_json_rows(bytes, "entries", |index, entry| {
        let need = |key: &str| -> Result<String, String> {
            json::jstr(entry, key).ok_or_else(|| format!("entry {index}: missing string '{key}'"))
        };
        let size = entry
            .get("size_bytes")
            .map(J::num)
            .ok_or_else(|| format!("entry {index}: missing number 'size_bytes'"))?;
        Ok(lmb_sync::ModSyncEntry {
            mod_id: need("mod_id")?,
            file_name: need("file_name")?,
            download_url: need("download_url")?,
            sha256_hex: need("sha256_hex")?,
            size_bytes: if size >= 0.0 && size.is_finite() {
                size as u64
            } else {
                return Err(format!("entry {index}: 'size_bytes' out of range"));
            },
        })
    })?;
    Ok(lmb_sync::SyncManifest { entries })
}

#[cfg(feature = "mod-suite")]
fn live_mod_json_strings<C: FromIterator<String>>(row: &J, key: &str) -> Option<C> {
    json::jarr(row, key).map(|arr| arr.iter().map(|v| v.str().to_string()).collect())
}

/// Parse the progression-rules JSON described at `load_progression_json`.
#[cfg(feature = "mod-suite")]
fn live_mod_progression_rules_from_json(bytes: &[u8]) -> Result<Vec<ProgressionRule>, String> {
    live_mod_json_rows(bytes, "rules", |index, rule| {
        let id = json::jstr(rule, "id").ok_or_else(|| format!("rule {index}: missing 'id'"))?;
        let dimension = json::jstr(rule, "dimension")
            .ok_or_else(|| format!("rule {index} ({id}): missing 'dimension'"))?;
        let biomes = live_mod_json_strings(rule, "biomes")
            .ok_or_else(|| format!("rule {index} ({id}): missing 'biomes' array"))?;
        let requires = live_mod_json_strings(rule, "requires").unwrap_or_default();
        let effects = json::jarr(rule, "effects")
            .map(|arr| {
                arr.iter()
                    .filter_map(|e| {
                        let [id, duration, amplifier] = e.as_arr()?.as_slice() else {
                            return None;
                        };
                        Some((
                            id.str().to_string(),
                            duration.num() as u32,
                            amplifier.num().clamp(0.0, 255.0) as u8,
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let periodic_damage = json::jarr(rule, "damage").and_then(|parts| {
            let [hearts, interval] = parts.as_slice() else {
                return None;
            };
            let hearts = hearts.num() as f32;
            let interval = interval.num();
            (hearts.is_finite() && interval >= 1.0).then_some((hearts, interval as u32))
        });
        Ok(ProgressionRule {
            id,
            dimension,
            target_biomes: biomes,
            required_advancements: requires,
            block_break_protected: json::jbool(rule, "block_break", true),
            block_place_protected: json::jbool(rule, "block_place", true),
            enforce_effects: effects,
            periodic_damage,
        })
    })
}


// === Consolidated from live_mod_bridge_stubs.rs ===

// ===========================================================================
// Default-build stubs: identical call sites, zero emitted code.
// ===========================================================================

/// The hooks a `mod-suite` build answers from the loaded adapters, in their
/// no-op shape. No `main.rs`/`play_protocol.rs` call site exists without the
/// feature yet, so they are the default build's contract tests' subject alone
/// and are collected here instead of forking each signature's production build.
#[cfg(all(test, not(feature = "mod-suite")))]
mod default_build_stubs {
    use super::*;

    /// Default builds do not emit mod custom payloads.
    #[inline(always)]
    pub(crate) fn live_mod_custom_payload_frame(_channel: &str, _payload: &[u8]) -> Vec<u8> {
        Vec::new()
    }

    /// No mod damage hook exists, so the hit applies exactly as vanilla computed it.
    #[inline(always)]
    pub(crate) fn live_mod_magic_absorb_damage(_uuid: [u8; 16], damage: f32) -> f32 {
        damage
    }

    /// No mod magic tick exists to drive.
    #[inline(always)]
    pub(crate) fn live_mod_magic_tick_player(_uuid: [u8; 16]) -> Option<()> {
        None
    }

    /// No mod magic player is registered, so nothing is removed.
    #[inline(always)]
    pub(crate) fn live_mod_magic_remove_player(_uuid: [u8; 16]) -> bool {
        false
    }

    /// `Allowed` without `mod-suite`: no barrier engine exists to consult.
    #[inline(always)]
    pub(crate) fn live_check_progression_barrier(
        _dim: &str,
        _biome: &str,
        _player_advancements: &BTreeSet<String>,
        _is_creative_or_spectator: bool,
    ) -> LiveProgressionVerdict {
        LiveProgressionVerdict::Allowed
    }
}

/// Stub counterpart of `live_auto_optimizer_reset`: no optimizer state
/// exists without `mod-suite`.
#[cfg(not(feature = "mod-suite"))]
#[inline(always)]
pub(crate) fn live_auto_optimizer_reset() {}

/// No-op without `mod-suite`: no mods dir scan, no classification — the
/// shared arming surface still runs so both builds reset/arm the same way.
#[cfg(not(feature = "mod-suite"))]
#[inline(always)]
fn live_mod_suite_boot() {
    live_auto_optimizer_reset();
    live_mod_lazy_catchup_set_enabled(false);
    live_colossal_unregister_hitbox(LIVE_ENDER_DRAGON_ID);
    live_colossal_register_hitbox(LIVE_ENDER_DRAGON_ID, ());
    live_breath_register(LIVE_ENDER_DRAGON_ID, ());
}

/// No-op without `mod-suite`: no mod-sync manifest is ever armed.
#[cfg(not(feature = "mod-suite"))]
#[inline(always)]
fn live_mod_sync_on_join(_s: &mut TcpStream) {}

/// No-op without `mod-suite`: no dynamic registry frame is ever emitted.
#[cfg(not(feature = "mod-suite"))]
#[inline(always)]
fn live_mod_registry_sync_on_join(_s: &mut TcpStream) {}

/// No-op without `mod-suite`: the tick hook contributes nothing — the
/// shared optimizer/forge tick surface is still drained so both builds
/// walk the same code path.
///
/// The forge drain is dimension-complete: the `mod-suite` build ticks the core
/// each `BlockCoord` resolved to its own dimension, so the stub has to visit
/// every dimension too rather than one representative slot. Naming the
/// Overworld here would make the stub's code path a single-dimension drain that
/// only happens to agree with the real one because every stub call answers
/// `None`.
#[cfg(not(feature = "mod-suite"))]
#[inline(always)]
fn live_mod_tick() {
    live_mod_orbital_step();
    let _ = live_mod_headless_factory_step(1);
    let _: Vec<u8> = live_mod_bulk_drain::<u8>();
    for dim in DimId::ALL {
        let _ = live_forge_tick::<u8>(dim, 0, 0, 0);
    }
    let _ = live_mod_headless_factory_len();
    let _ = live_mod_auto_optimizer_stats();
}

/// Pass-through without `mod-suite`: no mod damage hooks exist, so the hit
/// applies exactly as vanilla computed it.
#[cfg(not(feature = "mod-suite"))]
#[inline(always)]
fn live_mod_entity_damage_pre(amount: f32) -> Option<f32> {
    Some(amount)
}

/// `false` without `mod-suite`: digs proceed exactly as before.
#[cfg(not(feature = "mod-suite"))]
#[inline(always)]
fn live_progression_denies_break(_me: &Client, _dim: DimId, _x: i32, _y: i32, _z: i32) -> bool {
    false
}

// ---------------------------------------------------------------------------
// Lane WIRE-MINECUT-ORBITAL-SYNC (`create-offload`): production entry points
// through the process-wide `mod_offload_bridge()` — the same bridge
// `mod_offload_tick` steps every game tick — for the two live offload
// surfaces that need no further packet plumbing yet:
//   * `live_ingest_external_graph_deltas` — an external/JVM graph source
//     (NeoForge Create bridge, datapack scheduler, remote mod runtime)
//     pushes incremental dirty-node deltas straight into the offload
//     kernels via `mod_offload::sync_bridge::OffloadSyncBridge`.
//   * `live_register_orbital_*` / `live_take_orbital_transitions` —
//     aeronautics sub-worlds register for per-tick orbital stepping; fired
//     `ShipDimensionTransition`s queue for the wire layer to drain.
// ---------------------------------------------------------------------------

/// Ingest one batch of external dirty-node deltas (kinetic, fluid,
/// transport, ME) into the live offload bridge. State deltas coalesce
/// last-wins and apply in canonical order inside
/// [`create_adapter::offload_bridge::OffloadBridge::ingest_external_deltas`].
#[cfg(feature = "create-offload")]
fn live_ingest_external_graph_deltas(
    deltas: &[create_adapter::offload_bridge::ExternalGraphDelta],
) -> Result<
    create_adapter::offload_bridge::BridgeSyncReport,
    create_adapter::offload_bridge::BridgeError,
> {
    mod_offload_bridge()
        .lock_unpoison()
        .offload
        .ingest_external_deltas(deltas)
}

/// Drain the queued orbital dimension transitions — ship re-parenting plus
/// per-rider `TeleportIntent`s the wire layer executes.
#[cfg(feature = "create-offload")]
fn live_take_orbital_transitions() -> Vec<create_adapter::orbital::ShipDimensionTransition> {
    mod_offload_bridge()
        .lock_unpoison()
        .offload
        .take_orbital_transitions()
}

/// Execute the orbital transitions that fired this tick.
///
/// `OffloadBridge`'s router already re-parented each ship when a rule fired;
/// what still has to reach the world is every onboard rider's
/// [`create_adapter::orbital::ShipPassengerTransition`], which runs through the
/// same `switch_client_dimension` lane a vanilla portal uses — chunk window
/// reset, keep-inventory respawn, position publish — and then pays the
/// intent's own `ac_grant_grace` window so the hop cannot false-flag movement
/// checks. The queue is drained unconditionally: a ship whose riders are all
/// unloaded or headless produces no packet, but must still leave the queue
/// empty, or fired transitions would accumulate for the life of the process.
#[cfg(feature = "create-offload")]
fn live_mod_orbital_step() {
    let transitions = live_take_orbital_transitions();
    if transitions.is_empty() {
        return;
    }
    // Snapshot before any socket write: the W12 rule forbids holding the
    // client registry across a send, and `switch_client_dimension` writes.
    let clients = client_snapshot();
    for transition in &transitions {
        let target_dim = DimId::from_raw(transition.to_dim);
        for passenger in &transition.passengers {
            let Some(me) = clients
                .iter()
                .find(|client| client.eid == passenger.entity_id)
            else {
                continue;
            };
            let (_, _, _, yaw, pitch, _) = *me.pos.lock_unpoison();
            let view = me.view.get();
            let [x, y, z] = passenger.new_pos;
            switch_client_dimension(me, target_dim, (x, y, z, yaw, pitch), view);
            ac_grant_grace(
                me.eid,
                Duration::from_millis(50 * u64::from(passenger.intent.expect_teleport_grace_ticks)),
            );
        }
        eprintln!(
            "[live-mods] orbital transition ship {} rule `{}`: dim {} -> {} ({}) at [{:.1}, {:.1}, {:.1}], {} rider(s)",
            transition.ship_id,
            transition.rule_name,
            transition.from_dim,
            transition.to_dim,
            transition.to_dim_id,
            transition.new_pos[0],
            transition.new_pos[1],
            transition.new_pos[2],
            transition.passengers.len(),
        );
    }
}

#[cfg(not(feature = "create-offload"))]
#[inline(always)]
fn live_mod_orbital_step() {}

#[cfg(feature = "mod-suite")]
struct ServerMathOptRuntime {
    plan: megu_core::hw_adaptive_engine::UnifiedOptimizationPlan,
    roofline: megu_core::math_opt_engine::RooflineModel,
    mspt_p95: megu_core::math_opt_engine::P2QuantileEstimator,
    mspt_p99: megu_core::math_opt_engine::P2QuantileEstimator,
    pid_budget: megu_core::math_opt_engine::PidBudgetController,
    budget_scale: f64,
    ticks_observed: u64,
}

#[cfg(feature = "mod-suite")]
fn live_server_opt_runtime() -> &'static Mutex<ServerMathOptRuntime> {
    static OPT: OnceLock<Mutex<ServerMathOptRuntime>> = OnceLock::new();
    OPT.get_or_init(|| {
        let profile = megu_core::hw_adaptive_engine::detect_universal_hardware_profile();
        let plan = megu_core::hw_adaptive_engine::build_unified_optimization_plan(&profile, None);
        let roofline = plan.roofline_model();
        Mutex::new(ServerMathOptRuntime {
            plan,
            roofline,
            mspt_p95: megu_core::math_opt_engine::P2QuantileEstimator::new(0.95),
            mspt_p99: megu_core::math_opt_engine::P2QuantileEstimator::new(0.99),
            pid_budget: megu_core::math_opt_engine::PidBudgetController::new(50.0),
            budget_scale: 1.0,
            ticks_observed: 0,
        })
    })
}

#[cfg(feature = "mod-suite")]
fn live_observe_server_tick_mspt(mspt: f64) {
    if let Ok(mut rt) = live_server_opt_runtime().try_lock() {
        rt.mspt_p95.observe(mspt);
        rt.mspt_p99.observe(mspt);
        let p95 = rt.mspt_p95.estimate().unwrap_or(mspt);
        rt.budget_scale = rt.pid_budget.update(p95);
        LIVE_SERVER_BUDGET_SCALE.store((rt.budget_scale as f32).to_bits(), Ordering::Relaxed);
        rt.ticks_observed = rt.ticks_observed.saturating_add(1);
    }
}

#[cfg(not(feature = "mod-suite"))]
#[inline]
fn live_observe_server_tick_mspt(_mspt: f64) {}

/// Lock-free mirror of `ServerMathOptRuntime::budget_scale` — the spinning PID
/// output — for per-tick consumers that must not take the runtime mutex
/// (e.g. the interest-stream burst cap in `play_protocol.rs`). Written as
/// `f32::to_bits` on every PID update; `1.0` until the first observation, and
/// forever when `mod-suite` is disabled, so default builds shed nothing.
static LIVE_SERVER_BUDGET_SCALE: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(1.0f32.to_bits());

/// The server's current runtime load-shed factor, clamped to `[0.25, 1.0]`:
/// `1.0` means no shedding, `0.25` is the floor the PID can reach. Non-finite
/// payloads read as `1.0`.
#[inline]
pub(crate) fn live_server_budget_scale() -> f32 {
    let scale = f32::from_bits(LIVE_SERVER_BUDGET_SCALE.load(Ordering::Relaxed));
    if scale.is_finite() {
        scale.clamp(0.25, 1.0)
    } else {
        1.0
    }
}

#[cfg(feature = "mod-suite")]
fn live_server_opt_summary() -> (f64, f64, f64, f64, usize) {
    let rt = live_server_opt_runtime()
        .lock_unpoison();
    (
        rt.mspt_p95.estimate().unwrap_or(0.0),
        rt.mspt_p99.estimate().unwrap_or(0.0),
        rt.budget_scale,
        rt.roofline.ridge_intensity,
        rt.plan.compute.workers.background_threads as usize,
    )
}
