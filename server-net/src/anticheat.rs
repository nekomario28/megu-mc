// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pure anti-cheat configuration, check registry, movement/lag allowances,
//! attack geometry, kill-aura cadence detector, and sign/creative-NBT
//! sanitizers extracted from `src/net/anticheat.rs`.
//!
//! Zero host globals, zero `Client`, zero block registry dependencies.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use megu_core::nbt::{self, NbtString, Tag};

use crate::server_config::{ServerConfigDoc, ServerConfigValue};

// ---------- configuration ----------

/// Whether the movement, fall and placement checks run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcPreset {
    Off,
    Standard,
}

impl AcPreset {
    /// `on`/`off` plus the old preset names, which all mean "on" except `off`.
    pub fn parse(s: &str) -> Option<AcPreset> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "disabled" | "false" | "0" | "no" => AcPreset::Off,
            "on" | "true" | "1" | "yes" | "enabled" | "light" | "low" | "standard" | "default"
            | "normal" | "strict" | "high" => AcPreset::Standard,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            AcPreset::Off => "off",
            AcPreset::Standard => "on",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AcConfig {
    pub preset: AcPreset,
    /// Operators see flags in chat. Always on; only an old `alerts = false` turns it off.
    pub alerts: bool,
    /// Lower-cased player names the checks skip (old `exempt` key only).
    pub exempt: Vec<String>,
    /// `check_ops`: operators are checked too (default: they are not).
    pub check_ops: bool,
    pub anti_xray: bool,
    /// Hide light from sealed generated cavities.
    pub anti_fullbright: bool,
    /// Send deep sections as solid host rock to players still on the surface.
    pub hide_underground: bool,
    /// Deprecated keys found in the file, reported once per load.
    pub notes: Vec<String>,
}

impl Default for AcConfig {
    fn default() -> Self {
        AcConfig {
            preset: AcPreset::Standard,
            alerts: true,
            exempt: Vec::new(),
            check_ops: false,
            anti_xray: false,
            anti_fullbright: false,
            hide_underground: false,
            notes: Vec::new(),
        }
    }
}

pub fn ac_env_bool(value: &str) -> bool {
    !matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "0" | "false" | "off" | "no"
    )
}

impl AcConfig {
    /// `[anticheat]` from the parsed file, then the environment on top:
    /// `MEGU_ANTICHEAT`, `MEGU_ANTI_XRAY`, `MEGU_ANTI_FULLBRIGHT`,
    /// `MEGU_ANTI_XRAY_UNDERGROUND`.
    pub fn from_doc(doc: &ServerConfigDoc, env: impl Fn(&str) -> Option<String>) -> AcConfig {
        let mut c = AcConfig::default();
        let table = doc.get("anticheat");
        let get = |k: &str| table.and_then(|t| t.get(k));
        let mut old = |key: &str, instead: &str| {
            c.notes.push(format!(
                "[anticheat] {key} is deprecated and will be removed; {instead}"
            ))
        };
        let mut preset = None;
        let mut alerts = None;
        let mut exempt = Vec::new();
        let mut check_ops = None;
        if let Some(v) = get("preset") {
            old("preset", "the checks are always on now");
            preset = match v {
                ServerConfigValue::Str(s) => AcPreset::parse(s),
                ServerConfigValue::Bool(b) => {
                    Some(if *b { AcPreset::Standard } else { AcPreset::Off })
                }
                _ => None,
            };
        }
        if let Some(ServerConfigValue::Bool(b)) = get("enabled") {
            preset = Some(if *b { AcPreset::Standard } else { AcPreset::Off });
        }
        if let Some(v) = get("alerts") {
            old("alerts", "operators always get alerts");
            if let ServerConfigValue::Bool(b) = v {
                alerts = Some(*b);
            }
        }
        if let Some(v) = get("exempt") {
            old(
                "exempt",
                "creative/spectator players are skipped automatically",
            );
            if let ServerConfigValue::Array(names) = v {
                exempt = names
                    .iter()
                    .filter_map(|v| match v {
                        ServerConfigValue::Str(s) => Some(s.trim().to_ascii_lowercase()),
                        _ => None,
                    })
                    .filter(|s| !s.is_empty())
                    .collect();
            }
        }
        for key in ["exempt_ops", "ops_bypass"] {
            if let Some(v) = get(key) {
                old(key, "use check_ops (the opposite meaning)");
                if let ServerConfigValue::Bool(b) = v {
                    check_ops = Some(!*b);
                }
            }
        }
        let mut anti_xray = None;
        if let Some(v) = get("anti_xray") {
            old("anti_xray", "use antixray");
            if let ServerConfigValue::Bool(b) = v {
                anti_xray = Some(*b);
            }
        }
        if let Some(ServerConfigValue::Bool(b)) = get("check_ops") {
            check_ops = Some(*b);
        }
        if let Some(ServerConfigValue::Bool(b)) = get("antixray") {
            anti_xray = Some(*b);
        }
        let mut anti_fullbright = None;
        if let Some(ServerConfigValue::Bool(b)) = get("antifullbright") {
            anti_fullbright = Some(*b);
        }
        let mut hide_underground = None;
        if let Some(ServerConfigValue::Bool(b)) = get("hide_underground") {
            hide_underground = Some(*b);
        }
        for key in [
            "enabled",
            "antixray",
            "antifullbright",
            "check_ops",
            "hide_underground",
        ] {
            if let Some(v) = get(key) {
                if !matches!(v, ServerConfigValue::Bool(_)) {
                    c.notes
                        .push(format!("[anticheat] {key} must be true or false, got {v:?}"));
                }
            }
        }
        if let Some(p) = preset {
            c.preset = p;
        }
        if let Some(a) = alerts {
            c.alerts = a;
        }
        c.exempt = exempt;
        if let Some(b) = check_ops {
            c.check_ops = b;
        }
        if let Some(b) = anti_xray {
            c.anti_xray = b;
        }
        if let Some(b) = anti_fullbright {
            c.anti_fullbright = b;
        }
        if let Some(b) = hide_underground {
            c.hide_underground = b;
        }
        if let Some(v) = env("MEGU_ANTICHEAT") {
            match AcPreset::parse(&v) {
                Some(p) => c.preset = p,
                None => c
                    .notes
                    .push(format!("[anticheat] MEGU_ANTICHEAT={v:?} is not on/off; ignored")),
            }
        }
        if let Some(v) = env("MEGU_ANTI_XRAY") {
            c.anti_xray = ac_env_bool(&v);
        }
        if let Some(v) = env("MEGU_ANTI_FULLBRIGHT") {
            c.anti_fullbright = ac_env_bool(&v);
        }
        if let Some(v) = env("MEGU_ANTI_XRAY_UNDERGROUND") {
            c.hide_underground = ac_env_bool(&v);
        }
        c
    }

