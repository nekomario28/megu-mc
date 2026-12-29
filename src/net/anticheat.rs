// Anti-cheat foundation: the server decides the limits, the operator only switches things.
//
// `server.toml` has four anti-cheat keys: `antixray`, `antifullbright`,
// `hide_underground` and `check_ops`. The movement, fall and placement checks are always on (only
// `MEGU_ANTICHEAT=off`, meant for tests and development, turns them off). Every
// threshold is a constant here, derived from vanilla 1.21.1 movement physics, and is
// scaled per player, per packet, from state the server already owns: attributes
// (`movement_speed`, `jump_strength`, `gravity`, `step_height`, `flying_speed`, ...),
// effects, enchantments, elytra/riptide, game mode and the velocity the server itself
// sent. A mod that changes any of those through the server (attribute map, effects,
// `SetEntityMotion`, teleports) changes the limits with it; a modifier we cannot read
// makes the limits more lenient, never stricter.
//
// Every flag raises a violation level (VL) that decays over time. A failed check is
// corrected (the placement is cancelled, the player is pulled back, the fall is
// applied) and never kicks, so a false positive costs one rubber-band. Operators get an
// alert in chat.
//
// Hooks for server-side code that moves players on purpose: [`note_server_velocity`]
// (called for every `SetEntityMotion` the server sends), [`expect_motion`],
// [`expect_teleport`], [`grant_grace`] and [`note_explosion`].
pub(crate) use super::*;
pub(crate) use megu_server_net::anticheat::*;

static AC_CONFIG: std::sync::RwLock<Option<Arc<AcConfig>>> = std::sync::RwLock::new(None);
static AC_ANTI_XRAY: AtomicBool = AtomicBool::new(true);
static AC_ANTI_FULLBRIGHT: AtomicBool = AtomicBool::new(true);
static AC_ANTI_XRAY_UNDERGROUND: AtomicBool = AtomicBool::new(true);

/// Swap in new settings (boot and `/anticheat reload`).
pub(crate) fn ac_install(config: AcConfig) {
    AC_ANTI_XRAY.store(config.anti_xray, Ordering::Relaxed);
    AC_ANTI_FULLBRIGHT.store(config.anti_fullbright, Ordering::Relaxed);
    AC_ANTI_XRAY_UNDERGROUND.store(config.hide_underground, Ordering::Relaxed);
    for note in &config.notes {
        eprintln!("{note}");
    }
    eprintln!("[anticheat] {}", config.summary());
    *AC_CONFIG.write_unpoison() = Some(Arc::new(config));
}

fn ac_config() -> Arc<AcConfig> {
    if let Some(c) = AC_CONFIG.read_unpoison().as_ref() {
        return c.clone();
    }
    Arc::new(ac_unbooted_default())
}

/// Before `server_config::boot` (tool modes, and the in-process test servers) the checks
/// stay off so existing fixtures keep their behaviour; anti-xray keeps its old default
/// and anti-fullbright stays off so existing light fixtures see the real light.
fn ac_unbooted_default() -> AcConfig {
    AcConfig {
        preset: if cfg!(test) {
            AcPreset::Off
        } else {
            AcPreset::Standard
        },
        anti_xray: std::env::var("MEGU_ANTI_XRAY")
            .map(|v| ac_env_bool(&v))
            .unwrap_or(false),
        anti_fullbright: std::env::var("MEGU_ANTI_FULLBRIGHT")
            .map(|v| ac_env_bool(&v))
            .unwrap_or(false),
        // Same fixture rule as anti-fullbright: tests keep byte-identical chunks
        // unless a fixture opts the occlusion in explicitly.
        hide_underground: std::env::var("MEGU_ANTI_XRAY_UNDERGROUND")
            .map(|v| ac_env_bool(&v))
            .unwrap_or(false),
        ..AcConfig::default()
    }
}

fn ac_booted() -> bool {
    AC_CONFIG.read().map(|c| c.is_some()).unwrap_or(false)
}

/// Read on the chunk-encode hot path: one relaxed load.
pub(crate) fn ac_anti_xray_enabled() -> bool {
    #[cfg(test)]
    if let Some(v) = TEST_XRAY.with(|c| c.get()) {
        return v;
    }
    if !ac_booted() {
        static UNBOOTED: OnceLock<bool> = OnceLock::new();
        return *UNBOOTED.get_or_init(|| ac_unbooted_default().anti_xray);
    }
    AC_ANTI_XRAY.load(Ordering::Relaxed)
}

/// Read when block light is built for a chunk.
pub(crate) fn ac_anti_fullbright_enabled() -> bool {
    #[cfg(test)]
    if let Some(v) = TEST_FULLBRIGHT.with(|c| c.get()) {
        return v;
    }
    if !ac_booted() {
        static UNBOOTED: OnceLock<bool> = OnceLock::new();
        return *UNBOOTED.get_or_init(|| ac_unbooted_default().anti_fullbright);
    }
    AC_ANTI_FULLBRIGHT.load(Ordering::Relaxed)
}

/// Whether the surface player's chunk lane occludes deep sections: the section
/// mask is part of anti-xray, so `antixray = false` turns it off too. Read on
/// the per-player lane decision, not per section.
pub(crate) fn ac_underground_occlusion_enabled() -> bool {
    #[cfg(test)]
    if let Some(v) = TEST_UNDERGROUND.with(|c| c.get()) {
        return v && ac_anti_xray_enabled();
    }
    if !ac_booted() {
        static UNBOOTED: OnceLock<bool> = OnceLock::new();
        let on = *UNBOOTED.get_or_init(|| ac_unbooted_default().hide_underground);
        return ac_anti_xray_enabled() && on;
    }
    ac_anti_xray_enabled() && AC_ANTI_XRAY_UNDERGROUND.load(Ordering::Relaxed)
}

#[cfg(test)]
thread_local! {
    static TEST_XRAY: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    static TEST_FULLBRIGHT: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    static TEST_UNDERGROUND: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Per-thread override so a test can flip the anti-xray master switch without
/// changing what concurrent tests see; `None` restores the configured default.
#[cfg(all(test, any(megu_vanilla_data, feature = "create-offload")))]
pub(crate) fn ac_test_set_anti_xray(on: Option<bool>) {
    TEST_XRAY.with(|c| c.set(on));
}

/// Per-thread override so a light test does not change what concurrent tests see.
#[cfg(all(test, megu_vanilla_data))]
pub(crate) fn ac_test_set_anti_fullbright(on: Option<bool>) {
    TEST_FULLBRIGHT.with(|c| c.set(on));
}

/// Per-thread override so an occlusion test does not change what concurrent
/// tests see; `None` restores the configured default.
#[cfg(all(test, megu_vanilla_data))]
pub(crate) fn ac_test_set_underground_occlusion(on: Option<bool>) {
    TEST_UNDERGROUND.with(|c| c.set(on));
}

#[cfg(test)]
static TEST_PRESETS: Mutex<Vec<(String, AcPreset)>> = Mutex::new(Vec::new());

/// Tests run many players against one in-process server; a per-name preset keeps an
/// anti-cheat fixture from changing what concurrent fixtures see.
#[cfg(all(test, any(megu_vanilla_data, feature = "create-offload", feature = "mod-suite")))]
pub(crate) fn ac_test_set_player_preset(name: &str, preset: AcPreset) {
    let mut v = TEST_PRESETS.lock_unpoison();
    v.retain(|(n, _)| !n.eq_ignore_ascii_case(name));
    v.push((name.to_owned(), preset));
}

fn ac_preset_for(name: &str) -> AcPreset {
    let _ = name; // only the test override is per name; exemptions live in `exemption`
    #[cfg(test)]
    if let Some((_, p)) = TEST_PRESETS
        .lock_unpoison()
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
    {
        return *p;
    }
    ac_config().preset
}

// ---------- check registry ----------

fn ac_attribute_known(name: &str) -> bool {
    attr_key_id(name).is_some()
}

/// Effects this module models (zero-based client ids) or that cannot move a player.
fn ac_effect_known(id: i32) -> bool {
    id == HUNGER_EFFECT || (0..=38).contains(&id)
}

fn ac_block_name(state: u32) -> &'static str {
    crate::block_registry::breg()
        .map(|reg| reg.name_of(state))
        .unwrap_or("")
}


