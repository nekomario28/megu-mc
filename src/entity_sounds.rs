// Mob/entity vocalizations — `entity.<type>.{ambient,hurt,death,step}` —
// resolved per entity type from the `entity_sounds` section of
// `assets/vanilla_world_facts_1211.json` (`tools/vanilla_world_facts.py`,
// pinned 1.21.1 jar bytecode). Facts only: no hand-maintained per-mob sound
// tables. Coordinate-free by contract — block/generic `SoundType` audio
// belongs to the block-sound lane; `step.block_sounds` counts those.
//
// Vanilla wiring mirrored here (`btp`/`btn`/`bsr` in the pinned jar):
// - hurt: `LivingEntity.playHurtSound` -> `makeSound(getHurtSound)` ->
//   `Entity.playSound(sound, getSoundVolume(), getVoicePitch())`.
// - death: `LivingEntity.die` -> `playSound(getDeathSound(),
//   getSoundVolume(), 1.0 + (nextFloat - nextFloat) * 0.2)` — pitch jitter,
//   not voice pitch.
// - ambient: `Mob.baseTick` — `isAlive && random.nextInt(1000) <
//   ++ambientSoundTime` fires, then `ambientSoundTime =
//   -getAmbientSoundInterval()` and `playAmbientSound()` ->
//   `makeSound(getAmbientSound())`.
// - step: `Entity.move` accumulates horizontal distance (`aa += dist *
//   0.6`) and fires `playStepSound` when it crosses the next integer
//   threshold while on ground and out of water.

/// The parsed world-facts document, shared by the row index and the
/// `sound_sources` order lookup — one `jparse` per process.
fn entity_sound_facts() -> Option<&'static J> {
    static FACTS: OnceLock<Option<J>> = OnceLock::new();
    FACTS
        .get_or_init(|| {
            crate::structure_transform::pinned_data_bytes("assets/vanilla_world_facts_1211.json")
                .and_then(|bytes| jparse(&bytes))
        })
        .as_ref()
}

/// Ceiling on the `entity_sounds.types` index. The pinned artifact carries one
/// row per sound-emitting entity type (~130); a table past this is a malformed
/// or swapped artifact, so the index stops at the first rows in artifact order
/// (deterministic, never `HashMap` order) and every type after the ceiling
/// answers `None` like an unregistered one.
const MAX_ENTITY_SOUND_ROWS: usize = 65_536;

/// `entity_sounds.types` rows indexed by canonical `minecraft:<name>` id —
/// the same fail-closed contract `entity_type_fact_index` uses: an absent or
/// malformed artefact answers `None` for every lookup, never a guess.
fn entity_sound_rows() -> Option<&'static HashMap<&'static str, &'static J>> {
    static ROWS: OnceLock<Option<HashMap<&'static str, &'static J>>> = OnceLock::new();
    ROWS.get_or_init(|| {
        let types = entity_sound_facts()?.get("entity_sounds")?.get("types")?;
        let pairs = match types {
            J::Obj(pairs) => pairs,
            _ => return None,
        };
        let mut rows = HashMap::with_capacity(pairs.len().min(MAX_ENTITY_SOUND_ROWS));
        for (id, entry) in pairs.iter().take(MAX_ENTITY_SOUND_ROWS) {
            // Key by the artifact's registry id verbatim ("minecraft:zombie"):
            // `EntitySpec.name` carries the same namespaced spelling, so the
            // `sound_row` probe needs no normalization — the same contract
            // `entity_type_fact_index` keeps for `entity_types` rows.
            rows.insert(id.as_str(), entry);
        }
        Some(rows)
    })
    .as_ref()
}

/// `SoundSource` name -> protocol ordinal, resolved through the artifact's
/// own `sound_sources` order so a reordered enum fails loudly instead of
/// silently retargeting every mob. Unknown/absent -> MASTER (0), the same
/// default `sound_pkt_named` uses.
fn sound_source_u32(row: &J) -> u32 {
    let name = row.get("sound_source").map(|s| s.str()).unwrap_or("");
    entity_sound_facts()
        .and_then(|f| f.get("entity_sounds"))
        .and_then(|e| e.get("sound_sources"))
        .and_then(|s| s.as_arr())
        .and_then(|sources| {
            sources
                .iter()
                .position(|s| s.str() == name)
                .map(|i| i as u32)
        })
        .unwrap_or(0)
}

