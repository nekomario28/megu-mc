// SPDX-License-Identifier: LGPL-3.0-or-later

/// A bounded ZIP central-directory reader for `.class` member bytes. The
/// adapter's public manifest scanner validates the mod archive separately.
/// This reader accepts STORE and DEFLATE, checks size and CRC, and never
/// executes or loads a JVM class.
#[cfg(feature = "mod-suite")]
fn live_mod_class_members(jar: &[u8]) -> Result<Vec<(String, Vec<u8>)>, &'static str> {
    const MAX_CLASSES: usize = 8192;
    const MAX_CLASS_BYTES: usize = 2 * 1024 * 1024;
    const MAX_TOTAL_CLASS_BYTES: usize = 64 * 1024 * 1024;

    let (mut cursor, end, count) = live_zip_directory(jar)?;
    let mut decoded_total = 0;
    let mut classes = Vec::new();
    let kind = LiveZipKind::Class;
    for _ in 0..count {
        let member = LiveZipMember::read(jar, &mut cursor, end, kind)?;
        if !member.name.ends_with(b".class") {
            continue;
        }
        member.check_bounds(classes.len(), MAX_CLASSES, MAX_CLASS_BYTES, kind)?;
        let name = std::str::from_utf8(member.name).map_err(|_| "non-UTF8 class name")?;
        let decoded = member.decode(jar, name, MAX_CLASS_BYTES, kind)?;
        member.account_decoded(
            decoded.len(),
            &mut decoded_total,
            MAX_TOTAL_CLASS_BYTES,
            kind,
        )?;
        if megu_core::hash::crc32_ieee(&decoded) != member.crc {
            return Err("class crc mismatch");
        }
        classes.push((name.to_string(), decoded));
    }
    if cursor != end {
        return Err("zip directory size mismatch");
    }
    Ok(classes)
}

/// The process-wide suite. Constructed empty: until `live_mod_suite_boot`
/// runs (or a test installs a suite) every surface is inert.
#[cfg(feature = "mod-suite")]
fn live_mod_suite() -> &'static Mutex<LiveModSuite> {
    static SUITE: OnceLock<Mutex<LiveModSuite>> = OnceLock::new();
    SUITE.get_or_init(|| Mutex::new(LiveModSuite::new()))
}

#[cfg(feature = "mod-suite")]
use crate::block_registry::{
    live_mod_block_registry, live_mod_block_registry_provenance,
    live_mod_log_catalog_name_fallback, live_mod_publish_block_registry,
};

/// Lock-free "a mod event hook might fire" gate consulted by every live
/// dispatch site: vanilla and zero-mod servers pay exactly one relaxed
/// atomic load. Refreshed whenever the process-wide suite is (re)installed
/// — `live_mod_suite_boot` in production, `fresh_suite`/suite installs in
/// tests — so a stale `true` can only cost one suite-lock re-check, never a
/// missed hook.
#[cfg(feature = "mod-suite")]
static HAS_LIVE_MOD_HOOKS: AtomicBool = AtomicBool::new(false);

/// Fast-path guard for `live_mod_bulk_record_set_block*` and
/// `live_mod_forge_on_block_set`: vanilla servers with no active mod suite and
/// no registered forges return in one relaxed atomic load instead of acquiring
/// multiple mutexes and reading chunks on every `set_block`.
#[cfg(feature = "mod-suite")]
static LIVE_MOD_BLOCK_HOOKS_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Fast-path guard for `live_mod_appleskin_sync`: mirrors `suite.active` so
/// vanilla servers do zero per-player per-tick locking when AppleSkin is not
/// active.
#[cfg(feature = "mod-suite")]
static LIVE_MOD_APPLESKIN_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Lock-free steady-state gates for the three per-tick bridge passes. Each
/// word packs a version in the upper bits and the active bit in bit zero.
/// Arming increments the version and sets the bit in one atomic CAS loop;
/// parking compare-exchanges the exact pre-scan word. A registration racing
/// the scan therefore either makes the scan observe work or changes the
/// version and refuses the park, closing the register-vs-park race without
/// adding mutexes or extra hot-path atomics. Each gate starts `1` exactly
/// once (version zero, active) so the first tick can inspect lazily-armed
/// state and park itself.
#[cfg(feature = "mod-suite")]
static LIVE_MOD_TICK_ACTIVE: AtomicU64 = AtomicU64::new(1);
#[cfg(feature = "mod-suite")]
static LIVE_CREATE_TICK_ACTIVE: AtomicU64 = AtomicU64::new(1);
#[cfg(feature = "mod-suite")]
static LIVE_CAP_BUS_ACTIVE: AtomicU64 = AtomicU64::new(1);