    pub fn summary(&self) -> String {
        format!(
            "checks={} antixray={} antifullbright={} hideunderground={} check_ops={}{}{}",
            self.preset.name(),
            self.anti_xray,
            self.anti_fullbright,
            self.hide_underground,
            self.check_ops,
            if self.alerts { "" } else { " alerts=off" },
            if self.exempt.is_empty() {
                String::new()
            } else {
                format!(" exempt={}", self.exempt.len())
            }
        )
    }
}

// ---------- check registry ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AcCheckId {
    Place,
    Movement,
    NoFall,
    Attack,
    Protocol,
}

impl AcCheckId {
    pub const ALL: [AcCheckId; 5] = [
        AcCheckId::Place,
        AcCheckId::Movement,
        AcCheckId::NoFall,
        AcCheckId::Attack,
        AcCheckId::Protocol,
    ];

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn name(self) -> &'static str {
        match self {
            AcCheckId::Place => "place",
            AcCheckId::Movement => "movement",
            AcCheckId::NoFall => "nofall",
            AcCheckId::Attack => "attack",
            AcCheckId::Protocol => "protocol",
        }
    }
}

/// What the server does when a check fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Refuse the action and resync the client.
    Cancel,
    /// Teleport the player back to the last accepted position.
    Setback,
    /// Replace the client's claim with the server's answer (e.g. on-ground).
    Correct,
}

/// One check's behaviour when the checks are on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AcPolicy {
    pub slack: f64,
    pub burst_ticks: f64,
    pub decay_per_sec: f64,
}

pub trait AcCheck {
    const ID: AcCheckId;
    const ACTION: Action;
    fn policy(preset: AcPreset) -> Option<AcPolicy>;
}

pub struct PlaceCheck;
pub struct MovementCheck;
pub struct NoFallCheck;
pub struct AttackCheck;
pub struct ProtocolCheck;

const fn ac_pol(slack: f64, burst_ticks: f64, decay_per_sec: f64) -> Option<AcPolicy> {
    Some(AcPolicy {
        slack,
        burst_ticks,
        decay_per_sec,
    })
}

impl AcCheck for PlaceCheck {
    const ID: AcCheckId = AcCheckId::Place;
    const ACTION: Action = Action::Cancel;
    fn policy(preset: AcPreset) -> Option<AcPolicy> {
        match preset {
            AcPreset::Off => None,
            AcPreset::Standard => ac_pol(1.0, 0.0, 0.5),
        }
    }
}

impl AcCheck for MovementCheck {
    const ID: AcCheckId = AcCheckId::Movement;
    const ACTION: Action = Action::Setback;
    fn policy(preset: AcPreset) -> Option<AcPolicy> {
        match preset {
            AcPreset::Off => None,
            AcPreset::Standard => ac_pol(1.0, 40.0, 1.0),
        }
    }
}

impl AcCheck for NoFallCheck {
    const ID: AcCheckId = AcCheckId::NoFall;
    const ACTION: Action = Action::Correct;
    fn policy(preset: AcPreset) -> Option<AcPolicy> {
        match preset {
            AcPreset::Off => None,
            AcPreset::Standard => ac_pol(1.0, 0.0, 0.2),
        }
    }
}

impl AcCheck for AttackCheck {
    const ID: AcCheckId = AcCheckId::Attack;
    const ACTION: Action = Action::Cancel;
    fn policy(preset: AcPreset) -> Option<AcPolicy> {
        match preset {
            AcPreset::Off => None,
            AcPreset::Standard => ac_pol(1.0, 0.0, 1.0),
        }
    }
}