fn ac_capture(me: &Client, (x, y, z): (f64, f64, f64)) -> AcMoverState {
    let mut s = AcMoverState::vanilla();
    if let Some(map) = attrs().get_player(&me.name) {
        for (name, value) in map {
            let v = *value;
            if !v.is_finite() {
                s.unknown_modifiers = true;
                continue;
            }
            match name.trim_start_matches("minecraft:") {
                "generic.movement_speed" => s.movement_speed = v,
                "generic.jump_strength" => s.jump_strength = v,
                "generic.gravity" => s.gravity = v,
                "generic.step_height" => s.step_height = v,
                "generic.flying_speed" => s.flying_speed = v,
                other if !ac_attribute_known(other) => s.unknown_modifiers = true,
                _ => {}
            }
        }
    }
    for e in me.effs.lock_unpoison().iter() {
        let level = e.amp + 1;
        match e.id {
            0 => s.speed_level = s.speed_level.max(level),
            7 => s.jump_level = s.jump_level.max(level),
            24 => s.levitation_level = s.levitation_level.max(level),
            29 => s.dolphins_grace = true,
            id if !ac_effect_known(id) => s.unknown_modifiers = true,
            _ => {}
        }
    }
    let (soul_speed_lvl, has_riptide) = {
        let inv = me.inv_guard();
        let held = me.held.get();
        let mut soul_lvl = 0;
        if let Some((_, _, comps)) = inv.get(&8) {
            s.depth_strider = enchant_level(comps, 7);
            soul_lvl = enchant_level(comps, 35);
        }
        let riptide = [36 + held, 45]
            .iter()
            .filter_map(|slot| inv.get(slot))
            .any(|(_, _, comps)| enchant_level(comps, 31) > 0);
        (soul_lvl, riptide)
    };
    s.gliding = me.fall_fly.get();
    s.game_mode = me.gm.get();
    let dim = *me.dim_guard();
    let (bx, bz) = (x.floor() as i32, z.floor() as i32);
    let mut in_water = false;
    let mut on_soul_block = false;
    for dy in [-1.0f64, 0.0, 1.0] {
        let raw_name = ac_block_name(
            block_at_loaded_dim(dim, bx, (y + dy).floor() as i32, bz).unwrap_or(0),
        );
        if !raw_name.is_empty() && !raw_name.starts_with("minecraft:") {
            s.mod_transport = true;
            s.unknown_modifiers = true;
        }
        let name = raw_name.trim_start_matches("minecraft:");
        if dy < 0.5 && name.contains("ice") {
            s.slippery = true;
        }
        if dy < 0.5 && (name == "soul_sand" || name == "soul_soil") {
            on_soul_block = true;
        }
        if name == "slime_block" || name.ends_with("_bed") || name == "honey_block" {
            s.bouncy = true;
        }
        if dy > -0.5 && (name == "water" || name == "lava" || name == "bubble_column") {
            s.in_fluid = true;
            if name == "water" || name == "bubble_column" {
                in_water = true;
            }
        }
    }
    let is_overworld_rain = dim == DimId::Overworld && RAINING.load(Ordering::Relaxed) > 0;
    s.riptide = ac_riptide_active(has_riptide, in_water, is_overworld_rain);
    s.soul_speed = ac_soul_speed_effective(soul_speed_lvl, on_soul_block);
    // Under the feet for a step or two: slime/beds bounce from below; modded blocks
    // (belts/elevators/contraptions) keep generous transport allowance.
    let below = ac_block_name(
        block_at_loaded_dim(dim, bx, (y - 2.0).floor() as i32, bz).unwrap_or(0),
    );
    if !below.is_empty() && !below.starts_with("minecraft:") {
        s.mod_transport = true;
        s.unknown_modifiers = true;
    }
    if below.ends_with("slime_block") || below.ends_with("_bed") {
        s.bouncy = true;
    }
    s
}


/// Bound on the lag-compensation rewind registry: unknown eids never grow
/// it past this, and `ac_forget` drops departed entries.
const MAX_AC_REWIND_ENTRIES: usize = 512;


/// Record one entity AABB snapshot for lag-compensated reach validation.
fn ac_record_hitbox(eid: i32, tick: u64, aabb: megu_core::bvh::Aabb3) {
    let mut map = ac_rewinds();
    if !map.contains_key(&eid) && map.len() >= MAX_AC_REWIND_ENTRIES {
        return;
    }
    map.entry(eid)
        .or_default()
        .record(tick, aabb);
}

/// Monotonic milliseconds for the transaction queue — only the *relative*
/// ages matter, so an arbitrary epoch is fine.
fn ac_now_ms() -> u64 {
    static T0: OnceLock<Instant> = OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn ac_with_player<R>(me: &Client, f: impl FnOnce(&mut PlayerAc) -> R) -> R {
    let mut map = ac_players();
    let entry = map.entry(me.eid).or_insert_with(|| PlayerAc::new(&me.name));
    f(entry)
}

/// After leaving creative or spectator the player may still be flying or falling from a
/// height they reached legally; the checks wait this long before judging them again.
const GAME_MODE_GRACE: Duration = Duration::from_secs(3);

/// Why a player is not checked right now, if they are not. Evaluated on every packet, so
/// switching game mode or op status takes effect immediately.
pub(crate) fn ac_exemption(me: &Client) -> Option<&'static str> {
    let c = ac_config();
    if c.exempt.iter().any(|n| n.eq_ignore_ascii_case(&me.name)) {
        return Some("exempt list");
    }
    if !c.check_ops && player_is_admin(&me.name) {
        return Some("operator");
    }
    let gm = me.gm.get();
    let now = Instant::now();
    let in_grace = ac_with_player(me, |ac| {
        if ac.last_game_mode != Some(gm) {
            let was_free = matches!(ac.last_game_mode, Some(1 | 3));
            ac.last_game_mode = Some(gm);
            if was_free && !matches!(gm, 1 | 3) {
                ac.game_mode_grace_until = Some(now + GAME_MODE_GRACE);
                // Judge the next move from wherever the player is, with full credit.
                ac.moves.fresh = true;
                ac.nofall_reported = false;
            }
        }
        ac.game_mode_grace_until.is_some_and(|t| now < t)
    });
    match gm {
        1 => Some("creative"),
        3 => Some("spectator"),
        _ if in_grace => Some("game mode change"),
        _ => None,
    }
}

/// The preset the checks use for this player now: `off` while exempt.
fn ac_checked_preset(me: &Client) -> AcPreset {
    if ac_exemption(me).is_some() {
        AcPreset::Off
    } else {
        ac_preset_for(&me.name)
    }
}

/// The connection is gone.
pub(crate) fn ac_forget(eid: i32) {
    let mut sessions = player_sessions();
    sessions.ac_players.remove(&eid);
    sessions.ac_rtts.remove(&eid);
    sessions.ac_rewinds.remove(&eid);
}

// ---------- hooks for server-side motion (mods, knockback, explosions, teleports) ----------

/// The server told entity `eid` to move with velocity `v` (blocks/tick). Called from
/// `send_packet` for every `SetEntityMotion`, so knockback, launches and anything a mod
/// does through the server are allowed for without the caller knowing about anti-cheat.
pub(crate) fn ac_note_server_velocity(eid: i32, v: [f64; 3]) {
    let mut map = ac_players();
    let Some(p) = map.get_mut(&eid) else { return };
    let h = v[0].hypot(v[2]);
    // Air drag 0.91/tick: a horizontal push travels at most v / (1 - 0.91) = 11.1 v.
    let rise = if v[1] > 0.0 {
        v[1] * v[1] / (2.0 * DEFAULT_GRAVITY) + v[1] * 2.0
    } else {
        0.0
    };
    let fall = if v[1] < 0.0 { -v[1] * 12.0 } else { 0.0 };
    p.moves
        .grant([h * 12.0 + 0.5, rise + 0.5, fall], Instant::now());
    // v2: the velocity grant is a pending transaction until the client
    // echoes progress past it, and an `AcModGrantToken` widens the strict
    // 1-tick envelope by exactly the declared velocity — no blanket
    // exemption needed for knockback, launches or mod carriers.
    p.v2.tx.issue(
        megu_core::anticheat_v2::TxKind::VelocityGrant,
        ac_now_ms(),
    );
    p.v2.grant = Some(megu_core::anticheat_v2::AcModGrantToken::new(v, 40));
}

/// The client echoed a server transaction id (teleport confirm): folds the
/// true round-trip into the EWMA estimate and drains every earlier grant.
pub(crate) fn ac_note_tx_confirm(me: &Client, wire_id: i64) {
    if wire_id < 0 {
        return;
    }
    let now_ms = ac_now_ms();
    let confirmed = ac_with_player(me, |p| {
        p.v2.tx.expire(now_ms, 5_000);
        p.v2.tx.note_echo(wire_id as u64, now_ms)
    });
    if let Some(ms) = confirmed {
        ac_note_player_rtt_ms(me.eid, ms.min(u64::from(u32::MAX)) as u32);
    }
}