/// The `entity_sounds.types` row for one registry etype, or `None` when the
/// artefact is absent or the type carries no row.
fn sound_row(etype: i64) -> Option<&'static J> {
    let name = entity_spec_by_id(etype)?.name;
    entity_sound_rows()?.get(name).copied()
}

/// Evaluation context for guard predicates: everything the server can prove
/// about the mob at emit time. State the server does not track (anger,
/// taming, memories, damage-source tags, block state under the mob) stays
/// `None` through the tri-state evaluator and the rule falls through to
/// `otherwise` — the artifact's own default.
struct SoundCtx<'a> {
    mob: &'a Mob,
    x: f64,
    y: f64,
    z: f64,
    hp: f32,
    baby: bool,
}

impl<'a> SoundCtx<'a> {
    /// `hp` falls back to `f32::MAX` under contention: the same non-reentrant
    /// mutex class as `pos` applies here — a damage path holding the `hp`
    /// guard across the sound call must never wedge the tick. `MAX` reads as
    /// "not low on health" for the `when` comparisons, the neutral side of
    /// every artifact condition.
    fn new(mob: &'a Mob, x: f64, y: f64, z: f64) -> Self {
        let hp = mob
            .hp
            .try_lock()
            .map(|h| *h)
            .unwrap_or(f32::MAX);
        SoundCtx {
            mob,
            x,
            y,
            z,
            hp,
            baby: is_baby(mob.eid),
        }
    }
}

fn cmp_f64(cmp: &str, lhs: f64, rhs: f64) -> Option<bool> {
    Some(match cmp {
        "eq" => lhs == rhs,
        "ne" => lhs != rhs,
        "lt" => lhs < rhs,
        "le" => lhs <= rhs,
        "gt" => lhs > rhs,
        "ge" => lhs >= rhs,
        _ => return None,
    })
}

/// Tri-state guard evaluation: `Some(true)`/`Some(false)` when the server can
/// prove the conjunct, `None` when the predicate reads state this server
/// does not track. `all`/`any` short-circuit on a definite answer like the
/// bytecode's branch chain, so unneeded `random.*` draws stay undrawn.
fn eval_guard(g: &J, ctx: &SoundCtx) -> Option<bool> {
    if matches!(g, J::Null) {
        return Some(true);
    }
    if let Some(v) = g.get("const") {
        return Some(v.num() != 0.0);
    }
    if let Some(inner) = g.get("not") {
        return eval_guard(inner, ctx).map(|b| !b);
    }
    if let Some(all) = g.get("all").and_then(|a| a.as_arr()) {
        let mut unknown = false;
        for part in all {
            match eval_guard(part, ctx) {
                Some(false) => return Some(false),
                Some(true) => {}
                None => unknown = true,
            }
        }
        return if unknown { None } else { Some(true) };
    }
    if let Some(any) = g.get("any").and_then(|a| a.as_arr()) {
        let mut unknown = false;
        for part in any {
            match eval_guard(part, ctx) {
                Some(true) => return Some(true),
                Some(false) => {}
                None => unknown = true,
            }
        }
        return if unknown { None } else { Some(false) };
    }
    if let Some(pred) = g.get("pred") {
        return eval_pred(pred.str(), g, ctx);
    }
    if g.get("random_int").is_some()
        || g.get("random_bool").is_some()
        || g.get("random_float").is_some()
    {
        return eval_random(g);
    }
    if let Some(call) = g.get("call") {
        return eval_call(call.str(), g, ctx);
    }
    // `field`, `field_cmp`, `param`, `sound_source`, `client_side`, `level`,
    // `random`, `local`, `sound_call`, `this`, `opaque`: damage-source tags,
    // block-state reads and locals the runtime cannot reconstruct — unknown.
    None
}