impl AcCheck for ProtocolCheck {
    const ID: AcCheckId = AcCheckId::Protocol;
    const ACTION: Action = Action::Cancel;
    fn policy(preset: AcPreset) -> Option<AcPolicy> {
        match preset {
            AcPreset::Off => None,
            AcPreset::Standard => ac_pol(1.0, 0.0, 0.5),
        }
    }
}

#[derive(Clone, Copy)]
pub struct AcRegistered {
    pub id: AcCheckId,
    pub action: Action,
    pub policy: fn(AcPreset) -> Option<AcPolicy>,
}

const fn ac_register<C: AcCheck>() -> AcRegistered {
    AcRegistered {
        id: C::ID,
        action: C::ACTION,
        policy: C::policy,
    }
}

pub const AC_REGISTRY: [AcRegistered; 5] = [
    ac_register::<PlaceCheck>(),
    ac_register::<MovementCheck>(),
    ac_register::<NoFallCheck>(),
    ac_register::<AttackCheck>(),
    ac_register::<ProtocolCheck>(),
];

pub const fn ac_registered(check: AcCheckId) -> &'static AcRegistered {
    match check {
        AcCheckId::Place => &AC_REGISTRY[0],
        AcCheckId::Movement => &AC_REGISTRY[1],
        AcCheckId::NoFall => &AC_REGISTRY[2],
        AcCheckId::Attack => &AC_REGISTRY[3],
        AcCheckId::Protocol => &AC_REGISTRY[4],
    }
}

pub fn ac_policy(check: AcCheckId, preset: AcPreset) -> Option<AcPolicy> {
    (ac_registered(check).policy)(preset)
}

pub const fn ac_action(check: AcCheckId) -> Action {
    ac_registered(check).action
}

// ---------- allowance: limits derived from server-known state ----------

const SPRINT_JUMP: f64 = 0.357;
const SLACK_MUL: f64 = 1.3;
const SLACK_ADD: f64 = 0.1;
const ICE_MUL: f64 = 3.5;
const DEFAULT_MOVEMENT_SPEED: f64 = 0.1;
const DEFAULT_JUMP_STRENGTH: f64 = 0.42;
const DEFAULT_STEP_HEIGHT: f64 = 0.6;
pub const DEFAULT_GRAVITY: f64 = 0.08;
const DEFAULT_FLYING_SPEED: f64 = 0.05;
const DRAG: f64 = 0.02;
const SWIM: f64 = 0.6;
const LAUNCHED: f64 = 4.0;
const CREATIVE_FLY: f64 = 1.5;
const SPECTATOR_FLY: f64 = 6.0;
const FLUID_UP: f64 = 1.0;
const BOUNCE_UP: f64 = 4.0;
const UNKNOWN_MUL: f64 = 2.0;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AcMoverState {
    pub movement_speed: f64,
    pub jump_strength: f64,
    pub gravity: f64,
    pub step_height: f64,
    pub flying_speed: f64,
    pub speed_level: i32,
    pub jump_level: i32,
    pub levitation_level: i32,
    pub dolphins_grace: bool,
    pub depth_strider: i64,
    pub soul_speed: i64,
    pub riptide: bool,
    pub gliding: bool,
    pub game_mode: u8,
    pub in_fluid: bool,
    pub slippery: bool,
    pub bouncy: bool,
    pub mod_transport: bool,
    pub unknown_modifiers: bool,
}