/// A transaction with a wire id the client will echo — the teleport
/// confirmation id a prepared/setback teleport already carries.
pub(crate) fn ac_note_tx_grant(eid: i32, wire_id: i64, kind: megu_core::anticheat_v2::TxKind) {
    if wire_id < 0 {
        return;
    }
    if let Some(p) = ac_players()
        .get_mut(&eid)
    {
        p.v2.tx.note_grant(wire_id as u64, kind, ac_now_ms());
    }
}

/// Public hook: server-side code is about to move this player by `v` blocks/tick.
pub(crate) fn ac_expect_motion(eid: i32, v: [f64; 3]) {
    ac_note_server_velocity(eid, v);
}

/// Public hook for Create contraptions, belts, elevators, and any modded carrier:
/// grants exact rigid-carry motion credit `[dx, dy, dz]` AND marks the player as
/// supported for NoFall for 250 ms so smooth riding never rubber-bands or deals false
/// fall damage, while still blocking real teleports.
pub(crate) fn ac_note_carried_motion(eid: i32, delta: [f64; 3]) {
    if !delta.iter().all(|v| v.is_finite()) {
        return;
    }
    let mut map = ac_players();
    let Some(p) = map.get_mut(&eid) else { return };
    let now = Instant::now();
    let h = delta[0].hypot(delta[2]) + 0.25;
    let up = delta[1].max(0.0) + 0.25;
    let down = (-delta[1]).max(0.0) + 0.25;
    p.moves.grant([h, up, down], now);
    p.moves.carried_until = Some(now + Duration::from_millis(250));
    p.v2.grant = Some(megu_core::anticheat_v2::AcModGrantToken::new(
        [delta[0].abs() + 0.25, delta[1].abs() + 0.25, delta[2].abs() + 0.25],
        5,
    ));
}

/// The server placed the player somewhere: refill credit from the new position.
pub(crate) fn ac_expect_teleport(eid: i32) {
    if let Some(p) = ac_players().get_mut(&eid) {
        p.moves.fresh = true;
        // v2: mark a teleport transaction pending — its high-bit id can
        // never collide with a real wire id, and any later client echo
        // drains it in order.
        p.v2.tx.issue(
            megu_core::anticheat_v2::TxKind::Teleport,
            ac_now_ms(),
        );
    }
}

/// Public hook: skip movement checks for `for_time` (custom abilities, cutscenes).
#[cfg(feature = "create-offload")]
pub(crate) fn ac_grant_grace(eid: i32, for_time: Duration) {
    if let Some(p) = ac_players().get_mut(&eid) {
        p.moves.grace_until = Some(Instant::now() + for_time);
    }
}

/// An explosion's knockback is computed client-side from the explosion packet.
pub(crate) fn ac_note_explosion(dim: DimId, pos: [f64; 3], power: f64) {
    let targets: Vec<(i32, (f64, f64, f64))> = client_snapshot()
        .iter()
        .filter_map(|c| {
            let t = *c.transform.lock_unpoison();
            (t.dim == dim).then_some((c.eid, (t.pos.0, t.pos.1, t.pos.2)))
        })
        .collect();
    ac_note_explosion_for(pos, power, &targets);
}

/// The same, for callers that already hold a snapshot of the players in range.
fn ac_note_explosion_for(pos: [f64; 3], power: f64, targets: &[(i32, (f64, f64, f64))]) {
    let reach = (power * 2.0).max(1.0);
    for &(eid, (x, y, z)) in targets {
        let d = ((x - pos[0]).powi(2) + (y - pos[1]).powi(2) + (z - pos[2]).powi(2)).sqrt();
        if d < reach {
            let push = (1.0 - d / reach) * 2.5;
            ac_note_server_velocity(eid, [push, push, push]);
        }
    }
}


pub(crate) fn ac_lag_comp() -> &'static Mutex<LagCompensationState> {
    &server_stores_root().ac_lag_comp
}

/// Feed the measured tick-body cost into lag compensation; called once per
/// tick from the tick loop. The value is milliseconds of work, not the period.
pub(crate) fn ac_note_server_tick_ms(tick_ms: u32) {
    ac_lag_comp().lock_unpoison().note_tick(tick_ms);
}

/// The last tick cost the tick loop reported; 0 means "no ticks measured yet"
/// which reads as healthy, so an unwired server keeps the strict envelope.
pub(crate) fn ac_last_tick_ms() -> u32 {
    ac_lag_comp().lock_unpoison().last_tick_ms
}

/// `base_max_speed` as the movement check should treat it right now: exact
/// `base_max_speed` when `tick_ms <= 55` and `player_rtt_ms <= 150`, up to
/// `MAX_LAG_COMP_MULTIPLIER`x during a transient tick spike or latency burst,
/// and strict again once spikes run longer than the bounded window.
pub(crate) fn ac_effective_speed_allowance(
    base_max_speed: f64,
    tick_ms: u32,
    player_rtt_ms: u32,
) -> f64 {
    ac_lag_comp()
        .lock_unpoison()
        .effective_speed_allowance(base_max_speed, tick_ms, player_rtt_ms)
}

/// Server-measured round-trip per player, keyed by entity id. Populated by
/// `ac_note_player_rtt_ms` (keepalive wiring); absent means quiet, not zero-lat.

/// Record a player's measured round-trip (ms) for lag compensation.
pub(crate) fn ac_note_player_rtt_ms(eid: i32, rtt_ms: u32) {
    ac_rtts().insert(eid, rtt_ms);
}

/// Maximum extra `burst_ticks` granted for client-reported KeepAlive RTT.

pub(crate) fn ac_player_rtt_ms(eid: i32) -> u32 {
    ac_rtts()
        .get(&eid)
        .copied()
        .unwrap_or(0)
}

// ---------- flags, VL, alerts ----------

/// Send one alert line to every operator except the flagged player.
fn ac_notify_ops(me: &Client, line: &str) {
    let packet = system_chat(line);
    for op in client_snapshot() {
        if op.eid != me.eid && player_is_admin(&op.name) {
            if let Ok(mut sock) = op.sock.lock() {
                let _ = send_packet(&mut sock, 0x6c, packet.clone());
            }
        }
    }
}

/// Record a failed check. Returns `true` when the server should correct the action.
fn ac_flag(me: &Client, check: AcCheckId, amount: f64, detail: &str) -> bool {
    let preset = ac_preset_for(&me.name);
    let Some(policy) = ac_policy(check, preset) else {
        return false;
    };
    let config = ac_config();
    let now = Instant::now();
    let (vl, alert) = ac_with_player(me, |p| {
        let i = check.index();
        let vl = p.decayed_vl(check, now, policy.decay_per_sec) + amount;
        p.vl[i] = vl;
        p.vl_at[i] = Some(now);
        p.flags[i] += 1;
        let alert = p.alert_at[i]
            .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(2));
        if alert {
            p.alert_at[i] = Some(now);
        }
        (vl, alert)
    });
    if alert {
        let line = format!(
            "[AC] {} failed {} ({detail}) VL {:.1}, {}",
            me.name,
            check.name(),
            vl,
            format!("{:?}", ac_action(check)).to_lowercase()
        );
        eprintln!("[anticheat] {line}");
        if config.alerts {
            ac_notify_ops(me, &line);
        }
    }
    true
}

pub(crate) fn ac_violation_level(eid: i32, check: AcCheckId) -> f64 {
    let map = ac_players();
    let Some(p) = map.get(&eid) else { return 0.0 };
    let decay = ac_policy(check, ac_preset_for(&p.name))
        .map(|p| p.decay_per_sec)
        .unwrap_or(0.0);
    p.decayed_vl(check, Instant::now(), decay)
}

#[cfg(all(test, any(megu_vanilla_data, feature = "create-offload")))]
pub(crate) fn ac_flag_count(eid: i32, check: AcCheckId) -> u64 {
    ac_players()
        .get(&eid)
        .map(|p| p.flags[check.index()])
        .unwrap_or(0)
}

// ---------- melee attack ----------


fn ac_entity_interaction_reach(me: &Client) -> f64 {
    let base_range = attr_of(&format!("p:{}", me.name), "player.entity_interaction_range");
    ac_entity_interaction_reach_for(me.gm.get() == 1, base_range)
}