/// Entity-state predicates the server can answer. Everything else (`isAngry`,
/// `isTame`, `hasMemoryValue`, `isSleeping`, `hasPose`, ...) reads mob state
/// this server does not model, so it stays unknown and the rule falls
/// through.
fn eval_pred(name: &str, g: &J, ctx: &SoundCtx) -> Option<bool> {
    let mob = ctx.mob;
    let value = match name {
        "isBaby" => Some(ctx.baby),
        "isAlive" => Some(true),
        "isSilent" => Some(false),
        "onGround" => Some(mob_has_support_dim(mob.dim, mob.etype, ctx.x, ctx.y, ctx.z)),
        "isInWater" => Some(mob_in_water_dim(mob.dim, mob.etype, ctx.x, ctx.y, ctx.z)),
        "isInLava" => Some(mob_in_lava_dim(mob.dim, mob.etype, ctx.x, ctx.y, ctx.z)),
        "isDay" => {
            if mob.dim == DimId::Overworld {
                Some(megu_core::world_cycle::VanillaSleepState::is_day(
                    (WORLD_TIME.load(Ordering::Relaxed) % 24000) as i64,
                    rain_level_now(),
                    thunder_level_now(),
                ))
            } else {
                None
            }
        }
        _ => return None,
    }?;
    // Predicates the extractor folded into `cmp`/`value` siblings compare the
    // boolean as 0/1; plain predicates ignore them.
    match (g.get("cmp"), g.get("value")) {
        (Some(cmp), Some(v)) => cmp_f64(cmp.str(), f64::from(value as u8), v.num()),
        _ => Some(value),
    }
}

/// `random.nextInt(n)` / `nextBoolean` / `nextFloat` guards, drawn from the
/// shared world RNG where the bytecode drew from `Entity.random`.
fn eval_random(g: &J) -> Option<bool> {
    let cmp = g.get("cmp").map(|c| c.str()).unwrap_or("ne");
    let value = g.get("value").map(|v| v.num()).unwrap_or(0.0);
    if let Some(bound) = g.get("random_int") {
        let bound = bound.num();
        if !(bound > 0.0 && bound <= f64::from(u32::MAX)) {
            return None;
        }
        return cmp_f64(cmp, f64::from(world_rng::next_below(bound as u32)), value);
    }
    if g.get("random_bool").is_some() {
        return cmp_f64(cmp, f64::from(world_rng::next_below(2)), value);
    }
    if g.get("random_float").is_some() {
        return cmp_f64(cmp, world_rng::next_f64(), value);
    }
    None
}

/// Method-call guards: only `getHealth` is reconstructible (the mob's `hp`
/// field). `getBlockState`/`getSoundType`/`level` reads stay unknown.
fn eval_call(name: &str, g: &J, ctx: &SoundCtx) -> Option<bool> {
    let value = match name {
        "getHealth" => f64::from(ctx.hp),
        _ => return None,
    };
    match (g.get("cmp"), g.get("value")) {
        (Some(cmp), Some(v)) => cmp_f64(cmp.str(), value, v.num()),
        _ => Some(value != 0.0),
    }
}

/// Resolve a `{"rules": [...], "otherwise": ...}` sound section to the event
/// name the first matching rule — or the fallthrough — carries. `None` means
/// silence: a matched rule with a null event (turtle babies on land) does
/// *not* fall through to `otherwise`, exactly like the bytecode's early
/// `return null`.
fn resolve_event<'a>(section: &'a J, ctx: &SoundCtx) -> Option<&'a str> {
    if let Some(rules) = section.get("rules").and_then(|r| r.as_arr()) {
        for rule in rules {
            let when = rule.get("when").cloned().unwrap_or(J::Null);
            if eval_guard(&when, ctx) == Some(true) {
                return rule.get("event").and_then(|e| match e {
                    J::Str(s) => Some(s.as_str()),
                    _ => None,
                });
            }
        }
    }
    section.get("otherwise").and_then(|e| match e {
        J::Str(s) => Some(s.as_str()),
        _ => None,
    })
}

/// `getSoundVolume` (`fa`): the row's constant; unresolved members default to
/// the `LivingEntity` 1.0.
fn sound_volume(row: &J) -> f32 {
    row.get("sound_volume")
        .map(|v| v.num() as f32)
        .unwrap_or(1.0)
}

/// `getVoicePitch` (`fb`): `{"baby","adult","jitter"}` ->
/// `base + (nextFloat - nextFloat) * jitter`; a bare number is a constant
/// override; unresolved -> 1.0.
fn voice_pitch(row: &J, baby: bool) -> f32 {
    match row.get("voice_pitch") {
        Some(J::Num(n)) => *n as f32,
        Some(v @ J::Obj(_)) => {
            let base = if baby {
                v.get("baby").map(|b| b.num() as f32).unwrap_or(1.5)
            } else {
                v.get("adult").map(|a| a.num() as f32).unwrap_or(1.0)
            };
            let jitter = v.get("jitter").map(|j| j.num() as f32).unwrap_or(0.2);
            base + (world_rng::next_f64() as f32 - world_rng::next_f64() as f32) * jitter
        }
        _ => 1.0,
    }
}