impl AcMoverState {
    pub fn vanilla() -> AcMoverState {
        AcMoverState {
            movement_speed: DEFAULT_MOVEMENT_SPEED,
            jump_strength: DEFAULT_JUMP_STRENGTH,
            gravity: DEFAULT_GRAVITY,
            step_height: DEFAULT_STEP_HEIGHT,
            flying_speed: DEFAULT_FLYING_SPEED,
            ..AcMoverState::default()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AcAllowance {
    pub horizontal: f64,
    pub up: f64,
    pub down: f64,
}

impl AcAllowance {
    pub fn from_state(s: &AcMoverState) -> AcAllowance {
        let speed_factor = (s.movement_speed / DEFAULT_MOVEMENT_SPEED).max(1.0)
            * (1.0 + 0.2 * f64::from(s.speed_level.max(0)));
        let mut h = SPRINT_JUMP * speed_factor * SLACK_MUL + SLACK_ADD;
        if s.slippery {
            h *= ICE_MUL;
        }
        if s.soul_speed > 0 {
            h *= 1.0 + 0.4 * s.soul_speed as f64;
        }
        if s.in_fluid {
            let mut swim = SWIM * speed_factor * (1.0 + s.depth_strider.clamp(0, 3) as f64);
            if s.dolphins_grace {
                swim *= 3.0;
            }
            h = h.max(swim);
        }
        let jump =
            s.jump_strength.max(DEFAULT_JUMP_STRENGTH) + 0.1 * f64::from(s.jump_level.max(0));
        let mut up = (jump + SLACK_ADD).max(s.step_height.max(DEFAULT_STEP_HEIGHT)) * SLACK_MUL;
        if s.levitation_level > 0 {
            up = up.max(0.1 * f64::from(s.levitation_level) + 0.5);
        }
        if s.in_fluid {
            up = up.max(FLUID_UP);
        }
        if s.bouncy {
            up = up.max(BOUNCE_UP);
        }
        let mut down = (s.gravity.max(DEFAULT_GRAVITY) / DRAG) * 1.05;
        if s.gliding || s.riptide {
            h = h.max(LAUNCHED);
            up = up.max(LAUNCHED);
            down = down.max(LAUNCHED);
        }
        match s.game_mode {
            1 => {
                let fly = CREATIVE_FLY * (s.flying_speed / DEFAULT_FLYING_SPEED).max(1.0);
                h = h.max(fly);
                up = up.max(fly);
            }
            3 => {
                let fly = SPECTATOR_FLY * (s.flying_speed / DEFAULT_FLYING_SPEED).max(1.0);
                h = h.max(fly);
                up = up.max(fly);
                down = down.max(fly);
            }
            _ => {}
        }
        if s.unknown_modifiers {
            h *= UNKNOWN_MUL;
            up *= UNKNOWN_MUL;
            down *= UNKNOWN_MUL;
        }
        AcAllowance {
            horizontal: h,
            up,
            down,
        }
    }
}

pub fn ac_riptide_active(has_riptide: bool, in_water: bool, is_overworld_rain: bool) -> bool {
    has_riptide && (in_water || is_overworld_rain)
}

pub fn ac_soul_speed_effective(enchant_lvl: i64, on_soul_block: bool) -> i64 {
    if on_soul_block {
        enchant_lvl
    } else {
        0
    }
}

// ---------- per-player state ----------

const MOVE_TOLERANCE: f64 = 0.05;
const BONUS_SECS: f64 = 3.0;
const BONUS_CAP: f64 = 96.0;

#[derive(Clone, Debug)]
pub struct AcMoveState {
    pub credit: [f64; 3],
    pub bonus: [f64; 3],
    pub bonus_until: Option<Instant>,
    pub grace_until: Option<Instant>,
    pub slippery_until: Option<Instant>,
    pub riptide_until: Option<Instant>,
    pub mod_transport_until: Option<Instant>,
    pub carried_until: Option<Instant>,
    pub last: Option<Instant>,
    pub fresh: bool,
}

impl Default for AcMoveState {
    fn default() -> Self {
        AcMoveState {
            credit: [0.0; 3],
            bonus: [0.0; 3],
            bonus_until: None,
            grace_until: None,
            slippery_until: None,
            riptide_until: None,
            mod_transport_until: None,
            carried_until: None,
            last: None,
            fresh: true,
        }
    }
}

impl AcMoveState {
    /// Returns the largest excess (blocks) when the move does not fit, `None` when it does.
    pub fn evaluate(
        &mut self,
        now: Instant,
        a: &AcAllowance,
        p: &AcPolicy,
        need: [f64; 3],
    ) -> Option<f64> {
        let rate = [a.horizontal * p.slack, a.up * p.slack, a.down * p.slack];
        let cap = rate.map(|r| r * p.burst_ticks);
        if self.grace_until.is_some_and(|g| now < g) {
            self.fresh = false;
            self.credit = cap;
            self.last = Some(now);
            return None;
        }
        if self.fresh {
            self.fresh = false;
            self.credit = cap;
            self.last = Some(now);
        }
        let ticks = self
            .last
            .map(|l| now.saturating_duration_since(l).as_secs_f64() * 20.0)
            .unwrap_or(p.burst_ticks);
        self.last = Some(now);
        for i in 0..3 {
            self.credit[i] = (self.credit[i] + rate[i] * ticks).min(cap[i]);
        }
        if self.bonus_until.is_some_and(|until| now > until) {
            self.bonus = [0.0; 3];
            self.bonus_until = None;
        }
        let excess = (0..3)
            .map(|i| need[i] - (self.credit[i] + self.bonus[i]))
            .fold(f64::MIN, f64::max);
        if excess > MOVE_TOLERANCE {
            return Some(excess);
        }
        for ((need, bonus), credit) in need.iter().zip(&mut self.bonus).zip(&mut self.credit) {
            let from_bonus = need.min(*bonus);
            *bonus -= from_bonus;
            *credit = (*credit - (need - from_bonus)).max(-MOVE_TOLERANCE);
        }
        None
    }

    pub fn grant(&mut self, extra: [f64; 3], now: Instant) {
        for (bonus, extra) in self.bonus.iter_mut().zip(extra) {
            *bonus = (*bonus + extra).min(BONUS_CAP);
        }
        self.bonus_until = Some(now + Duration::from_secs_f64(BONUS_SECS));
    }
}

#[derive(Debug)]
pub struct PlayerAcV2 {
    pub tx: megu_core::anticheat_v2::TransactionEchoQueue<32>,
    pub cusum: megu_core::anticheat_v2::BehavioralCusumDetector,
    pub fsm: megu_core::anticheat_v2::ProtocolInvariantFsm,
    pub grant: Option<megu_core::anticheat_v2::AcModGrantToken>,
    pub last_attack_at: Option<Instant>,
    pub last_attack_yaw: Option<f32>,
    pub last_dig_at: Option<Instant>,
    pub last_place_at: Option<Instant>,
}

impl Default for PlayerAcV2 {
    fn default() -> Self {
        Self::new()
    }
}

impl PlayerAcV2 {
    pub fn new() -> Self {
        Self {
            tx: megu_core::anticheat_v2::TransactionEchoQueue::new(),
            cusum: megu_core::anticheat_v2::BehavioralCusumDetector::new(),
            fsm: megu_core::anticheat_v2::ProtocolInvariantFsm::new(),
            grant: None,
            last_attack_at: None,
            last_attack_yaw: None,
            last_dig_at: None,
            last_place_at: None,
        }
    }
}

#[derive(Debug)]
pub struct PlayerAc {
    pub name: String,
    pub vl: [f64; 5],
    pub vl_at: [Option<Instant>; 5],
    pub alert_at: [Option<Instant>; 5],
    pub flags: [u64; 5],
    pub attack_clicks: VecDeque<Instant>,
    pub killaura: AcKillAuraState,
    pub moves: AcMoveState,
    pub v2: PlayerAcV2,
    pub nofall_reported: bool,
    pub last_game_mode: Option<u8>,
    pub game_mode_grace_until: Option<Instant>,
}

impl PlayerAc {
    pub fn new(name: &str) -> PlayerAc {
        PlayerAc {
            name: name.to_owned(),
            vl: [0.0; 5],
            vl_at: [None; 5],
            alert_at: [None; 5],
            flags: [0; 5],
            attack_clicks: VecDeque::new(),
            killaura: AcKillAuraState::default(),
            moves: AcMoveState::default(),
            v2: PlayerAcV2::new(),
            nofall_reported: false,
            last_game_mode: None,
            game_mode_grace_until: None,
        }
    }

    pub fn decayed_vl(&self, check: AcCheckId, now: Instant, decay: f64) -> f64 {
        let i = check.index();
        let elapsed = self.vl_at[i]
            .map(|t| now.saturating_duration_since(t).as_secs_f64())
            .unwrap_or(0.0);
        (self.vl[i] - elapsed * decay).max(0.0)
    }
}

// ---------- lag compensation ----------

pub const LAG_TICK_HEALTHY_MS: u32 = 55;
pub const LAG_TICK_SPIKE_MAX_MS: u32 = 500;
pub const LAG_RTT_HEALTHY_MS: u32 = 150;
pub const LAG_RTT_SPIKE_MAX_MS: u32 = 600;
pub const MAX_LAG_COMP_MULTIPLIER: f64 = 3.0;
pub const MAX_CONSECUTIVE_LAG_SPIKES: u32 = 200;
pub const LAG_RTT_BURST_MAX_TICKS: f64 = 20.0;

#[derive(Clone, Copy, Debug, Default)]
pub struct LagCompensationState {
    pub last_tick_ms: u32,
    pub consecutive_spike_ticks: u32,
}

impl LagCompensationState {
    pub fn note_tick(&mut self, tick_ms: u32) {
        self.last_tick_ms = tick_ms;
        if tick_ms > LAG_TICK_HEALTHY_MS {
            self.consecutive_spike_ticks = self.consecutive_spike_ticks.saturating_add(1);
        } else {
            self.consecutive_spike_ticks = 0;
        }
    }

    pub fn spike_window_open(&self) -> bool {
        self.consecutive_spike_ticks <= MAX_CONSECUTIVE_LAG_SPIKES
    }

    pub fn multiplier(&self, tick_ms: u32, _player_rtt_ms: u32) -> f64 {
        if tick_ms <= LAG_TICK_HEALTHY_MS || !self.spike_window_open() {
            return 1.0;
        }
        let tick_mult = tick_ms.min(LAG_TICK_SPIKE_MAX_MS) as f64 / 50.0;
        tick_mult.min(MAX_LAG_COMP_MULTIPLIER)
    }

    pub fn effective_speed_allowance(
        &self,
        base_max_speed: f64,
        tick_ms: u32,
        player_rtt_ms: u32,
    ) -> f64 {
        if !base_max_speed.is_finite() || base_max_speed <= 0.0 {
            return base_max_speed;
        }
        let mult = self.multiplier(tick_ms, player_rtt_ms);
        if mult <= 1.0 {
            base_max_speed
        } else {
            base_max_speed * mult
        }
    }
}

pub fn ac_rtt_burst_ticks(player_rtt_ms: u32) -> f64 {
    if player_rtt_ms <= LAG_RTT_HEALTHY_MS {
        return 0.0;
    }
    let bounded_ms = player_rtt_ms.min(LAG_RTT_SPIKE_MAX_MS.saturating_mul(2)) as f64;
    (bounded_ms / 50.0).min(LAG_RTT_BURST_MAX_TICKS)
}

// ---------- attack geometry & kill-aura cadence ----------

pub fn attack_angle_off_axis(
    yaw: f32,
    pitch: f32,
    eye: [f64; 3],
    target: [f64; 3],
) -> Option<f64> {
    let delta = [target[0] - eye[0], target[1] - eye[1], target[2] - eye[2]];
    let distance = (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt();
    if distance < 0.75 || !distance.is_finite() || !yaw.is_finite() || !pitch.is_finite() {
        return None;
    }
    let (yaw, pitch) = ((yaw as f64).to_radians(), (pitch as f64).to_radians());
    let facing = [-yaw.sin() * pitch.cos(), -pitch.sin(), yaw.cos() * pitch.cos()];
    let dot = (facing[0] * delta[0] + facing[1] * delta[1] + facing[2] * delta[2]) / distance;
    Some(dot.clamp(-1.0, 1.0).acos().to_degrees())
}

pub fn attack_segment_obstructed(
    eye: [f64; 3],
    target: [f64; 3],
    mut solid: impl FnMut(i32, i32, i32) -> bool,
) -> bool {
    let delta = [target[0] - eye[0], target[1] - eye[1], target[2] - eye[2]];
    let distance = (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt();
    if !distance.is_finite() || distance == 0.0 {
        return false;
    }
    let cell = |p: [f64; 3]| (p[0].floor() as i32, p[1].floor() as i32, p[2].floor() as i32);
    let start_cell = cell(eye);
    let end_cell = cell(target);
    let steps = (distance * 4.0).ceil() as usize;
    for i in 1..steps {
        let t = i as f64 / steps as f64;
        let pos = cell([
            eye[0] + delta[0] * t,
            eye[1] + delta[1] * t,
            eye[2] + delta[2] * t,
        ]);
        if pos != start_cell && pos != end_cell && solid(pos.0, pos.1, pos.2) {
            return true;
        }
    }
    false
}

pub fn attack_click_window(clicks: &mut VecDeque<Instant>, now: Instant) -> usize {
    while clicks
        .front()
        .is_some_and(|t| now.saturating_duration_since(*t) >= Duration::from_secs(1))
    {
        clicks.pop_front();
    }
    clicks.push_back(now);
    if clicks.len() > 32 {
        clicks.pop_front();
    }
    clicks.len()
}

pub fn ac_entity_interaction_reach_for(creative: bool, base_range: f64) -> f64 {
    let base = if base_range.is_finite() && base_range > 0.0 {
        base_range
    } else {
        3.0
    };
    let range = if creative { base.max(5.0) } else { base }.clamp(0.0, 64.0);
    range + 1.0
}

#[derive(Clone, Copy, Debug)]
struct AcAttackSample {
    at: Instant,
    yaw: f32,
    target: (i64, i64, i64),
}

const KA_WINDOW: Duration = Duration::from_secs(1);
const KA_WINDOW_CAP: usize = 64;
const KA_SNAP_WINDOW: Duration = Duration::from_millis(150);
const KA_SNAP_DEG: f64 = 120.0;
const KA_SNAP_VL: f64 = 1.5;
const KA_SWITCH_VL: f64 = 0.75;
const KA_FOV_DEG: f64 = 75.0;
const KA_FOV_VL: f64 = 0.75;
const KA_CPS_LIMIT: usize = 10;
const KA_CPS_VL: f64 = 0.5;
const KA_DECAY_PER_SEC: f64 = 1.5;
const KA_ALERT_VL: f64 = 4.0;
const KA_ALERT_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Debug, Default)]
pub struct AcKillAuraState {
    window: VecDeque<AcAttackSample>,
    vl: f64,
    vl_at: Option<Instant>,
    last_alert_at: Option<Instant>,
}

pub fn ac_yaw_delta_deg(a: f32, b: f32) -> f64 {
    let d = (a - b).abs().rem_euclid(360.0);
    let d = if d > 180.0 { 360.0 - d } else { d };
    f64::from(d)
}

impl AcKillAuraState {
    pub fn record_attack(
        &mut self,
        now: Instant,
        yaw: f32,
        target: (i64, i64, i64),
        angle_deg: Option<f64>,
    ) -> Option<String> {
        while self
            .window
            .front()
            .is_some_and(|s| now.saturating_duration_since(s.at) >= KA_WINDOW)
        {
            self.window.pop_front();
        }
        let prev = self.window.back().copied();
        let mut gain = 0.0;
        let mut signals: Vec<&'static str> = Vec::new();
        if let Some(p) = prev {
            if now.saturating_duration_since(p.at) < KA_SNAP_WINDOW {
                if yaw.is_finite() && p.yaw.is_finite() && ac_yaw_delta_deg(yaw, p.yaw) > KA_SNAP_DEG
                {
                    gain += KA_SNAP_VL;
                    signals.push("yaw snap");
                }
                if target != p.target {
                    gain += KA_SWITCH_VL;
                    signals.push("target switch");
                }
            }
        }
        self.window.push_back(AcAttackSample { at: now, yaw, target });
        if self.window.len() > KA_WINDOW_CAP {
            self.window.pop_front();
        }
        if self.window.len() > KA_CPS_LIMIT {
            gain += KA_CPS_VL;
            signals.push("attack cadence");
        }
        if angle_deg.is_some_and(|a| a > KA_FOV_DEG) {
            gain += KA_FOV_VL;
            signals.push("out-of-FOV hit");
        }
        if gain <= 0.0 {
            return None;
        }
        let elapsed = self
            .vl_at
            .map(|t| now.saturating_duration_since(t).as_secs_f64())
            .unwrap_or(0.0);
        let vl = (self.vl - elapsed * KA_DECAY_PER_SEC).max(0.0) + gain;
        self.vl = vl;
        self.vl_at = Some(now);
        let alert_due = self
            .last_alert_at
            .is_none_or(|t| now.saturating_duration_since(t) >= KA_ALERT_INTERVAL);
        if vl >= KA_ALERT_VL && alert_due {
            self.last_alert_at = Some(now);
            self.vl = KA_ALERT_VL;
            return Some(format!(
                "suspected kill-aura VL {vl:.1}: {}",
                signals.join(", ")
            ));
        }
        None
    }
}

// ---------- placement & geometry predicates ----------

pub fn ac_has_infinite_materials(gm: u8) -> bool {
    matches!(gm, 1 | 3)
}

pub fn ac_solid_ground_underfoot_with<F, I>((x, y, z): (f64, f64, f64), mut solid_boxes_at: F) -> bool
where
    F: FnMut(i32, i32, i32) -> Option<I>,
    I: IntoIterator<Item = ([f64; 3], [f64; 3])>,
{
    let min = [x - 0.3, y - 0.05, z - 0.3];
    let max = [x + 0.3, y + 1.0e-4, z + 0.3];
    for by in (min[1].floor() as i32 - 1)..=(max[1].floor() as i32) {
        for bz in (min[2].floor() as i32)..=(max[2].floor() as i32) {
            for bx in (min[0].floor() as i32)..=(max[0].floor() as i32) {
                let Some(boxes) = solid_boxes_at(bx, by, bz) else {
                    continue;
                };
                for (bmin, bmax) in boxes {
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
    false
}

pub fn ac_aabb_collides_new_solid<F, I>(
    from: (f64, f64, f64),
    to: (f64, f64, f64),
    height: f64,
    mut boxes_at: F,
) -> bool
where
    F: FnMut(i32, i32, i32) -> I,
    I: IntoIterator<Item = ([f64; 3], [f64; 3])>,
{
    const EPS: f64 = 1.0e-3;
    let half = 0.3 - EPS;
    let h = (height - EPS).max(EPS);
    let to_min = [to.0 - half, to.1 + EPS, to.2 - half];
    let to_max = [to.0 + half, to.1 + h, to.2 + half];
    let from_min = [from.0 - half, from.1 + EPS, from.2 - half];
    let from_max = [from.0 + half, from.1 + h, from.2 + half];

    let min_bx = to_min[0].floor() as i32;
    let max_bx = to_max[0].floor() as i32;
    let min_by = to_min[1].floor() as i32 - 1;
    let max_by = to_max[1].floor() as i32;
    let min_bz = to_min[2].floor() as i32;
    let max_bz = to_max[2].floor() as i32;

    if (max_bx - min_bx) > 3 || (max_by - min_by) > 4 || (max_bz - min_bz) > 3 {
        return false;
    }

    for by in min_by..=max_by {
        for bz in min_bz..=max_bz {
            for bx in min_bx..=max_bx {
                let mut hits_to = false;
                let mut hits_from = false;
                for (bmin, bmax) in boxes_at(bx, by, bz) {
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
                    if (0..3).all(|i| wmin[i] < to_max[i] && wmax[i] > to_min[i]) {
                        hits_to = true;
                    }
                    if (0..3).all(|i| wmin[i] < from_max[i] && wmax[i] > from_min[i]) {
                        hits_from = true;
                    }
                }
                if hits_to && !hits_from {
                    return true;
                }
            }
        }
    }
    false
}

pub fn ac_world_border_violation(
    from: (f64, f64, f64),
    to: (f64, f64, f64),
    bounds: (f64, f64, f64, f64),
) -> bool {
    const MARGIN: f64 = 0.5;
    let (min_x, min_z, max_x, max_z) = bounds;
    let to_dx = (min_x - to.0).max(to.0 - max_x).max(0.0);
    let to_dz = (min_z - to.2).max(to.2 - max_z).max(0.0);
    if to_dx <= MARGIN && to_dz <= MARGIN {
        return false;
    }
    let from_dx = (min_x - from.0).max(from.0 - max_x).max(0.0);
    let from_dz = (min_z - from.2).max(from.2 - max_z).max(0.0);
    if (from_dx > MARGIN || from_dz > MARGIN)
        && to_dx <= from_dx + 1.0e-6
        && to_dz <= from_dz + 1.0e-6
        && (to_dx + to_dz) < (from_dx + from_dz) - 1.0e-6
    {
        return false;
    }
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcMoveVerdict {
    /// Take the move; `ground` replaces the client's on-ground claim.
    Accept { ground: bool },
    /// Refuse the move and pull the player back.
    Setback,
}

// ---------- sign text & creative item NBT sanitizers ----------

pub const AC_SIGN_MAX_CHARS: usize = 384;

pub fn ac_is_format_code(c: char) -> bool {
    matches!(c, '0'..='9' | 'a'..='f' | 'k' | 'l' | 'm' | 'n' | 'o' | 'r')
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AcSignLine {
    pub line: String,
    pub was_sanitized: bool,
}

pub fn ac_sanitize_sign_line(line: &str, perm_level: u8) -> AcSignLine {
    let op = perm_level >= 2;
    let mut out = String::with_capacity(line.len().min(AC_SIGN_MAX_CHARS * 4));
    let mut sanitized = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        let code = c as u32;
        if code < 0x20 || code == 0x7f {
            sanitized = true;
            continue;
        }
        if c == '§' {
            if op {
                out.push(c);
                continue;
            }
            sanitized = true;
            if chars.peek().is_some_and(|n| ac_is_format_code(*n)) {
                chars.next();
            }
            continue;
        }
        out.push(c);
    }
    if out.chars().count() > AC_SIGN_MAX_CHARS {
        out = out.chars().take(AC_SIGN_MAX_CHARS).collect();
        sanitized = true;
    }
    if out.ends_with('§') {
        out.pop();
        sanitized = true;
    }
    AcSignLine {
        line: out,
        was_sanitized: sanitized,
    }
}

pub const AC_NBT_COMPONENTS: [i64; 11] = [0, 19, 27, 36, 37, 38, 39, 43, 54, 55, 56];
pub const AC_NBT_MAX_DEPTH: usize = 16;
pub const AC_NBT_MAX_PAYLOAD: usize = 32 * 1024;
pub const AC_ATTR_AMOUNT_MAX: f64 = 10_000.0;

pub fn ac_nbt_key_banned(key: &str) -> bool {
    matches!(key, "Command" | "auto" | "SpawnData" | "SpawnPotentials")
}

pub fn ac_attr_amount_ok(entry: &Tag) -> bool {
    let Tag::Compound(map) = entry else {
        return true;
    };
    for key in ["Amount", "amount"] {
        let Some(tag) = map.get(&NbtString::text(key)) else {
            continue;
        };
        let v = match tag {
            Tag::Double(bits) => f64::from_bits(*bits),
            Tag::Float(bits) => f64::from(f32::from_bits(*bits)),
            Tag::Int(v) => f64::from(*v),
            Tag::Long(v) => *v as f64,
            Tag::Short(v) => f64::from(*v),
            Tag::Byte(v) => f64::from(*v),
            _ => continue,
        };
        return v.is_finite() && v.abs() <= AC_ATTR_AMOUNT_MAX;
    }
    true
}

pub fn ac_sanitize_attr_list(tag: &mut Tag, depth: usize, changed: &mut bool) {
    let Tag::List(_, entries) = tag else {
        return;
    };
    let changed = &mut *changed;
    entries.retain_mut(|entry| {
        if !ac_attr_amount_ok(entry) {
            *changed = true;
            return false;
        }
        ac_sanitize_nbt(entry, depth + 1, &mut *changed)
    });
}

pub fn ac_sanitize_nbt(tag: &mut Tag, depth: usize, changed: &mut bool) -> bool {
    if depth > AC_NBT_MAX_DEPTH {
        *changed = true;
        return false;
    }
    match tag {
        Tag::Compound(map) => {
            let keys: Vec<NbtString> = map.keys().cloned().collect();
            for key in keys {
                let name = key.to_utf8().ok();
                if name.as_deref().is_some_and(ac_nbt_key_banned) {
                    map.remove(&key);
                    *changed = true;
                    continue;
                }
                let is_attr = name.is_some_and(|k| k == "AttributeModifiers");
                let drop = match map.get_mut(&key) {
                    Some(v @ Tag::List(_, _)) if is_attr => {
                        ac_sanitize_attr_list(v, depth, changed);
                        false
                    }
                    Some(v) => !ac_sanitize_nbt(v, depth + 1, changed),
                    None => false,
                };
                if drop {
                    map.remove(&key);
                }
            }
            true
        }
        Tag::List(_, values) => {
            let changed = &mut *changed;
            values.retain_mut(|v| ac_sanitize_nbt(v, depth + 1, &mut *changed));
            true
        }
        _ => true,
    }
}

pub fn ac_sanitize_nbt_payload(data: &[u8]) -> Option<Vec<u8>> {
    if data.is_empty() || data.len() > AC_NBT_MAX_PAYLOAD {
        return None;
    }
    let mut rest = data;
    let mut tag = nbt::read_network_nbt(&mut rest).ok()?;
    let mut changed = false;
    ac_sanitize_nbt(&mut tag, 0, &mut changed);
    if !changed {
        return Some(data.to_vec());
    }
    let mut out = nbt::write_network_nbt(&tag).ok()?;
    out.extend_from_slice(&data[data.len() - rest.len()..]);
    Some(out)
}

pub fn ac_sanitize_creative_count(count: i64, max_stack_size: i64) -> Option<i64> {
    if !(0..=99).contains(&count) {
        return None;
    }
    Some(count.min(max_stack_size.clamp(1, 99)))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AcCreativeSanitize {
    pub was_sanitized: bool,
    pub components_removed: usize,
}

#[cfg(test)]
#[path = "anticheat_tests.rs"]
mod anticheat_tests;