pub(crate) fn ac_check_attack(me: &Client, dim: DimId, target: [f64; 3], target_eid: i32) -> bool {
    if ac_policy(AcCheckId::Attack, ac_checked_preset(me)).is_none() {
        return true;
    }
    let now = Instant::now();
    let clicks = ac_with_player(me, |p| attack_click_window(&mut p.attack_clicks, now));
    if clicks > 25 {
        ac_flag(me, AcCheckId::Attack, 1.0, "more than 25 attacks per second");
    }
    let (x, y, z, yaw, pitch, _) = *me.pos_guard();
    // Canonical pose-aware eye: a crawling or sneaking attacker aims from
    // 0.40/1.27, not a hardcoded standing 1.62.
    let eye = [x, client_eye_y(me, dim, x, y, z), z];
    // v2 behavioural channels — AutoClicker cadence + KillAura yaw snaps,
    // notify evidence exactly like the killaura pass below.
    let v2_flag = ac_with_player(me, |p| {
        let mut out = None;
        if let Some(prev) = p.v2.last_attack_at {
            out = p.v2.cusum.note_click_interval(
                now.saturating_duration_since(prev).as_secs_f64(),
            );
        }
        if let Some(prev_yaw) = p.v2.last_attack_yaw {
            let d = (yaw - prev_yaw).abs() % 360.0;
            let d = if d > 180.0 { 360.0 - d } else { d };
            if out.is_none() {
                out = p.v2.cusum.note_yaw_delta(f64::from(d));
            }
        }
        p.v2.last_attack_at = Some(now);
        p.v2.last_attack_yaw = Some(yaw);
        out
    });
    if let Some(flag) = v2_flag {
        ac_flag(me, AcCheckId::Attack, 1.5, &format!("v2 behavioural {flag:?}"));
    }
    // v2 lag-compensated rewind: NaN-safely test the attack ray against
    // the victim's rewind-interpolated, RTT-fattened box — judged on the
    // *pre-attack* history, then the new position is recorded. Uses the
    // player's live `player.entity_interaction_range` (5.0 floor in Creative)
    // plus 1.0 server tolerance so creative and attribute reach bonuses stay
    // intact instead of tripping a hardcoded 3.6 cap.
    let ac_max_reach = ac_entity_interaction_reach(me);
    let tick = TICK_IDX.load(Ordering::Relaxed);
    let rtt_tol = (ac_player_rtt_ms(me.eid) as f32 / 1000.0 * 3.0).clamp(0.05, 0.5);
    let rewind_miss = {
        let map = ac_rewinds();
        map.get(&target_eid).is_some_and(|buf| {
            // One sample cannot rewind; two or more give a real verdict.
            buf.len() >= 2
                && buf
                    .verify_ray_reach(
                        eye,
                        [
                            target[0] - eye[0],
                            target[1] - eye[1],
                            target[2] - eye[2],
                        ],
                        ac_max_reach,
                        tick,
                        rtt_tol,
                    )
                    .is_none()
        })
    };
    if rewind_miss {
        ac_flag(me, AcCheckId::Attack, 1.0, "v2 lag-compensated reach miss");
    }
    let feet_y = target[1] - 0.9;
    ac_record_hitbox(
        target_eid,
        tick,
        megu_core::bvh::Aabb3::new(
            [target[0] as f32 - 0.3, feet_y as f32, target[2] as f32 - 0.3],
            [
                target[0] as f32 + 0.3,
                feet_y as f32 + 1.8,
                target[2] as f32 + 0.3,
            ],
        ),
    );
    let angle = attack_angle_off_axis(yaw, pitch, eye, target);
    if angle.is_some_and(|angle| angle > 85.0) {
        ac_flag(me, AcCheckId::Attack, 1.0, "attack outside view angle");
    }
    // OPS-ANTICHEAT-5: notify-first kill-aura heuristic. It observes cadence,
    // yaw snaps, target switching and view-angle misses, but its verdict only
    // ever reaches operators — it never feeds the cancel decision above.
    let target_key = (
        (target[0] * 4.0).round() as i64,
        (target[1] * 4.0).round() as i64,
        (target[2] * 4.0).round() as i64,
    );
    if let Some(alert) =
        ac_with_player(me, |p| p.killaura.record_attack(now, yaw, target_key, angle))
    {
        let line = format!("[AC] {} {alert}", me.name);
        eprintln!("[anticheat] {line}");
        if ac_config().alerts {
            ac_notify_ops(me, &line);
        }
    }
    if let Some(reg) = crate::block_registry::breg() {
        if attack_segment_obstructed(eye, target, |x, y, z| {
            reg.is_solid(block_at_dim(dim, x, y, z))
        }) {
            ac_flag(me, AcCheckId::Attack, 2.0, "attack through solid block");
        }
    }
    ac_violation_level(me.eid, AcCheckId::Attack) < 6.0
}



/// Vanilla refuses a placement that targets an occupied cell or clicks no block.
/// Returns `false` when the placement must be refused.
pub(crate) fn ac_check_place(
    me: &Client,
    dim: DimId,
    clicked_pos: BlockPos,
    clicked: u32,
    target: BlockPos,
) -> bool {
    if ac_policy(AcCheckId::Place, ac_checked_preset(me)).is_none() {
        return true;
    }
    let Some(reg) = crate::block_registry::breg() else {
        return true;
    };
    if reg.is_air(clicked) {
        return !ac_flag(me, AcCheckId::Place, 1.0, "clicked air");
    }
    if target != clicked_pos {
        let old = block_at_dim(dim, target.0, target.1, target.2);
        if !reg.is_replaceable(old) {
            return !ac_flag(
                me,
                AcCheckId::Place,
                1.0,
                &format!("target occupied by {}", reg.name_of(old)),
            );
        }
    }
    true
}


/// stack (`BlockItem.place` consumes unless `player.hasInfiniteMaterials()`).
/// Consumption is vanilla game logic, not a check: `MEGU_ANTICHEAT=off` disables flags,
/// not item use. `held_slot` is a use index — 0..=8 hotbar, 9 (`OFFHAND_USE_INDEX`)
/// resolves to window-0 slot 45. Not an exemption-aware check: an operator in survival
/// uses up items like anyone else.
pub(crate) fn ac_consume_placed_item(me: &Client, held_slot: i16) {
    if ac_has_infinite_materials(me.gm.get()) {
        return;
    }
    let slot = 36 + held_slot;
    let stack = {
        let mut inv = me.inv_guard();
        map_take(&mut inv, slot, 1);
        inv.get(&slot).cloned().unwrap_or_default()
    };
    send_window0_slot(me, slot, &stack);
}

// ---------- anticheat_v2 packet-order & cadence observers ----------
//
// Every `block_dig`, `use_on`, `entity_action` and item-use packet feeds
// the per-player `ProtocolInvariantFsm` and `BehavioralCusumDetector`.
// Violations flag the `protocol` check — cumulative evidence, never a
// single-packet kick.

/// `block_dig` (0x24): dig-order invariants, sequence monotonicity and the
/// FastBreak cadence channel. `instant_possible` is the server-computed
/// insta-mine verdict for this block+tool (or `true` when the dig could
/// not be judged — a rejected START may still legally precede a FINISH).
pub(crate) fn ac_v2_note_dig(me: &Client, status: i64, instant_possible: bool, seq: i64) {
    if ac_policy(AcCheckId::Protocol, ac_checked_preset(me)).is_none() {
        return;
    }
    let now = Instant::now();
    let (violation, behavioural) = ac_with_player(me, |p| {
        let v = p
            .v2
            .fsm
            .note_dig_status(status, instant_possible)
            .err()
            .or_else(|| p.v2.fsm.note_sequence(seq).err());
        let c = if status == 0 {
            p.v2
                .last_dig_at
                .replace(now)
                .and_then(|prev| {
                    p.v2
                        .cusum
                        .note_dig_interval(now.saturating_duration_since(prev).as_secs_f64())
                })
        } else {
            None
        };
        if status == 5 {
            p.v2.fsm.note_use_item_stop();
        }
        (v, c)
    });
    if let Some(v) = violation {
        ac_flag(
            me,
            AcCheckId::Protocol,
            1.0,
            &format!("v2 protocol invariant {v:?}"),
        );
    }
    if let Some(f) = behavioural {
        ac_flag(me, AcCheckId::Protocol, 1.0, &format!("v2 behavioural {f:?}"));
    }
}

/// `use_on` (0x38): face-enum bounds, sequence monotonicity and the
/// Scaffold placement-cadence/yaw-lock channel.
pub(crate) fn ac_v2_note_use_on(me: &Client, face: i64, seq: i64, yaw: f32) {
    if ac_policy(AcCheckId::Protocol, ac_checked_preset(me)).is_none() {
        return;
    }
    let now = Instant::now();
    let (violation, behavioural) = ac_with_player(me, |p| {
        let v = p
            .v2
            .fsm
            .note_face(face)
            .err()
            .or_else(|| p.v2.fsm.note_sequence(seq).err());
        let c = p
            .v2
            .last_place_at
            .replace(now)
            .and_then(|prev| {
                p.v2.cusum.note_place(
                    now.saturating_duration_since(prev).as_secs_f64(),
                    yaw,
                )
            });
        (v, c)
    });
    if let Some(v) = violation {
        ac_flag(
            me,
            AcCheckId::Protocol,
            1.0,
            &format!("v2 protocol invariant {v:?}"),
        );
    }
    if let Some(f) = behavioural {
        ac_flag(me, AcCheckId::Protocol, 1.0, &format!("v2 behavioural {f:?}"));
    }
}