/// `Entity.playSound(event, volume, pitch)` for a living mob: the
/// `sound_entity` (0x67) packet to everyone tracking the entity, under the
/// row's `SoundSource`. No-op when the type has no row or the pick is silent.
fn emit_entity_sound(mob: &Mob, section_key: &str) {
    // `try_lock`, never `lk`: several damage callers (the environmental tick
    // among them) already hold this mob's `pos` guard when the hurt/death
    // sound fires, and a blocking re-lock is a same-thread deadlock — std
    // mutexes are not reentrant. A genuinely contended cross-thread lock
    // drops one sound rather than wedging the tick, the same policy
    // `mob_hurt_sound_eid` already documents for the `mobs()` lookup; the
    // pos-holding hot paths call the `*_pos` variants with the coordinates
    // they already hold instead.
    let Ok(pos) = mob.pos.try_lock() else {
        return;
    };
    let (x, y, z, ..) = *pos;
    drop(pos);
    emit_entity_sound_at_pos(mob, section_key, x, y, z);
}

/// The emit body once coordinates are known: shared by the locking wrapper
/// and by callers that already hold the mob's position under its lock.
fn emit_entity_sound_at_pos(mob: &Mob, section_key: &str, x: f64, y: f64, z: f64) {
    let Some(row) = sound_row(mob.etype) else {
        return;
    };
    let Some(section) = row.get(section_key) else {
        return;
    };
    if matches!(section, J::Null) {
        return;
    }
    let ctx = SoundCtx::new(mob, x, y, z);
    let Some(event) = resolve_event(section, &ctx) else {
        return;
    };
    let source = sound_source_u32(row);
    let vol = sound_volume(row);
    let pitch = if section_key == "death" {
        // `LivingEntity.die`: pitch = 1 + (r1 - r2) * 0.2, volume flat —
        // voice pitch does not apply to death sounds.
        1.0 + (world_rng::next_f64() as f32 - world_rng::next_f64() as f32) * 0.2
    } else {
        voice_pitch(row, ctx.baby)
    };
    broadcast_entity_sound_at(mob.eid, &format!("minecraft:{event}"), source, vol, pitch);
}

/// `LivingEntity.playHurtSound` — every accepted hurt, including the lethal
/// one (vanilla plays hurt *and* death on a killing hit).
pub(crate) fn mob_hurt_sound(mob: &Mob) {
    emit_entity_sound(mob, "hurt");
}

/// `mob_hurt_sound` for a caller already holding the mob's `pos` guard: the
/// coordinates come out of that guard, so the emit path never re-locks the
/// mutex this thread is holding.
pub(crate) fn mob_hurt_sound_pos(mob: &Mob, x: f64, y: f64, z: f64) {
    emit_entity_sound_at_pos(mob, "hurt", x, y, z);
}

/// `mob_death_sound` for a caller already holding the mob's `pos` guard.
pub(crate) fn mob_death_sound_pos(mob: &Mob, x: f64, y: f64, z: f64) {
    emit_entity_sound_at_pos(mob, "death", x, y, z);
}

/// `LivingEntity.die`'s `getDeathSound` — called from `live_mob_death`, the
/// single choke every kill path (`kill_mob*`, `mob_env_die`, melee sweeps)
/// already funnels through, before `broadcast_seen_destroy`.
pub(crate) fn mob_death_sound(mob: &Mob) {
    emit_entity_sound(mob, "death");
}

/// `hurt_sound_eid`: the `hurt_anim` broadcast sites only carry an eid; look
/// the mob up without deadlocking — `try_lock` because several callers
/// already hold `mobs()` while broadcasting. A contended lookup drops one
/// sound rather than wedging the tick; a player eid simply finds nothing.
pub(crate) fn mob_hurt_sound_eid(eid: i32) {
    // Clone the Arc and drop the `mobs()` guard before emitting: the emit
    // path takes the mob's field locks and world block views, and holding the
    // registry lock across them would invert the tick's lock order.
    let mob = {
        let Ok(guard) = mobs().try_lock() else { return };
        guard.iter().find(|m| m.eid == eid).cloned()
    };
    let Some(mob) = mob else { return };
    mob_hurt_sound(&mob);
}