#[cfg(feature = "mod-suite")]
fn live_mod_gate_active(gate: &AtomicU64) -> bool {
    gate.load(Ordering::Acquire) & 1 != 0
}

#[cfg(feature = "mod-suite")]
fn live_mod_gate_arm(gate: &AtomicU64) {
    let _ = gate.try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
        Some(current.wrapping_add(2) | 1)
    });
}

#[cfg(feature = "mod-suite")]
fn live_mod_tick_arm() {
    live_mod_gate_arm(&LIVE_MOD_TICK_ACTIVE);
}

#[cfg(feature = "mod-suite")]
fn live_create_tick_arm() {
    live_mod_gate_arm(&LIVE_CREATE_TICK_ACTIVE);
}

#[cfg(feature = "mod-suite")]
fn live_cap_bus_arm() {
    live_mod_gate_arm(&LIVE_CAP_BUS_ACTIVE);
    live_mod_tick_arm();
}

#[cfg(feature = "mod-suite")]
fn live_mod_park_gate_when_idle(gate: &AtomicU64, word_before_scan: u64) {
    if word_before_scan & 1 != 0 {
        let _ = gate.compare_exchange(
            word_before_scan,
            word_before_scan & !1,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
}

/// Whether the armed suite can produce any event-hook work: lifted Mixin
/// bindings or verified `onDamage` handlers.
#[cfg(feature = "mod-suite")]
fn live_mod_suite_has_hooks(suite: &LiveModSuite) -> bool {
    suite.active && (!suite.lifted_hooks.is_empty() || !suite.damage_hooks.is_empty())
}

/// Recompute [`HAS_LIVE_MOD_HOOKS`], [`LIVE_MOD_APPLESKIN_ACTIVE`], and
/// [`LIVE_MOD_BLOCK_HOOKS_ACTIVE`] from the installed suite and forge table.
#[cfg(feature = "mod-suite")]
fn live_mod_refresh_hook_gate() {
    let (armed, suite_active) = {
        let suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
        (live_mod_suite_has_hooks(&suite), suite.active)
    };
    let has_forges = !live_colossal_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .forges
        .is_empty();
    HAS_LIVE_MOD_HOOKS.store(armed, Ordering::Relaxed);
    LIVE_MOD_APPLESKIN_ACTIVE.store(suite_active, Ordering::Relaxed);
    LIVE_MOD_BLOCK_HOOKS_ACTIVE.store(suite_active || has_forges, Ordering::Relaxed);
    if suite_active {
        live_mod_tick_arm();
    }
}

/// Snapshot of the automatically registered native mod bundles.
#[cfg(feature = "mod-suite")]
pub fn live_mod_unified_runtime() -> UnifiedModRuntime {
    live_mod_suite()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .unified
        .clone()
}

/// The only capabilities exposed to verified damage bytecode. Each method
/// receives a fresh host so that failures cannot leak partial mutations.
#[cfg(feature = "mod-suite")]
struct LiveModDamageHost {
    damage: f32,
    cancelled: bool,
}

#[cfg(feature = "mod-suite")]
impl SubsetVmHost for LiveModDamageHost {
    fn call(&mut self, kind: HostCallKind, args: &[VmValue]) -> Result<Option<VmValue>, VmError> {
        match (kind, args) {
            (HostCallKind::EventGetDamage, [VmValue::Ref(1)]) => {
                Ok(Some(VmValue::Float(self.damage)))
            }
            (HostCallKind::EventSetDamage, [VmValue::Ref(1), VmValue::Float(value)])
                if value.is_finite() && *value >= 0.0 =>
            {
                self.damage = *value;
                Ok(None)
            }
            (HostCallKind::EventCancel, [VmValue::Ref(1)]) => {
                self.cancelled = true;
                Ok(None)
            }
            (HostCallKind::EventIsCanceled, [VmValue::Ref(1)]) => {
                Ok(Some(VmValue::Int(i32::from(self.cancelled))))
            }
            (HostCallKind::EventSetCanceled, [VmValue::Ref(1), VmValue::Int(value)]) => {
                self.cancelled = *value != 0;
                Ok(None)
            }
            _ => Err(VmError::HostError(
                "unsupported damage event host call".into(),
            )),
        }
    }
}

/// Evaluate preverified onDamage methods in deterministic scan order, with
/// an independent fuel budget and atomic damage update per invocation.
/// Returns the (possibly rewritten) damage plus the sticky cancel flag —
/// `event.cancel()`/`event.setCanceled(true)` in any handler cancels the
/// whole hit.
#[cfg(feature = "mod-suite")]
fn live_mod_eval_damage_event(initial_damage: f32) -> (f32, bool) {
    if !initial_damage.is_finite() || initial_damage < 0.0 {
        return (initial_damage, false);
    }
    let suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
    if !suite.active || suite.damage_hooks.is_empty() {
        return (initial_damage, false);
    }
    let mut damage = initial_damage;
    let mut cancelled = false;
    for method in &suite.damage_hooks {
        let mut host = LiveModDamageHost { damage, cancelled };
        match execute_verified_method(method, &[VmValue::Ref(1)], &mut host, DEFAULT_FUEL) {
            Ok(_) => {
                damage = host.damage;
                cancelled |= host.cancelled;
            }
            Err(error) => eprintln!("[live-mods] damage hook execution rejected: {error}"),
        }
    }
    (damage, cancelled)
}

/// Record a dispatch when a lifted binding subscribes to `hook`. Returns
/// whether the fast gate was armed, even without lifted bindings (verified
/// damage bytecode can be armed independently).
#[cfg(feature = "mod-suite")]
fn live_mod_fire_hook(hook: StandardEventHook) -> bool {
    if !HAS_LIVE_MOD_HOOKS.load(Ordering::Relaxed) {
        return false;
    }
    let subscribed = live_mod_suite()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .hook_bindings(hook)
        .next()
        .is_some();
    if subscribed {
        let mut suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
        *suite.hook_fires.entry(hook).or_default() += 1;
    }
    true
}

/// Pre-damage dispatch wired into the real damage-application paths in
/// `combat_and_health.rs` (the `Entity.hurt` HEAD equivalent): fires the
/// lifted `EntityDamagePre` bindings, then runs the verified `onDamage`
/// handlers which may rewrite the amount (`event.setDamage`) or cancel the
/// hit (`event.cancel`). `Some(amount)` applies `amount`; `None` cancels —
/// vanilla and zero-mod servers pay exactly one relaxed atomic load.
#[cfg(feature = "mod-suite")]
fn live_mod_entity_damage_pre(amount: f32) -> Option<f32> {
    let damage = if live_mod_fire_hook(StandardEventHook::EntityDamagePre) {
        let (damage, cancelled) = live_mod_eval_damage_event(amount);
        if cancelled {
            return None;
        }
        damage
    } else {
        amount
    };
    // A mounted NeoForge adapter observes the same pre-absorption phase the
    // verified `onDamage` bytecode does, so a shim listener and a lifted
    // binding rewrite the hit in one order: bindings, then listeners.
    #[cfg(feature = "neoforge-events")]
    let damage = live_mod_dispatch_neoforge_living_damage_pre(damage)?;
    Some(damage)
}

/// Post `ServerTickEvent.Pre`/`Post` for the mounted NeoForge listener set and
/// commit whatever those listeners staged, through the same S1 commit path a
/// block-break callback uses (so a listener's guarded block write, CAS guard and
/// system message land exactly once, in tick order).
///
/// Returns whether an adapter answered at all. A server with no adapter mounted
/// or no tick listener registered pays one relaxed atomic load (~1 ns).
#[cfg(feature = "neoforge-events")]
fn live_mod_dispatch_server_tick(pre: bool) -> bool {
    let bit = if pre {
        java_compat::JAVA_EVENT_SERVER_TICK_PRE
    } else {
        java_compat::JAVA_EVENT_SERVER_TICK_POST
    };
    if !java_compat::has_event_bit(bit) {
        return false;
    }
    let Some(runtime) = java_compat::NEOFORGE.get() else {
        return false;
    };
    // First answered tick: the adapter is mounted, so its frozen registry
    // census is readable now and never changes again.
    #[cfg(feature = "mod-suite")]
    live_mod_install_registration_census_once();
    let phase = if pre { "pre" } else { "post" };
    let outcome = match runtime.server_tick(pre, true) {
        Ok(outcome) => outcome,
        Err(error) => {
            eprintln!("[live-mods] NeoForge {phase}-tick dispatch failed: {error}");
            return false;
        }
    };
    match java_compat::apply_s1_outcome(outcome) {
        Ok(report) => {
            deliver_neoforge_messages(None, report.system_messages);
            true
        }
        Err(error) => {
            eprintln!("[live-mods] NeoForge {phase}-tick outcome rejected: {error}");
            false
        }
    }
}

/// Post `LivingDamageEvent.Pre` for the mounted NeoForge listener set and return
/// the amount the listeners settled on. The event is not cancellable, so a hit
/// never disappears here; a dispatch failure or a rejected outcome keeps the
/// amount the caller brought, after logging why.
///
/// The hurt seam carries the reduced amount only, so the original and reduced
/// damage the event reports are both that amount — the shim never invents an
/// armour/enchantment split it cannot observe.
#[cfg(feature = "neoforge-events")]
fn live_mod_dispatch_neoforge_living_damage_pre(amount: f32) -> Option<f32> {
    if !java_compat::has_event_bit(java_compat::JAVA_EVENT_LIVING_DAMAGE_PRE) {
        return Some(amount);
    }
    let Some(runtime) = java_compat::NEOFORGE.get() else {
        return Some(amount);
    };
    let (damage, outcome) = match runtime.living_damage_pre(amount, amount) {
        Ok(dispatched) => dispatched,
        Err(error) => {
            eprintln!("[live-mods] NeoForge living-damage dispatch failed: {error}");
            return Some(amount);
        }
    };
    match java_compat::apply_s1_outcome(outcome) {
        Ok(report) => {
            deliver_neoforge_messages(None, report.system_messages);
            Some(damage)
        }
        Err(error) => {
            eprintln!("[live-mods] NeoForge living-damage outcome rejected: {error}");
            Some(amount)
        }
    }
}

/// A mod's `Level.explode(...)` request: the vanilla argument list, field for
/// field. `interaction` is the vanilla `ExplosionInteraction` name
/// (`none`/`block`/`mob`/`tnt`/`trigger`), so a mod names a *cause* and the
/// explosion gamerules decide what the blast does to blocks — a modded
/// explosive is not allowed to hand-pick a `BlockInteraction` or a griefing
/// boolean. `owner` is the entity the damage source credits, `direct` the
/// projectile/entity that caused it.
#[derive(Clone, Copy, Debug)]
pub struct LiveModExplosion {
    /// Raw dimension slot ([`DimId::raw`]).
    pub dim: u32,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub power: f32,
    pub fire: bool,
    pub interaction: &'static str,
    pub owner: Option<i32>,
    pub direct: Option<i32>,
    pub damage_type: &'static str,
}

/// The bounded mod-facing explosion entry: `Level.explode` with the blast's own
/// argument shape, routed through the same owner vanilla TNT uses — the block
/// ray, the drop-decay gamerule mapping, entity damage (players and mobs), the
/// per-viewer knockback and the packet are the identical machinery. Returns
/// whether the blast ran; an unknown interaction name or inert power is refused
/// instead of exploding with invented semantics.
///
/// No `mod-suite` gate: the entry is the same call in every build, so a modded
/// explosive cannot diverge from vanilla TNT with the feature on or off. Builds
/// without a mod runtime simply never call it.
pub fn live_mod_explode(request: LiveModExplosion) -> bool {
    let Some(interaction) = explosion_interaction_named(request.interaction) else {
        eprintln!(
            "[live-mods] explosion refused: unknown interaction '{}'",
            request.interaction
        );
        return false;
    };
    let mut source = DamageSource::new(request.damage_type);
    if let Some(owner) = request.owner {
        source = source.with_cause(owner);
    }
    if let Some(direct) = request.direct {
        source = source.with_direct(direct);
    }
    explode_level(
        &ExplosionSpec::new(
            DimId::from_raw(request.dim),
            [request.x, request.y, request.z],
            request.power,
            interaction,
            source,
        )
        .with_fire(request.fire),
    )
}

// A mod loader owns the call side of `Level.explode`, so nothing in this
// crate invokes the entry; the pin keeps the published signature
// type-checked, the same contract the respawn `register_*` pins carry.
const _: fn(LiveModExplosion) -> bool = live_mod_explode;

/// Install an updated pot snapshot after an inventory, heat, or block event.
/// `dim` is the raw dimension slot ([`DimId::raw`]).
#[cfg(feature = "mod-suite")]
pub fn live_mod_set_cooking_pot(dim: u32, x: i32, y: i32, z: i32, pot: CookingPotState, tick: u64) {
    let dim = DimId::from_raw(dim);
    let mut suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
    if suite.active {
        suite.set_cooking_pot((dim, x, y, z), pot, tick);
    }
}

/// Remove a broken pot and its scheduled wake-up, if any.
/// `dim` is the raw dimension slot ([`DimId::raw`]).
#[cfg(feature = "mod-suite")]
pub fn live_mod_remove_cooking_pot(dim: u32, x: i32, y: i32, z: i32) {
    let dim = DimId::from_raw(dim);
    let mut suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(adapter) = suite.cooking_pots.remove(&(dim, x, y, z)) {
        if let Some(deadline) = adapter
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pot()
            .next_completion_tick
        {
            suite.cooking_deadlines.remove(&(deadline, dim, x, y, z));
        }
        // The pot's shared-bus endpoint dies with it — a Create duct can
        // never feed a phantom inventory.
        live_cap_unregister(dim, x, y, z);
    }
}

/// Wake only pots whose deadline is due. Empty or unheated pots perform no
/// per-tick work, irrespective of how many are registered.
#[cfg(feature = "mod-suite")]
fn live_mod_tick_cooking_pots(tick: u64) -> Vec<((DimId, i32, i32, i32), CookResult)> {
    let mut suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
    if suite.active {
        suite.tick_cooking_pots(tick)
    } else {
        Vec::new()
    }
}

/// Execute cutting recipes discovered from base and unknown-addon JARs.
/// The live lookup surface runs the same arbitration `scan_mods_dir` set
/// up: the input is material-unified, the recipe conflict index arbitrates
/// overlaps deterministically, and only the winner's recipe executes when
/// it truly claims this input+tool — an addon can never shadow a canonical
/// recipe by scan order alone.
#[cfg(feature = "mod-suite")]
fn live_mod_cutting_board_use(item: &str, tool: &str, seed: u64) -> Option<CuttingOutcome> {
    let suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
    if !suite.active {
        return None;
    }
    let canonical = suite
        .material_unifier
        .unify_item_id(item, &suite.unified_tags);
    let signature = InputSignature::machine("farmersdelight:cutting_board", &canonical);
    if let Some(winner) = suite.recipe_conflict_choice(signature) {
        if let Some(recipe) = suite
            .culinary
            .cutting_recipes
            .iter()
            .find(|recipe| recipe.id == winner)
        {
            if !recipe.ingredient.matches(&canonical, &suite.culinary.tags)
                || !recipe.tool.matches(tool, &suite.culinary.tags)
            {
                return None;
            }
            // Arbitration winner claims this slot: roll its weighted
            // outputs exactly once — the same rule `execute_cutting`
            // applies to its first match.
            let mut rng = megu_core::random::Xoroshiro128pp::new(seed);
            let outputs: Vec<(String, u16)> = recipe
                .results
                .iter()
                .filter(|out| out.chance >= 1.0 || rng.next_float() < out.chance)
                .map(|out| (out.item.clone(), out.count))
                .collect();
            if outputs.is_empty() {
                return None;
            }
            return Some(CuttingOutcome {
                recipe_id: recipe.id.clone(),
                outputs,
                sound: recipe.sound.clone(),
            });
        }
    }
    suite.culinary.execute_cutting(&canonical, tool, seed)
}