/// `entity_action` 3/4: sprint flag changes — sprinting while an item use
/// is open is impossible for a vanilla client.
pub(crate) fn ac_v2_note_sprint(me: &Client, sprinting: bool) {
    if ac_policy(AcCheckId::Protocol, ac_checked_preset(me)).is_none() {
        return;
    }
    let violation = ac_with_player(me, |p| p.v2.fsm.note_sprint(sprinting).err());
    if let Some(v) = violation {
        ac_flag(
            me,
            AcCheckId::Protocol,
            1.0,
            &format!("v2 protocol invariant {v:?}"),
        );
    }
}

/// An item use begins (use_item / use_on that activates food, shield,
/// bow): illegal while the sprint flag is still up.
pub(crate) fn ac_v2_note_use_item(me: &Client) {
    if ac_policy(AcCheckId::Protocol, ac_checked_preset(me)).is_none() {
        return;
    }
    let violation = ac_with_player(me, |p| p.v2.fsm.note_use_item().err());
    if let Some(v) = violation {
        ac_flag(
            me,
            AcCheckId::Protocol,
            1.0,
            &format!("v2 protocol invariant {v:?}"),
        );
    }
}

/// Undo a client-side prediction for one cell.
pub(crate) fn ac_resync_block(me: &Client, dim: DimId, (x, y, z): BlockPos) {
    let state = block_at_dim(dim, x, y, z);
    let visible = visible_block_update_state(dim, x, y, z, state);
    let mut body = Vec::new();
    write_pos(&mut body, x, y, z);
    write_varint(&mut body, i64::from(visible));
    let _ = send_packet(&mut me.sock.lock_unpoison(), 0x09, body);
}

// ---------- ground and movement ----------

fn ac_is_fluid_or_climbable_name(name: &str) -> bool {
    let bare = name.strip_prefix("minecraft:").unwrap_or(name);
    if matches!(
        bare,
        "water" | "lava" | "bubble_column" | "cobweb" | "powder_snow"
    ) {
        return true;
    }
    if let Some(reg) = crate::block_registry::breg() {
        if !reg.tag_members("minecraft:climbable").is_empty() {
            let st = reg.state_of(name, None);
            if st != 0 {
                return reg.in_tag(st, "minecraft:climbable");
            }
        }
    }
    // Clean-checkout fallback when `breg()` has not loaded `#minecraft:climbable`.
    matches!(bare, "scaffolding" | "ladder" | "vine")
        || bare.ends_with("_vines")
        || bare.ends_with("_vines_plant")
}

/// Only boats, chest boats, and shulkers have solid top collision surfaces a
/// player can stand on in vanilla 1.21.1 (`Entity.canBeCollidedWith`).
fn ac_etype_is_collidable_platform(etype: i64) -> bool {
    entity_spec_by_id(etype).is_some_and(|spec| {
        matches!(
            spec.name.strip_prefix("minecraft:").unwrap_or(spec.name),
            "boat" | "chest_boat" | "shulker"
        )
    })
}

fn ac_on_aeronautics_subworld(eid: i32) -> bool {
    #[cfg(feature = "create-offload")]
    {
        crate::aeronautics_bridge_raw()
            .lock_unpoison()
            .passengers
            .contains_key(&eid)
    }
    #[cfg(not(feature = "create-offload"))]
    {
        let _ = eid;
        false
    }
}

/// Server-side on-ground: a collision box under the player's feet (with a small margin
/// for edges and latency), or a fluid/climbable cell that cancels fall damage anyway.
pub(crate) fn ac_server_supported(dim: DimId, (x, y, z): (f64, f64, f64)) -> bool {
    let Some(reg) = crate::block_registry::breg() else {
        return true;
    };
    let min = [x - 0.35, y - 0.3, z - 0.35];
    let max = [x + 0.35, y + 0.05, z + 0.35];
    for by in (min[1].floor() as i32 - 1)..=(max[1].floor() as i32) {
        for bz in (min[2].floor() as i32)..=(max[2].floor() as i32) {
            for bx in (min[0].floor() as i32)..=(max[0].floor() as i32) {
                let st = block_at_loaded_dim(dim, bx, by, bz).unwrap_or(0);
                if reg.is_air(st) {
                    continue;
                }
                let name = reg.name_of(st).trim_start_matches("minecraft:");
                if reg.in_tag(st, "minecraft:climbable") || ac_is_fluid_or_climbable_name(name) {
                    return true;
                }
                for (bmin, bmax) in reg.collision_boxes(st) {
                    let wmin = [
                        bx as f64 + bmin[0],
                        by as f64 + bmin[1],
                        bz as f64 + bmin[2],
                    ];
                    let wmax = [
                        bx as f64 + bmax[0],
                        by as f64 + bmax[1],
                        bz as f64 + bmax[2],
                    ];
                    if (0..3).all(|i| wmin[i] < max[i] && wmax[i] > min[i]) {
                        return true;
                    }
                }
            }
        }
    }
    // Collidable platform entities (boats, chest boats, shulkers) can support a player.
    mobs().lock_unpoison().iter().any(|m| {
        m.dim == dim && ac_etype_is_collidable_platform(m.etype) && {
            let (mx, my, mz, ..) = *m.pos.lock_unpoison();
            (mx - x).abs() < 1.6 && (mz - z).abs() < 1.6 && my <= y + 0.1 && my >= y - 2.5
        }
    })
}



/// Whether a solid (non-fluid, non-climbable) block lies directly beneath the
/// player's footprint, used to override spoofed `on_ground = false` claims.
fn ac_solid_ground_underfoot(dim: DimId, pos: (f64, f64, f64)) -> bool {
    let Some(reg) = crate::block_registry::breg() else {
        return false;
    };
    ac_solid_ground_underfoot_with(pos, |bx, by, bz| {
        let st = block_at_loaded_dim(dim, bx, by, bz).unwrap_or(0);
        if reg.is_air(st) {
            return None;
        }
        let name = reg.name_of(st).trim_start_matches("minecraft:");
        if reg.in_tag(st, "minecraft:climbable") || ac_is_fluid_or_climbable_name(name) {
            return None;
        }
        Some(reg.collision_boxes(st))
    })
}


fn ac_player_pose_height(me: &Client, dim: DimId, from: (f64, f64, f64), state: &AcMoverState) -> f64 {
    let sneaking = me.sneaking.get();
    let sprinting = me.sprinting.get();
    if state.gliding || state.riptide || (sprinting && state.in_fluid) {
        return 0.6;
    }
    if sneaking {
        return if player_pose_fits(dim, from.0, from.1, from.2, 1.5) {
            1.5
        } else {
            0.6
        };
    }
    if player_pose_fits(dim, from.0, from.1, from.2, 1.8) {
        1.8
    } else if player_pose_fits(dim, from.0, from.1, from.2, 1.5) {
        1.5
    } else {
        0.6
    }
}

fn ac_dest_collides_solid(
    me: &Client,
    dim: DimId,
    from: (f64, f64, f64),
    to: (f64, f64, f64),
    state: &AcMoverState,
) -> bool {
    let Some(reg) = crate::block_registry::breg() else {
        return false;
    };
    let height = ac_player_pose_height(me, dim, from, state);
    ac_aabb_collides_new_solid(from, to, height, |bx, by, bz| {
        let st = block_at_loaded_dim(dim, bx, by, bz).unwrap_or(0);
        if reg.is_air(st) {
            None
        } else {
            Some(reg.collision_boxes(st))
        }
        .into_iter()
        .flatten()
    })
}


/// On-ground for packets that carry no position (look / status-only).
pub(crate) fn ac_effective_ground(me: &Client, pos: (f64, f64, f64), claimed: bool) -> bool {
    if ac_policy(AcCheckId::NoFall, ac_checked_preset(me)).is_none() {
        return claimed;
    }
    let dim = *me.dim_guard();
    if claimed {
        ac_server_supported(dim, pos)
    } else {
        ac_solid_ground_underfoot(dim, pos)
    }
}