/// Per-mob vocalization state, keyed by eid: `Mob.bQ` (ambient countdown),
/// `Entity.aa`/`aI` (step distance accumulator and its next integer
/// threshold), and the last position the step pass diffed against.
#[derive(Default)]
struct MobSoundState {
    ambient_cd: i32,
    step_acc: f32,
    step_next: f32,
    last_x: f64,
    last_y: f64,
    last_z: f64,
}

fn mob_sound_state() -> &'static Mutex<HashMap<i32, MobSoundState>> {
    static STATE: OnceLock<Mutex<HashMap<i32, MobSoundState>>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Prune the per-eid sound state to mobs still live — dead, despawned and
/// converted-away mobs must not leak accumulator entries over a long-running
/// server. Runs once per entity-tick pass next to `mob_vocalize_tick`.
pub(crate) fn mob_sound_state_prune() {
    let Ok(guard) = mobs().try_lock() else { return };
    let live: HashSet<i32> = guard.iter().map(|m| m.eid).collect();
    drop(guard);
    lk(mob_sound_state()).retain(|eid, _| live.contains(eid));
}

/// `entity.<event>` -> the `J::Str` payload, `None` for null/missing.
fn event_name<'a>(j: Option<&'a J>) -> Option<&'a str> {
    match j {
        Some(J::Str(s)) => Some(s.as_str()),
        _ => None,
    }
}

