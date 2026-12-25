// SPDX-License-Identifier: LGPL-3.0-or-later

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
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .offload
        .ingest_external_deltas(deltas)
}

/// Drain the queued orbital dimension transitions — ship re-parenting plus
/// per-rider `TeleportIntent`s the wire layer executes.
#[cfg(feature = "create-offload")]
fn live_take_orbital_transitions() -> Vec<create_adapter::orbital::ShipDimensionTransition> {
    mod_offload_bridge()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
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
            let (_, _, _, yaw, pitch, _) = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
            let view = *me.view.lock().unwrap_or_else(|e| e.into_inner());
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
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    (
        rt.mspt_p95.estimate().unwrap_or(0.0),
        rt.mspt_p99.estimate().unwrap_or(0.0),
        rt.budget_scale,
        rt.roofline.ridge_intensity,
        rt.plan.compute.workers.background_threads as usize,
    )
}