pub(crate) fn ac_check_move(
    me: &Client,
    from: (f64, f64, f64),
    to: (f64, f64, f64),
    claimed_ground: bool,
) -> AcMoveVerdict {
    let preset = ac_checked_preset(me);
    let movement = ac_policy(AcCheckId::Movement, preset);
    let nofall = ac_policy(AcCheckId::NoFall, preset);
    if movement.is_none() && nofall.is_none() {
        return AcMoveVerdict::Accept {
            ground: claimed_ground,
        };
    }
    let now = Instant::now();
    let dim = *me.dim_guard();
    let on_subworld = ac_on_aeronautics_subworld(me.eid);
    if let Some(p) = movement {
        let allow_flight = live_allow_flight();
        let bounds = world_border()
            .bounds(border_now_ms());
        if ac_world_border_violation(from, to, bounds)
            && ac_flag(me, AcCheckId::Movement, 2.0, "moved outside world border")
        {
            return AcMoveVerdict::Setback;
        }
        let mut state = ac_capture(me, to);
        let (slippery, riptide, mod_transport, carried, in_grace) = ac_with_player(me, |ac| {
            if state.slippery {
                ac.moves.slippery_until = Some(now + Duration::from_secs(2));
            }
            if state.riptide {
                ac.moves.riptide_until = Some(now + Duration::from_millis(1500));
            }
            if state.mod_transport {
                ac.moves.mod_transport_until = Some(now + Duration::from_millis(1500));
            }
            (
                ac.moves.slippery_until.is_some_and(|t| now < t),
                ac.moves.riptide_until.is_some_and(|t| now < t),
                ac.moves.mod_transport_until.is_some_and(|t| now < t),
                ac.moves.carried_until.is_some_and(|t| now < t),
                ac.moves.fresh || ac.moves.grace_until.is_some_and(|t| now < t),
            )
        });
        state.slippery = slippery;
        state.riptide = riptide;
        if mod_transport {
            state.mod_transport = true;
            state.unknown_modifiers = true;
        }
        // Solid-block collision check: exempt spectators, Aeronautics/subworld
        // contraption riders, allow-flight servers, carried/grace frames, and
        // any block cell the `from` AABB already intersected.
        let collision_exempt = state.game_mode == 3
            || state.mod_transport
            || carried
            || on_subworld
            || allow_flight
            || in_grace
            || vehicle_of(me.eid).is_some();
        if !collision_exempt
            && ac_dest_collides_solid(me, dim, from, to, &state)
            && ac_flag(me, AcCheckId::Movement, 1.5, "moved into solid block")
        {
            return AcMoveVerdict::Setback;
        }
        let allowance = AcAllowance::from_state(&state);
        // Lag compensation: a measured server tick spike widens the allowance
        // by the missed ticks (hard-capped and time-bounded). Client-reported
        // KeepAlive RTT never inflates sustained speed rates — it only widens
        // `burst_ticks` (capped at 20.0).
        let allowance = {
            let lag = ac_effective_speed_allowance(1.0, ac_last_tick_ms(), 0);
            if lag > 1.0 {
                AcAllowance {
                    horizontal: allowance.horizontal * lag,
                    up: allowance.up * lag,
                    down: allowance.down * lag,
                }
            } else {
                allowance
            }
        };
        let mut policy = p;
        policy.burst_ticks += ac_rtt_burst_ticks(ac_player_rtt_ms(me.eid));
        let need = [
            (to.0 - from.0).hypot(to.2 - from.2),
            (to.1 - from.1).max(0.0),
            (from.1 - to.1).max(0.0),
        ];
        // When `allow_flight` is on or the player is on an Aeronautics subworld,
        // exempt vertical flight/elevator motion (still catching >64b/t crashers).
        let eval_need = if (allow_flight || on_subworld) && need[1] <= 64.0 && need[2] <= 64.0 {
            [need[0], 0.0, 0.0]
        } else {
            need
        };
        // v2 strict 1-tick envelope over the same mover state, per elapsed
        // tick, honoring the live `AcModGrantToken`. A move the token
        // bucket absorbed but the deterministic predictor calls impossible
        // is still real evidence.
        let (v2_exempt, verdict) = ac_with_player(me, |ac| {
            let exempt = ac.moves.fresh
                || ac.moves.grace_until.is_some_and(|t| now < t)
                || state.unknown_modifiers
                || allow_flight
                || on_subworld;
            let ticks = ac
                .moves
                .last
                .map(|l| now.saturating_duration_since(l).as_secs_f64() * 20.0)
                .unwrap_or(1.0)
                .max(1.0);
            let env = megu_core::anticheat_v2::PhysicsEnv {
                gravity: state.gravity,
                jump_velocity: state.jump_strength
                    + 0.1 * f64::from(state.jump_level.max(0)),
                movement_speed: state.movement_speed,
                speed_level: state.speed_level,
                friction: if state.slippery {
                    megu_core::anticheat_v2::SLIP_ICE
                } else {
                    megu_core::anticheat_v2::SLIP_GROUND
                },
                on_ground: claimed_ground,
                in_water: state.in_fluid,
                in_lava: false,
                on_climbable: false,
                fall_flying: state.gliding || state.riptide,
                levitation_level: state.levitation_level,
                flying: matches!(state.game_mode, 1 | 3),
            };
            let per_tick = [
                eval_need[0] / ticks,
                eval_need[1] / ticks,
                eval_need[2] / ticks,
            ];
            let verdict = megu_core::anticheat_v2::PhysicsPredictionStep::evaluate(
                &env,
                per_tick,
                ac.v2.grant.as_ref(),
            );
            if let Some(g) = ac.v2.grant.as_mut() {
                g.tick_down();
                if g.expired() {
                    ac.v2.grant = None;
                }
            }
            (exempt, verdict)
        });
        let excess = ac_with_player(me, |ac| ac.moves.evaluate(now, &allowance, &policy, eval_need));
        if let Some(excess) = excess {
            let detail = format!(
                "moved h={:.2} up={:.2} down={:.2}, {excess:.2} over limit {:.2}/{:.2}/{:.2} per tick",
                need[0], need[1], need[2], allowance.horizontal * p.slack, allowance.up * p.slack, allowance.down * p.slack
            );
            if ac_flag(me, AcCheckId::Movement, 1.0 + excess.min(10.0), &detail) {
                return AcMoveVerdict::Setback;
            }
        } else if !v2_exempt && !verdict.within {
            let worst = verdict
                .excess_residual
                .iter()
                .copied()
                .fold(0.0, f64::max);
            if worst > 0.5 {
                ac_flag(
                    me,
                    AcCheckId::Movement,
                    0.5 + worst.min(4.0) * 0.25,
                    &format!("v2 physics envelope exceeded by {worst:.2} blocks/tick"),
                );
            }
        }
        // Lag-compensation rewind: the accepted position becomes a
        // timestamped hitbox snapshot for reach validation.
        ac_record_hitbox(
            me.eid,
            TICK_IDX.load(Ordering::Relaxed),
            megu_core::bvh::Aabb3::new(
                [to.0 as f32 - 0.3, to.1 as f32, to.2 as f32 - 0.3],
                [to.0 as f32 + 0.3, to.1 as f32 + 1.8, to.2 as f32 + 0.3],
            ),
        );
    }
    let mut ground = claimed_ground;
    if nofall.is_some() {
        if claimed_ground {
            let carried = ac_with_player(me, |ac| {
                ac.moves.carried_until.is_some_and(|t| now < t)
            });
            let supported = carried || on_subworld || ac_server_supported(dim, to);
            if !supported {
                ground = false;
                let falling = from.1 - to.1 > 0.05;
                let report = falling
                    && ac_with_player(me, |ac| !std::mem::replace(&mut ac.nofall_reported, true));
                if report && !ac_flag(me, AcCheckId::NoFall, 2.0, "claimed on-ground while falling")
                {
                    // dry run: leave the client's claim alone
                    ground = claimed_ground;
                }
            } else {
                ac_with_player(me, |ac| ac.nofall_reported = false);
            }
        } else if to.1 <= from.1 + 1.0e-4 && ac_solid_ground_underfoot(dim, to) {
            ground = true;
        }
    }
    AcMoveVerdict::Accept { ground }
}

/// Pull the player back to `to` without refilling their movement credit.
pub(crate) fn ac_setback(me: &Client, to: (f64, f64, f64, f32, f32, bool)) {
    let mut sock = me.sock.lock_unpoison();
    let mut teleport = me.teleport.lock_unpoison();
    let id = teleport.begin();
    ac_note_tx_grant(me.eid, i64::from(id), megu_core::anticheat_v2::TxKind::Teleport);
    *me.pos_guard() = to;
    send_prepared_teleport(&mut sock, &mut teleport, (to.0, to.1, to.2, to.3, to.4), id);
}

/// Quietly reload `[anticheat]` from `server.toml` when vanilla `/reload` runs.
/// Missing `server.toml` is a no-op so pure zero-config servers stay silent.
pub(crate) fn ac_reload_quiet() {
    let Ok((doc, warnings)) = server_config_reread() else {
        return;
    };
    for w in warnings {
        eprintln!("[config] {w} (ignored)");
    }
    let config = AcConfig::from_doc(&doc, |name| std::env::var(name).ok());
    ac_install(config);
}