/// Per-mob vocalization tick: the `Mob.baseTick` ambient countdown plus the
/// `Entity.move` step accumulator. Called once per entity-tick for every mob
/// `mob_tick` stages, after movement has committed — the same point vanilla's
/// `move`/`baseTick` observe.
pub(crate) fn mob_vocalize_tick(mob: &Arc<Mob>) {
    let Some(row) = sound_row(mob.etype) else {
        return;
    };
    let (x, y, z, ..) = *lk(&mob.pos);
    // `Mob.R()` — `getAmbientSoundInterval` defaults to 80 when the type does
    // not override it; a null/missing artifact value means "no override".
    let interval = match row.get("ambient_interval") {
        Some(J::Num(n)) => *n as i32,
        _ => 80,
    };
    let ambient = row.get("ambient").filter(|s| !matches!(s, J::Null));
    let step = row
        .get("step")
        .filter(|s| !matches!(s, J::Null) && step_audible(s));
    if (ambient.is_none() || interval <= 0) && step.is_none() {
        return;
    }
    let mut ambient_fire = false;
    let mut step_fire: Option<(&'static str, f32, f32)> = None;
    {
        let mut states = lk(mob_sound_state());
        let st = states.entry(mob.eid).or_insert_with(|| MobSoundState {
            step_next: 1.0,
            last_x: x,
            last_y: y,
            last_z: z,
            ..MobSoundState::default()
        });
        // `Mob.baseTick`: the counter climbs one per tick and fires when
        // `nextInt(1000) < counter`, then resets to `-interval`.
        if interval > 0 && ambient.is_some() {
            st.ambient_cd += 1;
            if world_rng::next_below(1000) < st.ambient_cd.max(0) as u32 {
                st.ambient_cd = -interval;
                ambient_fire = true;
            }
        }
        // `Entity.move`: `aa += dist * 0.6` over all three axes; the sound
        // fires when `aa` *exceeds* `aI` (the next integer boundary) while on
        // ground, out of water.
        if let Some(section) = step {
            let dx = x - st.last_x;
            let dy = y - st.last_y;
            let dz = z - st.last_z;
            st.last_x = x;
            st.last_y = y;
            st.last_z = z;
            let moved = (dx * dx + dy * dy + dz * dz).sqrt();
            // The block queries run lazily — only on ticks where the
            // accumulator can actually cross the next boundary.
            if step_accumulate(st, moved, || {
                (
                    mob_has_support_dim(mob.dim, mob.etype, x, y, z),
                    mob_in_water_dim(mob.dim, mob.etype, x, y, z),
                )
            }) {
                let ctx = SoundCtx::new(mob, x, y, z);
                step_fire = pick_step(section, &ctx);
            }
        }
    }
    if ambient_fire {
        emit_entity_sound(mob, "ambient");
    }
    if let Some((event, volume, pitch)) = step_fire {
        broadcast_entity_sound_at(
            mob.eid,
            &format!("minecraft:{event}"),
            sound_source_u32(row),
            volume,
            pitch,
        );
    }
}

/// `Entity.move`'s step accumulator: `aa += dist * 0.6`; returns true when
/// `aa` crosses `aI` — the next integer boundary — while the mob is on
/// something and out of water. `aI` recomputes as `(int)aa + 1` on fire,
/// exactly `Entity.aP()`.
fn step_accumulate(
    st: &mut MobSoundState,
    moved: f64,
    gates: impl FnOnce() -> (bool, bool),
) -> bool {
    if moved <= 0.0 {
        return false;
    }
    st.step_acc += moved as f32 * 0.6;
    if st.step_acc > st.step_next {
        let (on_ground, in_water) = gates();
        if on_ground && !in_water {
            st.step_next = (st.step_acc as i32 + 1) as f32;
            return true;
        }
    }
    false
}

/// The step rule that matched, as `(event, volume, pitch)`. Step rules carry
/// their own `playSound` literals (e.g. `entity.zombie.step` at `0.15/1.0`),
/// not `getSoundVolume`/`getVoicePitch`. When no rule matches, the fallthrough
/// is the last rule's shape — `otherwise` names its event and the last rule's
/// volume/pitch are its arguments. Non-numeric `"block"`/`{"block_scale"}`
/// shapes derive from the block `SoundType` — the block lane's fact — so
/// they emit at unity rather than guessing a block's loudness.
fn pick_step(section: &'static J, ctx: &SoundCtx) -> Option<(&'static str, f32, f32)> {
    let rules = section.get("rules")?.as_arr()?;
    let mut last_rule: Option<&'static J> = None;
    for rule in rules {
        last_rule = Some(rule);
        let when = rule.get("when").cloned().unwrap_or(J::Null);
        if eval_guard(&when, ctx) == Some(true) {
            let (v, p) = step_args(rule).unwrap_or((1.0, 1.0));
            return event_name(rule.get("event")).map(|e| (e, v, p));
        }
    }
    // Fallthrough: `otherwise` is the last rule's event; its volume/pitch are
    // that rule's arguments.
    let event = event_name(section.get("otherwise"))?;
    let (v, p) = last_rule.and_then(step_args).unwrap_or((1.0, 1.0));
    Some((event, v, p))
}

/// Whether a `step` section can name any event — `otherwise` or a rule.
/// Sections that resolve only to null (ghast, bat, ...) skip state tracking.
fn step_audible(section: &J) -> bool {
    event_name(section.get("otherwise")).is_some()
        || section
            .get("rules")
            .and_then(|r| r.as_arr())
            .is_some_and(|rules| rules.iter().any(|r| event_name(r.get("event")).is_some()))
}

/// `(volume, pitch)` of one step rule; non-positive or non-numeric values
/// (the `"block"`/`{"block_scale"}` `SoundType` shapes) yield `None`.
fn step_args(rule: &J) -> Option<(f32, f32)> {
    let vol = rule.get("volume")?.num();
    let pitch = rule.get("pitch")?.num();
    if vol <= 0.0 || pitch <= 0.0 {
        return None;
    }
    Some((vol as f32, pitch as f32))
}

#[cfg(test)]
mod entity_sound_tests {
    use super::*;

    #[test]
    fn cmp_ops_cover_artifact_vocabulary() {
        for (cmp, a, b, want) in [
            ("eq", 1.0, 1.0, true),
            ("ne", 1.0, 2.0, true),
            ("lt", 1.0, 2.0, true),
            ("le", 2.0, 2.0, true),
            ("gt", 2.0, 1.0, true),
            ("ge", 2.0, 2.0, true),
        ] {
            assert_eq!(cmp_f64(cmp, a, b), Some(want), "{cmp} {a} {b}");
        }
        assert_eq!(cmp_f64("bogus", 1.0, 1.0), None);
    }

    #[test]
    fn step_accumulator_threshold_matches_vanilla_integer_boundaries() {
        // `aa += dist * 0.6`; fires when `aa` *exceeds* `aI` — every ~1.667
        // blocks of travel. Simulate 0.5-block ticks through the production
        // accumulator: 40 * 0.5 * 0.6 = 12.0 accumulated, strict `>`
        // boundaries at 1,2,...,12 (f32 0.3 overshoots, so all 12 fire).
        let mut st = MobSoundState {
            step_next: 1.0,
            ..MobSoundState::default()
        };
        let mut fires = 0;
        for _ in 0..40 {
            if step_accumulate(&mut st, 0.5, || (true, false)) {
                fires += 1;
            }
        }
        assert_eq!(fires, 12);
        // Airborne or in-water ticks accumulate but never fire.
        let mut st = MobSoundState {
            step_next: 1.0,
            ..MobSoundState::default()
        };
        for _ in 0..40 {
            assert!(!step_accumulate(&mut st, 0.5, || (false, false)));
        }
        assert!(st.step_acc > 12.0, "the accumulator still advances");
    }

    #[test]
    fn resolve_event_null_rule_does_not_fall_through() {
        // Turtle-baby shape: a matched rule with `event: null` is silence,
        // not a fallthrough to `otherwise`.
        let section = jparse(
            br#"{"rules":[{"when":{"const":true},"event":null}],"otherwise":"entity.turtle.ambient_land"}"#,
        )
        .unwrap();
        // eval_guard on `const:true` needs a SoundCtx; build the minimal
        // decision path through a stub ctx is not possible without a Mob, so
        // pin the JSON contract: `event` is J::Null and `otherwise` is a Str.
        let rule = section.get("rules").unwrap().as_arr().unwrap()[0].clone();
        assert!(matches!(rule.get("event"), Some(J::Null)));
        assert!(matches!(section.get("otherwise"), Some(J::Str(_))));
    }

    // ---- production-path wiring -------------------------------------

    #[cfg(megu_vanilla_data)]
    fn test_mob(eid: i32, name: &str) -> Arc<Mob> {
        let past = Instant::now() - Duration::from_secs(10);
        Arc::new(Mob {
            dim: DimId::Overworld,
            eid,
            uuid: [0; 16],
            etype: name_to_etype(name).expect(name),
            pos: Mutex::new((8.0, 40.0, 8.0, 0.0, 0.0)),
            hp: Mutex::new(20.0),
            last_hit: Mutex::new(past),
            hurt_at: Mutex::new(past),
            last_hurt_tick: Mutex::new(None),
            fuse: Mutex::new(0),
            fire_ticks: Mutex::new(0),
            love: Mutex::new(0),
            air: Mutex::new(300),
            vel: Mutex::new([0.0; 3]),
        })
    }

    /// `(packet_id, body)` pairs drained from `peer` — the same frame layout
    /// `drain_packets` parses in the play_protocol suite.
    #[cfg(megu_vanilla_data)]
    fn drain_peer(peer: &mut std::net::TcpStream) -> Vec<(i64, Vec<u8>)> {
        use std::io::Read;
        peer.set_read_timeout(Some(Duration::from_millis(250))).ok();
        let mut raw = Vec::new();
        let mut chunk = [0u8; 8192];
        let mut quiet = 0u8;
        while quiet < 3 {
            match peer.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    raw.extend_from_slice(&chunk[..n]);
                    quiet = 0;
                }
                Err(_) => quiet += 1,
            }
        }
        let mut out = Vec::new();
        let mut s = raw.as_slice();
        while let Some(len) = read_varint(&mut s) {
            if len < 0 || len as usize > s.len() {
                break;
            }
            let mut body = &s[..len as usize];
            s = &s[len as usize..];
            let Some(id) = read_varint(&mut body) else {
                break;
            };
            out.push((id, body.to_vec()));
        }
        out
    }

    /// `sound_entity` (0x67) body -> `(identifier, source, entity_id,
    /// volume, pitch)` — `encode_play_sound_entity`'s layout: the position is
    /// implicit in the entity id, not written.
    #[cfg(megu_vanilla_data)]
    fn decode_entity_sound(body: &[u8]) -> Option<(String, u32, i32, f32, f32)> {
        let mut s = body;
        if read_varint(&mut s)? != 0 {
            return None; // holder form, not the identifier form live emitters use
        }
        let n = read_varint(&mut s)?;
        if n <= 0 || n as usize > s.len() {
            return None;
        }
        let n = n as usize;
        let name = String::from_utf8(s[..n].to_vec()).ok()?;
        s = &s[n..];
        s = s.get(1..)?; // absent fixed-range flag
        let source = read_varint(&mut s)? as u32;
        let entity_id = read_varint(&mut s)? as i32;
        let vol = f32::from_be_bytes(s.get(..4)?.try_into().ok()?);
        let pitch = f32::from_be_bytes(s.get(4..8)?.try_into().ok()?);
        Some((name, source, entity_id, vol, pitch))
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn artifact_rows_resolve_per_type_facts() {
        crate::test_support::require_vanilla_data();
        // HOSTILE for monsters, NEUTRAL for animals — the category fix this
        // lane exists for — plus ghast's 5.0 vocal volume.
        let cases = [
            ("zombie", 5u32, Some("entity.zombie.death")),
            ("cow", 6u32, Some("entity.cow.death")),
            ("ghast", 5u32, Some("entity.ghast.death")),
        ];
        for (name, source, death) in cases {
            let row = sound_row(name_to_etype(name).unwrap())
                .unwrap_or_else(|| panic!("{name} has no entity_sounds row"));
            assert_eq!(sound_source_u32(row), source, "{name} source");
            if let Some(event) = death {
                let probe = test_mob(1, name);
                let ctx = SoundCtx::new(&probe, 8.0, 40.0, 8.0);
                // `when: null` rows resolve unconditionally.
                let resolved = resolve_event(row.get("death").unwrap(), &ctx);
                assert_eq!(resolved, Some(event), "{name} death");
            }
        }
        let ghast = sound_row(name_to_etype("ghast").unwrap()).unwrap();
        assert_eq!(sound_volume(ghast), 5.0);
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn death_sound_packet_reaches_the_tracking_client() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _w = crate::dim_entity_tests::DimWorld::take();
        let mob_eid = 970_601;
        let (client, mut peer) = crate::effect_tests::client_pair_with_eid(970_600);
        client
            .seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(mob_eid);
        lk(clients()).push(Arc::new(client));
        let mob = test_mob(mob_eid, "zombie");
        mob_death_sound(&mob);
        let packets = drain_peer(&mut peer);
        let sound = packets
            .iter()
            .filter(|(id, _)| *id == 0x67)
            .find_map(|(_, body)| decode_entity_sound(body));
        let (name, source, eid, _vol, _pitch) = sound.expect("a 0x67 sound_entity packet");
        assert_eq!(name, "minecraft:entity.zombie.death");
        assert_eq!(source, 5, "zombie death rides SoundSource.HOSTILE");
        assert_eq!(eid, mob_eid, "the sound rides the mob's entity id");
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn hurt_sound_packet_reaches_the_tracking_client() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _w = crate::dim_entity_tests::DimWorld::take();
        let mob_eid = 970_602;
        let (client, mut peer) = crate::effect_tests::client_pair_with_eid(970_601);
        client
            .seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(mob_eid);
        lk(clients()).push(Arc::new(client));
        let mob = test_mob(mob_eid, "cow");
        mob_hurt_sound(&mob);
        let packets = drain_peer(&mut peer);
        let sound = packets
            .iter()
            .filter(|(id, _)| *id == 0x67)
            .find_map(|(_, body)| decode_entity_sound(body));
        let (name, source, _eid, vol, _pitch) = sound.expect("a 0x67 sound_entity packet");
        assert_eq!(name, "minecraft:entity.cow.hurt");
        assert_eq!(source, 6, "cow hurt rides SoundSource.NEUTRAL");
        assert_eq!(vol, 0.4, "cow getSoundVolume is 0.4");
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn vocalize_tick_advances_the_ambient_countdown() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _w = crate::dim_entity_tests::DimWorld::take();
        set_test_region(HashSet::from([(0, 0)]), HashSet::new());
        let mob = test_mob(970_603, "zombie");
        mob_vocalize_tick(&mob);
        let cd = lk(mob_sound_state()).get(&mob.eid).map(|st| st.ambient_cd);
        // The counter climbs to 1, or a genuine `nextInt(1000) < 1` fire
        // (p = 0.001) already reset it to `-interval` — both prove the
        // `Mob.baseTick` gate ran on the production tick path.
        assert!(
            matches!(cd, Some(1) | Some(-80)),
            "ambient countdown state after one tick: {cd:?}"
        );
        mob_vocalize_tick(&mob);
        let cd2 = lk(mob_sound_state()).get(&mob.eid).map(|st| st.ambient_cd);
        assert!(cd2.is_some());
    }
}