/// Sanitize a structured 1.21.1 `minecraft:attribute_modifiers` (`12`)
/// component payload for non-OP creative players: drop non-finite (`NaN`/`Inf`)
/// entries, clamp finite amounts into `±AC_ATTR_AMOUNT_MAX`, and fail closed
/// (`None`) on unparseable or oversized payloads.
fn ac_sanitize_attr_modifiers_component(data: &[u8]) -> Option<Vec<u8>> {
    if data.is_empty() || data.len() > AC_NBT_MAX_PAYLOAD {
        return None;
    }
    let mut comp = attr_modifiers_parse(data)?;
    let mut changed = false;
    comp.modifiers.retain_mut(|m| {
        if !m.amount.is_finite() {
            changed = true;
            return false;
        }
        let clamped = m.amount.clamp(-AC_ATTR_AMOUNT_MAX, AC_ATTR_AMOUNT_MAX);
        if clamped != m.amount {
            m.amount = clamped;
            changed = true;
        }
        true
    });
    if !changed {
        return Some(data.to_vec());
    }
    Some(attr_modifiers_data(&comp))
}

/// Creative `set_creative_slot` hardening. The count clamp applies to
/// every submitter; the NBT and structured attribute-modifier strip applies
/// only to non-operators (`perm_level < 2`), so creative clients cannot paste
/// command blocks, spawners, spawn data or 100k-damage attribute modifiers.
pub(crate) fn ac_sanitize_creative_item(st: &mut Stack, perm_level: u8) -> AcCreativeSanitize {
    let mut out = AcCreativeSanitize::default();
    let max = item_stack_max(st.0, &st.2);
    match ac_sanitize_creative_count(i64::from(st.1), max) {
        Some(c) => {
            let c = c as u8;
            if c != st.1 {
                st.1 = c;
                out.was_sanitized = true;
            }
        }
        None => {
            // Impossible count: empty the stack rather than guess a fix.
            st.1 = 0;
            out.was_sanitized = true;
        }
    }
    if perm_level >= 2 || st.2.is_empty() {
        return out;
    }
    let mut kept: Comps = Vec::with_capacity(st.2.len());
    for (ty, data) in std::mem::take(&mut st.2) {
        if AC_NBT_COMPONENTS.contains(&ty) {
            match ac_sanitize_nbt_payload(&data) {
                Some(clean) => {
                    if clean != data {
                        out.was_sanitized = true;
                    }
                    kept.push((ty, clean));
                }
                None => {
                    out.components_removed += 1;
                    out.was_sanitized = true;
                }
            }
        } else if ty == COMP_ATTRIBUTE_MODIFIERS {
            match ac_sanitize_attr_modifiers_component(&data) {
                Some(clean) => {
                    if clean != data {
                        out.was_sanitized = true;
                    }
                    kept.push((ty, clean));
                }
                None => {
                    out.components_removed += 1;
                    out.was_sanitized = true;
                }
            }
        } else {
            kept.push((ty, data));
        }
    }
    st.2 = kept;
    out
}


#[cfg(test)]
mod anticheat_unit_tests {
    use super::*;

    #[test]
    fn carried_contraption_motion_grants_exact_allowance_without_allowing_teleports() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let eid = 900_777;
        {
            let mut map = ac_players();
            map.insert(eid, PlayerAc::new("Rider"));
        }
        let p = MovementCheck::policy(AcPreset::Standard).unwrap();
        let a = AcAllowance::from_state(&AcMoverState::vanilla());
        let t0 = Instant::now();
        {
            let mut map = ac_players();
            map.get_mut(&eid).unwrap().moves.evaluate(t0, &a, &p, [0.0; 3]);
        }
        // Contraption carries rider by (3.0, 1.5, 0.0) in one tick: allowed cleanly!
        ac_note_carried_motion(eid, [3.0, 1.5, 0.0]);
        let t1 = t0 + Duration::from_millis(50);
        let (carry_res, still_carried, tp_res) = {
            let mut map = ac_players();
            let st = &mut map.get_mut(&eid).unwrap().moves;
            let carry_res = st.evaluate(t1, &a, &p, [3.0, 1.5, 0.0]);
            let still_carried = st.carried_until.is_some_and(|u| t1 < u);
            let tp_res = st.evaluate(t1, &a, &p, [120.0, 0.0, 0.0]);
            (carry_res, still_carried, tp_res)
        };
        ac_forget(eid);
        assert_eq!(carry_res, None, "carried contraption step must not flag");
        assert!(still_carried, "carried rider stays supported against false NoFall");
        assert!(tp_res.is_some(), "real 120-block teleport must still flag");
    }

    // ---------- OPS-2: lag-compensated anti-rubberband grace ----------

    /// Reset the shared lag state so a test does not inherit another's spikes.
    fn ops2_reset_lag() {
        *ac_lag_comp().lock_unpoison() = LagCompensationState::default();
    }

    /// The healthy path is bit-exact: nothing about the checks gets weaker when

    #[test]
    fn ops2_lag_compensation_tick_feed_and_rtt_hook_drive_allowance() {
        // `ops2_reset_lag`/`ac_note_server_tick_ms` write the shared lag feed
        // `wire_ops_game_tick` asserts on — serialize against it.
        let _guard = crate::test_support::global_world_test_guard();
        ops2_reset_lag();
        assert_eq!(ac_last_tick_ms(), 0, "no ticks reported reads as healthy");
        ac_note_server_tick_ms(200);
        assert_eq!(ac_last_tick_ms(), 200);
        // The same value the move check passes in now scales the envelope.
        assert_eq!(
            ac_effective_speed_allowance(0.5, ac_last_tick_ms(), 0),
            1.5
        );
        ac_note_server_tick_ms(40);
        assert_eq!(ac_last_tick_ms(), 40);
        assert_eq!(ac_effective_speed_allowance(0.5, ac_last_tick_ms(), 0), 0.5);

        let eid = 900_778;
        ac_note_player_rtt_ms(eid, 300);
        assert_eq!(ac_player_rtt_ms(eid), 300);
        assert_eq!(
            ac_effective_speed_allowance(0.5, 50, ac_player_rtt_ms(eid)),
            0.5
        );
        assert_eq!(ac_rtt_burst_ticks(ac_player_rtt_ms(eid)), 6.0);
        ac_forget(eid);
        assert_eq!(ac_player_rtt_ms(eid), 0);
        assert_eq!(
            ac_effective_speed_allowance(0.5, 50, ac_player_rtt_ms(eid)),
            0.5
        );
        assert_eq!(ac_rtt_burst_ticks(ac_player_rtt_ms(eid)), 0.0);
        ops2_reset_lag();
    }

    /// End to end through the token bucket: a legit player whose movement
    /// clumped during a spike is absorbed by the widened envelope instead of
    /// rubber-banding, while a sustained speed-hacker still drains the capped

    /// Build an unnamed-compound NBT payload the way a component carries it.
    fn ops5_nbt_compound(entries: &[(&str, crate::nbt::Tag)]) -> Vec<u8> {
        let mut map = std::collections::BTreeMap::new();
        for (k, v) in entries {
            map.insert(crate::nbt::NbtString::text(k), v.clone());
        }
        crate::nbt::write_network_nbt(&crate::nbt::Tag::Compound(map)).unwrap()
    }

    #[test]
    fn ops_ac5_creative_clamps_stack_count_and_strips_dangerous_nbt() {
        use super::{ac_sanitize_creative_count, ac_sanitize_creative_item};
        // Count policy: legal counts clamp to the stack max; impossible ones
        // (negative, >99) are rejected outright.
        assert_eq!(ac_sanitize_creative_count(50, 64), Some(50));
        assert_eq!(ac_sanitize_creative_count(50, 1), Some(1));
        assert_eq!(ac_sanitize_creative_count(0, 64), Some(0));
        assert_eq!(ac_sanitize_creative_count(-1, 64), None);
        assert_eq!(ac_sanitize_creative_count(100, 64), None);
        assert_eq!(ac_sanitize_creative_count(99, 0), Some(1));
        // On a real stack the wire count is u8; >99 empties the stack.
        let stone = name_to_item("stone").unwrap();
        let mut st: Stack = (stone, 100, Vec::new());
        let r = ac_sanitize_creative_item(&mut st, 0);
        assert_eq!(st.1, 0);
        assert!(r.was_sanitized);
        // Non-OP: banned keys are stripped at any depth, safe data survives.
        let mut data_map = std::collections::BTreeMap::new();
        data_map.insert(
            crate::nbt::NbtString::text("Command"),
            crate::nbt::Tag::String(crate::nbt::NbtString::text("op attacker")),
        );
        data_map.insert(
            crate::nbt::NbtString::text("safe"),
            crate::nbt::Tag::Int(7),
        );
        let inner = crate::nbt::Tag::Compound(data_map);
        let payload = ops5_nbt_compound(&[
            ("wrapper", crate::nbt::Tag::Compound(
                [(crate::nbt::NbtString::text("deep"), inner.clone())]
                    .into_iter()
                    .collect(),
            )),
            ("SpawnPotentials", crate::nbt::Tag::List(10, vec![inner.clone()])),
        ]);
        let mut st: Stack = (stone, 5, vec![(0, payload.clone())]);
        let r = ac_sanitize_creative_item(&mut st, 0);
        assert!(r.was_sanitized);
        assert_eq!(r.components_removed, 0);
        let mut rest = st.2[0].1.as_slice();
        let tag = crate::nbt::read_network_nbt(&mut rest).unwrap();
        let root = tag.get("wrapper").unwrap();
        // "deep" -> {Command, safe}: Command gone even two levels down.
        let deep = root.get("deep").unwrap();
        assert!(deep.get("Command").is_none());
        assert_eq!(deep.get("safe").and_then(|t| t.int()), Some(7));
        // SpawnPotentials removed at the root.
        assert!(tag.get("SpawnPotentials").is_none());
        // Extreme attribute amounts are dropped, sane ones kept.
        let mut mod_ok = std::collections::BTreeMap::new();
        mod_ok.insert(
            crate::nbt::NbtString::text("Amount"),
            crate::nbt::Tag::Double(2.5f64.to_bits()),
        );
        let mut mod_bad = std::collections::BTreeMap::new();
        mod_bad.insert(
            crate::nbt::NbtString::text("Amount"),
            crate::nbt::Tag::Double(100_000_000.0f64.to_bits()),
        );
        let attr = ops5_nbt_compound(&[(
            "AttributeModifiers",
            crate::nbt::Tag::List(
                10,
                vec![
                    crate::nbt::Tag::Compound(mod_ok),
                    crate::nbt::Tag::Compound(mod_bad),
                ],
            ),
        )]);
        let mut st: Stack = (stone, 1, vec![(0, attr)]);
        let r = ac_sanitize_creative_item(&mut st, 1);
        assert!(r.was_sanitized);
        let mut rest = st.2[0].1.as_slice();
        let tag = crate::nbt::read_network_nbt(&mut rest).unwrap();
        let list = tag.get("AttributeModifiers").unwrap().list().unwrap();
        assert_eq!(list.len(), 1, "only the sane modifier survives");
        // Non-compound or oversized NBT payloads are dropped fail-closed.
        let string_root = vec![8u8, 0, 3, b'f', b'o', b'o'];
        let mut st: Stack = (stone, 1, vec![(0, string_root)]);
        let r = ac_sanitize_creative_item(&mut st, 0);
        assert_eq!(r.components_removed, 1);
        assert!(st.2.is_empty());
        let huge = vec![10u8; 40 * 1024];
        let mut st: Stack = (stone, 1, vec![(0, huge)]);
        let r = ac_sanitize_creative_item(&mut st, 0);
        assert_eq!(r.components_removed, 1);
        // OP keeps the dangerous NBT untouched (count clamp still applies).
        let mut st: Stack = (stone, 1, vec![(0, payload)]);
        let before = st.2.clone();
        let r = ac_sanitize_creative_item(&mut st, 4);
        assert!(!r.was_sanitized);
        assert_eq!(st.2, before);
    }


    /// `BlockItem.place` consumes the held stack unless
    /// `player.hasInfiniteMaterials()`, so the *non*-creative modes both pay for
    /// the block. Survival-only consumption handed Adventure an endless stack:
    /// every placement left the count unchanged while the server wrote the block.
    #[test]
    fn placement_consumes_the_held_stack_in_survival_and_adventure_only() {
        let stone = name_to_item("stone").expect("stone in the item registry");
        let mut left = Vec::new();
        for gm in 0..=3u8 {
            let (client, _rx) = crate::effect_tests::client_pair_with_eid(941_000 + i32::from(gm));
            client.gm.set(gm);
            client
                .inv_guard()
                .insert(36, (stone, 5, Vec::new()));
            ac_consume_placed_item(&client, 0);
            let remaining = client
                .inv_guard()
                .get(&36)
                .map_or(0, |stack| stack.1);
            left.push((gm, remaining));
        }
        assert_eq!(
            left,
            vec![(0, 4), (1, 5), (2, 4), (3, 5)],
            "survival and adventure spend a block; creative and spectator keep the stack"
        );
    }


    #[test]
    fn w7_symmetric_nofall_solid_underfoot_excludes_fluids_and_airborne() {
        let full_cube = [([0.0, 0.0, 0.0], [1.0, 1.0, 1.0])];
        let floor_at_63 = |_bx: i32, by: i32, _bz: i32| {
            if by == 63 {
                Some(full_cube.as_slice().iter().copied())
            } else {
                None
            }
        };
        // Standing directly on stone at y = 64.0 -> underfoot is solid (blocks spoofed false).
        assert!(ac_solid_ground_underfoot_with((0.5, 64.0, 0.5), floor_at_63));
        // Airborne 0.25 blocks above the floor -> NOT solid underfoot (legit crits/falls).
        assert!(!ac_solid_ground_underfoot_with((0.5, 64.25, 0.5), floor_at_63));
        // Fluids and climbables are excluded from solid ground override.
        assert!(ac_is_fluid_or_climbable_name("water"));
        assert!(ac_is_fluid_or_climbable_name("ladder"));
        assert!(ac_is_fluid_or_climbable_name("weeping_vines_plant"));
        assert!(!ac_is_fluid_or_climbable_name("stone"));
    }


    #[test]
    fn w7_creative_structured_attribute_modifiers_clamped_and_nan_dropped() {
        let stone = name_to_item("stone").unwrap();
        let comp = AttributeModifiersComponent {
            modifiers: vec![
                ItemAttributeModifier {
                    attribute_id: 0,
                    modifier_id: "minecraft:sane".to_owned(),
                    amount: 5.0,
                    operation: ItemAttrOp::AddValue,
                    slot: ItemAttrSlotGroup::MainHand,
                },
                ItemAttributeModifier {
                    attribute_id: 0,
                    modifier_id: "minecraft:huge".to_owned(),
                    amount: 100_000.0,
                    operation: ItemAttrOp::AddValue,
                    slot: ItemAttrSlotGroup::MainHand,
                },
                ItemAttributeModifier {
                    attribute_id: 0,
                    modifier_id: "minecraft:nan".to_owned(),
                    amount: f64::NAN,
                    operation: ItemAttrOp::AddValue,
                    slot: ItemAttrSlotGroup::MainHand,
                },
                ItemAttributeModifier {
                    attribute_id: 0,
                    modifier_id: "minecraft:inf".to_owned(),
                    amount: f64::INFINITY,
                    operation: ItemAttrOp::AddValue,
                    slot: ItemAttrSlotGroup::MainHand,
                },
            ],
            show_in_tooltip: true,
        };
        let payload = attr_modifiers_data(&comp);
        let mut st: Stack = (stone, 1, vec![(COMP_ATTRIBUTE_MODIFIERS, payload.clone())]);
        let r = ac_sanitize_creative_item(&mut st, 0);
        assert!(r.was_sanitized);
        assert_eq!(r.components_removed, 0);
        let parsed = attr_modifiers_parse(&st.2[0].1).expect("sanitized component parses");
        assert_eq!(parsed.modifiers.len(), 2, "NaN and Inf dropped, finite kept");
        assert_eq!(parsed.modifiers[0].amount, 5.0);
        assert_eq!(parsed.modifiers[1].amount, AC_ATTR_AMOUNT_MAX);
        // Malformed structured component payload is dropped fail-closed for non-OP.
        let mut bad: Stack = (stone, 1, vec![(COMP_ATTRIBUTE_MODIFIERS, vec![0xff, 0xff])]);
        let r_bad = ac_sanitize_creative_item(&mut bad, 0);
        assert_eq!(r_bad.components_removed, 1);
        assert!(bad.2.is_empty());
        // OP keeps structured attribute modifiers untouched.
        let mut op_st: Stack = (stone, 1, vec![(COMP_ATTRIBUTE_MODIFIERS, payload.clone())]);
        let r_op = ac_sanitize_creative_item(&mut op_st, 2);
        assert!(!r_op.was_sanitized);
        assert_eq!(op_st.2[0].1, payload);
    }

}
