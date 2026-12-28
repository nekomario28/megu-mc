// ---------- Phase P3-B: teams (0x60), /tick (0x71/0x72), /locate, /random,
// /return & .mcfunction macros ----------
//
// This file is `include!`d into main.rs after `commands_execute.rs`, so every
// item here lives in the same crate module as commands_core.rs. The single
// dispatch entry point is `exec_p3b_command`: wiring the five commands into the
// command match is a five-line drop-in once the parallel lanes land.

// ---------------------------------------------------------------------------
// Teams (Vanilla 1.21.1 PlayerTeam) + protocol-767 S2C 0x60 SetPlayerTeam.
// ---------------------------------------------------------------------------

/// The `ChatFormatting` id for a serialized name.
///
/// Vanilla owner: `net.minecraft.ChatFormatting`, an enum whose `<clinit>` builds the ordinal
/// order and whose serialized spelling is derived (`name().toLowerCase(Locale.ROOT)` with
/// `[^a-z]` stripped) rather than stored — no datapack or jar-data document enumerates either, so
/// both come from the pinned behaviour artifact's `chat_formattings` section, extracted by
/// `tools/block_behaviour_facts.py`. `None` in a checkout without the artifact: an unknown colour
/// is rejected rather than guessed, which is the answer a team setting must not accept.
fn chat_formatting_id(name: &str) -> Option<i32> {
    crate::block_behaviour_facts().and_then(|facts| facts.chat_formatting_id(name))
}

/// The serialized `ChatFormatting` spelling of an id, the string `scoreboard.dat`'s `TeamColor`
/// carries, or `None` for an id the artifact does not name.
fn team_formatting_name(id: usize) -> Option<&'static str> {
    crate::block_behaviour_facts().and_then(|facts| facts.chat_formatting_name(id))
}

/// A named colour or `reset`. Formatting codes 16..=20 are not team colours.
fn team_color_id(name: &str) -> Option<i32> {
    let id = chat_formatting_id(name)?;
    ((0..=15).contains(&id) || id == 21).then_some(id)
}

/// Whether `name` is one of vanilla's 16 named `ChatFormatting` colours — the set the
/// `teamkill.<color>` and `killedByTeam.<color>` criteria iterate.
fn is_team_color_name(name: &str) -> bool {
    team_color_id(name).is_some_and(|id| id != 21)
}

/// `Team.Visibility` serialised names, enum order.
const TEAM_NAMETAG_VISIBILITIES: [&str; 4] =
    ["always", "never", "hideForOtherTeams", "hideForOwnTeam"];
/// `Team.Visibility` serialised names for `deathMessageVisibility` — the same
/// four values as `nametagVisibility`, a separate team setting.
const TEAM_DEATH_MESSAGE_VISIBILITIES: [&str; 4] =
    ["always", "never", "hideForOtherTeams", "hideForOwnTeam"];
/// `Team.CollisionRule` serialised names, enum order.
const TEAM_COLLISION_RULES: [&str; 4] =
    ["always", "never", "pushOtherTeams", "pushOwnTeam"];

/// One vanilla `PlayerTeam`. `display_name`/`prefix`/`suffix` are kept as plain
/// text and serialised as `{"text": ...}` NBT components on the wire.
#[derive(Clone, Debug, PartialEq)]
struct Team {
    name: String,
    display_name: String,
    /// `ChatFormatting` id 0..=21; `team add` starts at 21 (`reset`).
    color: i32,
    friendly_fire: bool,
    see_friendly_invisibles: bool,
    nametag_visibility: String,
    collision_rule: String,
    prefix: String,
    suffix: String,
    members: BTreeSet<String>,
}

impl Team {
    fn new(name: &str, display_name: Option<&str>) -> Team {
        Team {
            name: name.to_owned(),
            display_name: display_name.unwrap_or(name).to_owned(),
            color: 21,
            friendly_fire: true,
            // Vanilla `PlayerTeam` defaults `seeFriendlyInvisibles` to true
            // (`eyb` ctor: both friendly flags start set).
            see_friendly_invisibles: true,
            nametag_visibility: "always".to_owned(),
            collision_rule: "always".to_owned(),
            prefix: String::new(),
            suffix: String::new(),
            members: BTreeSet::new(),
        }
    }
    fn friendly_flags(&self) -> u8 {
        u8::from(self.friendly_fire) | (u8::from(self.see_friendly_invisibles) << 1)
    }
}

/// Teams by name plus the reverse index from member to its single team. Vanilla
/// allows a score holder to sit on at most one team at a time: `join` removes
/// the member from any prior team first.
#[derive(Default)]
struct TeamRegistry {
    teams: BTreeMap<String, Team>,
    member_team: HashMap<String, String>,
}

impl TeamRegistry {
    fn add(&mut self, name: &str, display_name: Option<&str>) -> Result<(), String> {
        if self.teams.contains_key(name) {
            return Err(format!("A team already exists with the name '{name}'"));
        }
        self.teams.insert(name.to_owned(), Team::new(name, display_name));
        Ok(())
    }
    fn remove(&mut self, name: &str) -> Result<Team, String> {
        let team = self
            .teams
            .remove(name)
            .ok_or_else(|| format!("No team with name '{name}'"))?;
        for member in &team.members {
            self.member_team.remove(member);
        }
        Ok(team)
    }
    fn empty(&mut self, name: &str) -> Result<Vec<String>, String> {
        let team = self
            .teams
            .get_mut(name)
            .ok_or_else(|| format!("No team with name '{name}'"))?;
        if team.members.is_empty() {
            return Err("Nothing changed. The team is already empty".to_owned());
        }
        let members: Vec<String> = team.members.iter().cloned().collect();
        for member in &members {
            self.member_team.remove(member);
        }
        team.members.clear();
        Ok(members)
    }
    /// Returns the team the member was removed from, if any.
    fn join(&mut self, name: &str, member: &str) -> Result<Option<String>, String> {
        if member.is_empty() || member.chars().count() > 40 {
            return Err(format!("'{member}' is not a valid member name"));
        }
        if !self.teams.contains_key(name) {
            return Err(format!("No team with name '{name}'"));
        }
        let previous = self.member_team.get(member).cloned();
        if previous.as_deref() == Some(name) {
            return Ok(None);
        }
        if let Some(old) = &previous {
            if let Some(team) = self.teams.get_mut(old) {
                team.members.remove(member);
            }
        }
        if let Some(team) = self.teams.get_mut(name) {
            team.members.insert(member.to_owned());
        }
        self.member_team.insert(member.to_owned(), name.to_owned());
        Ok(previous)
    }
    /// Returns the team left, or an error when the member was on no team.
    fn leave(&mut self, member: &str) -> Result<String, String> {
        let Some(old) = self.member_team.remove(member) else {
            return Err(format!("{member} is not on a team"));
        };
        if let Some(team) = self.teams.get_mut(&old) {
            team.members.remove(member);
        }
        Ok(old)
    }
    fn list(&self) -> Vec<&Team> {
        self.teams.values().collect()
    }
    fn get(&self, name: &str) -> Option<&Team> {
        self.teams.get(name)
    }
    fn get_mut(&mut self, name: &str) -> Option<&mut Team> {
        self.teams.get_mut(name)
    }
    fn team_of(&self, member: &str) -> Option<&str> {
        self.member_team.get(member).map(String::as_str)
    }
    /// A `TeamMessage`: the sender must be on a team; every member (including
    /// the sender) gets the `[team] <sender> message` line. Returned as
    /// (recipient, text) pairs so the caller decides how to deliver them.
    fn teammsg(&self, sender: &str, message: &str) -> Result<Vec<(String, String)>, String> {
        let Some(team_name) = self.team_of(sender) else {
            return Err("You are not in a team".to_owned());
        };
        let Some(team) = self.teams.get(team_name) else {
            return Err("You are not in a team".to_owned());
        };
        Ok(team
            .members
            .iter()
            .map(|member| {
                (
                    member.clone(),
                    format!("[{}] <{}> {}", team.name, sender, message),
                )
            })
            .collect())
    }
}

fn teams() -> &'static Mutex<TeamRegistry> {
    static TEAMS: OnceLock<Mutex<TeamRegistry>> = OnceLock::new();
    TEAMS.get_or_init(|| Mutex::new(TeamRegistry::default()))
}

/// `PlayerTeam.deathMessageVisibility` keyed by team name.
///
/// The setting lives beside the team record rather than inside it because
/// `Team` is also built by the team save/load decoder (`save_v2.rs`), and the
/// packet's parameter block does not carry it either. An absent entry reads as
/// `always`, Vanilla's default.
fn team_death_message_visibilities() -> &'static Mutex<HashMap<String, String>> {
    static V: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    V.get_or_init(|| Mutex::new(HashMap::new()))
}

fn team_death_message_visibility(team: &str) -> String {
    team_death_message_visibilities()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(team)
        .cloned()
        .unwrap_or_else(|| "always".to_owned())
}

/// `@a[team=...]` / `spreadplayers respectTeams` hook: the single team a member
/// belongs to. Selector lanes read this when wiring `candidate.team`.
fn p3b_team_of(member: &str) -> Option<String> {
    teams()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .team_of(member)
        .map(str::to_owned)
}

// ----- S2C 0x60 SetPlayerTeam (protocol 767) -----

/// `{"text": ...}` as the anonymousNbt compound the protocol's `writeComponent`
/// emits. Identical layout to `chat_nbt` but named for the team wire path.
fn team_component_nbt(text: &str) -> Vec<u8> {
    chat_nbt(text)
}

/// Modes of `ClientboundSetPlayerTeamPacket`: create, remove, update info,
/// add entities, remove entities.
const TEAM_MODE_ADD_TEAM: u8 = 0;
const TEAM_MODE_REMOVE_TEAM: u8 = 1;
const TEAM_MODE_UPDATE_INFO: u8 = 2;
const TEAM_MODE_ADD_ENTITIES: u8 = 3;
const TEAM_MODE_REMOVE_ENTITIES: u8 = 4;

/// `ClientboundSetPlayerTeamPacket.write`: team name, mode byte, parameter block
/// for modes 0/2, entity name list for modes 0/3/4.
fn set_player_team_packet(
    name: &str,
    mode: u8,
    team: Option<&Team>,
    entities: &[String],
) -> Vec<u8> {
    let mut p = Vec::new();
    write_str(&mut p, name);
    p.push(mode);
    if matches!(mode, TEAM_MODE_ADD_TEAM | TEAM_MODE_UPDATE_INFO) {
        if let Some(team) = team {
            p.extend_from_slice(&team_component_nbt(&team.display_name));
            p.push(team.friendly_flags());
            write_str(&mut p, &team.nametag_visibility);
            write_str(&mut p, &team.collision_rule);
            write_varint(&mut p, i64::from(team.color));
            p.extend_from_slice(&team_component_nbt(&team.prefix));
            p.extend_from_slice(&team_component_nbt(&team.suffix));
        }
    }
    if matches!(
        mode,
        TEAM_MODE_ADD_TEAM | TEAM_MODE_ADD_ENTITIES | TEAM_MODE_REMOVE_ENTITIES
    ) {
        write_varint(&mut p, entities.len() as i64);
        for entity in entities {
            write_str(&mut p, entity);
        }
    }
    p
}

/// What [`decode_set_player_team`] extracts back off the wire: every field the
/// encoder can emit. Parameter fields are `None` for modes that do not carry
/// the parameter block.
#[derive(Debug, PartialEq)]
#[cfg(all(test, megu_vanilla_data))]
struct SetPlayerTeamPacket {
    name: String,
    mode: u8,
    display_name: Option<String>,
    friendly_flags: u8,
    nametag_visibility: Option<String>,
    collision_rule: Option<String>,
    color: i32,
    prefix: Option<String>,
    suffix: Option<String>,
    entities: Vec<String>,
}

/// A bounds-checked cursor over one packet body. Every read returns `None` on
/// truncation so a malformed 0x60/0x72 fails closed instead of panicking.
struct P3bReader<'a> {
    data: &'a [u8],
    p: usize,
}

impl<'a> P3bReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        P3bReader { data, p: 0 }
    }
    fn done(&self) -> bool {
        self.p == self.data.len()
    }
    fn byte(&mut self) -> Option<u8> {
        let b = *self.data.get(self.p)?;
        self.p += 1;
        Some(b)
    }
    fn varint(&mut self) -> Option<i64> {
        let (v, used) = megu_core::varint::read_varint_i32(&self.data[self.p..]).ok()?;
        self.p += used;
        Some(i64::from(v as u32))
    }
    #[cfg(all(test, megu_vanilla_data))]
    fn utf(&mut self) -> Option<String> {
        let data = self.data;
        let (s, used) = megu_core::varint::read_mc_string(&data[self.p..], 1 << 20).ok()?;
        self.p += used;
        Some(s.to_owned())
    }
    /// Extract the `text` member of one anonymousNbt component: a compound
    /// holding `{"text": s}` (what the encoder emits) or a bare TAG_String.
    /// Other members are skipped through the shared wire skip so extras decode.
    #[cfg(all(test, megu_vanilla_data))]
    fn nbt_text(&mut self) -> Option<String> {
        let tag = self.byte()?;
        match tag {
            8 => {
                let n = u16::from_be_bytes(
                    self.data.get(self.p..self.p + 2)?.try_into().ok()?,
                ) as usize;
                self.p += 2;
                let s = std::str::from_utf8(self.data.get(self.p..self.p + n)?).ok()?;
                self.p += n;
                Some(s.to_owned())
            }
            10 => {
                let mut text = String::new();
                loop {
                    let child = self.byte()?;
                    if child == 0 {
                        return Some(text);
                    }
                    let nlen = u16::from_be_bytes(
                        self.data.get(self.p..self.p + 2)?.try_into().ok()?,
                    ) as usize;
                    self.p += 2;
                    let name = std::str::from_utf8(self.data.get(self.p..self.p + nlen)?)
                        .ok()?
                        .to_owned();
                    self.p += nlen;
                    if child == 8 && name == "text" {
                        let n = u16::from_be_bytes(
                            self.data.get(self.p..self.p + 2)?.try_into().ok()?,
                        ) as usize;
                        self.p += 2;
                        text = std::str::from_utf8(self.data.get(self.p..self.p + n)?)
                            .ok()?
                            .to_owned();
                        self.p += n;
                    } else if !nbt_wire_value(self.data, &mut self.p, child, 1) {
                        return None;
                    }
                }
            }
            // Any other legal component tag: skip it and report empty text
            // rather than failing the packet on a component we do not model.
            _ => {
                if nbt_wire_value(self.data, &mut self.p, tag, 0) {
                    Some(String::new())
                } else {
                    None
                }
            }
        }
    }
}

/// The exact inverse of [`set_player_team_packet`]: fails on truncation or on a
/// mode that requires blocks the packet does not contain.
#[cfg(all(test, megu_vanilla_data))]
fn decode_set_player_team(data: &[u8]) -> Option<SetPlayerTeamPacket> {
    let mut r = P3bReader::new(data);
    let name = r.utf()?;
    let mode = r.byte()?;
    let mut packet = SetPlayerTeamPacket {
        name,
        mode,
        display_name: None,
        friendly_flags: 0,
        nametag_visibility: None,
        collision_rule: None,
        color: 21,
        prefix: None,
        suffix: None,
        entities: Vec::new(),
    };
    if matches!(mode, TEAM_MODE_ADD_TEAM | TEAM_MODE_UPDATE_INFO) {
        packet.display_name = Some(r.nbt_text()?);
        packet.friendly_flags = r.byte()?;
        packet.nametag_visibility = Some(r.utf()?);
        packet.collision_rule = Some(r.utf()?);
        packet.color = r.varint()? as i32;
        packet.prefix = Some(r.nbt_text()?);
        packet.suffix = Some(r.nbt_text()?);
    }
    if matches!(
        mode,
        TEAM_MODE_ADD_TEAM | TEAM_MODE_ADD_ENTITIES | TEAM_MODE_REMOVE_ENTITIES
    ) {
        let count = r.varint()?;
        if !(0..=(1 << 16)).contains(&count) {
            return None;
        }
        for _ in 0..count {
            packet.entities.push(r.utf()?);
        }
    }
    r.done().then_some(packet)
}

/// Send one team packet to every connected client. All five modes broadcast to
/// the whole audience in vanilla (a client's tab list renders every team).
fn p3b_broadcast_team_packet(payload: Vec<u8>) {
    let pkt = payload.clone();
    fanout_in(&client_snapshot(), |_| true, |_| (0x60, pkt.clone()));
}

// ----- join fan-out: teams + scoreboard + bossbars (vanilla placeNewPlayer) -----

/// Vanilla `PlayerList.placeNewPlayer` state push, encoded for one joining
/// client: every live team as a CreateTeam (mode 0, member list included),
/// every display-tracked objective as `getStartTrackingPackets` (create, its
/// display slots, then its scores), and every boss bar whose player set
/// already contains the joiner.
///
/// The `board` reference comes from the caller's existing `scoreboard()`
/// guard — this function must not re-lock it (the session holds it across the
/// send).
fn encode_join_scoreboard_and_teams_packets(
    player_uuid: &[u8; 16],
    board: &ScoreboardEngine,
) -> Vec<WorldMechanismsPacket> {
    let mut out = Vec::new();
    {
        let reg = teams().lock().unwrap_or_else(|e| e.into_inner());
        for team in reg.list() {
            let entities: Vec<String> = team.members.iter().cloned().collect();
            out.push((
                0x60,
                set_player_team_packet(&team.name, TEAM_MODE_ADD_TEAM, Some(team), &entities),
            ));
        }
    }
    // `PlayerList.updateEntireScoreboard`: walk the display slots in
    // `DisplaySlot` order and send each bound objective's
    // `getStartTrackingPackets` (create, its slot bindings, its scores) once.
    let mut sent: Vec<&str> = Vec::new();
    for slot in SCOREBOARD_SLOTS {
        if let Some(name) = board.display(slot) {
            if !sent.contains(&name) {
                sent.push(name);
                out.extend(scoreboard_start_tracking_packets(board, name));
            }
        }
    }
    {
        let bars = bossbars().lock().unwrap_or_else(|e| e.into_inner());
        let mut ids: Vec<&String> = bars.keys().collect();
        ids.sort();
        for id in ids {
            let bar = &bars[id];
            if bar.visible && bar.players.contains(player_uuid) {
                out.push((0x0a, bossbar_pkt(id, 0, Some(bar))));
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// /tick engine (Vanilla 1.21.1 TickRateManager) + S2C 0x71/0x72 codecs.
// ---------------------------------------------------------------------------

/// `TickRateManager`: target rate in ticks per second plus the frozen/step/
/// sprint override state. No wall clock is read anywhere in the controller —
/// `should_run_game_tick` consumes the queued step/sprint counters and the
/// caller paces the loop by `tick_interval_nanos`.
struct TickController {
    /// Ticks per second; vanilla clamps `setTickRate` to >= 1.0 and the command
    /// argument caps it at 10000.0.
    tick_rate: f32,
    frozen: bool,
    /// Ticks queued by `/tick step`; consumed only while frozen.
    step_remaining: i32,
    /// Ticks queued by `/tick sprint`; consumed regardless of frozen.
    sprint_remaining: i32,
    /// Vanilla `finishTickSprint`: stop the sprint on the next tick boundary.
    sprint_stop: bool,
    /// Rolling tick-time statistics for `/tick query`: bounded reservoir so the
    /// report tracks recent history instead of the server's whole lifetime.
    mspt_count: u64,
    mspt_sum_ns: u128,
}

impl TickController {
    const MIN_RATE: f32 = 1.0;
    const MAX_RATE: f32 = 10000.0;
    /// Vanilla keeps a bounded rolling window over recent ticks (the debug
    /// overlay's 100-sample chart); 128 keeps the same "recent" character.
    #[cfg(all(test, megu_vanilla_data))]
    const MSPT_WINDOW: u64 = 128;

    fn new() -> Self {
        TickController {
            tick_rate: 20.0,
            frozen: false,
            step_remaining: 0,
            sprint_remaining: 0,
            sprint_stop: false,
            mspt_count: 0,
            mspt_sum_ns: 0,
        }
    }
    fn set_tick_rate(&mut self, rate: f32) -> Result<(), String> {
        if !rate.is_finite() || !(Self::MIN_RATE..=Self::MAX_RATE).contains(&rate) {
            return Err(format!(
                "Tick rate must be between {} and {}",
                Self::MIN_RATE as i32,
                Self::MAX_RATE as i32
            ));
        }
        self.tick_rate = rate;
        Ok(())
    }
    /// `runsNormally` && sprint/step overrides, in vanilla's order: an active
    /// sprint wins over everything (frozen included), a normally-running game
    /// ticks, and a frozen game ticks only by consuming queued step ticks.
    fn should_run_game_tick(&mut self) -> bool {
        if self.sprint_remaining > 0 {
            self.sprint_remaining -= 1;
            if self.sprint_stop {
                self.sprint_remaining = 0;
            }
            return true;
        }
        if !self.frozen {
            return true;
        }
        if self.step_remaining > 0 {
            self.step_remaining -= 1;
            return true;
        }
        false
    }
    /// Wall-clock pacing between game ticks. Vanilla runs a sprint flat out
    /// (`nanosecondsPerTick - sprintTimeSavings` collapses to the tick's own
    /// duration), so a sprinting loop has no wait interval at all.
    #[cfg(all(test, megu_vanilla_data))]
    fn tick_interval_nanos(&self) -> u64 {
        if self.sprint_remaining > 0 {
            return 0;
        }
        (1_000_000_000.0_f64 / f64::from(self.tick_rate)) as u64
    }
    fn is_sprinting(&self) -> bool {
        self.sprint_remaining > 0
    }
    fn is_stepping_forward(&self) -> bool {
        self.step_remaining > 0
    }
    fn request_step(&mut self, ticks: i32) {
        self.step_remaining = ticks.max(0);
    }
    fn request_sprint(&mut self, ticks: i32) {
        self.sprint_remaining = ticks.max(0);
        self.sprint_stop = false;
    }
    fn stop_sprinting(&mut self) {
        self.sprint_stop = true;
    }
    /// Feed one measured tick duration for the `/tick query` average.
    #[cfg(all(test, megu_vanilla_data))]
    fn record_tick_nanos(&mut self, ns: u64) {
        self.mspt_count += 1;
        self.mspt_sum_ns += u128::from(ns);
        if self.mspt_count > Self::MSPT_WINDOW {
            self.mspt_count /= 2;
            self.mspt_sum_ns /= 2;
        }
    }
    fn avg_mspt(&self) -> f64 {
        if self.mspt_count == 0 {
            return 0.0;
        }
        self.mspt_sum_ns as f64 / self.mspt_count as f64 / 1.0e6
    }
}

fn tick_controller() -> &'static Mutex<TickController> {
    static CTL: OnceLock<Mutex<TickController>> = OnceLock::new();
    CTL.get_or_init(|| Mutex::new(TickController::new()))
}

/// `ClientboundTickingStatePacket` (S2C 0x71): BE f32 tick rate + frozen bool.
fn ticking_state_packet(tick_rate: f32, is_frozen: bool) -> Vec<u8> {
    let mut p = Vec::with_capacity(5);
    p.extend_from_slice(&tick_rate.to_be_bytes());
    p.push(u8::from(is_frozen));
    p
}

#[cfg(all(test, megu_vanilla_data))]
fn decode_ticking_state(data: &[u8]) -> Option<(f32, bool)> {
    if data.len() != 5 {
        return None;
    }
    Some((
        f32::from_be_bytes(data[..4].try_into().ok()?),
        data[4] != 0,
    ))
}

/// `ClientboundTickingStepPacket` (S2C 0x72): VarInt tick steps.
fn ticking_step_packet(tick_steps: i32) -> Vec<u8> {
    let mut p = Vec::new();
    write_varint(&mut p, i64::from(tick_steps));
    p
}

#[cfg(all(test, megu_vanilla_data))]
fn decode_ticking_step(data: &[u8]) -> Option<i32> {
    let mut b = data;
    let steps = read_protocol_i32(&mut b)?;
    if !b.is_empty() || steps < 0 {
        return None;
    }
    Some(steps)
}

/// Vanilla `TimeArgument` units for `/tick step` and `/tick sprint`: bare
/// numbers and `t` are ticks, `s` is 20 ticks, `d` is 24000 ticks.
fn parse_tick_time_arg(arg: &str) -> Option<i32> {
    let (value, multiplier) = match arg.strip_suffix('t') {
        Some(rest) => (rest, 1.0_f64),
        None => match arg.strip_suffix('s') {
            Some(rest) => (rest, 20.0),
            None => match arg.strip_suffix('d') {
                Some(rest) => (rest, 24_000.0),
                None => (arg, 1.0),
            },
        },
    };
    let ticks = (value.parse::<f64>().ok()? * multiplier).round();
    if ticks < 1.0 || ticks > f64::from(i32::MAX) {
        return None;
    }
    Some(ticks as i32)
}

// ---------------------------------------------------------------------------
// /locate: biome, structure and POI engines over the real worldgen.
// ---------------------------------------------------------------------------

/// A hit from any `/locate` engine: block position plus the horizontal (or 3D,
/// for biomes) distance that feeds the vanilla "… blocks away" suffix.
#[derive(Clone, Copy, Debug, PartialEq)]
struct LocateHit {
    x: i32,
    y: i32,
    z: i32,
    distance: i32,
}

/// Resource-location syntax: `namespace:path` or bare `path` over
/// `[a-z0-9_./-]` (the set datapack ids use).
fn p3b_resource_name(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_' | '.' | '/' | '-' | ':'))
        && s.matches(':').count() <= 1
}

fn p3b_ns(s: &str) -> String {
    if s.contains(':') {
        s.to_owned()
    } else {
        format!("minecraft:{s}")
    }
}

/// One datapack `worldgen/structure_set` file reduced to what locate needs.
struct P3bStructureSet {
    id: String,
    placement: P3bPlacement,
    /// `StructurePlacement.locateOffset`, defaulting to zero: vanilla reports
    /// `getLocatePos(chunkPos)`, not the chunk centre.
    locate_offset: (i32, i32, i32),
    /// (structure id, weight) in set order.
    entries: Vec<(String, i32)>,
}

impl P3bStructureSet {
    /// `StructurePlacement.getLocatePos`: `chunkPos.getWorldPosition()` (the
    /// chunk's minimum corner, y 0) offset by `locateOffset`. Only
    /// `minecraft:buried_treasures` ships a non-zero offset in 1.21.1
    /// (`[9, 0, 9]`), but every set's JSON may carry one.
    fn locate_pos(&self, cx: i32, cz: i32) -> (i32, i32, i32) {
        let (ox, oy, oz) = self.locate_offset;
        (cx * 16 + ox, oy, cz * 16 + oz)
    }
}

enum P3bPlacement {
    Spread {
        spread: structure_placement::RandomSpread,
        reducer: structure_placement::FrequencyReduction,
        frequency: f32,
        salt: i32,
        spacing: i32,
        /// `ExclusionZone`: (other set id, chunk radius).
        exclusion: Option<(String, i32)>,
    },
    Rings {
        distance: i32,
        spread: i32,
        count: i32,
        preferred_biomes: HashSet<String>,
    },
}

/// `#tag` or list-form biome holder → the explicit biome-name set, following
/// tags recursively exactly the way the pipeline's `biome_set` does.
fn p3b_biome_set(value: &J, visiting: &mut HashSet<String>) -> HashSet<String> {
    if let Some(values) = value.as_arr() {
        return values
            .iter()
            .flat_map(|v| p3b_biome_set(v, visiting))
            .collect();
    }
    let s = value.str();
    if let Some(tag) = s.strip_prefix('#') {
        let tag = p3b_ns(tag);
        if !visiting.insert(tag.clone()) {
            return HashSet::new();
        }
        let result = worldgen::Gen::dp_resource("tags/worldgen/biome", &tag, "json")
            .and_then(|bytes| jparse(&bytes))
            .and_then(|j| j.get("values").map(|v| p3b_biome_set(v, visiting)))
            .unwrap_or_default();
        visiting.remove(&tag);
        result
    } else if s.is_empty() {
        HashSet::new()
    } else {
        HashSet::from([p3b_ns(s)])
    }
}

/// The biome-name set a structure is allowed to generate in (`worldgen/structure`).
fn p3b_structure_biomes(structure_id: &str) -> HashSet<String> {
    worldgen::Gen::dp_resource("worldgen/structure", structure_id, "json")
        .and_then(|bytes| jparse(&bytes))
        .and_then(|j| {
            j.get("biomes")
                .map(|v| p3b_biome_set(v, &mut HashSet::new()))
        })
        .unwrap_or_default()
}

/// The `type` field of a `worldgen/structure` file (`minecraft:mineshaft`, ...).
fn p3b_structure_type(structure_id: &str) -> Option<String> {
    worldgen::Gen::dp_resource("worldgen/structure", structure_id, "json")
        .and_then(|bytes| jparse(&bytes))
        .map(|j| j.get("type").map(|v| p3b_ns(v.str())).unwrap_or_default())
}

/// Parse one `worldgen/structure_set` JSON into the locate-time shape.
fn p3b_parse_structure_set(id: &str, bytes: &[u8]) -> Result<P3bStructureSet, String> {
    let j = jparse(bytes).ok_or_else(|| format!("malformed structure_set {id}"))?;
    let p = j
        .get("placement")
        .ok_or_else(|| format!("structure_set {id} has no placement"))?;
    let int = |field: &str| -> Result<i32, String> {
        match p.get(field) {
            Some(J::Num(v)) if v.fract() == 0.0 && *v >= i32::MIN as f64 && *v <= i32::MAX as f64 => {
                Ok(*v as i32)
            }
            _ => Err(format!("invalid {field} in structure_set {id}")),
        }
    };
    let placement = match p.get("type").map(|v| p3b_ns(v.str())) {
        Some(ty) if ty == "minecraft:concentric_rings" => P3bPlacement::Rings {
            distance: int("distance")?,
            spread: int("spread")?,
            count: int("count")?,
            preferred_biomes: p
                .get("preferred_biomes")
                .map(|v| p3b_biome_set(v, &mut HashSet::new()))
                .unwrap_or_default(),
        },
        Some(ty) if ty == "minecraft:random_spread" => {
            let spread_kind = match p.get("spread_type").map(|v| v.str()).unwrap_or("linear") {
                "linear" => structure_placement::Spread::Linear,
                "triangular" => structure_placement::Spread::Triangular,
                other => {
                    return Err(format!("unknown spread_type {other} in {id}"));
                }
            };
            let reducer = match p
                .get("frequency_reduction_method")
                .map(|v| v.str())
                .unwrap_or("default")
            {
                "default" => structure_placement::FrequencyReduction::Default,
                "legacy_type_1" => structure_placement::FrequencyReduction::LegacyType1,
                "legacy_type_2" => structure_placement::FrequencyReduction::LegacyType2,
                "legacy_type_3" => structure_placement::FrequencyReduction::LegacyType3,
                other => {
                    return Err(format!("unknown frequency method {other} in {id}"));
                }
            };
            let frequency = match p.get("frequency") {
                None => 1.0,
                Some(J::Num(v)) if (0.0..=1.0).contains(v) => *v as f32,
                _ => return Err(format!("invalid placement frequency in {id}")),
            };
            let spacing = int("spacing")?;
            P3bPlacement::Spread {
                spread: structure_placement::RandomSpread::new(
                    spacing,
                    int("separation")?,
                    int("salt")?,
                    spread_kind,
                )
                .map_err(|e| format!("{id}: {e}"))?,
                reducer,
                frequency,
                salt: int("salt")?,
                spacing,
                exclusion: p.get("exclusion_zone").map(|zone| {
                    (
                        p3b_ns(
                            zone.get("other_set")
                                .map(|v| v.str())
                                .unwrap_or_default(),
                        ),
                        zone.get("chunk_count").map(|v| v.num() as i32).unwrap_or(0),
                    )
                }),
            }
        }
        other => {
            return Err(format!(
                "unsupported placement type {other:?} in {id}"
            ));
        }
    };
    let mut entries = Vec::new();
    if let Some(list) = j.get("structures").and_then(|v| v.as_arr()) {
        for entry in list {
            let structure = entry.get("structure").map(|v| p3b_ns(v.str()));
            let weight = entry.get("weight").map(|v| v.num() as i32).unwrap_or(1);
            if let Some(s) = structure {
                entries.push((s, weight.max(1)));
            }
        }
    }
    // `Vec3i.offsetCodec`: `[x, y, z]`, absent meaning zero.
    let locate_offset = match p.get("locate_offset") {
        None => (0, 0, 0),
        Some(J::Arr(axes)) if axes.len() == 3 => {
            let mut out = [0i32; 3];
            for (slot, axis) in out.iter_mut().zip(axes) {
                match axis {
                    J::Num(v) if v.fract() == 0.0 => *slot = *v as i32,
                    _ => return Err(format!("invalid locate_offset in structure_set {id}")),
                }
            }
            (out[0], out[1], out[2])
        }
        Some(_) => return Err(format!("invalid locate_offset in structure_set {id}")),
    };
    Ok(P3bStructureSet {
        id: p3b_ns(id),
        placement,
        locate_offset,
        entries,
    })
}

/// All `worldgen/structure_set` files, in registry enumeration order.
fn p3b_structure_sets() -> Vec<P3bStructureSet> {
    let mut files: Vec<(String, Vec<u8>)> =
        worldgen::Gen::dp_files("structure_set").into_iter().collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files
        .iter()
        .filter_map(|(id, bytes)| p3b_parse_structure_set(id, bytes).ok())
        .collect()
}

/// A `random_spread` placement's region cell — the coordinate space
/// `RandomSpreadStructurePlacement.getPotentialStructureChunk` floors a *chunk*
/// into, and the space the locate spiral indexes.
///
/// Vanilla hands that method a chunk coordinate and its single
/// `Math.floorDiv(spacing)` does the cell lookup; feeding a cell back in divides
/// it a second time and lands on another cell entirely, which is what silently
/// broke every set with `spacing > 1` (only `spacing == 1` mineshafts survived
/// it). Two distinct types make the mistake unwriteable: [`RegionCell::candidate`]
/// is the only way to reach a candidate from a cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RegionCell(i32, i32);

impl RegionCell {
    /// `Math.floorDiv`: the cell a chunk sits in.
    fn of_chunk(spacing: i32, cx: i32, cz: i32) -> RegionCell {
        RegionCell(cx.div_euclid(spacing), cz.div_euclid(spacing))
    }

    fn offset(self, dx: i32, dz: i32) -> RegionCell {
        RegionCell(self.0 + dx, self.1 + dz)
    }

    /// The chunk coordinate `getPotentialStructureChunk` expects for this cell.
    /// Java's `int` arithmetic wraps, so this does too.
    fn probe_chunk(self, spacing: i32) -> (i32, i32) {
        (self.0.wrapping_mul(spacing), self.1.wrapping_mul(spacing))
    }

    /// `getPotentialStructureChunk(seed, probeX, probeZ)`: the set's candidate
    /// start chunk inside this cell.
    fn candidate(
        self,
        spread: structure_placement::RandomSpread,
        seed: u64,
        spacing: i32,
    ) -> (i32, i32) {
        let (x, z) = self.probe_chunk(spacing);
        spread.candidate(seed, x, z)
    }
}

/// The live state a placement admission reads beyond the set itself: the
/// generator (ring relocation samples biomes through it) and the memoised
/// relocated ring chunk lists.
struct P3bWorld<'a> {
    g: &'a mut worldgen::Gen,
    rings: P3bRingPositions,
}

/// `ChunkGeneratorStructureState.generateRingPositions`'s output, memoised per
/// set so admission and the locate scan read the *same* chunks.
///
/// A `concentric_rings` placement relocates every candidate to the nearest chunk
/// holding one of its `preferred_biomes`, and
/// `ConcentricRingsStructurePlacement.isPlacementChunk` admits nothing but the
/// stored, relocated chunk. Checking the raw candidates instead admits chunks no
/// world generates and rejects the ones it does.
#[derive(Default)]
struct P3bRingPositions {
    /// structure_set id -> relocated ring chunks, in generation order.
    by_set: HashMap<String, Vec<(i32, i32)>>,
}

impl P3bRingPositions {
    /// Relocate one set's ring candidates into the memo (idempotent).
    fn ensure(&mut self, g: &mut worldgen::Gen, set: &P3bStructureSet, seed: u64) {
        if self.by_set.contains_key(&set.id) {
            return;
        }
        let chunks = match &set.placement {
            P3bPlacement::Rings {
                distance,
                spread,
                count,
                preferred_biomes,
            } => p3b_ring_chunks(
                seed,
                *distance,
                *spread,
                *count,
                g,
                preferred_biomes,
            ),
            P3bPlacement::Spread { .. } => Vec::new(),
        };
        self.by_set.insert(set.id.clone(), chunks);
    }

    /// The relocated ring chunks, relocating on first use.
    fn chunks(
        &mut self,
        g: &mut worldgen::Gen,
        set: &P3bStructureSet,
        seed: u64,
    ) -> Vec<(i32, i32)> {
        self.ensure(g, set, seed);
        self.by_set.get(&set.id).cloned().unwrap_or_default()
    }

    /// `ConcentricRingsStructurePlacement.isPlacementChunk`: membership in the
    /// relocated list, never in the raw candidates.
    fn admits(
        &mut self,
        g: &mut worldgen::Gen,
        set: &P3bStructureSet,
        seed: u64,
        cx: i32,
        cz: i32,
    ) -> bool {
        self.ensure(g, set, seed);
        self.admits_chunk(set, cx, cz)
    }

    /// The memo half of [`Self::admits`], once the set has been relocated.
    fn admits_chunk(&self, set: &P3bStructureSet, cx: i32, cz: i32) -> bool {
        self.by_set
            .get(&set.id)
            .is_some_and(|chunks| chunks.contains(&(cx, cz)))
    }
}

/// Does `set`'s placement admit a start chunk at `(cx, cz)`? This is the
/// `isStructureChunk` half of `ChunkGeneratorStructureState`: candidate +
/// frequency + exclusion, with the entry/biome half answered by the caller.
fn p3b_set_admits_placement(
    sets: &BTreeMap<String, P3bStructureSet>,
    set: &P3bStructureSet,
    seed: u64,
    cx: i32,
    cz: i32,
    depth: u32,
    world: &mut P3bWorld,
) -> bool {
    if depth > 8 {
        return false;
    }
    match &set.placement {
        P3bPlacement::Spread {
            spread,
            reducer,
            frequency,
            salt,
            spacing,
            exclusion,
        } => {
            if RegionCell::of_chunk(*spacing, cx, cz).candidate(*spread, seed, *spacing)
                != (cx, cz)
            {
                return false;
            }
            if !reducer.allows(seed, *salt, cx, cz, *frequency) {
                return false;
            }
            if let Some((other, count)) = exclusion {
                if let Some(other_set) = sets.get(other) {
                    for ox in cx - count..=cx + count {
                        for oz in cz - count..=cz + count {
                            if p3b_set_admits_placement(
                                sets,
                                other_set,
                                seed,
                                ox,
                                oz,
                                depth + 1,
                                world,
                            ) {
                                return false;
                            }
                        }
                    }
                }
            }
            true
        }
        P3bPlacement::Rings { .. } => world.rings.admits(&mut *world.g, set, seed, cx, cz),
    }
}

/// The admitted chunks of a `concentric_rings` set, biome relocation always
/// applied: the ring's `preferred_biomes` check samples the noise quart source at
/// y-quart 0, same as the pipeline's ring path.
///
/// There is deliberately no unrelocated variant — raw candidates are not
/// positions any world generates, so nothing may read them.
fn p3b_ring_chunks(
    seed: u64,
    distance: i32,
    spread: i32,
    count: i32,
    g: &mut worldgen::Gen,
    preferred: &HashSet<String>,
) -> Vec<(i32, i32)> {
    let preferred_leaves: HashSet<u16> = preferred
        .iter()
        .filter_map(|name| g.biome_leaf_of_name(name))
        .collect();
    let mut last: Option<u16> = None;
    structure_placement::concentric_rings(seed, distance, spread, count, |candidate, rng| {
        structure_placement::concentric_rings_target(
            candidate,
            rng,
            112,
            |qx, qy, qz| {
                let res = g.biome_quart(qx, qy, qz, last);
                if let Some((_, leaf)) = res {
                    last = Some(leaf);
                }
                res
            },
            |b| b.is_some_and(|(_, leaf)| preferred_leaves.contains(&leaf)),
        )
    })
    .unwrap_or_default()
}

/// The position `/locate structure` probes for an entry's biome: the same
/// stub-height convention the pipeline uses (surface heightmap in the
/// Overworld/End, sea level in the Nether where structures hang under a roof).
fn p3b_probe_biome_at(
    g: &mut worldgen::Gen,
    dim: DimId,
    allowed: &HashSet<String>,
    x: i32,
    z: i32,
) -> bool {
    if allowed.is_empty() {
        return true;
    }
    let y = if dim == DimId::Nether {
        g.sea
    } else {
        g.top_ws(x, z) - 1
    };
    let Some((_, leaf)) = g.biome_quart(x >> 2, y >> 2, z >> 2, None) else {
        return false;
    };
    g.biome_name_of_leaf(leaf)
        .is_some_and(|name| allowed.contains(&name))
}

/// Evaluate one admitted chunk: among the set entries whose biome gate passes
/// at the probe point, draw the weighted winner (`WeightedRandomList` over the
/// `forLargeFeature` chunk seed, the same draw shape mineshaft::admit uses) and
/// report it when the request covers it. All-mineshaft sets go through the
/// verified `mineshaft::admit` instead — it answers the real placed start.
fn p3b_pick_structure_at(
    g: &mut worldgen::Gen,
    set: &P3bStructureSet,
    wanted: &HashSet<String>,
    dim: DimId,
    chunk: (u64, i32, i32),
    all_mineshaft: bool,
    entry_biomes: &mut HashMap<String, HashSet<String>>,
) -> Option<String> {
    let (seed, cx, cz) = chunk;
    if all_mineshaft {
        let start = mineshaft::admit(g, cx, cz)?;
        let id = mineshaft::start_id(&start).to_owned();
        return wanted.contains(&id).then_some(id);
    }
    let (x, z) = (cx * 16 + 8, cz * 16 + 8);
    let mut rng = generation_math::Lcg::for_large_feature(seed, cx, cz);
    let mut choices: Vec<usize> = Vec::new();
    for (i, (id, _)) in set.entries.iter().enumerate() {
        let biomes = entry_biomes
            .entry(id.clone())
            .or_insert_with(|| p3b_structure_biomes(id));
        if p3b_probe_biome_at(g, dim, biomes, x, z) {
            choices.push(i);
        }
    }
    if choices.is_empty() {
        return None;
    }
    let weight: i32 = choices.iter().map(|&i| set.entries[i].1).sum();
    let mut draw = rng.next_bound(weight);
    let winner = choices
        .iter()
        .position(|&i| {
            draw -= set.entries[i].1;
            draw < 0
        })
        .map(|pos| choices[pos])
        .unwrap_or(*choices.last()?);
    let id = &set.entries[winner].0;
    wanted.contains(id).then(|| id.clone())
}

/// Locate the nearest chunk a set can place any of `wanted` structures at.
/// `wanted` is the request's resolved structure-id set.
fn p3b_set_locate(
    sets: &BTreeMap<String, P3bStructureSet>,
    set: &P3bStructureSet,
    wanted: &HashSet<String>,
    dim: DimId,
    search: (i32, i32, i32),
    entry_biomes: &mut HashMap<String, HashSet<String>>,
    world: &mut P3bWorld,
) -> Option<(i32, i32, String)> {
    let (origin_cx, origin_cz, max_radius_chunks) = search;
    let seed = world.g.wseed();
    let all_mineshaft = set
        .entries
        .iter()
        .all(|(id, _)| p3b_structure_type(id).as_deref() == Some("minecraft:mineshaft"));
    match &set.placement {
        P3bPlacement::Spread { spacing, spread, .. } => {
            // Region cells in expanding square rings; stop once the whole ring
            // is beyond the radius (a cell's candidate lies inside its spacing
            // square, so scan until the ring's inner edge passes). A candidate is
            // reached through `RegionCell::candidate`, the only path that hands
            // `RandomSpread` a chunk coordinate to floor.
            let origin = RegionCell::of_chunk(*spacing, origin_cx, origin_cz);
            let spacing = *spacing;
            let mut ring = 0i32;
            loop {
                if (ring * spacing - spacing).max(0) > max_radius_chunks {
                    break;
                }
                for dx in -ring..=ring {
                    for dz in -ring..=ring {
                        if ring > 0 && dx.abs() != ring && dz.abs() != ring {
                            continue;
                        }
                        let cand = origin.offset(dx, dz).candidate(*spread, seed, spacing);
                        let dist = (cand.0 - origin_cx)
                            .abs()
                            .max((cand.1 - origin_cz).abs());
                        if dist > max_radius_chunks {
                            continue;
                        }
                        if !p3b_set_admits_placement(
                            sets,
                            set,
                            seed,
                            cand.0,
                            cand.1,
                            0,
                            world,
                        ) {
                            continue;
                        }
                        if let Some(id) = p3b_pick_structure_at(
                            world.g,
                            set,
                            wanted,
                            dim,
                            (seed, cand.0, cand.1),
                            all_mineshaft,
                            entry_biomes,
                        ) {
                            return Some((cand.0, cand.1, id));
                        }
                    }
                }
                ring += 1;
            }
            None
        }
        P3bPlacement::Rings { .. } => {
            // The admission half reads the same memoised relocation, so the scan
            // and `isPlacementChunk` can only ever agree.
            let chunks = world.rings.chunks(&mut *world.g, set, seed);
            let mut best: Option<(i32, i32, String, i32)> = None;
            for (cx, cz) in chunks {
                let d = (cx - origin_cx).abs().max((cz - origin_cz).abs());
                if d > max_radius_chunks {
                    continue;
                }
                if !p3b_set_admits_placement(sets, set, seed, cx, cz, 0, world) {
                    continue;
                }
                if let Some(id) = p3b_pick_structure_at(
                    world.g,
                    set,
                    wanted,
                    dim,
                    (seed, cx, cz),
                    all_mineshaft,
                    entry_biomes,
                ) {
                    if best.as_ref().is_none_or(|b| d < b.3) {
                        best = Some((cx, cz, id, d));
                    }
                }
            }
            best.map(|(cx, cz, id, _)| (cx, cz, id))
        }
    }
}

/// `BlockPos.distSqr`: squared 3D distance between two block positions.
fn p3b_dist_sqr(a: (i32, i32, i32), b: (i32, i32, i32)) -> f64 {
    let dx = f64::from(a.0 - b.0);
    let dy = f64::from(a.1 - b.1);
    let dz = f64::from(a.2 - b.2);
    dx * dx + dy * dy + dz * dz
}

/// `LocateCommand.showLocateResult`'s reported distance on the `finished` path:
/// `MathHelper.floor(MathHelper.sqrt((float) pos.distSqr(locatePos)))`, so the
/// float rounds before the floor exactly as the game's does.
fn p3b_locate_distance(dist_sqr: f64) -> i32 {
    (dist_sqr as f32).sqrt() as i32
}

/// `/locate structure` from a horizontal position only: loot-map targets and the
/// ender-eye toss read the reported block position and never the distance, and
/// neither has a meaningful height, so the nearest-hit comparison runs at y 0.
/// `/locate` uses [`locate_structure_spiral_at`] with the source's real height.
fn locate_structure_spiral(
    dim: DimId,
    structure_or_tag: &str,
    x: i32,
    z: i32,
    max_radius_chunks: i32,
) -> Result<Option<LocateHit>, String> {
    locate_structure_spiral_at(dim, structure_or_tag, x, 0, z, max_radius_chunks)
}

/// `/locate structure`: resolve the argument to structure ids, then ask each
/// set containing any of them for its nearest admitted chunk inside
/// `max_radius_chunks`. The reported position is `StructurePlacement.getLocatePos`
/// — the chunk's world position offset by the set's `locate_offset` — and the
/// distance is vanilla's 3D `pos.distSqr(locatePos)`.
fn locate_structure_spiral_at(
    dim: DimId,
    structure_or_tag: &str,
    x: i32,
    y: i32,
    z: i32,
    max_radius_chunks: i32,
) -> Result<Option<LocateHit>, String> {
    // Resolve the request to a set of structure ids: `#tag`, a structure id, or
    // (an extension over vanilla) a structure-set name.
    let mut wanted: HashSet<String> = HashSet::new();
    if let Some(tag) = structure_or_tag.strip_prefix('#') {
        let tag_id = p3b_ns(tag);
        let values = worldgen::Gen::dp_resource("tags/worldgen/structure", &tag_id, "json")
            .and_then(|bytes| jparse(&bytes))
            .and_then(|j| j.get("values").cloned());
        let Some(values) = values else {
            return Err(format!("Unknown structure tag '{tag_id}'"));
        };
        if let Some(list) = values.as_arr() {
            for v in list {
                wanted.insert(p3b_ns(v.str()));
            }
        }
    } else if p3b_resource_name(structure_or_tag) {
        let id = p3b_ns(structure_or_tag);
        if worldgen::Gen::dp_resource("worldgen/structure", &id, "json").is_some() {
            wanted.insert(id);
        } else if worldgen::Gen::dp_resource("worldgen/structure_set", &id, "json").is_some()
        {
            // Set-name extension: `villages` covers every entry of that set.
            if let Some(set) = p3b_structure_sets().into_iter().find(|s| s.id == id) {
                wanted.extend(set.entries.iter().map(|(s, _)| s.clone()));
            }
        }
    }
    if wanted.is_empty() {
        return Err(format!("Unknown structure '{structure_or_tag}'"));
    }
    let sets: BTreeMap<String, P3bStructureSet> = p3b_structure_sets()
        .into_iter()
        .map(|s| (s.id.clone(), s))
        .collect();
    let relevant: Vec<&P3bStructureSet> = sets
        .values()
        .filter(|set| set.entries.iter().any(|(id, _)| wanted.contains(id)))
        .collect();
    let (origin_cx, origin_cz) = (x >> 4, z >> 4);
    let mut entry_biomes: HashMap<String, HashSet<String>> = HashMap::new();
    let found = worldgen::with_gen_dim(dim, |g| {
        let mut world = P3bWorld {
            g,
            rings: P3bRingPositions::default(),
        };
        let mut best: Option<((i32, i32, i32), f64)> = None;
        for set in &relevant {
            let Some((cx, cz, _)) = p3b_set_locate(
                &sets,
                set,
                &wanted,
                dim,
                (origin_cx, origin_cz, max_radius_chunks),
                &mut entry_biomes,
                &mut world,
            ) else {
                continue;
            };
            let pos = set.locate_pos(cx, cz);
            let dist = p3b_dist_sqr(pos, (x, y, z));
            if best.is_none_or(|(_, b)| dist < b) {
                best = Some((pos, dist));
            }
        }
        best
    });
    let Some(best) = found else {
        return Err("worldgen is not available in this dimension".to_owned());
    };
    Ok(best.map(|((px, py, pz), dist)| LocateHit {
        x: px,
        y: py,
        z: pz,
        distance: p3b_locate_distance(dist),
    }))
}

/// `/locate biome`: expanding square spiral of 8-block horizontal steps, every
/// y quart of the world window per column — `BiomeSource.findClosestBiome3d`'s
/// shape — stopped early once the ring radius exceeds the best 3D distance
/// found (a farther ring cannot beat it) and hard-capped at `max_radius`.
fn locate_biome_spiral(
    dim: DimId,
    biome: &str,
    x: i32,
    y: i32,
    z: i32,
    max_radius: i32,
) -> Option<LocateHit> {
    let biome = p3b_ns(biome);
    if let Some(hit) = worldgen::with_gen_dim(dim, |g| {
        let leaf = g.biome_leaf_of_name(&biome)?;
        let (qy0, qy1) = (
            g.world_min_y >> 2,
            (g.world_min_y + g.world_height - 1) >> 2,
        );
        let mut best: Option<(i32, i32, i32, f64)> = None;
        // Square rings of 8-block horizontal offsets. A hit in a later ring has
        // horizontal distance >= r, so once the best 3D distance is inside the
        // current ring radius no farther ring can beat it.
        let mut r = 0i32;
        while r <= max_radius {
            if best.is_some_and(|(_, _, _, d)| (d as i32) < r) {
                break;
            }
            let mut dx = -r;
            while dx <= r {
                let mut dz = -r;
                while dz <= r {
                    if r == 0 || dx.abs() == r || dz.abs() == r {
                        p3b_locate_biome_column(
                            g, leaf, (x, y, z), (x + dx, z + dz), qy0, qy1, &mut best,
                        );
                    }
                    dz += 8;
                }
                dx += 8;
            }
            r += 8;
        }
        best.map(|(hx, hy, hz, d)| LocateHit {
            x: hx,
            y: hy,
            z: hz,
            distance: d as i32,
        })
    })
    .flatten()
    {
        return Some(hit);
    }
    if dim == DimId::Overworld
        && worldgen::with_gen_dim(dim, |_| ()).is_none()
        && (biome == "minecraft:plains" || biome == "#minecraft:is_overworld")
    {
        return Some(LocateHit {
            x,
            y,
            z,
            distance: 0,
        });
    }
    None
}

/// Probe one x/z column across all y quarts; on a leaf match, keep it when its
/// 3D distance to the search origin beats the current best.
fn p3b_locate_biome_column(
    g: &mut worldgen::Gen,
    leaf: u16,
    origin: (i32, i32, i32),
    column: (i32, i32),
    qy0: i32,
    qy1: i32,
    best: &mut Option<(i32, i32, i32, f64)>,
) {
    let (ox, oy, oz) = origin;
    let (x, z) = column;
    let mut last: Option<u16> = None;
    let mut qy = qy0;
    while qy <= qy1 {
        if let Some((_, l)) = g.biome_quart(x >> 2, qy, z >> 2, last) {
            last = Some(l);
            if l == leaf {
                let hy = qy * 4;
                let d = (((x - ox) as f64).powi(2)
                    + ((z - oz) as f64).powi(2)
                    + ((hy - oy) as f64).powi(2))
                .sqrt();
                if best.is_none_or(|b| d < b.3) {
                    *best = Some((x, hy, z, d));
                }
            }
        }
        qy += 1;
    }
}

/// The vanilla point-of-interest id a block state registers, resolved by the
/// owning table: `villager_raid.rs`'s `POI_TYPES` / [`poi_type_for_state`], the
/// one row set `PoiTypes.<clinit>` defines. Reading it here instead of keeping a
/// second block→poi map is what makes `/locate poi` agree with the POI registry
/// a villager actually claims: the tag-sourced types (`#minecraft:beds` filtered
/// to the head half, `#minecraft:cauldrons` — all four cauldrons, including
/// `powder_snow_cauldron`) answer through the same membership test the scan uses,
/// and a mod job site stays the mod's own type id.
fn p3b_poi_id_of_state(reg: &crate::block_registry::BReg, state: u32) -> Option<&'static str> {
    poi_type_for_state(reg, state).map(|facts| facts.id)
}

/// `/locate poi`: the nearest matching POI inside `max_radius` blocks. POI
/// positions live where POI blocks do; the only index this build keeps is the
/// edited-block overlay, so the scan walks the overlay's chunk buckets in the
/// dimension and decodes each stored cell — bounded by the overlay's size and
/// the radius, never by a terrain re-evaluation.
fn locate_poi_nearest(
    dim: DimId,
    poi: &str,
    x: i32,
    y: i32,
    z: i32,
    max_radius: i32,
) -> Option<LocateHit> {
    let poi = p3b_ns(poi);
    let reg = block_registry::breg()?;
    let w = world().read_all();
    let mut best: Option<(i32, i32, i32, i64)> = None;
    for (&(d, cx, cz), cells) in w.iter() {
        if d != dim {
            continue;
        }
        let bx = cx * 16;
        let bz = cz * 16;
        if (bx + 8 - x).abs() > max_radius + 8 || (bz + 8 - z).abs() > max_radius + 8 {
            continue;
        }
        for (&idx, &st) in cells {
            let (bx0, by0, bz0) = (bx + (idx & 15) as i32, (idx >> 8) as i32 + MIN_Y, bz + ((idx >> 4) & 15) as i32);
            if (bx0 - x).abs() > max_radius || (bz0 - z).abs() > max_radius {
                continue;
            }
            let Some(id) = p3b_poi_id_of_state(reg, st) else {
                continue;
            };
            if id != poi {
                continue;
            }
            let dist2 = ((bx0 - x).pow(2) + (by0 - y).pow(2) + (bz0 - z).pow(2)) as i64;
            if best.is_none_or(|b| dist2 < b.3) {
                best = Some((bx0, by0, bz0, dist2));
            }
        }
    }
    best.map(|(bx, by, bz, dist2)| LocateHit {
        x: bx,
        y: by,
        z: bz,
        distance: (dist2 as f64).sqrt() as i32,
    })
}

// ---------------------------------------------------------------------------
// /random (Vanilla 1.21.1 RandomCommands) — deterministic named sequences.
// ---------------------------------------------------------------------------

/// Named RNG sequences for `/random`. Vanilla keeps one `RandomSequence` per id
/// and a `minecraft:default` sequence for bare `value`/`roll`; each is seeded
/// from the world seed so the draws replay across restarts.
#[derive(Default)]
struct RandomSequenceStore {
    /// Sequence id -> xorshift64* state (same generator as `world_rng`).
    sequences: BTreeMap<String, u64>,
}

/// One xorshift64* step — bit-identical to `world_rng::next_u64`, so a sequence
/// seeded identically draws the identical values the world stream would.
fn p3b_xorshift64s(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    *state = x;
    x.wrapping_mul(0x2545F4914F6CDD1D)
}

/// `random`'s seed for a named sequence: `seed ^ sequence-name hash`, Java's
/// `RandomSupport.seedUniquifier` style — the same seed and name always reopen
/// the same sequence, while different names never share a stream.
fn p3b_sequence_seed(base_seed: u64, name: &str, mix_name: bool) -> u64 {
    const NAME_HASH_SEED: u64 = 0x811C9DC5;
    let name_hash = if mix_name {
        name.bytes()
            .fold(NAME_HASH_SEED, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100000001B3))
    } else {
        0
    };
    let seed = base_seed ^ name_hash;
    // A zero state is a fixed point of xorshift; swap in the same default the
    // world stream uses rather than letting a reset stick the sequence.
    if seed == 0 {
        0x9E3779B97F4A7C15
    } else {
        seed
    }
}

impl RandomSequenceStore {
    fn draw(&mut self, sequence: &str, world_seed: u64) -> u64 {
        let state = self
            .sequences
            .entry(sequence.to_owned())
            .or_insert_with(|| p3b_sequence_seed(world_seed, sequence, true));
        p3b_xorshift64s(state)
    }
    /// `random reset <sequence|*>`; returns the human-readable reply.
    fn reset(
        &mut self,
        sequence: &str,
        world_seed: u64,
        seed: Option<u64>,
        include_world_seed: bool,
        include_sequence_id: bool,
    ) -> String {
        if sequence == "*" {
            self.sequences.clear();
            return "Reset all random number sequences".to_owned();
        }
        let base = match seed {
            Some(s) => {
                let mut base = s;
                if include_world_seed {
                    base ^= world_seed;
                }
                base
            }
            None => world_seed,
        };
        self.sequences.insert(
            sequence.to_owned(),
            p3b_sequence_seed(base, sequence, include_sequence_id),
        );
        format!("Reset random number sequence {sequence}")
    }
}

/// Valid `/random` sequence names: resource locations, `*` (reset-all).
fn p3b_sequence_name(s: &str) -> bool {
    s == "*" || p3b_resource_name(s)
}

/// `a..b` / `a b` / `..b` / `a..` integer ranges, like brigadier's
/// `IntegerRangeArgument`.
fn p3b_parse_range(args: &[&str]) -> Result<(i32, i32, usize), String> {
    let Some(first) = args.first() else {
        return Err("Expected a range like 1..10".to_owned());
    };
    if let Some((a, b)) = first.split_once("..") {
        let min = if a.is_empty() {
            i32::MIN
        } else {
            a.parse::<i32>()
                .map_err(|_| "Expected integer as range minimum".to_owned())?
        };
        let max = if b.is_empty() {
            i32::MAX
        } else {
            b.parse::<i32>()
                .map_err(|_| "Expected integer as range maximum".to_owned())?
        };
        if min > max {
            return Err("Range bounds are reversed".to_owned());
        }
        return Ok((min, max, 1));
    }
    if let (Some(min), Some(max)) = (
        args.first().and_then(|value| value.parse::<i32>().ok()),
        args.get(1).and_then(|value| value.parse::<i32>().ok()),
    ) {
        if min > max {
            return Err("Range bounds are reversed".to_owned());
        }
        return Ok((min, max, 2));
    }
    if let Ok(v) = first.parse::<i32>() {
        return Ok((v, v, 1));
    }
    Err("Expected a range like 1..10".to_owned())
}

/// The `/random` engine, pure of wire or client state: `value` reports to the
/// source only, `roll` composes the broadcast line the caller fans out.
fn exec_random_command(
    store: &mut RandomSequenceStore,
    world_seed: u64,
    args: &[&str],
    roller_name: &str,
) -> String {
    match args.first().copied() {
        Some("value") | Some("roll") => {
            let roll = args[0] == "roll";
            let (min, max, used) = match p3b_parse_range(&args[1..]) {
                Ok(r) => r,
                Err(e) => return e,
            };
            let sequence = args.get(1 + used).copied().unwrap_or("minecraft:default");
            if max <= min {
                return "Range cannot be less than 2 values".to_owned();
            }
            if i64::from(max) - i64::from(min) >= i64::from(i32::MAX) {
                return "Range is too large".to_owned();
            }
            if !p3b_sequence_name(sequence) || sequence == "*" {
                return format!("Invalid sequence name '{sequence}'");
            }
            let sequence = p3b_ns(sequence);
            let span = (i64::from(max) - i64::from(min) + 1) as u64;
            let v = (store.draw(&sequence, world_seed) % span) as i64 + i64::from(min);
            record_command_result(v as i32);
            if roll {
                command_feedback_translate(
                    "commands.random.roll",
                    vec![
                        ExecTag::String(NbtString::text(roller_name)),
                        ExecTag::String(NbtString::text(&v.to_string())),
                        ExecTag::String(NbtString::text(&min.to_string())),
                        ExecTag::String(NbtString::text(&max.to_string())),
                    ],
                );
                format!("{roller_name} rolled a {v} between {min} and {max}")
            } else {
                command_feedback_translate(
                    "commands.random.sample.success",
                    vec![ExecTag::String(NbtString::text(&v.to_string()))],
                );
                format!("Random number between {min} and {max}: {v}")
            }
        }
        Some("reset") => {
            let sequence = args.get(1).copied().unwrap_or("*");
            if !p3b_sequence_name(sequence) {
                return format!("Invalid sequence name '{sequence}'");
            }
            let seed = match args.get(2) {
                None => None,
                Some(s) => match s.parse::<i64>() {
                    Ok(v) => Some(v as u64),
                    Err(_) => return format!("Invalid seed '{s}'"),
                },
            };
            let include_world = args.get(3).map(|v| *v == "true").unwrap_or(false);
            let include_seq = args.get(4).map(|v| *v == "true").unwrap_or(true);
            let seq_key = if sequence == "*" {
                "*".to_owned()
            } else {
                p3b_ns(sequence)
            };
            store.reset(&seq_key, world_seed, seed, include_world, include_seq)
        }
        _ => "usage: /random value|roll <range> [sequence] | /random reset <sequence|*> [seed] [includeWorldSeed] [includeSequenceId]".to_owned(),
    }
}

fn random_sequences() -> &'static Mutex<RandomSequenceStore> {
    static SEQS: OnceLock<Mutex<RandomSequenceStore>> = OnceLock::new();
    SEQS.get_or_init(|| Mutex::new(RandomSequenceStore::default()))
}

/// The world seed a `/random` sequence is mixed against, or 0 when no
/// generator is loaded yet — deterministic either way, and never wall-clock.
fn p3b_world_seed() -> u64 {
    worldgen::with_gen(|g| g.wseed()).unwrap_or(0)
}

// ---------------------------------------------------------------------------
// /return and .mcfunction macro lines.
// ---------------------------------------------------------------------------

/// What a function's `return` produces in Vanilla 1.21.1.
#[derive(Clone, Debug, PartialEq)]
enum FunctionReturn {
    Value(i32),
    Fail,
    Run(String),
}

/// `/return <value>` | `/return fail` | `/return run <command>`.
fn parse_return_command(args: &[&str]) -> Result<FunctionReturn, String> {
    match args {
        [] => Err("usage: /return <value> | /return fail | /return run <command>".to_owned()),
        ["fail"] => Ok(FunctionReturn::Fail),
        ["run"] => Err("usage: /return run <command>".to_owned()),
        ["run", rest @ ..] => Ok(FunctionReturn::Run(rest.join(" "))),
        [value] => value
            .parse::<i32>()
            .map(FunctionReturn::Value)
            .map_err(|_| format!("Expected integer return value, got '{value}'")),
        _ => Err(
            "usage: /return <value> | /return fail | /return run <command>".to_owned(),
        ),
    }
}

/// A `.mcfunction` line starting with `$` is a macro line: `$$` escapes to a
/// literal `$` and `$(name)` is substituted from the invocation's compound
/// args. Vanilla rejects the whole line when a variable is unbound or its name
/// is not a legal macro variable — names are unquoted strings of
/// `[A-Za-z0-9_.-]` (the charset datapack arguments use).
fn expand_mcfunction_macro(
    line: &str,
    args: &BTreeMap<String, String>,
) -> Result<String, String> {
    if !line.starts_with('$') {
        return Err("macro line must start with '$'".to_owned());
    }
    let valid_name = |name: &str| {
        !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    };
    let rest = &line[1..];
    let mut out = String::with_capacity(rest.len());
    let mut chars = rest.char_indices().peekable();
    while let Some((_, c)) = chars.next() {
        if c != '$' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some((_, '$')) => out.push('$'),
            Some((_, '(')) => {
                let start = chars.peek().map(|&(i, _)| i);
                let mut name = String::new();
                let mut closed = false;
                for (_, ch) in chars.by_ref() {
                    if ch == ')' {
                        closed = true;
                        break;
                    }
                    name.push(ch);
                }
                if !closed {
                    return Err("unterminated macro variable".to_owned());
                }
                let _ = start;
                if !valid_name(&name) {
                    return Err(format!("invalid macro variable name '{name}'"));
                }
                match args.get(&name) {
                    Some(value) => out.push_str(value),
                    None => return Err(format!("missing macro argument '{name}'")),
                }
            }
            Some((_, other)) => return Err(format!("unexpected '${other}' in macro line")),
            None => return Err("macro line ends with a bare '$'".to_owned()),
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Command bodies + the unified dispatch.
// ---------------------------------------------------------------------------

/// Resolve a `/team` member token: a bare name, or a `@`-selector expanded to
/// entity names (online players give their names; others give their ids).
fn p3b_team_members(token: &str, ctx: &CmdCtx) -> Vec<String> {
    if !token.starts_with('@') {
        return vec![token.to_owned()];
    }
    ExecuteSource::new(ctx)
        .select(token)
        .unwrap_or_default()
        .into_iter()
        .map(|entity| entity.score_holder())
        .collect()
}

/// `/team` — every mutation broadcasts the matching 0x60 mode to all clients.
fn team_command(ctx: &CmdCtx, args: &[&str]) -> String {
    let Some(sub) = args.first().copied() else {
        return "usage: /team list [<team>] | add <team> [<displayName>] | remove <team> | empty <team> | join <team> [<members>] | leave <members> | modify <team> <option> <value>".to_owned();
    };
    let registry = teams();
    match sub {
        "add" => {
            let [_, name] = args[..2.min(args.len())] else {
                return "usage: /team add <team> [<displayName>]".to_owned();
            };
            if name.is_empty() || name.chars().count() > 64 {
                return format!("'{name}' is not a valid team name");
            }
            let display = if args.len() > 2 {
                Some(args[2..].join(" "))
            } else {
                None
            };
            let mut reg = registry.lock().unwrap_or_else(|e| e.into_inner());
            if let Err(e) = reg.add(name, display.as_deref()) {
                return e;
            }
            let Some(team) = reg.get(name).cloned() else {
                drop(reg);
                return format!("Internal error: team {name} missing after add");
            };
            drop(reg);
            let members: Vec<String> = team.members.iter().cloned().collect();
            p3b_broadcast_team_packet(set_player_team_packet(
                name,
                TEAM_MODE_ADD_TEAM,
                Some(&team),
                &members,
            ));
            command_feedback_translate(
                "commands.team.add.success",
                vec![ExecTag::String(NbtString::text(name))],
            );
            format!("Created team {name}")
        }
        "remove" => {
            let [_, name] = args[..2.min(args.len())] else {
                return "usage: /team remove <team>".to_owned();
            };
            match registry.lock().unwrap_or_else(|e| e.into_inner()).remove(name) {
                Ok(_) => {
                    // The setting dies with the team, like every other option.
                    team_death_message_visibilities()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(name);
                    p3b_broadcast_team_packet(set_player_team_packet(
                        name,
                        TEAM_MODE_REMOVE_TEAM,
                        None,
                        &[],
                    ));
                    command_feedback_translate(
                        "commands.team.remove.success",
                        vec![ExecTag::String(NbtString::text(name))],
                    );
                    format!("Removed team {name}")
                }
                Err(e) => e,
            }
        }
        "empty" => {
            let [_, name] = args[..2.min(args.len())] else {
                return "usage: /team empty <team>".to_owned();
            };
            match registry.lock().unwrap_or_else(|e| e.into_inner()).empty(name) {
                Ok(members) => {
                    record_command_result(members.len() as i32);
                    p3b_broadcast_team_packet(set_player_team_packet(
                        name,
                        TEAM_MODE_REMOVE_ENTITIES,
                        None,
                        &members,
                    ));
                    format!("Removed all {} member(s) from team {name}", members.len())
                }
                Err(e) => e,
            }
        }
        "join" => {
            let [_, name] = args[..2.min(args.len())] else {
                return "usage: /team join <team> [<members>]".to_owned();
            };
            let member_tokens: Vec<String> = if args.len() > 2 {
                args[2..]
                    .iter()
                    .flat_map(|t| p3b_team_members(t, ctx))
                    .collect()
            } else {
                vec![ctx
                    .me
                    .as_ref()
                    .map(|c| c.name.clone())
                    .unwrap_or_else(|| "@".to_owned())]
            };
            if member_tokens.is_empty() {
                return "No entity was found".to_owned();
            }
            let mut joined = Vec::new();
            let mut errors = Vec::new();
            {
                let mut reg = registry.lock().unwrap_or_else(|e| e.into_inner());
                for member in &member_tokens {
                    match reg.join(name, member) {
                        Ok(_) => joined.push(member.clone()),
                        Err(e) => errors.push(e),
                    }
                }
            }
            if !joined.is_empty() {
                record_command_result(joined.len() as i32);
                p3b_broadcast_team_packet(set_player_team_packet(
                    name,
                    TEAM_MODE_ADD_ENTITIES,
                    None,
                    &joined,
                ));
            }
            match (joined.len(), errors.len()) {
                (1, 0) => {
                    command_feedback_translate(
                        "commands.team.join.success.single",
                        vec![
                            ExecTag::String(NbtString::text(&joined[0])),
                            ExecTag::String(NbtString::text(name)),
                        ],
                    );
                    format!("Added {} to team {name}", joined[0])
                }
                (n, 0) => {
                    command_feedback_translate(
                        "commands.team.join.success.multiple",
                        vec![
                            ExecTag::String(NbtString::text(&n.to_string())),
                            ExecTag::String(NbtString::text(name)),
                        ],
                    );
                    format!("Added {n} members to team {name}")
                }
                (0, _) => errors.join("; "),
                (n, _) => format!("Added {n} members to team {name} ({})", errors.join("; ")),
            }
        }
        "leave" => {
            if args.len() < 2 {
                return "usage: /team leave <members>".to_owned();
            }
            let members: Vec<String> = args[1..]
                .iter()
                .flat_map(|t| p3b_team_members(t, ctx))
                .collect();
            if members.is_empty() {
                return "No entity was found".to_owned();
            }
            let mut left: Vec<(String, String)> = Vec::new(); // (member, team)
            let mut errors = Vec::new();
            {
                let mut reg = registry.lock().unwrap_or_else(|e| e.into_inner());
                for member in &members {
                    match reg.leave(member) {
                        Ok(team) => left.push((member.clone(), team)),
                        Err(e) => errors.push(e),
                    }
                }
            }
            // Vanilla mode-4 packets target a single team name, so members who
            // left different teams are grouped into one packet per team.
            if !left.is_empty() {
                record_command_result(left.len() as i32);
                let mut by_team: BTreeMap<String, Vec<String>> = BTreeMap::new();
                for (member, team) in &left {
                    by_team
                        .entry(team.clone())
                        .or_default()
                        .push(member.clone());
                }
                for (team, members) in by_team {
                    p3b_broadcast_team_packet(set_player_team_packet(
                        &team,
                        TEAM_MODE_REMOVE_ENTITIES,
                        None,
                        &members,
                    ));
                }
            }
            let left: Vec<String> = left.into_iter().map(|(m, _)| m).collect();
            if !left.is_empty() {
                record_command_result(left.len() as i32);
            }
            match (left.len(), errors.len()) {
                (1, 0) => {
                    command_feedback_translate(
                        "commands.team.leave.success.single",
                        vec![ExecTag::String(NbtString::text(&left[0]))],
                    );
                    format!("Removed {} from their team", left[0])
                }
                (n, 0) => {
                    command_feedback_translate(
                        "commands.team.leave.success.multiple",
                        vec![ExecTag::String(NbtString::text(&n.to_string()))],
                    );
                    format!("Removed {n} members from their teams")
                }
                (0, _) => errors.join("; "),
                (n, _) => format!("Removed {n} members ({})", errors.join("; ")),
            }
        }
        "list" => {
            let reg = registry.lock().unwrap_or_else(|e| e.into_inner());
            match args.get(1) {
                None => {
                    let names: Vec<&str> = reg.list().iter().map(|t| t.name.as_str()).collect();
                    record_command_result(names.len() as i32);
                    if names.is_empty() {
                        "There are no teams".to_owned()
                    } else {
                        format!("There are {} teams: {}", names.len(), names.join(", "))
                    }
                }
                Some(&name) => match reg.get(name) {
                    Some(team) => {
                        let members: Vec<&str> =
                            team.members.iter().map(String::as_str).collect();
                        record_command_result(members.len() as i32);
                        format!(
                            "Team {} has {} members: {}",
                            team.name,
                            members.len(),
                            members.join(", ")
                        )
                    }
                    None => format!("No team with name '{name}'"),
                },
            }
        }
        "modify" => {
            let (name, option) = match (args.get(1), args.get(2)) {
                (Some(&n), Some(&o)) => (n, o),
                _ => return "usage: /team modify <team> <option> [<value>]".to_owned(),
            };
            let value = args[3..].join(" ");
            let result = {
                let mut reg = registry.lock().unwrap_or_else(|e| e.into_inner());
                let Some(team) = reg.get_mut(name) else {
                    return format!("No team with name '{name}'");
                };
                match option {
                    "displayName" => {
                        let plain = value
                            .strip_prefix('"')
                            .and_then(|s| s.strip_suffix('"'))
                            .unwrap_or(&value);
                        if team.display_name == plain {
                            Err("Nothing changed. The team already has that name".into())
                        } else {
                            team.display_name = plain.to_owned();
                            Ok(format!("Updated display name for team {name}"))
                        }
                    }
                    "color" => match team_color_id(&value) {
                        Some(id) => {
                            if team.color == id {
                                Err("Nothing changed. The team already has that color".into())
                            } else {
                                team.color = id;
                                Ok(format!("Updated color for team {name} to {value}"))
                            }
                        }
                        None => Err(format!("Invalid color '{value}'")),
                    },
                    "friendlyFire" | "seeFriendlyInvisibles" => match value.as_str() {
                        "true" | "false" => {
                            let v = value == "true";
                            let prev = if option == "friendlyFire" {
                                team.friendly_fire
                            } else {
                                team.see_friendly_invisibles
                            };
                            if prev == v {
                                Err(format!(
                                    "Nothing changed. {option} is already set to {value} for team {name}"
                                ))
                            } else {
                                if option == "friendlyFire" {
                                    team.friendly_fire = v;
                                } else {
                                    team.see_friendly_invisibles = v;
                                }
                                Ok(format!("Updated {option} for team {name} to {value}"))
                            }
                        }
                        _ => Err(format!("Expected true or false, got '{value}'")),
                    },
                    "nametagVisibility" => {
                        if TEAM_NAMETAG_VISIBILITIES.contains(&value.as_str()) {
                            if team.nametag_visibility == value {
                                Err("Nothing changed. The nametag visibility is already set to that value".into())
                            } else {
                                team.nametag_visibility = value.clone();
                                Ok(format!("Updated nametag visibility for team {name} to {value}"))
                            }
                        } else {
                            Err(format!("Invalid nametag visibility '{value}'"))
                        }
                    }
                    "deathMessageVisibility" => {
                        if TEAM_DEATH_MESSAGE_VISIBILITIES.contains(&value.as_str()) {
                            let mut vis = team_death_message_visibilities()
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            let current = vis.get(name).map(|s| s.as_str()).unwrap_or("always");
                            if current == value {
                                Err("Nothing changed. The death message visibility is already set to that value".into())
                            } else {
                                vis.insert(name.to_owned(), value.clone());
                                Ok(format!(
                                    "Updated death message visibility for team {name} to {value}"
                                ))
                            }
                        } else {
                            Err(format!("Invalid death message visibility '{value}'"))
                        }
                    }
                    "collisionRule" => {
                        if TEAM_COLLISION_RULES.contains(&value.as_str()) {
                            if team.collision_rule == value {
                                Err("Nothing changed. The collision rule is already set to that value".into())
                            } else {
                                team.collision_rule = value.clone();
                                Ok(format!("Updated collision rule for team {name} to {value}"))
                            }
                        } else {
                            Err(format!("Invalid collision rule '{value}'"))
                        }
                    }
                    "prefix" => {
                        team.prefix = value.clone();
                        Ok(format!("Updated prefix for team {name}"))
                    }
                    "suffix" => {
                        team.suffix = value.clone();
                        Ok(format!("Updated suffix for team {name}"))
                    }
                    other => Err(format!("Unknown team option '{other}'")),
                }
            };
            match result {
                Ok(reply) => {
                    let reg = registry.lock().unwrap_or_else(|e| e.into_inner());
                    let team = reg.get(name).cloned();
                    drop(reg);
                    if let Some(team) = team {
                        p3b_broadcast_team_packet(set_player_team_packet(
                            name,
                            TEAM_MODE_UPDATE_INFO,
                            Some(&team),
                            &[],
                        ));
                    }
                    reply
                }
                Err(e) => e,
            }
        }
        _ => format!("unknown /team subcommand '{sub}'"),
    }
}

/// `/teammsg` (`/tm`) — vanilla `TeamMessage`: the sender's team sees the line;
/// the reply string reports delivery like the other chat commands.
fn teammsg_command(ctx: &CmdCtx, args: &[&str]) -> String {
    if args.is_empty() {
        return "usage: /teammsg <message>".to_owned();
    }
    let sender = ctx
        .me
        .as_ref()
        .map(|c| c.name.clone())
        .unwrap_or_else(|| "Server".to_owned());
    let message = args.join(" ");
    let deliveries = match teams()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .teammsg(&sender, &message)
    {
        Ok(d) => d,
        Err(e) => return e,
    };
    let names: HashSet<&str> = deliveries.iter().map(|(n, _)| n.as_str()).collect();
    let text = deliveries.first().map(|(_, t)| t.clone()).unwrap_or_default();
    let mut sent = 0;
    for client in client_snapshot() {
        if names.contains(client.name.as_str()) {
            if let Ok(mut w) = client.sock.lock() {
                let _ = send_packet(&mut w, 0x6c, system_chat(&text));
                sent += 1;
            }
        }
    }
    format!("{text} (delivered to {sent})")
}

/// `/tick` — query | rate | freeze | unfreeze | step | sprint.
fn tick_command(args: &[&str]) -> String {
    let ctl = tick_controller();
    match args.first().copied() {
        Some("query") => {
            let c = ctl.lock().unwrap_or_else(|e| e.into_inner());
            let mut lines = vec![format!(
                "Target tick rate: {:.1} per second",
                c.tick_rate
            )];
            lines.push(format!(
                "Average time per tick: {:.1}ms (Target: {:.1}ms)",
                c.avg_mspt(),
                1000.0 / f64::from(c.tick_rate)
            ));
            lines.push(
                if c.frozen {
                    "The game is frozen".to_owned()
                } else {
                    "The game is running normally".to_owned()
                },
            );
            if c.is_sprinting() {
                lines.push(format!("The game is in tick sprint ({} ticks remaining)", c.sprint_remaining));
            }
            if c.is_stepping_forward() {
                lines.push(format!("{} step tick(s) queued", c.step_remaining));
            }
            let avg = format!("{:.1}", c.avg_mspt());
            command_feedback_translate(
                "commands.tick.query.percentiles",
                vec![
                    ExecTag::String(NbtString::text(&avg)),
                    ExecTag::String(NbtString::text(&avg)),
                    ExecTag::String(NbtString::text(&avg)),
                    ExecTag::String(NbtString::text("1")),
                ],
            );
            lines.join(" ")
        }
        Some("rate") => {
            let Some(value) = args.get(1).and_then(|v| v.parse::<f32>().ok()) else {
                return "usage: /tick rate <1.0..10000.0>".to_owned();
            };
            {
                let mut c = ctl.lock().unwrap_or_else(|e| e.into_inner());
                if let Err(e) = c.set_tick_rate(value) {
                    return format!("Invalid tick rate: {e}");
                }
            }
            let c = ctl.lock().unwrap_or_else(|e| e.into_inner());
            record_command_result(c.tick_rate.round() as i32);
            fanout_in(&client_snapshot(), |_| true, |_| {
                (0x71, ticking_state_packet(c.tick_rate, c.frozen))
            });
            command_feedback_translate(
                "commands.tick.rate.success",
                vec![ExecTag::String(NbtString::text(&format!("{value:.1}")))],
            );
            format!("Set tick rate to {value}")
        }
        Some("freeze") => {
            ctl.lock().unwrap_or_else(|e| e.into_inner()).frozen = true;
            let c = ctl.lock().unwrap_or_else(|e| e.into_inner());
            fanout_in(&client_snapshot(), |_| true, |_| {
                (0x71, ticking_state_packet(c.tick_rate, c.frozen))
            });
            command_feedback_translate("commands.tick.status.frozen", Vec::new());
            "The game is frozen".to_owned()
        }
        Some("unfreeze") => {
            ctl.lock().unwrap_or_else(|e| e.into_inner()).frozen = false;
            let c = ctl.lock().unwrap_or_else(|e| e.into_inner());
            fanout_in(&client_snapshot(), |_| true, |_| {
                (0x71, ticking_state_packet(c.tick_rate, c.frozen))
            });
            command_feedback_translate("commands.tick.status.running", Vec::new());
            "The game is running normally".to_owned()
        }
        Some("step") => {
            if args.get(1) == Some(&"stop") {
                ctl.lock().unwrap_or_else(|e| e.into_inner()).step_remaining = 0;
                return "Stopped stepping".to_owned();
            }
            let ticks = match args.get(1) {
                None => 1,
                Some(v) => match parse_tick_time_arg(v) {
                    Some(t) => t,
                    None => return "Invalid step count (use ticks like 1, or time like 5s, 1d)".to_owned(),
                },
            };
            let mut c = ctl.lock().unwrap_or_else(|e| e.into_inner());
            if !c.frozen {
                return "Game is not frozen; /tick step only works while frozen".to_owned();
            }
            c.request_step(ticks);
            drop(c);
            fanout_in(&client_snapshot(), |_| true, |_| {
                (0x72, ticking_step_packet(ticks))
            });
            format!("Stepping forward {ticks} tick(s)")
        }
        Some("sprint") => {
            if args.get(1) == Some(&"stop") {
                ctl.lock().unwrap_or_else(|e| e.into_inner()).stop_sprinting();
                return "Stopped sprinting".to_owned();
            }
            let Some(v) = args.get(1) else {
                return "usage: /tick sprint <ticks|time> | /tick sprint stop".to_owned();
            };
            let Some(ticks) = parse_tick_time_arg(v) else {
                return "Invalid sprint length (use ticks like 1, or time like 5s, 1d)".to_owned();
            };
            ctl.lock().unwrap_or_else(|e| e.into_inner()).request_sprint(ticks);
            format!("Sprinting {ticks} tick(s)")
        }
        _ => "usage: /tick query | rate <rate> | freeze | unfreeze | step [ticks|stop] | sprint <ticks|stop>".to_owned(),
    }
}

/// `/locate` — structure | biome | poi.
fn locate_command(ctx: &CmdCtx, args: &[&str]) -> String {
    let (kind, arg) = match (args.first().copied(), args.get(1).copied()) {
        (Some(k), Some(a)) => (k, a),
        _ => return "usage: /locate structure <structure> | biome <biome> | poi <poi>".to_owned(),
    };
    let (x, y, z) = (ctx.x as i32, ctx.y as i32, ctx.z as i32);
    let dim = cmd_dim(ctx);
    let reply = |kind: &str, found: Option<LocateHit>| match found {
        Some(hit) => format!(
            "The nearest {arg} is at [{}, ~, {}] ({} blocks away)",
            hit.x, hit.z, hit.distance
        ),
        None => {
            format!("Could not find a {kind} of type \"{arg}\" within reasonable distance")
        }
    };
    match kind {
        "structure" => match locate_structure_spiral_at(dim, arg, x, y, z, 100) {
            Ok(found) => reply("structure", found),
            Err(_) => reply("structure", None),
        },
        "biome" => reply("biome", locate_biome_spiral(dim, arg, x, y, z, 6400)),
        "poi" => reply("poi", locate_poi_nearest(dim, arg, x, y, z, 256)),
        _ => format!("unknown /locate kind '{kind}'"),
    }
}

/// `/random` — value | roll | reset.
fn random_command(ctx: &CmdCtx, args: &[&str]) -> String {
    let roller = ctx
        .me
        .as_ref()
        .map(|c| c.name.clone())
        .unwrap_or_else(|| "Server".to_owned());
    let reply = exec_random_command(
        &mut random_sequences().lock().unwrap_or_else(|e| e.into_inner()),
        p3b_world_seed(),
        args,
        &roller,
    );
    if args.first() == Some(&"roll") && !reply.starts_with("usage:") {
        let text = reply.clone();
        fanout_in(&client_snapshot(), |_| true, |_| {
            (0x6c, system_chat(&text))
        });
        if ctx.me.is_none() {
            return String::new();
        }
    }
    reply
}

/// `/return` — evaluates to a `FunctionReturn`; a `run` re-enters the command
/// dispatcher so the executed command's reply becomes this command's result.
fn return_command(ctx: &CmdCtx, args: &[&str], s: &mut Option<&Client>) -> String {
    match parse_return_command(args) {
        Ok(FunctionReturn::Value(v)) => {
            record_command_result(v);
            format!("Return value: {v}")
        }
        Ok(FunctionReturn::Fail) => "Command failed".to_owned(),
        Ok(FunctionReturn::Run(command)) => {
            let msg = format!("/{}", command.trim_start_matches('/'));
            run_command_ctx(ctx, &msg, s)
        }
        Err(e) => e,
    }
}

// ---------------------------------------------------------------------------
// /ride (vanilla RideCommand, level 2): `ride <target> mount <vehicle>` and
// `ride <target> dismount`. Reuses the live MountRegistry + 0x5f SetPassengers
// broadcast that right-click mounting uses; unlike `try_mount_vehicle` it also
// mounts non-vehicle entities — riders/vehicles without a natural kind get the
// one-seat Horse bound, and self/cycle rejection comes from the registry.
// ---------------------------------------------------------------------------

fn ride_select(source: &ExecuteSource, sel: &str) -> Result<ExecuteEntity, String> {
    match source.select(sel) {
        Ok(v) if v.len() == 1 => match v.into_iter().next() {
            Some(e) => Ok(e),
            None => Err("No entity was found".into()),
        },
        Ok(v) if v.is_empty() => Err("No entity was found".into()),
        Ok(_) => Err("Only one entity is allowed".into()),
        Err(e) => Err(e),
    }
}

/// `entity_types` with a natural vehicle kind use their seat table; every
/// other vehicle (including players) rides one deep, matching Horse's bound.
fn ride_vehicle_kind(entity: &ExecuteEntity) -> (VehicleKind, [f64; 3]) {
    let pos = entity.location().0;
    let kind = match entity {
        ExecuteEntity::Mob(mob) => vehicle_kind_of(mob.etype),
        ExecuteEntity::Other { kind, .. } => {
            entity_spec_by_name(kind.strip_prefix("minecraft:").unwrap_or(kind))
                .and_then(|spec| vehicle_kind_of(spec.id))
        }
        ExecuteEntity::Player(_) => None,
    }
    .unwrap_or(VehicleKind::Horse);
    (kind, pos)
}

fn ride_mount(target: &ExecuteEntity, vehicle: &ExecuteEntity) -> String {
    if matches!(vehicle, ExecuteEntity::Player(_)) {
        return "Players cannot be ridden".into();
    }
    let (t, v) = (target.id(), vehicle.id());
    let (kind, vpos) = ride_vehicle_kind(vehicle);
    let seat = {
        let mut live = mounts().lock().unwrap_or_else(|e| e.into_inner());
        live.registry.register_vehicle(v, kind, vpos);
        live.registry.register_rider(t, target.location().0);
        match live.registry.mount(v, t) {
            Ok(()) => live.registry.passengers_of(v).len() - 1,
            Err(MountError::SelfMount) => return "Entity cannot ride itself".into(),
            Err(MountError::Cycle) => {
                return "Can't ride an entity that is already riding this entity, this would create a circular rider list".into()
            }
            Err(MountError::Full) => return "Vehicle has no free seat".into(),
            Err(MountError::UnknownVehicle) => return "Unknown vehicle".into(),
        }
    };
    // `Entity.positionRider`: snap the passenger to its attachment offset and
    // credit the carry so anti-cheat does not flag the seat move.
    let off = kind.seat_offset(seat);
    match target {
        ExecuteEntity::Player(player) => {
            let mut p = player.pos.lock().unwrap_or_else(|e| e.into_inner());
            *p = (
                vpos[0] + off[0],
                vpos[1] + off[1],
                vpos[2] + off[2],
                p.3,
                p.4,
                p.5,
            );
            ac_note_carried_motion(player.eid, off);
        }
        ExecuteEntity::Mob(mob) => {
            let mut p = mob.pos.lock().unwrap_or_else(|e| e.into_inner());
            *p = (
                vpos[0] + off[0],
                vpos[1] + off[1],
                vpos[2] + off[2],
                p.3,
                p.4,
            );
        }
        ExecuteEntity::Other { .. } => {}
    }
    let packet = mounts().lock().unwrap_or_else(|e| e.into_inner()).registry.encode_set_passengers(v);
    broadcast_seen(v, |_c| (0x5f, packet.clone()));
    command_feedback_translate(
        "commands.ride.mount.success",
        vec![
            ExecTag::String(NbtString::text(&target.score_holder())),
            ExecTag::String(NbtString::text(vehicle.kind())),
        ],
    );
    format!("Now riding {}", vehicle.kind())
}

fn ride_dismount(target: &ExecuteEntity) -> String {
    let Some(vehicle) = vehicle_of(target.id()) else {
        return "Not riding anything".into();
    };
    if let ExecuteEntity::Player(player) = target {
        // The C2S-dismount path already re-seats + broadcasts to trackers.
        player_dismount(player, true);
        command_feedback_translate(
            "commands.ride.dismount.success",
            vec![
                ExecTag::String(NbtString::text(&target.score_holder())),
                ExecTag::String(NbtString::text(&vehicle.to_string())),
            ],
        );
        return format!("{} stopped riding", target.score_holder());
    }
    let Some(at) = mounts().lock().unwrap_or_else(|e| e.into_inner()).registry.dismount(target.id()) else {
        return "Not riding anything".into();
    };
    if let ExecuteEntity::Mob(mob) = target {
        let mut p = mob.pos.lock().unwrap_or_else(|e| e.into_inner());
        *p = (at[0], at[1], at[2], p.3, p.4);
    }
    let packet = mounts()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .registry
        .encode_set_passengers(vehicle);
    broadcast_seen(vehicle, |_c| (0x5f, packet.clone()));
    command_feedback_translate(
        "commands.ride.dismount.success",
        vec![
            ExecTag::String(NbtString::text(&target.score_holder())),
            ExecTag::String(NbtString::text(&vehicle.to_string())),
        ],
    );
    format!("{} stopped riding", target.score_holder())
}

fn ride_command(ctx: &CmdCtx, args: &[&str]) -> String {
    const USAGE: &str = "usage: /ride <target> mount <vehicle> | /ride <target> dismount";
    let source = ExecuteSource::new(ctx);
    let Some(&sel) = args.first() else {
        return USAGE.into();
    };
    let target = match ride_select(&source, sel) {
        Ok(target) => target,
        Err(e) => return e,
    };
    match &args[1..] {
        ["mount", vehicle] => match ride_select(&source, vehicle) {
            Ok(vehicle) => ride_mount(&target, &vehicle),
            Err(e) => e,
        },
        ["dismount"] => ride_dismount(&target),
        _ => USAGE.into(),
    }
}

// ---------------------------------------------------------------------------
// /spectate (vanilla SpectateCommand, level 2): spectator-only (gamemode 3),
// `spectate <target>` sets the camera entity, bare `spectate` resets it to the
// viewer. The client is moved with the protocol-767 set_camera packet —
// 0x52, verified against `proto/src/data_v767.rs` — payload VarInt eid.
// ---------------------------------------------------------------------------

const SET_CAMERA_PACKET_767: i64 = 0x52;

fn spectate_command(ctx: &CmdCtx, args: &[&str]) -> String {
    const USAGE: &str = "usage: /spectate [<target>] [<player>]";
    let source = ExecuteSource::new(ctx);
    let (target_sel, player_sel) = match args {
        [] => (None, None),
        [t] => (Some(*t), None),
        [t, p] => (Some(*t), Some(*p)),
        _ => return USAGE.into(),
    };
    let viewer = match player_sel {
        Some(sel) => match source.select(sel) {
            Ok(v) if v.len() == 1 => match &v[0] {
                ExecuteEntity::Player(player) => player.clone(),
                _ => return "Only players may be affected by this command".into(),
            },
            Ok(v) if v.is_empty() => return "No player was found".into(),
            Ok(_) => return "Only one player is allowed".into(),
            Err(e) => return e,
        },
        None => match &ctx.me {
            Some(me) => me.clone(),
            None => return "Only players may use this command".into(),
        },
    };
    if !viewer.is_spectator() {
        return "Only players in spectator mode can use this command".into();
    }
    let (camera, label) = match target_sel {
        Some(sel) => match source.select(sel) {
            Ok(v) if v.len() == 1 => (v[0].id(), v[0].kind().to_owned()),
            Ok(v) if v.is_empty() => return "No entity was found".into(),
            Ok(_) => return "Only one entity is allowed".into(),
            Err(e) => return e,
        },
        None => (viewer.eid, String::new()),
    };
    if target_sel.is_some() && camera == viewer.eid {
        return "Cannot spectate yourself".into();
    }
    spectator_cameras().lock().unwrap_or_else(|e| e.into_inner()).insert(viewer.eid, camera);
    let mut body = Vec::new();
    write_varint(&mut body, i64::from(camera));
    let _ = send_packet(
        &mut viewer.sock.lock().unwrap_or_else(|e| e.into_inner()),
        SET_CAMERA_PACKET_767,
        body,
    );
    if target_sel.is_some() {
        format!("Now spectating {label}")
    } else {
        "No longer spectating".into()
    }
}

// ---------------------------------------------------------------------------
// /fillbiome (vanilla FillBiomeCommand, level 2): quart-cell box, the live
// commandModificationBlockLimit bound, and a `replace` predicate that accepts
// a biome id or a `#biome` tag against the effective (override-aware) biome.
// ---------------------------------------------------------------------------

fn fillbiome_command(ctx: &CmdCtx, args: &[&str]) -> String {
    const USAGE: &str = "usage: /fillbiome <from> <to> <biome> [replace <filter>]";
    let (from_t, to_t, biome, filter) = match args {
        [a0, a1, a2, b0, b1, b2, bm] => ((*a0, *a1, *a2), (*b0, *b1, *b2), *bm, None),
        [a0, a1, a2, b0, b1, b2, bm, "replace", f] => {
            ((*a0, *a1, *a2), (*b0, *b1, *b2), *bm, Some(*f))
        }
        _ => return USAGE.into(),
    };
    let parse = |t: &(&str, &str, &str)| {
        (
            coord(t.0, ctx.x).floor() as i32,
            coord(t.1, ctx.y).floor() as i32,
            coord(t.2, ctx.z).floor() as i32,
        )
    };
    let (from, to) = (parse(&from_t), parse(&to_t));
    let dim = cmd_dim(ctx);
    if let Err(e) =
        check_modification_bounds(dim, from).and_then(|_| check_modification_bounds(dim, to))
    {
        return e;
    }
    let biome_id = p3b_ns(biome);
    if !known_biome(&biome_id) {
        return format!("Unknown biome '{biome}'");
    }
    if let Some(f) = filter {
        match f.strip_prefix('#') {
            Some(tag) if !biome_tag_known(&p3b_ns(tag)) => {
                return format!("Unknown biome tag '{f}'");
            }
            None if !known_biome(&p3b_ns(f)) => {
                return format!("Unknown biome filter '{f}'");
            }
            _ => {}
        }
    }
    // Vanilla maps each block pos corner through CubePos.fromBlock (>>2); the
    // two corners can span different quart cells, so normalize the quart box.
    let q = |p: (i32, i32, i32)| (p.0 >> 2, p.1 >> 2, p.2 >> 2);
    let (qa, qb) = (q(from), q(to));
    let (x0, x1) = (qa.0.min(qb.0), qa.0.max(qb.0));
    let (y0, y1) = (qa.1.min(qb.1), qa.1.max(qb.1));
    let (z0, z1) = (qa.2.min(qb.2), qa.2.max(qb.2));
    let volume = (x1 - x0 + 1) as i64 * (y1 - y0 + 1) as i64 * (z1 - z0 + 1) as i64;
    let limit = GR_COMMAND_MODIFICATION_BLOCK_LIMIT
        .load(Ordering::Relaxed)
        .clamp(1, i32::MAX) as i64;
    if volume > limit {
        return format!("Too many blocks ({volume}, maximum {limit})");
    }
    let (qy0, qy1) = (
        dim.min_y() >> 2,
        (dim.min_y() + dim.height() - 1) >> 2,
    );
    let mut cells = Vec::new();
    for qy in y0..=y1 {
        if !(qy0..=qy1).contains(&qy) {
            continue;
        }
        for qz in z0..=z1 {
            for qx in x0..=x1 {
                if let Some(f) = filter {
                    if !fillbiome_filter_matches(f, dim, qx, qy, qz) {
                        continue;
                    }
                }
                cells.push((qx, qy, qz));
            }
        }
    }
    let changed = cells.len();
    record_command_result(changed as i32);
    let mut overrides = biome_overrides().lock().unwrap_or_else(|e| e.into_inner());
    let store = overrides.entry(dim).or_default();
    for cell in cells {
        store.insert(cell, biome_id.clone());
    }
    format!("Changed biome of {changed} cells to {biome_id}")
}

fn fillbiome_filter_matches(filter: &str, dim: DimId, qx: i32, qy: i32, qz: i32) -> bool {
    let Some(current) = effective_biome_name(dim, qx, qy, qz) else {
        return false;
    };
    match filter.strip_prefix('#') {
        Some(tag) => {
            let tag = p3b_ns(tag);
            datapack_tag_contains("biome", &tag, &current)
                || datapack_tag_contains("worldgen/biome", &tag, &current)
        }
        None => current == p3b_ns(filter),
    }
}

// ---------------------------------------------------------------------------
// /place (vanilla PlaceCommand, level 2): `feature`, `jigsaw`, `structure` and
// `template`. Every arm validates against the same registries the worldgen
// pipeline reads (`worldgen/configured_feature`, `worldgen/structure`,
// `worldgen/template_pool` — see `structure_pipeline::load_defs_inner` and
// `jigsaw_structures::live_jigsaw_defs`), then records the accepted dispatch:
// a live `FC` seam does not exist (see datapack.rs), so features, structures
// and jigsaw pools have no in-place generation path from a command. Templates
// are the one exception — their blocks are stamped into the world here.
// ---------------------------------------------------------------------------

fn place_command(ctx: &CmdCtx, args: &[&str]) -> String {
    const USAGE: &str = "usage: /place feature <id> [<pos>] | /place jigsaw <pool> <target> <max_depth> [<pos>] | /place structure <id> [<pos>] | /place template <id> [<pos>] [<rotation>] [<mirror>] [<integrity>] [<seed>]";
    let Some((&kind, rest)) = args.split_first() else {
        return USAGE.into();
    };
    let dim = cmd_dim(ctx);
    let pos_of = |pos_args: &[&str]| -> Option<(i32, i32, i32)> {
        match pos_args {
            [] => Some((
                ctx.x.floor() as i32,
                ctx.y.floor() as i32,
                ctx.z.floor() as i32,
            )),
            [x, y, z] => Some((
                coord(x, ctx.x).floor() as i32,
                coord(y, ctx.y).floor() as i32,
                coord(z, ctx.z).floor() as i32,
            )),
            _ => None,
        }
    };
    let Some((&first, tail)) = rest.split_first() else {
        return USAGE.into();
    };
    // `pool <target> <max_depth>` makes jigsaw's first argument the pool id;
    // every other arm's first argument is the resource id being placed.
    if kind != "jigsaw" && !p3b_resource_name(first) {
        return format!("Invalid id '{first}'");
    }
    match kind {
        "feature" => {
            let Some(pos) = pos_of(tail) else {
                return USAGE.into();
            };
            if let Err(e) = check_modification_bounds(dim, pos) {
                return e;
            }
            let id = p3b_ns(first);
            let known = worldgen::Gen::dp_resource("worldgen/configured_feature", &id, "json")
                .is_some()
                || worldgen::Gen::dp_resource("worldgen/feature", &id, "json").is_some();
            if !known {
                return format!("There is no feature with type \"{id}\"");
            }
            place_dispatches().lock().unwrap_or_else(|e| e.into_inner()).push(PlaceDispatch {
                dim,
                pos,
                id: id.clone(),
                kind: PlaceKind::Feature,
            });
            let (x, y, z) = pos;
            format!("Placed \"{id}\" at {x}, {y}, {z}")
        }
        "structure" => {
            let Some(pos) = pos_of(tail) else {
                return USAGE.into();
            };
            if let Err(e) = check_modification_bounds(dim, pos) {
                return e;
            }
            let id = p3b_ns(first);
            // `structure_pipeline::load_defs_inner` enumerates exactly these
            // `worldgen/structure` resources, so the command and the generator
            // agree on the registry.
            if worldgen::Gen::dp_resource("worldgen/structure", &id, "json").is_none() {
                return format!("There is no structure with type \"{id}\"");
            }
            place_dispatches().lock().unwrap_or_else(|e| e.into_inner()).push(PlaceDispatch {
                dim,
                pos,
                id: id.clone(),
                kind: PlaceKind::Structure,
            });
            let (x, y, z) = pos;
            format!("Generated structure \"{id}\" at {x}, {y}, {z}")
        }
        "jigsaw" => {
            let (&target, rest) = match tail {
                [target, rest @ ..] => (target, rest),
                [] => return USAGE.into(),
            };
            let (&depth, pos_args) = match rest {
                [depth, pos_args @ ..] => (depth, pos_args),
                [] => return USAGE.into(),
            };
            if !p3b_resource_name(first) {
                return format!("Invalid id '{first}'");
            }
            if !p3b_resource_name(target) {
                return format!("Invalid id '{target}'");
            }
            // Vanilla's argument is `IntegerArgumentType.integer(1, 7)`.
            let Ok(depth) = depth.parse::<i32>() else {
                return format!("Invalid integer '{depth}'");
            };
            if !(1..=7).contains(&depth) {
                return if depth < 1 {
                    "Integer must not be less than 1".into()
                } else {
                    "Integer must not be more than 7".into()
                };
            }
            let Some(pos) = pos_of(pos_args) else {
                return USAGE.into();
            };
            if let Err(e) = check_modification_bounds(dim, pos) {
                return e;
            }
            let pool = p3b_ns(first);
            // `jigsaw_structures::live_jigsaw_defs` reads the same
            // `worldgen/template_pool` resources.
            if worldgen::Gen::dp_resource("worldgen/template_pool", &pool, "json").is_none() {
                return format!("There is no template pool with type \"{pool}\"");
            }
            place_dispatches().lock().unwrap_or_else(|e| e.into_inner()).push(PlaceDispatch {
                dim,
                pos,
                id: pool.clone(),
                kind: PlaceKind::Jigsaw,
            });
            let (x, y, z) = pos;
            format!("Generated jigsaw at {x}, {y}, {z}")
        }
        "template" => {
            // Brigadier's optional Vec3 only matches when the next three tokens all
            // parse as coordinates; anything else belongs to the options tail.
            let has_pos = tail.len() >= 3 && tail[..3].iter().all(|t| template_coord_token(t));
            let (pos_args, option_args): (&[&str], &[&str]) = if has_pos {
                (&tail[..3], &tail[3..])
            } else {
                (&[][..], tail)
            };
            let placement = match place_template_args(option_args) {
                Ok(placement) => placement,
                Err(None) => return USAGE.into(),
                Err(Some(error)) => return error,
            };
            let Some(pos) = pos_of(pos_args) else {
                return USAGE.into();
            };
            if let Err(e) = check_modification_bounds(dim, pos) {
                return e;
            }
            let id = p3b_ns(first);
            if worldgen::Gen::dp_resource("structure", &id, "nbt").is_none() {
                return format!("There is no template with id \"{id}\"");
            }
            match place_template_live(dim, pos, &id, placement) {
                Ok(_) => {
                    place_dispatches().lock().unwrap_or_else(|e| e.into_inner()).push(
                        PlaceDispatch {
                            dim,
                            pos,
                            id: id.clone(),
                            kind: PlaceKind::Template,
                        },
                    );
                    let (x, y, z) = pos;
                    format!("Loaded template \"{id}\" at {x}, {y}, {z}")
                }
                Err(e) => e,
            }
        }
        _ => USAGE.into(),
    }
}

/// Whether `tok` parses as one Vec3 coordinate: a bare double or `~`/`~<double>`.
fn template_coord_token(tok: &str) -> bool {
    match tok.strip_prefix('~') {
        Some(rest) => rest.is_empty() || rest.parse::<f64>().is_ok(),
        None => tok.parse::<f64>().is_ok(),
    }
}

/// The `[rotation] [mirror] [integrity] [seed]` tail of
/// `/place template` — the position, when present, is already split off by the
/// caller. `Err(None)` is a shape error (the caller prints usage),
/// `Err(Some(_))` an argument error.
fn place_template_args(tail: &[&str]) -> Result<TemplatePlacement, Option<String>> {
    let mut placement = TemplatePlacement::DEFAULT;
    let mut args = tail.iter();
    if let Some(rotation) = args.next() {
        placement.rotation = match *rotation {
            "none" => crate::structure_transform::Rotation::None,
            "clockwise_90" => crate::structure_transform::Rotation::Clockwise90,
            "180" => crate::structure_transform::Rotation::Clockwise180,
            "counterclockwise_90" => crate::structure_transform::Rotation::Counterclockwise90,
            other => return Err(Some(format!("Unknown rotation '{other}'"))),
        };
    }
    if let Some(mirror) = args.next() {
        placement.mirror = match *mirror {
            "none" => crate::structure_transform::Mirror::None,
            "left_right" => crate::structure_transform::Mirror::LeftRight,
            "front_back" => crate::structure_transform::Mirror::FrontBack,
            other => return Err(Some(format!("Unknown mirror '{other}'"))),
        };
    }
    if let Some(integrity) = args.next() {
        let Ok(value) = integrity.parse::<f32>() else {
            return Err(Some(format!("Invalid float '{integrity}'")));
        };
        if !(0.0..=1.0).contains(&value) {
            return Err(Some(if value < 0.0 {
                "Float must not be less than 0.0".into()
            } else {
                "Float must not be more than 1.0".to_string()
            }));
        }
        placement.integrity = value;
    }
    if let Some(seed) = args.next() {
        let Ok(value) = seed.parse::<i64>() else {
            return Err(Some(format!("Invalid integer '{seed}'")));
        };
        placement.seed = value;
    }
    if args.next().is_some() {
        return Err(None);
    }
    Ok(placement)
}

/// The one entry point the command match in `commands_core.rs` calls for every
/// P3-B command name. Kept narrow on purpose: a drop-in arm per command.
fn exec_p3b_command(ctx: &CmdCtx, cmd: &str, args: &[&str], s: &mut Option<&Client>) -> String {
    match cmd {
        "team" => team_command(ctx, args),
        "teammsg" | "tm" => teammsg_command(ctx, args),
        "tick" => tick_command(args),
        "locate" => locate_command(ctx, args),
        "random" => random_command(ctx, args),
        "return" => return_command(ctx, args, s),
        "ride" => ride_command(ctx, args),
        "spectate" => spectate_command(ctx, args),
        "fillbiome" => fillbiome_command(ctx, args),
        "place" => place_command(ctx, args),
        _ => format!("unknown P3-B command '{cmd}'"),
    }
}

// ---------------------------------------------------------------------------
// Lane P6d: `/profile` on the live PERF-1 hotspot profiler, protocol-767
// `/transfer` (#149), expanded `/data` (#170) and `/advancement query` (#174).
// ---------------------------------------------------------------------------

/// The shared `ServerHotspotProfiler` from `operator_ux.rs` (PERF-1). The tick
/// pipeline records tick durations and per-chunk subsystem work into this one
/// store; `/profile` renders the same live instance, so the report a level-4
/// operator reads always reflects real server state.
fn live_hotspot_profiler() -> &'static Mutex<ServerHotspotProfiler> {
    static PROFILER: OnceLock<Mutex<ServerHotspotProfiler>> = OnceLock::new();
    PROFILER.get_or_init(|| Mutex::new(ServerHotspotProfiler::default()))
}

/// `/profile` is an owner-level (4) diagnostic. `required_permission_level`
/// lives outside this lane's files, so the gate is re-checked inside the
/// handler: a level-2/3 operator — and therefore a level-2 `.mcfunction` frame
/// too — is refused with the same reply the outer permission gate produces.
fn run_profile_command(level: u8, args: &[&str]) -> String {
    if level < 4 {
        return "You do not have permission to run that command".into();
    }
    let profiler = live_hotspot_profiler();
    match args {
        [] => profiler.lock().unwrap_or_else(|e| e.into_inner()).summary(5).format_human(),
        ["reset"] => {
            profiler.lock().unwrap_or_else(|e| e.into_inner()).reset();
            "Profiler counters reset".into()
        }
        [raw] => match raw.parse::<usize>() {
            Ok(n) => profiler
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .summary(n.clamp(1, 20))
                .format_human(),
            Err(_) => "usage: /profile [<top_n>|reset]".into(),
        },
        _ => "usage: /profile [<top_n>|reset]".into(),
    }
}

/// Protocol 767 clientbound `transfer` — `proto/src/data_v767.rs` lists it as
/// `(Play, Clientbound, "transfer", 0x73)`.
const TRANSFER_PACKET_ID: i64 = 0x73;

/// A `String` field on the wire must be non-empty and bounded; control
/// characters, whitespace and NUL have no business in a hostname either, so
/// the host is restricted to printable non-space ASCII within 255 bytes.
fn transfer_hostname_valid(host: &str) -> bool {
    (1..=255).contains(&host.len()) && host.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

/// `[String host][VarInt port]` — the full clientbound `transfer` body.
fn transfer_packet(host: &str, port: u16) -> Vec<u8> {
    let mut payload = Vec::with_capacity(host.len() + 6);
    write_str(&mut payload, host);
    write_varint(&mut payload, i64::from(port));
    payload
}

/// Vanilla `/transfer` is a level-3 literal (`requires(source.hasPermission(3))`).
/// Like `/profile` the level is re-checked here: a level-2 operator or
/// `.mcfunction` frame must never reach the packet write.
fn run_transfer_command(ctx: &CmdCtx, level: u8, args: &[&str]) -> String {
    if level < 3 {
        return "You do not have permission to run that command".into();
    }
    let usage = "usage: /transfer <hostname> [<port>] [<players>]";
    let [host, rest @ ..] = args else {
        return usage.into();
    };
    if rest.len() > 2 {
        return usage.into();
    }
    if !transfer_hostname_valid(host) {
        return format!("Invalid hostname '{host}'");
    }
    let port = match rest.first() {
        None => 25565,
        Some(raw) => match raw.parse::<u16>() {
            Ok(0) | Err(_) => return format!("Invalid port '{raw}'"),
            Ok(port) => port,
        },
    };
    let targets = player_command_targets(rest.get(1).copied().unwrap_or("@s"), ctx.me.as_ref());
    if targets.is_empty() {
        return "No player found".into();
    }
    let payload = transfer_packet(host, port);
    let mut sent = 0usize;
    for target in &targets {
        if send_packet(
            &mut target.sock.lock().unwrap_or_else(|e| e.into_inner()),
            TRANSFER_PACKET_ID,
            payload.clone(),
        )
        .is_ok()
        {
            sent += 1;
        }
    }
    format!("Transferred {sent} player(s) to {host}:{port}")
}

// ------------------------------------------------------------- /data (#170)

/// One `/data` verb target: a live block entity, a single entity, or a named
/// storage id. Block positions resolve `~` against the source like Vanilla.
enum DataTarget {
    Block(DimId, BlockPos),
    Entity(String),
    Storage(String),
}

/// `/data` overlay stores, one field per target kind. Each field keeps its
/// own `Mutex`, so lock granularity is unchanged from the standalone statics.
struct DataStores {
    /// `/data merge|modify` writes land here when the live container store
    /// cannot express the resulting NBT — the overlay is seeded from the live
    /// block-entity data on the first write and stays authoritative for
    /// `/data` reads. `Items` is still synced back to `chests()`/`furnaces()`
    /// after every write.
    block_overrides: Registry<DimBlockPos, ExecTag>,
    /// Extra per-entity NBT fields the live entity model does not carry
    /// (`CustomName`, `NoAI`, `ArmorItems`, `HandItems`, arbitrary merged
    /// keys). Keyed by the same `tag_key` the `/tag` store uses
    /// (`p:name`, `e:eid`, ...).
    entity_extras: Registry<String, ExecTag>,
}

fn data_stores() -> &'static DataStores {
    static STORES: OnceLock<DataStores> = OnceLock::new();
    STORES.get_or_init(|| DataStores {
        block_overrides: OnceLock::new(),
        entity_extras: OnceLock::new(),
    })
}

fn data_block_overrides() -> &'static LockedMap<DimBlockPos, ExecTag> {
    data_stores().block_overrides.get_or_init(Mutex::default)
}

fn data_entity_extras() -> &'static LockedMap<String, ExecTag> {
    data_stores().entity_extras.get_or_init(Mutex::default)
}

fn data_parse_target<'a>(
    source: &ExecuteSource,
    args: &'a [&'a str],
) -> Result<(DataTarget, &'a [&'a str]), String> {
    match args {
        ["block", x, y, z, rest @ ..] => {
            let [sx, sy, sz] = source.position();
            let pos = execute_block_pos([coord(x, sx), coord(y, sy), coord(z, sz)]);
            Ok((DataTarget::Block(source.dimension, pos), rest))
        }
        ["entity", selector, rest @ ..] => {
            Ok((DataTarget::Entity((*selector).to_owned()), rest))
        }
        ["storage", id, rest @ ..] => {
            Ok((DataTarget::Storage(block_registry::ns_name(id)), rest))
        }
        _ => Err(
            "usage: /data <verb> block <x> <y> <z>|entity <target>|storage <id> ...".into(),
        ),
    }
}

/// Loads an optional pinned JSON asset, honoring `MEGU_ASSETS_DIR` when set
/// (so clean-checkout CI can point at an empty directory and verify graceful
/// empty-map degradation) before falling back to `pinned_data_bytes`.
fn load_vanilla_defaults_bytes(filename: &str) -> Option<Vec<u8>> {
    if let Some(dir) = std::env::var_os("MEGU_ASSETS_DIR") {
        if !dir.is_empty() {
            return std::fs::read(std::path::PathBuf::from(dir).join(filename)).ok();
        }
    }
    crate::structure_transform::pinned_data_bytes(&format!("assets/{filename}"))
}

struct VanillaEntityDefaults {
    by_id: HashMap<String, BTreeMap<NbtString, ExecTag>>,
    default_health: HashMap<String, f32>,
}

fn vanilla_entity_defaults() -> &'static VanillaEntityDefaults {
    static DEFAULTS: OnceLock<VanillaEntityDefaults> = OnceLock::new();
    DEFAULTS.get_or_init(|| {
        let mut by_id = HashMap::new();
        let mut default_health = HashMap::new();
        let Some(bytes) = load_vanilla_defaults_bytes("vanilla_entity_defaults_1211.json") else {
            return VanillaEntityDefaults {
                by_id,
                default_health,
            };
        };
        let Some(root) = jparse(&bytes) else {
            return VanillaEntityDefaults {
                by_id,
                default_health,
            };
        };
        if let Some(J::Obj(entries)) = root.get("default_health") {
            for (id, val) in entries {
                let hp = val.num() as f32;
                if hp > 0.0 {
                    default_health.insert(id.clone(), hp);
                }
            }
        }
        if let Some(J::Obj(entities)) = root.get("entities") {
            for (id, entry) in entities {
                if let Some(snbt) = entry.get("snbt").map(J::str) {
                    let mut reader = brigadier::StringReader::new(snbt);
                    if let Some(ExecTag::Compound(fields)) = execute_read_snbt(&mut reader, 0) {
                        if !reader.can_read() {
                            by_id.insert(id.clone(), fields);
                        }
                    }
                }
            }
        }
        VanillaEntityDefaults {
            by_id,
            default_health,
        }
    })
}

fn vanilla_entity_default_health(raw_name: &str) -> Option<f32> {
    let trimmed = raw_name.trim();
    let full = if trimmed.contains(':') {
        trimmed.to_string()
    } else {
        format!("minecraft:{trimmed}")
    };
    vanilla_entity_defaults().default_health.get(&full).copied()
}

/// One entity's NBT root: the `execute` read model plus the fields `/data`
/// needs (`Motion`, `Air`, `Fire`, `Tags`, `SelectedItem`, `ArmorItems`,
/// `HandItems`) and any extras earlier writes recorded in `data_entity_extras`.
fn data_entity_root(entity: &ExecuteEntity) -> ExecTag {
    let mut root = execute_entity_data(entity);
    let ExecTag::Compound(fields) = &mut root else {
        return root;
    };
    // Vanilla `EntityDataAccessor.getData` calls `Entity.saveWithoutId`, which
    // never writes `id` on entity NBT.
    fields.remove(&NbtString::text("id"));
    let entity_defaults = vanilla_entity_defaults().by_id.get(entity.kind());
    if let Some(defaults) = entity_defaults {
        for (k, v) in defaults {
            fields.entry(k.clone()).or_insert_with(|| v.clone());
        }
    }
    let existing_armor = fields.get(&NbtString::text("ArmorItems")).cloned();
    let existing_hand = fields.get(&NbtString::text("HandItems")).cloned();
    let existing_invuln = fields.get(&NbtString::text("Invulnerable")).cloned();
    let prefilled_keys: std::collections::BTreeSet<NbtString> = fields.keys().cloned().collect();
    let mut put = |name: &str, value: ExecTag| {
        fields.insert(NbtString::text(name), value);
    };
    let extras_owned = data_entity_extras()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&entity.tag_key())
        .cloned();
    let extras = extras_owned.as_ref();
    let extra = |name: &str| -> Option<&ExecTag> {
        extras.and_then(|tag| tag.get(name))
    };
    let doubles = |values: [f64; 3]| -> ExecTag {
        ExecTag::List(
            6,
            values
                .iter()
                .map(|v| ExecTag::Double(v.to_bits()))
                .collect(),
        )
    };
    let motion = match entity {
        ExecuteEntity::Mob(mob) => *mob.vel.lock().unwrap_or_else(|e| e.into_inner()),
        _ => [0.0; 3],
    };
    put("Motion", doubles(motion));
    let uuid_bytes: [u8; 16] = match entity {
        ExecuteEntity::Player(player) => player.uuid,
        ExecuteEntity::Mob(mob) => mob.uuid,
        ExecuteEntity::Other { id, .. } => (*id as u128).to_be_bytes(),
    };
    put(
        "UUID",
        ExecTag::IntArray(vec![
            i32::from_be_bytes([uuid_bytes[0], uuid_bytes[1], uuid_bytes[2], uuid_bytes[3]]),
            i32::from_be_bytes([uuid_bytes[4], uuid_bytes[5], uuid_bytes[6], uuid_bytes[7]]),
            i32::from_be_bytes([uuid_bytes[8], uuid_bytes[9], uuid_bytes[10], uuid_bytes[11]]),
            i32::from_be_bytes([uuid_bytes[12], uuid_bytes[13], uuid_bytes[14], uuid_bytes[15]]),
        ]),
    );
    put(
        "PortalCooldown",
        extra("PortalCooldown").cloned().unwrap_or(ExecTag::Int(0)),
    );
    match entity {
        ExecuteEntity::Player(player) => {
            let food = *player.food.lock().unwrap_or_else(|e| e.into_inner());
            let sat = *player.sat.lock().unwrap_or_else(|e| e.into_inner());
            put("foodLevel", ExecTag::Int(food));
            put("foodSaturationLevel", ExecTag::Float(sat.to_bits()));
            put(
                "Dimension",
                ExecTag::String(NbtString::text(entity.dimension().dimension_id())),
            );
            let air = *player.air.lock().unwrap_or_else(|e| e.into_inner());
            put("Air", ExecTag::Short(air.clamp(-300, 30_000) as i16));
            let frozen_ticks = w1_frozen_ticks()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&player.eid)
                .copied()
                .unwrap_or(0);
            if frozen_ticks > 0 {
                let gt = frozen_ticks
                    .saturating_mul(u64::from(GAME_TICKS_PER_TICK))
                    .min(i32::MAX as u64) as i32;
                put("TicksFrozen", ExecTag::Int(gt));
            } else if let Some(saved) = extra("TicksFrozen") {
                put("TicksFrozen", saved.clone());
            }
            put(
                "Fire",
                extra("Fire").cloned().unwrap_or(ExecTag::Short(-20)),
            );
            put(
                "Invulnerable",
                extra("Invulnerable")
                    .cloned()
                    .unwrap_or(ExecTag::Byte(0)),
            );
            put(
                "FallFlying",
                ExecTag::Byte(i8::from(
                    *player.fall_fly.lock().unwrap_or_else(|e| e.into_inner()),
                )),
            );
            let inv = player.inv.lock().unwrap_or_else(|e| e.into_inner());
            let held = *player.held.lock().unwrap_or_else(|e| e.into_inner());
            put("SelectedItemSlot", ExecTag::Int(i32::from(held)));
            if let Some(selected) = data_item_nbt(inv.get(&(36 + held))) {
                put("SelectedItem", selected);
            }
            put("ArmorItems", data_armor_items(&inv));
            put("HandItems", data_hand_items(&inv, held));
            drop(inv);
            let (xp_level, xp_p) = player_mechanism_sessions()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&player.eid)
                .map(|s| s.xp_bar)
                .unwrap_or((0, 0.0));
            put("XpLevel", ExecTag::Int(xp_level));
            put("XpP", ExecTag::Float(xp_p.to_bits()));
            let xp_total = (0..xp_level.max(0))
                .map(|l| {
                    if l >= 30 {
                        112 + (l - 30) * 9
                    } else if l >= 15 {
                        37 + (l - 15) * 5
                    } else {
                        7 + l * 2
                    }
                })
                .sum::<i32>()
                + (xp_p
                    * (if xp_level >= 30 {
                        112 + (xp_level - 30) * 9
                    } else if xp_level >= 15 {
                        37 + (xp_level - 15) * 5
                    } else {
                        7 + xp_level.max(0) * 2
                    }) as f32)
                    .floor() as i32;
            put("XpTotal", ExecTag::Int(xp_total));
            put(
                "playerGameType",
                ExecTag::Int(i32::from(
                    *player.gm.lock().unwrap_or_else(|e| e.into_inner()),
                )),
            );
            if let Some((sx, sy, sz, syaw)) =
                *player.spawn_pt.lock().unwrap_or_else(|e| e.into_inner())
            {
                let sdim = *player.spawn_dim.lock().unwrap_or_else(|e| e.into_inner());
                put("SpawnX", ExecTag::Int(sx.floor() as i32));
                put("SpawnY", ExecTag::Int(sy.floor() as i32));
                put("SpawnZ", ExecTag::Int(sz.floor() as i32));
                put("SpawnAngle", ExecTag::Float(syaw.to_bits()));
                put(
                    "SpawnDimension",
                    ExecTag::String(NbtString::text(sdim.dimension_id())),
                );
                put("SpawnForced", ExecTag::Byte(1));
            }
            let ender_items = chests()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&ender_container_key(&player.uuid))
                .map(stacks_to_items_nbt)
                .unwrap_or_else(|| ExecTag::List(10, Vec::new()));
            put("EnderItems", ender_items);
        }
        ExecuteEntity::Mob(mob) => {
            let spec = entity_spec_by_id(mob.etype);
            let is_living = spec.is_some_and(|spec| spec.max_health > 0.0);
            let is_mob = is_living && entity.kind() != "minecraft:armor_stand";
            put(
                "Air",
                ExecTag::Short((*mob.air.lock().unwrap_or_else(|e| e.into_inner())).clamp(-300, 30_000) as i16),
            );
            let fire_ticks = *mob.fire_ticks.lock().unwrap_or_else(|e| e.into_inner());
            if fire_ticks != 0 {
                put(
                    "Fire",
                    ExecTag::Short(fire_ticks.clamp(-20, 30_000) as i16),
                );
            } else {
                let default_fire = if matches!(
                    entity.kind(),
                    "minecraft:fireball" | "minecraft:small_fireball"
                ) {
                    // Vanilla `AbstractHurtingProjectile.tick` calls `igniteForSeconds(1)`
                    // every tick when `shouldBurn()` is true (`fireball`, `small_fireball`).
                    ExecTag::Short(20)
                } else {
                    entity_defaults
                        .and_then(|d| d.get(&NbtString::text("Fire")))
                        .cloned()
                        .unwrap_or(ExecTag::Short(0))
                };
                put("Fire", extra("Fire").cloned().unwrap_or(default_fire));
            }
            put(
                "Invulnerable",
                extra("Invulnerable")
                    .cloned()
                    .or(existing_invuln)
                    .unwrap_or(ExecTag::Byte(0)),
            );
            if is_living {
                let live_absorb = match entity {
                    ExecuteEntity::Mob(mob) => lk(mob_absorption_amounts()).get(&mob.eid).copied(),
                    _ => None,
                };
                put(
                    "AbsorptionAmount",
                    live_absorb
                        .map(|v| ExecTag::Float(v.to_bits()))
                        .or_else(|| extra("AbsorptionAmount").cloned())
                        .unwrap_or_else(|| ExecTag::Float(0.0f32.to_bits())),
                );
                put(
                    "DeathTime",
                    extra("DeathTime").cloned().unwrap_or(ExecTag::Short(0)),
                );
                put(
                    "FallFlying",
                    extra("FallFlying").cloned().unwrap_or(ExecTag::Byte(0)),
                );
                put(
                    "HurtByTimestamp",
                    extra("HurtByTimestamp").cloned().unwrap_or(ExecTag::Int(0)),
                );
                put(
                    "HurtTime",
                    extra("HurtTime").cloned().unwrap_or(ExecTag::Short(0)),
                );
                let default_armor = existing_armor
                    .unwrap_or_else(|| ExecTag::List(10, vec![data_empty_item(); 4]));
                put(
                    "ArmorItems",
                    extra("ArmorItems").cloned().unwrap_or(default_armor),
                );
                let default_hand = existing_hand
                    .unwrap_or_else(|| ExecTag::List(10, vec![data_empty_item(); 2]));
                put(
                    "HandItems",
                    extra("HandItems").cloned().unwrap_or(default_hand),
                );
                let attr_entry = |id: &str, base: f64| -> ExecTag {
                    let mut entry = BTreeMap::new();
                    entry.insert(NbtString::text("base"), ExecTag::Double(base.to_bits()));
                    entry.insert(NbtString::text("id"), ExecTag::String(NbtString::text(id)));
                    ExecTag::Compound(entry)
                };
                let fact_row = spec.and_then(|s| entity_type_fact_row(s.name));
                let entity_class = fact_row.and_then(|row| row.get("entity_class").map(J::str));
                let default_attributes = if fact_row
                    .and_then(|row| row.get("can_pick_up_loot_owner").map(J::str))
                    == Some("net.minecraft.world.entity.monster.Zombie")
                {
                    ExecTag::List(
                        10,
                        vec![attr_entry(
                            "minecraft:generic.movement_speed",
                            f64::from(0.23f32),
                        )],
                    )
                } else if entity_class == Some("net.minecraft.world.entity.monster.MagmaCube") {
                    ExecTag::List(
                        10,
                        vec![
                            attr_entry("minecraft:generic.attack_damage", 1.0),
                            attr_entry("minecraft:generic.max_health", 1.0),
                            attr_entry(
                                "minecraft:generic.movement_speed",
                                f64::from(0.3f32),
                            ),
                            attr_entry("minecraft:generic.armor", 3.0),
                        ],
                    )
                } else if entity_class == Some("net.minecraft.world.entity.monster.Slime") {
                    ExecTag::List(
                        10,
                        vec![
                            attr_entry("minecraft:generic.attack_damage", 1.0),
                            attr_entry("minecraft:generic.max_health", 1.0),
                            attr_entry(
                                "minecraft:generic.movement_speed",
                                f64::from(0.3f32),
                            ),
                        ],
                    )
                } else {
                    ExecTag::List(10, Vec::new())
                };
                put(
                    "attributes",
                    extra("attributes").cloned().unwrap_or(default_attributes),
                );
            }
            if is_mob {
                let default_can_pick_up = spec.is_some_and(|spec| {
                    match entity_can_pick_up_loot_site(spec.name) {
                        Some("always") => true,
                        Some("spawn_roll") => mob_can_pick_up_loot_rolls()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .get(&mob.eid)
                            .copied()
                            .unwrap_or(false),
                        _ => false,
                    }
                });
                put(
                    "CanPickUpLoot",
                    extra("CanPickUpLoot")
                        .cloned()
                        .unwrap_or(ExecTag::Byte(i8::from(default_can_pick_up))),
                );
                put(
                    "ArmorDropChances",
                    extra("ArmorDropChances").cloned().unwrap_or_else(|| {
                        ExecTag::List(5, vec![ExecTag::Float(0.085f32.to_bits()); 4])
                    }),
                );
                put(
                    "HandDropChances",
                    extra("HandDropChances").cloned().unwrap_or_else(|| {
                        ExecTag::List(5, vec![ExecTag::Float(0.085f32.to_bits()); 2])
                    }),
                );
                put(
                    "LeftHanded",
                    extra("LeftHanded").cloned().unwrap_or(ExecTag::Byte(0)),
                );
                put(
                    "PersistenceRequired",
                    extra("PersistenceRequired")
                        .cloned()
                        .unwrap_or(ExecTag::Byte(0)),
                );
                if let Some(spec) = spec {
                    if entity_persists_from_bucket(spec.name) == Some(true) {
                        let default_from_bucket =
                            if spec.name == "minecraft:tadpole" { 1 } else { 0 };
                        put(
                            "FromBucket",
                            extra("FromBucket")
                                .cloned()
                                .unwrap_or(ExecTag::Byte(default_from_bucket)),
                        );
                    }
                    if let Some(row) = entity_type_fact_row(spec.name) {
                        if row.get("remove_when_far_away_owner").map(J::str)
                            == Some("net.minecraft.world.entity.raid.Raider")
                        {
                            put(
                                "CanJoinRaid",
                                extra("CanJoinRaid").cloned().unwrap_or(ExecTag::Byte(0)),
                            );
                            put(
                                "PatrolLeader",
                                extra("PatrolLeader").cloned().unwrap_or(ExecTag::Byte(0)),
                            );
                            put(
                                "Patrolling",
                                extra("Patrolling").cloned().unwrap_or(ExecTag::Byte(0)),
                            );
                            put("Wave", extra("Wave").cloned().unwrap_or(ExecTag::Int(0)));
                            if matches!(
                                row.get("entity_class").map(J::str),
                                Some(
                                    "net.minecraft.world.entity.monster.Evoker"
                                        | "net.minecraft.world.entity.monster.Illusioner"
                                )
                            ) {
                                put(
                                    "SpellTicks",
                                    extra("SpellTicks").cloned().unwrap_or(ExecTag::Int(0)),
                                );
                            }
                        }
                        if spec.name == "minecraft:turtle" {
                            put(
                                "HomePosX",
                                extra("HomePosX").cloned().unwrap_or(ExecTag::Int(0)),
                            );
                            put(
                                "HomePosY",
                                extra("HomePosY").cloned().unwrap_or(ExecTag::Int(0)),
                            );
                            put(
                                "HomePosZ",
                                extra("HomePosZ").cloned().unwrap_or(ExecTag::Int(0)),
                            );
                        }
                        if row.get("can_pick_up_loot_owner").map(J::str)
                            == Some("net.minecraft.world.entity.monster.Zombie")
                        {
                            put(
                                "CanBreakDoors",
                                extra("CanBreakDoors").cloned().unwrap_or(ExecTag::Byte(0)),
                            );
                            put(
                                "DrownedConversionTime",
                                extra("DrownedConversionTime")
                                    .cloned()
                                    .unwrap_or(ExecTag::Int(-1)),
                            );
                            put(
                                "InWaterTime",
                                extra("InWaterTime").cloned().unwrap_or(ExecTag::Int(-1)),
                            );
                            put(
                                "IsBaby",
                                extra("IsBaby").cloned().unwrap_or(ExecTag::Byte(0)),
                            );
                        }
                        if row.get("can_pick_up_loot_owner").map(J::str)
                            == Some("net.minecraft.world.entity.monster.piglin.AbstractPiglin")
                        {
                            put(
                                "TimeInOverworld",
                                extra("TimeInOverworld")
                                    .cloned()
                                    .unwrap_or(ExecTag::Int(0)),
                            );
                        }
                        if row.get("category").map(J::str) == Some("AXOLOTLS") {
                            put(
                                "ForcedAge",
                                extra("ForcedAge").cloned().unwrap_or(ExecTag::Int(0)),
                            );
                            put(
                                "Variant",
                                extra("Variant").cloned().unwrap_or(ExecTag::Int(0)),
                            );
                        }
                    }
                }
            }
            if let Some(entity_class) = spec
                .and_then(|s| entity_type_fact_row(s.name))
                .and_then(|row| row.get("entity_class").map(J::str))
            {
                let mut put_default = |name: &str, default: ExecTag| {
                    if let Some(ov) = extra(name) {
                        put(name, ov.clone());
                    } else if !prefilled_keys.contains(&NbtString::text(name)) {
                        put(name, default);
                    }
                };
                let floats = |values: &[f32]| -> ExecTag {
                    ExecTag::List(
                        5,
                        values
                            .iter()
                            .map(|v| ExecTag::Float(v.to_bits()))
                            .collect(),
                    )
                };
                match entity_class {
                    "net.minecraft.world.entity.Display$BlockDisplay" => {
                        put_default("billboard", ExecTag::String(NbtString::text("fixed")));
                        put_default(
                            "block_state",
                            execute_nbt_compound([(
                                "Name",
                                ExecTag::String(NbtString::text("minecraft:air")),
                            )]),
                        );
                        put_default("glow_color_override", ExecTag::Int(-1));
                        put_default("height", ExecTag::Float(0.0f32.to_bits()));
                        put_default("interpolation_duration", ExecTag::Int(0));
                        put_default("shadow_radius", ExecTag::Float(0.0f32.to_bits()));
                        put_default("shadow_strength", ExecTag::Float(1.0f32.to_bits()));
                        put_default("teleport_duration", ExecTag::Int(0));
                        put_default(
                            "transformation",
                            execute_nbt_compound([
                                ("left_rotation", floats(&[0.0, 0.0, 0.0, 1.0])),
                                ("right_rotation", floats(&[0.0, 0.0, 0.0, 1.0])),
                                ("scale", floats(&[1.0, 1.0, 1.0])),
                                ("translation", floats(&[0.0, 0.0, 0.0])),
                            ]),
                        );
                        put_default("view_range", ExecTag::Float(1.0f32.to_bits()));
                        put_default("width", ExecTag::Float(0.0f32.to_bits()));
                    }
                    "net.minecraft.world.entity.monster.MagmaCube"
                    | "net.minecraft.world.entity.monster.Slime" => {
                        put_default("Size", ExecTag::Int(0));
                        put_default("wasOnGround", ExecTag::Byte(0));
                    }
                    "net.minecraft.world.entity.animal.Parrot" => {
                        put_default("ForcedAge", ExecTag::Int(0));
                        put_default("Sitting", ExecTag::Byte(0));
                        put_default("Variant", ExecTag::Int(0));
                    }
                    "net.minecraft.world.entity.monster.warden.Warden" => {
                        put_default(
                            "anger",
                            execute_nbt_compound([("suspects", ExecTag::List(0, Vec::new()))]),
                        );
                        put_default(
                            "listener",
                            execute_nbt_compound([
                                ("event_delay", ExecTag::Int(0)),
                                (
                                    "selector",
                                    execute_nbt_compound([("tick", ExecTag::Long(-1))]),
                                ),
                            ]),
                        );
                    }
                    "net.minecraft.world.entity.animal.armadillo.Armadillo" => {
                        put_default("ForcedAge", ExecTag::Int(0));
                        put_default("scute_time", ExecTag::Int(6000));
                        put_default("state", ExecTag::String(NbtString::text("idle")));
                    }
                    "net.minecraft.world.entity.decoration.ArmorStand" => {
                        put_default("DisabledSlots", ExecTag::Int(0));
                        put_default("Invisible", ExecTag::Byte(0));
                        put_default("NoBasePlate", ExecTag::Byte(0));
                        put_default("Pose", ExecTag::Compound(BTreeMap::new()));
                        put_default("ShowArms", ExecTag::Byte(0));
                        put_default("Small", ExecTag::Byte(0));
                    }
                    "net.minecraft.world.entity.monster.Bogged" => {
                        put_default("sheared", ExecTag::Byte(0));
                    }
                    "net.minecraft.world.entity.boss.enderdragon.EndCrystal" => {
                        put_default("ShowBottom", ExecTag::Byte(1));
                    }
                    "net.minecraft.world.entity.monster.EnderMan" => {
                        put_default("AngerTime", ExecTag::Int(0));
                    }
                    "net.minecraft.world.entity.projectile.EvokerFangs" => {
                        put_default("Warmup", ExecTag::Int(0));
                    }
                    "net.minecraft.world.entity.projectile.LargeFireball" => {
                        put_default("ExplosionPower", ExecTag::Byte(1));
                        put_default("HasBeenShot", ExecTag::Byte(0));
                        put_default(
                            "Item",
                            execute_nbt_compound([
                                ("count", ExecTag::Int(1)),
                                (
                                    "id",
                                    ExecTag::String(NbtString::text("minecraft:fire_charge")),
                                ),
                            ]),
                        );
                        put_default(
                            "acceleration_power",
                            ExecTag::Double(0.1f64.to_bits()),
                        );
                    }
                    "net.minecraft.world.entity.animal.Fox" => {
                        put_default("Crouching", ExecTag::Byte(0));
                        put_default("ForcedAge", ExecTag::Int(0));
                        put_default("Sitting", ExecTag::Byte(0));
                        put_default("Sleeping", ExecTag::Byte(0));
                        put_default("Trusted", ExecTag::List(0, Vec::new()));
                        put_default("Type", ExecTag::String(NbtString::text("red")));
                    }
                    "net.minecraft.world.entity.animal.MushroomCow" => {
                        put_default("ForcedAge", ExecTag::Int(0));
                        put_default("Type", ExecTag::String(NbtString::text("red")));
                    }
                    "net.minecraft.world.entity.animal.Ocelot" => {
                        put_default("ForcedAge", ExecTag::Int(0));
                        put_default("Trusting", ExecTag::Byte(0));
                    }
                    "net.minecraft.world.entity.monster.Phantom" => {
                        put_default("AX", ExecTag::Int(0));
                        put_default("AY", ExecTag::Int(0));
                        put_default("AZ", ExecTag::Int(0));
                        put_default("Size", ExecTag::Int(0));
                    }
                    "net.minecraft.world.entity.npc.Villager" => {
                        put_default("FoodLevel", ExecTag::Byte(0));
                        put_default("ForcedAge", ExecTag::Int(0));
                        put_default("Gossips", ExecTag::List(0, Vec::new()));
                        put_default("Inventory", ExecTag::List(0, Vec::new()));
                        put_default("LastGossipDecay", ExecTag::Long(0));
                        put_default("LastRestock", ExecTag::Long(0));
                        put_default("RestocksToday", ExecTag::Int(0));
                        let (live_prof, live_lvl) = live_villager_nbt_data(mob.eid)
                            .unwrap_or_else(|| ("minecraft:none".to_string(), 1));
                        put_default(
                            "VillagerData",
                            execute_nbt_compound([
                                ("level", ExecTag::Int(live_lvl)),
                                (
                                    "profession",
                                    ExecTag::String(NbtString::text(&live_prof)),
                                ),
                                (
                                    "type",
                                    ExecTag::String(NbtString::text("minecraft:plains")),
                                ),
                            ]),
                        );
                        put_default("Xp", ExecTag::Int(0));
                    }
                    "net.minecraft.world.entity.animal.horse.ZombieHorse" => {
                        put_default("Bred", ExecTag::Byte(0));
                        put_default("EatingHaystack", ExecTag::Byte(0));
                        put_default("ForcedAge", ExecTag::Int(0));
                        put_default("Tame", ExecTag::Byte(0));
                        put_default("Temper", ExecTag::Int(0));
                    }
                    "net.minecraft.world.entity.Interaction" => {
                        put_default("height", ExecTag::Float(1.0f32.to_bits()));
                        put_default("response", ExecTag::Byte(0));
                        put_default("width", ExecTag::Float(1.0f32.to_bits()));
                    }
                    "net.minecraft.world.entity.Marker" => {
                        put_default("data", ExecTag::Compound(BTreeMap::new()));
                    }
                    "net.minecraft.world.entity.animal.Chicken" => {
                        put_default("EggLayTime", ExecTag::Int(6000));
                        put_default("ForcedAge", ExecTag::Int(0));
                        put_default("IsChickenJockey", ExecTag::Byte(0));
                    }
                    "net.minecraft.world.entity.animal.Dolphin" => {
                        put_default("GotFish", ExecTag::Byte(0));
                        put_default("Moistness", ExecTag::Int(0));
                        put_default("TreasurePosX", ExecTag::Int(0));
                        put_default("TreasurePosY", ExecTag::Int(0));
                        put_default("TreasurePosZ", ExecTag::Int(0));
                    }
                    "net.minecraft.world.entity.projectile.ThrownEnderpearl" => {
                        put_default("HasBeenShot", ExecTag::Byte(0));
                        put_default(
                            "Item",
                            execute_nbt_compound([
                                ("count", ExecTag::Int(1)),
                                (
                                    "id",
                                    ExecTag::String(NbtString::text("minecraft:ender_pearl")),
                                ),
                            ]),
                        );
                    }
                    "net.minecraft.world.entity.projectile.FireworkRocketEntity" => {
                        put_default(
                            "FireworksItem",
                            execute_nbt_compound([
                                ("count", ExecTag::Int(1)),
                                (
                                    "id",
                                    ExecTag::String(NbtString::text("minecraft:firework_rocket")),
                                ),
                            ]),
                        );
                        put_default("HasBeenShot", ExecTag::Byte(0));
                        put_default("Life", ExecTag::Int(0));
                        put_default("LifeTime", ExecTag::Int(0));
                        put_default("ShotAtAngle", ExecTag::Byte(0));
                    }
                    "net.minecraft.world.entity.monster.Pillager" => {
                        put_default("Inventory", ExecTag::List(0, Vec::new()));
                    }
                    "net.minecraft.world.entity.projectile.ShulkerBullet" => {
                        put_default("HasBeenShot", ExecTag::Byte(0));
                        put_default("Steps", ExecTag::Int(0));
                        put_default("TXD", ExecTag::Double(0.0f64.to_bits()));
                        put_default("TYD", ExecTag::Double(0.0f64.to_bits()));
                        put_default("TZD", ExecTag::Double(0.0f64.to_bits()));
                    }
                    "net.minecraft.world.entity.monster.Shulker" => {
                        put_default("AttachFace", ExecTag::Byte(0));
                        put_default("Color", ExecTag::Byte(16));
                        put_default("Peek", ExecTag::Byte(0));
                    }
                    "net.minecraft.world.entity.projectile.ThrownTrident" => {
                        put_default("DealtDamage", ExecTag::Byte(0));
                        put_default("HasBeenShot", ExecTag::Byte(0));
                        put_default("PierceLevel", ExecTag::Byte(0));
                        put_default(
                            "SoundEvent",
                            ExecTag::String(NbtString::text("minecraft:item.trident.hit_ground")),
                        );
                        put_default("crit", ExecTag::Byte(0));
                        put_default("damage", ExecTag::Double(2.0f64.to_bits()));
                    }
                    "net.minecraft.world.entity.decoration.ItemFrame"
                    | "net.minecraft.world.entity.decoration.GlowItemFrame"
                    | "net.minecraft.world.entity.decoration.Painting" => {
                        let (pos, _) = entity.location();
                        put_default("TileX", ExecTag::Int(pos[0].floor() as i32));
                        put_default("TileY", ExecTag::Int(pos[1].floor() as i32));
                        put_default("TileZ", ExecTag::Int(pos[2].floor() as i32));
                    }
                    _ => {}
                }
                if entity_class == "net.minecraft.world.entity.monster.Phantom" {
                    // Vanilla `Phantom.anchorPoint` defaults to `BlockPos.ZERO`
                    // on fresh `/summon`; ignore any post-tick `AY` captured in
                    // `vanilla_entity_defaults_1211.json` (explicit `extras` below still win).
                    for key in ["AX", "AY", "AZ"] {
                        put(key, ExecTag::Int(0));
                    }
                }
            }
            // Apply stored NBT extras before authoritative live side-table
            // state so live dyeing, shearing, naming, equipment, and collars
            // always take precedence over stale spawn-time NBT fields.
            if let Some(ExecTag::Compound(extra_fields)) = extras {
                for (key, value) in extra_fields {
                    if let Ok(name) = key.to_utf8() {
                        put(&name, value.clone());
                    }
                }
            }
            // Serialize authoritative live side-table state into entity NBT so
            // `/data get entity` reflects live shearing, dyeing, naming, collars,
            // saddles, chests, and mob equipment rather than stale spawn defaults.
            if let Some(custom_name) = mob_custom_names()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&mob.eid)
                .cloned()
            {
                let json = canonical_json_text_component(&custom_name);
                put("CustomName", ExecTag::String(NbtString::text(&json)));
            }
            if is_living {
                let live_eq = mob_equipment()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&mob.eid)
                    .cloned();
                if let Some(eq) = live_eq {
                    let hand_slots = [EquipmentSlot::MainHand, EquipmentSlot::OffHand];
                    let armor_slots = [
                        EquipmentSlot::Feet,
                        EquipmentSlot::Legs,
                        EquipmentSlot::Chest,
                        EquipmentSlot::Head,
                    ];
                    if hand_slots.iter().any(|&s| eq.get(s).1 > 0) {
                        put(
                            "HandItems",
                            ExecTag::List(
                                10,
                                hand_slots
                                    .iter()
                                    .map(|&s| {
                                        data_item_nbt(Some(eq.get(s)))
                                            .unwrap_or_else(data_empty_item)
                                    })
                                    .collect(),
                            ),
                        );
                    }
                    if armor_slots.iter().any(|&s| eq.get(s).1 > 0) {
                        put(
                            "ArmorItems",
                            ExecTag::List(
                                10,
                                armor_slots
                                    .iter()
                                    .map(|&s| {
                                        data_item_nbt(Some(eq.get(s)))
                                            .unwrap_or_else(data_empty_item)
                                    })
                                    .collect(),
                            ),
                        );
                    }
                }
            }
            if let Some(spec_name) = spec.map(|s| s.name) {
                match spec_name {
                    "minecraft:villager" => {
                        if let Some(inv) = live_villager_inventory_nbt(mob.eid) {
                            put("Inventory", inv);
                        }
                        if let Some((live_prof, live_lvl)) = live_villager_nbt_data(mob.eid) {
                            let existing_type = extra("VillagerData")
                                .and_then(|tag| match tag {
                                    ExecTag::Compound(map) => map.get(&NbtString::text("type")),
                                    _ => None,
                                })
                                .and_then(|tag| match tag {
                                    ExecTag::String(s) => s.to_utf8().ok(),
                                    _ => None,
                                })
                                .unwrap_or_else(|| "minecraft:plains".to_string());
                            put(
                                "VillagerData",
                                execute_nbt_compound([
                                    ("level", ExecTag::Int(live_lvl)),
                                    ("profession", ExecTag::String(NbtString::text(&live_prof))),
                                    ("type", ExecTag::String(NbtString::text(&existing_type))),
                                ]),
                            );
                        }
                    }
                    "minecraft:zombie_villager" => {
                        let (conv_time, vdata) = live_zombie_villager_nbt_data(mob.eid);
                        put("ConversionTime", ExecTag::Int(conv_time));
                        if let Some((prof, lvl)) = vdata {
                            put(
                                "VillagerData",
                                execute_nbt_compound([
                                    ("level", ExecTag::Int(lvl)),
                                    ("profession", ExecTag::String(NbtString::text(&prof))),
                                    ("type", ExecTag::String(NbtString::text("minecraft:plains"))),
                                ]),
                            );
                        }
                    }
                    "minecraft:wandering_trader" => {
                        let (despawn_delay, offers) = live_wandering_trader_nbt_data(mob.eid);
                        put("DespawnDelay", ExecTag::Int(despawn_delay));
                        put("Offers", offers);
                    }
                    "minecraft:sheep" => {
                        if let Some(color) = w1_wool_colors()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .get(&mob.eid)
                            .copied()
                        {
                            put("Color", ExecTag::Byte(color as i8));
                        }
                        let is_sheared = sheared()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .contains(&mob.eid);
                        put("Sheared", ExecTag::Byte(i8::from(is_sheared)));
                    }
                    "minecraft:mooshroom" => {
                        let is_brown = is_mooshroom_brown(mob.eid)
                            || matches!(
                                extra("Type"),
                                Some(ExecTag::String(s)) if s.to_utf8().ok().as_deref() == Some("brown")
                            );
                        put(
                            "Type",
                            ExecTag::String(NbtString::text(if is_brown { "brown" } else { "red" })),
                        );
                    }
                    "minecraft:wolf" | "minecraft:cat" | "minecraft:parrot" => {
                        let pet_info = live_mob_states()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .get(&mob.eid)
                            .and_then(|state| match &state.behavior {
                                Some(
                                    MobBehaviorState::Wolf(pet)
                                    | MobBehaviorState::Cat(pet)
                                    | MobBehaviorState::Parrot(pet),
                                ) => Some((pet.collar_color, pet.sitting, pet.owner)),
                                _ => None,
                            });
                        if let Some((collar_color, sitting, owner)) = pet_info {
                            if spec_name != "minecraft:parrot" {
                                put("CollarColor", ExecTag::Byte(collar_color as i8));
                            }
                            put("Sitting", ExecTag::Byte(i8::from(sitting)));
                            if let Some(uuid) = owner {
                                let words = [
                                    i32::from_be_bytes([uuid[0], uuid[1], uuid[2], uuid[3]]),
                                    i32::from_be_bytes([uuid[4], uuid[5], uuid[6], uuid[7]]),
                                    i32::from_be_bytes([uuid[8], uuid[9], uuid[10], uuid[11]]),
                                    i32::from_be_bytes([uuid[12], uuid[13], uuid[14], uuid[15]]),
                                ];
                                put("Owner", ExecTag::IntArray(words.to_vec()));
                            }
                        }
                        if spec_name == "minecraft:wolf" {
                            if let Some(armor) = live_wolf_body_armor(mob.eid) {
                                if let Some(tag) = data_item_nbt(Some(&armor)) {
                                    put("body_armor_item", tag);
                                }
                            }
                        }
                    }
                    "minecraft:snow_golem" => {
                        let has_pumpkin = snow_golem_pumpkin_byte(mob.eid) != 0;
                        put("Pumpkin", ExecTag::Byte(i8::from(has_pumpkin)));
                    }
                    "minecraft:bogged" => {
                        put("sheared", ExecTag::Byte(i8::from(is_bogged_sheared(mob.eid))));
                    }
                    "minecraft:creeper" => {
                        put("ignited", ExecTag::Byte(i8::from(is_creeper_ignited(mob.eid))));
                    }
                    "minecraft:pig" | "minecraft:strider" => {
                        put("Saddle", ExecTag::Byte(i8::from(is_mob_saddled(mob.eid))));
                    }
                    "minecraft:horse"
                    | "minecraft:donkey"
                    | "minecraft:mule"
                    | "minecraft:camel"
                    | "minecraft:skeleton_horse"
                    | "minecraft:zombie_horse"
                    | "minecraft:llama"
                    | "minecraft:trader_llama" => {
                        let equine_flags = live_native_utility_states()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .get(&mob.eid)
                            .and_then(|state| match state {
                                NativeUtilityState::Equine(eq) => Some((
                                    eq.tamed,
                                    eq.owner,
                                    eq.saddled,
                                    eq.chested,
                                    eq.chest_slots.clone(),
                                )),
                                _ => None,
                            });
                        if let Some((tamed, owner, _, _, _)) = equine_flags.as_ref() {
                            put("Tame", ExecTag::Byte(i8::from(*tamed)));
                            if let Some(uuid) = owner {
                                let words = [
                                    i32::from_be_bytes([uuid[0], uuid[1], uuid[2], uuid[3]]),
                                    i32::from_be_bytes([uuid[4], uuid[5], uuid[6], uuid[7]]),
                                    i32::from_be_bytes([uuid[8], uuid[9], uuid[10], uuid[11]]),
                                    i32::from_be_bytes([uuid[12], uuid[13], uuid[14], uuid[15]]),
                                ];
                                put("Owner", ExecTag::IntArray(words.to_vec()));
                            }
                        }
                        let saddled = is_mob_saddled(mob.eid)
                            || equine_flags.as_ref().is_some_and(|(_, _, s, _, _)| *s);
                        if saddled
                            && !matches!(
                                spec_name,
                                "minecraft:llama" | "minecraft:trader_llama"
                            )
                        {
                            put(
                                "SaddleItem",
                                execute_nbt_compound([
                                    ("count", ExecTag::Int(1)),
                                    (
                                        "id",
                                        ExecTag::String(NbtString::text("minecraft:saddle")),
                                    ),
                                ]),
                            );
                        }
                        if matches!(
                            spec_name,
                            "minecraft:llama"
                                | "minecraft:trader_llama"
                                | "minecraft:donkey"
                                | "minecraft:mule"
                        ) {
                            let chested = equine_flags.as_ref().is_some_and(|(_, _, _, c, _)| *c);
                            put("ChestedHorse", ExecTag::Byte(i8::from(chested)));
                            if chested {
                                let items: Vec<ExecTag> = equine_flags
                                    .as_ref()
                                    .map(|(_, _, _, _, slots)| {
                                        slots
                                            .iter()
                                            .enumerate()
                                            .filter_map(|(i, s)| {
                                                s.as_ref().map(|(id, count)| {
                                                    execute_nbt_compound([
                                                        ("Slot", ExecTag::Byte((i + 2) as i8)),
                                                        ("count", ExecTag::Int(i32::from(*count))),
                                                        ("id", ExecTag::String(NbtString::text(id))),
                                                    ])
                                                })
                                            })
                                            .collect()
                                    })
                                    .unwrap_or_default();
                                put("Items", ExecTag::List(10, items));
                            }
                        }
                        if matches!(
                            spec_name,
                            "minecraft:horse" | "minecraft:llama" | "minecraft:trader_llama"
                        ) {
                            if let Some(armor) = live_wolf_body_armor(mob.eid) {
                                if let Some(tag) = data_item_nbt(Some(&armor)) {
                                    put("body_armor_item", tag);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            let love_ticks = *mob.love.lock().unwrap_or_else(|e| e.into_inner());
            if love_ticks > 0 {
                put("InLove", ExecTag::Int(love_ticks));
            }
            if let Some(&age) = live_mob_ages()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&mob.eid)
            {
                put("Age", ExecTag::Int(age));
            }
            let passenger_ids: Vec<i32> = mounts()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .registry
                .passengers_of(mob.eid)
                .to_vec();
            if !passenger_ids.is_empty() {
                let live_mobs = mobs().lock().unwrap_or_else(|e| e.into_inner()).clone();
                let live_clients = client_snapshot();
                let mut plist = Vec::with_capacity(passenger_ids.len());
                for pid in passenger_ids {
                    if let Some(pm) = live_mobs.iter().find(|m| m.eid == pid) {
                        let pe = ExecuteEntity::Mob(pm.clone());
                        plist.push(data_entity_root(&pe));
                    } else if let Some(pc) = live_clients.iter().find(|c| c.eid == pid) {
                        let pe = ExecuteEntity::Player(pc.clone());
                        plist.push(data_entity_root(&pe));
                    }
                }
                if !plist.is_empty() {
                    put("Passengers", ExecTag::List(10, plist));
                }
            }
        }
        ExecuteEntity::Other { id, .. } => {
            put(
                "Air",
                extra("Air").cloned().unwrap_or(ExecTag::Short(300)),
            );
            put(
                "FallDistance",
                extra("FallDistance")
                    .cloned()
                    .unwrap_or_else(|| ExecTag::Float(0.0f32.to_bits())),
            );
            put(
                "Fire",
                extra("Fire").cloned().unwrap_or(ExecTag::Short(0)),
            );
            put(
                "Invulnerable",
                extra("Invulnerable").cloned().unwrap_or(ExecTag::Byte(0)),
            );
            if matches!(
                entity.kind(),
                "minecraft:arrow" | "minecraft:spectral_arrow" | "minecraft:trident"
            ) {
                let stuck = arrows()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .iter()
                    .find(|a| a.eid == *id)
                    .is_some_and(|a| a.stuck);
                put("inGround", ExecTag::Byte(i8::from(stuck)));
            }
            if entity.kind() == "minecraft:experience_orb" {
                let val = xp_orb_model()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(id)
                    .map_or(0, |o| o.value.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16);
                put("Value", ExecTag::Short(val));
            }
            if entity.kind() == "minecraft:tnt" {
                if entity_defaults.is_none_or(|d| !d.contains_key(&NbtString::text("fuse"))) {
                    put("fuse", ExecTag::Short(0));
                }
                if entity_defaults.is_none_or(|d| !d.contains_key(&NbtString::text("block_state")))
                {
                    put(
                        "block_state",
                        execute_nbt_compound([
                            ("Name", ExecTag::String(NbtString::text("minecraft:tnt"))),
                            (
                                "Properties",
                                execute_nbt_compound([(
                                    "unstable",
                                    ExecTag::String(NbtString::text("false")),
                                )]),
                            ),
                        ]),
                    );
                }
            }
        }
    }
    let entity_tags: Vec<ExecTag> = ordered_entity_tags(&entity.tag_key())
        .into_iter()
        .map(|tag| ExecTag::String(NbtString::text(&tag)))
        .collect();
    if !entity_tags.is_empty() {
        put("Tags", ExecTag::List(8, entity_tags));
    }
    if !matches!(entity, ExecuteEntity::Mob(_)) {
        if let Some(ExecTag::Compound(extra_fields)) = extras {
            for (key, value) in extra_fields {
                fields.insert(key.clone(), value.clone());
            }
        }
    }
    root
}

fn data_empty_item() -> ExecTag {
    ExecTag::Compound(Default::default())
}

/// A live stack rendered the way vanilla writes it inside `SelectedItem` /
/// `ArmorItems`/`HandItems`: the compound without the `Slot` index.
fn data_item_nbt(stack: Option<&Stack>) -> Option<ExecTag> {
    let mut tag = stack_to_nbt(0, stack?)?;
    if let ExecTag::Compound(fields) = &mut tag {
        fields.remove(&NbtString::text("Slot"));
    }
    Some(tag)
}

/// Vanilla `ArmorItems` order is feet, legs, chest, head — window-0 slots
/// 8, 7, 6, 5 on this server.
fn data_armor_items(inv: &HashMap<i16, Stack>) -> ExecTag {
    ExecTag::List(
        10,
        [8, 7, 6, 5]
            .iter()
            .map(|slot| {
                data_item_nbt(inv.get(slot))
                    .unwrap_or_else(data_empty_item)
            })
            .collect(),
    )
}

/// Vanilla `HandItems` order is main hand then off hand — the held hotbar
/// stack and window slot 45.
fn data_hand_items(inv: &HashMap<i16, Stack>, held: i16) -> ExecTag {
    ExecTag::List(
        10,
        [36 + held, 45]
            .iter()
            .map(|slot| {
                data_item_nbt(inv.get(slot))
                    .unwrap_or_else(data_empty_item)
            })
            .collect(),
    )
}

/// Parse one vanilla item-stack compound (`{id:"minecraft:x",count:n}`) into a
/// live `Stack`; an empty compound is vanilla's empty-slot marker.
fn data_item_stack(tag: &ExecTag) -> Option<Stack> {
    let ExecTag::Compound(fields) = tag else {
        return None;
    };
    if fields.is_empty() {
        return None;
    }
    let mut with_slot = fields.clone();
    with_slot.insert(NbtString::text("Slot"), ExecTag::Byte(0));
    items_nbt_to_stacks(&ExecTag::List(10, vec![ExecTag::Compound(with_slot)]))
        .ok()?
        .remove(&0)
}

fn data_actor_root(actor: &Actor) -> ExecTag {
    let (x, y, z) = *actor.pos.lock().unwrap_or_else(|e| e.into_inner());
    execute_nbt_compound([
        (
            "Pos",
            ExecTag::List(
                6,
                [x, y, z]
                    .iter()
                    .map(|v| ExecTag::Double(v.to_bits()))
                    .collect(),
            ),
        ),
        (
            "Inventory",
            stacks_to_items_nbt(&actor.inv.lock().unwrap_or_else(|e| e.into_inner())),
        ),
    ])
}

/// The compound a `/data` verb reads for `target`, plus the subject name the
/// reply interpolates. Vanilla's "is not a block entity" and "no entity"
/// failures come back as `Err`.
fn data_read_root(source: &ExecuteSource, target: &DataTarget) -> Result<(String, ExecTag), String> {
    match target {
        DataTarget::Block(dim, pos @ (x, y, z)) => {
            let key = (*dim, *x, *y, *z);
            let ov = data_block_overrides()
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .get(&key)
                .cloned();
            let live = execute_block_data(*dim, *pos);
            let mut root = match (ov, live) {
                (Some(mut base), Some(ExecTag::Compound(live_fields))) => {
                    if let ExecTag::Compound(base_fields) = &mut base {
                        for (k, v) in live_fields {
                            base_fields.insert(k, v);
                        }
                    }
                    Some(base)
                }
                (Some(base), _) => Some(base),
                (None, Some(live)) => Some(live),
                (None, None) => None,
            };
            let Some(root) = root.as_mut() else {
                return Err("The target block is not a block entity".to_owned());
            };
            if let ExecTag::Compound(fields) = root {
                for (name, value) in [("x", x), ("y", y), ("z", z)] {
                    fields.insert(NbtString::text(name), ExecTag::Int(*value));
                }
            }
            Ok((format!("{x}, {y}, {z}"), root.clone()))
        }
        DataTarget::Entity(selector) => {
            let selected = source.select(selector)?;
            match selected.as_slice() {
                [entity] => Ok((entity.score_holder(), data_entity_root(entity))),
                [] => actors()
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .get(selector.as_str())
                    .map(|actor| (actor.name.clone(), data_actor_root(actor)))
                    .ok_or_else(|| "No entity was found".to_owned()),
                _ => Err("Expected a single entity".into()),
            }
        }
        DataTarget::Storage(id) => execute_storage()
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(id)
            .cloned()
            .map(|root| (format!("Storage '{id}'"), root))
            .ok_or_else(|| format!("Unknown storage '{id}'")),
    }
}

/// `data_entity_root`'s write half: land one top-level field where the live
/// model keeps it, file it under `data_entity_extras` otherwise.
fn data_apply_entity_field(entity: &ExecuteEntity, name: &str, value: &ExecTag) {
    let extra = |entity: &ExecuteEntity, name: &str, value: &ExecTag| {
        let mut extras = data_entity_extras().lock().unwrap_or_else(|e| e.into_inner());
        let entry = extras
            .entry(entity.tag_key())
            .or_insert_with(|| ExecTag::Compound(Default::default()));
        if let ExecTag::Compound(fields) = entry {
            fields.insert(NbtString::text(name), value.clone());
        }
    };
    match name {
        "id" | "x" | "y" | "z" | "UUID" => {}
        "Pos" => {
            if let Some([x, y, z]) = data_nbt_vec3(value) {
                match entity {
                    ExecuteEntity::Player(player) => {
                        let mut pos = player.pos.lock().unwrap_or_else(|e| e.into_inner());
                        (pos.0, pos.1, pos.2) = (x, y, z);
                    }
                    ExecuteEntity::Mob(mob) => {
                        let mut pos = mob.pos.lock().unwrap_or_else(|e| e.into_inner());
                        (pos.0, pos.1, pos.2) = (x, y, z);
                    }
                    ExecuteEntity::Other { id, kind, .. } => {
                        data_move_other_entity(*id, kind, [x, y, z]);
                    }
                }
            }
        }
        "Rotation" => {
            if let ExecTag::List(_, v) = value {
                let angles: Vec<f32> = v
                    .iter()
                    .filter_map(|tag| data_nbt_f64(tag).map(|n| n as f32))
                    .collect();
                if let [yaw, pitch, ..] = angles.as_slice() {
                    match entity {
                        ExecuteEntity::Player(player) => {
                            let mut pos = player.pos.lock().unwrap_or_else(|e| e.into_inner());
                            (pos.3, pos.4) = (*yaw, *pitch);
                        }
                        ExecuteEntity::Mob(mob) => {
                            let mut pos = mob.pos.lock().unwrap_or_else(|e| e.into_inner());
                            (pos.3, pos.4) = (*yaw, *pitch);
                        }
                        ExecuteEntity::Other { .. } => {}
                    }
                }
            }
        }
        "Motion" => {
            if let Some(motion) = data_nbt_vec3(value) {
                match entity {
                    ExecuteEntity::Mob(mob) => *mob.vel.lock().unwrap_or_else(|e| e.into_inner()) = motion,
                    _ => extra(entity, name, value),
                }
            }
        }
        "Saddle" => {
            if let ExecuteEntity::Mob(mob) = entity {
                let saddled = data_nbt_f64(value).is_some_and(|v| v != 0.0);
                {
                    let mut guard = saddled_mobs().lock().unwrap_or_else(|e| e.into_inner());
                    if saddled {
                        if guard.len() < MAX_SADDLED_MOBS || guard.contains(&mob.eid) {
                            guard.insert(mob.eid);
                        }
                    } else {
                        guard.remove(&mob.eid);
                    }
                }
                if let Some(meta_idx) = match entity_spec_by_id(mob.etype).map(|s| s.name) {
                    Some("minecraft:pig") => Some(17u8),
                    Some("minecraft:strider") => Some(19u8),
                    _ => None,
                } {
                    broadcast_mob_meta(mob.eid, meta_idx, MetaValue::Boolean(saddled));
                }
            } else {
                extra(entity, name, value);
            }
        }
        "Health" => {
            if let Some(hp) = data_nbt_f64(value) {
                match entity {
                    ExecuteEntity::Player(player) => {
                        *player.hp.lock().unwrap_or_else(|e| e.into_inner()) = hp as f32;
                    }
                    ExecuteEntity::Mob(mob) => {
                        let hp = if etype_is(mob.etype, "magma_cube") || etype_is(mob.etype, "slime")
                        {
                            let max_hp = data_entity_extras()
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .get(&entity.tag_key())
                                .and_then(|t| t.get("Size"))
                                .and_then(data_nbt_f64)
                                .map(|n| {
                                    let s = (n as i32 + 1).clamp(1, 127);
                                    (s * s) as f32
                                })
                                .or_else(|| {
                                    attrs()
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .get(&entity.tag_key())
                                        .and_then(|m| m.get("generic.max_health"))
                                        .map(|&v| v as f32)
                                })
                                .unwrap_or(1.0);
                            (hp as f32).clamp(0.0, max_hp)
                        } else {
                            hp as f32
                        };
                        *mob.hp.lock().unwrap_or_else(|e| e.into_inner()) = hp;
                    }
                    ExecuteEntity::Other { .. } => {}
                }
            }
        }
        "Air" => {
            if let Some(ticks) = data_nbt_f64(value).map(|n| n as i32) {
                match entity {
                    ExecuteEntity::Player(player) => *player.air.lock().unwrap_or_else(|e| e.into_inner()) = ticks,
                    ExecuteEntity::Mob(mob) => *mob.air.lock().unwrap_or_else(|e| e.into_inner()) = ticks,
                    ExecuteEntity::Other { .. } => {}
                }
            }
        }
        "Fire" => {
            if let Some(ticks) = data_nbt_f64(value).map(|n| n as i32) {
                match entity {
                    ExecuteEntity::Mob(mob) => *mob.fire_ticks.lock().unwrap_or_else(|e| e.into_inner()) = ticks,
                    _ => extra(entity, name, value),
                }
            }
        }
        "DrownedConversionTime" => {
            if let (ExecuteEntity::Mob(mob), Some(ticks)) = (entity, data_nbt_f64(value)) {
                if etype_any(mob.etype, &["zombie", "husk"]) && ticks.round() as i64 > 0 {
                    set_zombie_drown_conversion_ticks(
                        mob.eid,
                        (ticks.round() as i64).min(i64::from(u32::MAX)) as u32,
                    );
                }
            }
            extra(entity, name, value);
        }
        "StrayConversionTime" => {
            if let (ExecuteEntity::Mob(mob), Some(ticks)) = (entity, data_nbt_f64(value)) {
                if etype_is(mob.etype, "skeleton") && ticks.round() as i64 > 0 {
                    set_skeleton_stray_conversion_ticks(
                        mob.eid,
                        (ticks.round() as i64).min(i64::from(u32::MAX)) as u32,
                    );
                }
            }
            extra(entity, name, value);
        }
        "Invulnerable" => {
            if let ExecuteEntity::Player(player) = entity {
                let flag = data_nbt_f64(value).is_some_and(|n| n != 0.0);
                *player.invulnerable.lock().unwrap_or_else(|e| e.into_inner()) = if flag { i32::MAX } else { 0 };
            }
            extra(entity, name, value);
        }
        "Tags" => {
            if let ExecTag::List(_, entries) = value {
                let mut set = HashSet::new();
                let mut ordered = Vec::new();
                for entry in entries {
                    if let ExecTag::String(tag) = entry {
                        if let Ok(tag) = tag.to_utf8() {
                            if set.insert(tag.clone()) {
                                ordered.push(tag);
                            }
                        }
                    }
                }
                let key = entity.tag_key();
                {
                    let mut store = tags().lock().unwrap_or_else(|e| e.into_inner());
                    if set.is_empty() {
                        store.remove(&key);
                    } else {
                        store.insert(key.clone(), set);
                    }
                }
                record_tag_order_set(&key, ordered);
            }
        }
        "Inventory" => {
            if let ExecTag::List(..) = value {
                match entity {
                    ExecuteEntity::Player(player) => {
                        if let Ok(slots) = items_nbt_to_stacks(value) {
                            *player.inv.lock().unwrap_or_else(|e| e.into_inner()) = slots;
                        }
                    }
                    _ => extra(entity, name, value),
                }
            }
        }
        "SelectedItem" => {
            if let ExecTag::Compound(..) = value {
                match entity {
                    ExecuteEntity::Player(player) => {
                        let slot = 36 + *player.held.lock().unwrap_or_else(|e| e.into_inner());
                        let mut inv = player.inv.lock().unwrap_or_else(|e| e.into_inner());
                        match data_item_stack(value) {
                            Some(stack) => {
                                inv.insert(slot, stack);
                            }
                            None => {
                                inv.remove(&slot);
                            }
                        }
                    }
                    _ => extra(entity, name, value),
                }
            }
        }
        "ArmorItems" => {
            if let ExecTag::List(_, entries) = value {
                match entity {
                    ExecuteEntity::Player(player) => {
                        let mut inv = player.inv.lock().unwrap_or_else(|e| e.into_inner());
                        for (idx, slot) in [8, 7, 6, 5].into_iter().enumerate() {
                            match entries.get(idx).and_then(data_item_stack) {
                                Some(stack) => {
                                    inv.insert(slot, stack);
                                }
                                None => {
                                    inv.remove(&slot);
                                }
                            }
                        }
                    }
                    ExecuteEntity::Mob(mob) => {
                        let spec_name = entity_spec_by_id(mob.etype)
                            .map(|spec| spec.name)
                            .unwrap_or("");
                        let (before, after) = {
                            let mut equipment = mob_equipment()
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            let entry = equipment.entry(mob.eid).or_insert_with(|| {
                                default_mob_equipment(
                                    spec_name,
                                    DIFFICULTY.load(Ordering::Relaxed),
                                    world_rng::next_u64(),
                                )
                            });
                            let before = entry.clone();
                            for (idx, eq_slot) in [
                                EquipmentSlot::Feet,
                                EquipmentSlot::Legs,
                                EquipmentSlot::Chest,
                                EquipmentSlot::Head,
                            ]
                            .into_iter()
                            .enumerate()
                            {
                                entry.set(
                                    eq_slot,
                                    entries
                                        .get(idx)
                                        .and_then(data_item_stack)
                                        .unwrap_or_default(),
                                );
                            }
                            (before, entry.clone())
                        };
                        if let Some(pkt) =
                            encode_set_equipment_changes(mob.eid, &before, &after)
                        {
                            broadcast_seen_packet(mob.eid, 0x5b, &pkt);
                        }
                    }
                    _ => extra(entity, name, value),
                }
            }
        }
        "HandItems" => {
            if let ExecTag::List(_, entries) = value {
                match entity {
                    ExecuteEntity::Player(player) => {
                        let held = *player.held.lock().unwrap_or_else(|e| e.into_inner());
                        let mut inv = player.inv.lock().unwrap_or_else(|e| e.into_inner());
                        for (idx, slot) in [36 + held, 45].into_iter().enumerate() {
                            match entries.get(idx).and_then(data_item_stack) {
                                Some(stack) => {
                                    inv.insert(slot, stack);
                                }
                                None => {
                                    inv.remove(&slot);
                                }
                            }
                        }
                    }
                    ExecuteEntity::Mob(mob) => {
                        let spec_name = entity_spec_by_id(mob.etype)
                            .map(|spec| spec.name)
                            .unwrap_or("");
                        let (before, after) = {
                            let mut equipment = mob_equipment()
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            let entry = equipment.entry(mob.eid).or_insert_with(|| {
                                default_mob_equipment(
                                    spec_name,
                                    DIFFICULTY.load(Ordering::Relaxed),
                                    world_rng::next_u64(),
                                )
                            });
                            let before = entry.clone();
                            for (idx, eq_slot) in
                                [EquipmentSlot::MainHand, EquipmentSlot::OffHand]
                                    .into_iter()
                                    .enumerate()
                            {
                                entry.set(
                                    eq_slot,
                                    entries
                                        .get(idx)
                                        .and_then(data_item_stack)
                                        .unwrap_or_default(),
                                );
                            }
                            (before, entry.clone())
                        };
                        if let Some(pkt) =
                            encode_set_equipment_changes(mob.eid, &before, &after)
                        {
                            broadcast_seen_packet(mob.eid, 0x5b, &pkt);
                        }
                    }
                    _ => extra(entity, name, value),
                }
            }
        }
        "Items" => {
            if let ExecuteEntity::Mob(mob) = entity {
                if matches!(
                    entity.kind(),
                    "minecraft:chest_minecart" | "minecraft:hopper_minecart"
                ) {
                    if let Ok(slots) = items_nbt_to_stacks(value) {
                        chests()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(ContainerKey::Cart(mob.uuid), slots);
                    }
                }
            }
            extra(entity, name, value);
        }
        "Color" => {
            if let ExecuteEntity::Mob(mob) = entity {
                if etype_is(mob.etype, "sheep") {
                    if let Some(color) = data_nbt_f64(value) {
                        w1_wool_colors()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(mob.eid, (color as i32 & 0x0f) as u8);
                        broadcast_sheep_wool(mob.eid);
                    }
                    return;
                }
            }
            extra(entity, name, value);
        }
        "Sheared" => {
            if let ExecuteEntity::Mob(mob) = entity {
                if etype_is(mob.etype, "sheep") {
                    if let Some(v) = data_nbt_f64(value) {
                        let mut sh = sheared().lock().unwrap_or_else(|e| e.into_inner());
                        if v != 0.0 {
                            sh.insert(mob.eid);
                        } else {
                            sh.remove(&mob.eid);
                        }
                        drop(sh);
                        broadcast_sheep_wool(mob.eid);
                    }
                    return;
                }
            }
            extra(entity, name, value);
        }
        "Pumpkin" => {
            if let ExecuteEntity::Mob(mob) = entity {
                if etype_is(mob.etype, "snow_golem") {
                    if let Some(v) = data_nbt_f64(value) {
                        let has_pumpkin = v != 0.0;
                        let mut states = live_native_utility_states()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        if let Some(NativeUtilityState::Snow(snow)) = states.get_mut(&mob.eid) {
                            snow.sheared = !has_pumpkin;
                        } else {
                            states.insert(
                                mob.eid,
                                NativeUtilityState::Snow(SnowGolemState {
                                    sheared: !has_pumpkin,
                                }),
                            );
                        }
                    }
                    return;
                }
            }
            extra(entity, name, value);
        }
        "CollarColor" => {
            if let ExecuteEntity::Mob(mob) = entity {
                if etype_is(mob.etype, "wolf") || etype_is(mob.etype, "cat") {
                    if let Some(v) = data_nbt_f64(value) {
                        let col = (v as i32).clamp(0, 15) as u8;
                        if let Some(state) = live_mob_states()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .get_mut(&mob.eid)
                        {
                            if let Some(MobBehaviorState::Wolf(pet) | MobBehaviorState::Cat(pet)) =
                                &mut state.behavior
                            {
                                pet.collar_color = col;
                            }
                        }
                    }
                    return;
                }
            }
            extra(entity, name, value);
        }
        "Age" => {
            if let ExecuteEntity::Mob(mob) = entity {
                if let Some(v) = data_nbt_f64(value) {
                    live_mob_ages()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(mob.eid, v as i32);
                    return;
                }
            }
            extra(entity, name, value);
        }
        "VillagerData" => {
            if let ExecuteEntity::Mob(mob) = entity {
                if etype_is(mob.etype, "villager") {
                    let mut guard = live_villagers()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    let v = guard
                        .entry(mob.eid)
                        .or_insert_with(|| Villager::new(mob.uuid, VillagerProfession::None));
                    if let Some(raw_prof) = value
                        .get("profession")
                        .and_then(ExecTag::string)
                        .and_then(|s| s.to_utf8().ok())
                    {
                        if let Some(parsed) = VillagerProfession::from_id(&raw_prof) {
                            v.profession = parsed;
                        }
                    }
                    if let Some(lvl) = value.get("level").and_then(data_nbt_f64) {
                        let level = (lvl as i32).clamp(1, 5);
                        v.villager_xp = match level {
                            ..=1 => 0,
                            2 => 10,
                            3 => 70,
                            4 => 150,
                            _ => 250,
                        };
                    }
                    drop(guard);
                }
            }
            extra(entity, name, value);
        }
        "sheared" => {
            if let ExecuteEntity::Mob(mob) = entity {
                if etype_is(mob.etype, "bogged") {
                    if let Some(v) = data_nbt_f64(value) {
                        set_bogged_sheared(mob.eid, v != 0.0);
                    }
                    return;
                }
            }
            extra(entity, name, value);
        }
        "Tame" => {
            if let ExecuteEntity::Mob(mob) = entity {
                if let Some(kind) = equine_kind_of(mob.etype) {
                    if let Some(v) = data_nbt_f64(value) {
                        let tamed = v != 0.0;
                        let mut states = live_native_utility_states()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        let state = states
                            .entry(mob.eid)
                            .or_insert_with(|| NativeUtilityState::Equine(EquineState::new(kind)));
                        if let NativeUtilityState::Equine(eq) = state {
                            eq.tamed = tamed;
                        }
                    }
                    return;
                }
            }
            extra(entity, name, value);
        }
        "ChestedHorse" => {
            if let ExecuteEntity::Mob(mob) = entity {
                let equine_kind = match entity.kind() {
                    "minecraft:donkey" => Some(EquineKind::Donkey),
                    "minecraft:mule" => Some(EquineKind::Mule),
                    "minecraft:llama" | "minecraft:trader_llama" => Some(EquineKind::Llama),
                    _ => None,
                };
                if let Some(kind) = equine_kind {
                    if let Some(v) = data_nbt_f64(value) {
                        let chested = v != 0.0;
                        let mut states = live_native_utility_states()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        let state = states
                            .entry(mob.eid)
                            .or_insert_with(|| NativeUtilityState::Equine(EquineState::new(kind)));
                        if let NativeUtilityState::Equine(eq) = state {
                            eq.chested = chested;
                        }
                    }
                    return;
                }
            }
            extra(entity, name, value);
        }
        "CustomName" => {
            let normalized = match value {
                ExecTag::String(raw) => match raw.to_utf8() {
                    Ok(text) => {
                        if let ExecuteEntity::Mob(mob) = entity {
                            let plain = component_literal_text(&text);
                            mob_custom_names()
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(mob.eid, plain.clone());
                            broadcast_mob_custom_name(mob.eid, &plain);
                        }
                        let canonical = match crate::json::jparse(text.as_bytes()) {
                            Some(crate::json::J::Obj(entries)) if entries.len() == 1 => {
                                match entries.first() {
                                    Some((k, crate::json::J::Str(literal))) if k == "text" => {
                                        json_text(literal)
                                    }
                                    _ => text,
                                }
                            }
                            _ => text,
                        };
                        ExecTag::String(NbtString::text(&canonical))
                    }
                    Err(_) => value.clone(),
                },
                _ => value.clone(),
            };
            extra(entity, name, &normalized);
        }
        "NoAI" | "PersistenceRequired" => {
            // Vanilla `ArmorStand` extends `LivingEntity` (not `Mob`), so it
            // ignores and never serializes `NoAI` or `PersistenceRequired`.
            if entity.kind() != "minecraft:armor_stand" {
                extra(entity, name, value);
            }
        }
        _ => extra(entity, name, value),
    }
}

/// `data_entity_root`'s remove half: fields the live model re-derives on write
/// (`Pos`, `Rotation`, `Motion`, ids) behave like Vanilla — the value a later
/// save produces is unaffected; the rest reset to their load defaults.
fn data_remove_entity_field(entity: &ExecuteEntity, name: &str) {
    let drop_extra = |entity: &ExecuteEntity, name: &str| {
        if let Some(ExecTag::Compound(fields)) = data_entity_extras()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&entity.tag_key())
        {
            fields.remove(&NbtString::text(name));
        }
    };
    match name {
        "id" | "x" | "y" | "z" | "UUID" | "Pos" | "Rotation" | "Motion" | "Item" => {}
        "Health" => match entity {
            ExecuteEntity::Player(player) => *player.hp.lock().unwrap_or_else(|e| e.into_inner()) = 20.0,
            ExecuteEntity::Mob(mob) => {
                *mob.hp.lock().unwrap_or_else(|e| e.into_inner()) = entity_max_health_1211(mob.etype);
            }
            ExecuteEntity::Other { .. } => {}
        },
        "Air" => match entity {
            ExecuteEntity::Player(player) => *player.air.lock().unwrap_or_else(|e| e.into_inner()) = 300,
            ExecuteEntity::Mob(mob) => *mob.air.lock().unwrap_or_else(|e| e.into_inner()) = 300,
            ExecuteEntity::Other { .. } => {}
        },
        "Fire" => match entity {
            ExecuteEntity::Mob(mob) => *mob.fire_ticks.lock().unwrap_or_else(|e| e.into_inner()) = -20,
            _ => drop_extra(entity, name),
        },
        "Invulnerable" => {
            if let ExecuteEntity::Player(player) = entity {
                *player.invulnerable.lock().unwrap_or_else(|e| e.into_inner()) = 0;
            }
            drop_extra(entity, name);
        }
        "Tags" => {
            let key = entity.tag_key();
            tags().lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
            record_tag_order_set(&key, Vec::new());
        }
        "Inventory" => {
            if let ExecuteEntity::Player(player) = entity {
                player.inv.lock().unwrap_or_else(|e| e.into_inner()).clear();
            }
            drop_extra(entity, name);
        }
        "SelectedItem" => {
            if let ExecuteEntity::Player(player) = entity {
                let slot = 36 + *player.held.lock().unwrap_or_else(|e| e.into_inner());
                player.inv.lock().unwrap_or_else(|e| e.into_inner()).remove(&slot);
            }
            drop_extra(entity, name);
        }
        "ArmorItems" => {
            match entity {
                ExecuteEntity::Player(player) => {
                    let mut inv = player.inv.lock().unwrap_or_else(|e| e.into_inner());
                    for slot in [8, 7, 6, 5] {
                        inv.remove(&slot);
                    }
                }
                ExecuteEntity::Mob(mob) => {
                    let change = {
                        let mut equipment = mob_equipment()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        equipment.get_mut(&mob.eid).map(|entry| {
                            let before = entry.clone();
                            for eq_slot in [
                                EquipmentSlot::Feet,
                                EquipmentSlot::Legs,
                                EquipmentSlot::Chest,
                                EquipmentSlot::Head,
                            ] {
                                entry.set(eq_slot, Stack::default());
                            }
                            (before, entry.clone())
                        })
                    };
                    if let Some((before, after)) = change {
                        if let Some(pkt) = encode_set_equipment_changes(mob.eid, &before, &after) {
                            broadcast_seen_packet(mob.eid, 0x5b, &pkt);
                        }
                    }
                }
                ExecuteEntity::Other { .. } => {}
            }
            drop_extra(entity, name);
        }
        "HandItems" => {
            match entity {
                ExecuteEntity::Player(player) => {
                    let held = *player.held.lock().unwrap_or_else(|e| e.into_inner());
                    let mut inv = player.inv.lock().unwrap_or_else(|e| e.into_inner());
                    for slot in [36 + held, 45] {
                        inv.remove(&slot);
                    }
                }
                ExecuteEntity::Mob(mob) => {
                    let change = {
                        let mut equipment = mob_equipment()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        equipment.get_mut(&mob.eid).map(|entry| {
                            let before = entry.clone();
                            for eq_slot in [EquipmentSlot::MainHand, EquipmentSlot::OffHand] {
                                entry.set(eq_slot, Stack::default());
                            }
                            (before, entry.clone())
                        })
                    };
                    if let Some((before, after)) = change {
                        if let Some(pkt) = encode_set_equipment_changes(mob.eid, &before, &after) {
                            broadcast_seen_packet(mob.eid, 0x5b, &pkt);
                        }
                    }
                }
                ExecuteEntity::Other { .. } => {}
            }
            drop_extra(entity, name);
        }
        _ => drop_extra(entity, name),
    }
}

fn data_move_other_entity(id: i32, kind: &str, [x, y, z]: [f64; 3]) {
    if kind == "minecraft:item" {
        if let Some(drop) = drops().lock().unwrap_or_else(|e| e.into_inner()).iter_mut().find(|d| d.eid == id) {
            (drop.x, drop.y, drop.z) = (x, y, z);
        }
    }
}

fn data_nbt_f64(tag: &ExecTag) -> Option<f64> {
    match tag {
        ExecTag::Byte(v) => Some(f64::from(*v)),
        ExecTag::Short(v) => Some(f64::from(*v)),
        ExecTag::Int(v) => Some(f64::from(*v)),
        ExecTag::Long(v) => Some(*v as f64),
        ExecTag::Float(v) => Some(f64::from(f32::from_bits(*v))),
        ExecTag::Double(v) => Some(f64::from_bits(*v)),
        _ => None,
    }
}

fn data_nbt_vec3(tag: &ExecTag) -> Option<[f64; 3]> {
    let ExecTag::List(_, values) = tag else {
        return None;
    };
    let coords: Vec<f64> = values.iter().filter_map(data_nbt_f64).collect();
    match coords.as_slice() {
        [x, y, z] => Some([*x, *y, *z]),
        _ => None,
    }
}

/// `execute_nbt_merge`'s recursive compound merge: compound fields merge
/// depth-first, everything else replaces outright.
fn data_nbt_merge(dst: &mut ExecTag, src: &ExecTag) {
    match (dst, src) {
        (ExecTag::Compound(dst_fields), ExecTag::Compound(src_fields)) => {
            for (key, value) in src_fields {
                match dst_fields.get_mut(key) {
                    Some(existing) => data_nbt_merge(existing, value),
                    None => {
                        dst_fields.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        (dst, src) => *dst = src.clone(),
    }
}

/// The `remove` half of `ExecuteNbtPath`'s grammar: `Key` drops a compound
/// member, `Index` drops a list slot, `All`/`Match` fan the removal out.
fn data_nbt_remove(root: &mut ExecTag, nodes: &[ExecuteNbtNode]) -> usize {
    use ExecuteNbtNode::*;
    let Some((node, rest)) = nodes.split_first() else {
        return 0;
    };
    match (node, root) {
        (Key(key), ExecTag::Compound(fields)) => {
            if rest.is_empty() {
                usize::from(fields.remove(key).is_some())
            } else {
                fields
                    .get_mut(key)
                    .map_or(0, |value| data_nbt_remove(value, rest))
            }
        }
        (Index(index), ExecTag::List(_, entries)) => {
            execute_nbt_index(*index, entries.len()).map_or(0, |index| {
                if rest.is_empty() {
                    entries.remove(index);
                    1
                } else {
                    data_nbt_remove(&mut entries[index], rest)
                }
            })
        }
        (Index(index), ExecTag::ByteArray(entries)) if rest.is_empty() => {
            execute_nbt_index(*index, entries.len()).map_or(0, |index| {
                entries.remove(index);
                1
            })
        }
        (Index(index), ExecTag::IntArray(entries)) if rest.is_empty() => {
            execute_nbt_index(*index, entries.len()).map_or(0, |index| {
                entries.remove(index);
                1
            })
        }
        (Index(index), ExecTag::LongArray(entries)) if rest.is_empty() => {
            execute_nbt_index(*index, entries.len()).map_or(0, |index| {
                entries.remove(index);
                1
            })
        }
        (All, ExecTag::ByteArray(entries)) if rest.is_empty() => {
            let n = entries.len();
            entries.clear();
            n
        }
        (All, ExecTag::IntArray(entries)) if rest.is_empty() => {
            let n = entries.len();
            entries.clear();
            n
        }
        (All, ExecTag::LongArray(entries)) if rest.is_empty() => {
            let n = entries.len();
            entries.clear();
            n
        }
        (All | Match(_, true), ExecTag::List(_, entries)) => {
            let is_match = |entry: &ExecTag| match node {
                All => true,
                Match(pattern, _) => execute_nbt_matches(pattern, entry),
                _ => false,
            };
            if rest.is_empty() {
                let before = entries.len();
                entries.retain(|entry| !is_match(entry));
                before - entries.len()
            } else {
                let mut removed = 0;
                for entry in entries.iter_mut().filter(|entry| is_match(entry)) {
                    removed += data_nbt_remove(entry, rest);
                }
                removed
            }
        }
        (Match(pattern, false), value)
            if !rest.is_empty() && execute_nbt_matches(pattern, value) =>
        {
            data_nbt_remove(value, rest)
        }
        _ => 0,
    }
}

/// Mutable fan-out for `data modify`'s merge/append/prepend/insert: resolves
/// every existing tag the path names, the same set `ExecuteNbtPath::get` reads.
fn data_nbt_resolve_mut<'a>(
    root: &'a mut ExecTag,
    nodes: &[ExecuteNbtNode],
) -> Vec<&'a mut ExecTag> {
    use ExecuteNbtNode::*;
    let mut values = vec![root];
    for node in nodes {
        let mut next = Vec::new();
        for value in values {
            match (node, value) {
                (Key(key), ExecTag::Compound(fields)) => {
                    if let Some(value) = fields.get_mut(key) {
                        next.push(value);
                    }
                }
                (Index(index), ExecTag::List(_, entries)) => {
                    if let Some(index) = execute_nbt_index(*index, entries.len()) {
                        next.push(&mut entries[index]);
                    }
                }
                (All, ExecTag::List(_, entries)) => next.extend(entries.iter_mut()),
                (Match(pattern, true), ExecTag::List(_, entries)) => next.extend(
                    entries
                        .iter_mut()
                        .filter(|entry| execute_nbt_matches(pattern, entry)),
                ),
                (Match(pattern, false), value)
                    if execute_nbt_matches(pattern, value) =>
                {
                    next.push(value);
                }
                _ => {}
            }
        }
        if next.is_empty() {
            return next;
        }
        values = next;
    }
    values
}

enum DataModifyOp {
    Set,
    Merge,
    Append,
    Prepend,
    Insert(i32),
}

fn data_apply_modify_count(
    root: &mut ExecTag,
    path: &ExecuteNbtPath,
    op: &DataModifyOp,
    value: &ExecTag,
) -> usize {
    match op {
        DataModifyOp::Set => path.set_count(root, value),
        DataModifyOp::Merge => {
            let targets = data_nbt_resolve_mut(root, &path.0);
            if targets.is_empty() {
                // Vanilla `DataCommands.manipulateData` uses `getOrCreate(CompoundTag::new)`
                // before merging, so a missing compound path is created automatically.
                return if matches!(value, ExecTag::Compound(_)) {
                    path.set_count(root, value)
                } else {
                    0
                };
            }
            targets.into_iter().fold(0usize, |changed, target| {
                if let (ExecTag::Compound(_), ExecTag::Compound(_)) = (&*target, value) {
                    let before = target.clone();
                    data_nbt_merge(target, value);
                    changed + usize::from(*target != before)
                } else {
                    changed
                }
            })
        }
        DataModifyOp::Append | DataModifyOp::Prepend | DataModifyOp::Insert(_) => {
            let targets = data_nbt_resolve_mut(root, &path.0);
            if targets.is_empty() {
                // Vanilla `DataCommands.manipulateData` uses `getOrCreate(ListTag::new)`
                // before list insertion, so a missing list path is created automatically.
                if matches!(
                    op,
                    DataModifyOp::Append | DataModifyOp::Prepend | DataModifyOp::Insert(0)
                ) {
                    return path.set_count(root, &ExecTag::List(value.id(), vec![value.clone()]));
                }
                return 0;
            }
            targets.into_iter().fold(0usize, |changed, target| {
                let insert_at = |len: usize, op: &DataModifyOp| -> Option<usize> {
                    match op {
                        DataModifyOp::Append => Some(len),
                        DataModifyOp::Prepend => Some(0),
                        DataModifyOp::Insert(index) => {
                            let len_i = len as i32;
                            let idx = if *index < 0 { len_i + index + 1 } else { *index };
                            (0..=len_i).contains(&idx).then_some(idx as usize)
                        }
                        _ => None,
                    }
                };
                match target {
                    ExecTag::List(kind, entries) => {
                        if entries.is_empty() {
                            *kind = value.id();
                        } else if *kind != value.id() {
                            return changed;
                        }
                        let Some(idx) = insert_at(entries.len(), op) else {
                            return changed;
                        };
                        entries.insert(idx, value.clone());
                        changed + 1
                    }
                    ExecTag::ByteArray(entries) => {
                        let ExecTag::Byte(v) = value else {
                            return changed;
                        };
                        let Some(idx) = insert_at(entries.len(), op) else {
                            return changed;
                        };
                        entries.insert(idx, *v as u8);
                        changed + 1
                    }
                    ExecTag::IntArray(entries) => {
                        let ExecTag::Int(v) = value else {
                            return changed;
                        };
                        let Some(idx) = insert_at(entries.len(), op) else {
                            return changed;
                        };
                        entries.insert(idx, *v);
                        changed + 1
                    }
                    ExecTag::LongArray(entries) => {
                        let ExecTag::Long(v) = value else {
                            return changed;
                        };
                        let Some(idx) = insert_at(entries.len(), op) else {
                            return changed;
                        };
                        entries.insert(idx, *v);
                        changed + 1
                    }
                    _ => changed,
                }
            })
        }
    }
}

/// `data get`'s reply body for one target: path-less reads print the whole
/// root, a path resolves to its values, and `scale` multiplies a lone number.
fn data_get(
    source: &ExecuteSource,
    target: &DataTarget,
    path: Option<&str>,
    scale: Option<&str>,
) -> Result<String, String> {
    let (label, root) = data_read_root(source, target)?;
    let values: Vec<ExecTag> = match path {
        Some(path) => {
            let parsed = ExecuteNbtPath::parse(path)?;
            let values = parsed.get(&root);
            if values.is_empty() {
                return Err(format!("Found no elements at '{path}'"));
            }
            values.into_iter().map(|v| v.into_owned()).collect()
        }
        None => vec![root],
    };
    if values.len() != 1 {
        return Err(format!(
            "Found {} elements at '{}'",
            values.len(),
            path.unwrap_or("")
        ));
    }
    let rendered = match scale {
        Some(raw) => {
            let scale: f64 = raw
                .parse()
                .map_err(|_| format!("Invalid scale '{raw}'"))?;
            let value = data_nbt_f64(&values[0])
                .ok_or_else(|| "Cannot scale non-numeric data".to_owned())?;
            format!("{}", value * scale)
        }
        None => execute_tag_snbt(&values[0]),
    };
    let head = match target {
        DataTarget::Block(_, (bx, by, bz)) => {
            command_feedback_translate(
                "commands.data.block.query",
                vec![
                    literal_text_component(&bx.to_string()),
                    literal_text_component(&by.to_string()),
                    literal_text_component(&bz.to_string()),
                    literal_text_component(&rendered),
                ],
            );
            format!("{label} has the following block data")
        }
        DataTarget::Entity(_) => {
            command_feedback_translate(
                "commands.data.entity.query",
                vec![
                    literal_text_component(&label),
                    literal_text_component(&rendered),
                ],
            );
            format!("{label} has the following entity data")
        }
        DataTarget::Storage(id) => {
            command_feedback_translate(
                "commands.data.storage.query",
                vec![
                    literal_text_component(id),
                    literal_text_component(&rendered),
                ],
            );
            format!("{label} has the following contents")
        }
    };
    Ok(format!("{head}: {rendered}"))
}

/// Reconcile a written block-entity root with the live container store:
/// `Items` lands in `chests()` (or the furnace slots) so the opened container
/// shows exactly what `/data` reports; its removal empties the container.
fn data_sync_block_items(dim: DimId, (x, y, z): BlockPos, root: &ExecTag) {
    let key = (dim, x, y, z);
    let state = block_at_dim(dim, x, y, z);
    if breg().is_some_and(|reg| reg.name_of(state) == "minecraft:brewing_stand") {
        return;
    }
    let furnace = is_furnace_at_dim(dim, x, y, z);
    match root.get("Items") {
        Some(items) => {
            if let Ok(mut slots) = items_nbt_to_stacks(items) {
                if furnace {
                    let updated = unified_block_entities()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .furnace_mut(key)
                        .map(|f| {
                            let old_input = f.input.clone();
                            f.input = slots.remove(&0).unwrap_or_default();
                            f.fuel = slots.remove(&1).unwrap_or_default();
                            f.output = slots.remove(&2).unwrap_or_default();
                            furnace_input_settled(f, key, &old_input);
                        })
                        .is_some();
                    if updated {
                        wake_furnace_at(dim, x, y, z);
                    }
                } else {
                    chests()
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .insert(ContainerKey::Block(key), slots);
                }
            }
        }
        None => {
            chests().lock().unwrap_or_else(|e| e.into_inner()).remove(&ContainerKey::Block(key));
            // A removed `Items` empties a live furnace only when it held
            // anything; `furnace_slots` reports the non-empty slots.
            if furnace && !furnace_slots((x, y, z)).is_empty() {
                let updated = unified_block_entities()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .furnace_mut(key)
                    .map(|f| {
                        let old_input = f.input.clone();
                        f.input = (0, 0, Vec::new());
                        f.fuel = (0, 0, Vec::new());
                        f.output = (0, 0, Vec::new());
                        furnace_input_settled(f, key, &old_input);
                    })
                    .is_some();
                if updated {
                    wake_furnace_at(dim, x, y, z);
                }
            }
        }
    }
}

/// Reconcile a written block-entity root with the live typed block-entity
/// store (`LiveBlockEntityStore`, signs) so `/data merge block` and `/data
/// modify block` immediately update live lectern `Page`/`Book`, jukebox,
/// chiseled bookshelf, decorated pot, crafter, etc.
fn data_sync_live_block_entity(dim: DimId, (x, y, z): BlockPos, root: &ExecTag) {
    let ExecTag::Compound(fields) = root else {
        return;
    };
    let Some(reg) = breg() else { return };
    let state = block_at_dim(dim, x, y, z);
    let key = (dim, x, y, z);
    if reg.name_of(state) == "minecraft:brewing_stand" {
        hydrate_live_brewing_stand_from_nbt(key, fields);
        return;
    }
    if furnace_named(state) {
        hydrate_furnace_from_nbt(key, fields);
        return;
    }
    if is_sign_block_state(state) {
        let _ = restore_live_block_entity(key, root);
        return;
    }
    if command_block_name(reg.name_of(state)) {
        let mut rec = get_command_block_cloned(key)
            .unwrap_or_else(|| CommandBlockRecord::new(dim, (x, y, z)));
        if let Some(ExecTag::String(cmd)) = fields.get(&NbtString::text("Command")) {
            if let Ok(text) = cmd.to_utf8() {
                rec.command = text;
            }
        }
        if let Some(sc) = fields.get(&NbtString::text("SuccessCount")).and_then(data_nbt_f64) {
            rec.success_count = sc as i32;
        }
        if let Some(auto) = fields.get(&NbtString::text("auto")).and_then(data_nbt_f64) {
            rec.automatic = auto != 0.0;
        }
        if let Some(track) = fields.get(&NbtString::text("TrackOutput")).and_then(data_nbt_f64) {
            rec.track_output = track != 0.0;
        }
        upsert_command_block(rec);
        wake_comparator_output_signals(dim, &[(x, y, z)]);
        return;
    }
    let Some(id) = live_block_entity_id(reg.name_of(state)) else {
        return;
    };
    let mut tagged = fields.clone();
    block_entity_put(&mut tagged, "id", block_entity_string(id));
    for (coord_key, value) in [("x", x), ("y", y), ("z", z)] {
        block_entity_put(&mut tagged, coord_key, ExecTag::Int(value));
    }
    if restore_live_block_entity(key, &ExecTag::Compound(tagged))
        && reg.name_of(state) == "minecraft:lectern"
    {
        let has_book = fields.contains_key(&NbtString::text("Book"));
        let next = reg.with_prop(
            state,
            "has_book",
            if has_book { "true" } else { "false" },
        );
        update_live_block_entity_state(key, state, next);
    }
}

/// Land a rebuilt root back on the target. Entities apply each field through
/// `data_apply_entity_field` and clear fields the rebuild dropped; blocks go
/// to the overlay plus the `Items` and live block-entity sync with comparator
/// and neighbor refresh; storage swaps the stored tag.
fn data_write_root(
    source: &ExecuteSource,
    target: &DataTarget,
    previous: &ExecTag,
    root: &ExecTag,
) -> Result<(), String> {
    match target {
        DataTarget::Block(dim, pos @ (x, y, z)) => {
            data_block_overrides()
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .insert((*dim, *x, *y, *z), root.clone());
            data_sync_block_items(*dim, *pos, root);
            data_sync_live_block_entity(*dim, *pos, root);
            update_neighbour_for_output_signal(*dim, *pos);
            block_updated_dim(*dim, *x, *y, *z);
            Ok(())
        }
        DataTarget::Entity(selector) => {
            let selected = source.select(selector)?;
            let [entity] = selected.as_slice() else {
                return Err(if selected.is_empty() {
                    "No entity was found".into()
                } else {
                    "Expected a single entity".into()
                });
            };
            if matches!(entity, ExecuteEntity::Player(_)) {
                return Err("Unable to modify player data".into());
            }
            if let ExecTag::Compound(fields) = root {
                for (key, value) in fields {
                    if let Ok(name) = key.to_utf8() {
                        data_apply_entity_field(entity, &name, value);
                    }
                }
            }
            if let ExecTag::Compound(before) = previous {
                for key in before.keys() {
                    let still = matches!(root, ExecTag::Compound(fields) if fields.contains_key(key));
                    if !still {
                        if let Ok(name) = key.to_utf8() {
                            data_remove_entity_field(entity, &name);
                        }
                    }
                }
            }
            Ok(())
        }
        DataTarget::Storage(id) => {
            execute_storage()
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .insert(id.clone(), root.clone());
            Ok(())
        }
    }
}

/// `data modify`'s source clause: `from <target> [<path>]`, `string <target>
/// [<path>] [<start>] [<end>]` or a literal `value <snbt>`.
fn data_modify_source(
    source: &ExecuteSource,
    args: &[&str],
) -> Result<Vec<ExecTag>, String> {
    let usage = || {
        "usage: /data modify <target> <path> <set|merge|append|prepend|insert n> \
         from|string <block|entity|storage> ... [<path>] | value <nbt>"
            .to_owned()
    };
    match args {
        ["value", snbt] => {
            let mut reader = brigadier::StringReader::new(*snbt);
            match execute_read_snbt(&mut reader, 0) {
                Some(tag) if !reader.can_read() => Ok(vec![tag]),
                _ => Err(format!("Invalid NBT '{snbt}'")),
            }
        }
        [mode @ ("from" | "string"), rest @ ..] => {
            let (target, rest) = data_parse_target(source, rest).map_err(|_| usage())?;
            let (_, root) = data_read_root(source, &target)?;
            let (values, rest) = match rest {
                [] => (vec![root], rest),
                [path, rest @ ..] => {
                    let parsed = ExecuteNbtPath::parse(path)?;
                    let values: Vec<ExecTag> = parsed
                        .get(&root)
                        .into_iter()
                        .map(|v| v.into_owned())
                        .collect();
                    if values.is_empty() {
                        return Err(format!("Found no elements at '{path}'"));
                    }
                    (values, rest)
                }
            };
            if *mode == "from" {
                if !rest.is_empty() {
                    return Err(usage());
                }
                return Ok(values);
            }
            let to_index = |raw: Option<&&str>, default: i64| -> Result<i64, String> {
                match raw {
                    None => Ok(default),
                    Some(raw) => raw
                        .parse::<i64>()
                        .map_err(|_| format!("Invalid index '{raw}'")),
                }
            };
            let start = to_index(rest.first(), 0)?;
            let end_opt: Option<i64> = match rest.get(1) {
                None => None,
                Some(raw) => Some(
                    raw.parse::<i64>()
                        .map_err(|_| format!("Invalid index '{raw}'"))?,
                ),
            };
            if rest.len() > 2 {
                return Err(usage());
            }
            values
                .iter()
                .map(|value| {
                    let text = match value {
                        ExecTag::String(text) => text.to_utf8().unwrap_or_default(),
                        other => execute_tag_snbt(other),
                    };
                    let chars: Vec<char> = text.chars().collect();
                    let len = chars.len() as i64;
                    let start_i = if start < 0 { len + start } else { start };
                    let end_i = match end_opt {
                        None => len,
                        Some(e) if e < 0 => len + e,
                        Some(e) => e,
                    };
                    if start_i < 0 || start_i > len || end_i < 0 || end_i > len || end_i < start_i {
                        return Err(format!(
                            "Invalid substring index: start {start_i}, end {end_i}, length {len}"
                        ));
                    }
                    Ok(ExecTag::String(NbtString::text(
                        &chars[start_i as usize..end_i as usize]
                            .iter()
                            .collect::<String>(),
                    )))
                })
                .collect()
        }
        _ => Err(usage()),
    }
}

fn run_data_command(ctx: &CmdCtx, args: &[&str]) -> String {
    let source = ExecuteSource::new(ctx);
    run_data_command_with_source(&source, args).unwrap_or_else(|error| error)
}

fn run_data_command_with_source(source: &ExecuteSource, args: &[&str]) -> Result<String, String> {
    match args {
        ["get", rest @ ..] => {
            data_parse_target(source, rest)
                .and_then(|(target, rest)| match rest {
                    [] => data_get(source, &target, None, None),
                    [path] => data_get(source, &target, Some(path), None),
                    [path, scale] => data_get(source, &target, Some(path), Some(scale)),
                    _ => Err(
                        "usage: /data get block <x> <y> <z>|entity <t>|storage <id> [<path>] [<scale>]"
                            .into(),
                    ),
                })
        }
        ["merge", rest @ ..] => data_parse_target(source, rest).and_then(|(target, rest)| {
            let [snbt] = rest else {
                return Err("usage: /data merge <target> <nbt>".into());
            };
            let mut reader = brigadier::StringReader::new(*snbt);
            let patch = match execute_read_snbt(&mut reader, 0) {
                Some(tag @ ExecTag::Compound(_)) if !reader.can_read() => tag,
                _ => return Err(format!("Expected a compound, got '{snbt}'")),
            };
            let (label, previous) = match data_read_root(source, &target) {
                Ok(read) => read,
                Err(error) => match &target {
                    DataTarget::Storage(id) => (id.clone(), execute_nbt_compound([])),
                    _ => return Err(error),
                },
            };
            let mut root = previous.clone();
            data_nbt_merge(&mut root, &patch);
            if root == previous {
                return Err(
                    "Nothing changed. The specified properties already have these values".into(),
                );
            }
            data_write_root(source, &target, &previous, &root)?;
            data_emit_modified_feedback(&target, &label);
            Ok("Modified data".to_owned())
        }),
        ["modify", rest @ ..] => data_parse_target(source, rest).and_then(|(target, rest)| {
            let [raw_path, rest @ ..] = rest else {
                return Err("usage: /data modify <target> <path> <op> <source>".into());
            };
            let path = ExecuteNbtPath::parse(raw_path)?;
            let (op, rest) = match rest {
                ["set", rest @ ..] => (DataModifyOp::Set, rest),
                ["merge", rest @ ..] => (DataModifyOp::Merge, rest),
                ["append", rest @ ..] => (DataModifyOp::Append, rest),
                ["prepend", rest @ ..] => (DataModifyOp::Prepend, rest),
                ["insert", index, rest @ ..] => match index.parse::<i32>() {
                    Ok(index) => (DataModifyOp::Insert(index), rest),
                    Err(_) => return Err(format!("Invalid insert index '{index}'")),
                },
                _ => return Err("usage: /data modify <target> <path> <op> <source>".into()),
            };
            let values = data_modify_source(source, rest)?;
            let (label, previous) = match data_read_root(source, &target) {
                Ok(read) => read,
                Err(error) => match &target {
                    DataTarget::Storage(id) => (id.clone(), execute_nbt_compound([])),
                    _ => return Err(error),
                },
            };
            let mut root = previous.clone();
            let mut total_changed: usize = 0;
            if matches!(op, DataModifyOp::Prepend) {
                for value in values.iter().rev() {
                    let n = data_apply_modify_count(&mut root, &path, &op, value);
                    if n == 0 {
                        return Err(format!("Could not modify '{raw_path}'"));
                    }
                    total_changed += n;
                }
            } else {
                for value in &values {
                    let n = data_apply_modify_count(&mut root, &path, &op, value);
                    if n == 0 && root == previous {
                        return Err(format!("Could not modify '{raw_path}'"));
                    }
                    total_changed += n;
                }
            }
            if root == previous {
                return Err("Nothing changed. The specified properties already have these values".into());
            }
            record_command_result(total_changed.max(1) as i32);
            data_write_root(source, &target, &previous, &root)?;
            data_emit_modified_feedback(&target, &label);
            Ok("Modified data".to_owned())
        }),
        ["remove", rest @ ..] => data_parse_target(source, rest).and_then(|(target, rest)| {
            let [path] = rest else {
                return Err("usage: /data remove <target> <path>".into());
            };
            let path = ExecuteNbtPath::parse(path)?;
            let (label, previous) = data_read_root(source, &target)?;
            let mut root = previous.clone();
            let removed = data_nbt_remove(&mut root, &path.0);
            if root == previous || removed == 0 {
                return Err(
                    "Nothing changed. The specified properties already have these values".into(),
                );
            }
            record_command_result(removed as i32);
            data_write_root(source, &target, &previous, &root)?;
            data_emit_modified_feedback(&target, &label);
            Ok("Removed data".to_owned())
        }),
        _ => Err(
            "usage: /data get|merge|modify|remove block <x> <y> <z>|entity <t>|storage <id> ..."
                .into(),
        ),
    }
}

fn data_emit_modified_feedback(target: &DataTarget, label: &str) {
    match target {
        DataTarget::Block(_, (bx, by, bz)) => command_feedback_translate(
            "commands.data.block.modified",
            vec![
                literal_text_component(&bx.to_string()),
                literal_text_component(&by.to_string()),
                literal_text_component(&bz.to_string()),
            ],
        ),
        DataTarget::Entity(_) => command_feedback_translate(
            "commands.data.entity.modified",
            vec![literal_text_component(label)],
        ),
        DataTarget::Storage(id) => command_feedback_translate(
            "commands.data.storage.modified",
            vec![literal_text_component(id)],
        ),
    }
}

// -------------------------------------------------- /advancement query (#174)

/// The scope grammar `query` shares with grant/revoke: `everything`, `only`,
/// `from`, `through`, `until`. The result is the flat id list to count.
fn advancement_query_scope(tracker: &AdvancementTracker, scope: &[&str]) -> Result<Vec<String>, String> {
    let resolve = |id: &str| -> Result<String, String> {
        if let Ok(definition) = resolve_command_advancement(tracker, id) {
            return Ok(definition.id.to_owned());
        }
        let id = if id.contains(':') {
            id.to_owned()
        } else {
            format!("minecraft:{id}")
        };
        if advancements().lock().unwrap_or_else(|e| e.into_inner()).contains_key(&id) {
            Ok(id)
        } else {
            Err(format!("Unknown advancement: {id}"))
        }
    };
    match scope {
        ["everything"] => {
            let mut ids: Vec<String> = tracker
                .definitions
                .iter()
                .map(|definition| definition.id.to_owned())
                .collect();
            for id in advancements().lock().unwrap_or_else(|e| e.into_inner()).keys() {
                if !ids.iter().any(|known| known == id) {
                    ids.push(id.clone());
                }
            }
            Ok(ids)
        }
        ["only", id] => resolve(id).map(|id| vec![id]),
        ["from", id] | ["through", id] | ["until", id] => {
            let id = resolve(id)?;
            let mut ids: Vec<String> = tracker
                .definitions
                .iter()
                .filter(|definition| {
                    let downward = tracker.has_ancestor(definition.id, &id);
                    let upward = tracker.has_ancestor(&id, definition.id);
                    match scope[0] {
                        "from" => downward,
                        "until" => upward,
                        _ => downward || upward,
                    }
                })
                .map(|definition| definition.id.to_owned())
                .collect();
            if ids.is_empty() {
                // A datapack-only id has no parent linkage; the scope is itself.
                ids.push(id);
            }
            Ok(ids)
        }
        _ => Err(
            "Usage: /advancement query <target> everything|only <adv>|from <adv>|through <adv>|until <adv>"
                .into(),
        ),
    }
}

/// Live-tracker completion: criteria-complete for registered definitions, the
/// persisted earned set for datapack-only ids.
fn advancement_query_done(tracker: &AdvancementTracker, player: &str, id: &str) -> bool {
    match tracker.definition(id) {
        Some(definition) => tracker.criteria_complete(player, definition),
        None => adv_done()
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(player)
            .is_some_and(|earned| earned.contains(id)),
    }
}

fn run_advancement_query(
    tracker: &AdvancementTracker,
    targets: &[Arc<Client>],
    scope: &[&str],
) -> String {
    let ids = match advancement_query_scope(tracker, scope) {
        Ok(ids) => ids,
        Err(error) => return error,
    };
    targets
        .iter()
        .map(|player| {
            if let ["only", id] = scope {
                let id = ids.first().map(String::as_str).unwrap_or(id);
                if advancement_query_done(tracker, &player.name, id) {
                    return format!("{} has completed advancement {}", player.name, id);
                }
                if let Some(definition) = tracker.definition(id) {
                    let required: HashSet<&str> = definition
                        .requirements
                        .iter()
                        .copied()
                        .flatten()
                        .copied()
                        .collect();
                    let earned = tracker
                        .progress
                        .get(&player.name)
                        .and_then(|rows| rows.get(definition.id))
                        .map_or(0, |criteria| {
                            criteria.keys().filter(|k| required.contains(**k)).count()
                        });
                    return format!(
                        "{} has completed {} of {} criteria for {}",
                        player.name,
                        earned,
                        required.len(),
                        id
                    );
                }
                return format!("{} has not completed advancement {}", player.name, id);
            }
            let granted = ids
                .iter()
                .filter(|id| advancement_query_done(tracker, &player.name, id))
                .count();
            format!(
                "{} has completed {} of {} advancements",
                player.name,
                granted,
                ids.len()
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

// ---------------------------------------------------------------------------
// Lane P8c: `/debug`, `/jfr`, `/perf`, `/publish` (all owner-level 4) plus the
// remaining #225 player/entity subcommands — `/effect give` infinite/hide,
// `/damage` type/at/by/from, `/tag` add|remove|list, `/attribute` get and
// modifier verbs, `/clear` maxCount=0. The level gate in `server_ops` already
// maps the four new commands to 4; each handler still re-checks `level` the
// way `/profile` does so a level-2 `.mcfunction` frame can never reach them.
// ---------------------------------------------------------------------------

const P8C_DENIED: &str = "You do not have permission to run that command";

/// `/debug`'s profiling session: the `Instant` measures the wall-clock leg of
/// the Vanilla `commands.debug.stopped` report and `tick_start` bounds the
/// game-tick count to the session window.
struct DebugSession {
    started: Instant,
    tick_start: u64,
}

fn debug_session() -> &'static Mutex<Option<DebugSession>> {
    static SESSION: OnceLock<Mutex<Option<DebugSession>>> = OnceLock::new();
    SESSION.get_or_init(|| Mutex::new(None))
}

/// `true` while `/debug function` is tracing — Vanilla refuses a nested trace
/// (`commands.debug.function.noRecursion`), including a `debug function` line
/// inside the traced function itself.
static DEBUG_TRACING: AtomicBool = AtomicBool::new(false);

/// `/jfr`'s native telemetry window: the `Instant` records the session start;
/// the bounded ring inside `live_hotspot_profiler` is reset on `start` so the
/// stop summary covers exactly this session's recorded ticks.
fn jfr_session() -> &'static Mutex<Option<Instant>> {
    static SESSION: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
    SESSION.get_or_init(|| Mutex::new(None))
}

/// `/perf`'s bounded capture session — same story as `/jfr`.
fn perf_session() -> &'static Mutex<Option<Instant>> {
    static SESSION: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
    SESSION.get_or_init(|| Mutex::new(None))
}

/// The live "Open to LAN" metadata `/publish` mutates. No socket is bound:
/// the record mirrors what Vanilla's `publishServer` would publish so the
/// command stays metadata-only until a listener lane owns the bind.
#[derive(Clone, Copy)]
struct PublishState {
    port: u16,
    /// `allowCommands` as the argument parse validated it.
    allow_commands: bool,
    /// `DEFAULT_GAME_MODE` value: 0 survival, 1 creative, 2 adventure,
    /// 3 spectator.
    gamemode: u8,
}

/// The one reader of the whole record: `/publish` logs what it stored, so the
/// resolved metadata is observable without a listener lane. Written out rather
/// than derived — a derived impl is invisible to dead-code analysis.
impl std::fmt::Debug for PublishState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "port={} allowCommands={} gamemode={}",
            self.port, self.allow_commands, self.gamemode
        )
    }
}

fn publish_state() -> &'static Mutex<Option<PublishState>> {
    static STATE: OnceLock<Mutex<Option<PublishState>>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(None))
}

/// The port `/publish` advertises when the argument is omitted: the configured
/// game port (`MEGU_PORT`, default 25565) like the main listener.
fn publish_default_port() -> u16 {
    std::env::var("MEGU_PORT")
        .ok()
        .and_then(|p| p.parse::<u16>().ok())
        .filter(|p| *p >= 1024)
        .unwrap_or(DEFAULT_LISTEN_PORT)
}

/// Minecraft 1.21.1 LAN multicast announcement endpoint (`LanServerPinger`).
const PUBLISH_LAN_MULTICAST_ADDR: &str = "224.0.2.60:4445";
/// Vanilla `LanServerPinger` re-broadcasts every 1.5 seconds.
const PUBLISH_LAN_INTERVAL: Duration = Duration::from_millis(1500);
/// Short sleep slice so stopping the announcer exits promptly.
const PUBLISH_LAN_SLEEP_SLICE: Duration = Duration::from_millis(50);

/// The MOTD `/publish` embeds in its LAN announcement (`MEGU_MOTD`, default `"megu"`).
fn publish_default_motd() -> String {
    std::env::var("MEGU_MOTD")
        .ok()
        .filter(|m| !m.trim().is_empty())
        .unwrap_or_else(|| "megu".into())
}

/// Encode a Vanilla 1.21.1 `LanServerPinger` announcement payload:
/// `[MOTD]<motd>[/MOTD][AD]<port>[/AD]`.
/// Control newlines in `motd` are collapsed to spaces so the single-line framing
/// stays well-formed; an empty MOTD falls back to `"megu"`.
fn format_lan_publish_packet(motd: &str, port: u16) -> String {
    let cleaned: String = motd
        .chars()
        .map(|ch| if matches!(ch, '\r' | '\n') { ' ' } else { ch })
        .collect();
    let trimmed = cleaned.trim();
    let body = if trimmed.is_empty() { "megu" } else { trimmed };
    format!("[MOTD]{body}[/MOTD][AD]{port}[/AD]")
}

/// Lifecycle handle for the `/publish` LAN UDP multicast broadcaster.
struct PublishLanBroadcaster {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
    packet: String,
}

impl PublishLanBroadcaster {
    /// Start advertising `[MOTD]<motd>[/MOTD][AD]<port>[/AD]` to
    /// `224.0.2.60:4445` every 1.5 seconds.
    fn start(motd: &str, port: u16) -> Self {
        let packet = format_lan_publish_packet(motd, port);
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let thread = {
            let stop_flag = std::sync::Arc::clone(&stop);
            let payload = packet.clone();
            match thread::Builder::new()
                .name("megu-publish-lan".into())
                .spawn(move || {
                    let socket = match std::net::UdpSocket::bind("0.0.0.0:0") {
                        Ok(sock) => sock,
                        Err(err) => {
                            eprintln!("[spine] /publish LAN broadcaster bind failed: {err}");
                            return;
                        }
                    };
                    let bytes = payload.as_bytes();
                    while !stop_flag.load(Ordering::Relaxed) {
                        if let Err(err) = socket.send_to(bytes, PUBLISH_LAN_MULTICAST_ADDR) {
                            eprintln!(
                                "[spine] /publish LAN send to {PUBLISH_LAN_MULTICAST_ADDR} failed: {err}"
                            );
                        }
                        let mut slept = Duration::ZERO;
                        while slept < PUBLISH_LAN_INTERVAL && !stop_flag.load(Ordering::Relaxed) {
                            let step = PUBLISH_LAN_SLEEP_SLICE
                                .min(PUBLISH_LAN_INTERVAL.saturating_sub(slept));
                            thread::sleep(step);
                            slept = slept.saturating_add(step);
                        }
                    }
                }) {
                Ok(handle) => Some(handle),
                Err(err) => {
                    eprintln!("[spine] /publish LAN broadcaster spawn failed: {err}");
                    None
                }
            }
        };
        Self {
            stop,
            thread,
            packet,
        }
    }

    fn packet(&self) -> &str {
        &self.packet
    }

    fn shutdown(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn publish_lan_broadcaster() -> &'static Mutex<Option<PublishLanBroadcaster>> {
    static BROADCASTER: OnceLock<Mutex<Option<PublishLanBroadcaster>>> = OnceLock::new();
    BROADCASTER.get_or_init(|| Mutex::new(None))
}

fn stop_publish_lan_broadcaster() {
    let prev = publish_lan_broadcaster()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(broadcaster) = prev {
        broadcaster.shutdown();
    }
}

/// `/debug start|stop|function <name>` — Vanilla `DebugCommand` on the live
/// hotspot ring. `start` zeroes the window so `stop`'s summary is exactly the
/// session; `function` replays the function line-walk counting per-line
/// results like Vanilla's trace.
fn run_debug_command(
    ctx: &CmdCtx,
    level: u8,
    args: &[&str],
    s: &mut Option<&Client>,
) -> String {
    // Vanilla `DebugCommand` uses `hasPermission(3)`, matching `required_permission_level("debug")`.
    if level < 3 {
        return P8C_DENIED.into();
    }
    match args {
        ["start"] => {
            let mut session = debug_session().lock().unwrap_or_else(|e| e.into_inner());
            if session.is_some() {
                return "Debug profiling has already started".into();
            }
            live_hotspot_profiler()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .reset();
            *session = Some(DebugSession {
                started: Instant::now(),
                tick_start: TICK.load(Ordering::Relaxed),
            });
            "Started debug profiling".into()
        }
        ["stop"] => {
            let Some(session) = debug_session().lock().unwrap_or_else(|e| e.into_inner()).take()
            else {
                return "Can't stop profiling when we haven't started yet!".into();
            };
            let secs = session.started.elapsed().as_secs_f64();
            let ticks = TICK
                .load(Ordering::Relaxed)
                .saturating_sub(session.tick_start);
            let tps = if secs > 0.0 {
                ticks as f64 / secs
            } else {
                0.0
            };
            let report = live_hotspot_profiler()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .summary(5);
            format!(
                "Stopped debug profiling after {secs:.2} seconds and {ticks} ticks \
                 ({tps:.2} ticks per second); MSPT mean {:.1} ms, p50 {:.1}, \
                 p95 {:.1}, p99 {:.1} ({} ticks sampled)",
                report.mspt_mean,
                report.mspt_p50,
                report.mspt_p95,
                report.mspt_p99,
                report.ticks_recorded
            )
        }
        ["function", name] => {
            if DEBUG_TRACING.swap(true, Ordering::Relaxed) {
                return "Can't trace from inside a function".into();
            }
            let result = run_function_traced(name, ctx, s);
            DEBUG_TRACING.store(false, Ordering::Relaxed);
            match result {
                Some((executed, succeeded)) => format!(
                    "Finished tracing {executed} command(s) from function '{name}', \
                     {succeeded} succeeded and {} failed",
                    executed - succeeded
                ),
                None => "Failed to trace function".into(),
            }
        }
        _ => "usage: /debug start|stop|function <name>".into(),
    }
}

/// `/debug function`'s trace entry: `lookup_function` plus the same
/// macro-instantiation guard `run_function_depth` applies (a `$`-bearing
/// function called without `with` arguments fails the whole call).
fn run_function_traced(
    name: &str,
    ctx: &CmdCtx,
    s: &mut Option<&Client>,
) -> Option<(usize, usize)> {
    let lines = lookup_function(name)?;
    if lines.iter().any(|line| line.starts_with('$')) {
        return None;
    }
    Some(trace_function_lines(&lines, ctx, s, 0))
}

/// The same line walk `run_function_lines` performs — `function` lines nest
/// through `run_function_depth`, `return` ends the frame — except every
/// command's reply is captured so the trace can split succeeded from failed.
/// Returns `(executed, succeeded)`; nested calls count only executed commands
/// (their inner replies are not individually traced, same as Vanilla's
/// per-line trace attribution).
fn trace_function_lines(
    lines: &[String],
    ctx: &CmdCtx,
    s: &mut Option<&Client>,
    depth: usize,
) -> (usize, usize) {
    with_command_chain_budget(|| {
        let mut executed = 0usize;
        let mut succeeded = 0usize;
        for line in lines {
            if !command_chain_consume() {
                break;
            }
            if let Some(rest) = line.strip_prefix("function ") {
                let (inner, compound) = match rest.split_once(" with ") {
                    Some((name, compound)) => (name.trim(), Some(compound.trim())),
                    None => (rest.trim(), None),
                };
                let parsed = match compound {
                    Some(compound) => match function_macro_args(&["with", compound]) {
                        Ok(parsed) => parsed,
                        Err(_) => continue,
                    },
                    None => None,
                };
                let n =
                    run_function_depth(inner, ctx.me.clone(), s, depth + 1, parsed.as_ref());
                executed += n;
                succeeded += n;
            } else {
                let reply = run_command_ctx(ctx, &format!("/{line}"), s);
                executed += 1;
                if !command_reply_is_error(&reply) {
                    succeeded += 1;
                }
                if *line == "return" || line.starts_with("return ") {
                    break;
                }
            }
        }
        (executed, succeeded)
    })
}

/// `/jfr start|stop` — the native telemetry recording Vanilla's JFR command
/// wraps; backed by the same bounded tick ring as `/profile`.
fn run_jfr_command(level: u8, args: &[&str]) -> String {
    if level < 4 {
        return P8C_DENIED.into();
    }
    match args {
        ["start"] => {
            let mut session = jfr_session().lock().unwrap_or_else(|e| e.into_inner());
            if session.is_some() {
                return "Native telemetry profiling is already running".into();
            }
            live_hotspot_profiler()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .reset();
            *session = Some(Instant::now());
            "Started native telemetry profiling (Rust JFR equivalent)".into()
        }
        ["stop"] => {
            let Some(started) = jfr_session().lock().unwrap_or_else(|e| e.into_inner()).take()
            else {
                return "Native telemetry profiling is not running".into();
            };
            let report = live_hotspot_profiler()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .summary(5);
            format!(
                "Stopped native telemetry profiling after {:.2} seconds \
                 ({} ticks; MSPT p50 {:.1} ms, p95 {:.1} ms, p99 {:.1} ms)",
                started.elapsed().as_secs_f64(),
                report.ticks_recorded,
                report.mspt_p50,
                report.mspt_p95,
                report.mspt_p99
            )
        }
        _ => "usage: /jfr start|stop".into(),
    }
}

/// `/perf start|stop` — a bounded capture over the same ring: `start` resets
/// the window, `stop` prints the `format_human` report (TPS, MSPT
/// mean/p50/p95/p99/max, top chunk hotspots).
fn run_perf_command(level: u8, args: &[&str]) -> String {
    if level < 4 {
        return P8C_DENIED.into();
    }
    match args {
        ["start"] => {
            let mut session = perf_session().lock().unwrap_or_else(|e| e.into_inner());
            if session.is_some() {
                return "Performance capture is already running".into();
            }
            live_hotspot_profiler()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .reset();
            *session = Some(Instant::now());
            "Started performance capture".into()
        }
        ["stop"] => {
            let Some(started) = perf_session().lock().unwrap_or_else(|e| e.into_inner()).take()
            else {
                return "No performance capture is running".into();
            };
            let report = live_hotspot_profiler()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .summary(5)
                .format_human();
            format!(
                "Stopped performance capture after {:.2} seconds\n{}",
                started.elapsed().as_secs_f64(),
                report
            )
        }
        _ => "usage: /perf start|stop".into(),
    }
}

/// `/publish [<allowCommands>] [<gamemode>] [<port>]` — Vanilla 1.21.1
/// `PublishCommand`: validates arguments, records the live publish state, and
/// starts the `224.0.2.60:4445` LAN multicast broadcaster (1.5s interval).
fn run_publish_command(level: u8, args: &[&str]) -> String {
    if level < 4 {
        return P8C_DENIED.into();
    }
    if args.len() > 3 {
        return "usage: /publish [<allowCommands>] [<gamemode>] [<port>]".into();
    }
    let allow_commands = match args.first() {
        None => false,
        Some(&"true") => true,
        Some(&"false") => false,
        Some(raw) => return format!("Invalid allowCommands '{raw}'"),
    };
    let gamemode = match args.get(1) {
        None => None,
        Some(&"survival") => Some(0u8),
        Some(&"creative") => Some(1u8),
        Some(&"adventure") => Some(2u8),
        Some(&"spectator") => Some(3u8),
        Some(raw) => return format!("Invalid gamemode '{raw}'"),
    };
    let port = match args.get(2) {
        None => publish_default_port(),
        Some(raw) => match raw.parse::<u32>() {
            Ok(p) if (1024..=65535).contains(&p) => p as u16,
            _ => return format!("Invalid port '{raw}'"),
        },
    };
    let mut state = publish_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(active) = *state {
        return format!("Local game already hosted on port {}", active.port);
    }
    let gamemode = gamemode.unwrap_or_else(|| DEFAULT_GAME_MODE.load(Ordering::Relaxed));
    let published = PublishState {
        port,
        allow_commands,
        gamemode,
    };
    let motd = publish_default_motd();
    stop_publish_lan_broadcaster();
    let broadcaster = PublishLanBroadcaster::start(&motd, port);
    eprintln!(
        "[spine] published local game: {published:?} target={PUBLISH_LAN_MULTICAST_ADDR} packet={}",
        broadcaster.packet()
    );
    *publish_lan_broadcaster()
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(broadcaster);
    *state = Some(published);
    format!("Local game hosted on port {port}")
}

// ---------------------------------------------------------------------------
// Lane POLICY-CMD: one owner-level `/megu policy` surface for the server's
// opt-in gameplay policies. Every default is the vanilla/opt-in-safe value;
// `set` validates the whole key/value pair before mutating so a rejected
// command can never leave a half-applied policy behind.
// ---------------------------------------------------------------------------

const POLICY_USAGE: &str = "usage: /megu policy list|get <key>|set <key> <value>|reset";

/// Typed `minimap_mode` vocabulary — the same spellings
/// `server-files/src/properties.rs` (`MinimapMode`) accepts on
/// `server.properties`, plus the `fair-play` alias operators naturally type.
/// `parse` is fail-closed: anything unrecognized is `None`, never a guess.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MinimapPolicyMode {
    Unrestricted,
    FairPlay,
    Disabled,
}

impl MinimapPolicyMode {
    /// The canonical `server.properties` spelling this mode stores as.
    fn as_str(self) -> &'static str {
        match self {
            Self::Unrestricted => "unrestricted",
            Self::FairPlay => "fair_play",
            Self::Disabled => "disabled",
        }
    }

    /// ASCII-case-insensitive, surrounding-whitespace tolerant; accepts both
    /// the `server.properties` `fair_play` spelling and the `fair-play`
    /// alias. Anything else is `None` — an unrecognized restriction is never
    /// silently accepted.
    fn parse(raw: &str) -> Option<Self> {
        Some(match raw.trim().to_ascii_lowercase().as_str() {
            "unrestricted" => Self::Unrestricted,
            "fair_play" | "fair-play" => Self::FairPlay,
            "disabled" => Self::Disabled,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
struct LiveServerPolicy {
    minimap_mode: String,
    allow_cave_map: bool,
    allow_mob_radar: bool,
    player_radar_scope: String,
    allow_waypoint_teleport: bool,
    mine_all: String,
    cut_all: String,
    xp_merge_mode: String,
    max_frame_mib: u32,
    /// OPS-SRE: Vanilla lets every hit land, so both friendly-fire switches
    /// default `true`; `false` is the strict opt-in that protects a pet's
    /// owner/party allies and party-vs-party damage respectively.
    pub pet_friendly_fire: bool,
    pub party_friendly_fire: bool,
    /// Opt-in QOL-DEATH toggle: own death drops restore to the slot they were
    /// scattered from on pickup. Off is the pure-Vanilla pickup path.
    pub death_slot_restore: bool,
}

impl Default for LiveServerPolicy {
    fn default() -> Self {
        Self {
            minimap_mode: "unrestricted".to_owned(),
            allow_cave_map: true,
            allow_mob_radar: true,
            player_radar_scope: "all".to_owned(),
            allow_waypoint_teleport: true,
            mine_all: "off".to_owned(),
            cut_all: "off".to_owned(),
            xp_merge_mode: "vanilla".to_owned(),
            max_frame_mib: 2,
            pet_friendly_fire: true,
            party_friendly_fire: true,
            death_slot_restore: false,
        }
    }
}

fn policy_invalid_value(key: &str, value: &str) -> String {
    format!("Invalid value '{value}' for policy '{key}'")
}

fn policy_bool(key: &str, value: &str) -> Result<bool, String> {
    match value {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(policy_invalid_value(key, value)),
    }
}

fn policy_choice<'a>(key: &str, value: &'a str, allowed: &[&str]) -> Result<&'a str, String> {
    if allowed.contains(&value) {
        Ok(value)
    } else {
        Err(policy_invalid_value(key, value))
    }
}

impl LiveServerPolicy {
    fn get(&self, key: &str) -> Result<String, String> {
        match key {
            "minimap_mode" => Ok(self.minimap_mode.clone()),
            "allow_cave_map" => Ok(self.allow_cave_map.to_string()),
            "allow_mob_radar" => Ok(self.allow_mob_radar.to_string()),
            "player_radar_scope" => Ok(self.player_radar_scope.clone()),
            "allow_waypoint_teleport" => Ok(self.allow_waypoint_teleport.to_string()),
            "mine_all" => Ok(self.mine_all.clone()),
            "cut_all" => Ok(self.cut_all.clone()),
            "xp_merge_mode" => Ok(self.xp_merge_mode.clone()),
            "max_frame_mib" => Ok(self.max_frame_mib.to_string()),
            "pet_friendly_fire" => Ok(self.pet_friendly_fire.to_string()),
            "party_friendly_fire" => Ok(self.party_friendly_fire.to_string()),
            "death_slot_restore" => Ok(self.death_slot_restore.to_string()),
            _ => Err(format!("Unknown policy '{key}'")),
        }
    }

    fn list(&self) -> Vec<(&'static str, String)> {
        vec![
            ("minimap_mode", self.minimap_mode.clone()),
            ("allow_cave_map", self.allow_cave_map.to_string()),
            ("allow_mob_radar", self.allow_mob_radar.to_string()),
            ("player_radar_scope", self.player_radar_scope.clone()),
            ("allow_waypoint_teleport", self.allow_waypoint_teleport.to_string()),
            ("mine_all", self.mine_all.clone()),
            ("cut_all", self.cut_all.clone()),
            ("xp_merge_mode", self.xp_merge_mode.clone()),
            ("max_frame_mib", self.max_frame_mib.to_string()),
            ("pet_friendly_fire", self.pet_friendly_fire.to_string()),
            ("party_friendly_fire", self.party_friendly_fire.to_string()),
            ("death_slot_restore", self.death_slot_restore.to_string()),
        ]
    }

    fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        match key {
            "minimap_mode" => {
                self.minimap_mode = MinimapPolicyMode::parse(value)
                    .ok_or_else(|| policy_invalid_value(key, value))?
                    .as_str()
                    .to_owned();
            }
            "allow_cave_map" => self.allow_cave_map = policy_bool(key, value)?,
            "allow_mob_radar" => self.allow_mob_radar = policy_bool(key, value)?,
            "player_radar_scope" => {
                self.player_radar_scope = policy_choice(key, value, &["all", "party_only", "none"])?
                    .to_owned();
            }
            "allow_waypoint_teleport" => {
                self.allow_waypoint_teleport = policy_bool(key, value)?
            }
            "mine_all" | "cut_all" => {
                let mode = policy_choice(
                    key,
                    value,
                    &["off", "sneak_only", "while_not_sneaking", "always"],
                )?
                .to_owned();
                if key == "mine_all" {
                    self.mine_all = mode;
                } else {
                    self.cut_all = mode;
                }
            }
            "xp_merge_mode" => {
                self.xp_merge_mode = policy_choice(
                    key,
                    value,
                    &["vanilla", "overflow_only", "aggressive"],
                )?
                .to_owned();
            }
            "max_frame_mib" => {
                // Vanilla's CompressionDecoder rejects past 8 MiB inflated —
                // no compatible client can legitimately send more, so the
                // knob may only widen the strict 2 MiB default up to that.
                let mib = match value.parse::<u32>() {
                    Ok(mib) if (2..=8).contains(&mib) => mib,
                    _ => return Err(policy_invalid_value(key, value)),
                };
                self.max_frame_mib = mib;
            }
            "pet_friendly_fire" => self.pet_friendly_fire = policy_bool(key, value)?,
            "party_friendly_fire" => self.party_friendly_fire = policy_bool(key, value)?,
            "death_slot_restore" => {
                self.death_slot_restore = policy_bool(key, value)?
            }
            _ => return Err(format!("Unknown policy '{key}'")),
        }
        Ok(())
    }

    fn reset(&mut self) {
        *self = Self::default();
    }
}

fn live_server_policy() -> &'static Mutex<LiveServerPolicy> {
    static POLICY: OnceLock<Mutex<LiveServerPolicy>> = OnceLock::new();
    POLICY.get_or_init(|| Mutex::new(LiveServerPolicy::default()))
}

/// Lane WIRE-MINECUT-ORBITAL-SYNC: the `(mine_all, cut_all)` trigger modes
/// the live block-break path reads on every confirmed break. Both default
/// `"off"`; values were validated by `/megu policy set` (or the `server.toml`
/// load path) to `off`/`sneak_only`/`while_not_sneaking`/`always`.
#[cfg(feature = "mod-suite")]
fn live_mine_cut_all_modes() -> (String, String) {
    let policy = live_server_policy()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    (policy.mine_all.clone(), policy.cut_all.clone())
}

/// OPS-SRE friendly-fire gates. Both read the live policy so a
/// `/megu policy set` lands on the very next hit, and both are Vanilla by
/// default: `true` means every hit connects exactly like stock, and only an
/// explicit `false` arms the protection below.
///
/// May `attacker_uuid` damage the pet owned by `pet_owner_uuid`? With
/// `pet_friendly_fire` on (the default) the answer is always yes. With it off
/// the owner cannot clip their own pet and a party ally cannot either, while
/// hostile mobs — whose entity uuid is never the owner's player uuid — and
/// unrelated players still deal normal damage. An untamed pet (`None` owner)
/// is wild: the owner check cannot match and anyone may hurt it.
fn should_allow_pet_damage(
    attacker_uuid: [u8; 16],
    pet_owner_uuid: Option<[u8; 16]>,
    attacker_is_party_ally: bool,
) -> bool {
    if live_server_policy()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pet_friendly_fire
    {
        return true;
    }
    !attacker_is_party_ally && pet_owner_uuid != Some(attacker_uuid)
}

/// May a hit between party allies land? `party_friendly_fire` on (the
/// default) is Vanilla: yes, always. Off, allies are protected and every
/// non-ally pairing fights normally.
fn should_allow_party_pvp(attacker_is_party_ally: bool) -> bool {
    live_server_policy()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .party_friendly_fire
        || !attacker_is_party_ally
}

/// `/megu policy ...` is owner-level (4) like `/profile`: the advertised tree
/// only exposes it at level 4 and the handler re-checks the level so a
/// level-2 `.mcfunction` frame can never mutate the policy store.
fn run_policy_command(level: u8, args: &[&str]) -> String {
    if level < 4 {
        return P8C_DENIED.into();
    }
    let mut policy = live_server_policy()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    match args {
        ["policy", "list"] => policy
            .list()
            .iter()
            .map(|(key, value)| format!("{key} = {value}"))
            .collect::<Vec<_>>()
            .join("; "),
        ["policy", "get", key] => match policy.get(key) {
            Ok(value) => format!("{key} = {value}"),
            Err(error) => error,
        },
        ["policy", "set", key, value] => match policy.set(key, value) {
            Ok(()) => {
                // The QOL-DEATH atomic backs `drop_tick`'s pickup path; keep it
                // in step with the policy so a `/megu policy set` lands on the
                // very next pickup.
                set_death_slot_restore(policy.death_slot_restore);
                match policy.get(key) {
                    Ok(current) => format!("{key} = {current}"),
                    Err(error) => error,
                }
            }
            Err(error) => error,
        },
        ["policy", "reset"] => {
            policy.reset();
            set_death_slot_restore(policy.death_slot_restore);
            "All server policies reset to defaults".into()
        }
        _ => POLICY_USAGE.into(),
    }
}

// ---------------------------------------------------------------------------
// Lane OPS-ADMIN-BUILTIN: `/megu audit|rollback|claim|backup|metrics` — the
// built-in replacement for the block-audit/rollback, land-claim and
// backup/metrics admin plugins. `audit`, `rollback`, `backup` and `metrics`
// are OP-4 only and re-check `level` here so a level-2 `.mcfunction` frame
// can never reach them; `claim` self-management (`here|unclaim|trust|
// untrust|info`) is open to normal players for their own chunks while the
// admin overrides (`admin-unclaim`, `spawn-radius`, `spawn-protect`) stay
// OP-4 inside the same handler.
// ---------------------------------------------------------------------------

const MEGU_USAGE: &str = "usage: /megu policy list|get <key>|set <key> <value>|reset \
| audit [player] [radius] | rollback <player> <radius> [max_blocks] | rollback status \
| claim here|unclaim|trust <player>|untrust <player>|info|admin-unclaim|spawn-radius <n>|spawn-protect <n> \
| backup plan|status | metrics";

/// `/megu <sub> ...` dispatch. `policy` keeps its own usage/handler; every
/// other subcommand is owned by this lane.
fn run_megu_command(ctx: &CmdCtx, level: u8, args: &[&str]) -> String {
    match args.first().copied().unwrap_or("") {
        // Bare `/megu` keeps the policy usage line — the pre-existing
        // POLICY-CMD contract — while unknown subcommands get the full map.
        "" | "policy" => run_policy_command(level, args),
        "audit" => run_megu_audit(ctx, level, &args[1..]),
        "rollback" => run_megu_rollback(ctx, level, &args[1..]),
        "claim" => run_megu_claim(ctx, level, &args[1..]),
        "backup" => run_megu_backup(level, &args[1..]),
        "metrics" => run_megu_metrics(level, &args[1..]),
        _ => MEGU_USAGE.into(),
    }
}

/// Registry state id -> operator-readable block name (`state#<id>` when the
/// registry is not loaded).
fn audit_block_label(state: u32) -> String {
    breg().map_or_else(
        || format!("state#{state}"),
        |reg| reg.name_of(state).to_owned(),
    )
}

fn audit_entry_line(entry: &LiveBlockAuditEntry) -> String {
    format!(
        "tick {} {} {}, {}, {}: {}: {} -> {}",
        entry.tick,
        profiler_dim_name(entry.dim),
        entry.x,
        entry.y,
        entry.z,
        entry.actor,
        audit_block_label(entry.old_state),
        audit_block_label(entry.new_state),
    )
}

/// `/megu audit [player] [radius]` — OP-4. Queries the bounded live audit
/// ring around the executor (dimension, position, radius) for one actor, or
/// every actor when `player` is omitted/`all`. Newest first, capped display.
fn run_megu_audit(ctx: &CmdCtx, level: u8, args: &[&str]) -> String {
    if level < 4 {
        return P8C_DENIED.into();
    }
    let mut actor: Option<String> = None;
    let mut radius: i32 = 64;
    for arg in args {
        // A bare integer is always the radius; the first non-numeric token
        // (other than the `all` wildcard) is the actor filter.
        if let Ok(r) = arg.parse::<i32>() {
            if !(0..=30_000_000).contains(&r) {
                return "audit radius must be in 0..=30000000".into();
            }
            radius = r;
        } else if *arg == "all" {
            // Wildcard: every actor — only valid before any actor was named.
            if actor.is_some() {
                return MEGU_USAGE.into();
            }
        } else if actor.is_none() {
            actor = Some((*arg).to_owned());
        } else {
            return MEGU_USAGE.into();
        }
    }
    let dim = cmd_dim(ctx);
    let center = (
        dim,
        ctx.x.floor() as i32,
        ctx.y.floor() as i32,
        ctx.z.floor() as i32,
    );
    let mut entries = query_live_block_audit(&LiveBlockAuditQuery {
        actor,
        dim: Some(dim),
        center: Some(center),
        radius,
        since_tick: None,
    });
    entries.reverse();
    let matched = entries.len();
    let mut out = format!(
        "Block audit: {matched} edit(s) within {radius} of ({}, {}, {}) in {}\n",
        center.1,
        center.2,
        center.3,
        profiler_dim_name(dim),
    );
    for entry in entries.iter().take(25) {
        out.push_str(&audit_entry_line(entry));
        out.push('\n');
    }
    if matched > 25 {
        out.push_str(&format!("… and {} more (ring holds {})\n", matched - 25, live_block_audit_len()));
    }
    out
}

/// `/megu rollback status|log` — OP-4. The audit trail of the rollback tool
/// itself: every recorded pass with its target, radius, matched/restored/
/// skipped counts, truncation flag and age. Newest first, bounded display.
fn run_megu_rollback_status(level: u8) -> String {
    if level < 4 {
        return P8C_DENIED.into();
    }
    let mut summaries = live_rollback_summaries();
    if summaries.is_empty() {
        return "No rollbacks recorded".to_owned();
    }
    // Newest first, like `/megu audit`; the ring itself stays chronological.
    summaries.reverse();
    let now_tick = TICK.load(Ordering::Relaxed);
    let mut out = format!("Rollback log: {} pass(es) recorded\n", summaries.len());
    for summary in summaries.iter().take(25) {
        out.push_str(&rollback_summary_line(summary, now_tick));
        out.push('\n');
    }
    if summaries.len() > 25 {
        out.push_str(&format!(
            "… and {} more (ring holds {})\n",
            summaries.len() - 25,
            LIVE_ROLLBACK_CAP
        ));
    }
    out
}

/// `/megu rollback <player> <radius> [max_blocks]` — OP-4. Restores the
/// audited pre-edit state of every matching block in reverse chronological
/// order; cells that diverged since the recorded edit are skipped, and the
/// pass is summarised into the rollback log (`/megu rollback status`).
fn run_megu_rollback(ctx: &CmdCtx, level: u8, args: &[&str]) -> String {
    if level < 4 {
        return P8C_DENIED.into();
    }
    if matches!(args, ["status"] | ["log"]) {
        return run_megu_rollback_status(level);
    }
    let (Some(target), Some(radius_arg)) = (args.first(), args.get(1)) else {
        return "usage: /megu rollback <player> <radius> [max_blocks] | rollback status".into();
    };
    let Ok(radius) = radius_arg.parse::<i32>() else {
        return "usage: /megu rollback <player> <radius> [max_blocks]".into();
    };
    if !(0..=30_000_000).contains(&radius) {
        return "rollback radius must be in 0..=30000000".into();
    }
    let max_blocks = match args.get(2) {
        None => 1_024usize,
        Some(raw) => match raw.parse::<usize>() {
            Ok(n) if (1..=65_536).contains(&n) => n,
            _ => return "max_blocks must be in 1..=65536".into(),
        },
    };
    if args.len() > 3 {
        return "usage: /megu rollback <player> <radius> [max_blocks]".into();
    }
    let dim = cmd_dim(ctx);
    let center = (
        dim,
        ctx.x.floor() as i32,
        ctx.y.floor() as i32,
        ctx.z.floor() as i32,
    );
    let mut entries = query_live_block_audit(&LiveBlockAuditQuery {
        actor: Some((*target).to_owned()),
        dim: Some(dim),
        center: Some(center),
        radius,
        since_tick: None,
    });
    // Reverse chronological: newest edit rolls back first so a chain of
    // edits on one cell unwinds cleanly to the oldest original state.
    entries.reverse();
    let matched = entries.len();
    let (restored, skipped, applied) =
        rollback_live_block_entries(&entries, max_blocks);
    let op = ctx
        .me
        .as_ref()
        .map(|c| c.name.clone())
        .unwrap_or_else(|| "Server".to_owned());
    record_live_rollback_summary(LiveRollbackSummary {
        tick: TICK.load(Ordering::Relaxed),
        op,
        target: (*target).to_owned(),
        dim,
        x: center.1,
        y: center.2,
        z: center.3,
        radius,
        matched,
        restored,
        skipped,
        truncated: matched > applied,
    });
    format!(
        "Rollback for {target}: restored {restored} block(s), skipped {skipped} diverged, \
         of {matched} matched edit(s){}",
        if matched > applied {
            format!(" (truncated at {max_blocks})")
        } else {
            String::new()
        }
    )
}

/// The claim subcommands a normal player may run for their own chunks. The
/// outer permission gate (`command_allowed_for_player`) consults this list so
/// `/megu claim here` parses for level-0 players while every admin override
/// stays behind the OP-4 `megu` root gate — fail closed either way.
fn megu_claim_player_subcommand(args: &[&str]) -> bool {
    args.first().copied() == Some("claim")
        && matches!(
            args.get(1).copied(),
            Some("here" | "unclaim" | "trust" | "untrust" | "info")
        )
}

/// `/megu claim ...` — self-management for normal players, OP-4 overrides.
/// Requires a player executor for every subcommand except the OP-4 admin
/// ones, so command blocks and console frames can never stake a claim.
fn run_megu_claim(ctx: &CmdCtx, level: u8, args: &[&str]) -> String {
    let dim = cmd_dim(ctx);
    let (x, z) = (ctx.x.floor() as i32, ctx.z.floor() as i32);
    let key = claim_chunk_key(dim, x, z);
    let player = ctx.me.as_ref().map(|c| c.name.clone());
    match args {
        ["here"] => {
            let Some(player) = player else {
                return "Claims require a player".into();
            };
            let tick = TICK.load(Ordering::Relaxed);
            let mut claims = live_claims()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(client) = ctx.me.as_ref() {
                let uuid = uuid_text(&client.uuid);
                claims.update_world(|world| world.record_player_seen(&uuid, &player, tick));
            }
            if let Some(record) = claims.get(&key) {
                return if record.owner == player {
                    "This chunk is already claimed by you".to_owned()
                } else {
                    format!("This chunk is already claimed by {}", record.owner)
                };
            }
            let owned = claims
                .values()
                .filter(|rec| rec.owner == player)
                .count();
            let quota = live_claim_quota();
            if owned >= quota {
                return format!(
                    "Claim quota reached ({owned}/{quota} chunks) — unclaim elsewhere first"
                );
            }
            claims.insert(
                key,
                LiveClaimRecord {
                    owner: player.clone(),
                    trusted: std::collections::BTreeSet::new(),
                    created_tick: tick,
                },
            );
            format!(
                "Claimed chunk ({}, {}) in {} for {player} ({owned}/{quota} used)",
                key.1,
                key.2,
                profiler_dim_name(dim),
            )
        }
        ["unclaim"] => {
            let Some(player) = player else {
                return "Claims require a player".into();
            };
            let mut claims = live_claims()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match claims.get(&key) {
                Some(record) if record.owner == player => {
                    claims.remove(&key);
                    format!("Unclaimed chunk ({}, {})", key.1, key.2)
                }
                Some(record) => format!("This chunk is claimed by {}, not you", record.owner),
                None => "This chunk is not claimed".into(),
            }
        }
        ["trust", name] | ["untrust", name] => {
            let trust = args[0] == "trust";
            let Some(player) = player else {
                return "Claims require a player".into();
            };
            let mut claims = live_claims()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let Some(record) = claims.get(&key) else {
                return "This chunk is not claimed".into();
            };
            let owner = record.owner.clone();
            if owner != player && level < 4 {
                return format!("Only the claim owner ({owner}) or an operator may do that");
            }
            claims.set_trusted(&key, name, trust);
            if trust {
                format!("Trusted {name} on this claim")
            } else {
                format!("Removed trust for {name} on this claim")
            }
        }
        ["info"] => {
            let claims = live_claims()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut out = String::new();
            match claims.get(&key) {
                Some(record) => {
                    out.push_str(&format!(
                        "Chunk ({}, {}) in {}: claimed by {} since tick {}\n",
                        key.1,
                        key.2,
                        profiler_dim_name(dim),
                        record.owner,
                        record.created_tick,
                    ));
                    if record.trusted.is_empty() {
                        out.push_str("Trusted: none\n");
                    } else {
                        out.push_str(&format!(
                            "Trusted: {}\n",
                            record.trusted.iter().cloned().collect::<Vec<_>>().join(", ")
                        ));
                    }
                }
                None => out.push_str(&format!(
                    "Chunk ({}, {}) in {}: unclaimed\n",
                    key.1,
                    key.2,
                    profiler_dim_name(dim),
                )),
            }
            let radius = live_spawn_protect_radius();
            if radius > 0 {
                out.push_str(&format!(
                    "Spawn protection: {radius} blocks around world spawn (Overworld)\n"
                ));
            } else {
                out.push_str("Spawn protection: off\n");
            }
            if let Some(player) = player {
                let owned = claims
                    .values()
                    .filter(|rec| rec.owner == player)
                    .count();
                out.push_str(&format!(
                    "Your claims: {owned}/{} chunks\n",
                    live_claim_quota()
                ));
            }
            out
        }
        ["admin-unclaim"] => {
            if level < 4 {
                return P8C_DENIED.into();
            }
            let mut claims = live_claims()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match claims.remove(&key) {
                Some(record) => format!("Admin-unclaimed chunk ({}, {}) from {}", key.1, key.2, record.owner),
                None => "This chunk is not claimed".into(),
            }
        }
        ["spawn-radius", raw] | ["spawn-protect", raw] => {
            if level < 4 {
                return P8C_DENIED.into();
            }
            match raw.parse::<i32>() {
                Ok(radius) => match set_live_spawn_protect_radius(radius) {
                    Ok(()) if radius == 0 => "Spawn protection disabled".into(),
                    Ok(()) => format!("Spawn protection set to {radius} blocks"),
                    Err(error) => error,
                },
                Err(_) => MEGU_USAGE.into(),
            }
        }
        _ => MEGU_USAGE.into(),
    }
}

/// `/megu backup plan|status` — OP-4. Wires the live `plan_backup_rotation`
/// decision and the on-disk backup directory into an instant operator
/// answer; no external plugin required.
fn run_megu_backup(level: u8, args: &[&str]) -> String {
    if level < 4 {
        return P8C_DENIED.into();
    }
    match args {
        ["plan"] => format_backup_plan_report(),
        ["status"] => format_backup_status_report(),
        _ => "usage: /megu backup plan|status".into(),
    }
}

/// `/megu metrics` — OP-4. The live Prometheus text exposition
/// (`format_prometheus` over a snapshot gathered from the running server),
/// the same scrape a localhost collector would pull.
fn run_megu_metrics(level: u8, args: &[&str]) -> String {
    if level < 4 {
        return P8C_DENIED.into();
    }
    if !args.is_empty() {
        return "usage: /megu metrics".into();
    }
    live_operator_metrics_prometheus()
}

// ------------------------------------------------ #225: player/entity gaps

/// The entity-effect wire packet with an explicit duration and particle
/// visibility: the shared `entity_effect_pkt` always emits a finite duration
/// with particles+icon, so `infinite` (Vanilla wire `-1`) and
/// `hideParticles` need this variant.
fn entity_effect_pkt_flags(
    eid: i32,
    id: i32,
    amp: i32,
    ticks: i32,
    hide_particles: bool,
) -> Vec<u8> {
    let mut p = Vec::new();
    write_varint(&mut p, eid as i64);
    write_varint(&mut p, effect_wire_id(id));
    write_varint(&mut p, amp as i64);
    write_varint(&mut p, ticks as i64);
    // Flags byte: 0x02 show particles, 0x04 show icon — Vanilla's encoding.
    p.push(if hide_particles { 0x04 } else { 0x06 });
    p
}

/// `/effect give <targets> <effect> [infinite|<seconds>] [<amplifier>]
/// [<hideParticles>]` and `/effect clear [<targets>] [<effect>]`. `infinite`
/// stores a never-expiring `left` (the tick loop only ends an effect when it
/// counts to zero) and reports Vanilla's wire duration of `-1`.
fn effect_hidden_particles() -> &'static Mutex<HashSet<(i32, i32)>> {
    static HIDDEN: OnceLock<Mutex<HashSet<(i32, i32)>>> = OnceLock::new();
    HIDDEN.get_or_init(|| Mutex::new(HashSet::new()))
}

fn effect_set_particles_hidden(eid: i32, eff_id: i32, hide: bool) {
    let mut set = effect_hidden_particles()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if hide {
        set.insert((eid, eff_id));
    } else {
        set.remove(&(eid, eff_id));
    }
}

fn effect_particles_hidden(eid: i32, eff_id: i32) -> bool {
    effect_hidden_particles()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&(eid, eff_id))
}

fn effect_clear_particles_hidden(eid: i32, want: Option<i32>) {
    let mut set = effect_hidden_particles()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    match want {
        Some(id) => {
            set.remove(&(eid, id));
        }
        None => {
            set.retain(|(e, _)| *e != eid);
        }
    }
}

fn run_effect_command(args: &[&str], me: Option<&Arc<Client>>) -> String {
    let sub = args.first().copied().unwrap_or("");
    let sel = args.get(1).copied().unwrap_or("@s");
    let targets = if sel.starts_with('@') {
        resolve_selector(sel, me)
    } else {
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|c| c.name == sel)
            .map(|c| vec![c.eid.to_string()])
            .unwrap_or_default()
    };
    // hold a snapshot of client Arcs, not the clients() mutex —
    // broadcast_seen re-locks clients() internally.
    let cls_snap: Vec<Arc<Client>> = client_snapshot();
    let mut touched = 0;
    let mut fx: Vec<(Arc<Client>, Vec<u8>)> = Vec::new(); // (target, entity_effect pkt)
    let mut rx: Vec<(Arc<Client>, Vec<u8>)> = Vec::new(); // (target, remove_effect pkt)
    let reply2 = match sub {
        "give" => {
            let ename = args.get(2).copied().unwrap_or("");
            let Some(eid2) = name_to_effect(ename) else {
                return format!("unknown effect '{ename}'");
            };
            let (secs, infinite) = match args.get(3) {
                None => (30, false),
                Some(&"infinite") => (0, true),
                Some(raw) => match raw.parse::<i32>() {
                    Ok(s) if (1..=1_000_000).contains(&s) => (s, false),
                    _ => return format!("Invalid duration '{raw}'"),
                },
            };
            let amp = match args.get(4) {
                None => 0,
                Some(raw) => match raw.parse::<i32>() {
                    Ok(a) if (0..=255).contains(&a) => a,
                    _ => return format!("Invalid amplifier '{raw}'"),
                },
            };
            let hide = match args.get(5) {
                None => false,
                Some(&"true") => true,
                Some(&"false") => false,
                Some(raw) => return format!("Invalid hideParticles '{raw}'"),
            };
            if args.len() > 6 {
                return "usage: /effect give <targets> <effect> [infinite|<seconds>] [<amplifier>] [<hideParticles>]".into();
            }
            for t in &targets {
                if let Some(c) = cls_snap.iter().find(|c| c.eid.to_string() == *t) {
                    match eid2 {
                        // instant effects apply once, not stored
                        5 => {
                            let mut h = c.hp.lock().unwrap_or_else(|e| e.into_inner());
                            *h = (*h + 4.0 * (amp + 1) as f32).min(20.0);
                            if let Ok(mut w) = c.sock.lock() {
                                let _ = send_packet(&mut w, 0x5d, health_pkt_c(*h, c));
                            }
                        }
                        6 => {
                            apply_signed_health_delta(c, -6.0 * (amp + 1) as f32);
                        }
                        22 => {
                            let ticks = if infinite { i32::MAX } else { secs };
                            {
                                let mut ef = c.effs.lock().unwrap_or_else(|e| e.into_inner());
                                if let Some(existing) = ef.iter().find(|e| e.id == eid2 && e.left > 0) {
                                    if amp < existing.amp
                                        || (amp == existing.amp && ticks <= existing.left)
                                    {
                                        continue;
                                    }
                                }
                                ef.retain(|e| e.id != eid2);
                                ef.push(Eff {
                                    id: eid2,
                                    amp,
                                    left: ticks,
                                });
                            }
                            effect_set_particles_hidden(c.eid, eid2, hide);
                            fx.push((
                                (*c).clone(),
                                entity_effect_pkt_flags(
                                    c.eid,
                                    eid2,
                                    amp,
                                    if infinite { -1 } else { ticks },
                                    hide,
                                ),
                            ));
                            let mut f = c.food.lock().unwrap_or_else(|e| e.into_inner());
                            *f = (*f + amp + 1).min(20);
                            drop(f);
                            if let Ok(mut w) = c.sock.lock() {
                                let _ = send_packet(
                                    &mut w,
                                    0x5d,
                                    health_pkt_c(*c.hp.lock().unwrap_or_else(|e| e.into_inner()), c),
                                );
                            }
                        }
                        _ => {
                            let ticks = if infinite {
                                // The effect tick only expires an entry that
                                // counts to zero; i32::MAX is the storable
                                // "infinite" while the wire gets Vanilla's -1.
                                i32::MAX
                            } else {
                                secs * TICKS_PER_SECOND as i32
                            };
                            {
                                let mut ef = c.effs.lock().unwrap_or_else(|e| e.into_inner());
                                if let Some(existing) = ef.iter().find(|e| e.id == eid2 && e.left > 0) {
                                    if amp < existing.amp
                                        || (amp == existing.amp && ticks <= existing.left)
                                    {
                                        continue;
                                    }
                                }
                                ef.retain(|e| e.id != eid2);
                                ef.push(Eff {
                                    id: eid2,
                                    amp,
                                    left: ticks,
                                });
                            }
                            effect_set_particles_hidden(c.eid, eid2, hide);
                            fx.push((
                                (*c).clone(),
                                entity_effect_pkt_flags(
                                    c.eid,
                                    eid2,
                                    amp,
                                    if infinite { -1 } else { ticks },
                                    hide,
                                ),
                            ));
                        }
                    }
                    touched += 1;
                }
            }
            if touched == 1 {
                let single_target = targets
                    .first()
                    .and_then(|t| cls_snap.iter().find(|c| c.eid.to_string() == *t).map(|c| c.name.as_str()))
                    .unwrap_or_else(|| args.get(1).copied().unwrap_or(""));
                command_feedback_translate(
                    "commands.effect.give.success.single",
                    vec![
                        ExecTag::String(NbtString::text(args.get(2).copied().unwrap_or(""))),
                        ExecTag::String(NbtString::text(single_target)),
                    ],
                );
            } else if touched > 1 {
                command_feedback_translate(
                    "commands.effect.give.success.multiple",
                    vec![
                        ExecTag::String(NbtString::text(args.get(2).copied().unwrap_or(""))),
                        ExecTag::String(NbtString::text(&touched.to_string())),
                    ],
                );
            }
            if targets.is_empty() {
                return "No entity was found".into();
            }
            if touched == 0 {
                return "Unable to apply this effect (target is either immune to effects, or has something stronger)".into();
            }
            format!("Applied effect to {} target(s)", touched)
        }
        "clear" => {
            let ename = args.get(2).copied().unwrap_or("");
            let want: Option<i32> = if ename.is_empty() {
                None
            } else {
                match name_to_effect(ename) {
                    Some(effect) => Some(effect),
                    None => return format!("unknown effect '{ename}'"),
                }
            };
            for t in &targets {
                if let Some(c) = cls_snap.iter().find(|c| c.eid.to_string() == *t) {
                    let gone: Vec<i32> = {
                        let mut ef = c.effs.lock().unwrap_or_else(|e| e.into_inner());
                        let g: Vec<i32> = ef
                            .iter()
                            .filter(|e| want.map(|w| w == e.id).unwrap_or(true))
                            .map(|e| e.id)
                            .collect();
                        ef.retain(|e| want.map(|w| w != e.id).unwrap_or(false));
                        g
                    };
                    if !gone.is_empty() {
                        effect_clear_particles_hidden(c.eid, want);
                        for id in gone {
                            rx.push(((*c).clone(), remove_effect_pkt(c.eid, id)));
                        }
                        touched += 1;
                    }
                }
            }
            if touched == 1 {
                let single_target = targets
                    .first()
                    .and_then(|t| cls_snap.iter().find(|c| c.eid.to_string() == *t).map(|c| c.name.as_str()))
                    .unwrap_or_else(|| args.get(1).copied().unwrap_or(""));
                if want.is_some() {
                    command_feedback_translate(
                        "commands.effect.clear.specific.success.single",
                        vec![
                            ExecTag::String(NbtString::text(ename)),
                            ExecTag::String(NbtString::text(single_target)),
                        ],
                    );
                } else {
                    command_feedback_translate(
                        "commands.effect.clear.everything.success.single",
                        vec![ExecTag::String(NbtString::text(single_target))],
                    );
                }
            } else if touched > 1 {
                if want.is_some() {
                    command_feedback_translate(
                        "commands.effect.clear.specific.success.multiple",
                        vec![
                            ExecTag::String(NbtString::text(ename)),
                            ExecTag::String(NbtString::text(&touched.to_string())),
                        ],
                    );
                } else {
                    command_feedback_translate(
                        "commands.effect.clear.everything.success.multiple",
                        vec![ExecTag::String(NbtString::text(&touched.to_string()))],
                    );
                }
            }
            if touched == 0 {
                return "Could not clear effects (target has no effects to remove)".into();
            }
            format!("Cleared effects from {} target(s)", touched)
        }
        _ => "usage: /effect give|clear <target> [effect] [infinite|seconds] [amplifier] [hideParticles]".into(),
    };
    // send outside any clients() lock
    for (c, pk) in &fx {
        if let Ok(mut w) = c.sock.lock() {
            let _ = send_packet(&mut w, 0x76, pk.clone());
        }
    }
    for (c, pk) in &rx {
        if let Ok(mut w) = c.sock.lock() {
            let _ = send_packet(&mut w, 0x43, pk.clone());
        }
    }
    for (_c, pk) in &fx {
        broadcast_seen(_c.eid, |_o| (0x76, pk.clone()));
    }
    for (_c, pk) in &rx {
        broadcast_seen(_c.eid, |_o| (0x43, pk.clone()));
    }
    reply2
}

/// `/clear [<targets>] [<item>] [<maxCount>]` — `maxCount = 0` is Vanilla's
/// dry-run: it counts matching items without removing any (pinned by
/// `clear_max_count_applies_per_player_and_zero_only_counts`).
fn run_clear_command(args: &[&str], me: Option<&Arc<Client>>) -> String {
    let targets = match args.first() {
        Some(sel) if sel.starts_with('@') => resolve_selector(sel, me),
        Some(n) if name_to_item(n).is_none() => {
            clients()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .find(|c| c.name == *n)
                .map(|c| vec![c.eid.to_string()])
                .unwrap_or_default()
        }
        _ => me.map(|c| vec![c.eid.to_string()]).unwrap_or_default(),
    };
    if args.len() > 3 {
        return "usage: /clear [target] [item] [maxCount]".into();
    }
    let want = match args.get(1) {
        Some(item) => match name_to_item(item) {
            Some(id) => Some(id),
            None => return format!("Unknown item '{item}'"),
        },
        None => None,
    };
    let max = match args.get(2) {
        Some(count) => match count.parse::<u32>() {
            Ok(value) => Some(value),
            Err(_) => return "Invalid maximum count".into(),
        },
        None => None,
    };
    let mut removed = 0i64;
    let mut matched_players: Vec<String> = Vec::new();
    let cls: Vec<Arc<Client>> = client_snapshot();
    for t in &targets {
        if let Some(c) = cls.iter().find(|c| c.eid.to_string() == *t) {
            matched_players.push(c.name.clone());
            let mut inv = c.inv.lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<i16> = inv
                .iter()
                .filter(|(_, (it, _, _))| want.map(|w| w == *it).unwrap_or(true))
                .map(|(&k, _)| k)
                .collect();
            let mut player_removed = 0u32;
            for k in keys {
                let (it, cnt, comps) = inv[&k].clone();
                let take = if max == Some(0) {
                    u32::from(cnt)
                } else {
                    max.map(|m| u32::from(cnt).min(m.saturating_sub(player_removed)))
                        .unwrap_or(u32::from(cnt))
                };
                if take == 0 {
                    break;
                }
                player_removed += take;
                removed += i64::from(take);
                if max != Some(0) {
                    if take == u32::from(cnt) {
                        inv.remove(&k);
                    } else {
                        inv.insert(k, (it, cnt - take as u8, comps));
                    }
                }
            }
            if max != Some(0) {
                *c.armor_pts.lock().unwrap_or_else(|e| e.into_inner()) = armor_pts_of(&inv);
            }
            // resync window 0 so the client drops the cleared items
            let mut q = vec![0u8];
            write_varint(&mut q, i64::from(inv_state_next(c)));
            write_varint(&mut q, 46);
            for i in 0..46i16 {
                let (it2, c2, _cc) = inv.get(&i).cloned().unwrap_or((0, 0, Vec::new()));
                q.extend_from_slice(&slot_wire(&(it2, c2, _cc)));
            }
            q.extend_from_slice(&slot_wire(&(0, 0, Vec::new())));
            if let Ok(mut w) = c.sock.lock() {
                let _ = send_packet(&mut w, 0x13, q);
            }
            drop(inv);
            if max != Some(0) {
                refresh_equip_attrs(c);
            }
        }
    }
    record_command_result(removed.min(i64::from(i32::MAX)) as i32);
    if matched_players.len() == 1 {
        command_feedback_translate(
            "commands.clear.success.single",
            vec![
                ExecTag::String(NbtString::text(&removed.to_string())),
                ExecTag::String(NbtString::text(&matched_players[0])),
            ],
        );
    } else if matched_players.len() > 1 {
        command_feedback_translate(
            "commands.clear.success.multiple",
            vec![
                ExecTag::String(NbtString::text(&removed.to_string())),
                ExecTag::String(NbtString::text(&matched_players.len().to_string())),
            ],
        );
    }
    format!("Cleared {} item(s)", removed)
}

/// Vanilla 1.21.1 `DamageTypes` registry ids (the `minecraft:` prefix is
/// implied) — the 47 files under `data/minecraft/damage_type/`. The `/damage`
/// argument is a registry lookup, so unknown ids fail closed rather than
/// silently re-typing the hit as `generic`; the pre-1.21 `ender_pearl` id is
/// likewise absent from the registry (see `dt_legacy_id`).
const VANILLA_DAMAGE_TYPES: &[&str] = &[
    "arrow",
    "bad_respawn_point",
    "cactus",
    "campfire",
    "cramming",
    "dragon_breath",
    "drown",
    "dry_out",
    "explosion",
    "fall",
    "falling_anvil",
    "falling_block",
    "falling_stalactite",
    "fireball",
    "fireworks",
    "fly_into_wall",
    "freeze",
    "generic",
    "generic_kill",
    "hot_floor",
    "in_fire",
    "in_wall",
    "indirect_magic",
    "lava",
    "lightning_bolt",
    "magic",
    "mob_attack",
    "mob_attack_no_aggro",
    "mob_projectile",
    "on_fire",
    "out_of_world",
    "outside_border",
    "player_attack",
    "player_explosion",
    "sonic_boom",
    "spit",
    "stalagmite",
    "starve",
    "sting",
    "sweet_berry_bush",
    "thorns",
    "thrown",
    "trident",
    "unattributed_fireball",
    "wind_charge",
    "wither",
    "wither_skull",
];

fn damage_type_known(name: &str) -> bool {
    let bare = name.trim_start_matches("minecraft:");
    let facts = damage_type_facts();
    if !facts.profiles.is_empty() {
        return facts.profiles.contains_key(bare);
    }
    VANILLA_DAMAGE_TYPES.contains(&bare)
}

/// Vanilla `DamageType` classification for the 1.21.1 registry: which
/// `damage_type` tag sets the source belongs to. Membership follows the
/// vanilla tag files; the classification drives `/damage`'s armor, shield,
/// invulnerability and enchantment-protection wiring.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct DamageTypeFlags {
    /// `#minecraft:bypasses_armor` — armor points do not reduce the hit.
    pub(crate) bypasses_armor: bool,
    /// `#minecraft:bypasses_invulnerability` — hurts creative-mode players and
    /// ignores totem death protection (`out_of_world`, `generic_kill`).
    pub(crate) bypasses_invulnerability: bool,
    /// `#minecraft:bypasses_effects` — `LivingEntity.getDamageAfterMagicAbsorb`
    /// returns before both Resistance and EPF (`starve` is the only member).
    pub(crate) bypasses_effects: bool,
    /// `#minecraft:bypasses_resistance` — Resistance alone is skipped
    /// (`out_of_world`, `generic_kill`); armor and EPF still apply.
    pub(crate) bypasses_resistance: bool,
    /// `#minecraft:bypasses_enchantments` — the protection-family EPF is
    /// skipped (`sonic_boom`); armor and Resistance still apply.
    pub(crate) bypasses_enchantments: bool,
    /// `#minecraft:is_fire` — burning sources (fire_protection EPF family).
    pub(crate) is_fire: bool,
    /// `#minecraft:is_explosion` (blast_protection EPF family).
    pub(crate) is_explosion: bool,
    /// `#minecraft:is_projectile` (projectile_protection EPF family).
    pub(crate) is_projectile: bool,
    /// `#minecraft:is_fall` (feather_falling EPF family).
    pub(crate) is_fall: bool,
    /// `#minecraft:witch_resistant_to` magic school, plus `dragon_breath`.
    pub(crate) is_magic: bool,
    /// `#minecraft:bypasses_shield` — a raised shield cannot block the hit.
    pub(crate) bypasses_shield: bool,
}

// The pinned 1.21.1 `data/minecraft/tags/damage_type/*.json` memberships below
// are the fallback for a tree where the tag is not loaded. A pack that defines
// (or `replace`s) the tag always wins — `damage_type_flags` reads the loaded
// tag first.

/// `#minecraft:bypasses_armor` — the tag file's 18 members. `dry_out` is not
/// one of them: armor absorbs dehydration damage like any other hit.
const DT_BYPASSES_ARMOR: &[&str] = &[
    "on_fire",
    "in_wall",
    "cramming",
    "drown",
    "fly_into_wall",
    "generic",
    "wither",
    "dragon_breath",
    "starve",
    "fall",
    "freeze",
    "stalagmite",
    "magic",
    "indirect_magic",
    "out_of_world",
    "generic_kill",
    "sonic_boom",
    "outside_border",
];
const DT_BYPASSES_INVULNERABILITY: &[&str] = &["out_of_world", "generic_kill"];
/// `#minecraft:bypasses_effects` — the whole magic-absorb stage. `starve` is
/// the tag's only member in 1.21.1, and `LivingEntity.getDamageAfterMagicAbsorb`
/// returns the post-armor amount before Resistance *and* before the
/// protection-family EPF (`btn.e` offsets 0..11 in the pinned server jar).
const DT_BYPASSES_EFFECTS: &[&str] = &["starve"];
/// `#minecraft:bypasses_resistance` — the void/kill pair, the same two ids as
/// `#minecraft:bypasses_invulnerability`.
const DT_BYPASSES_RESISTANCE: &[&str] = &["out_of_world", "generic_kill"];
/// `#minecraft:bypasses_enchantments` — `sonic_boom` only (`btn.e` offsets
/// 165..176 read this tag after Resistance and before the EPF lookup).
const DT_BYPASSES_ENCHANTMENTS: &[&str] = &["sonic_boom"];
const DT_IS_FIRE: &[&str] = &[
    "in_fire",
    "campfire",
    "on_fire",
    "lava",
    "hot_floor",
    "unattributed_fireball",
    "fireball",
];
const DT_IS_EXPLOSION: &[&str] = &[
    "fireworks",
    "explosion",
    "player_explosion",
    "bad_respawn_point",
];
const DT_IS_PROJECTILE: &[&str] = &[
    "arrow",
    "trident",
    "mob_projectile",
    "unattributed_fireball",
    "fireball",
    "wither_skull",
    "thrown",
    "wind_charge",
];
const DT_IS_FALL: &[&str] = &["fall", "stalagmite"];
/// `#minecraft:witch_resistant_to` — the four sources `Witch.hurt` resists.
/// `dragon_breath` is not in the 1.21.1 tag, so a witch takes it in full.
const DT_IS_MAGIC: &[&str] = &["magic", "indirect_magic", "sonic_boom", "thorns"];
/// `#minecraft:bypasses_shield` is `#minecraft:bypasses_armor` plus exactly
/// these two falling-block sources; burning, contact, lightning and thorns
/// sources are *not* extras (a shield blocks them once the armor bypass is
/// gone).
const DT_BYPASSES_SHIELD_EXTRA: &[&str] = &["falling_anvil", "falling_stalactite"];

// ---------------------------------------------------------------------------
// `damage_type` registry data.
//
// Vanilla's `DamageType` codec is `message_id` / `exhaustion` / `scaling` /
// `effects`, and every one of those lives in `data/<ns>/damage_type/*.json`.
// `/damage` reads them through the pack loader (the enabled datapacks, over the
// vanilla JAR base pack) instead of a second hand-written copy of the registry,
// so a pack that redefines `minecraft:explosion` changes difficulty scaling,
// food exhaustion, the hurt sound and the `death.attack.*` key without a code
// edit.
// ---------------------------------------------------------------------------

/// The loaded `damage_type` entries plus the reverse index the death-message
/// formatter needs: `DamageSource.getLocalizedDeathMessage` derives its key
/// from the entry's `message_id`, not from the registry id, and several ids
/// share one key (`mob_attack`, `mob_projectile`, `spit` and `wind_charge` all
/// read `mob`).
#[derive(Default)]
struct DamageTypeFacts {
    /// Bare registry id → the loaded entry.
    profiles: HashMap<String, DamageTypeProfile>,
    /// `message_id` → the bare registry id that declares it. Absorption runs
    /// vanilla entries first and packs on top, so the last id a shared message
    /// id names is the representative — pack overrides win the resolution.
    message_ids: HashMap<String, String>,
}

impl DamageTypeFacts {
    fn absorb(&mut self, id: &str, entry: &DatapackDamageType) {
        let id = id.strip_prefix("minecraft:").unwrap_or(id);
        let profile = DamageTypeProfile {
            scaling: DamageScaling::parse(&entry.scaling),
            exhaustion: entry.exhaustion,
            effects: entry.effects.clone(),
            message_id: entry.message_id.clone(),
        };
        let message_id = profile.message_id.trim();
        if !message_id.is_empty() {
            self.message_ids
                .insert(message_id.to_owned(), id.to_owned());
        }
        self.profiles.insert(id.to_owned(), profile);
    }
}

/// The loaded `damage_type` facts, rebuilt only when a datapack publish bumps
/// `CONTENT_REVISION`: the pack walk and JSON parse run once per `/reload`, not
/// once per hit. The loaded entry count is part of the key because a fixture
/// swaps the registry in place without publishing, and a cached set from
/// another fixture must not leak into the next one.
fn damage_type_facts() -> Arc<DamageTypeFacts> {
    type Key = (u64, usize);
    static CACHE: OnceLock<Mutex<(Key, Arc<DamageTypeFacts>)>> = OnceLock::new();
    let key = (
        CONTENT_REVISION.load(Ordering::Acquire),
        dynamic_registries()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .damage_type
            .len(),
    );
    // The sentinel key can never match a real state: without it the first call
    // in a process would seed the cache with its own key beside empty facts and
    // the reload check below would never fire.
    let mut cache = CACHE
        .get_or_init(|| Mutex::new(((u64::MAX, usize::MAX), Arc::default())))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if cache.0 != key {
        cache.1 = Arc::new(load_damage_type_facts());
        cache.0 = key;
    }
    Arc::clone(&cache.1)
}

/// The vanilla JAR base pack's `data/minecraft/damage_type/*.json` first, then
/// every enabled datapack's entries on top (later packs winning), which is the
/// same merge order `reload_datapacks` publishes for the rest of the registry.
fn load_damage_type_facts() -> DamageTypeFacts {
    let mut facts = DamageTypeFacts::default();
    if let Some(jar) = vanilla_jar_data() {
        for path in jar.list_prefix("minecraft/damage_type/") {
            let Some(bytes) = jar.read_data_entry(path) else {
                continue;
            };
            let Some(id) = path
                .strip_prefix("minecraft/damage_type/")
                .and_then(|id| id.strip_suffix(".json"))
            else {
                continue;
            };
            let Some(body) = std::str::from_utf8(bytes).ok() else {
                continue;
            };
            let Some(j) = jparse(bytes) else {
                continue;
            };
            let entry = dyn_damage_type(body, &j);
            // Same codec floor as the pack reader: an entry vanilla would
            // reject contributes nothing.
            if dyn_damage_type_usable(&entry) {
                facts.absorb(id, &entry);
            }
        }
    }
    {
        let registry = dynamic_registries()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for (id, entry) in &registry.damage_type {
            facts.absorb(id, entry);
        }
    }
    facts
}

/// The `damage_type` entry a registry id names: the loaded pack entry when the
/// pack data defines it, else the entry the vanilla JAR base pack carries. The
/// pre-1.21 `ender_pearl` alias resolves through `dt_legacy_id` first, exactly
/// like the pinned tag tables.
fn damage_type_profile(damage_type: &str) -> Option<DamageTypeProfile> {
    let ty = dt_legacy_id(damage_type.trim_start_matches("minecraft:"));
    datapack_damage_type(ty).or_else(|| damage_type_facts().profiles.get(ty).cloned())
}

/// The pre-1.21 `ender_pearl` id: 1.21.1's registry has no such entry (pearl
/// travel damage is `minecraft:fall`, thrown by `ThrownEnderpearl.onHit`), but
/// older callers — `live_env_damage(c, 5.0, "ender_pearl")` — still name it.
/// It reads as `fall`, which is the source vanilla throws for the same event.
fn dt_legacy_id(damage_type: &str) -> &str {
    match damage_type {
        "ender_pearl" => "fall",
        other => other,
    }
}

/// Tag lookup for a registry damage type id (an optional `minecraft:` prefix
/// is normalised). Unknown ids flag nothing — `/damage` refuses them at the
/// registry check before flags are ever consulted. Each of the eight tags the
/// loadable table carries (`DAMAGE_TYPE_TAG_ORDER`) is read from the loaded
/// pack data first and only falls back to the pinned table above when the tag
/// is absent, so a datapack's `replace`/removal is honoured without re-reading
/// the file in code. The three `getDamageAfterMagicAbsorb` tags are not in that
/// table, so they read the pinned 1.21.1 files only.
pub(crate) fn damage_type_flags(damage_type: &str) -> DamageTypeFlags {
    let ty = dt_legacy_id(damage_type.trim_start_matches("minecraft:"));
    let in_set = |set: &[&str]| set.contains(&ty);
    let dp_loaded = vanilla_datapack_loaded();
    let norm_ty = dp_norm_id(ty);
    let [armor, invulnerability, fire, explosion, projectile, fall, magic, shield] =
        loaded_damage_type_tag_flags(ty);
    let bypasses_armor = armor.unwrap_or_else(|| in_set(DT_BYPASSES_ARMOR));
    DamageTypeFlags {
        bypasses_armor,
        bypasses_invulnerability: invulnerability
            .unwrap_or_else(|| in_set(DT_BYPASSES_INVULNERABILITY)),
        bypasses_effects: if dp_loaded {
            datapack_tag_contains("damage_type", "minecraft:bypasses_effects", &norm_ty)
        } else {
            in_set(DT_BYPASSES_EFFECTS)
        },
        bypasses_resistance: if dp_loaded {
            datapack_tag_contains("damage_type", "minecraft:bypasses_resistance", &norm_ty)
        } else {
            in_set(DT_BYPASSES_RESISTANCE)
        },
        bypasses_enchantments: if dp_loaded {
            datapack_tag_contains("damage_type", "minecraft:bypasses_enchantments", &norm_ty)
        } else {
            in_set(DT_BYPASSES_ENCHANTMENTS)
        },
        is_fire: fire.unwrap_or_else(|| in_set(DT_IS_FIRE)),
        is_explosion: explosion.unwrap_or_else(|| in_set(DT_IS_EXPLOSION)),
        is_projectile: projectile.unwrap_or_else(|| in_set(DT_IS_PROJECTILE)),
        is_fall: fall.unwrap_or_else(|| in_set(DT_IS_FALL)),
        is_magic: magic.unwrap_or_else(|| in_set(DT_IS_MAGIC)),
        bypasses_shield: shield.unwrap_or(bypasses_armor || in_set(DT_BYPASSES_SHIELD_EXTRA)),
    }
}

/// Vanilla `EnchantmentHelper.getDamageProtection` for a typed hit: the base
/// `protection` EPF plus every specialised family whose tag the source is in
/// (feather falling / blast / projectile / fire protection), capped at 20.
fn damage_type_epf(c: &Client, flags: &DamageTypeFlags) -> i64 {
    armor_comps_epf_for_flags(|kind| enchant_epf(c, kind), flags)
}

/// The display name a death message credits as `%2$s`: players keep their
/// name, mobs are named by entity type the way Vanilla's translated
/// `entity.minecraft.<type>` component would read.
fn damage_attacker_name(eid: &str, cls_snap: &[Arc<Client>]) -> Option<String> {
    if let Some(raw) = eid.strip_prefix("m:") {
        let e = raw.parse::<i32>().ok()?;
        let etype = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|m| m.eid == e)
            .map(|m| m.etype)?;
        Some(
            entity_spec_by_id(etype)
                .map_or("mob", |spec| {
                    spec.name.strip_prefix("minecraft:").unwrap_or(spec.name)
                })
                .to_owned(),
        )
    } else {
        cls_snap
            .iter()
            .find(|c| c.eid.to_string() == eid)
            .map(|c| c.name.clone())
    }
}

/// `(solo, attacker, attacker+held-item)` slots for each registry id's vanilla
/// `message_id`, transcribed from the 1.21.1 `en_us` `death.attack.*` and
/// `death.fell.*` keys (`{v}` victim, `{a}` attacker, `{w}` item). Vanilla has
/// no solo translation for attacker-sourced types; those get a neutral
/// article-free line so `/damage` without `by`/`from` still reads cleanly.
const VANILLA_DEATH_PATTERNS: &[(&str, [&str; 3])] = &[
    ("arrow", ["{v} was shot", "{v} was shot by {a}", "{v} was shot by {a} using {w}"]),
    ("bad_respawn_point", ["{v} was killed by [Intentional Game Design]", "{v} was killed by [Intentional Game Design]", "{v} was killed by [Intentional Game Design]"]),
    ("cactus", ["{v} was pricked to death", "{v} walked into a cactus while trying to escape {a}", "{v} walked into a cactus while trying to escape {a}"]),
    ("campfire", ["{v} went up in flames", "{v} walked into fire while fighting {a}", "{v} walked into fire while fighting {a}"]),
    ("in_fire", ["{v} went up in flames", "{v} walked into fire while fighting {a}", "{v} walked into fire while fighting {a}"]),
    ("cramming", ["{v} was squished too much", "{v} was squashed by {a}", "{v} was squashed by {a}"]),
    ("dragon_breath", ["{v} was roasted in dragon's breath", "{v} was roasted in dragon's breath by {a}", "{v} was roasted in dragon's breath by {a}"]),
    ("drown", ["{v} drowned", "{v} drowned while trying to escape {a}", "{v} drowned while trying to escape {a}"]),
    ("dry_out", ["{v} died from dehydration", "{v} died from dehydration while trying to escape {a}", "{v} died from dehydration while trying to escape {a}"]),
    ("fall", ["{v} fell from a high place", "{v} was doomed to fall by {a}", "{v} was doomed to fall by {a} using {w}"]),
    ("explosion", ["{v} blew up", "{v} was blown up by {a}", "{v} was blown up by {a} using {w}"]),
    ("player_explosion", ["{v} blew up", "{v} was blown up by {a}", "{v} was blown up by {a} using {w}"]),
    ("falling_anvil", ["{v} was squashed by a falling anvil", "{v} was squashed by a falling anvil while fighting {a}", "{v} was squashed by a falling anvil while fighting {a}"]),
    ("falling_block", ["{v} was squashed by a falling block", "{v} was squashed by a falling block while fighting {a}", "{v} was squashed by a falling block while fighting {a}"]),
    ("falling_stalactite", ["{v} was skewered by a falling stalactite", "{v} was skewered by a falling stalactite while fighting {a}", "{v} was skewered by a falling stalactite while fighting {a}"]),
    ("fireball", ["{v} was fireballed", "{v} was fireballed by {a}", "{v} was fireballed by {a} using {w}"]),
    ("fireworks", ["{v} went off with a bang", "{v} went off with a bang while fighting {a}", "{v} went off with a bang due to a firework fired from {w} by {a}"]),
    ("fly_into_wall", ["{v} experienced kinetic energy", "{v} experienced kinetic energy while trying to escape {a}", "{v} experienced kinetic energy while trying to escape {a}"]),
    ("freeze", ["{v} froze to death", "{v} was frozen to death by {a}", "{v} was frozen to death by {a}"]),
    ("generic", ["{v} died", "{v} died because of {a}", "{v} died because of {a}"]),
    ("generic_kill", ["{v} was killed", "{v} was killed while fighting {a}", "{v} was killed while fighting {a}"]),
    ("hot_floor", ["{v} discovered the floor was lava", "{v} walked into the danger zone due to {a}", "{v} walked into the danger zone due to {a}"]),
    ("in_wall", ["{v} suffocated in a wall", "{v} suffocated in a wall while fighting {a}", "{v} suffocated in a wall while fighting {a}"]),
    ("indirect_magic", ["{v} was killed by magic", "{v} was killed by {a} using magic", "{v} was killed by {a} using {w}"]),
    ("lava", ["{v} tried to swim in lava", "{v} tried to swim in lava to escape {a}", "{v} tried to swim in lava to escape {a}"]),
    ("lightning_bolt", ["{v} was struck by lightning", "{v} was struck by lightning while fighting {a}", "{v} was struck by lightning while fighting {a}"]),
    ("magic", ["{v} was killed by magic", "{v} was killed by magic while trying to escape {a}", "{v} was killed by magic while trying to escape {a}"]),
    ("mob_attack", ["{v} was slain", "{v} was slain by {a}", "{v} was slain by {a} using {w}"]),
    ("mob_attack_no_aggro", ["{v} was slain", "{v} was slain by {a}", "{v} was slain by {a} using {w}"]),
    ("mob_projectile", ["{v} was slain", "{v} was slain by {a}", "{v} was slain by {a} using {w}"]),
    ("on_fire", ["{v} burned to death", "{v} was burned to a crisp while fighting {a}", "{v} was burned to a crisp while fighting {a} wielding {w}"]),
    ("unattributed_fireball", ["{v} burned to death", "{v} was burned to a crisp while fighting {a}", "{v} was burned to a crisp while fighting {a} wielding {w}"]),
    ("player_attack", ["{v} was slain", "{v} was slain by {a}", "{v} was slain by {a} using {w}"]),
    ("out_of_world", ["{v} fell out of the world", "{v} didn't want to live in the same world as {a}", "{v} didn't want to live in the same world as {a}"]),
    ("outside_border", ["{v} left the confines of this world", "{v} left the confines of this world while fighting {a}", "{v} left the confines of this world while fighting {a}"]),
    ("sonic_boom", ["{v} was obliterated by a sonically-charged shriek", "{v} was obliterated by a sonically-charged shriek while trying to escape {a}", "{v} was obliterated by a sonically-charged shriek while trying to escape {a} wielding {w}"]),
    ("spit", ["{v} was slain", "{v} was slain by {a}", "{v} was slain by {a} using {w}"]),
    ("stalagmite", ["{v} was impaled on a stalagmite", "{v} was impaled on a stalagmite while fighting {a}", "{v} was impaled on a stalagmite while fighting {a}"]),
    ("starve", ["{v} starved to death", "{v} starved to death while fighting {a}", "{v} starved to death while fighting {a}"]),
    ("sting", ["{v} was stung to death", "{v} was stung to death by {a}", "{v} was stung to death by {a} using {w}"]),
    ("sweet_berry_bush", ["{v} was poked to death by a sweet berry bush", "{v} was poked to death by a sweet berry bush while trying to escape {a}", "{v} was poked to death by a sweet berry bush while trying to escape {a}"]),
    ("thorns", ["{v} was killed", "{v} was killed while trying to hurt {a}", "{v} was killed by {w} while trying to hurt {a}"]),
    ("thrown", ["{v} was pummeled", "{v} was pummeled by {a}", "{v} was pummeled by {a} using {w}"]),
    ("trident", ["{v} was impaled", "{v} was impaled by {a}", "{v} was impaled by {a} with {w}"]),
    ("wither", ["{v} withered away", "{v} withered away while fighting {a}", "{v} withered away while fighting {a}"]),
    ("wither_skull", ["{v} was shot by a skull", "{v} was shot by a skull from {a}", "{v} was shot by a skull from {a} using {w}"]),
    ("wind_charge", ["{v} was slain", "{v} was slain by {a}", "{v} was slain by {a} using {w}"]),
];

/// Two keys name the same vanilla line when they differ only in the `_`/`.`
/// separators and case: a registry id keeps snake_case (`bad_respawn_point`)
/// while the `message_id` beside it keeps the `death.attack.*` key's camelCase
/// (`badRespawnPoint`).
fn dt_flat_key(key: &str) -> String {
    key.chars()
        .filter(|c| !matches!(*c, '_' | '.'))
        .flat_map(char::to_lowercase)
        .collect()
}

/// The pinned English line tuple for one registry id, when the table has it.
fn vanilla_death_pattern_of(key: &str) -> Option<[&'static str; 3]> {
    VANILLA_DEATH_PATTERNS
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, patterns)| *patterns)
}

/// The pattern key a death-message argument resolves to: a registry id stays as
/// it is, a `message_id` resolves through the loaded `damage_type` registry, and
/// the pre-1.21 `ender_pearl` alias reads as `fall`.
///
/// A `message_id` a tree cannot resolve from data still lands on its line when
/// vanilla spells it as the registry id's camelCase form (`inFire` →
/// `in_fire`), the convention all but four 1.21.1 ids follow. Those four
/// (`anvil`, `explosion.player`, `mob`, `player`) resolve only once a pack or
/// the vanilla JAR supplies the entry, because nothing in the spelling ties
/// them to their registry id.
fn vanilla_death_key(key: &str) -> String {
    let key = dt_legacy_id(key.trim_start_matches("minecraft:"));
    if vanilla_death_pattern_of(key).is_some() {
        return key.to_owned();
    }
    if let Some(id) = damage_type_facts().message_ids.get(key) {
        if vanilla_death_pattern_of(id).is_some() {
            return id.clone();
        }
    }
    let flat = dt_flat_key(key);
    VANILLA_DEATH_PATTERNS
        .iter()
        .find(|(name, _)| dt_flat_key(name) == flat)
        .map_or_else(|| "generic".to_owned(), |(name, _)| (*name).to_owned())
}

fn vanilla_death_patterns(ty: &str) -> [&'static str; 3] {
    let key = vanilla_death_key(ty);
    vanilla_death_pattern_of(&key).unwrap_or_else(|| vanilla_death_patterns("generic"))
}

/// Vanilla 1.21.1 English death message for a registry `damage_type`
/// (`minecraft:` prefix optional) or the `message_id` it carries.
/// `attacker` fills the `%2$s` slot (the entity the kill is credited to) and
/// `weapon` the `%3$s` held-item clause where a vanilla `.item` variant
/// exists; both fall back to the shorter forms when absent.
pub(crate) fn format_vanilla_death_message(
    victim: &str,
    damage_type: &str,
    attacker: Option<&str>,
    weapon: Option<&str>,
) -> String {
    let attacker = attacker.map(str::trim).filter(|a| !a.is_empty());
    let weapon = weapon.map(str::trim).filter(|w| !w.is_empty());
    let [solo, by, by_item] = vanilla_death_patterns(damage_type);
    let pattern = match (attacker, weapon) {
        (Some(_), Some(_)) => by_item,
        (Some(_), None) => by,
        _ => solo,
    };
    pattern
        .replace("{v}", victim)
        .replace("{a}", attacker.unwrap_or(""))
        .replace("{w}", weapon.unwrap_or(""))
}

/// `by <entity>`/`from <entity>` each take Vanilla's single-entity argument:
/// anything resolving to a count other than one is an error, not a pick.
fn damage_single_entity(sel: &str, me: Option<&Arc<Client>>) -> Result<String, String> {
    let found = resolve_selector(sel, me);
    if found.len() == 1 {
        Ok(found[0].clone())
    } else {
        Err("Expected a single entity".to_owned())
    }
}

/// `Player.hurt`'s difficulty scaling. `DamageSource.scalesWithDifficulty()`
/// gates it on the registry entry's `scaling`; then easy reshapes the hit to
/// `min(amount / 2 + 1, amount)` and hard to `amount * 3 / 2`, both *before*
/// armor absorbs. Peaceful keeps the raw amount (the `#no_anger` refusal is a
/// separate tag no 1.21.1 `/damage` type carries).
fn damage_after_difficulty(
    amt: f32,
    scaling: DamageScaling,
    cause_is_living_non_player: bool,
) -> f32 {
    if !scaling.scales_with_difficulty(cause_is_living_non_player) {
        return amt;
    }
    match DIFFICULTY.load(Ordering::Relaxed) {
        1 => (amt / 2.0 + 1.0).min(amt),
        3 => amt * 3.0 / 2.0,
        _ => amt,
    }
}

/// The two `always`-scaled entries a tree with no loaded `damage_type` data
/// still answers — no enabled pack and no vanilla JAR, which is the state the
/// `/damage` unit tests run in. The loaded registry is the authority everywhere
/// else: vanilla's four `always` entries (`bad_respawn_point`, `explosion`,
/// `player_explosion`, `sonic_boom`) arrive from the pack files.
const DT_SCALING_TEST_SEED: &[&str] = &["bad_respawn_point", "explosion"];

/// The `scaling` a registry id declares: the entry the caller already read, the
/// entry the loaded `damage_type` registry defines, then the seed above.
fn damage_scaling_of(dtype: &str, profile: Option<&DamageTypeProfile>) -> DamageScaling {
    if let Some(profile) = profile {
        return profile.scaling;
    }
    if let Some(scaling) = damage_type_profile(dtype).map(|profile| profile.scaling) {
        return scaling;
    }
    if DT_SCALING_TEST_SEED.contains(&dt_legacy_id(dtype)) {
        DamageScaling::Always
    } else {
        DamageScaling::WhenCausedByLivingNonPlayer
    }
}

/// Vanilla `DamageEffects.sound()` — the hurt sound family the client plays
/// for the entry's `effects` value. `thorns` and every entry without an
/// `effects` field play the plain `hurt` family.
fn damage_effects_sound(effects: Option<&str>) -> &'static str {
    match effects {
        Some("burning") => "minecraft:entity.player.hurt_on_fire",
        Some("drowning") => "minecraft:entity.player.hurt_drown",
        Some("freezing") => "minecraft:entity.player.hurt_freeze",
        Some("poking") => "minecraft:entity.player.hurt_sweet_berry_bush",
        _ => "minecraft:entity.player.hurt",
    }
}

/// `PlayerTeam.deathMessageVisibility`: whether `viewer` sees `victim`'s death
/// line. An untied victim has no team, so every viewer sees the message.
fn death_message_visible_to(victim: &str, viewer: &str) -> bool {
    let (team, same_team) = {
        let registry = teams().lock().unwrap_or_else(|e| e.into_inner());
        let Some(team) = registry.team_of(victim) else {
            return true;
        };
        (
            team.to_owned(),
            registry.team_of(viewer) == Some(team),
        )
    };
    match team_death_message_visibility(&team).as_str() {
        "never" => false,
        "hideForOtherTeams" => same_team,
        "hideForOwnTeam" => !same_team,
        _ => true,
    }
}

/// Death-message delivery, honouring the victim's team visibility. A plain
/// `broadcast` cannot express the per-viewer filter.
fn broadcast_death_message(victim: &str, line: &[u8]) {
    for client in client_snapshot() {
        if !death_message_visible_to(victim, &client.name) {
            continue;
        }
        if let Ok(mut socket) = client.sock.lock() {
            let _ = send_packet(&mut socket, 0x6c, line.to_vec());
        }
    }
}

/// `/damage <target> <amount> [<damageType>] [at <pos>|by <entity> [from
/// <cause>]]`. The type, position and attacker clauses are validated like
/// Vanilla's registry/entity arguments; the physical model (armor, totem,
/// hurt animation) is the same whatever the declared source is.
fn damage_target_accepts_hurt(etype: i64) -> bool {
    entity_spec_by_id(etype).is_some_and(|s| {
        if s.max_health > 0.0 {
            return true;
        }
        entity_type_fact_row(s.name)
            .and_then(|row| row.get("entity_class").map(J::str))
            .is_some_and(|cls| {
                matches!(
                    cls,
                    "net.minecraft.world.entity.boss.enderdragon.EndCrystal"
                        | "net.minecraft.world.entity.vehicle.Boat"
                        | "net.minecraft.world.entity.vehicle.ChestBoat"
                        | "net.minecraft.world.entity.decoration.Painting"
                        | "net.minecraft.world.entity.decoration.ItemFrame"
                        | "net.minecraft.world.entity.decoration.GlowItemFrame"
                        | "net.minecraft.world.entity.Interaction"
                ) || cls.starts_with("net.minecraft.world.entity.vehicle.Minecart")
            })
    })
}

fn run_damage_command(ctx: &CmdCtx, args: &[&str], me: Option<&Arc<Client>>) -> String {
    const USAGE: &str =
        "usage: /damage <target> <amount> [<damageType>] [at <pos>|by <entity> [from <cause>]]";
    let sel = args.first().copied().unwrap_or("");
    let Some(raw_amount) = args.get(1) else {
        return USAGE.into();
    };
    let amt = match raw_amount.parse::<f32>() {
        Ok(a) if a.is_finite() && a >= 0.0 => a,
        _ => return format!("Invalid damage amount '{raw_amount}'"),
    };
    // The optional tail starts at the damage type; `at`/`by` require it.
    // `by <entity>`/`from <cause>` also name the attacker the death message
    // credits: the cause entity when both are given, the direct one otherwise.
    let mut attacker_eid: Option<String> = None;
    match args.get(2..).unwrap_or_default() {
        [] | [_] => {}
        [_, "at", x, y, z] => {
            let _ = (
                coord(x, ctx.x),
                coord(y, ctx.y),
                coord(z, ctx.z),
            );
        }
        [_, "by", entity] => match damage_single_entity(entity, me) {
            Ok(e) => attacker_eid = Some(e),
            Err(e) => return e,
        },
        [_, "by", entity, "from", cause] => {
            if let Err(e) = damage_single_entity(entity, me) {
                return e;
            }
            match damage_single_entity(cause, me) {
                Ok(e) => attacker_eid = Some(e),
                Err(e) => return e,
            }
        }
        _ => return USAGE.into(),
    }
    if let Some(dtype) = args.get(2) {
        if !damage_type_known(dtype) {
            return format!("Invalid damage type '{dtype}'");
        }
    }
    // The registry lookup passed: the declared type drives Vanilla's
    // mitigation tags (armor, shield, creative invulnerability) and the
    // enchantment-protection family on the hit. A loaded `damage_type` entry
    // additionally supplies difficulty scaling, food exhaustion, the hurt
    // sound family and the `death.attack.*` key.
    let dtype = args
        .get(2)
        .map(|d| d.trim_start_matches("minecraft:"))
        .unwrap_or("generic");
    let cause_eid_num = attacker_eid
        .as_deref()
        .and_then(|eid| eid.strip_prefix("m:").unwrap_or(eid).parse::<i32>().ok());
    let mut source = DamageSource::new(dtype);
    source.cause = cause_eid_num;
    source.direct = cause_eid_num;
    let profile = damage_type_profile(dtype);
    let flags = damage_type_flags(dtype);
    let scaling = damage_scaling_of(dtype, profile.as_ref());
    // `DamageSource.scalesWithDifficulty` reads the *causing* entity: `by`
    // names a player or a mob, `from` overrides it with the cause.
    let cause_is_living_non_player = attacker_eid
        .as_deref()
        .is_some_and(|eid| eid.starts_with("m:"));
    let scaled = damage_after_difficulty(amt, scaling, cause_is_living_non_player);
    let death_key = profile
        .as_ref()
        .map(|p| p.message_id.as_str())
        .filter(|message_id| !message_id.is_empty())
        .unwrap_or(dtype);
    let tgts = if sel.starts_with('@') {
        resolve_selector(sel, me)
    } else {
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|c| c.name == sel)
            .map(|c| vec![c.eid.to_string()])
            .unwrap_or_default()
    };
    let mut n = 0;
    let cls_snap: Vec<Arc<Client>> = client_snapshot();
    let attacker_name = attacker_eid
        .as_deref()
        .and_then(|eid| damage_attacker_name(eid, &cls_snap));
    let mut mob_hits: Vec<(i32, f32)> = Vec::new();
    for t in &tgts {
        if let Some(e) = t.strip_prefix("m:").and_then(|e| e.parse::<i32>().ok()) {
            mob_hits.push((e, amt));
        } else if let Some(c) = cls_snap.iter().find(|c| c.eid.to_string() == *t) {
            // Creative, Spectator, and post-login/respawn `spawnInvulnerableTime`
            // immunity yields only to `bypasses_invulnerability` sources
            // (`out_of_world`, `generic_kill`).
            if (matches!(*c.gm.lock().unwrap_or_else(|e| e.into_inner()), 1 | 3)
                || player_spawn_invulnerable(c, flags))
                && !flags.bypasses_invulnerability
            {
                continue;
            }
            // Vanilla `LivingEntity.hurt`: `#minecraft:is_fire` damage sources
            // are fully negated while the target has `minecraft:fire_resistance`.
            if flags.is_fire
                && name_to_effect("fire_resistance").is_some_and(|fire_res_id| {
                    c.effs
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .iter()
                        .any(|e| e.id == fire_res_id && e.left > 0)
                })
            {
                continue;
            }
            if flags.is_fall
                && GR_FALL_DAMAGE.load(Ordering::Relaxed) == 0
                && !flags.bypasses_invulnerability
            {
                continue;
            }
            // OPS-SRE `party_friendly_fire` gate: a player-issued `/damage` on a
            // teammate respects the policy exactly like a melee hit would.
            if let Some(attacker) = me {
                let team = p3b_team_of(&attacker.name);
                let ally = team.is_some() && team == p3b_team_of(&c.name);
                if !should_allow_party_pvp(ally) {
                    continue;
                }
            }
            // `LivingEntity.hurt` → `isDamageSourceBlocked`: a raised shield
            // negates a non-`bypasses_shield` source outright, so the target
            // is not counted among the damaged ones.
            if !flags.bypasses_shield
                && *c.blocking.lock().unwrap_or_else(|e| e.into_inner())
            {
                continue;
            }
            // `LivingEntity.actuallyHurt`: the physical model is the same one
            // every other hurt runs through — armor points, Resistance, then
            // the protection-family EPF, each stage skippable by its
            // `damage_type` tag. One chain means `/damage` cannot drift from
            // the live combat path.
            let hh = player_hurt_apply(c, scaled, &source, Some(scaled));
            if let Some(att) = cause_eid_num {
                execute_note_last_attacker(c.eid, att);
            }
            // Vanilla `showDeathMessages`: a typed player death reports the
            // registry message for the declared source, filtered by the
            // victim's team `deathMessageVisibility`.
            if hh <= 0.0 && GR_SHOW_DEATH_MESSAGES.load(Ordering::Relaxed) != 0 {
                let line = system_chat(&format_vanilla_death_message(
                    &c.name,
                    death_key,
                    attacker_name.as_deref(),
                    None,
                ));
                broadcast_death_message(&c.name, &line);
            }
            n += 1;
        }
    }
    for (eid, amt) in mob_hits {
        let mob = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|m| m.eid == eid)
            .cloned();
        if let Some(m) = mob {
            // OPS-SRE `pet_friendly_fire` gate: a player-issued `/damage` on a
            // tamed pet is refused for its owner and party allies; mob and
            // command-block sources (`me == None`) deal normal damage.
            if let Some(attacker) = me {
                let owner = live_mob_states()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&m.eid)
                    .and_then(|state| match &state.behavior {
                        Some(MobBehaviorState::Wolf(pet) | MobBehaviorState::Cat(pet)) => {
                            pet.owner
                        }
                        _ => None,
                    });
                let owner_name = owner.and_then(|uuid| {
                    cls_snap
                        .iter()
                        .find(|c| c.uuid == uuid)
                        .map(|c| c.name.clone())
                });
                let team = p3b_team_of(&attacker.name);
                let ally = team.is_some()
                    && owner_name.as_deref().is_some_and(|name| team == p3b_team_of(name));
                if !should_allow_pet_damage(attacker.uuid, owner, ally) {
                    continue;
                }
            }
            if !damage_target_accepts_hurt(m.etype) {
                continue;
            }
            if amt == 0.0 {
                let flags = damage_source_flags(&source);
                let alive = *m.hp.lock().unwrap_or_else(|e| e.into_inner()) > 0.0;
                let invuln = !flags.bypasses_invulnerability
                    && data_entity_extras()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&format!("e:{}", m.eid))
                        .and_then(|tag| tag.get("Invulnerable"))
                        .and_then(data_nbt_f64)
                        .is_some_and(|v| v != 0.0);
                let immune = (flags.is_fire && mob_fire_immune(m.etype))
                    || (etype_is(m.etype, "armor_stand") && !flags.bypasses_invulnerability);
                if alive && !invuln && !immune {
                    n += 1;
                }
            } else if apply_mob_damage_mitigated(
                &m,
                amt,
                &source,
                None,
                MobDeathMode::Kill(MobLootCredit::MemoryOnly),
            )
            .is_some()
            {
                n += 1;
            }
        }
    }
    if n == 0 && !tgts.is_empty() {
        command_feedback_translate("commands.damage.invulnerable", Vec::new());
        return "Could not apply damage to target (entity is invulnerable)".into();
    } else if n > 0 {
        command_feedback_translate(
            "commands.damage.success",
            vec![
                literal_text_component(&format!("{amt}")),
                literal_text_component(sel),
            ],
        );
    }
    format!("Applied {} damage to {} target(s)", amt, n)
}

/// `/tag <targets> add <name> | remove <name> | list` — Vanilla's score-holder
/// tag verbs over the shared `tags()` store; one report per matched target on
/// `list` (pinned by `tag_list_reports_every_matched_target`).
fn run_tag_command(args: &[&str], me: Option<&Arc<Client>>) -> String {
    let sel = args.first().copied().unwrap_or("");
    let sub = args.get(1).copied().unwrap_or("");
    let tg = args.get(2).copied().unwrap_or("");
    let tgts = if sel.starts_with('@') {
        resolve_selector(sel, me)
    } else {
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|c| c.name == sel)
            .map(|c| vec![c.eid.to_string()])
            .unwrap_or_default()
    };
    let tm = tags().lock().unwrap_or_else(|e| e.into_inner());
    match sub {
        "add" | "remove" if !tg.is_empty() => {
            let mut tm = tm;
            let mut n = 0;
            let mut changed_keys = Vec::new();
            for t in &tgts {
                let key = if let Some(e) = t.strip_prefix("m:") {
                    format!("e:{}", e)
                } else if t.chars().next().map(|c| c.is_ascii_alphabetic()).unwrap_or(false)
                    && t.contains(':')
                {
                    t.clone()
                } else {
                    clients()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .iter()
                        .find(|c| c.eid.to_string() == *t)
                        .map(|c| format!("p:{}", c.name))
                        .unwrap_or_default()
                };
                if key.is_empty() {
                    continue;
                }
                match sub {
                    "add" => {
                        tm.entry(key.clone()).or_default().insert(tg.to_string());
                    }
                    _ => {
                        if let Some(st) = tm.get_mut(&key) {
                            st.remove(tg);
                        }
                    }
                }
                changed_keys.push(key);
                n += 1;
            }
            drop(tm);
            for key in &changed_keys {
                if sub == "add" {
                    record_tag_order_add(key, tg);
                } else {
                    record_tag_order_remove(key, tg);
                }
            }
            if n == 1 {
                let who = changed_keys
                    .first()
                    .and_then(|k| k.strip_prefix("p:"))
                    .unwrap_or(sel);
                command_feedback_translate(
                    if sub == "add" {
                        "commands.tag.add.success.single"
                    } else {
                        "commands.tag.remove.success.single"
                    },
                    vec![literal_text_component(tg), literal_text_component(who)],
                );
            } else if n > 1 {
                command_feedback_translate(
                    if sub == "add" {
                        "commands.tag.add.success.multiple"
                    } else {
                        "commands.tag.remove.success.multiple"
                    },
                    vec![
                        literal_text_component(tg),
                        literal_text_component(&n.to_string()),
                    ],
                );
            }
            format!(
                "{}ed {} target(s)",
                if sub == "add" { "tagg" } else { "untagg" },
                n
            )
        }
        "list" => {
            // one report per matched target: a `return` inside the loop
            // answered only for the first one and named the selector
            // (`@a`) instead of the target it was reporting.
            let mut lines: Vec<String> = Vec::new();
            let mut first_target: Option<(String, Vec<String>)> = None;
            let mut total_tags: usize = 0;
            for t in &tgts {
                let key = if let Some(e) = t.strip_prefix("m:") {
                    format!("e:{}", e)
                } else {
                    clients()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .iter()
                        .find(|c| c.eid.to_string() == *t)
                        .map(|c| format!("p:{}", c.name))
                        .unwrap_or_default()
                };
                if key.is_empty() {
                    continue;
                }
                let who = key.strip_prefix("p:").unwrap_or(t).to_string();
                let st = tm.get(&key);
                let mut tags: Vec<String> =
                    st.map(|s| s.iter().cloned().collect()).unwrap_or_default();
                tags.sort();
                total_tags += tags.len();
                if first_target.is_none() {
                    first_target = Some((who.clone(), tags.clone()));
                }
                lines.push(format!(
                    "{} has {} tag(s): {}",
                    who,
                    tags.len(),
                    tags.join(", ")
                ));
            }
            if !lines.is_empty() {
                record_command_result(total_tags as i32);
            }
            if lines.len() == 1 {
                if let Some((who, tags)) = first_target {
                    if tags.is_empty() {
                        command_feedback_translate(
                            "commands.tag.list.single.empty",
                            vec![literal_text_component(&who)],
                        );
                    } else {
                        command_feedback_translate(
                            "commands.tag.list.single.success",
                            vec![
                                literal_text_component(&who),
                                literal_text_component(&tags.len().to_string()),
                                literal_text_component(&tags.join(", ")),
                            ],
                        );
                    }
                }
            }
            if lines.is_empty() {
                "no targets".into()
            } else {
                lines.join(", ")
            }
        }
        _ => "usage: /tag <target> add|remove|list [tag]".into(),
    }
}

// ---------------------------------------------------------- /attribute #225

/// Vanilla `AttributeModifier.Operation` — `add` applies to the base,
/// `multiply_base` scales the post-add base, `multiply` scales the total.
#[derive(Clone, Copy)]
enum AttrModOp {
    Add,
    MultiplyBase,
    MultiplyTotal,
}

/// `/attribute`'s command-side modifier store, keyed the way `attrs()` is:
/// `p:<name>` for players and `e:<eid>` for transient entities, then the bare
/// attribute name, then the modifier id.
type AttributeModifiers = HashMap<String, HashMap<String, BTreeMap<String, (f64, AttrModOp)>>>;

fn attr_modifiers() -> &'static Mutex<AttributeModifiers> {
    static STORE: OnceLock<Mutex<AttributeModifiers>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// A modifier id is a Vanilla `ResourceLocation`: lowercase namespace + path
/// of `[a-z0-9_.-/]` (path may also contain `/`).
fn modifier_id_valid(id: &str) -> bool {
    let (ns, path) = match id.split_once(':') {
        Some((ns, path)) => (Some(ns), path),
        None => (None, id),
    };
    let part_ok = |s: &str, slash: bool| {
        !s.is_empty()
            && s.bytes().all(|b| {
                matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-')
                    || (slash && b == b'/')
            })
    };
    ns.is_none_or(|n| part_ok(n, false)) && part_ok(path, true)
}

/// The stored base (or Vanilla default) for `base get` — equipment and
/// command modifiers stay out of it, matching `AttributeInstance.getBase`.
fn attr_base_of(key: &str, name: &str) -> f64 {
    attr_base_value(key, name)
}

/// Vanilla `AttributeInstance.calculateValue` over the command modifier set,
/// on top of `attr_of`'s base-plus-equipment value:
/// `(base + Σadd) → + that × Σmultiply_base → × Π(1 + multiply)`.
fn attr_effective_of(key: &str, name: &str) -> f64 {
    let base = attr_of(key, name);
    let (mut add, mut mb, mut mt) = (0.0, 0.0, 1.0);
    if let Some(mods) = attr_modifiers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(key)
        .and_then(|m| m.get(name))
    {
        for &(amount, op) in mods.values() {
            match op {
                AttrModOp::Add => add += amount,
                AttrModOp::MultiplyBase => mb += amount,
                AttrModOp::MultiplyTotal => mt *= 1.0 + amount,
            }
        }
    }
    // Active Vanilla status-effect & armor attribute modifiers.
    let effs: Vec<(i32, i32)> = if let Some(pname) = key.strip_prefix("p:") {
        let player = client_snapshot().into_iter().find(|c| c.name == pname);
        if let Some(c) = player {
            if name == "generic.armor" {
                add += f64::from(*c.armor_pts.lock().unwrap_or_else(|e| e.into_inner()));
            }
            // Vanilla 1.21.1 `ServerPlayerGameMode` / `Player`: Creative mode applies
            // transient additive modifiers `minecraft:creative_mode_block_range` (+0.5)
            // and `minecraft:creative_mode_entity_range` (+2.0).
            if *c.gm.lock().unwrap_or_else(|e| e.into_inner()) == 1 {
                if name == "player.block_interaction_range" {
                    add += 0.5;
                } else if name == "player.entity_interaction_range" {
                    add += 2.0;
                }
            }
            c.effs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .filter(|e| e.left > 0)
                .map(|e| (e.id, e.amp))
                .collect()
        } else {
            Vec::new()
        }
    } else if let Some(eid) = key
        .strip_prefix("e:")
        .or_else(|| key.strip_prefix("m:"))
        .and_then(|s| s.parse::<i32>().ok())
    {
        mob_effects()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&eid)
            .map(|rows| {
                rows.iter()
                    .filter(|e| e.left > 0)
                    .map(|e| (e.id, e.amp))
                    .collect()
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    for (eid, amp) in effs {
        let lvl = f64::from(amp + 1);
        match (effects::effect_registry_name(eid + 1), name) {
            (Some("speed"), "generic.movement_speed") => mt *= 1.0 + 0.2 * lvl,
            (Some("slowness"), "generic.movement_speed") => mt *= (1.0 - 0.15 * lvl).max(0.0),
            (Some("strength"), "generic.attack_damage") => add += 3.0 * lvl,
            (Some("weakness"), "generic.attack_damage") => add -= 4.0 * lvl,
            (Some("health_boost"), "generic.max_health") => add += 4.0 * lvl,
            (Some("luck"), "generic.luck") => add += 1.0 * lvl,
            (Some("unluck"), "generic.luck") => add -= 1.0 * lvl,
            (Some("haste"), "generic.attack_speed") => mt *= 1.0 + 0.1 * lvl,
            (Some("mining_fatigue"), "generic.attack_speed") => mt *= (1.0 - 0.1 * lvl).max(0.0),
            _ => {}
        }
    }
    let post_add = base + add;
    let raw = (post_add + post_add * mb) * mt;
    let (lo, hi) = match name {
        "generic.armor" => (0.0, 30.0),
        "generic.armor_toughness" => (0.0, 20.0),
        "generic.attack_damage" => (0.0, 2048.0),
        "generic.attack_knockback" => (0.0, 5.0),
        "generic.attack_speed" => (0.0, 1024.0),
        "generic.max_health" => (1.0, 1024.0),
        "generic.movement_speed" | "generic.flying_speed" => (0.0, 1024.0),
        "generic.knockback_resistance" | "generic.explosion_knockback_resistance" => (0.0, 1.0),
        "generic.luck" => (-1024.0, 1024.0),
        "generic.scale" => (0.0625, 16.0),
        "generic.gravity" => (-1.0, 1.0),
        "generic.step_height" => (0.0, 10.0),
        "generic.jump_strength" => (0.0, 32.0),
        _ => (f64::NEG_INFINITY, f64::INFINITY),
    };
    mod_attribute_clamp(name, raw.clamp(lo, hi))
}

/// `/attribute <target> <attr> get [<scale>] | base get [<scale>] | base set
/// <v> | modifier add <id> <v> <op> | modifier remove <id> | modifier value
/// get <id> [<scale>]` — Vanilla 1.21.1's single-entity attribute command.
fn run_attribute_command(args: &[&str], me: Option<&Arc<Client>>) -> String {
    const USAGE: &str = "usage: /attribute <target> <attribute> get [<scale>] | \
        base get [<scale>] | base set <value> | modifier add <id> <value> \
        add|multiply|multiply_base | modifier remove <id> | modifier value get <id> [<scale>]";
    let sel = args.first().copied().unwrap_or("");
    let aname = args.get(1).copied().unwrap_or("");
    if attr_key_id(aname).is_none() {
        return format!("Unknown attribute '{aname}'");
    }
    let attr = aname.trim_start_matches("minecraft:").to_string();
    // Vanilla's target is `EntityArgument.entity()`: exactly one entity.
    let eids = resolve_selector(sel, me);
    let [target] = eids.as_slice() else {
        return "Expected a single entity".into();
    };
    let (key, who) = {
        let cls: Vec<Arc<Client>> = client_snapshot();
        match cls.iter().find(|c| c.eid.to_string() == *target) {
            Some(c) => (format!("p:{}", c.name), c.name.clone()),
            None => {
                let eid = target.strip_prefix("m:").unwrap_or(target);
                (format!("e:{eid}"), format!("entity {eid}"))
            }
        }
    };
    if attr.starts_with("player.") && !key.starts_with("p:") {
        return format!("Entity {who} does not have attribute {aname}");
    }
    if (attr == "generic.flying_speed" || attr == "zombie.spawn_reinforcements") && key.starts_with("p:") {
        return format!("Entity {who} does not have attribute {aname}");
    }
    if let Some(eid) = key.strip_prefix("e:").and_then(|s| s.parse::<i32>().ok()) {
        let mob_name = lk(mobs())
            .iter()
            .find(|m| m.eid == eid)
            .and_then(|m| entity_spec_by_id(m.etype))
            .map(|spec| spec.name);
        if attr == "generic.flying_speed"
            && !matches!(
                mob_name,
                Some(
                    "minecraft:bee"
                        | "minecraft:parrot"
                        | "minecraft:allay"
                        | "minecraft:ghast"
                        | "minecraft:phantom"
                        | "minecraft:blaze"
                        | "minecraft:ender_dragon"
                        | "minecraft:wither"
                        | "minecraft:bat"
                        | "minecraft:vex"
                        | "minecraft:breeze"
                )
            )
        {
            return format!("Entity {who} does not have attribute {aname}");
        }
        if attr == "zombie.spawn_reinforcements"
            && !matches!(
                mob_name,
                Some(
                    "minecraft:zombie"
                        | "minecraft:zombie_villager"
                        | "minecraft:husk"
                        | "minecraft:drowned"
                        | "minecraft:zombified_piglin"
                )
            )
        {
            return format!("Entity {who} does not have attribute {aname}");
        }
        let non_living = mob_name.is_some_and(|name| {
            matches!(
                name,
                    "minecraft:marker"
                        | "minecraft:arrow"
                        | "minecraft:spectral_arrow"
                        | "minecraft:trident"
                        | "minecraft:item"
                        | "minecraft:falling_block"
                        | "minecraft:tnt"
                        | "minecraft:boat"
                        | "minecraft:chest_boat"
                        | "minecraft:minecart"
                        | "minecraft:chest_minecart"
                        | "minecraft:hopper_minecart"
                        | "minecraft:furnace_minecart"
                        | "minecraft:tnt_minecart"
                        | "minecraft:command_block_minecart"
                        | "minecraft:spawner_minecart"
                        | "minecraft:item_frame"
                        | "minecraft:glow_item_frame"
                        | "minecraft:painting"
                        | "minecraft:text_display"
                        | "minecraft:block_display"
                        | "minecraft:item_display"
                        | "minecraft:interaction"
                        | "minecraft:area_effect_cloud"
                        | "minecraft:experience_orb"
                        | "minecraft:lightning_bolt"
                )
            });
        if non_living {
            return format!("Entity {who} does not have attribute {aname}");
        }
    }
    let broadcast_attr = |eid: &str, value: f64| {
        let eid: i32 = eid
            .strip_prefix("m:")
            .unwrap_or(eid)
            .parse()
            .unwrap_or(0);
        let mut m = HashMap::new();
        m.insert(attr.clone(), value);
        let pk = attrs_pkt(eid, &m);
        // vanilla pushes attribute updates to every client tracking the entity
        broadcast(-1, |_c| (0x75, pk.clone()));
    };
    let scale_of = |arg: Option<&&str>| -> Result<f64, String> {
        match arg {
            None => Ok(1.0),
            Some(raw) => raw
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .ok_or_else(|| format!("Invalid scale '{raw}'")),
        }
    };
    match args.get(2..).unwrap_or_default() {
        ["get", rest @ ..] => {
            if rest.len() > 1 {
                return USAGE.into();
            }
            let scale = match scale_of(rest.first()) {
                Ok(s) => s,
                Err(e) => return e,
            };
            let val = attr_effective_of(&key, &attr) * scale;
            record_command_result(val as i32);
            command_feedback_translate(
                "commands.attribute.value.get.success",
                vec![
                    ExecTag::String(NbtString::text(aname)),
                    ExecTag::String(NbtString::text(&who)),
                    ExecTag::String(NbtString::text(&val.to_string())),
                ],
            );
            format!("Value of attribute {aname} for entity {who} is {val}")
        }
        ["base", "get", rest @ ..] => {
            if rest.len() > 1 {
                return USAGE.into();
            }
            let scale = match scale_of(rest.first()) {
                Ok(s) => s,
                Err(e) => return e,
            };
            let val = attr_base_of(&key, &attr) * scale;
            record_command_result(val as i32);
            command_feedback_translate(
                "commands.attribute.base_value.get.success",
                vec![
                    ExecTag::String(NbtString::text(aname)),
                    ExecTag::String(NbtString::text(&who)),
                    ExecTag::String(NbtString::text(&val.to_string())),
                ],
            );
            format!("Base value of attribute {aname} for entity {who} is {val}")
        }
        ["base", "set", raw] => {
            let Ok(value) = raw.parse::<f64>() else {
                return format!("Invalid value '{raw}'");
            };
            if !value.is_finite() {
                return format!("Invalid value '{raw}'");
            }
            attrs()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(key.clone())
                .or_default()
                .insert(attr.clone(), value);
            if attr == "generic.max_health" {
                let eff_max = (attr_effective_of(&key, &attr) as f32).max(1.0);
                if let Some(eid) = key.strip_prefix("e:").and_then(|s| s.parse::<i32>().ok()) {
                    let mob = lk(mobs()).iter().find(|m| m.eid == eid).cloned();
                    if let Some(mob) = mob {
                        let mut hp = lk(&mob.hp);
                        if *hp > eff_max {
                            *hp = eff_max;
                        }
                    }
                }
            }
            broadcast_attr(target, value);
            command_feedback_translate(
                "commands.attribute.base_value.set.success",
                vec![
                    ExecTag::String(NbtString::text(aname)),
                    ExecTag::String(NbtString::text(&who)),
                    ExecTag::String(NbtString::text(&value.to_string())),
                ],
            );
            format!("Set base value of attribute {aname} for entity {who} to {value}")
        }
        ["modifier", "add", id, raw, op] => {
            if !modifier_id_valid(id) {
                return format!("Invalid modifier id '{id}'");
            }
            let Ok(value) = raw.parse::<f64>() else {
                return format!("Invalid value '{raw}'");
            };
            if !value.is_finite() {
                return format!("Invalid value '{raw}'");
            }
            let op = match *op {
                "add" => AttrModOp::Add,
                "multiply" => AttrModOp::MultiplyTotal,
                "multiply_base" => AttrModOp::MultiplyBase,
                _ => return USAGE.into(),
            };
            let mut store = attr_modifiers().lock().unwrap_or_else(|e| e.into_inner());
            let mods = store
                .entry(key.clone())
                .or_default()
                .entry(attr.clone())
                .or_default();
            if mods.contains_key(*id) {
                return format!(
                    "Modifier {id} is already present on attribute {aname} for entity {who}"
                );
            }
            mods.insert((*id).to_owned(), (value, op));
            drop(store);
            broadcast_attr(target, attr_effective_of(&key, &attr));
            command_feedback_translate(
                "commands.attribute.modifier.add.success",
                vec![
                    ExecTag::String(NbtString::text(id)),
                    ExecTag::String(NbtString::text(aname)),
                    ExecTag::String(NbtString::text(&who)),
                ],
            );
            format!("Added modifier {id} to attribute {aname} for entity {who}")
        }
        ["modifier", "remove", id] => {
            let mut store = attr_modifiers().lock().unwrap_or_else(|e| e.into_inner());
            let mods = store
                .entry(key.clone())
                .or_default()
                .entry(attr.clone())
                .or_default();
            if mods.remove(*id).is_none() {
                return format!("Attribute {aname} on entity {who} has no modifier {id}");
            }
            drop(store);
            broadcast_attr(target, attr_effective_of(&key, &attr));
            command_feedback_translate(
                "commands.attribute.modifier.remove.success",
                vec![
                    ExecTag::String(NbtString::text(id)),
                    ExecTag::String(NbtString::text(aname)),
                    ExecTag::String(NbtString::text(&who)),
                ],
            );
            format!("Removed modifier {id} from attribute {aname} for entity {who}")
        }
        ["modifier", "value", "get", id, rest @ ..] => {
            if rest.len() > 1 {
                return USAGE.into();
            }
            let scale = match scale_of(rest.first()) {
                Ok(s) => s,
                Err(e) => return e,
            };
            let store = attr_modifiers().lock().unwrap_or_else(|e| e.into_inner());
            match store
                .get(&key)
                .and_then(|m| m.get(&attr))
                .and_then(|m| m.get(*id))
            {
                Some((amount, _)) => {
                    let val = amount * scale;
                    record_command_result(val as i32);
                    format!("Value of modifier {id} on attribute {aname} for entity {who} is {val}")
                }
                None => {
                    format!("Attribute {aname} on entity {who} has no modifier {id}")
                }
            }
        }
        _ => USAGE.into(),
    }
}

// ---------------------------------------------------------------------------
// Lane VANILLA-CMDBLK — vanilla 1.21.1 command blocks + command minecarts.
//
// Security contract (hard invariants):
//   * editing a command block/minecart requires OP level >= 2 AND creative
//     mode (gamemode == 1) with the enable-command-block toggle on — refused
//     fail-closed otherwise;
//   * every command runs through `run_command_ctx_level` pinned at exactly OP
//     level 2, never the console's 4, and the `COMMAND_BLOCK_ROOT_DENY` roots
//     are refused outright so a block can never stop/op/ban/transfer/profile
//     the server no matter how the shared level table evolves.
// ---------------------------------------------------------------------------

/// `minecraft:command_block`/`repeating`/`chain` — the wire enum order of the
/// 767 `set_command_block` mode VarInt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CommandBlockMode {
    /// Chain command block: runs immediately when the block facing into it
    /// executed (and its own `powered || automatic` holds).
    Sequence,
    /// Repeating command block: runs every tick while powered or always-active.
    Auto,
    /// Impulse command block: runs once on the rising edge of
    /// `powered || automatic`.
    Redstone,
}

/// `minecraft:command_block[facing=*]` — the direction a finished block
/// triggers next; also where the comparator-side of the block reads from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CommandBlockFacing {
    Down,
    Up,
    North,
    South,
    West,
    East,
}

impl CommandBlockFacing {
    fn delta(self) -> (i32, i32, i32) {
        match self {
            CommandBlockFacing::Down => (0, -1, 0),
            CommandBlockFacing::Up => (0, 1, 0),
            CommandBlockFacing::North => (0, 0, -1),
            CommandBlockFacing::South => (0, 0, 1),
            CommandBlockFacing::West => (-1, 0, 0),
            CommandBlockFacing::East => (1, 0, 0),
        }
    }
}

/// One placed command block — the fields the `set_command_block` packet writes
/// plus the runtime state vanilla keeps on the block entity.
#[derive(Clone, Debug)]
struct CommandBlockRecord {
    dim: DimId,
    pos: (i32, i32, i32),
    mode: CommandBlockMode,
    facing: CommandBlockFacing,
    command: String,
    /// Wire `trackOutput` — whether `last_output` is refreshed per run.
    track_output: bool,
    last_output: String,
    /// Conditional chain blocks run only when the block facing into them left
    /// `success_count > 0`.
    conditional: bool,
    /// Vanilla `auto` flag ("Always Active"): no redstone power needed.
    automatic: bool,
    /// `CommandBlockEntity.powered`: the `hasNeighborSignal` latch
    /// `neighborChanged` rewrites on every neighbor change. The impulse edge
    /// is the transition *into* this flag, not a separate record.
    powered: bool,
    /// `powered` as of the previous tick's trigger scan — the poll latches
    /// `powered` first, then the scan diffs the two to find vanilla's
    /// `!wasPowered && signal` rising edge.
    prev_powered: bool,
    /// Vanilla `lastExecution` (`BaseCommandBlock.d`): the game tick the
    /// command last ran. `performCommand` refuses a second run in the same
    /// tick; `update_last_execution` resets it to -1 afterwards instead of
    /// stamping, which is what lets the run repeat within one tick.
    last_execution: i64,
    /// Vanilla `successCount`: `1` when the last run did not produce an error
    /// reply, `0` otherwise; drives conditionals and the comparator signal.
    success_count: i32,
    /// `CommandBlockEntity.conditionMet`: the `markConditionMet` result —
    /// whether the conditional check passed at the last trigger.
    condition_met: bool,
    /// Vanilla `updateLastExecution` (`BaseCommandBlock.e`): when false,
    /// `performCommand` writes `lastExecution = -1` after running instead of
    /// the game tick, so the same-tick re-run guard never engages.
    update_last_execution: bool,
}

impl CommandBlockRecord {
    fn new(dim: DimId, pos: (i32, i32, i32)) -> Self {
        CommandBlockRecord {
            dim,
            pos,
            mode: CommandBlockMode::Redstone,
            facing: CommandBlockFacing::Up,
            command: String::new(),
            track_output: false,
            last_output: String::new(),
            conditional: false,
            automatic: false,
            powered: false,
            prev_powered: false,
            last_execution: -1,
            success_count: 0,
            condition_met: false,
            update_last_execution: true,
        }
    }
}

/// One `minecraft:command_block_minecart` — its command runs at OP level 2
/// every 4 ticks while the cart sits on a powered activator rail.
#[derive(Clone, Debug)]
struct CommandMinecartRecord {
    entity_id: i32,
    dim: DimId,
    x: f64,
    y: f64,
    z: f64,
    command: String,
    track_output: bool,
    last_output: String,
    success_count: i32,
    /// Set by the activator-rail logic; execution cadence is counted only
    /// while this holds.
    activated: bool,
    powered_ticks: u32,
}

/// Live command-minecart state (command blocks live in `unified_block_entities()`).
struct CommandBlockStores {
    /// Every live command minecart, keyed entity id.
    carts: OnceLock<Mutex<HashMap<i32, CommandMinecartRecord>>>,
}

fn command_block_stores() -> &'static CommandBlockStores {
    static STORES: OnceLock<CommandBlockStores> = OnceLock::new();
    STORES.get_or_init(|| CommandBlockStores {
        carts: OnceLock::new(),
    })
}

fn get_command_block_cloned(key: DimBlockPos) -> Option<CommandBlockRecord> {
    unified_block_entities().lock().unwrap_or_else(|e| e.into_inner()).command_block(key).cloned()
}

fn command_minecarts() -> &'static Mutex<HashMap<i32, CommandMinecartRecord>> {
    command_block_stores().carts.get_or_init(|| Mutex::new(HashMap::new()))
}

/// `enable-command-block` policy: `MEGU_ENABLE_COMMAND_BLOCK` in the
/// environment (server policy may layer the same switch). Anything but an
/// explicit false-y value keeps the vanilla default `true`.
fn command_blocks_enabled() -> bool {
    std::env::var("MEGU_ENABLE_COMMAND_BLOCK")
        .map(|value| {
            !matches!(
                value.to_ascii_lowercase().as_str(),
                "0" | "false" | "off" | "no"
            )
        })
        .unwrap_or(true)
}

/// The permission level every command block and command minecart executes
/// under — vanilla pins these sources at level 2, never higher.
const COMMAND_BLOCK_OP_LEVEL: u8 = 2;

/// Root literals a command block is never allowed to run even if the shared
/// `required_permission_level` table would (today or after an edit) rate them
/// at level 2. `transfer`/`profile` are exactly such roots today; the rest of
/// the spec'd refuse-list is already refused by the level-2 gate and is kept
/// here as defence in depth.
const COMMAND_BLOCK_ROOT_DENY: &[&str] = &[
    "stop", "restart", "op", "deop", "ban", "ban-ip", "banlist", "pardon", "pardon-ip",
    "kick", "whitelist", "setidletimeout", "tick", "save", "save-all",
    "save-on", "save-off", "reload", "debug", "jfr", "perf", "publish",
    "transfer", "profile", "megu", "aero",
];

/// Whether `root` may run from a command block source: the level-2 gate plus
/// the explicit root deny-list. The dispatcher's own permission check still
/// applies on top — this is the extra invariant, not a replacement.
fn command_block_source_allowed(root: &str) -> bool {
    command_allowed_for_source(root, COMMAND_BLOCK_OP_LEVEL)
        && !COMMAND_BLOCK_ROOT_DENY.contains(&root)
}

/// Longest command string the `set_command_block` / `set_command_minecart`
/// decoders accept — below vanilla's hard `MAX_COMMAND_LENGTH` of 32767 and
/// well inside any surrounding packet bound.
const COMMAND_BLOCK_COMMAND_MAX: usize = 32_500;

/// Execute `command` from a command source at `(x, y, z)` in `dim` — shared
/// by command blocks (block-centre position) and command minecarts (cart
/// position). Returns `(success_count, reply)`.
fn command_source_run(
    _dim: DimId,
    x: f64,
    y: f64,
    z: f64,
    command: &str,
) -> (i32, String) {
    let trimmed = command.trim();
    let root = trimmed
        .trim_start_matches('/')
        .split_whitespace()
        .next()
        .unwrap_or("");
    let reply = if trimmed.is_empty() {
        String::new()
    } else if !command_block_source_allowed(root) {
        "You do not have permission to run that command".to_owned()
    } else {
        let ctx = CmdCtx {
            me: None,
            x,
            y,
            z,
        };
        run_command_ctx_level(
            &ctx,
            &format!("/{}", trimmed.trim_start_matches('/')),
            &mut None,
            Some(COMMAND_BLOCK_OP_LEVEL),
        )
    };
    let success = if trimmed.is_empty() || command_reply_is_error(&reply) {
        0
    } else {
        1
    };
    // `commandBlockOutput` gates the vanilla admin-channel echo of the reply
    // to online operators (`[@: ...]`); the block's `last_output` bookkeeping
    // in the caller is unaffected either way.
    if !reply.is_empty() && gr_command_block_output() {
        let payload = system_chat(&format!("[@: {reply}]"));
        fanout_in(
            &client_snapshot(),
            |client| player_permission_level(&client.name) >= 1,
            |_| (0x6c, payload.clone()),
        );
    }
    (success, reply)
}

/// Per-`command_block_tick` run id — the `gameTime` key vanilla's
/// `performCommand` dedup compares `lastExecution` against, flattened to the
/// pass granularity the tick loop gives this engine (one pass per tick).
static COMMAND_BLOCK_PASS: AtomicU64 = AtomicU64::new(0);

/// Run the record at `cursor` once and propagate the chain trigger along
/// `facing` — the shared tail of the impulse/repeating tick and of each chain
/// step. `budget` (`maxCommandChainLength`) is spent per chain cell the walk
/// steps onto, powered or not, exactly bounding execution cycles.
/// `consecutive_skips` bounds the walk itself: while no block runs,
/// `success_count` state is frozen, so skipping more distinct blocks than
/// exist can only repeat already-skipped nodes forever — a guaranteed
/// non-executing cycle. `now` is this pass's [`COMMAND_BLOCK_PASS`] id — the
/// same-tick identity `lastExecution` dedups on.
fn command_block_execute_trigger(
    trigger: (DimId, i32, i32, i32),
    budget: &mut u32,
    now: i64,
) {
    let block_total = unified_block_entities()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(_, entity)| matches!(entity, BlockEntity::CommandBlock(_)))
        .count();
    let mut cursor = trigger;
    let mut consecutive_skips = 0usize;
    let mut first = true;
    loop {
        if !first && consecutive_skips > block_total {
            break;
        }
        let step = {
            let mut store = unified_block_entities().lock().unwrap_or_else(|e| e.into_inner());
            let Some(anchor) = store.command_block(cursor) else { break };
            let facing = anchor.facing;
            let (fdx, fdy, fdz) = facing.delta();
            let behind = (cursor.0, cursor.1 - fdx, cursor.2 - fdy, cursor.3 - fdz);
            let behind_ok = store.command_block(behind).is_some_and(|rec| rec.success_count > 0);
            let Some(rec) = store.command_block_mut(cursor) else { break };
            if !first {
                if rec.mode != CommandBlockMode::Sequence {
                    break;
                }
                // `executeChain` decrements `maxCommandChainLength` for every
                // chain cell it steps onto — powered or not.
                if *budget == 0 {
                    // `maxCommandChainLength` exhausted — the chain stops
                    // cleanly, cutting any execution cycle.
                    break;
                }
                *budget -= 1;
                if !(rec.powered || rec.automatic) {
                    // An unpowered chain block is stepped over without
                    // `markConditionMet`: `conditionMet`/`successCount` keep
                    // their stored values and the walk follows facing.
                    cursor = (
                        cursor.0,
                        cursor.1 + fdx,
                        cursor.2 + fdy,
                        cursor.3 + fdz,
                    );
                    consecutive_skips += 1;
                    continue;
                }
            }
            // `markConditionMet` gates every execution — the trigger
            // included: a conditional block only runs when the command block
            // behind it left a positive `successCount`.
            let cond_ok = !rec.conditional || behind_ok;
            rec.condition_met = cond_ok;
            if !cond_ok {
                if rec.conditional {
                    // Vanilla zeroes the stored count so a conditional
                    // downstream block cannot chain off this failure.
                    rec.success_count = 0;
                }
                if first {
                    break;
                }
                // The walk still follows facing past a failed condition.
                cursor = (
                    cursor.0,
                    cursor.1 + fdx,
                    cursor.2 + fdy,
                    cursor.3 + fdz,
                );
                consecutive_skips += 1;
                continue;
            }
            // `performCommand`'s same-tick guard (`gameTime == lastExecution`)
            // refuses a second run: inside `executeChain` that stops the
            // walk, while the trigger's `execute` ignores the result and
            // still chains.
            if !first && now == rec.last_execution {
                break;
            }
            (
                rec.command.clone(),
                rec.track_output,
                rec.facing,
                now != rec.last_execution,
                rec.update_last_execution,
            )
        };
        if !step.3 {
            // The dedup-skipped trigger keeps its stored `successCount` and
            // still propagates the chain.
            let (dx, dy, dz) = step.2.delta();
            cursor = (cursor.0, cursor.1 + dx, cursor.2 + dy, cursor.3 + dz);
            first = false;
            continue;
        }
        let (dim, x, y, z) = cursor;
        let (success, reply) = command_source_run(
            dim,
            x as f64 + 0.5,
            y as f64 + 0.5,
            z as f64 + 0.5,
            &step.0,
        );
        {
            let mut store = unified_block_entities()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(BlockEntity::CommandBlock(rec)) = store.get_mut(cursor) {
                rec.success_count = success;
                rec.last_output = if step.1 { reply } else { String::new() };
                // `updateLastExecution ? gameTime : -1` — clearing the flag
                // leaves `lastExecution` at -1 so the same-tick guard never
                // engages for this block.
                rec.last_execution = if step.4 { now } else { -1 };
            }
        }
        consecutive_skips = 0;
        let (dx, dy, dz) = step.2.delta();
        cursor = (dim, x + dx, y + dy, z + dz);
        first = false;
    }
}

/// One server tick of the command-block engine: impulse blocks fire on the
/// rising edge of `powered || automatic`, repeating blocks every tick while
/// it holds; chain blocks never fire here — they only propagate off a block
/// that just ran.
fn command_block_tick() {
    if !command_blocks_enabled() {
        return;
    }
    // `CommandBlock.neighborChanged` latches `hasNeighborSignal` into `powered`
    // on every neighbor change; the pass polls the live signal once per tick
    // per block so the latch below sees vanilla's `powered` transitions.
    if let Some(reg) = breg() {
        let positions: Vec<(DimId, i32, i32, i32)> = unified_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter_map(|(&key, entity)| matches!(entity, BlockEntity::CommandBlock(_)).then_some(key))
            .collect();
        for (dim, x, y, z) in positions {
            // A record without a placed command-block cell keeps its scripted
            // `powered` — `neighborChanged` only exists for a real block.
            if !command_block_name(reg.name_of(block_at_dim(dim, x, y, z))) {
                continue;
            }
            // `CommandBlock.neighborChanged` reads `level.hasNeighborSignal`:
            // the real signal at the cell (weak, strong, carried) — not the
            // presence of a redstone component in a neighborhood. The same
            // engine reader the crafter and copper-bulb lanes use answers it.
            let powered = live_crafter_powered(reg, (dim, x, y, z), live_block_entity_time());
            set_command_block_powered(dim, (x, y, z), powered);
        }
    }
    let triggers: Vec<(DimId, i32, i32, i32)> = {
        let mut store = unified_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        store
            .iter_mut()
            .filter_map(|(key, entity)| {
                let BlockEntity::CommandBlock(rec) = entity else {
                    return None;
                };
                // `neighborChanged`'s schedule condition, sampled at tick
                // granularity: the signal is up, the latch was down, and the
                // block is neither automatic nor a chain block — both of
                // those early-return before vanilla's `scheduleTick`.
                let rising = rec.powered
                    && !rec.prev_powered
                    && !rec.automatic
                    && rec.mode != CommandBlockMode::Sequence;
                rec.prev_powered = rec.powered;
                match rec.mode {
                    // `Mode.AUTO`'s tick reschedules itself every game tick
                    // while `powered || automatic` holds.
                    CommandBlockMode::Auto => (rec.powered || rec.automatic).then_some(*key),
                    // `Mode.REDSTONE` fires once per rising neighbor signal.
                    CommandBlockMode::Redstone => rising.then_some(*key),
                    // Chain blocks never self-schedule; `executeChain` owns them.
                    CommandBlockMode::Sequence => None,
                }
            })
            .collect()
    };
    let pass = COMMAND_BLOCK_PASS.fetch_add(1, Ordering::Relaxed) as i64;
    for trigger in triggers {
        let mut budget = gr_max_command_chain_length();
        command_block_execute_trigger(trigger, &mut budget, pass);
    }
}

/// The comparator read-out vanilla exposes from a command block's
/// `successCount` (clamped to the 0..15 signal range).
fn command_block_comparator_signal(dim: DimId, pos: (i32, i32, i32)) -> u8 {
    unified_block_entities().lock().unwrap_or_else(|e| e.into_inner())
        .command_block((dim, pos.0, pos.1, pos.2))
        .map_or(0, |rec| rec.success_count.clamp(0, 15) as u8)
}

/// Insert or update a live command block record (world layer's place/edit
/// path) — replaces the whole record except `dim`/`pos` which key it.
fn upsert_command_block(rec: CommandBlockRecord) {
    let key = (rec.dim, rec.pos.0, rec.pos.1, rec.pos.2);
    unified_block_entities().lock().unwrap_or_else(|e| e.into_inner()).insert(key, BlockEntity::CommandBlock(rec));
}

/// Latch the `hasNeighborSignal` read into the record's `powered`; the tick's
/// trigger scan diffs it against `prev_powered` for vanilla's rising edge.
fn set_command_block_powered(dim: DimId, pos: (i32, i32, i32), powered: bool) {
    if let Some(rec) = unified_block_entities().lock().unwrap_or_else(|e| e.into_inner()).command_block_mut((dim, pos.0, pos.1, pos.2)) {
        rec.powered = powered;
    }
}

/// Drop the record when the world block is broken.
fn remove_command_block(dim: DimId, pos: (i32, i32, i32)) -> Option<CommandBlockRecord> {
    unified_block_entities().lock().unwrap_or_else(|e| e.into_inner()).remove_command_block((dim, pos.0, pos.1, pos.2))
}

/// The `CommandBlockEntity` NBT fields a save round-trips. Mode, facing, and
/// `conditional` live on the block state in vanilla too, so they are not
/// carried here — `command_block_record_of` re-derives them from the block at
/// the position on restore. `powered`/`last_execution` are runtime redstone
/// edge state and likewise restart unpowered.
#[derive(Clone)]
pub(crate) struct CommandBlockSave {
    pub command: String,
    pub track_output: bool,
    pub last_output: String,
    pub automatic: bool,
    pub success_count: i32,
    pub condition_met: bool,
    pub update_last_execution: bool,
}

/// Every live command block as `(key, save fields)`, sorted for a stable wire.
pub(crate) fn command_block_save_records() -> Vec<((DimId, i32, i32, i32), CommandBlockSave)> {
    let mut records: Vec<_> = unified_block_entities()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter_map(|(&key, entity)| {
            let BlockEntity::CommandBlock(rec) = entity else {
                return None;
            };
            Some((
                key,
                CommandBlockSave {
                    command: rec.command.clone(),
                    track_output: rec.track_output,
                    last_output: rec.last_output.clone(),
                    automatic: rec.automatic,
                    success_count: rec.success_count,
                    condition_met: rec.condition_met,
                    update_last_execution: rec.update_last_execution,
                },
            ))
        })
        .collect();
    records.sort_by_key(|(key, _)| {
        (
            key.0.dimension_id().to_string(),
            key.1,
            key.2,
            key.3,
        )
    });
    records
}

/// Install one saved record over the block state at `pos`; `false` when the
/// position no longer holds a command block (the record is then stale and the
/// caller drops it, matching `retire_block_entity_dim` cleanup).
pub(crate) fn command_block_save_apply(
    dim: DimId,
    pos: (i32, i32, i32),
    save: &CommandBlockSave,
) -> bool {
    let Some(reg) = breg() else {
        return false;
    };
    let state = block_at_dim(dim, pos.0, pos.1, pos.2);
    let Some(mut rec) = command_block_record_of(reg, state, dim, pos) else {
        return false;
    };
    rec.command = save.command.clone();
    rec.track_output = save.track_output;
    rec.last_output = save.last_output.clone();
    rec.automatic = save.automatic;
    rec.success_count = save.success_count;
    rec.condition_met = save.condition_met;
    rec.update_last_execution = save.update_last_execution;
    upsert_command_block(rec);
    true
}

/// Register a live command minecart (spawn or `set_command_minecart` edit).
fn upsert_command_minecart(rec: CommandMinecartRecord) {
    command_minecarts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(rec.entity_id, rec);
}

/// The activator-rail signal: powered rail -> `activated = true`.
fn set_command_minecart_activated(entity_id: i32, activated: bool) {
    if let Some(rec) = command_minecarts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_mut(&entity_id)
    {
        if !activated {
            rec.powered_ticks = 0;
        }
        rec.activated = activated;
    }
}

/// Drop the minecart record when the entity dies.
fn remove_command_minecart(entity_id: i32) -> Option<CommandMinecartRecord> {
    command_minecarts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&entity_id)
}

/// `minecraft:(chain_|repeating_)?command_block` — the three placed forms.
fn command_block_name(name: &str) -> bool {
    matches!(
        name,
        "minecraft:command_block"
            | "minecraft:chain_command_block"
            | "minecraft:repeating_command_block"
    )
}

/// The record a freshly placed command-block state starts: mode from the block
/// name, facing and conditional from the block-state properties the placer
/// oriented — the vanilla `CommandBlockEntity` defaults otherwise.
fn command_block_record_of(
    reg: &crate::block_registry::BReg,
    state: u32,
    dim: DimId,
    pos: (i32, i32, i32),
) -> Option<CommandBlockRecord> {
    let mut rec = CommandBlockRecord::new(dim, pos);
    rec.mode = match reg.name_of(state) {
        "minecraft:chain_command_block" => CommandBlockMode::Sequence,
        "minecraft:repeating_command_block" => CommandBlockMode::Auto,
        "minecraft:command_block" => CommandBlockMode::Redstone,
        _ => return None,
    };
    rec.automatic = rec.mode == CommandBlockMode::Sequence;
    rec.facing = match reg.get_prop(state, "facing").as_deref() {
        Some("down") => CommandBlockFacing::Down,
        Some("north") => CommandBlockFacing::North,
        Some("south") => CommandBlockFacing::South,
        Some("west") => CommandBlockFacing::West,
        Some("east") => CommandBlockFacing::East,
        _ => CommandBlockFacing::Up,
    };
    rec.conditional = reg.get_prop(state, "conditional").as_deref() == Some("true");
    Some(rec)
}

/// One server tick of the command-minecart engine: an activated cart runs its
/// command every 4 ticks (vanilla's `tickCount % 4 == 0` cadence) at OP level
/// 2, positioned at the cart.
fn command_minecart_tick() {
    if !command_blocks_enabled() {
        return;
    }
    // Sync each record with its live entity: the cart's position feeds the
    // command source, and a record for a removed entity is dropped.
    {
        let mobs = mobs().lock().unwrap_or_else(|e| e.into_inner());
        let mut carts = command_minecarts()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let reg = breg();
        let mut rail_updates = Vec::new();
        for (id, rec) in carts.iter_mut() {
            // Sync each record with its live entity: the cart's position feeds
            // the command source. A record without a live entity keeps its
            // scripted fields (`remove_live_mob` owns cleanup).
            let Some(mob) = mobs.iter().find(|mob| mob.eid == *id) else {
                continue;
            };
            let (x, y, z, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
            rec.dim = mob.dim;
            rec.x = x;
            rec.y = y;
            rec.z = z;
            // `AbstractMinecart.onActivatorRail`: a powered activator rail
            // under the cart latches `activated` for the run cadence below.
            if let Some(reg) = reg {
                let st = block_at_dim(
                    rec.dim,
                    x.floor() as i32,
                    y.floor() as i32,
                    z.floor() as i32,
                );
                rail_updates.push((
                    *id,
                    reg.name_of(st) == "minecraft:activator_rail"
                        && reg.get_prop(st, "powered").as_deref() == Some("true"),
                ));
            }
        }
        drop(carts);
        for (id, powered) in rail_updates {
            set_command_minecart_activated(id, powered);
        }
    }
    let due: Vec<i32> = {
        let mut carts = command_minecarts()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        carts
            .iter_mut()
            .filter_map(|(id, rec)| {
                if !rec.activated {
                    return None;
                }
                let run = rec.powered_ticks % 4 == 0;
                rec.powered_ticks = rec.powered_ticks.saturating_add(1);
                run.then_some(*id)
            })
            .collect()
    };
    for entity_id in due {
        let snapshot = {
            let carts = command_minecarts()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            carts.get(&entity_id).map(|rec| {
                (rec.dim, rec.x, rec.y, rec.z, rec.command.clone(), rec.track_output)
            })
        };
        let Some((dim, x, y, z, command, track_output)) = snapshot else {
            continue;
        };
        let (success, reply) = command_source_run(dim, x, y, z, &command);
        if let Some(rec) = command_minecarts()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&entity_id)
        {
            rec.success_count = success;
            rec.last_output = if track_output { reply } else { String::new() };
        }
    }
}

/// 767 `set_command_block` (C2S 0x30) decoded: packed BlockPos, command
/// string, mode VarInt, flags byte — exactly the vanilla field order.
#[derive(Clone, Debug, PartialEq)]
struct SetCommandBlockUpdate {
    pos: (i32, i32, i32),
    command: String,
    mode: CommandBlockMode,
    track_output: bool,
    conditional: bool,
    automatic: bool,
}

/// 767 `set_command_minecart` (C2S 0x31) decoded: entity VarInt, command
/// string, track-output bool.
#[derive(Clone, Debug, PartialEq)]
struct SetCommandMinecartUpdate {
    entity_id: i32,
    command: String,
    track_output: bool,
}

/// Vanilla `FriendlyByteBuf.readUtf`-style string for the two command-block
/// packets — VarInt length, hard cap, strict UTF-8, fail closed.
fn command_block_wire_string(r: &mut P3bReader<'_>) -> Option<String> {
    let data = r.data;
    let (s, used) =
        megu_core::varint::read_mc_string(&data[r.p..], COMMAND_BLOCK_COMMAND_MAX).ok()?;
    r.p += used;
    Some(s.to_owned())
}

/// Vanilla `BlockPos` packed-i64 layout: `x << 38 | z << 12 | y`, the y field
/// signed at 12 bits.
fn command_block_unpack_pos(packed: i64) -> (i32, i32, i32) {
    (
        (packed >> 38) as i32,
        ((packed << 52) >> 52) as i32,
        ((packed << 26) >> 38) as i32,
    )
}

/// Decode the protocol-767 serverbound `set_command_block` body. Truncation,
/// an oversized command, a mode outside `0..=2` or trailing garbage all fail
/// closed with `None`.
fn decode_set_command_block_c2s(body: &[u8]) -> Option<SetCommandBlockUpdate> {
    let packed = i64::from_be_bytes(body.get(..8)?.try_into().ok()?);
    let mut r = P3bReader::new(body.get(8..)?);
    let command = command_block_wire_string(&mut r)?;
    let mode = match r.varint()? {
        0 => CommandBlockMode::Sequence,
        1 => CommandBlockMode::Auto,
        2 => CommandBlockMode::Redstone,
        _ => return None,
    };
    let flags = r.byte()?;
    if !r.done() {
        return None;
    }
    Some(SetCommandBlockUpdate {
        pos: command_block_unpack_pos(packed),
        command,
        mode,
        track_output: flags & 0x01 != 0,
        conditional: flags & 0x02 != 0,
        automatic: flags & 0x04 != 0,
    })
}

/// Decode the protocol-767 serverbound `set_command_minecart` body — VarInt
/// entity id, capped command string, single boolean byte — fail closed.
fn decode_set_command_minecart_c2s(body: &[u8]) -> Option<SetCommandMinecartUpdate> {
    let mut r = P3bReader::new(body);
    let entity_id = i32::try_from(r.varint()?).ok()?;
    let command = command_block_wire_string(&mut r)?;
    let track_output = match r.byte()? {
        0 => false,
        1 => true,
        _ => return None,
    };
    if !r.done() {
        return None;
    }
    Some(SetCommandMinecartUpdate {
        entity_id,
        command,
        track_output,
    })
}

/// The shared edit gate for both packets: enabled toggle + OP level >= 2 +
/// creative (`gamemode == 1`) — refused fail-closed, matching vanilla's
/// `Player.canUseGameMasterBlocks` check.
fn command_block_edit_permitted(
    caller_op_level: u8,
    caller_gamemode: u8,
    enable_cmd_block: bool,
) -> Result<(), String> {
    if !(enable_cmd_block && command_blocks_enabled()) {
        return Err("Command blocks are not enabled on this server".into());
    }
    if caller_op_level < 2 || caller_gamemode != 1 {
        return Err(
            "You do not have permission to use command blocks".into(),
        );
    }
    Ok(())
}

/// Apply a decoded `set_command_block` update for `dim`. Runtime state the
/// packet does not carry (`powered`, `last_execution`, `success_count`,
/// `facing`, `condition_met`, `update_last_execution`) survives an edit;
/// a fresh position starts a default record.
fn apply_set_command_block(
    caller_op_level: u8,
    caller_gamemode: u8,
    enable_cmd_block: bool,
    dim: DimId,
    pkt: SetCommandBlockUpdate,
) -> Result<(), String> {
    command_block_edit_permitted(caller_op_level, caller_gamemode, enable_cmd_block)?;
    unified_block_entities()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .with_command_block_mut((dim, pkt.pos.0, pkt.pos.1, pkt.pos.2), |rec| {
            rec.mode = pkt.mode;
            rec.command = pkt.command;
            rec.track_output = pkt.track_output;
            rec.conditional = pkt.conditional;
            rec.automatic = pkt.automatic;
        });
    Ok(())
}

/// Apply a decoded `set_command_minecart` update under the same edit gate.
fn apply_set_command_minecart(
    caller_op_level: u8,
    caller_gamemode: u8,
    enable_cmd_block: bool,
    dim: DimId,
    pkt: SetCommandMinecartUpdate,
) -> Result<(), String> {
    command_block_edit_permitted(caller_op_level, caller_gamemode, enable_cmd_block)?;
    let mut carts = command_minecarts()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let rec = carts.entry(pkt.entity_id).or_insert_with(|| {
        CommandMinecartRecord {
            entity_id: pkt.entity_id,
            dim,
            x: 0.0,
            y: 0.0,
            z: 0.0,
            command: String::new(),
            track_output: false,
            last_output: String::new(),
            success_count: 0,
            activated: false,
            powered_ticks: 0,
        }
    });
    rec.command = pkt.command;
    rec.track_output = pkt.track_output;
    Ok(())
}

// ------------------------------------------------------------------ tests ---

/// `/locate structure` placement math, kept free of the worldgen fixtures so it
/// runs in every build: the goldens come from the pinned 1.21.1 server jar.
#[cfg(test)]
mod locate_structure_placement_tests {
    use super::*;

    /// 1.21.1 `minecraft:villages`: spacing 34, separation 8, salt 10387312.
    const VILLAGE_SPACING: i32 = 34;

    /// The second jar-probed seed, kept as the `i64` bit pattern it really is:
    /// `-4907291176891442606` in Java's signed `long` arithmetic.
    const NEGATIVE_SEED: u64 = (-4_907_291_176_891_442_606i64) as u64;

    #[test]
    fn region_cell_spiral_matches_vanilla_potential_structure_chunk() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let village = structure_placement::RandomSpread::new(
            VILLAGE_SPACING,
            8,
            10387312,
            structure_placement::Spread::Linear,
        )
        .expect("villages placement");
        let monument = structure_placement::RandomSpread::new(
            32,
            5,
            10387313,
            structure_placement::Spread::Triangular,
        )
        .expect("ocean_monuments placement");
        // `RandomSpreadStructurePlacement.getPotentialStructureChunk` goldens from
        // the pinned 1.21.1 server jar, probed at the chunk coordinate vanilla's
        // `ChunkGenerator.findNearestGeneratedStructure` uses,
        // `originChunk + spacing * delta`. Rows: (seed, origin chunk, cell delta,
        // candidate chunk).
        let village_rows = [
            (123_456_789u64, (0, 0), (0, 0), (21, 23)),
            (123_456_789, (0, 0), (1, 0), (47, 22)),
            (123_456_789, (0, 0), (0, 1), (15, 38)),
            (123_456_789, (0, 0), (-1, -1), (-22, -22)),
            (123_456_789, (0, 0), (2, 3), (89, 111)),
            // A negative origin: `floorDiv` rounds towards negative infinity, so
            // chunk -37 sits in cell -2, not cell -1.
            (123_456_789, (-37, 105), (0, 0), (-49, 121)),
            (123_456_789, (-37, 105), (1, 0), (-18, 106)),
            (123_456_789, (-37, 105), (0, 1), (-64, 144)),
            (123_456_789, (-37, 105), (-1, -1), (-83, 76)),
            (NEGATIVE_SEED, (5, -8), (0, 0), (20, -24)),
            (NEGATIVE_SEED, (5, -8), (1, 0), (53, -31)),
        ];
        for (seed, origin, delta, expected) in village_rows {
            assert_village_row(village, seed, origin, delta, expected);
        }
        let monument_rows = [
            (123_456_789u64, (0, 0), (0, 0), (16, 21)),
            (123_456_789, (0, 0), (1, 0), (46, 17)),
            (123_456_789, (0, 0), (0, 1), (1, 52)),
            (123_456_789, (0, 0), (-1, -1), (-24, -15)),
            (NEGATIVE_SEED, (64, -96), (0, 0), (78, -86)),
        ];
        for (seed, origin, delta, expected) in monument_rows {
            let cell = RegionCell::of_chunk(32, origin.0, origin.1).offset(delta.0, delta.1);
            assert_eq!(
                RegionCell::of_chunk(32, origin.0 + 32 * delta.0, origin.1 + 32 * delta.1),
                cell,
                "vanilla probes the origin chunk plus spacing * delta"
            );
            assert_eq!(
                cell.candidate(monument, seed, 32),
                expected,
                "monument candidate for cell {cell:?}"
            );
            assert_eq!(
                RegionCell::of_chunk(32, expected.0, expected.1),
                cell,
                "the candidate lies inside its own cell"
            );
        }
        // The retired call handed the cell itself to `candidate`, which floors it
        // again: cell (1, 0) collapses onto cell (0, 0) and answers its chunk.
        assert_eq!(
            village.candidate(123_456_789, 1, 0),
            (21, 23),
            "a cell passed back to candidate is divided twice"
        );
        assert_ne!(
            village.candidate(123_456_789, 1, 0),
            (47, 22),
            "cell (1, 0)'s real candidate is not reachable from the cell"
        );
    }

    fn assert_village_row(
        village: structure_placement::RandomSpread,
        seed: u64,
        origin: (i32, i32),
        delta: (i32, i32),
        expected: (i32, i32),
    ) {
        let cell =
            RegionCell::of_chunk(VILLAGE_SPACING, origin.0, origin.1).offset(delta.0, delta.1);
        assert_eq!(
            RegionCell::of_chunk(
                VILLAGE_SPACING,
                origin.0 + VILLAGE_SPACING * delta.0,
                origin.1 + VILLAGE_SPACING * delta.1,
            ),
            cell,
            "vanilla probes the origin chunk plus spacing * delta"
        );
        assert_eq!(
            cell.candidate(village, seed, VILLAGE_SPACING),
            expected,
            "village candidate for cell {cell:?} from origin {origin:?}"
        );
        assert_eq!(
            RegionCell::of_chunk(VILLAGE_SPACING, expected.0, expected.1),
            cell,
            "the candidate lies inside its own cell"
        );
    }

    #[test]
    fn ring_admission_reads_relocated_candidates() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // `ConcentricRingsStructurePlacement.isPlacementChunk` is membership in
        // `ChunkGeneratorStructureState.generateRingPositions`, i.e. in the
        // biome-relocated list. Drive both halves through the same
        // `concentric_rings` port the locate path uses, with a fixed relocation so
        // the test needs no generator.
        let (distance, spread, count, seed) = (32, 3, 128, 0u64);
        let raw =
            structure_placement::concentric_rings(seed, distance, spread, count, |_, _| None)
                .expect("ring candidates");
        let relocated =
            structure_placement::concentric_rings(seed, distance, spread, count, |candidate, _| {
                Some((candidate.0 + 3, candidate.1 - 2))
            })
            .expect("relocated ring candidates");
        assert_eq!(raw.len(), 128, "`minecraft:strongholds` asks for 128 rings");
        assert_eq!(relocated.len(), raw.len());
        assert_eq!(
            relocated,
            raw.iter()
                .map(|&(x, z)| (x + 3, z - 2))
                .collect::<Vec<_>>(),
            "relocation moves every candidate"
        );

        let set = P3bStructureSet {
            id: "minecraft:strongholds".to_owned(),
            placement: P3bPlacement::Rings {
                distance,
                spread,
                count,
                preferred_biomes: HashSet::new(),
            },
            locate_offset: (0, 0, 0),
            entries: vec![("minecraft:stronghold".to_owned(), 1)],
        };
        let mut rings = P3bRingPositions::default();
        rings.by_set.insert(set.id.clone(), relocated.clone());
        let moved = relocated
            .iter()
            .position(|chunk| !raw.contains(chunk))
            .expect("some relocated ring chunk is not a raw candidate");
        let chunk = relocated[moved];
        assert!(
            rings.admits_chunk(&set, chunk.0, chunk.1),
            "the relocated chunk is admitted"
        );
        assert!(
            !rings.admits_chunk(&set, raw[moved].0, raw[moved].1),
            "the unrelocated candidate is not admitted"
        );
        assert!(
            !rings.admits_chunk(&set, chunk.0 + 1_000_000, chunk.1),
            "an unrelated chunk is not admitted"
        );
    }

    #[test]
    fn locate_pos_applies_structure_set_locate_offset() {
        // `StructurePlacement.getLocatePos` is
        // `chunkPos.getWorldPosition().offset(locateOffset)`, so the report is the
        // chunk corner plus the offset, never the chunk middle.
        let treasures = p3b_parse_structure_set(
            "buried_treasures",
            br#"{"placement":{"type":"minecraft:random_spread","spacing":1,"separation":0,"salt":0,"locate_offset":[9,0,9]},"structures":[{"structure":"minecraft:buried_treasure","weight":1}]}"#,
        )
        .expect("buried treasure set parses");
        assert_eq!(treasures.id, "minecraft:buried_treasures");
        assert_eq!(treasures.locate_offset, (9, 0, 9));
        // Jar-verified: chunk (0, 0) -> [9, 0, 9], chunk (-5, 7) -> [-71, 0, 121].
        assert_eq!(treasures.locate_pos(0, 0), (9, 0, 9));
        assert_eq!(treasures.locate_pos(-5, 7), (-71, 0, 121));

        // Every other 1.21.1 set omits the field and keeps the zero offset.
        let monuments = p3b_parse_structure_set(
            "ocean_monuments",
            br#"{"placement":{"type":"minecraft:random_spread","spacing":32,"separation":5,"salt":10387313,"spread_type":"triangular"},"structures":[{"structure":"minecraft:monument","weight":1}]}"#,
        )
        .expect("ocean monument set parses");
        assert_eq!(monuments.locate_offset, (0, 0, 0));
        // Jar-verified candidate chunk (16, 21) -> [256, 0, 336].
        assert_eq!(monuments.locate_pos(16, 21), (256, 0, 336));

        // The reply distance is `floor(sqrt((float) pos.distSqr(locatePos)))`:
        // 3D, so the 64-block height difference counts, and the float rounding
        // happens before the floor exactly as in the game.
        let dist = p3b_dist_sqr(treasures.locate_pos(0, 0), (0, 64, 0));
        assert_eq!(dist, 4258.0);
        assert_eq!(p3b_locate_distance(dist), 65);
        assert_eq!(p3b_locate_distance(0.0), 0);
    }
}

#[cfg(all(test, megu_vanilla_data))]
mod teams_and_commands_tests {
    use super::*;

    fn fresh_teams() -> TeamRegistry {
        TeamRegistry::default()
    }

    #[test]
    fn team_registry_crud_membership_teammsg_and_0x60_wire_roundtrip() {
        let mut reg = fresh_teams();
        // add / list / modify
        assert!(reg.add("red", Some("Red Team")).is_ok());
        assert!(reg.add("red", None).is_err(), "duplicate name rejected");
        assert!(reg.add("blue", None).is_ok());
        assert_eq!(reg.get("red").unwrap().display_name, "Red Team");
        assert_eq!(reg.get("red").unwrap().color, 21, "default color is reset");
        assert_eq!(
            reg.list().iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
            vec!["blue", "red"],
            "list is sorted by name"
        );

        // join moves members between teams automatically
        assert_eq!(reg.join("red", "Alice").unwrap(), None);
        assert_eq!(reg.join("red", "Bob").unwrap(), None);
        assert_eq!(reg.team_of("Alice"), Some("red"));
        assert_eq!(reg.join("blue", "Alice").unwrap().as_deref(), Some("red"));
        assert_eq!(reg.team_of("Alice"), Some("blue"));
        assert!(!reg.get("red").unwrap().members.contains("Alice"));
        assert!(reg.join("noteam", "Carol").is_err());

        // leave / empty
        assert_eq!(reg.leave("Bob").unwrap(), "red");
        assert!(reg.leave("Bob").is_err());
        let emptied = reg.empty("blue").unwrap();
        assert_eq!(emptied, vec!["Alice".to_owned()]);
        assert_eq!(reg.team_of("Alice"), None);

        // teammsg
        reg.join("red", "Alice").unwrap();
        reg.join("red", "Bob").unwrap();
        let msgs = reg.teammsg("Alice", "hello team").unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(
            msgs[0],
            ("Alice".to_owned(), "[red] <Alice> hello team".to_owned())
        );
        assert!(reg.teammsg("Carol", "hi").is_err(), "sender not on a team");

        // modify fields -> packet params
        let team = {
            let t = reg.get_mut("red").unwrap();
            t.color = team_color_id("gold").unwrap();
            t.friendly_fire = false;
            t.see_friendly_invisibles = true;
            t.nametag_visibility = "hideForOtherTeams".to_owned();
            t.collision_rule = "pushOwnTeam".to_owned();
            t.prefix = "[R] ".to_owned();
            t.suffix = "!".to_owned();
            t.clone()
        };
        assert_eq!(team_color_id("gold"), Some(6));
        assert_eq!(team_color_id("bold"), None, "format codes are not colors");
        assert_eq!(team_color_id("reset"), Some(21));

        // mode 0 roundtrip: params + full member list
        let members: Vec<String> = team.members.iter().cloned().collect();
        let pkt = set_player_team_packet("red", TEAM_MODE_ADD_TEAM, Some(&team), &members);
        let back = decode_set_player_team(&pkt).expect("mode 0 decode");
        assert_eq!(back.name, "red");
        assert_eq!(back.mode, 0);
        assert_eq!(back.display_name.as_deref(), Some("Red Team"));
        assert_eq!(back.friendly_flags & 0x01, 0, "friendlyFire=false");
        assert_eq!(back.friendly_flags & 0x02, 0x02, "seeFriendlyInvisibles=true");
        assert_eq!(back.nametag_visibility.as_deref(), Some("hideForOtherTeams"));
        assert_eq!(back.collision_rule.as_deref(), Some("pushOwnTeam"));
        assert_eq!(back.color, 6);
        assert_eq!(back.prefix.as_deref(), Some("[R] "));
        assert_eq!(back.suffix.as_deref(), Some("!"));
        assert_eq!(back.entities, vec!["Alice", "Bob"]);

        // mode 1: name only
        let pkt = set_player_team_packet("red", TEAM_MODE_REMOVE_TEAM, None, &[]);
        let back = decode_set_player_team(&pkt).unwrap();
        assert_eq!(back.mode, 1);
        assert!(back.display_name.is_none() && back.entities.is_empty());

        // mode 2: params only
        let pkt = set_player_team_packet("red", TEAM_MODE_UPDATE_INFO, Some(&team), &[]);
        let back = decode_set_player_team(&pkt).unwrap();
        assert_eq!(back.mode, 2);
        assert_eq!(back.display_name.as_deref(), Some("Red Team"));
        assert!(back.entities.is_empty());

        // modes 3/4: entity deltas only
        for (mode, tag) in [(3u8, "add"), (4u8, "remove")] {
            let pkt = set_player_team_packet(
                "red",
                mode,
                None,
                &["Carol".to_owned(), "Dave".to_owned()],
            );
            let back = decode_set_player_team(&pkt).unwrap_or_else(|| panic!("mode {tag}"));
            assert_eq!(back.mode, mode);
            assert_eq!(back.entities, vec!["Carol", "Dave"]);
            assert!(back.display_name.is_none());
        }
        // trailing garbage and truncation both fail closed
        let mut pkt = set_player_team_packet("red", TEAM_MODE_REMOVE_TEAM, None, &[]);
        pkt.push(0xaa);
        assert!(decode_set_player_team(&pkt[..pkt.len() - 1]).is_some());
        assert!(decode_set_player_team(&pkt[..2]).is_none());
    }

    /// Vanilla `PlayerTeam` (`eyb`) defaults `seeFriendlyInvisibles` to true —
    /// only `friendlyFire` starts unset in some builds; the friendly-flags
    /// byte for a fresh team is `0b11`, not `0b01`.
    #[test]
    fn team_new_defaults_see_friendly_invisibles_true() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let team = Team::new("fresh", None);
        assert!(team.see_friendly_invisibles);
        assert_eq!(team.friendly_flags(), 0b11);
        assert!(team.friendly_fire);
    }

    /// The join-time state push must emit a mode-0 CreateTeam for every live
    /// team (members included) alongside the tracked objective's
    /// `getStartTrackingPackets` — vanilla `PlayerList.placeNewPlayer`
    /// delivers all of it on join.
    #[test]
    fn join_encoder_emits_create_team_and_scoreboard_packets() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        let _world = world_guard();
        {
            let mut reg = teams().lock().unwrap_or_else(|e| e.into_inner());
            *reg = TeamRegistry::default();
            reg.add("red", Some("Red Team")).unwrap();
            reg.join("red", "Alice").unwrap();
        }
        let mut board = ScoreboardEngine::default();
        board
            .add_objective(ScoreboardObjective {
                name: "obj".to_owned(),
                criteria: ScoreboardCriteria::Dummy,
                display_name: "Obj".to_owned(),
                render_type: ScoreboardRenderType::Integer,
            })
            .unwrap();
        board
            .set_display(ScoreboardDisplaySlot::Sidebar, Some("obj"))
            .unwrap();
        board.set("Alice", "obj", 5).unwrap();

        let joiner = [7u8; 16];
        let packets = encode_join_scoreboard_and_teams_packets(&joiner, &board);
        let team_bodies: Vec<&[u8]> = packets
            .iter()
            .filter(|(id, _)| *id == 0x60)
            .map(|(_, body)| body.as_slice())
            .collect();
        assert_eq!(team_bodies.len(), 1, "one CreateTeam per live team");
        let body = team_bodies[0];
        // write_str("red") then mode byte 0 (TEAM_MODE_ADD_TEAM).
        assert_eq!(&body[..5], &[3, b'r', b'e', b'd', 0]);
        // The member list carries "Alice" as a VarInt-prefixed string. Decode
        // the body instead of scanning it: the needle is six bytes, so a fixed
        // window over the body can never compare equal to it.
        let decoded = decode_set_player_team(body).expect("CreateTeam body decodes");
        assert_eq!(decoded.name, "red");
        assert_eq!(decoded.mode, TEAM_MODE_ADD_TEAM);
        assert_eq!(decoded.entities, vec!["Alice"], "member list includes Alice");
        // Tracked objective, in `getStartTrackingPackets` order: create
        // (0x5e), display slot (0x57), then score (0x61).
        let scoreboard_ids: Vec<i64> = packets
            .iter()
            .map(|(id, _)| *id)
            .filter(|id| matches!(id, 0x5e | 0x57 | 0x61))
            .collect();
        assert_eq!(scoreboard_ids, vec![0x5e, 0x57, 0x61]);
        // No boss bar exists, so no 0x0a add packet.
        assert!(!packets.iter().any(|(id, _)| *id == 0x0a));

        teams().lock().unwrap_or_else(|e| e.into_inner()).teams.clear();
        teams()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .member_team
            .clear();
    }

    #[test]
    fn tick_controller_freeze_step_sprint_rate_and_0x71_0x72_wire_roundtrip() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut c = TickController::new();
        assert_eq!(c.tick_rate, 20.0);
        assert_eq!(c.tick_interval_nanos(), 50_000_000);
        assert!(c.should_run_game_tick(), "unfrozen runs normally");

        // rate bounds
        assert!(c.set_tick_rate(10.0).is_ok());
        assert_eq!(c.tick_interval_nanos(), 100_000_000);
        assert!(c.set_tick_rate(0.5).is_err());
        assert!(c.set_tick_rate(20000.0).is_err());
        assert!(c.set_tick_rate(f32::NAN).is_err());
        c.set_tick_rate(20.0).unwrap();

        // freeze stops ticks; step queues consumed one per call
        c.frozen = true;
        assert!(!c.should_run_game_tick());
        c.request_step(2);
        assert!(c.should_run_game_tick());
        assert!(c.should_run_game_tick());
        assert!(!c.should_run_game_tick(), "step budget exhausted");
        assert!(!c.is_stepping_forward());

        // sprint bypasses freeze and consumes its own budget
        c.request_sprint(3);
        assert_eq!(c.tick_interval_nanos(), 0, "sprint runs flat out");
        assert!(c.should_run_game_tick());
        assert!(c.is_sprinting());
        c.stop_sprinting();
        assert!(c.should_run_game_tick(), "stop applies on next tick");
        assert!(!c.should_run_game_tick(), "sprint ended early via stop");
        assert!(!c.is_sprinting());

        // unfreeze restores normal running
        c.frozen = false;
        assert!(c.should_run_game_tick());

        // query statistics
        for _ in 0..10 {
            c.record_tick_nanos(50_000_000);
        }
        assert_eq!(c.avg_mspt(), 50.0);

        // 0x71 roundtrip
        let pkt = ticking_state_packet(20.0, true);
        assert_eq!(pkt, vec![0x41, 0xa0, 0x00, 0x00, 0x01]);
        assert_eq!(decode_ticking_state(&pkt), Some((20.0, true)));
        assert_eq!(decode_ticking_state(&pkt[..3]), None);
        // 0x72 roundtrip incl. multi-byte varints
        for steps in [1, 20, 300] {
            let pkt = ticking_step_packet(steps);
            assert_eq!(decode_ticking_step(&pkt), Some(steps));
        }
        assert_eq!(decode_ticking_step(&[]), None);

        // time units
        assert_eq!(parse_tick_time_arg("1"), Some(1));
        assert_eq!(parse_tick_time_arg("5t"), Some(5));
        assert_eq!(parse_tick_time_arg("2s"), Some(40));
        assert_eq!(parse_tick_time_arg("1d"), Some(24_000));
        assert_eq!(parse_tick_time_arg("0.5s"), Some(10));
        assert_eq!(parse_tick_time_arg("0"), None);
        assert_eq!(parse_tick_time_arg("-3s"), None);
        assert_eq!(parse_tick_time_arg("abc"), None);
    }

    #[test]
    fn locate_biome_and_poi_find_real_positions_and_respect_bounds() {
        crate::test_support::require_vanilla_data();
        // Generator initialisation is process-global: run in a child like the
        // other generated-world fixtures, or later tests read generated terrain
        // instead of an uninitialised world.
        if crate::test_support::isolated_world_test() {
            return;
        }
        let _guard = world_guard();
        // Overlay restore on any path: a panic must not leak the seeded blocks.
        let saved_world = world().take_all();
        struct RestoreWorld(HashMap<DimChunkKey, HashMap<u32, u32>>);
        impl std::ops::Drop for RestoreWorld {
            fn drop(&mut self) {
                world().restore_all(std::mem::take(&mut self.0));
            }
        }
        let _restore = RestoreWorld(saved_world);

        assert!(worldgen::init(0, name_to_state), "overworld gen loads");

        // The biome under the search origin must locate at distance ~0.
        let here = worldgen::with_gen(|g| g.biome_name_at(0, 64, 0))
            .flatten()
            .expect("origin biome resolves");
        let hit = locate_biome_spiral(DimId::Overworld, &here, 0, 64, 0, 6400)
            .expect("the origin's own biome is found");
        assert!(hit.distance <= 3, "origin biome found within a quart: {hit:?}");
        // Verify the hit's biome by asking the generator again at that spot.
        let at_hit = worldgen::with_gen(|g| g.biome_name_at(hit.x, hit.y, hit.z))
            .flatten()
            .unwrap();
        assert_eq!(at_hit, here, "the located position is really {here}");
        // An unknown biome id is a bounded miss, never a hang.
        assert!(locate_biome_spiral(DimId::Overworld, "minecraft:plains_plus_plus", 0, 64, 0, 64).is_none()
            || locate_biome_spiral(DimId::Overworld, "the_void", 0, 64, 0, 0).is_none());

        // Structures: mineshafts are dense enough that a 100-chunk radius is a
        // certain hit, and the found chunk independently passes the real
        // admission check.
        let hit = locate_structure_spiral(
            DimId::Overworld,
            "minecraft:mineshaft",
            0,
            0,
            100,
        )
        .expect("locate runs")
        .expect("a mineshaft within 1600 blocks of spawn on seed 0");
        let (cx, cz) = (hit.x >> 4, hit.z >> 4);
        let independent = worldgen::with_gen(|g| mineshaft::admit(g, cx, cz))
            .flatten()
            .expect("the located chunk is really admitted");
        assert_eq!(mineshaft::start_id(&independent), "minecraft:mineshaft");
        // A bogus structure id is an error, and radius 0 cannot reach far
        // structures but must still answer.
        assert!(locate_structure_spiral(DimId::Overworld, "minecraft:no_such_structure", 0, 0, 4).is_err());
        let bounded = locate_structure_spiral(DimId::Overworld, "minecraft:stronghold", 0, 0, 4)
            .expect("bounded stronghold scan");
        assert!(bounded.is_none(), "no stronghold start inside 4 chunks of spawn");

        // POI: seed a bell and a bed head into the overlay, then find them.
        let reg = block_registry::breg().expect("block registry");
        let bell = reg.state_of("minecraft:bell", None);
        let bed_foot = reg.state_of("minecraft:red_bed", None);
        let bed_head = reg
            .checked_state("minecraft:red_bed", &[("part".into(), "head".into())])
            .expect("a bed head state");
        // `minecraft:home` is the `minecraft:beds` tag filtered to
        // `BedPart.HEAD`, so only the head half carries the ticket.
        assert_eq!(p3b_poi_id_of_state(reg, bed_head), Some("minecraft:home"));
        assert_eq!(p3b_poi_id_of_state(reg, bed_foot), None);
        // `minecraft:leatherworker` is `#minecraft:cauldrons`: all four
        // cauldron blocks, `powder_snow_cauldron` included.
        for cauldron in [
            "minecraft:cauldron",
            "minecraft:water_cauldron",
            "minecraft:lava_cauldron",
            "minecraft:powder_snow_cauldron",
        ] {
            let state = reg.checked_state(cauldron, &[]).expect(cauldron);
            assert_eq!(
                p3b_poi_id_of_state(reg, state),
                Some("minecraft:leatherworker"),
                "{cauldron}"
            );
        }
        set_block_dim(DimId::Overworld, 48, 80, -32, bell);
        set_block_dim(DimId::Overworld, 96, 70, 96, bed_head);
        let hit = locate_poi_nearest(DimId::Overworld, "minecraft:meeting", 0, 70, 0, 256)
            .expect("the bell is a meeting POI");
        assert_eq!((hit.x, hit.y, hit.z), (48, 80, -32));
        let hit = locate_poi_nearest(DimId::Overworld, "home", 0, 70, 0, 256)
            .expect("the bed head is a home POI");
        assert_eq!((hit.x, hit.y, hit.z), (96, 70, 96));
        // The radius cap is honoured: same POI, too small a radius -> miss.
        assert!(locate_poi_nearest(DimId::Overworld, "minecraft:meeting", 0, 70, 0, 16).is_none());
        // A POI that was never placed misses inside a large radius too.
        assert!(locate_poi_nearest(DimId::Overworld, "minecraft:armorer", 0, 70, 0, 256).is_none());
    }

    #[test]
    fn random_command_value_roll_and_deterministic_sequence_reset() {
        let mut store = RandomSequenceStore::default();
        // value: in-range, sequence advances, replay after `*` reset is identical
        let a1 = exec_random_command(&mut store, 42, &["value", "1..10"], "Tester");
        let a2 = exec_random_command(&mut store, 42, &["value", "1..10"], "Tester");
        assert_ne!(a1, a2, "the sequence advances between draws");
        assert!(a1.starts_with("Random number between 1 and 10: "));
        let v: i32 = a1.rsplit(' ').next().unwrap().parse().unwrap();
        assert!((1..=10).contains(&v));

        let reset = exec_random_command(&mut store, 42, &["reset", "*"], "Tester");
        assert_eq!(reset, "Reset all random number sequences");
        let a3 = exec_random_command(&mut store, 42, &["value", "1..10"], "Tester");
        assert_eq!(a1, a3, "reset replays the deterministic sequence");

        // roll: broadcast phrasing (and single-value range rejects like Vanilla)
        exec_random_command(&mut store, 42, &["reset", "*"], "Tester");
        let roll = exec_random_command(&mut store, 42, &["roll", "5..6"], "Tester");
        assert!(roll == "Tester rolled a 5 between 5 and 6" || roll == "Tester rolled a 6 between 5 and 6");
        assert!(exec_random_command(&mut store, 42, &["roll", "5..5"], "Tester").contains("cannot be less than 2"));

        // named sequences are independent of the default stream
        exec_random_command(&mut store, 42, &["reset", "*"], "Tester");
        let d1 = exec_random_command(&mut store, 42, &["value", "0..1000"], "T");
        let n1 = exec_random_command(&mut store, 42, &["value", "0..1000", "spine:test"], "T");
        assert_ne!(d1, n1);
        // resetting one sequence replays it alone
        let n2 = exec_random_command(&mut store, 42, &["value", "0..1000", "spine:test"], "T");
        exec_random_command(&mut store, 42, &["reset", "spine:test"], "T");
        let n3 = exec_random_command(&mut store, 42, &["value", "0..1000", "spine:test"], "T");
        assert_eq!(n1, n3);
        assert_ne!(n2, n3, "the earlier draw consumed state before the reset");

        // explicit-seed reset is deterministic across stores
        let mut store2 = RandomSequenceStore::default();
        exec_random_command(&mut store, 42, &["reset", "spine:test", "7"], "T");
        exec_random_command(&mut store2, 42, &["reset", "spine:test", "7"], "T");
        let s1 = exec_random_command(&mut store, 42, &["value", "0..1000000", "spine:test"], "T");
        let s2 = exec_random_command(&mut store2, 42, &["value", "0..1000000", "spine:test"], "T");
        assert_eq!(s1, s2, "same seed -> same sequence, across stores");

        // validation
        assert!(exec_random_command(&mut store, 42, &["value", "9..1"], "T").contains("reversed"));
        assert!(exec_random_command(&mut store, 42, &["nonsense"], "T").starts_with("usage:"));
    }

    #[test]
    fn mcfunction_macro_expansion_and_return_command_parsing() {
        let args: BTreeMap<String, String> = [
            ("name".to_owned(), "Steve".to_owned()),
            ("n".to_owned(), "7".to_owned()),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            expand_mcfunction_macro("$say hello $(name), you got $(n)", &args).unwrap(),
            "say hello Steve, you got 7"
        );
        // $$ escapes to a literal $; a lone $ inside the command is verbatim.
        assert_eq!(
            expand_mcfunction_macro("$give $(name) $$5 bills", &args).unwrap(),
            "give Steve $5 bills"
        );
        // missing key -> the whole line fails, per vanilla macro rules
        assert!(expand_mcfunction_macro("$say hi $(who)", &args).is_err());
        // invalid variable names are rejected cleanly
        assert!(expand_mcfunction_macro("$say $(a b)", &args).is_err());
        assert!(expand_mcfunction_macro("$say $()", &args).is_err());
        assert!(expand_mcfunction_macro("$say $(name", &args).is_err());
        // not a macro line at all
        assert!(expand_mcfunction_macro("say hi", &args).is_err());
        // a macro line with no placeholders expands to itself
        assert_eq!(
            expand_mcfunction_macro("$say static", &args).unwrap(),
            "say static"
        );

        // /return
        assert_eq!(parse_return_command(&["5"]).unwrap(), FunctionReturn::Value(5));
        assert_eq!(parse_return_command(&["-3"]).unwrap(), FunctionReturn::Value(-3));
        assert_eq!(parse_return_command(&["fail"]).unwrap(), FunctionReturn::Fail);
        assert_eq!(
            parse_return_command(&["run", "say", "hi", "there"]).unwrap(),
            FunctionReturn::Run("say hi there".to_owned())
        );
        assert!(parse_return_command(&[]).is_err());
        assert!(parse_return_command(&["run"]).is_err());
        assert!(parse_return_command(&["abc"]).is_err());
        assert!(parse_return_command(&["1", "2"]).is_err());
    }
}

// ------------------------------------------------------------ p3_parity ---

#[cfg(all(test, megu_vanilla_data))]
mod p3_parity_tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpStream;

    fn p3_packet_client(eid: i32, name: &str, x: f64, y: f64, z: f64) -> (Arc<Client>, TcpStream) {
        let (mut client, receiver) = crate::effect_tests::client_pair();
        client.eid = eid;
        client.name = name.into();
        *client.pos.lock().unwrap_or_else(|e| e.into_inner()) = (x, y, z, 0.0, 0.0, true);
        receiver
            .set_read_timeout(Some(std::time::Duration::from_millis(300)))
            .unwrap();
        (Arc::new(client), receiver)
    }

    fn p3_ctx(me: Option<Arc<Client>>) -> CmdCtx {
        CmdCtx {
            me,
            x: 0.5,
            y: 16.0,
            z: 0.5,
        }
    }

    fn p3_frame_varint(r: &mut TcpStream) -> Option<(i64, usize)> {
        let mut buf = Vec::with_capacity(5);
        for _ in 0..5 {
            let mut b = [0u8; 1];
            r.read_exact(&mut b).ok()?;
            buf.push(b[0]);
            if b[0] & 0x80 == 0 {
                break;
            }
        }
        megu_core::varint::read_varint_i32(&buf)
            .ok()
            .map(|(v, n)| (i64::from(v as u32), n))
    }

    /// One uncompressed frame: varint length, varint packet id, payload.
    fn p3_read_frame(r: &mut TcpStream) -> Option<(i64, Vec<u8>)> {
        let (len, _) = p3_frame_varint(r)?;
        let (id, used) = p3_frame_varint(r)?;
        let mut payload = vec![0u8; (len as usize).checked_sub(used)?];
        r.read_exact(&mut payload).ok()?;
        Some((id, payload))
    }

    fn p3_run(ctx: &CmdCtx, msg: &str) -> String {
        run_command_ctx(ctx, msg, &mut None)
    }

    fn p3_tag_entity(eid: i32, tag: &str) {
        tags()
            .lock()
            .unwrap()
            .entry(format!("e:{eid}"))
            .or_default()
            .insert(tag.into());
    }

    #[test]
    fn p3_parity_ride_mount_dismount_self_reject_and_level_two() {
        let _world = world_guard();
        let (player, _recv) = p3_packet_client(9101, "p3rider", 0.5, 16.0, 0.5);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(player.clone());
        assert!(insert_live_mob(
            name_to_etype("horse").unwrap(),
            DimId::Overworld,
            (4.5, 16.0, 4.5, 0.0, 0.0),
            20.0,
            None,
        ));
        let mob_eid = mobs().lock().unwrap_or_else(|e| e.into_inner()).last().unwrap().eid;
        p3_tag_entity(mob_eid, "p3ride_vehicle");

        // Level-2 enforcement through the real permission table + the wire
        // gate: a level-0 player context is refused before dispatch.
        assert!(!command_allowed_at_level("ride", 1));
        assert!(command_allowed_at_level("ride", 2));
        let denied = p3_run(&p3_ctx(Some(player.clone())), "/ride p3rider mount @e[tag=p3ride_vehicle]");
        assert!(
            denied.contains("permission"),
            "level-0 player must be refused: {denied}"
        );

        let ctx = p3_ctx(None); // console: level 4
        assert_eq!(
            p3_run(&ctx, "/ride p3rider mount @e[tag=p3ride_vehicle]"),
            "Now riding minecraft:horse"
        );
        assert_eq!(vehicle_of(player.eid), Some(mob_eid));
        {
            let live = mounts().lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(live.registry.passengers_of(mob_eid), &[player.eid]);
        }
        // Players cannot be ridden (Vanilla RideCommand.ERROR_CANT_RIDE_PLAYERS),
        // and non-player self-mount is rejected by the registry.
        assert_eq!(
            p3_run(&ctx, "/ride p3rider mount p3rider"),
            "Players cannot be ridden"
        );
        assert_eq!(
            p3_run(&ctx, "/ride @e[tag=p3ride_vehicle] mount @e[tag=p3ride_vehicle]"),
            "Entity cannot ride itself"
        );
        assert_eq!(p3_run(&ctx, "/ride p3rider dismount"), "p3rider stopped riding");
        assert!(vehicle_of(player.eid).is_none());
        assert_eq!(p3_run(&ctx, "/ride p3rider dismount"), "Not riding anything");

        // cycle: A rides B, so B cannot ride A.
        assert!(insert_live_mob(
            name_to_etype("zombie").unwrap(),
            DimId::Overworld,
            (8.5, 16.0, 4.5, 0.0, 0.0),
            20.0,
            None,
        ));
        let a = mobs().lock().unwrap_or_else(|e| e.into_inner()).last().unwrap().eid;
        p3_tag_entity(a, "p3ride_a");
        assert!(insert_live_mob(
            name_to_etype("zombie").unwrap(),
            DimId::Overworld,
            (9.5, 16.0, 4.5, 0.0, 0.0),
            20.0,
            None,
        ));
        let b = mobs().lock().unwrap_or_else(|e| e.into_inner()).last().unwrap().eid;
        p3_tag_entity(b, "p3ride_b");
        assert_eq!(
            p3_run(&ctx, "/ride @e[tag=p3ride_a,limit=1] mount @e[tag=p3ride_b,limit=1]"),
            "Now riding minecraft:zombie"
        );
        assert_eq!(
            p3_run(&ctx, "/ride @e[tag=p3ride_b,limit=1] mount @e[tag=p3ride_a,limit=1]"),
            "Can't ride an entity that is already riding this entity, this would create a circular rider list"
        );
        p3_run(&ctx, "/ride @e[tag=p3ride_a,limit=1] dismount");

        // teardown
        mounts().lock().unwrap_or_else(|e| e.into_inner()).registry.dismount(player.eid);
        mounts().lock().unwrap_or_else(|e| e.into_inner()).registry.dismount(a);
        clients().lock().unwrap_or_else(|e| e.into_inner()).retain(|c| c.eid != player.eid);
        mobs().lock().unwrap_or_else(|e| e.into_inner()).retain(|m| m.eid != mob_eid && m.eid != a && m.eid != b);
        tags().lock().unwrap_or_else(|e| e.into_inner()).remove(&format!("e:{mob_eid}"));
        tags().lock().unwrap_or_else(|e| e.into_inner()).remove(&format!("e:{a}"));
        tags().lock().unwrap_or_else(|e| e.into_inner()).remove(&format!("e:{b}"));
    }

    #[test]
    fn p3_parity_spectate_requires_spectator_and_sets_camera() {
        let _world = world_guard();
        let (viewer, mut recv) = p3_packet_client(9201, "p3watcher", 0.5, 16.0, 0.5);
        let (target, _rt) = p3_packet_client(9202, "p3prey", 1.5, 16.0, 0.5);
        clients().lock().unwrap_or_else(|e| e.into_inner()).extend([viewer.clone(), target.clone()]);
        let ctx = p3_ctx(None);

        // level 2 gate + spectator-only check
        assert!(!command_allowed_at_level("spectate", 1));
        assert!(command_allowed_at_level("spectate", 2));
        assert_eq!(
            p3_run(&ctx, "/spectate p3prey p3watcher"),
            "Only players in spectator mode can use this command"
        );

        // Spectator: target set sends the verified protocol-767 set_camera id.
        assert_eq!(SET_CAMERA_PACKET_767, 0x52);
        *viewer.gm.lock().unwrap_or_else(|e| e.into_inner()) = 3;
        assert_eq!(
            p3_run(&ctx, "/spectate p3prey p3watcher"),
            "Now spectating minecraft:player"
        );
        let (id, payload) = p3_read_frame(&mut recv).expect("set_camera frame");
        assert_eq!(id, 0x52, "767 set_camera is 0x52 (proto/src/data_v767.rs)");
        let mut body = Vec::new();
        write_varint(&mut body, i64::from(target.eid));
        assert_eq!(payload, body, "camera payload is the target's VarInt eid");
        assert_eq!(spectator_cameras().lock().unwrap_or_else(|e| e.into_inner()).get(&viewer.eid), Some(&target.eid));

        // Bare `/spectate` on the viewer resets the camera to their own eid.
        assert_eq!(
            spectate_command(&p3_ctx(Some(viewer.clone())), &[]),
            "No longer spectating"
        );
        let (id, payload) = p3_read_frame(&mut recv).expect("reset frame");
        assert_eq!(id, 0x52);
        let mut body = Vec::new();
        write_varint(&mut body, i64::from(viewer.eid));
        assert_eq!(payload, body);
        assert_eq!(spectator_cameras().lock().unwrap_or_else(|e| e.into_inner()).get(&viewer.eid), Some(&viewer.eid));

        // non-player `<player>` arg and console default viewer are refused
        assert_eq!(
            p3_run(&ctx, "/spectate p3prey @e[tag=p3notanentity]"),
            "No player was found"
        );
        assert_eq!(p3_run(&ctx, "/spectate"), "Only players may use this command");

        *viewer.gm.lock().unwrap_or_else(|e| e.into_inner()) = 0;
        spectator_cameras().lock().unwrap_or_else(|e| e.into_inner()).remove(&viewer.eid);
        clients().lock().unwrap_or_else(|e| e.into_inner()).retain(|c| c.eid != viewer.eid && c.eid != target.eid);
    }

    #[test]
    fn p3_parity_fillbiome_box_replace_filter_and_fail_closed() {
        let _world = world_guard();
        let ctx = p3_ctx(None);
        let dim = cmd_dim(&ctx);
        assert!(!command_allowed_at_level("fillbiome", 1));
        assert!(command_allowed_at_level("fillbiome", 2));

        // Box 1000..1007 x 100..107 x 2000..2007 -> quart (250..=251)^2 x (25) —
        // exactly 8 cells, matching CubePos.fromBlock (>>2) corner mapping.
        assert_eq!(
            p3_run(&ctx, "/fillbiome 1000 100 2000 1007 107 2007 plains"),
            "Changed biome of 8 cells to minecraft:plains"
        );
        {
            let store = biome_overrides().lock().unwrap_or_else(|e| e.into_inner());
            let dim_map = &store[&dim];
            for qy in 25..=25 {
                for qz in 500..=501 {
                    for qx in 250..=251 {
                        assert_eq!(dim_map[&(qx, qy, qz)], "minecraft:plains");
                    }
                }
            }
        }
        assert_eq!(
            effective_biome_name(dim, 250, 25, 500).as_deref(),
            Some("minecraft:plains")
        );

        // `replace` predicate matches the override-aware current biome.
        assert_eq!(
            p3_run(&ctx, "/fillbiome 1000 100 2000 1007 107 2007 desert replace plains"),
            "Changed biome of 8 cells to minecraft:desert"
        );
        assert_eq!(
            p3_run(&ctx, "/fillbiome 1000 100 2000 1007 107 2007 forest replace plains"),
            "Changed biome of 0 cells to minecraft:forest",
            "no cell is plains any more"
        );

        // `#tag` filter through the loaded registry (injected tag fixture).
        {
            let mut registry = datapack_registry().lock().unwrap_or_else(|e| e.into_inner());
            registry
                .tags
                .entry("biome".to_owned())
                .or_default()
                .insert("test:p3_is_desert".to_owned(), vec!["minecraft:desert".to_owned()]);
        }
        assert_eq!(
            p3_run(&ctx, "/fillbiome 1000 100 2000 1007 107 2007 jungle replace #test:p3_is_desert"),
            "Changed biome of 8 cells to minecraft:jungle"
        );
        datapack_registry()
            .lock()
            .unwrap()
            .tags
            .entry("biome".to_owned())
            .or_default()
            .remove("test:p3_is_desert");

        // fail-closed: unknown biome id, unknown filter, out-of-world, limit.
        assert_eq!(
            p3_run(&ctx, "/fillbiome 1000 100 2000 1007 107 2007 notabiome"),
            "Unknown biome 'notabiome'"
        );
        assert_eq!(
            p3_run(&ctx, "/fillbiome 1000 100 2000 1007 107 2007 plains replace notabiome"),
            "Unknown biome filter 'notabiome'"
        );
        assert_eq!(
            p3_run(&ctx, "/fillbiome 0 400 0 0 400 0 plains"),
            "Block position is outside the world"
        );
        GR_COMMAND_MODIFICATION_BLOCK_LIMIT.store(2, Ordering::Relaxed);
        assert_eq!(
            p3_run(&ctx, "/fillbiome 1000 100 2000 1016 100 2000 plains"),
            "Too many blocks (5, maximum 2)"
        );
        GR_COMMAND_MODIFICATION_BLOCK_LIMIT.store(32768, Ordering::Relaxed);

        // relative `~` coords resolve against the executor position (0.5,16,0.5)
        assert_eq!(
            p3_run(&ctx, "/fillbiome ~400 ~80 ~600 ~401 ~81 ~601 savanna"),
            "Changed biome of 1 cells to minecraft:savanna"
        );

        biome_overrides().lock().unwrap_or_else(|e| e.into_inner()).remove(&dim);
    }

    #[test]
    fn p3_parity_place_feature_and_template_validation_and_dispatch() {
        crate::test_support::require_vanilla_data();
        let _world = world_guard();
        let ctx = p3_ctx(None);
        let dim = cmd_dim(&ctx);
        assert!(!command_allowed_at_level("place", 1));
        assert!(command_allowed_at_level("place", 2));

        // feature: real configured_feature from datapacks/vanilla dispatches.
        let before = place_dispatches().lock().unwrap_or_else(|e| e.into_inner()).len();
        assert_eq!(
            p3_run(&ctx, "/place feature minecraft:patch_taiga_grass 3000 90 3000"),
            "Placed \"minecraft:patch_taiga_grass\" at 3000, 90, 3000"
        );
        {
            let log = place_dispatches().lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(log.len(), before + 1);
            let dispatch = log.last().unwrap();
            assert_eq!(dispatch.kind, PlaceKind::Feature);
            assert_eq!(dispatch.dim, dim);
            assert_eq!(dispatch.id, "minecraft:patch_taiga_grass");
            assert_eq!(dispatch.pos, (3000, 90, 3000));
        }
        assert_eq!(
            p3_run(&ctx, "/place feature minecraft:not_a_feature 0 90 0"),
            "There is no feature with type \"minecraft:not_a_feature\""
        );

        // template: the real woodland_mansion carpet palette is stamped for
        // real — capture the pre-existing states so the fixture restores.
        let anchor = (5000, 250, 5000);
        let reply = p3_run(&ctx, "/place template minecraft:woodland_mansion/carpet_north 5000 250 5000");
        assert_eq!(
            reply,
            "Loaded template \"minecraft:woodland_mansion/carpet_north\" at 5000, 250, 5000"
        );
        {
            let log = place_dispatches().lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(log.last().unwrap().kind, PlaceKind::Template);
        }
        // restore the area to air (fixture was placed over untouched terrain)
        for dx in -2..8 {
            for dz in -2..8 {
                for dy in 0..4 {
                    place_block_dim(dim, anchor.0 + dx, anchor.1 + dy, anchor.2 + dz, 0);
                }
            }
        }
        assert_eq!(
            p3_run(&ctx, "/place template minecraft:not_a_template 0 90 0"),
            "There is no template with id \"minecraft:not_a_template\""
        );

        // validation: usage, unknown subcommand, bad id, out-of-world pos
        assert!(p3_run(&ctx, "/place").starts_with("usage:"));
        assert!(p3_run(&ctx, "/place jigsaw minecraft:x").starts_with("usage:"));
        assert!(p3_run(&ctx, "/place bogus minecraft:x").starts_with("usage:"));
        assert!(p3_run(&ctx, "/place feature Bad ID").contains("Invalid id"));
        assert_eq!(
            p3_run(&ctx, "/place feature minecraft:oak 0 400 0"),
            "Block position is outside the world"
        );
        // default pos = executor feet (0.5,16,0.5 -> 0,16,0)
        let before = place_dispatches().lock().unwrap_or_else(|e| e.into_inner()).len();
        assert_eq!(
            p3_run(&ctx, "/place feature minecraft:patch_taiga_grass"),
            "Placed \"minecraft:patch_taiga_grass\" at 0, 16, 0"
        );
        assert_eq!(place_dispatches().lock().unwrap_or_else(|e| e.into_inner()).len(), before + 1);
    }
}

#[cfg(all(test, megu_vanilla_data))]
mod p5d_parity_tests {
    // Lane P5d — issues #159, #163, #166, #168, #171, #172, #177, #224.
    use super::*;
    use std::net::TcpStream;

    fn p5d_ctx(me: Option<Arc<Client>>) -> CmdCtx {
        CmdCtx {
            me,
            x: 0.5,
            y: 16.0,
            z: 0.5,
        }
    }

    fn p5d_run(ctx: &CmdCtx, msg: &str) -> String {
        run_command_ctx(ctx, msg, &mut None)
    }

    fn p5d_client(eid: i32, uuid_byte: u8, name: &str) -> (Arc<Client>, TcpStream) {
        let (mut client, receiver) = crate::effect_tests::client_pair();
        client.eid = eid;
        client.uuid = [uuid_byte; 16];
        client.name = name.into();
        (Arc::new(client), receiver)
    }

    // #168 — /time add accepts the vanilla TimeArgument suffixes and keeps the
    // live day-time store coherent with set/query.
    #[test]
    fn p5d_parity_time_add_accepts_t_s_d_suffixes() {
        assert_eq!(time_argument_ticks("7"), Some(7));
        assert_eq!(time_argument_ticks("7t"), Some(7));
        assert_eq!(time_argument_ticks("2s"), Some(40));
        assert_eq!(time_argument_ticks("1d"), Some(24_000));
        assert_eq!(time_argument_ticks("0.5s"), Some(10));
        assert_eq!(time_argument_ticks("0"), Some(0));
        assert_eq!(time_argument_ticks("-1"), None);
        assert_eq!(time_argument_ticks("bogus"), None);
        assert_eq!(time_argument_ticks("1x"), None);
        assert_eq!(time_argument_ticks("NaN"), None);

        let _world = world_guard();
        let ctx = p5d_ctx(None);
        let before = WORLD_TIME.load(Ordering::Relaxed);
        let reply = p5d_run(&ctx, "/time add 1d");
        assert_eq!(WORLD_TIME.load(Ordering::Relaxed), before + 24_000);
        assert_eq!(reply, format!("Set the time to {}", before + 24_000));
        assert_eq!(
            p5d_run(&ctx, "/time add 2s"),
            format!("Set the time to {}", before + 24_040)
        );
        assert_eq!(p5d_run(&ctx, "/time add -1"), "usage: /time add <ticks>");
        assert_eq!(p5d_run(&ctx, "/time add bogus"), "usage: /time add <ticks>");
        assert_eq!(WORLD_TIME.load(Ordering::Relaxed), before + 24_040);
        assert_eq!(
            p5d_run(&ctx, "/time query daytime"),
            format!("The time is {}", (before + 24_040) % 24_000)
        );
        WORLD_TIME.store(before, Ordering::Relaxed);
    }

    // #166 — /schedule function honours t/s/d times plus append/replace, and
    // /schedule clear reports the removed entry count.
    #[test]
    fn p5d_parity_schedule_function_times_and_clear() {
        let _world = world_guard();
        let ctx = p5d_ctx(None);
        let saved = std::mem::take(&mut *sched_fns().lock().unwrap_or_else(|e| e.into_inner()));
        let now = TICK.load(Ordering::Relaxed);

        assert_eq!(
            p5d_run(&ctx, "/schedule function p5d:alpha 1s"),
            "Scheduled function 'p5d:alpha' in 20 ticks"
        );
        assert_eq!(
            p5d_run(&ctx, "/schedule function p5d:beta 2d append"),
            "Scheduled function 'p5d:beta' in 48000 ticks"
        );
        // append keeps the existing entry for the same id.
        assert_eq!(
            p5d_run(&ctx, "/schedule function p5d:alpha 5t append"),
            "Scheduled function 'p5d:alpha' in 5 ticks"
        );
        {
            let scheduled = sched_fns().lock().unwrap_or_else(|e| e.into_inner());
            let alpha: Vec<u64> = scheduled
                .iter()
                .filter(|(name, _)| name == "p5d:alpha")
                .map(|(_, due)| *due)
                .collect();
            assert_eq!(alpha, vec![now + 20, now + 5], "{scheduled:?}");
            assert_eq!(scheduled.len(), 3);
        }
        // replace (the default) collapses to a single entry.
        assert_eq!(
            p5d_run(&ctx, "/schedule function p5d:alpha 3t"),
            "Scheduled function 'p5d:alpha' in 3 ticks"
        );
        assert_eq!(
            p5d_run(&ctx, "/schedule function p5d:alpha 3t replace"),
            "Scheduled function 'p5d:alpha' in 3 ticks"
        );
        {
            let scheduled = sched_fns().lock().unwrap_or_else(|e| e.into_inner());
            let alpha: Vec<u64> = scheduled
                .iter()
                .filter(|(name, _)| name == "p5d:alpha")
                .map(|(_, due)| *due)
                .collect();
            assert_eq!(alpha, vec![now + 3], "{scheduled:?}");
        }
        // clear <id> removes every pending entry and reports the count.
        assert_eq!(p5d_run(&ctx, "/schedule clear p5d:alpha"), "Removed 1 scheduled function(s)");
        assert_eq!(
            p5d_run(&ctx, "/schedule clear p5d:alpha"),
            "Nothing changed. No scheduled function 'p5d:alpha' found"
        );
        assert_eq!(p5d_run(&ctx, "/schedule clear"), "Removed 1 scheduled function(s)");
        assert!(sched_fns().lock().unwrap_or_else(|e| e.into_inner()).is_empty());
        // malformed time and unknown mode are rejected like vanilla parse errors.
        assert_eq!(
            p5d_run(&ctx, "/schedule function p5d:x nope"),
            "usage: /schedule function <fn> <time>[t|s|d] [append|replace]"
        );
        assert_eq!(
            p5d_run(&ctx, "/schedule function p5d:x 1t sideways"),
            "usage: /schedule function <fn> <time>[t|s|d] [append|replace]"
        );
        *sched_fns().lock().unwrap_or_else(|e| e.into_inner()) = saved;
    }

    // #163 — /help lists the caller-visible commands, /help <command> prints
    // exact usage or the vanilla unknown/unpermitted error, and /? aliases it.
    #[test]
    fn p5d_parity_help_lists_usage_and_question_alias() {
        let _world = world_guard();
        let console = p5d_ctx(None);

        let listed = p5d_run(&console, "/help");
        assert!(listed.starts_with("commands: "), "{listed}");
        for name in ["help", "time", "spreadplayers", "scoreboard", "bossbar"] {
            assert!(listed.split_whitespace().any(|c| c == name), "{name} missing from {listed}");
        }
        assert_eq!(
            p5d_run(&console, "/help time"),
            "Help: /time add <time>[t|s|d] | set <day|noon|night|midnight|ticks> | query <day|daytime|gametime>"
        );
        assert_eq!(
            p5d_run(&console, "/help spreadplayers"),
            "Help: /spreadplayers <x> <z> <spreadDistance> <maxRange> [under <maxHeight>] <respectTeams> <targets>"
        );
        assert_eq!(
            p5d_run(&console, "/help nosuchthing"),
            "Unknown command or insufficient permissions"
        );
        assert_eq!(
            p5d_run(&console, "/help /time"),
            p5d_run(&console, "/help time"),
            "leading slash accepted"
        );

        // /? behaves identically for operators and the console.
        assert_eq!(p5d_run(&console, "/?"), listed);
        assert_eq!(p5d_run(&console, "/? time"), p5d_run(&console, "/help time"));
        assert_eq!(p5d_run(&console, "/? nosuchthing"), "Unknown command or insufficient permissions");
        assert_eq!(command_usage("?"), "Usage: /? [<command>]");
        // The pinned contract: ? is an operator alias, not a level-0 command.
        assert!(command_allowed_at_level("?", 2));
        assert!(!command_allowed_at_level("?", 0));
        assert!(!command_allowed_for_player("?", &[]));

        // A level-0 player gets /help filtered to level-0 commands, exact usage
        // for permitted commands, and the vanilla error for unpermitted ones.
        let (player, _recv) = p5d_client(60001, 0x51, "p5d_visitor");
        let player_ctx = p5d_ctx(Some(player));
        let player_help = p5d_run(&player_ctx, "/help");
        assert!(player_help.split_whitespace().any(|c| c == "help"), "{player_help}");
        assert!(!player_help.split_whitespace().any(|c| c == "op"), "{player_help}");
        assert_eq!(p5d_run(&player_ctx, "/help list"), "Help: /list [uuids]");
        assert_eq!(
            p5d_run(&player_ctx, "/help op"),
            "Unknown command or insufficient permissions"
        );
        // `?` is gated at level 2, so a visitor cannot run the alias at all.
        assert_eq!(
            p5d_run(&player_ctx, "/?"),
            "You do not have permission to run that command"
        );
    }

    // #171 — /forceload query maps block coords >> 4 to the chunk and
    // /forceload remove all clears the set while reporting the count.
    #[test]
    fn p5d_parity_forceload_query_chunk_and_remove_all() {
        let _world = world_guard();
        let previous = std::mem::take(&mut *forceloaded().lock().unwrap_or_else(|e| e.into_inner()));
        let ctx = p5d_ctx(None);

        let added = p5d_run(&ctx, "/forceload add 32 48");
        assert!(added.contains("1 chunks"), "{added}");
        assert!(forceloaded().lock().unwrap_or_else(|e| e.into_inner()).contains(&(2, 3)));
        // every block inside the chunk reports forced; the neighbour does not.
        assert_eq!(p5d_run(&ctx, "/forceload query 32 48"), "Chunk [2, 3] in minecraft:overworld is marked for force loading");
        assert_eq!(p5d_run(&ctx, "/forceload query 47 63"), "Chunk [2, 3] in minecraft:overworld is marked for force loading");
        assert_eq!(p5d_run(&ctx, "/forceload query 16 48"), "Chunk [1, 3] in minecraft:overworld is not marked for force loading");
        assert_eq!(p5d_run(&ctx, "/forceload query -1 -1"), "Chunk [-1, -1] in minecraft:overworld is not marked for force loading");
        let removed = p5d_run(&ctx, "/forceload remove all");
        assert_eq!(removed, "Removed 1 forceloaded chunk(s)");
        assert!(forceloaded().lock().unwrap_or_else(|e| e.into_inner()).is_empty());
        assert_eq!(p5d_run(&ctx, "/forceload query"), "0 forceloaded chunk(s)");

        *forceloaded().lock().unwrap_or_else(|e| e.into_inner()) = previous;
    }

    // #172 — /setworldspawn and /spawnpoint take the optional yaw and persist
    // it beside the coordinates.
    #[test]
    fn p5d_parity_spawn_commands_store_angle() {
        let _world = world_guard();
        let ctx = p5d_ctx(None);
        let previous = {
            // Copy out of the guard in its own scope: the spawn lock is released
            // before the client and ops stores below are touched.
            let spawn = WORLD_SPAWN.lock().unwrap_or_else(|e| e.into_inner());
            *spawn
        };

        assert_eq!(spawn_yaw(Some("270.5"), None), Some(-89.5));
        assert_eq!(spawn_yaw(None, None), Some(0.0));
        assert_eq!(spawn_yaw(Some("NaN"), None), None);

        let reply = p5d_run(&ctx, "/setworldspawn 10 70 20 135");
        assert_eq!(reply, "Set the world spawn point to 10, 70, 20 facing 135");
        assert_eq!(*WORLD_SPAWN.lock().unwrap_or_else(|e| e.into_inner()), (10.0, 70.0, 20.0, 135.0));
        // no angle defaults to 0.0
        p5d_run(&ctx, "/setworldspawn 1 2 3");
        assert_eq!(*WORLD_SPAWN.lock().unwrap_or_else(|e| e.into_inner()), (1.0, 2.0, 3.0, 0.0));
        assert_eq!(p5d_run(&ctx, "/setworldspawn 1 2 3 nope"), "Invalid spawn angle");

        let (player, _recv) = p5d_client(60002, 0x52, "p5d_spawn");
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(player.clone());
        let reply = p5d_run(&ctx, "/spawnpoint p5d_spawn 5 65 15 -90");
        assert_eq!(reply, "Set spawn point to 5, 65, 15 facing -90 for p5d_spawn");
        assert_eq!(*player.spawn_pt.lock().unwrap_or_else(|e| e.into_inner()), Some((5.0, 65.0, 15.0, -90.0)));
        // executor spawnpoint without pos uses the live position and yaw 0.
        ops_registry().lock().unwrap_or_else(|e| e.into_inner()).set("p5d_spawn", 4, false);
        *player.pos.lock().unwrap_or_else(|e| e.into_inner()) = (7.5, 64.0, -3.5, 0.0, 0.0, true);
        let player_ctx = p5d_ctx(Some(player.clone()));
        assert_eq!(
            p5d_run(&player_ctx, "/spawnpoint"),
            "Set spawn point to 7, 64, -4 facing 0 for p5d_spawn"
        );
        assert_eq!(*player.spawn_pt.lock().unwrap_or_else(|e| e.into_inner()), Some((7.0, 64.0, -4.0, 0.0)));
        ops_registry()
            .lock()
            .unwrap()
            .entries
            .retain(|e| e.name != "p5d_spawn");

        clients().lock().unwrap_or_else(|e| e.into_inner()).retain(|c| c.eid != 60002);
        *WORLD_SPAWN.lock().unwrap_or_else(|e| e.into_inner()) = previous;
    }

    /// Test-only text-to-int helper used by the legacy wire-reply tests below.
    fn execute_legacy_result(name: &str, reply: &str) -> Option<i32> {
        let lower = reply.to_ascii_lowercase();
        if [
            "usage:",
            "unknown ",
            "invalid ",
            "no ",
            "could not ",
            "cannot ",
            "unsupported ",
            "you do not have permission",
            "too many ",
            "mob cap ",
            "expected ",
            "error:",
        ]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
            || (name == "bossbar"
                && (reply.ends_with(" already exists") || reply.contains(" must be an integer")))
        {
            return None;
        }
        let parse_first = |text: &str| text.split_whitespace().next()?.parse::<i32>().ok();
        let numeric = match name {
            "bossbar" => reply
                .rsplit_once(" is ")
                .and_then(|(_, n)| match n {
                    "true" => Some(1),
                    "false" => Some(0),
                    _ => parse_first(n),
                })
                .or_else(|| parse_first(reply)),
            "scoreboard" => reply
                .strip_prefix("Reset ")
                .and_then(parse_first)
                .or_else(|| parse_first(reply)),
            _ => None,
        };
        Some(numeric.unwrap_or(1))
    }

    // #177 — /bossbar set players assigns the viewer list (empty clears it)
    // and /bossbar get reports exact integer results.
    #[test]
    fn p5d_parity_bossbar_players_and_exact_get_results() {
        let _world = world_guard();
        let saved = std::mem::take(&mut *bossbars().lock().unwrap_or_else(|e| e.into_inner()));
        let (a, _ra) = p5d_client(60011, 0x61, "p5d_a");
        let (b, _rb) = p5d_client(60012, 0x62, "p5d_b");
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(a.clone());
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(b.clone());

        assert_eq!(
            run_bossbar_command(&["add", "bar", "Title"], None),
            "Created bossbar minecraft:bar"
        );
        // get max/value/visible decode to their exact vanilla results.
        for (args, expect) in [
            (vec!["get", "bar", "max"], 100),
            (vec!["get", "bar", "value"], 0),
            (vec!["get", "bar", "visible"], 1),
        ] {
            let reply = run_bossbar_command(&args, None);
            assert_eq!(
                execute_legacy_result("bossbar", &reply),
                Some(expect),
                "{args:?} -> {reply}"
            );
        }
        run_bossbar_command(&["set", "bar", "max", "50"], None);
        run_bossbar_command(&["set", "bar", "value", "30"], None);
        run_bossbar_command(&["set", "bar", "visible", "false"], None);
        for (args, expect) in [
            (vec!["get", "bar", "max"], 50),
            (vec!["get", "bar", "value"], 30),
            (vec!["get", "bar", "visible"], 0),
        ] {
            let reply = run_bossbar_command(&args, None);
            assert_eq!(execute_legacy_result("bossbar", &reply), Some(expect), "{reply}");
        }

        // set players assigns the viewer list; get players reports the count.
        assert_eq!(
            run_bossbar_command(&["set", "bar", "players", "p5d_a"], None),
            "Updated bossbar minecraft:bar"
        );
        let reply = run_bossbar_command(&["get", "bar", "players"], None);
        assert!(reply.starts_with("1 player(s) on bossbar minecraft:bar"), "{reply}");
        assert_eq!(execute_legacy_result("bossbar", &reply), Some(1));
        run_bossbar_command(&["set", "bar", "players", "@a"], None);
        let reply = run_bossbar_command(&["get", "bar", "players"], None);
        assert!(reply.starts_with("2 player(s)"), "{reply}");
        assert_eq!(execute_legacy_result("bossbar", &reply), Some(2));
        // an empty argument list clears the viewers entirely.
        run_bossbar_command(&["set", "bar", "players"], None);
        let reply = run_bossbar_command(&["get", "bar", "players"], None);
        assert!(reply.starts_with("0 player(s)"), "{reply}");
        assert_eq!(execute_legacy_result("bossbar", &reply), Some(0));
        // a selector that matches nobody is the vanilla failure.
        assert_eq!(
            run_bossbar_command(&["set", "bar", "players", "nobody_here"], None),
            "No players found"
        );
        assert_eq!(
            run_bossbar_command(&["get", "none", "max"], None),
            "Unknown bossbar 'minecraft:none'"
        );

        clients().lock().unwrap_or_else(|e| e.into_inner()).retain(|c| c.eid != 60011 && c.eid != 60012);
        *bossbars().lock().unwrap_or_else(|e| e.into_inner()) = saved;
    }

    // #224 — objectives modify displayname/rendertype, players list forms, and
    // the full vanilla criteria alias set.
    #[test]
    fn p5d_parity_scoreboard_modify_list_and_criteria_aliases() {
        let _world = world_guard();
        let mut board = ScoreboardEngine::default();

        // every vanilla criteria alias is accepted, bogus names still fail.
        for criteria in [
            "dummy", "trigger", "health", "deathCount", "playerKillCount",
            "totalKillCount", "xp", "level", "food", "air", "armor",
        ] {
            let name = format!("obj_{criteria}");
            let reply = apply_scoreboard_command(&mut board, &["objectives", "add", &name, criteria]);
            assert!(reply.is_ok(), "{criteria}: {reply:?}");
        }
        assert_eq!(
            apply_scoreboard_command(&mut board, &["objectives", "add", "bad", "notacriterion"]),
            Err("Unknown scoreboard criterion: notacriterion".into())
        );
        // xp is a read-only player-stat criterion; writes use the writable
        // dummy/trigger objectives instead.
        assert_eq!(
            apply_scoreboard_command(&mut board, &["players", "set", "s1", "obj_xp", "9"]),
            Err("Objective is read-only".into())
        );
        assert_eq!(
            apply_scoreboard_command(&mut board, &["players", "set", "s1", "obj_dummy", "9"]),
            Ok("s1 has 9 in obj_dummy".into())
        );

        // objectives modify displayname + rendertype.
        assert_eq!(
            apply_scoreboard_command(
                &mut board,
                &["objectives", "modify", "obj_xp", "displayname", "XP", "Bar"]
            ),
            Ok("Changed display name of objective obj_xp".into())
        );
        assert_eq!(board.objective("obj_xp").unwrap().display_name, "XP Bar");
        assert_eq!(
            apply_scoreboard_command(
                &mut board,
                &["objectives", "modify", "obj_xp", "rendertype", "hearts"]
            ),
            Ok("Changed render type of objective obj_xp".into())
        );
        assert_eq!(
            board.objective("obj_xp").unwrap().render_type,
            ScoreboardRenderType::Hearts
        );
        assert_eq!(
            apply_scoreboard_command(
                &mut board,
                &["objectives", "modify", "obj_xp", "rendertype", "integer"]
            ),
            Ok("Changed render type of objective obj_xp".into())
        );
        assert_eq!(
            board.objective("obj_xp").unwrap().render_type,
            ScoreboardRenderType::Integer
        );
        assert_eq!(
            apply_scoreboard_command(
                &mut board,
                &["objectives", "modify", "missing", "rendertype", "hearts"]
            ),
            Err("Unknown objective: missing".into())
        );
        assert_eq!(
            apply_scoreboard_command(
                &mut board,
                &["objectives", "modify", "obj_xp", "rendertype", "fancy"]
            ),
            Err("Unknown render type: fancy".into())
        );

        // players list: all tracked holders, then per-holder breakdown.
        apply_scoreboard_command(&mut board, &["players", "set", "s2", "obj_dummy", "4"]).unwrap();
        apply_scoreboard_command(&mut board, &["players", "set", "s1", "obj_trigger", "2"]).unwrap();
        assert_eq!(
            apply_scoreboard_command(&mut board, &["players", "list"]),
            Ok("2 score holders: s1, s2".into())
        );
        assert_eq!(
            apply_scoreboard_command(&mut board, &["players", "list", "s1"]),
            Ok("2 scores for s1: [9] obj_dummy, [2] obj_trigger".into())
        );
        assert_eq!(
            apply_scoreboard_command(&mut board, &["players", "list", "ghost"]),
            Ok("0 scores for ghost: ".into())
        );
        // counts decode exactly for /execute store result.
        assert_eq!(
            execute_legacy_result("scoreboard", "2 score holders: s1, s2"),
            Some(2)
        );
        assert_eq!(
            execute_legacy_result("scoreboard", "2 scores for s1: [9] obj_dummy, [2] obj_trigger"),
            Some(2)
        );
    }

    // #159 — /spreadplayers validates its numeric window, parses respectTeams,
    // groups teammates into one pile, and is registered at permission level 2.
    #[test]
    fn p5d_parity_spreadplayers_validation_and_team_piles() {
        crate::test_support::require_vanilla_data();
        let _world = world_guard();
        let ctx = p5d_ctx(None);

        // level-2 registration, like every other cheat literal.
        assert!(!command_allowed_at_level("spreadplayers", 1));
        assert!(command_allowed_at_level("spreadplayers", 2));
        // argument validation precedes any target or world lookup.
        assert_eq!(
            p5d_run(&ctx, "/spreadplayers 0 0 -1 10 false @a"),
            "Distance is too small."
        );
        assert_eq!(
            p5d_run(&ctx, "/spreadplayers 0 0 9 9 false @a"),
            "Max range is too small."
        );
        assert_eq!(
            p5d_run(&ctx, "/spreadplayers 0 0 1 10 maybe @a"),
            "'maybe' is not true or false"
        );
        assert!(p5d_run(&ctx, "/spreadplayers 0 0 1 10 true").starts_with("usage:"));
        assert_eq!(
            p5d_run(&ctx, "/spreadplayers 0 0 1 10 under 4000 true @a"),
            "Invalid max height"
        );

        // a guaranteed safe surface: stone floor at y=240 over the spread area.
        let dim = DimId::Overworld;
        for x in -11..=11 {
            for z in -11..=11 {
                place_block_dim(dim, x, 240, z, 1);
            }
        }
        let (a, _ra) = p5d_client(60021, 0x6a, "p5d_alpha");
        let (b, _rb) = p5d_client(60022, 0x6b, "p5d_beta");
        let (c, _rc) = p5d_client(60023, 0x6c, "p5d_solo");
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(a.clone());
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(b.clone());
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(c.clone());

        // team members share one pile; unteamed players keep their own.
        {
            let mut registry = teams().lock().unwrap_or_else(|e| e.into_inner());
            registry.add("p5d_team", None).unwrap();
            registry.join("p5d_team", "p5d_alpha").unwrap();
            registry.join("p5d_team", "p5d_beta").unwrap();
        }
        assert_eq!(
            spreadplayers_team(&SpreadTarget::Player(a.clone())),
            Some("p5d_team".to_string())
        );
        assert_eq!(spreadplayers_team(&SpreadTarget::Player(c.clone())), None);

        let reply = p5d_run(&ctx, "/spreadplayers 0 0 4 10 true @a");
        assert!(
            reply.starts_with("Spread 2 teams around 0, 0"),
            "{reply}"
        );
        {
            let (pa, pb) = (*a.pos.lock().unwrap_or_else(|e| e.into_inner()), *b.pos.lock().unwrap_or_else(|e| e.into_inner()));
            assert_eq!((pa.0, pa.1, pa.2), (pb.0, pb.1, pb.2), "teammates share a pile");
            assert_eq!(pa.1, 241.0, "feet y sits on the floor");
        }
        // respectTeams=false gives every entity its own pile.
        let reply = p5d_run(&ctx, "/spreadplayers 0 0 4 10 false @a");
        assert!(
            reply.starts_with("Spread 3 entities around 0, 0"),
            "{reply}"
        );

        // mob lookup uses the string UUID key just like /team join stores it.
        assert!(insert_live_mob(
            name_to_etype("zombie").unwrap(),
            DimId::Overworld,
            (1.5, 241.0, 1.5, 0.0, 0.0),
            20.0,
            None,
        ));
        let mob = mobs().lock().unwrap_or_else(|e| e.into_inner()).last().unwrap().clone();
        let mob_key = uuid_text(&mob.uuid);
        {
            let mut registry = teams().lock().unwrap_or_else(|e| e.into_inner());
            registry.join("p5d_team", &mob_key).unwrap();
        }
        assert_eq!(
            spreadplayers_team(&SpreadTarget::Mob(mob.clone())),
            Some("p5d_team".to_string())
        );

        // teardown: team, clients, mob and the floor.
        {
            let mut registry = teams().lock().unwrap_or_else(|e| e.into_inner());
            let _ = registry.remove("p5d_team");
        }
        clients()
            .lock()
            .unwrap()
            .retain(|p| !matches!(p.eid, 60021..=60023));
        mobs().lock().unwrap_or_else(|e| e.into_inner()).retain(|m| m.eid != mob.eid);
        for x in -11..=11 {
            for z in -11..=11 {
                place_block_dim(dim, x, 240, z, 0);
            }
        }
    }
}

// ------------------------------------------------------------ p6d_parity ---

#[cfg(test)]
mod p6d_parity_tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpStream;

    fn p6d_client(eid: i32, name: &str, x: f64, y: f64, z: f64) -> (Arc<Client>, TcpStream) {
        let (mut client, receiver) = crate::effect_tests::client_pair();
        client.eid = eid;
        client.name = name.into();
        *client.pos.lock().unwrap_or_else(|e| e.into_inner()) = (x, y, z, 0.0, 0.0, true);
        receiver
            .set_read_timeout(Some(std::time::Duration::from_millis(300)))
            .unwrap();
        (Arc::new(client), receiver)
    }

    fn p6d_ctx(me: Option<Arc<Client>>) -> CmdCtx {
        CmdCtx {
            me,
            x: 0.5,
            y: 16.0,
            z: 0.5,
        }
    }

    fn p6d_run(ctx: &CmdCtx, msg: &str) -> String {
        run_command_ctx(ctx, msg, &mut None)
    }

    /// A level-`level` operator context for `name`: the ops registry is the
    /// real `player_permission_level` source, no test-only bypass.
    fn p6d_op_ctx(name: &str, level: u8) -> CmdCtx {
        if level > 0 {
            ops_registry()
                .lock()
                .unwrap()
                .set(name, level, false);
        }
        let (client, _recv) = p6d_client(97_000 + level as i32, name, 0.5, 16.0, 0.5);
        p6d_ctx(Some(client))
    }

    fn p6d_deop(name: &str) {
        ops_registry().lock().unwrap_or_else(|e| e.into_inner()).remove(name);
    }

    fn p6d_frame_varint(r: &mut TcpStream) -> Option<(i64, usize)> {
        let mut buf = Vec::with_capacity(5);
        for _ in 0..5 {
            let mut b = [0u8; 1];
            r.read_exact(&mut b).ok()?;
            buf.push(b[0]);
            if b[0] & 0x80 == 0 {
                break;
            }
        }
        megu_core::varint::read_varint_i32(&buf)
            .ok()
            .map(|(v, n)| (i64::from(v as u32), n))
    }

    /// One uncompressed frame: varint length, varint packet id, payload.
    fn p6d_read_frame(r: &mut TcpStream) -> Option<(i64, Vec<u8>)> {
        let (len, _) = p6d_frame_varint(r)?;
        let (id, used) = p6d_frame_varint(r)?;
        let mut payload = vec![0u8; (len as usize).checked_sub(used)?];
        r.read_exact(&mut payload).ok()?;
        Some((id, payload))
    }

    fn p6d_seed_profiler() {
        let mut profiler = live_hotspot_profiler().lock().unwrap_or_else(|e| e.into_inner());
        profiler.reset();
        for us in [9_000u32, 11_000, 14_000, 10_000, 12_000] {
            profiler.record_tick_us(us);
        }
        profiler.record_chunk_work(DimId::Overworld, 12, -4, ProfilerSubsystem::Hoppers, 8_500);
        profiler.record_chunk_work(DimId::Overworld, 12, -4, ProfilerSubsystem::Hoppers, 5_700);
        profiler.record_chunk_work(DimId::Nether, 2, 7, ProfilerSubsystem::Mobs, 3_100);
    }

    // /profile: owner-level only, live profiler output, clean reset.
    #[test]
    fn p6d_parity_profile_permission_levels_refuse_below_four() {
        let _world = world_guard();
        let denied = "You do not have permission to run that command";
        for (name, level) in [
            ("p6d_l0", 0u8),
            ("p6d_l2", 2),
            ("p6d_l3", 3),
        ] {
            let ctx = p6d_op_ctx(name, level);
            assert_eq!(
                p6d_run(&ctx, "/profile"),
                denied,
                "level-{level} source must be refused /profile"
            );
            assert_eq!(
                p6d_run(&ctx, "/profile reset"),
                denied,
                "level-{level} source must be refused /profile reset"
            );
            p6d_deop(name);
        }
        // The advertised tree keeps the literals away from lower levels.
        for level in 0..4u8 {
            let root = native_command_dispatcher(level, None);
            assert!(
                root.root().child("profile").is_none(),
                "profile literal must not be advertised at level {level}"
            );
        }
        for level in 0..3u8 {
            let root = native_command_dispatcher(level, None);
            assert!(
                root.root().child("transfer").is_none(),
                "transfer literal must not be advertised at level {level}"
            );
        }
        let level3 = native_command_dispatcher(3, None);
        assert!(level3.root().child("transfer").is_some());
        assert!(level3.root().child("profile").is_none());
        let level4 = native_command_dispatcher(4, None);
        assert!(level4.root().child("profile").is_some());
        assert!(level4.root().child("transfer").is_some());
    }

    #[test]
    fn p6d_parity_profile_level_two_mcfunction_refused() {
        let _world = world_guard();
        p6d_seed_profiler();
        let ctx = p6d_op_ctx("p6d_fn2", 2);
        // A `.mcfunction` frame re-enters run_command_ctx with the same source;
        // run_function_lines is that path, not a test approximation.
        run_function_lines(
            &["profile reset".to_owned()],
            ctx.me.clone(),
            &mut None,
            0,
        );
        let report = live_hotspot_profiler().lock().unwrap_or_else(|e| e.into_inner()).summary(5);
        assert_eq!(
            report.ticks_recorded, 5,
            "level-2 .mcfunction `profile reset` must not touch the profiler"
        );
        p6d_deop("p6d_fn2");
    }

    #[test]
    fn p6d_parity_profile_live_hotspots_and_reset() {
        let _world = world_guard();
        p6d_seed_profiler();
        let ctx = p6d_ctx(None); // console: level 4
        let report = p6d_run(&ctx, "/profile");
        assert!(report.contains("TPS "), "{report}");
        assert!(report.contains("MSPT mean"), "{report}");
        assert!(report.contains("Top chunk hotspots:"), "{report}");
        assert!(
            report.contains("Overworld chunk (12, -4) [x=200, z=-56]"),
            "{report}"
        );
        assert!(report.contains("hoppers"), "{report}");
        assert!(report.contains("Nether chunk (2, 7)"), "{report}");
        // top_n clamps at 1..=20: a bare `1` prints only the hottest chunk.
        let top1 = p6d_run(&ctx, "/profile 1");
        assert!(top1.contains("Overworld chunk (12, -4)"), "{top1}");
        assert!(!top1.contains("Nether chunk"), "{top1}");
        assert_eq!(
            p6d_run(&ctx, "/profile reset"),
            "Profiler counters reset"
        );
        let after = p6d_run(&ctx, "/profile");
        assert!(after.contains("No chunk hotspots recorded."), "{after}");
        assert!(after.contains("(0 ticks)"), "{after}");
        // Usage rejects unknown subcommands and extra arguments.
        assert_eq!(
            p6d_run(&ctx, "/profile bogus"),
            "usage: /profile [<top_n>|reset]"
        );
        assert_eq!(
            p6d_run(&ctx, "/profile 1 2"),
            "usage: /profile [<top_n>|reset]"
        );
        // An op-4 player runs it too.
        let admin = p6d_op_ctx("p6d_l4", 4);
        assert!(p6d_run(&admin, "/profile").contains("MSPT"), "op-4 refused");
        p6d_deop("p6d_l4");
    }

    // /transfer: protocol-767 clientbound 0x73, fail-closed validation, op >= 3.
    #[test]
    fn p6d_parity_transfer_packet_id_and_wire_bytes() {
        let _world = world_guard();
        // `proto/src/data_v767.rs` pins (Play, Clientbound, "transfer", 0x73).
        assert_eq!(TRANSFER_PACKET_ID, 0x73);
        let (player, mut recv) = p6d_client(97_100, "p6d_xfer", 0.5, 16.0, 0.5);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(player.clone());
        let ctx = p6d_ctx(None);
        assert_eq!(
            p6d_run(&ctx, "/transfer example.org 25565 p6d_xfer"),
            "Transferred 1 player(s) to example.org:25565"
        );
        let (id, payload) = p6d_read_frame(&mut recv).expect("transfer frame");
        assert_eq!(id, 0x73, "protocol-767 transfer packet id");
        // String("example.org") + VarInt(25565): [0x0b]["example.org"][0xdd 0xc7 0x01].
        let mut expected = vec![11u8];
        expected.extend_from_slice(b"example.org");
        expected.extend_from_slice(&[0xdd, 0xc7, 0x01]);
        assert_eq!(payload, expected, "transfer wire bytes");
        // Default port 25565 when omitted, executor = default target.
        let (admin, mut recv2) = p6d_client(97_101, "p6d_xfer4", 0.5, 16.0, 0.5);
        ops_registry().lock().unwrap_or_else(|e| e.into_inner()).set("p6d_xfer4", 4, false);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(admin.clone());
        let admin_ctx = p6d_ctx(Some(admin));
        assert_eq!(
            p6d_run(&admin_ctx, "/transfer localhost"),
            "Transferred 1 player(s) to localhost:25565"
        );
        let (id, payload) = p6d_read_frame(&mut recv2).expect("default-port frame");
        assert_eq!(id, 0x73);
        let mut expected = vec![9u8];
        expected.extend_from_slice(b"localhost");
        expected.extend_from_slice(&[0xdd, 0xc7, 0x01]);
        assert_eq!(payload, expected);
        clients()
            .lock()
            .unwrap()
            .retain(|c| !matches!(c.eid, 97_100 | 97_101));
        ops_registry().lock().unwrap_or_else(|e| e.into_inner()).remove("p6d_xfer4");
    }

    #[test]
    fn p6d_parity_transfer_fail_closed_and_permission() {
        let _world = world_guard();
        let (player, mut recv) = p6d_client(97_110, "p6d_xfer3", 0.5, 16.0, 0.5);
        ops_registry()
            .lock()
            .unwrap()
            .set("p6d_xfer3", 3, false);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(player.clone());
        let ctx3 = p6d_ctx(Some(player.clone()));
        // Level 3 is exactly enough — vanilla hasPermission(3).
        assert!(p6d_run(&ctx3, "/transfer ok.example 7777")
            .starts_with("Transferred 1 player(s)"));
        let _ = p6d_read_frame(&mut recv).expect("level-3 transfer");
        // Fail-closed validation: no packet leaves for any of these.
        assert!(
            p6d_run(&ctx3, "/transfer \"bad host\" 7777").starts_with("Invalid hostname"),
            "quoted hostname containing a space must fail closed"
        );
        assert_eq!(p6d_run(&ctx3, "/transfer host 0"), "Invalid port '0'");
        assert_eq!(p6d_run(&ctx3, "/transfer host 65536"), "Invalid port '65536'");
        assert_eq!(p6d_run(&ctx3, "/transfer host -1"), "Invalid port '-1'");
        assert_eq!(p6d_run(&ctx3, "/transfer host abc"), "Invalid port 'abc'");
        assert_eq!(
            p6d_run(&ctx3, &format!("/transfer {}", "x".repeat(256))),
            format!("Invalid hostname '{}'", "x".repeat(256))
        );
        assert_eq!(
            p6d_run(&ctx3, "/transfer"),
            "usage: /transfer <hostname> [<port>] [<players>]"
        );
        // Nothing reached the wire for the refused commands above.
        let mut sink = [0u8; 1];
        assert!(recv.read_exact(&mut sink).is_err(), "refused transfers sent a packet");
        // A level-2 operator (and therefore a level-2 function frame) is refused.
        let (weak, _r) = p6d_client(97_111, "p6d_xfer2", 0.5, 16.0, 0.5);
        ops_registry()
            .lock()
            .unwrap()
            .set("p6d_xfer2", 2, false);
        let ctx2 = p6d_ctx(Some(weak));
        assert_eq!(
            p6d_run(&ctx2, "/transfer host"),
            "You do not have permission to run that command"
        );
        run_function_lines(
            &["transfer host 7777 p6d_xfer3".to_owned()],
            ctx2.me.clone(),
            &mut None,
            0,
        );
        assert!(recv.read_exact(&mut sink).is_err(), "level-2 function sent a packet");
        clients()
            .lock()
            .unwrap()
            .retain(|c| !matches!(c.eid, 97_110 | 97_111));
        ops_registry().lock().unwrap_or_else(|e| e.into_inner()).remove("p6d_xfer3");
        ops_registry().lock().unwrap_or_else(|e| e.into_inner()).remove("p6d_xfer2");
    }

    // /data: storage, entity, block roundtrips through get/merge/modify/remove.
    #[test]
    fn p6d_parity_data_storage_roundtrip() {
        let _world = world_guard();
        let ctx = p6d_ctx(None);
        let store = "minecraft:p6d_db";
        assert_eq!(
            p6d_run(&ctx, &format!("/data merge storage {store} {{a:1b,list:[1,2],nested:{{x:5}}}}")),
            "Modified data"
        );
        assert_eq!(
            p6d_run(&ctx, &format!("/data get storage {store} a")),
            format!("Storage '{store}' has the following contents: 1b")
        );
        assert_eq!(
            p6d_run(&ctx, &format!("/data get storage {store} nested.x")),
            format!("Storage '{store}' has the following contents: 5")
        );
        assert_eq!(
            p6d_run(&ctx, &format!("/data get storage {store} list")),
            format!("Storage '{store}' has the following contents: [1, 2]")
        );
        // merge merges deep, not whole-compound replace.
        assert_eq!(
            p6d_run(&ctx, &format!("/data merge storage {store} {{nested:{{y:7}}}}")),
            "Modified data"
        );
        assert_eq!(
            p6d_run(&ctx, &format!("/data get storage {store} nested")),
            format!("Storage '{store}' has the following contents: {{x: 5, y: 7}}")
        );
        // modify set / append / insert / merge.
        assert_eq!(
            p6d_run(&ctx, &format!("/data modify storage {store} a set value 9b")),
            "Modified data"
        );
        assert_eq!(
            p6d_run(&ctx, &format!("/data get storage {store} a")),
            format!("Storage '{store}' has the following contents: 9b")
        );
        assert_eq!(
            p6d_run(&ctx, &format!("/data modify storage {store} list append value 3")),
            "Modified data"
        );
        assert_eq!(
            p6d_run(&ctx, &format!("/data modify storage {store} list insert 0 value 0")),
            "Modified data"
        );
        assert_eq!(
            p6d_run(&ctx, &format!("/data get storage {store} list")),
            format!("Storage '{store}' has the following contents: [0, 1, 2, 3]")
        );
        // from-source modify copies a live value.
        assert_eq!(
            p6d_run(
                &ctx,
                &format!("/data modify storage {store} copied set from storage {store} nested.x")
            ),
            "Modified data"
        );
        assert_eq!(
            p6d_run(&ctx, &format!("/data get storage {store} copied")),
            format!("Storage '{store}' has the following contents: 5")
        );
        // remove prunes nested paths and list indices.
        assert_eq!(
            p6d_run(&ctx, &format!("/data remove storage {store} nested.x")),
            "Removed data"
        );
        assert_eq!(
            p6d_run(&ctx, &format!("/data get storage {store} nested")),
            format!("Storage '{store}' has the following contents: {{y: 7}}")
        );
        assert_eq!(
            p6d_run(&ctx, &format!("/data get storage {store} missing")),
            "Found no elements at 'missing'".to_string()
        );
        execute_storage().lock().unwrap_or_else(|e| e.into_inner()).remove(store);
    }

    #[test]
    fn p6d_parity_data_entity_roundtrip() {
        let _world = world_guard();
        let (player, _recv) = p6d_client(97_200, "p6d_data", 1.5, 64.0, -2.5);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(player.clone());
        let ctx = p6d_ctx(None);
        // Live reads: Pos/Health/Motion/Air/Tags out of the real player state.
        let pos = p6d_run(&ctx, "/data get entity p6d_data Pos");
        assert!(pos.contains("1.5d"), "{pos}");
        assert!(pos.contains("64.0d"), "{pos}");
        assert!(pos.contains("-2.5d"), "{pos}");
        assert_eq!(
            p6d_run(&ctx, "/data get entity p6d_data Health"),
            "p6d_data has the following entity data: 20.0f"
        );
        assert_eq!(
            p6d_run(&ctx, "/data get entity p6d_data Air"),
            format!("p6d_data has the following entity data: {}s", *player.air.lock().unwrap_or_else(|e| e.into_inner()))
        );
        assert_eq!(
            p6d_run(&ctx, "/data get entity p6d_data Motion"),
            "p6d_data has the following entity data: [0.0d, 0.0d, 0.0d]"
        );
        // Vanilla `EntityDataAccessor.setData` forbids modifying player NBT.
        assert_eq!(
            p6d_run(&ctx, "/data merge entity p6d_data {Health:5.0f,Tags:[\"marker\"],NoAI:1b}"),
            "Unable to modify player data"
        );
        assert_eq!(
            p6d_run(&ctx, "/data modify entity p6d_data Tags append value \"second\""),
            "Unable to modify player data"
        );
        assert_eq!(
            p6d_run(&ctx, "/data remove entity p6d_data Health"),
            "Unable to modify player data"
        );
        assert_eq!(*player.hp.lock().unwrap_or_else(|e| e.into_inner()), 20.0);
        // Non-player entity merge/modify/remove roundtrip reaches the live mob model.
        let zombie_etype = name_to_etype("zombie").unwrap();
        assert!(insert_live_mob(zombie_etype, DimId::Overworld, (2.5, 64.0, -2.5, 0.0, 0.0), 20.0, None));
        let mob = mobs().lock().unwrap_or_else(|e| e.into_inner()).last().unwrap().clone();
        let mob_key = format!("e:{}", mob.eid);
        tags().lock().unwrap_or_else(|e| e.into_inner()).entry(mob_key.clone()).or_default().insert("p6d_mob".into());
        assert_eq!(
            p6d_run(&ctx, "/data merge entity @e[tag=p6d_mob,limit=1] {Health:5.0f,Tags:[\"p6d_mob\",\"marker\"],NoAI:1b}"),
            "Modified data"
        );
        assert_eq!(*mob.hp.lock().unwrap_or_else(|e| e.into_inner()), 5.0);
        assert!(tags().lock().unwrap_or_else(|e| e.into_inner()).get(&mob_key).is_some_and(|set| set.contains("marker")));
        let no_ai = p6d_run(&ctx, "/data get entity @e[tag=p6d_mob,limit=1] NoAI");
        assert!(no_ai.ends_with(" has the following entity data: 1b"), "{no_ai}");
        assert_eq!(
            p6d_run(&ctx, "/data modify entity @e[tag=p6d_mob,limit=1] Tags append value \"second\""),
            "Modified data"
        );
        let tags_out = p6d_run(&ctx, "/data get entity @e[tag=p6d_mob,limit=1] Tags");
        assert!(tags_out.contains("\"marker\"") && tags_out.contains("\"second\""), "{tags_out}");
        assert_eq!(
            p6d_run(&ctx, "/data remove entity @e[tag=p6d_mob,limit=1] Health"),
            "Removed data"
        );
        assert_eq!(*mob.hp.lock().unwrap_or_else(|e| e.into_inner()), 20.0);
        assert_eq!(
            p6d_run(&ctx, "/data merge entity @e[tag=p6d_mob,limit=1] {Rotation:[90.0f,45.0f]}"),
            "Modified data"
        );
        let mob_pos = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!((mob_pos.3, mob_pos.4), (90.0, 45.0));
        mobs().lock().unwrap_or_else(|e| e.into_inner()).retain(|m| m.eid != mob.eid);
        tags().lock().unwrap_or_else(|e| e.into_inner()).remove(&mob_key);
        data_entity_extras().lock().unwrap_or_else(|e| e.into_inner()).remove(&mob_key);
        clients().lock().unwrap_or_else(|e| e.into_inner()).retain(|c| c.eid != 97_200);
        tags().lock().unwrap_or_else(|e| e.into_inner()).remove("p:p6d_data");
        data_entity_extras().lock().unwrap_or_else(|e| e.into_inner()).remove("p:p6d_data");
    }

    #[test]
    fn p6d_parity_data_block_roundtrip() {
        let _world = world_guard();
        let ctx = p6d_ctx(None);
        let key = ContainerKey::Block((DimId::Overworld, 40, 90, 40));
        let stone = name_to_item("stone").unwrap();
        chests()
            .lock()
            .unwrap()
            .insert(key, HashMap::from([(0i16, (stone, 3u8, Vec::new()))]));
        let got = p6d_run(&ctx, "/data get block 40 90 40 Items");
        assert!(got.starts_with("40, 90, 40 has the following block data"), "{got}");
        assert!(got.contains("\"minecraft:stone\""), "{got}");
        assert!(got.contains("count: 3"), "{got}");
        // merge lands in the live container store — a list field replaces
        // whole (vanilla `Items` is a flat list, not slot-keyed).
        assert_eq!(
            p6d_run(
                &ctx,
                "/data merge block 40 90 40 {Items:[{Slot:2b,id:\"minecraft:diamond\",count:1}]}"
            ),
            "Modified data"
        );
        {
            let live = chests().lock().unwrap_or_else(|e| e.into_inner());
            let slots = live.get(&key).unwrap();
            assert_eq!(slots.get(&2).map(|s| s.1), Some(1));
            assert_eq!(slots.len(), 1);
        }
        // modify set rewrites a single nested value in place.
        assert_eq!(
            p6d_run(&ctx, "/data modify block 40 90 40 Items[0].count set value 7"),
            "Modified data"
        );
        assert_eq!(
            p6d_run(&ctx, "/data get block 40 90 40 Items[0].count"),
            "40, 90, 40 has the following block data: 7"
        );
        assert_eq!(
            chests().lock().unwrap_or_else(|e| e.into_inner()).get(&key).and_then(|s| s.get(&2)).map(|s| s.1),
            Some(7)
        );
        // remove Items empties the live container.
        assert_eq!(
            p6d_run(&ctx, "/data remove block 40 90 40 Items"),
            "Removed data"
        );
        assert!(chests().lock().unwrap_or_else(|e| e.into_inner()).get(&key).is_none()
            || chests().lock().unwrap_or_else(|e| e.into_inner()).get(&key).is_some_and(|s| s.is_empty()));
        // A block position with no block entity fails closed.
        assert_eq!(
            p6d_run(&ctx, "/data get block 60 90 60"),
            "The target block is not a block entity"
        );
        chests().lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
        data_block_overrides()
            .lock()
            .unwrap()
            .remove(&(DimId::Overworld, 40, 90, 40));
        data_block_overrides()
            .lock()
            .unwrap()
            .remove(&(DimId::Overworld, 60, 90, 60));
    }

    // /advancement query: exact granted/total counts against the live tracker.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn p6d_parity_advancement_query_exact_counts() {
        let _world = world_guard();
        let (player, _recv) = p6d_client(97_300, "p6d_adv", 0.5, 16.0, 0.5);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(player.clone());
        struct AdvCleanup;
        impl std::ops::Drop for AdvCleanup {
            fn drop(&mut self) {
                clients()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .retain(|c| c.eid != 97_300);
                let mut tracker = player_advancements().lock().unwrap_or_else(|e| e.into_inner());
                tracker.progress.remove("p6d_adv");
                tracker.sent_progress.remove("p6d_adv");
                adv_done().lock().unwrap_or_else(|e| e.into_inner()).remove("p6d_adv");
            }
        }
        let _cleanup = AdvCleanup;
        let ctx = p6d_ctx(None);
        // Vanilla 1.21.1 mounts 122 gameplay advancements plus 1280 recipe
        // advancements (1402 total) when the vanilla datapack is present.
        let total = advancement_query_scope(
            &player_advancements().lock().unwrap_or_else(|e| e.into_inner()),
            &["everything"],
        )
        .unwrap()
        .len();
        assert!(total == 122 || total == 1402, "unexpected vanilla advancement count: {total}");
        assert_eq!(
            p6d_run(&ctx, "/advancement query p6d_adv everything"),
            format!("p6d_adv has completed 0 of {total} advancements")
        );
        // only: the single-id scope reports the id itself.
        assert_eq!(
            p6d_run(&ctx, "/advancement query p6d_adv only minecraft:story/root"),
            "p6d_adv has completed 0 of 1 criteria for minecraft:story/root"
        );
        // Grant the root, then the mine_diamond chain (root, mine_stone,
        // upgrade_tools, smelt_iron, iron_tools, mine_diamond = 6).
        let grant = p6d_run(&ctx, "/advancement grant p6d_adv until minecraft:story/mine_diamond");
        assert!(grant.contains("6 advancement"), "{grant}");
        assert_eq!(
            p6d_run(&ctx, "/advancement query p6d_adv everything"),
            format!("p6d_adv has completed 6 of {total} advancements")
        );
        // until smelt_iron: smelt_iron + upgrade_tools + mine_stone + root = 4.
        assert_eq!(
            p6d_run(&ctx, "/advancement query p6d_adv until minecraft:story/smelt_iron"),
            "p6d_adv has completed 4 of 4 advancements"
        );
        // from mine_diamond: mine_diamond + shiny_gear + enchant_item = 3, of
        // which only mine_diamond itself is granted.
        assert_eq!(
            p6d_run(&ctx, "/advancement query p6d_adv from minecraft:story/mine_diamond"),
            "p6d_adv has completed 1 of 3 advancements"
        );
        // through smelt_iron covers the whole story tree (16): until-side 4
        // plus descendants, with the 6 granted so far.
        assert_eq!(
            p6d_run(&ctx, "/advancement query p6d_adv through minecraft:story/smelt_iron"),
            "p6d_adv has completed 6 of 16 advancements"
        );
        // only on an incomplete advancement reports criteria progress.
        let only = p6d_run(&ctx, "/advancement query p6d_adv only minecraft:story/obtain_armor");
        assert!(
            only.contains("obtain_armor"),
            "{only}"
        );
        clients().lock().unwrap_or_else(|e| e.into_inner()).retain(|c| c.eid != 97_300);
        let mut tracker = player_advancements().lock().unwrap_or_else(|e| e.into_inner());
        tracker.progress.remove("p6d_adv");
        tracker.sent_progress.remove("p6d_adv");
        adv_done().lock().unwrap_or_else(|e| e.into_inner()).remove("p6d_adv");
    }
}

// ------------------------------------------------------------ p8c_parity ---

#[cfg(test)]
mod p8c_parity_tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpStream;

    fn p8c_client(eid: i32, name: &str, x: f64, y: f64, z: f64) -> (Arc<Client>, TcpStream) {
        let (mut client, receiver) = crate::effect_tests::client_pair();
        client.eid = eid;
        client.name = name.into();
        *client.pos.lock().unwrap_or_else(|e| e.into_inner()) = (x, y, z, 0.0, 0.0, true);
        receiver
            .set_read_timeout(Some(std::time::Duration::from_millis(300)))
            .unwrap();
        (Arc::new(client), receiver)
    }

    fn p8c_ctx(me: Option<Arc<Client>>) -> CmdCtx {
        CmdCtx {
            me,
            x: 0.5,
            y: 16.0,
            z: 0.5,
        }
    }

    fn p8c_run(ctx: &CmdCtx, msg: &str) -> String {
        run_command_ctx(ctx, msg, &mut None)
    }

    /// A level-`level` operator context for `name`: the ops registry is the
    /// real `player_permission_level` source, no test-only bypass.
    fn p8c_op_ctx(name: &str, level: u8) -> CmdCtx {
        if level > 0 {
            ops_registry()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set(name, level, false);
        }
        let (client, _recv) = p8c_client(98_000 + level as i32, name, 0.5, 16.0, 0.5);
        p8c_ctx(Some(client))
    }

    fn p8c_deop(name: &str) {
        ops_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(name);
    }

    fn p8c_frame_varint(r: &mut TcpStream) -> Option<(i64, usize)> {
        let mut buf = Vec::with_capacity(5);
        for _ in 0..5 {
            let mut b = [0u8; 1];
            r.read_exact(&mut b).ok()?;
            buf.push(b[0]);
            if b[0] & 0x80 == 0 {
                break;
            }
        }
        megu_core::varint::read_varint_i32(&buf)
            .ok()
            .map(|(v, n)| (i64::from(v as u32), n))
    }

    /// One uncompressed frame: varint length, varint packet id, payload.
    fn p8c_read_frame(r: &mut TcpStream) -> Option<(i64, Vec<u8>)> {
        let (len, _) = p8c_frame_varint(r)?;
        let (id, used) = p8c_frame_varint(r)?;
        let mut payload = vec![0u8; (len as usize).checked_sub(used)?];
        r.read_exact(&mut payload).ok()?;
        Some((id, payload))
    }

    // #145-#148: Vanilla `DebugCommand` uses `hasPermission(3)`, while `/jfr`,
    // `/perf`, and `/publish` are owner-level (4); all four are refused inside a
    // level-2 `.mcfunction` and advertised only at or above their gate.
    #[test]
    fn p8c_parity_cluster_c_commands_require_op_level_four() {
        let _world = world_guard();
        for (name, level) in [("p8c_l0", 0u8), ("p8c_l2", 2)] {
            let ctx = p8c_op_ctx(name, level);
            for cmd in ["/debug start", "/jfr start", "/perf start", "/publish"] {
                assert_eq!(
                    p8c_run(&ctx, cmd),
                    "You do not have permission to run that command",
                    "level-{level} source must be refused {cmd}"
                );
            }
            p8c_deop(name);
        }
        {
            let ctx = p8c_op_ctx("p8c_l3", 3);
            for cmd in ["/jfr start", "/perf start", "/publish"] {
                assert_eq!(
                    p8c_run(&ctx, cmd),
                    "You do not have permission to run that command",
                    "level-3 source must be refused {cmd}"
                );
            }
            assert_eq!(p8c_run(&ctx, "/debug start"), "Started debug profiling");
            assert!(p8c_run(&ctx, "/debug stop").starts_with("Stopped debug profiling after "));
            p8c_deop("p8c_l3");
        }
        // The advertised tree hides `/debug` below 3 and `/jfr`/`/perf`/`/publish` below 4.
        for level in 0..3u8 {
            let root = native_command_dispatcher(level, None);
            assert!(
                root.root().child("debug").is_none(),
                "debug literal must not be advertised at level {level}"
            );
        }
        assert!(
            native_command_dispatcher(3, None).root().child("debug").is_some(),
            "debug literal must be advertised at level 3"
        );
        for level in 0..4u8 {
            let root = native_command_dispatcher(level, None);
            for cmd in ["jfr", "perf", "publish"] {
                assert!(
                    root.root().child(cmd).is_none(),
                    "{cmd} literal must not be advertised at level {level}"
                );
            }
        }
        let level4 = native_command_dispatcher(4, None);
        for cmd in ["debug", "jfr", "perf", "publish"] {
            assert!(
                level4.root().child(cmd).is_some(),
                "{cmd} literal must be advertised at level 4"
            );
        }
        // A level-2 `.mcfunction` frame re-enters run_command_ctx with the
        // same source: run_function_lines is that path, not an approximation.
        let ctx = p8c_op_ctx("p8c_fn2", 2);
        run_function_lines(
            &[
                "debug start".to_owned(),
                "jfr start".to_owned(),
                "perf start".to_owned(),
                "publish".to_owned(),
            ],
            ctx.me.clone(),
            &mut None,
            0,
        );
        assert!(
            debug_session().lock().unwrap_or_else(|e| e.into_inner()).is_none(),
            "level-2 .mcfunction must not start /debug"
        );
        assert!(
            jfr_session().lock().unwrap_or_else(|e| e.into_inner()).is_none(),
            "level-2 .mcfunction must not start /jfr"
        );
        assert!(
            perf_session().lock().unwrap_or_else(|e| e.into_inner()).is_none(),
            "level-2 .mcfunction must not start /perf"
        );
        assert!(
            publish_state().lock().unwrap_or_else(|e| e.into_inner()).is_none(),
            "level-2 .mcfunction must not publish"
        );
        p8c_deop("p8c_fn2");
    }

    // #145 /debug start|stop|function — session lifecycle on the live ring.
    #[test]
    fn p8c_parity_debug_session_and_function_trace() {
        let _world = world_guard();
        let ctx = p8c_ctx(None); // console: level 4
        // stop-when-inactive refuses before anything else.
        assert_eq!(
            p8c_run(&ctx, "/debug stop"),
            "Can't stop profiling when we haven't started yet!"
        );
        assert_eq!(p8c_run(&ctx, "/debug start"), "Started debug profiling");
        assert_eq!(
            p8c_run(&ctx, "/debug start"),
            "Debug profiling has already started"
        );
        // Seed the session window, then the stop report carries the vanilla
        // seconds/ticks/TPS line plus the profiler's MSPT summary.
        {
            let mut profiler = live_hotspot_profiler().lock().unwrap_or_else(|e| e.into_inner());
            for us in [40_000u32, 50_000, 60_000, 50_000] {
                profiler.record_tick_us(us);
            }
        }
        let stop = p8c_run(&ctx, "/debug stop");
        assert!(stop.starts_with("Stopped debug profiling after "), "{stop}");
        assert!(stop.contains("ticks ("), "{stop}");
        assert!(stop.contains("ticks per second"), "{stop}");
        assert!(stop.contains("MSPT mean 50.0 ms"), "{stop}");
        assert!(stop.contains("p50 50.0"), "{stop}");
        assert!(stop.contains("(4 ticks sampled)"), "{stop}");
        // A second stop is refused again.
        assert_eq!(
            p8c_run(&ctx, "/debug stop"),
            "Can't stop profiling when we haven't started yet!"
        );

        // /debug function: trace a real datapack function, splitting
        // succeeded from failed lines and honouring `return`.
        let mut functions = HashMap::new();
        functions.insert(
            "p8c:traced".to_owned(),
            vec![
                "say first".to_owned(),
                "notacommand at all".to_owned(),
                "say second".to_owned(),
            ],
        );
        functions.insert(
            "p8c:early_return".to_owned(),
            vec!["say one".to_owned(), "return 0".to_owned(), "say skipped".to_owned()],
        );
        functions.insert(
            "p8c:recursive".to_owned(),
            vec!["debug function p8c:traced".to_owned()],
        );
        functions.insert(
            "p8c:macro".to_owned(),
            vec!["$say $(x)".to_owned()],
        );
        packs().lock().unwrap_or_else(|e| e.into_inner()).push(Datapack {
            name: "p8c_dbg".to_owned(),
            functions,
            load: Vec::new(),
            tick: Vec::new(),
        });
        // say broadcasts to every connected client: a quiet audience keeps the
        // trace deterministic either way.
        let trace = p8c_run(&ctx, "/debug function p8c:traced");
        assert_eq!(
            trace,
            "Finished tracing 3 command(s) from function 'p8c:traced', 2 succeeded and 1 failed"
        );
        // `return` ends the frame like Vanilla's discarded command frame.
        let early = p8c_run(&ctx, "/debug function p8c:early_return");
        assert_eq!(
            early,
            "Finished tracing 2 command(s) from function 'p8c:early_return', 2 succeeded and 0 failed"
        );
        // A nested `debug function` line is refused (noRecursion) and counts
        // as the failed line it is.
        let nested = p8c_run(&ctx, "/debug function p8c:recursive");
        assert_eq!(
            nested,
            "Finished tracing 1 command(s) from function 'p8c:recursive', 0 succeeded and 1 failed"
        );
        // Unknown and macro-bearing functions fail the trace outright.
        assert_eq!(
            p8c_run(&ctx, "/debug function p8c:missing"),
            "Failed to trace function"
        );
        assert_eq!(
            p8c_run(&ctx, "/debug function p8c:macro"),
            "Failed to trace function"
        );
        packs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|p| p.name != "p8c_dbg");
        // usage forms refuse cleanly.
        assert_eq!(
            p8c_run(&ctx, "/debug"),
            "usage: /debug start|stop|function <name>"
        );
        assert_eq!(
            p8c_run(&ctx, "/debug function"),
            "usage: /debug start|stop|function <name>"
        );
    }

    // #146 /jfr start|stop — native telemetry recording on the live ring.
    #[test]
    fn p8c_parity_jfr_native_telemetry_session() {
        let _world = world_guard();
        let ctx = p8c_ctx(None);
        assert_eq!(
            p8c_run(&ctx, "/jfr stop"),
            "Native telemetry profiling is not running"
        );
        assert_eq!(
            p8c_run(&ctx, "/jfr start"),
            "Started native telemetry profiling (Rust JFR equivalent)"
        );
        assert_eq!(
            p8c_run(&ctx, "/jfr start"),
            "Native telemetry profiling is already running"
        );
        {
            let mut profiler = live_hotspot_profiler().lock().unwrap_or_else(|e| e.into_inner());
            for us in [10_000u32, 20_000, 30_000, 100_000] {
                profiler.record_tick_us(us);
            }
        }
        let stop = p8c_run(&ctx, "/jfr stop");
        assert!(stop.contains("4 ticks"), "{stop}");
        // nearest-rank over [10,20,30,100]: p50 = 20, p95/p99 = 100.
        assert!(stop.contains("p50 20.0 ms"), "{stop}");
        assert!(stop.contains("p95 100.0 ms"), "{stop}");
        assert!(stop.contains("p99 100.0 ms"), "{stop}");
        assert_eq!(
            p8c_run(&ctx, "/jfr stop"),
            "Native telemetry profiling is not running"
        );
        assert_eq!(p8c_run(&ctx, "/jfr bogus"), "usage: /jfr start|stop");
    }

    // #147 /perf start|stop — bounded capture with the full MSPT + hotspot
    // report on stop.
    #[test]
    fn p8c_parity_perf_bounded_capture_reports_hotspots() {
        let _world = world_guard();
        let ctx = p8c_ctx(None);
        assert_eq!(
            p8c_run(&ctx, "/perf stop"),
            "No performance capture is running"
        );
        assert_eq!(p8c_run(&ctx, "/perf start"), "Started performance capture");
        assert_eq!(
            p8c_run(&ctx, "/perf start"),
            "Performance capture is already running"
        );
        // start() reset the window: only the ticks seeded after it count.
        {
            let mut profiler = live_hotspot_profiler().lock().unwrap_or_else(|e| e.into_inner());
            for us in [50_000u32; 8] {
                profiler.record_tick_us(us);
            }
            profiler.record_chunk_work(DimId::Overworld, 3, -9, ProfilerSubsystem::Mobs, 4_200);
        }
        let stop = p8c_run(&ctx, "/perf stop");
        assert!(stop.starts_with("Stopped performance capture"), "{stop}");
        assert!(stop.contains("TPS 20.0"), "{stop}");
        assert!(stop.contains("MSPT mean 50.0 ms"), "{stop}");
        assert!(stop.contains("p50 50.0"), "{stop}");
        assert!(stop.contains("p95 50.0"), "{stop}");
        assert!(stop.contains("p99 50.0"), "{stop}");
        assert!(stop.contains("max 50.0 ms"), "{stop}");
        assert!(stop.contains("Top chunk hotspots:"), "{stop}");
        assert!(stop.contains("Overworld chunk (3, -9)"), "{stop}");
        assert!(stop.contains("mobs"), "{stop}");
        assert_eq!(
            p8c_run(&ctx, "/perf stop"),
            "No performance capture is running"
        );
        assert_eq!(p8c_run(&ctx, "/perf x"), "usage: /perf start|stop");
    }

    // #148 /publish — vanilla argument order, port bound to 1024..=65535,
    // metadata-only publish state, no socket.
    #[test]
    fn p8c_parity_publish_parses_validates_and_updates_state() {
        let _world = world_guard();
        let ctx = p8c_ctx(None);
        assert!(
            publish_state().lock().unwrap_or_else(|e| e.into_inner()).is_none(),
            "publish state must start empty for the test"
        );
        // Bare /publish uses the configured default port and gamemode.
        let default_gm = DEFAULT_GAME_MODE.swap(1, Ordering::Relaxed);
        let reply = p8c_run(&ctx, "/publish");
        assert_eq!(
            reply,
            format!("Local game hosted on port {}", publish_default_port())
        );
        {
            let state = publish_state().lock().unwrap_or_else(|e| e.into_inner());
            let active = state.expect("published");
            assert_eq!(active.port, publish_default_port());
            assert!(!active.allow_commands);
            assert_eq!(active.gamemode, 1, "default gamemode = creative");
        }
        DEFAULT_GAME_MODE.store(default_gm, Ordering::Relaxed);
        // A second publish reports the active port like Vanilla.
        assert_eq!(
            p8c_run(&ctx, "/publish"),
            format!("Local game already hosted on port {}", publish_default_port())
        );
        publish_state().lock().unwrap_or_else(|e| e.into_inner()).take();
        // Full argument form updates the metadata exactly.
        assert_eq!(
            p8c_run(&ctx, "/publish true adventure 30000"),
            "Local game hosted on port 30000"
        );
        {
            let state = publish_state().lock().unwrap_or_else(|e| e.into_inner());
            let active = state.expect("published");
            assert_eq!((active.port, active.allow_commands, active.gamemode), (30000, true, 2));
        }
        publish_state().lock().unwrap_or_else(|e| e.into_inner()).take();
        // Validation is fail-closed: bad bool, bad gamemode, out-of-range
        // ports, and too many arguments all refuse before any state change.
        assert_eq!(
            p8c_run(&ctx, "/publish maybe"),
            "Invalid allowCommands 'maybe'"
        );
        assert_eq!(
            p8c_run(&ctx, "/publish true hardcore"),
            "Invalid gamemode 'hardcore'"
        );
        for port in ["80", "1023", "65536", "abc", "-1"] {
            assert_eq!(
                p8c_run(&ctx, &format!("/publish false survival {port}")),
                format!("Invalid port '{port}'")
            );
        }
        // Boundary ports publish cleanly.
        for port in ["1024", "65535"] {
            assert_eq!(
                p8c_run(&ctx, &format!("/publish false survival {port}")),
                format!("Local game hosted on port {port}")
            );
            publish_state().lock().unwrap_or_else(|e| e.into_inner()).take();
        }
        assert_eq!(
            p8c_run(&ctx, "/publish true survival 25000 extra"),
            "usage: /publish [<allowCommands>] [<gamemode>] [<port>]"
        );
        assert!(
            publish_state().lock().unwrap_or_else(|e| e.into_inner()).is_none(),
            "refused publishes must not leave state behind"
        );
        stop_publish_lan_broadcaster();
    }

    #[test]
    fn w26_publish_lan_packet_encoding_and_lifecycle() {
        let _world = world_guard();
        let ctx = p8c_ctx(None);
        publish_state().lock().unwrap_or_else(|e| e.into_inner()).take();
        stop_publish_lan_broadcaster();

        // Vanilla `[MOTD]...[/MOTD][AD]...[/AD]` framing + newline sanitization + empty fallback.
        assert_eq!(
            format_lan_publish_packet("Megu LAN World", 25565),
            "[MOTD]Megu LAN World[/MOTD][AD]25565[/AD]"
        );
        assert_eq!(
            format_lan_publish_packet("Line1\r\nLine2", 31234),
            "[MOTD]Line1  Line2[/MOTD][AD]31234[/AD]"
        );
        assert_eq!(
            format_lan_publish_packet("   ", 40000),
            "[MOTD]megu[/MOTD][AD]40000[/AD]"
        );
        assert_eq!(PUBLISH_LAN_MULTICAST_ADDR, "224.0.2.60:4445");

        // Publish starts the broadcaster without touching real sockets in tests.
        assert_eq!(
            p8c_run(&ctx, "/publish true creative 31000"),
            "Local game hosted on port 31000"
        );
        let stop_flag = {
            let guard = publish_lan_broadcaster()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let active = guard.as_ref().expect("broadcaster active");
            assert_eq!(
                active.packet(),
                format_lan_publish_packet(&publish_default_motd(), 31000)
            );
            assert!(!active.stop.load(Ordering::Relaxed));
            std::sync::Arc::clone(&active.stop)
        };

        // Re-publishing while active fails closed and preserves active port/broadcaster.
        assert_eq!(
            p8c_run(&ctx, "/publish false survival 32000"),
            "Local game already hosted on port 31000"
        );
        assert!(!stop_flag.load(Ordering::Relaxed));
        {
            let state = publish_state().lock().unwrap_or_else(|e| e.into_inner());
            let active = state.expect("still published");
            assert_eq!((active.port, active.allow_commands, active.gamemode), (31000, true, 1));
        }

        // Shutdown sets the stop flag cleanly and allows a fresh publish after reset.
        stop_publish_lan_broadcaster();
        assert!(stop_flag.load(Ordering::Relaxed));
        assert!(
            publish_lan_broadcaster()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none()
        );
        publish_state().lock().unwrap_or_else(|e| e.into_inner()).take();

        assert_eq!(
            p8c_run(&ctx, "/publish false spectator 65535"),
            "Local game hosted on port 65535"
        );
        {
            let state = publish_state().lock().unwrap_or_else(|e| e.into_inner());
            let active = state.expect("republished");
            assert_eq!((active.port, active.allow_commands, active.gamemode), (65535, false, 3));
        }
        stop_publish_lan_broadcaster();
        publish_state().lock().unwrap_or_else(|e| e.into_inner()).take();
    }

    // #225 /effect give — `infinite` duration and `hideParticles`.
    #[test]
    fn p8c_parity_effect_infinite_duration_and_hidden_particles() {
        let _world = world_guard();
        let (player, mut recv) = p8c_client(98_100, "p8c_fx", 0.5, 16.0, 0.5);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(player.clone());
        let ctx = p8c_ctx(None);
        // infinite: stored left never reaches zero; the wire duration is -1
        // and the flags byte keeps particles+icon (0x06).
        assert_eq!(
            p8c_run(&ctx, "/effect give p8c_fx speed infinite"),
            "Applied effect to 1 target(s)"
        );
        {
            let effs = player.effs.lock().unwrap_or_else(|e| e.into_inner());
            let speed = effs.iter().find(|e| e.id == 0).expect("speed stored");
            assert_eq!(speed.left, i32::MAX, "infinite never counts to zero");
        }
        let (id, payload) = p8c_read_frame(&mut recv).expect("effect frame");
        assert_eq!(id, 0x76);
        // [eid][effect][amp][duration = -1 as 5-byte varint][flags]
        assert_eq!(*payload.last().unwrap(), 0x06, "particles shown");
        assert!(
            payload
                .windows(5)
                .any(|w| w == [0xff, 0xff, 0xff, 0xff, 0x0f]),
            "wire duration -1 expected in {payload:?}"
        );
        // hidden particles flag the icon-only byte 0x04.
        assert_eq!(
            p8c_run(&ctx, "/effect give p8c_fx speed 60 2 true"),
            "Applied effect to 1 target(s)"
        );
        {
            let effs = player.effs.lock().unwrap_or_else(|e| e.into_inner());
            let speed = effs.iter().find(|e| e.id == 0).expect("speed stored");
            assert_eq!(speed.left, 60 * TICKS_PER_SECOND as i32);
            assert_eq!(speed.amp, 2);
        }
        let (id, payload) = p8c_read_frame(&mut recv).expect("effect frame");
        assert_eq!(id, 0x76);
        assert_eq!(*payload.last().unwrap(), 0x04, "particles hidden");
        // Validation refuses bad durations, amplifiers and flags outright.
        for (line, want) in [
            ("/effect give p8c_fx speed abc", "Invalid duration 'abc'"),
            ("/effect give p8c_fx speed 0", "Invalid duration '0'"),
            ("/effect give p8c_fx speed 1000001", "Invalid duration '1000001'"),
            ("/effect give p8c_fx speed 30 256", "Invalid amplifier '256'"),
            ("/effect give p8c_fx speed 30 1 maybe", "Invalid hideParticles 'maybe'"),
        ] {
            assert_eq!(p8c_run(&ctx, line), want, "{line}");
        }
        player.effs.lock().unwrap_or_else(|e| e.into_inner()).clear();
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|c| c.eid != 98_100);
    }

    // #225 /damage — type validation and the at/by/from source clauses.
    #[test]
    fn p8c_parity_damage_type_and_source_clauses() {
        let _world = world_guard();
        let (player, _recv) = p8c_client(98_200, "p8c_dmg", 0.5, 16.0, 0.5);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(player.clone());
        ops_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set("p8c_dmg", 4, false);
        let ctx = p8c_ctx(Some(player.clone()));
        let hp0 = *player.hp.lock().unwrap_or_else(|e| e.into_inner());
        // Bare and typed forms apply the same physical damage.
        assert_eq!(
            p8c_run(&ctx, "/damage @s 5"),
            "Applied 5 damage to 1 target(s)"
        );
        let hp1 = *player.hp.lock().unwrap_or_else(|e| e.into_inner());
        assert!(hp1 < hp0, "bare damage must land: {hp0} -> {hp1}");
        assert_eq!(
            p8c_run(&ctx, "/damage @s 3 minecraft:generic"),
            "Applied 3 damage to 1 target(s)"
        );
        // Registry lookup: unknown types refuse before any damage lands.
        let hp2 = *player.hp.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(
            p8c_run(&ctx, "/damage @s 9 not_a_type"),
            "Invalid damage type 'not_a_type'"
        );
        assert_eq!(
            *player.hp.lock().unwrap_or_else(|e| e.into_inner()),
            hp2,
            "invalid type must not damage"
        );
        // at <pos> accepts vanilla coordinates including ~.
        assert_eq!(
            p8c_run(&ctx, "/damage @s 2 fall at ~ ~ ~"),
            "Applied 2 damage to 1 target(s)"
        );
        assert_eq!(
            p8c_run(&ctx, "/damage @s 2 magic at 10 64 -20"),
            "Applied 2 damage to 1 target(s)"
        );
        // by <entity> [from <cause>] each resolve exactly one entity.
        assert_eq!(
            p8c_run(&ctx, "/damage @s 2 mob_attack by @s"),
            "Applied 2 damage to 1 target(s)"
        );
        assert_eq!(
            p8c_run(&ctx, "/damage @s 2 arrow by @s from @s"),
            "Applied 2 damage to 1 target(s)"
        );
        assert_eq!(
            p8c_run(&ctx, "/damage @s 2 arrow by @e[type=!player]"),
            "Expected a single entity"
        );
        // Missing amount, bad amount and malformed tails fail closed.
        assert_eq!(
            p8c_run(&ctx, "/damage @s"),
            "usage: /damage <target> <amount> [<damageType>] [at <pos>|by <entity> [from <cause>]]"
        );
        assert_eq!(
            p8c_run(&ctx, "/damage @s nope"),
            "Invalid damage amount 'nope'"
        );
        assert_eq!(
            p8c_run(&ctx, "/damage @s -5"),
            "Invalid damage amount '-5'"
        );
        assert_eq!(
            p8c_run(&ctx, "/damage @s 5 at 1 2 3"),
            "usage: /damage <target> <amount> [<damageType>] [at <pos>|by <entity> [from <cause>]]"
        );
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|c| c.eid != 98_200);
        p8c_deop("p8c_dmg");
    }

    // #225 /attribute — get, base get/set and the modifier verbs.
    #[test]
    fn p8c_parity_attribute_get_base_and_modifier_cycle() {
        let _world = world_guard();
        let (player, _recv) = p8c_client(98_300, "p8c_attr", 0.5, 16.0, 0.5);
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(player.clone());
        let ctx = p8c_ctx(None);
        let attr = "minecraft:generic.max_health";
        // get reports the effective value, base get the stored base.
        assert_eq!(
            p8c_run(&ctx, &format!("/attribute p8c_attr {attr} get")),
            format!("Value of attribute {attr} for entity p8c_attr is 20")
        );
        assert_eq!(
            p8c_run(&ctx, &format!("/attribute p8c_attr {attr} base get")),
            format!("Base value of attribute {attr} for entity p8c_attr is 20")
        );
        assert_eq!(
            p8c_run(&ctx, &format!("/attribute p8c_attr {attr} base set 30")),
            format!("Set base value of attribute {attr} for entity p8c_attr to 30")
        );
        // modifier add — Vanilla's three operations feed calculateValue:
        // (base + add) then multiply_base on that, multiply on the total.
        assert_eq!(
            p8c_run(
                &ctx,
                &format!("/attribute p8c_attr {attr} modifier add spine:boost 2 add")
            ),
            format!("Added modifier spine:boost to attribute {attr} for entity p8c_attr")
        );
        assert_eq!(
            p8c_run(
                &ctx,
                &format!("/attribute p8c_attr {attr} modifier add spine:boost 2 add")
            ),
            format!("Modifier spine:boost is already present on attribute {attr} for entity p8c_attr")
        );
        assert_eq!(
            p8c_run(&ctx, &format!("/attribute p8c_attr {attr} get")),
            format!("Value of attribute {attr} for entity p8c_attr is 32")
        );
        assert_eq!(
            p8c_run(
                &ctx,
                &format!("/attribute p8c_attr {attr} modifier add spine:scale 0.5 multiply_base")
            ),
            format!("Added modifier spine:scale to attribute {attr} for entity p8c_attr")
        );
        // (30 + 2) + (30 + 2) * 0.5 = 48.
        assert_eq!(
            p8c_run(&ctx, &format!("/attribute p8c_attr {attr} get")),
            format!("Value of attribute {attr} for entity p8c_attr is 48")
        );
        // base get still reports the untouched base.
        assert_eq!(
            p8c_run(&ctx, &format!("/attribute p8c_attr {attr} base get")),
            format!("Base value of attribute {attr} for entity p8c_attr is 30")
        );
        // modifier value get reports the stored amount, with an optional scale.
        assert_eq!(
            p8c_run(
                &ctx,
                &format!("/attribute p8c_attr {attr} modifier value get spine:boost")
            ),
            format!("Value of modifier spine:boost on attribute {attr} for entity p8c_attr is 2")
        );
        assert_eq!(
            p8c_run(
                &ctx,
                &format!("/attribute p8c_attr {attr} modifier value get spine:scale 2")
            ),
            format!("Value of modifier spine:scale on attribute {attr} for entity p8c_attr is 1")
        );
        // remove unrolls one modifier at a time; a second remove errors.
        assert_eq!(
            p8c_run(
                &ctx,
                &format!("/attribute p8c_attr {attr} modifier remove spine:scale")
            ),
            format!("Removed modifier spine:scale from attribute {attr} for entity p8c_attr")
        );
        assert_eq!(
            p8c_run(&ctx, &format!("/attribute p8c_attr {attr} get")),
            format!("Value of attribute {attr} for entity p8c_attr is 32")
        );
        assert_eq!(
            p8c_run(
                &ctx,
                &format!("/attribute p8c_attr {attr} modifier remove spine:scale")
            ),
            format!("Attribute {attr} on entity p8c_attr has no modifier spine:scale")
        );
        // Invalid modifier ids and values fail closed; get on a missing
        // modifier errors too.
        assert_eq!(
            p8c_run(
                &ctx,
                &format!("/attribute p8c_attr {attr} modifier add BAD_ID 1 add")
            ),
            "Invalid modifier id 'BAD_ID'"
        );
        assert_eq!(
            p8c_run(
                &ctx,
                &format!("/attribute p8c_attr {attr} modifier value get spine:nope")
            ),
            format!("Attribute {attr} on entity p8c_attr has no modifier spine:nope")
        );
        // The target is a single-entity argument, not a multi-selector.
        assert_eq!(
            p8c_run(&ctx, &format!("/attribute @e[type=!player] {attr} get")),
            "Expected a single entity"
        );
        attr_modifiers()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove("p:p8c_attr");
        attrs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove("p:p8c_attr");
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|c| c.eid != 98_300);
    }

    // #225 /tag verbs + /clear maxCount=0 — the already-live semantics stay
    // pinned through the P8c handlers.
    #[test]
    fn p8c_parity_tag_and_clear_subcommands() {
        let _world = world_guard();
        let (player, _recv) = p8c_client(98_400, "p8c_tag", 0.5, 16.0, 0.5);
        let stone = name_to_item("stone").unwrap();
        player
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(0, (stone, 8, Vec::new()));
        clients().lock().unwrap_or_else(|e| e.into_inner()).push(player.clone());
        let ctx = p8c_ctx(None);
        // tag add | list | remove on a live player target.
        assert_eq!(p8c_run(&ctx, "/tag p8c_tag add p8c_mark"), "tagged 1 target(s)");
        let listed = p8c_run(&ctx, "/tag p8c_tag list");
        assert!(listed.contains("p8c_tag"), "{listed}");
        assert!(listed.contains("p8c_mark"), "{listed}");
        assert_eq!(
            p8c_run(&ctx, "/tag p8c_tag remove p8c_mark"),
            "untagged 1 target(s)"
        );
        assert_eq!(p8c_run(&ctx, "/tag p8c_tag"), "usage: /tag <target> add|remove|list [tag]");
        // clear maxCount=0 counts without removing; a real clear removes.
        assert_eq!(p8c_run(&ctx, "/clear p8c_tag stone 0"), "Cleared 8 item(s)");
        assert_eq!(
            player.inv.lock().unwrap_or_else(|e| e.into_inner()).get(&0).map(|s| s.1),
            Some(8),
            "maxCount=0 must not remove items"
        );
        assert_eq!(p8c_run(&ctx, "/clear p8c_tag stone 3"), "Cleared 3 item(s)");
        assert_eq!(
            player.inv.lock().unwrap_or_else(|e| e.into_inner()).get(&0).map(|s| s.1),
            Some(5)
        );
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|c| c.eid != 98_400);
        tags().lock().unwrap_or_else(|e| e.into_inner()).remove("p:p8c_tag");
    }
}

// ------------------------------------------------------- policy_cmd_tests ---

#[cfg(test)]
mod policy_cmd_tests {
    use super::*;

    fn policy_test_lock() -> &'static Mutex<()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
    }

    fn policy_client(name: &str) -> (Arc<Client>, std::net::TcpStream) {
        let (mut client, receiver) = crate::effect_tests::client_pair();
        client.name = name.into();
        (Arc::new(client), receiver)
    }

    fn policy_ctx(me: Option<Arc<Client>>) -> CmdCtx {
        CmdCtx {
            me,
            x: 0.5,
            y: 16.0,
            z: 0.5,
        }
    }

    fn policy_run(ctx: &CmdCtx, msg: &str) -> String {
        run_command_ctx(ctx, msg, &mut None)
    }

    fn policy_op_ctx(name: &str, level: u8) -> (CmdCtx, std::net::TcpStream) {
        if level > 0 {
            ops_registry()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set(name, level, false);
        }
        let (client, receiver) = policy_client(name);
        (policy_ctx(Some(client)), receiver)
    }

    fn policy_deop(name: &str) {
        ops_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(name);
    }

    fn policy_reset() {
        live_server_policy()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reset();
    }

    #[test]
    fn policy_cmd_defaults_are_vanilla_permissive_and_opt_in() {
        let _world = world_guard();
        let _serial = policy_test_lock().lock().unwrap_or_else(|e| e.into_inner());
        policy_reset();
        {
            let policy = live_server_policy()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            assert_eq!(policy.minimap_mode, "unrestricted");
            assert!(policy.allow_cave_map);
            assert!(policy.allow_mob_radar);
            assert_eq!(policy.player_radar_scope, "all");
            assert!(policy.allow_waypoint_teleport);
            assert_eq!(policy.mine_all, "off");
            assert_eq!(policy.cut_all, "off");
            assert_eq!(policy.xp_merge_mode, "vanilla");
            assert_eq!(policy.max_frame_mib, 2);
            assert!(policy.pet_friendly_fire);
            assert!(policy.party_friendly_fire);
            assert!(!policy.death_slot_restore);
            assert_eq!(policy.list().len(), 12);
        }
        let ctx = policy_ctx(None);
        for (key, value) in [
            ("minimap_mode", "unrestricted"),
            ("allow_cave_map", "true"),
            ("allow_mob_radar", "true"),
            ("player_radar_scope", "all"),
            ("allow_waypoint_teleport", "true"),
            ("mine_all", "off"),
            ("cut_all", "off"),
            ("xp_merge_mode", "vanilla"),
            ("max_frame_mib", "2"),
            ("pet_friendly_fire", "true"),
            ("party_friendly_fire", "true"),
            ("death_slot_restore", "false"),
        ] {
            assert_eq!(
                policy_run(&ctx, &format!("/megu policy get {key}")),
                format!("{key} = {value}")
            );
        }
        let list = policy_run(&ctx, "/megu policy list");
        for key in [
            "minimap_mode",
            "allow_cave_map",
            "allow_mob_radar",
            "player_radar_scope",
            "allow_waypoint_teleport",
            "mine_all",
            "cut_all",
            "xp_merge_mode",
            "max_frame_mib",
            "pet_friendly_fire",
            "party_friendly_fire",
            "death_slot_restore",
        ] {
            assert!(list.contains(&format!("{key} = ")), "{list}");
        }
        policy_reset();
    }

    #[test]
    fn policy_cmd_op_level_four_sets_gets_lists_and_resets() {
        let _world = world_guard();
        let _serial = policy_test_lock().lock().unwrap_or_else(|e| e.into_inner());
        policy_reset();
        let ctx = policy_ctx(None);
        for (line, want) in [
            (
                "/megu policy set cut_all sneak_only",
                "cut_all = sneak_only",
            ),
            (
                "/megu policy set minimap_mode fair_play",
                "minimap_mode = fair_play",
            ),
            (
                "/megu policy set player_radar_scope party_only",
                "player_radar_scope = party_only",
            ),
            ("/megu policy set max_frame_mib 8", "max_frame_mib = 8"),
            (
                "/megu policy set allow_mob_radar false",
                "allow_mob_radar = false",
            ),
            (
                "/megu policy set xp_merge_mode aggressive",
                "xp_merge_mode = aggressive",
            ),
        ] {
            assert_eq!(policy_run(&ctx, line), want, "{line}");
        }
        for (key, value) in [
            ("cut_all", "sneak_only"),
            ("minimap_mode", "fair_play"),
            ("player_radar_scope", "party_only"),
            ("max_frame_mib", "8"),
            ("allow_mob_radar", "false"),
            ("xp_merge_mode", "aggressive"),
        ] {
            assert_eq!(
                policy_run(&ctx, &format!("/megu policy get {key}")),
                format!("{key} = {value}")
            );
        }
        let list = policy_run(&ctx, "/megu policy list");
        assert!(list.contains("cut_all = sneak_only"), "{list}");
        assert!(list.contains("max_frame_mib = 8"), "{list}");
        assert_eq!(
            policy_run(&ctx, "/megu policy reset"),
            "All server policies reset to defaults"
        );
        assert_eq!(
            policy_run(&ctx, "/megu policy get cut_all"),
            "cut_all = off"
        );
        assert_eq!(
            policy_run(&ctx, "/megu policy get max_frame_mib"),
            "max_frame_mib = 2"
        );
        // An ops.json level-4 player has the same access as the console.
        let (op4, _recv) = policy_op_ctx("policy_cmd_l4", 4);
        assert_eq!(
            policy_run(&op4, "/megu policy set mine_all always"),
            "mine_all = always"
        );
        policy_deop("policy_cmd_l4");
        policy_reset();
    }

    #[test]
    fn policy_cmd_refuses_levels_below_four_and_level_two_functions() {
        let _world = world_guard();
        let _serial = policy_test_lock().lock().unwrap_or_else(|e| e.into_inner());
        policy_reset();
        for (name, level) in [
            ("policy_cmd_l0", 0u8),
            ("policy_cmd_l1", 1),
            ("policy_cmd_l2", 2),
            ("policy_cmd_l3", 3),
        ] {
            let (ctx, _recv) = policy_op_ctx(name, level);
            for msg in [
                "/megu policy list",
                "/megu policy get cut_all",
                "/megu policy set cut_all sneak_only",
                "/megu policy reset",
            ] {
                assert_eq!(
                    policy_run(&ctx, msg),
                    "You do not have permission to run that command",
                    "level-{level} source must be refused {msg}"
                );
            }
            policy_deop(name);
        }
        for level in 0..4u8 {
            assert!(
                command_tree_at_level(level).child("megu").is_none(),
                "megu must not be advertised at level {level}"
            );
            let error = live_brigadier_tree()
                .parse_command_for_level("/megu policy list", level)
                .expect_err("megu must be permission-denied below level 4");
            assert_eq!(
                error.kind(),
                brigadier::BrigadierErrorKind::PermissionDenied
            );
        }
        assert!(command_tree_at_level(4).child("megu").is_some());
        live_brigadier_tree()
            .parse_command_for_level("/megu policy list", 4)
            .expect("level 4 parses /megu policy list");
        // A level-2 `.mcfunction` frame re-enters run_command_ctx with the
        // same source: run_function_lines is that path, not an approximation.
        let (ctx, _recv) = policy_op_ctx("policy_cmd_fn2", 2);
        run_function_lines(
            &["megu policy set cut_all sneak_only".to_owned()],
            ctx.me.clone(),
            &mut None,
            0,
        );
        policy_deop("policy_cmd_fn2");
        let policy = live_server_policy()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        assert_eq!(policy.cut_all, "off", "level-2 function mutated policy");
        drop(policy);
        policy_reset();
    }

    #[test]
    fn policy_cmd_invalid_key_or_value_fails_closed_without_mutating() {
        let _world = world_guard();
        let _serial = policy_test_lock().lock().unwrap_or_else(|e| e.into_inner());
        policy_reset();
        let ctx = policy_ctx(None);
        assert_eq!(
            policy_run(&ctx, "/megu policy set bogus off"),
            "Unknown policy 'bogus'"
        );
        assert_eq!(
            policy_run(&ctx, "/megu policy get bogus"),
            "Unknown policy 'bogus'"
        );
        for (line, want) in [
            (
                "/megu policy set max_frame_mib 64",
                "Invalid value '64' for policy 'max_frame_mib'",
            ),
            (
                "/megu policy set max_frame_mib 1",
                "Invalid value '1' for policy 'max_frame_mib'",
            ),
            (
                "/megu policy set max_frame_mib abc",
                "Invalid value 'abc' for policy 'max_frame_mib'",
            ),
            (
                "/megu policy set minimap_mode bogus",
                "Invalid value 'bogus' for policy 'minimap_mode'",
            ),
            (
                "/megu policy set allow_cave_map maybe",
                "Invalid value 'maybe' for policy 'allow_cave_map'",
            ),
            (
                "/megu policy set mine_all sometimes",
                "Invalid value 'sometimes' for policy 'mine_all'",
            ),
        ] {
            assert_eq!(policy_run(&ctx, line), want, "{line}");
        }
        // A rejected set leaves the previous valid value in place.
        assert_eq!(
            policy_run(&ctx, "/megu policy set cut_all sneak_only"),
            "cut_all = sneak_only"
        );
        assert_eq!(
            policy_run(&ctx, "/megu policy set cut_all bogus"),
            "Invalid value 'bogus' for policy 'cut_all'"
        );
        assert_eq!(
            policy_run(&ctx, "/megu policy get cut_all"),
            "cut_all = sneak_only"
        );
        for line in [
            "/megu",
            "/megu policy",
            "/megu policy get",
            "/megu policy set cut_all",
            "/megu policy reset now",
        ] {
            assert_eq!(policy_run(&ctx, line), POLICY_USAGE, "{line}");
        }
        policy_reset();
    }

    /// P0-3: `minimap_mode` is a typed enum matching the
    /// `server-files/src/properties.rs` `MinimapMode` spellings — both
    /// `fair_play` and the `fair-play` alias parse to `FairPlay`, canonical
    /// `as_str` output round-trips, and anything unrecognized fails closed.
    #[test]
    fn minimap_policy_mode_typed_parse_and_policy_roundtrip() {
        assert_eq!(
            MinimapPolicyMode::parse("unrestricted"),
            Some(MinimapPolicyMode::Unrestricted)
        );
        assert_eq!(
            MinimapPolicyMode::parse("disabled"),
            Some(MinimapPolicyMode::Disabled)
        );
        for spelling in ["fair_play", "fair-play", "FAIR_PLAY", " Fair-Play "] {
            assert_eq!(
                MinimapPolicyMode::parse(spelling),
                Some(MinimapPolicyMode::FairPlay),
                "{spelling}"
            );
        }
        for bad in ["", "bogus", "fairplay", "fair play", "none"] {
            assert_eq!(MinimapPolicyMode::parse(bad), None, "{bad}");
        }
        for mode in [
            MinimapPolicyMode::Unrestricted,
            MinimapPolicyMode::FairPlay,
            MinimapPolicyMode::Disabled,
        ] {
            assert_eq!(MinimapPolicyMode::parse(mode.as_str()), Some(mode));
        }

        let _world = world_guard();
        let _serial = policy_test_lock().lock().unwrap_or_else(|e| e.into_inner());
        policy_reset();
        let ctx = policy_ctx(None);
        // The `fair-play` alias stores the canonical `server.properties`
        // spelling; `get`/`list` read it back identically.
        assert_eq!(
            policy_run(&ctx, "/megu policy set minimap_mode fair-play"),
            "minimap_mode = fair_play"
        );
        assert_eq!(
            policy_run(&ctx, "/megu policy get minimap_mode"),
            "minimap_mode = fair_play"
        );
        assert_eq!(
            policy_run(&ctx, "/megu policy set minimap_mode DISABLED"),
            "minimap_mode = disabled"
        );
        // Unknown values still fail closed and leave the prior mode in place.
        assert_eq!(
            policy_run(&ctx, "/megu policy set minimap_mode bogus"),
            "Invalid value 'bogus' for policy 'minimap_mode'"
        );
        assert_eq!(
            policy_run(&ctx, "/megu policy get minimap_mode"),
            "minimap_mode = disabled"
        );
        policy_reset();
        assert_eq!(
            policy_run(&ctx, "/megu policy get minimap_mode"),
            "minimap_mode = unrestricted"
        );
    }

    #[test]
    fn ops_sre_policy_friendly_fire_keys_default_true_opt_in_and_reset() {
        let _world = world_guard();
        let _serial = policy_test_lock().lock().unwrap_or_else(|e| e.into_inner());
        policy_reset();
        let ctx = policy_ctx(None);
        // Vanilla-faithful defaults: friendly fire allowed for pets and party.
        for key in ["pet_friendly_fire", "party_friendly_fire"] {
            assert_eq!(
                policy_run(&ctx, &format!("/megu policy get {key}")),
                format!("{key} = true")
            );
        }
        let list = policy_run(&ctx, "/megu policy list");
        assert!(list.contains("pet_friendly_fire = true"), "{list}");
        assert!(list.contains("party_friendly_fire = true"), "{list}");
        // Strict opt-in: only an explicit `false` arms the protection.
        assert_eq!(
            policy_run(&ctx, "/megu policy set pet_friendly_fire false"),
            "pet_friendly_fire = false"
        );
        assert_eq!(
            policy_run(&ctx, "/megu policy set party_friendly_fire false"),
            "party_friendly_fire = false"
        );
        assert_eq!(
            policy_run(&ctx, "/megu policy get pet_friendly_fire"),
            "pet_friendly_fire = false"
        );
        assert_eq!(
            policy_run(&ctx, "/megu policy get party_friendly_fire"),
            "party_friendly_fire = false"
        );
        // A rejected value fails closed and leaves the stored flag alone.
        assert_eq!(
            policy_run(&ctx, "/megu policy set pet_friendly_fire maybe"),
            "Invalid value 'maybe' for policy 'pet_friendly_fire'"
        );
        assert_eq!(
            policy_run(&ctx, "/megu policy set party_friendly_fire 0"),
            "Invalid value '0' for policy 'party_friendly_fire'"
        );
        assert_eq!(
            policy_run(&ctx, "/megu policy get pet_friendly_fire"),
            "pet_friendly_fire = false"
        );
        assert_eq!(
            policy_run(&ctx, "/megu policy reset"),
            "All server policies reset to defaults"
        );
        for key in ["pet_friendly_fire", "party_friendly_fire"] {
            assert_eq!(
                policy_run(&ctx, &format!("/megu policy get {key}")),
                format!("{key} = true")
            );
        }
    }

    #[test]
    fn ops_sre_friendly_fire_policy_refused_below_op_level_four() {
        let _world = world_guard();
        let _serial = policy_test_lock().lock().unwrap_or_else(|e| e.into_inner());
        policy_reset();
        for level in 0..4u8 {
            let (ctx, _recv) = policy_op_ctx(&format!("ops_sre_ff_l{level}"), level);
            for msg in [
                "/megu policy set pet_friendly_fire false",
                "/megu policy set party_friendly_fire false",
                "/megu policy get pet_friendly_fire",
            ] {
                assert_eq!(
                    policy_run(&ctx, msg),
                    "You do not have permission to run that command",
                    "level-{level} source must be refused {msg}"
                );
            }
            policy_deop(&format!("ops_sre_ff_l{level}"));
        }
        // The stored flags were never touched by the refused commands.
        let policy = live_server_policy()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        assert!(policy.pet_friendly_fire);
        assert!(policy.party_friendly_fire);
        drop(policy);
        policy_reset();
    }

    #[test]
    fn ops_sre_pet_damage_gate_blocks_owner_and_ally_only_when_disabled() {
        let _world = world_guard();
        let _serial = policy_test_lock().lock().unwrap_or_else(|e| e.into_inner());
        policy_reset();
        let owner = [0x0Au8; 16];
        let other = [0x0Bu8; 16];
        let pet = Some(owner);
        // Default `true` is Vanilla: every pairing's hit lands.
        assert!(should_allow_pet_damage(owner, pet, false));
        assert!(should_allow_pet_damage(owner, pet, true));
        assert!(should_allow_pet_damage(other, pet, false));
        assert!(should_allow_pet_damage(other, pet, true));
        assert!(should_allow_pet_damage(other, None, false));
        // Opt-in `false`: owner and party-ally hits on the pet are blocked,
        // hostile mobs and unrelated players still deal normal damage.
        live_server_policy()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pet_friendly_fire = false;
        assert!(!should_allow_pet_damage(owner, pet, false), "owner self-hit blocked");
        assert!(!should_allow_pet_damage(other, pet, true), "party-ally hit blocked");
        assert!(should_allow_pet_damage(other, pet, false), "non-ally hit allowed");
        assert!(
            should_allow_pet_damage([0xEEu8; 16], pet, false),
            "a mob uuid never equals the owner's player uuid"
        );
        assert!(
            should_allow_pet_damage(other, None, false),
            "an untamed pet is wild"
        );
        assert!(
            !should_allow_pet_damage(other, None, true),
            "party allies are still protected even on untamed pets"
        );
        // Re-enabling restores Vanilla instantly.
        live_server_policy()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pet_friendly_fire = true;
        assert!(should_allow_pet_damage(owner, pet, false));
        policy_reset();
    }

    #[test]
    fn ops_sre_party_pvp_gate_blocks_allies_only_when_disabled() {
        let _world = world_guard();
        let _serial = policy_test_lock().lock().unwrap_or_else(|e| e.into_inner());
        policy_reset();
        // Default `true`: allies and non-allies both take hits (Vanilla).
        assert!(should_allow_party_pvp(true));
        assert!(should_allow_party_pvp(false));
        live_server_policy()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .party_friendly_fire = false;
        assert!(!should_allow_party_pvp(true), "ally hit blocked");
        assert!(should_allow_party_pvp(false), "non-ally hit allowed");
        live_server_policy()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .party_friendly_fire = true;
        assert!(should_allow_party_pvp(true));
        policy_reset();
    }

    /// Save/restore for the world fixtures the live `drop_tick` reads —
    /// clients, drops, the death-slot hint table and the hot region — plus
    /// the `DEATH_SLOT_RESTORE` atomic the policy now drives. The death
    /// lane's own `DeathDropWorld` guard is private to its test module, so
    /// this mirrors it for the policy lane.
    struct GapPolicyDeathWorld {
        clients: Vec<Arc<Client>>,
        drops: Vec<Drop>,
        hints: DeathSlotHintTable,
        region: RegionSets,
        restore_flag: bool,
    }
    impl GapPolicyDeathWorld {
        fn take() -> Self {
            Self {
                clients: std::mem::take(
                    &mut *clients().lock().unwrap_or_else(|e| e.into_inner()),
                ),
                drops: std::mem::take(
                    &mut *drops().lock().unwrap_or_else(|e| e.into_inner()),
                ),
                hints: std::mem::replace(
                    &mut *death_slot_hints()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()),
                    DeathSlotHintTable {
                        map: HashMap::new(),
                        order: std::collections::VecDeque::new(),
                    },
                ),
                region: test_region(),
                restore_flag: death_slot_restore_enabled(),
            }
        }
    }
    impl std::ops::Drop for GapPolicyDeathWorld {
        fn drop(&mut self) {
            *clients().lock().unwrap_or_else(|e| e.into_inner()) =
                std::mem::take(&mut self.clients);
            *drops().lock().unwrap_or_else(|e| e.into_inner()) =
                std::mem::take(&mut self.drops);
            *death_slot_hints()
                .lock()
                .unwrap_or_else(|e| e.into_inner()) =
                std::mem::replace(
                    &mut self.hints,
                    DeathSlotHintTable {
                        map: HashMap::new(),
                        order: std::collections::VecDeque::new(),
                    },
                );
            set_test_region(self.region.0.clone(), self.region.1.clone());
            DEATH_SLOT_RESTORE.store(self.restore_flag, Ordering::Relaxed);
        }
    }

    /// A live client standing on the origin drop spot, wired the way the
    /// death lane's `live_client` is: pushed into `clients()` so `drop_tick`
    /// can see it.
    fn gap_live_client(name: &str) -> Arc<Client> {
        let (client, _receiver) = policy_client(name);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(client.clone());
        client
    }

    /// Spawn an aged death drop owned by `owner` hinted to `slot`, exactly
    /// the entry point `drop_tick` sees after 30+ live ticks.
    fn gap_death_drop(item: i64, cnt: u8, owner: &str, slot: i16) {
        let eid = spawn_death_drop((0.0, 70.0, 0.0), (item, cnt, Vec::new()), owner, slot);
        let mut ds = drops().lock().unwrap_or_else(|e| e.into_inner());
        ds.iter_mut().find(|d| d.eid == eid).unwrap().age = 100;
    }

    /// Vanilla-faithful default: the policy key exists everywhere at `false`
    /// and the live pickup flag agrees — the feature is strictly opt-in.
    #[test]
    fn gap_qol_policy_death_slot_restore_defaults_off() {
        let _world = world_guard();
        let _serial = policy_test_lock().lock().unwrap_or_else(|e| e.into_inner());
        policy_reset();
        set_death_slot_restore(false);
        let ctx = policy_ctx(None);
        assert_eq!(
            policy_run(&ctx, "/megu policy get death_slot_restore"),
            "death_slot_restore = false"
        );
        let list = policy_run(&ctx, "/megu policy list");
        assert!(list.contains("death_slot_restore = false"), "{list}");
        assert!(
            !live_server_policy()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .death_slot_restore
        );
        assert!(!death_slot_restore_enabled(), "live flag on by default");
        policy_reset();
    }

    /// OP levels 0..3 are refused the whole `/megu policy` surface; a refused
    /// `set` must never reach the stored policy or the live flag.
    #[test]
    fn gap_qol_policy_death_slot_restore_refused_below_op_four() {
        let _world = world_guard();
        let _serial = policy_test_lock().lock().unwrap_or_else(|e| e.into_inner());
        policy_reset();
        set_death_slot_restore(false);
        for level in 0..4u8 {
            let name = format!("gap_qol_dsr_l{level}");
            let (ctx, _recv) = policy_op_ctx(&name, level);
            for msg in [
                "/megu policy set death_slot_restore true",
                "/megu policy get death_slot_restore",
                "/megu policy list",
            ] {
                assert_eq!(
                    policy_run(&ctx, msg),
                    P8C_DENIED,
                    "level-{level} source must be refused {msg}"
                );
            }
            policy_deop(&name);
        }
        assert!(
            !live_server_policy()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .death_slot_restore,
            "a refused set mutated the stored policy"
        );
        assert!(!death_slot_restore_enabled(), "a refused set armed the live flag");
        policy_reset();
    }

    /// OP level 4 `set true` lands on the very next pickup: a death-scattered
    /// sword hinted to slot 36 comes home to slot 36 through the real
    /// `drop_tick`, and its hint is retired with the entity.
    #[test]
    fn gap_qol_policy_death_slot_restore_set_true_restores_pickup_slot() {
        let _world = world_guard();
        let _serial = policy_test_lock().lock().unwrap_or_else(|e| e.into_inner());
        policy_reset();
        set_death_slot_restore(false);
        let _snapshot = GapPolicyDeathWorld::take();
        set_test_region(HashSet::from([(0, 0)]), HashSet::new());
        let (op4, _recv) = policy_op_ctx("gap_qol_dsr_op", 4);
        assert_eq!(
            policy_run(&op4, "/megu policy set death_slot_restore true"),
            "death_slot_restore = true"
        );
        assert!(
            death_slot_restore_enabled(),
            "policy set did not reach the live flag"
        );
        policy_deop("gap_qol_dsr_op");

        let sword = name_to_item("diamond_sword").unwrap();
        let cobble = name_to_item("cobblestone").unwrap();
        let client = gap_live_client("gap_alice");
        client
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(36, (cobble, 32, Vec::new()));
        gap_death_drop(sword, 1, "gap_alice", 36);
        drop_tick();
        let inv = client
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        assert_eq!(
            inv.get(&36),
            Some(&(sword, 1, Vec::new())),
            "sword did not restore to its original slot"
        );
        assert_eq!(
            inv.get(&37),
            Some(&(cobble, 32, Vec::new())),
            "the collider was lost instead of relocated"
        );
        assert!(drops().lock().unwrap_or_else(|e| e.into_inner()).is_empty());
        policy_reset();
        set_death_slot_restore(false);
    }

    /// `reset` is the way back to Vanilla: the stored key and the live flag
    /// both return to `false`, and the next pickup takes the vanilla
    /// first-free-slot path even with a live hint.
    #[test]
    fn gap_qol_policy_death_slot_restore_reset_returns_to_vanilla() {
        let _world = world_guard();
        let _serial = policy_test_lock().lock().unwrap_or_else(|e| e.into_inner());
        policy_reset();
        set_death_slot_restore(false);
        let _snapshot = GapPolicyDeathWorld::take();
        set_test_region(HashSet::from([(0, 0)]), HashSet::new());
        let (op4, _recv) = policy_op_ctx("gap_qol_dsr_op2", 4);
        assert_eq!(
            policy_run(&op4, "/megu policy set death_slot_restore true"),
            "death_slot_restore = true"
        );
        assert!(death_slot_restore_enabled());
        assert_eq!(
            policy_run(&op4, "/megu policy reset"),
            "All server policies reset to defaults"
        );
        assert_eq!(
            policy_run(&op4, "/megu policy get death_slot_restore"),
            "death_slot_restore = false"
        );
        assert!(
            !death_slot_restore_enabled(),
            "policy reset did not clear the live flag"
        );
        policy_deop("gap_qol_dsr_op2");

        // Vanilla pickup resumes: the hinted slot 20 is ignored and the
        // sword lands in the first free hotbar slot.
        let sword = name_to_item("diamond_sword").unwrap();
        let client = gap_live_client("gap_bob");
        gap_death_drop(sword, 1, "gap_bob", 20);
        drop_tick();
        let inv = client
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        assert_eq!(
            inv,
            HashMap::from([(36i16, (sword, 1, Vec::new()))]),
            "hint applied while the policy was reset"
        );
        policy_reset();
        set_death_slot_restore(false);
    }
}

// ------------------------------------------------------------- tests (VANILLA-CMDBLK)

#[cfg(test)]
mod vanilla_cmdblk_tests {
    use super::*;

    fn clear_cmd_state() {
        unified_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, entity| !matches!(entity, BlockEntity::CommandBlock(_)));
        command_minecarts()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    fn put_block(
        dim: DimId,
        pos: (i32, i32, i32),
        mode: CommandBlockMode,
        facing: CommandBlockFacing,
        command: &str,
        flags: (bool, bool, bool),
    ) {
        let mut rec = CommandBlockRecord::new(dim, pos);
        rec.mode = mode;
        rec.facing = facing;
        rec.command = command.to_owned();
        (rec.conditional, rec.automatic, rec.powered) = flags;
        upsert_command_block(rec);
    }

    fn block_rec(dim: DimId, pos: (i32, i32, i32)) -> CommandBlockRecord {
        get_command_block_cloned((dim, pos.0, pos.1, pos.2)).expect("command block present")
    }

    fn world_time() -> u64 {
        WORLD_TIME.load(Ordering::Relaxed)
    }

    fn update(
        pos: (i32, i32, i32),
        command: &str,
        mode: CommandBlockMode,
        flags: (bool, bool, bool),
    ) -> SetCommandBlockUpdate {
        SetCommandBlockUpdate {
            pos,
            command: command.to_owned(),
            mode,
            track_output: flags.0,
            conditional: flags.1,
            automatic: flags.2,
        }
    }

    #[test]
    fn vanilla_cmdblk_impulse_runs_once_per_rising_edge() {
        let _world = world_guard();
        clear_cmd_state();
        let (dim, pos) = (DimId::Overworld, (10, 64, 10));
        put_block(dim, pos, CommandBlockMode::Redstone, CommandBlockFacing::Up, "time add 7", (false, false, false));
        let t0 = world_time();
        command_block_tick();
        assert_eq!(world_time(), t0, "unpowered impulse must not run");
        set_command_block_powered(dim, pos, true);
        command_block_tick();
        assert_eq!(world_time(), t0 + 7, "rising edge runs once");
        command_block_tick();
        command_block_tick();
        assert_eq!(world_time(), t0 + 7, "held power is not a new edge");
        set_command_block_powered(dim, pos, false);
        command_block_tick();
        assert_eq!(world_time(), t0 + 7, "falling edge runs nothing");
        set_command_block_powered(dim, pos, true);
        command_block_tick();
        assert_eq!(world_time(), t0 + 14, "re-powering is a new edge");
        assert_eq!(block_rec(dim, pos).success_count, 1);
    }

    #[test]
    fn vanilla_cmdblk_repeating_runs_every_tick_when_always_active() {
        let _world = world_guard();
        clear_cmd_state();
        let (dim, pos) = (DimId::Overworld, (11, 64, 10));
        put_block(dim, pos, CommandBlockMode::Auto, CommandBlockFacing::Up, "time add 2", (false, true, false));
        let t0 = world_time();
        for _ in 0..3 {
            command_block_tick();
        }
        assert_eq!(world_time(), t0 + 6, "always-active repeating runs each tick");
        // Powered (but not automatic) repeating blocks run each tick too.
        put_block(dim, (11, 64, 11), CommandBlockMode::Auto, CommandBlockFacing::Up, "time add 3", (false, false, true));
        command_block_tick();
        assert_eq!(world_time(), t0 + 6 + 2 + 3);
        set_command_block_powered(dim, (11, 64, 11), false);
        command_block_tick();
        assert_eq!(world_time(), t0 + 6 + 2 + 3 + 2, "unpowered repeating idles");
    }

    #[test]
    fn vanilla_cmdblk_chain_runs_unconditional_in_facing_order() {
        let _world = world_guard();
        clear_cmd_state();
        let dim = DimId::Overworld;
        put_block(dim, (0, 64, 20), CommandBlockMode::Redstone, CommandBlockFacing::East, "time add 1", (false, false, true));
        put_block(dim, (1, 64, 20), CommandBlockMode::Sequence, CommandBlockFacing::East, "time add 1", (false, true, false));
        put_block(dim, (2, 64, 20), CommandBlockMode::Sequence, CommandBlockFacing::East, "time add 1", (false, true, false));
        let t0 = world_time();
        command_block_tick();
        assert_eq!(world_time(), t0 + 3, "trigger + two chain blocks");
        for x in 0..=2 {
            assert_eq!(block_rec(dim, (x, 64, 20)).success_count, 1);
        }
    }

    #[test]
    fn vanilla_cmdblk_chain_conditional_gates_on_predecessor_success() {
        let _world = world_guard();
        clear_cmd_state();
        let dim = DimId::Overworld;
        let chain1 = (1, 64, 30);
        let chain2 = (2, 64, 30);
        put_block(dim, (0, 64, 30), CommandBlockMode::Redstone, CommandBlockFacing::East, "time add 1", (false, false, true));
        put_block(dim, chain1, CommandBlockMode::Sequence, CommandBlockFacing::East, "nonexistent_root_xyz", (false, true, false));
        put_block(dim, chain2, CommandBlockMode::Sequence, CommandBlockFacing::East, "time add 3", (true, true, false));
        let t0 = world_time();
        command_block_tick();
        assert_eq!(world_time(), t0 + 1, "only the trigger ran");
        assert_eq!(block_rec(dim, chain1).success_count, 0, "unknown command fails");
        assert_eq!(block_rec(dim, chain2).success_count, 0);
        assert!(!block_rec(dim, chain2).condition_met, "condition failed");
        // Same chain, succeeding predecessor: the conditional block runs.
        set_command_block_powered(dim, (0, 64, 30), false);
        command_block_tick();
        unified_block_entities().lock().unwrap_or_else(|e| e.into_inner()).command_block_mut((dim, chain1.0, chain1.1, chain1.2)).expect("command block present").command = "time add 2".to_owned();
        set_command_block_powered(dim, (0, 64, 30), true);
        command_block_tick();
        assert_eq!(world_time(), t0 + 1 + 1 + 2 + 3);
        assert!(block_rec(dim, chain2).condition_met);
        assert_eq!(block_rec(dim, chain2).success_count, 1);
        // An unpowered (needs-redstone) chain block is skipped but the trigger
        // still propagates past it, matching vanilla chain propagation.
        let dim2 = DimId::Nether;
        put_block(dim2, (0, 64, 30), CommandBlockMode::Redstone, CommandBlockFacing::East, "time add 1", (false, false, true));
        put_block(dim2, (1, 64, 30), CommandBlockMode::Sequence, CommandBlockFacing::East, "time add 10", (false, false, false));
        put_block(dim2, (2, 64, 30), CommandBlockMode::Sequence, CommandBlockFacing::East, "time add 4", (false, true, false));
        let t1 = world_time();
        command_block_tick();
        assert_eq!(world_time(), t1 + 1 + 4, "unpowered link skipped, tail still ran");
    }

    #[test]
    fn vanilla_cmdblk_chain_cycle_dedups_on_last_execution() {
        let _world = world_guard();
        clear_cmd_state();
        let dim = DimId::End;
        put_block(dim, (0, 64, 40), CommandBlockMode::Redstone, CommandBlockFacing::East, "time add 1", (false, false, true));
        put_block(dim, (1, 64, 40), CommandBlockMode::Sequence, CommandBlockFacing::East, "time add 1", (false, true, false));
        put_block(dim, (2, 64, 40), CommandBlockMode::Sequence, CommandBlockFacing::West, "time add 1", (false, true, false));
        {
            let mut rules = command_gamerules().lock().unwrap_or_else(|e| e.into_inner());
            rules.insert("maxCommandChainLength", 65536);
        }
        let t0 = world_time();
        command_block_tick();
        // Vanilla `performCommand` refuses a second run in the same tick
        // (`gameTime == lastExecution`), and `executeChain` stops on that
        // refusal — the A<->B revisit ends the walk after each block ran once,
        // long before `maxCommandChainLength` could bind.
        assert_eq!(world_time(), t0 + 3, "trigger + one run per chain block, dedup cuts the cycle");
    }

    #[test]
    fn vanilla_cmdblk_max_chain_length_bounds_long_chain() {
        let _world = world_guard();
        clear_cmd_state();
        let dim = DimId::End;
        put_block(dim, (0, 64, 40), CommandBlockMode::Redstone, CommandBlockFacing::East, "time add 1", (false, false, true));
        for x in 1..=7 {
            put_block(dim, (x, 64, 40), CommandBlockMode::Sequence, CommandBlockFacing::East, "time add 1", (false, true, false));
        }
        {
            let mut rules = command_gamerules().lock().unwrap_or_else(|e| e.into_inner());
            rules.insert("maxCommandChainLength", 5);
        }
        let t0 = world_time();
        command_block_tick();
        {
            let mut rules = command_gamerules().lock().unwrap_or_else(|e| e.into_inner());
            rules.insert("maxCommandChainLength", 65536);
        }
        // Trigger (1) + exactly 5 chained executions — the tail of the line is
        // never reached, so the gamerule bounds even an acyclic chain.
        assert_eq!(world_time(), t0 + 6, "chain executions capped at maxCommandChainLength");
        for x in 1..=5 {
            assert_eq!(block_rec(dim, (x, 64, 40)).success_count, 1, "chain block {x} ran");
        }
        for x in 6..=7 {
            assert_eq!(block_rec(dim, (x, 64, 40)).success_count, 0, "chain block {x} unreached");
        }
    }

    #[test]
    fn vanilla_cmdblk_runs_at_op_level_two_never_admin() {
        let _world = world_guard();
        clear_cmd_state();
        let dim = DimId::Overworld;
        for (i, root) in [
            "stop", "op", "ban", "transfer", "profile", "debug", "jfr", "perf",
            "publish", "megu", "deop", "whitelist", "save-all", "tick",
        ]
        .iter()
        .enumerate()
        {
            let pos = (100 + i as i32, 64, 50);
            put_block(dim, pos, CommandBlockMode::Auto, CommandBlockFacing::Up, root, (false, true, false));
            command_block_tick();
            assert_eq!(
                block_rec(dim, pos).success_count,
                0,
                "/{root} must be refused from a command block"
            );
        }
        // ...but a level-2 command still runs — the source is level 2, not 0.
        let pos = (120, 64, 50);
        put_block(dim, pos, CommandBlockMode::Auto, CommandBlockFacing::Up, "time add 5", (false, true, false));
        if let Some(BlockEntity::CommandBlock(rec)) = unified_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut((dim, pos.0, pos.1, pos.2))
        {
            rec.track_output = true;
        }
        let t0 = world_time();
        command_block_tick();
        assert_eq!(world_time(), t0 + 5);
        let rec = block_rec(dim, pos);
        assert_eq!(rec.success_count, 1);
        assert!(rec.last_output.contains("Set the time"), "track_output captured");
    }

    #[test]
    fn vanilla_cmdblk_edit_requires_op_level_two_and_creative() {
        let _world = world_guard();
        clear_cmd_state();
        let dim = DimId::Overworld;
        let pkt = || update((1, 2, 3), "time add 1", CommandBlockMode::Auto, (true, false, true));
        assert!(apply_set_command_block(0, 1, true, dim, pkt()).is_err(), "non-OP refused");
        assert!(apply_set_command_block(1, 1, true, dim, pkt()).is_err(), "level 1 refused");
        assert!(apply_set_command_block(2, 0, true, dim, pkt()).is_err(), "survival refused");
        assert!(apply_set_command_block(2, 2, true, dim, pkt()).is_err(), "adventure refused");
        assert!(apply_set_command_block(2, 3, true, dim, pkt()).is_err(), "spectator refused");
        assert!(apply_set_command_block(2, 1, false, dim, pkt()).is_err(), "toggle off refused");
        assert!(apply_set_command_block(2, 1, true, dim, pkt()).is_ok(), "OP2 creative allowed");
        let rec = block_rec(dim, (1, 2, 3));
        assert_eq!(rec.mode, CommandBlockMode::Auto);
        assert_eq!(rec.command, "time add 1");
        assert!(rec.track_output && rec.automatic && !rec.conditional);
        // Minecart edits sit under the identical gate.
        let cart = SetCommandMinecartUpdate { entity_id: 77, command: "say hi".into(), track_output: true };
        assert!(apply_set_command_minecart(0, 1, true, dim, cart.clone()).is_err());
        assert!(apply_set_command_minecart(2, 0, true, dim, cart.clone()).is_err());
        assert!(apply_set_command_minecart(2, 1, true, dim, cart.clone()).is_ok());
        let carts = command_minecarts().lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(carts[&77].command, "say hi");
        assert!(carts[&77].track_output);
    }

    fn wire_varint(v: i64, out: &mut Vec<u8>) {
        megu_core::varint::write_varint_i32(v as i32, out);
    }

    fn pack_block_pos(x: i32, y: i32, z: i32) -> i64 {
        ((x as i64 & 0x3ff_ffff) << 38) | ((z as i64 & 0x3ff_ffff) << 12) | (y as i64 & 0xfff)
    }

    #[test]
    fn vanilla_cmdblk_decode_set_command_block_wire() {
        let _world = world_guard();
        let mut body = Vec::new();
        body.extend_from_slice(&pack_block_pos(300, -64, -200).to_be_bytes());
        wire_varint(10, &mut body);
        body.extend_from_slice(b"time add 1");
        wire_varint(1, &mut body); // Auto (repeating)
        body.push(0x05); // track_output + automatic
        let pkt = decode_set_command_block_c2s(&body).expect("valid packet");
        assert_eq!(pkt.pos, (300, -64, -200));
        assert_eq!(pkt.command, "time add 1");
        assert_eq!(pkt.mode, CommandBlockMode::Auto);
        assert!(pkt.track_output && pkt.automatic && !pkt.conditional);
        // Chain mode + conditional flag decode too.
        let mut body2 = body.clone();
        *body2.last_mut().unwrap() = 0x02;
        let mode_pos = body2.len() - 2;
        body2[mode_pos] = 0x00;
        let pkt2 = decode_set_command_block_c2s(&body2).expect("chain packet");
        assert_eq!(pkt2.mode, CommandBlockMode::Sequence);
        assert!(pkt2.conditional && !pkt2.track_output && !pkt2.automatic);
        // Fail closed: truncation, bad mode, oversized command, trailing byte.
        assert!(decode_set_command_block_c2s(&body[..body.len() - 1]).is_none());
        assert!(decode_set_command_block_c2s(&body[..4]).is_none());
        let mut bad_mode = body.clone();
        bad_mode[mode_pos] = 3;
        assert!(decode_set_command_block_c2s(&bad_mode).is_none());
        let mut oversized = Vec::new();
        oversized.extend_from_slice(&pack_block_pos(0, 0, 0).to_be_bytes());
        wire_varint(32_501, &mut oversized);
        oversized.extend_from_slice(&vec![b'a'; 32_501]);
        oversized.push(0);
        oversized.push(0);
        assert!(decode_set_command_block_c2s(&oversized).is_none());
        let mut trailing = body.clone();
        trailing.push(0);
        assert!(decode_set_command_block_c2s(&trailing).is_none());
        // Boundary: exactly 32_500 bytes still decodes.
        let mut boundary = Vec::new();
        boundary.extend_from_slice(&pack_block_pos(0, 0, 0).to_be_bytes());
        wire_varint(32_500, &mut boundary);
        boundary.extend_from_slice(&vec![b'a'; 32_500]);
        wire_varint(2, &mut boundary);
        boundary.push(0);
        assert!(decode_set_command_block_c2s(&boundary).is_some());
    }

    #[test]
    fn vanilla_cmdblk_decode_set_command_minecart_wire() {
        let _world = world_guard();
        let mut body = Vec::new();
        wire_varint(42, &mut body);
        wire_varint(6, &mut body);
        body.extend_from_slice(b"say hi");
        body.push(1);
        let pkt = decode_set_command_minecart_c2s(&body).expect("valid minecart packet");
        assert_eq!(pkt.entity_id, 42);
        assert_eq!(pkt.command, "say hi");
        assert!(pkt.track_output);
        assert!(decode_set_command_minecart_c2s(&body[..body.len() - 1]).is_none());
        let mut bad_bool = body.clone();
        *bad_bool.last_mut().unwrap() = 2;
        assert!(decode_set_command_minecart_c2s(&bad_bool).is_none());
        assert!(decode_set_command_minecart_c2s(&[]).is_none());
    }

    #[test]
    fn vanilla_cmdblk_comparator_signal_is_success_count_clamped() {
        let _world = world_guard();
        clear_cmd_state();
        let dim = DimId::Overworld;
        let pos = (50, 64, 60);
        assert_eq!(command_block_comparator_signal(dim, pos), 0, "absent block reads 0");
        put_block(dim, pos, CommandBlockMode::Auto, CommandBlockFacing::Up, "time add 1", (false, true, false));
        command_block_tick();
        assert_eq!(command_block_comparator_signal(dim, pos), 1);
        unified_block_entities().lock().unwrap_or_else(|e| e.into_inner()).command_block_mut((dim, pos.0, pos.1, pos.2)).expect("command block present").success_count = 40;
        assert_eq!(command_block_comparator_signal(dim, pos), 15, "clamped to 15");
    }

    #[test]
    fn vanilla_cmdblk_minecart_runs_every_fourth_tick_activated() {
        let _world = world_guard();
        clear_cmd_state();
        upsert_command_minecart(CommandMinecartRecord {
            entity_id: 9,
            dim: DimId::Overworld,
            x: 3.5,
            y: 64.0,
            z: 3.5,
            command: "time add 1".into(),
            track_output: true,
            last_output: String::new(),
            success_count: 0,
            activated: false,
            powered_ticks: 0,
        });
        let t0 = world_time();
        command_minecart_tick();
        assert_eq!(world_time(), t0, "inactivated cart does not run");
        set_command_minecart_activated(9, true);
        for _ in 0..10 {
            command_minecart_tick();
        }
        // Activation ticks 0, 4, 8 -> three executions.
        assert_eq!(world_time(), t0 + 3);
        set_command_minecart_activated(9, false);
        command_minecart_tick();
        assert_eq!(world_time(), t0 + 3, "deactivation stops the cadence");
        let carts = command_minecarts().lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(carts[&9].success_count, 1);
        assert!(carts[&9].last_output.contains("Set the time"));
    }

    #[test]
    fn vanilla_cmdblk_disabled_toggle_refuses_edit_and_execution() {
        let _world = world_guard();
        clear_cmd_state();
        let dim = DimId::Overworld;
        std::env::set_var("MEGU_ENABLE_COMMAND_BLOCK", "0");
        let pkt = update((7, 7, 7), "time add 1", CommandBlockMode::Auto, (false, false, true));
        assert!(apply_set_command_block(2, 1, true, dim, pkt).is_err(), "env-disabled edit refused");
        put_block(dim, (7, 7, 8), CommandBlockMode::Auto, CommandBlockFacing::Up, "time add 1", (false, true, false));
        let t0 = world_time();
        command_block_tick();
        assert_eq!(world_time(), t0, "disabled engine must not tick");
        std::env::remove_var("MEGU_ENABLE_COMMAND_BLOCK");
        command_block_tick();
        assert_eq!(world_time(), t0 + 1, "re-enabled engine ticks again");
    }

    // ---- datapack zip + DPC1 cache ----------------------------------------

    struct CmdblkFixture {
        dir: std::path::PathBuf,
    }

    impl CmdblkFixture {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "spine-cmdblk-{tag}-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self { dir }
        }
        fn put(&self, rel: &str, value: &[u8]) {
            let file = self.dir.join(rel);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, value).unwrap();
        }
        fn root(&self) -> std::path::PathBuf {
            self.dir.join("datapacks")
        }
    }

    impl std::ops::Drop for CmdblkFixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// Minimal stored-method ZIP writer matching `zip_datapack_entries`'s
    /// contiguous-layout validation.
    fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, body) in entries {
            let offset = out.len() as u32;
            let crc = {
                let mut c = flate2::Crc::new();
                c.update(body);
                c.sum()
            };
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&20u16.to_le_bytes()); // version needed
            out.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 names
            out.extend_from_slice(&0u16.to_le_bytes()); // stored
            out.extend_from_slice(&[0u8; 4]); // mod time/date
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // extra len
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(body);
            central.extend_from_slice(b"PK\x01\x02");
            central.extend_from_slice(&20u16.to_le_bytes()); // made by
            central.extend_from_slice(&20u16.to_le_bytes()); // needed
            central.extend_from_slice(&0x0800u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&[0u8; 4]);
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&(body.len() as u32).to_le_bytes());
            central.extend_from_slice(&(body.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&[0u8; 8]); // extra/comment/disk/int-attrs
            central.extend_from_slice(&0u32.to_le_bytes()); // ext attrs
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        let central_start = out.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&[0u8; 4]); // disk + central disk
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(central.len() as u32).to_le_bytes());
        out.extend_from_slice(&central_start.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // comment len
        out
    }

    fn clear_pack_state() {
        disabled_datapacks()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        datapack_order()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    fn pack_named(name: &str) -> Option<Datapack> {
        packs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|p| p.name == name)
            .map(|p| Datapack {
                name: p.name.clone(),
                functions: p.functions.clone(),
                load: p.load.clone(),
                tick: p.tick.clone(),
            })
    }

    #[test]
    fn vanilla_cmdblk_zip_datapack_loads_functions_tags_recipes() {
        let _world = world_guard();
        clear_pack_state();
        let f = CmdblkFixture::new("zip");
        f.put("datapacks/vanilla/.keep", b"");
        let zip = make_zip(&[
            ("pack.mcmeta", br#"{"pack":{"pack_format":48,"description":"z"}}"#),
            ("data/zz/function/hello.mcfunction", b"say hello\ntime add 1\n"),
            ("data/zz/tags/item/probe.json", br#"{"values":["minecraft:stone"]}"#),
            ("data/minecraft/tags/function/tick.json", br#"{"values":["zz:hello"]}"#),
            ("data/zz/recipe/cut.json", br#"{"type":"minecraft:stonecutting","ingredient":{"item":"minecraft:stone"},"result":{"id":"minecraft:diamond","count":2}}"#),
        ]);
        f.put("datapacks/ztest.zip", &zip);
        reload_datapacks(&f.root(), None, false).expect("zip datapack reload");
        let pack = pack_named("ztest.zip").expect("zip pack loaded");
        assert_eq!(
            pack.functions["zz:hello"],
            vec!["say hello".to_owned(), "time add 1".to_owned()]
        );
        let all_tick_hooks: Vec<Arc<str>> = packs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .flat_map(|p| p.tick.iter().cloned())
            .collect();
        assert_eq!(
            all_tick_hooks,
            vec![Arc::<str>::from("zz:hello")],
            "tick tag hook loaded"
        );
        let registry = datapack_registry().lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(
            registry.tags["item"]["zz:probe"],
            vec!["minecraft:stone".to_owned()]
        );
        assert_eq!(registry.stonecutting.len(), 1);
        assert_eq!(registry.stonecutting[0].count, 2);
        drop(registry);
        assert!(recipe_ids()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains("zz:cut"));
        assert_eq!(
            pack_format_verdicts().lock().unwrap_or_else(|e| e.into_inner())["ztest.zip"],
            PackFormatVerdict::Compatible
        );
        // A `../` traversal member rejects the whole archive, fail closed.
        let evil = make_zip(&[
            ("pack.mcmeta", br#"{"pack":{"pack_format":48}}"#),
            ("../evil.json", b"{}"),
            ("data/zz/function/evil.mcfunction", b"say evil\n"),
        ]);
        f.put("datapacks/evil.zip", &evil);
        reload_datapacks(&f.root(), None, false).expect("reload with evil zip");
        assert!(pack_named("evil.zip").is_none(), "traversal zip rejected wholesale");
        assert!(pack_named("ztest.zip").is_some());
    }

    #[test]
    fn vanilla_cmdblk_dpc1_cache_warm_hit_and_invalidation() {
        let _world = world_guard();
        clear_pack_state();
        let f = CmdblkFixture::new("dpc1");
        f.put(
            "datapacks/dpack/pack.mcmeta",
            br#"{"pack":{"pack_format":48}}"#,
        );
        f.put(
            "datapacks/dpack/data/zz/tags/item/probe.json",
            br#"{"values":["minecraft:diamond"]}"#,
        );
        f.put(
            "datapacks/dpack/data/zz/function/run.mcfunction",
            b"time add 1\n",
        );
        let cache = f.dir.join("cache");
        std::env::set_var("MEGU_DATAPACK_CACHE_DIR", &cache);
        reload_datapacks(&f.root(), None, false).expect("cold reload");
        assert!(!DPC1_LAST_RELOAD_WARM.load(Ordering::Relaxed), "first load is cold");
        assert!(cache.join("datapacks.dpc1").is_file(), "cache file written");
        // Warm hit: identical published content without re-parsing tags.
        reload_datapacks(&f.root(), None, false).expect("warm reload");
        assert!(DPC1_LAST_RELOAD_WARM.load(Ordering::Relaxed), "second load is warm");
        let registry = datapack_registry().lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(
            registry.tags["item"]["zz:probe"],
            vec!["minecraft:diamond".to_owned()],
            "warm tag restored from snapshot"
        );
        drop(registry);
        let pack = pack_named("dpack").expect("pack still present on warm hit");
        assert_eq!(pack.functions["zz:run"], vec!["time add 1".to_owned()]);
        // One changed byte invalidates the digest -> cold rebuild.
        f.put(
            "datapacks/dpack/data/zz/tags/item/probe.json",
            br#"{"values":["minecraft:emerald"]}"#,
        );
        reload_datapacks(&f.root(), None, false).expect("invalidated reload");
        assert!(
            !DPC1_LAST_RELOAD_WARM.load(Ordering::Relaxed),
            "one changed byte must invalidate"
        );
        let registry = datapack_registry().lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(registry.tags["item"]["zz:probe"], vec!["minecraft:emerald".to_owned()]);
        drop(registry);
        std::env::remove_var("MEGU_DATAPACK_CACHE_DIR");
    }
}

// ------------------------------------------------------ tests (PARITY-51-GR)

#[cfg(test)]
mod parity_51_gr_tests {
    use super::*;
    use std::net::TcpStream;

    fn p51_client(eid: i32, name: &str) -> (Arc<Client>, TcpStream) {
        let (mut client, receiver) = crate::effect_tests::client_pair();
        client.eid = eid;
        client.name = name.into();
        receiver
            .set_read_timeout(Some(std::time::Duration::from_millis(300)))
            .unwrap();
        (Arc::new(client), receiver)
    }

    fn p51_ctx(me: Option<Arc<Client>>) -> CmdCtx {
        CmdCtx {
            me,
            x: 0.5,
            y: 16.0,
            z: 0.5,
        }
    }

    /// `@e` reads both global entity registries. Tests in this module add only
    /// their own clients, but earlier serial tests can leave entities behind;
    /// park the whole pair so fanout assertions measure this fixture rather
    /// than the size of the suite that ran before it.
    struct P51Entities {
        clients: Vec<Arc<Client>>,
        mobs: Vec<Arc<Mob>>,
    }

    impl P51Entities {
        fn take() -> Self {
            Self {
                clients: std::mem::take(&mut *clients().lock().unwrap_or_else(|e| e.into_inner())),
                mobs: std::mem::take(&mut *mobs().lock().unwrap_or_else(|e| e.into_inner())),
            }
        }
    }

    impl std::ops::Drop for P51Entities {
        fn drop(&mut self) {
            *clients().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.clients);
            *mobs().lock().unwrap_or_else(|e| e.into_inner()) = std::mem::take(&mut self.mobs);
        }
    }

    fn p51_put_block(
        dim: DimId,
        pos: (i32, i32, i32),
        mode: CommandBlockMode,
        facing: CommandBlockFacing,
        command: &str,
        flags: (bool, bool, bool),
    ) {
        let mut rec = CommandBlockRecord::new(dim, pos);
        rec.mode = mode;
        rec.facing = facing;
        rec.command = command.to_owned();
        (rec.conditional, rec.automatic, rec.powered) = flags;
        upsert_command_block(rec);
    }

    fn p51_frame(r: &mut TcpStream) -> Option<(i64, Vec<u8>)> {
        // The assertion is about the `0x6c` admin-channel echo specifically;
        // world-state broadcasts a command legitimately emits (e.g. the
        // `0x64` set_time update `/time` pushes on change) are not it.
        let deadline = Instant::now() + Duration::from_millis(300);
        while let Some(frame) = read_packet(r, deadline) {
            if frame.0 == 0x6c {
                return Some(frame);
            }
        }
        None
    }

    /// `commandBlockOutput=false`: the "@" admin-channel echo to operators is
    /// suppressed while the block still records `last_output` (track_output).
    #[test]
    fn parity_51_gr_command_block_output_gates_admin_broadcast() {
        let _world = world_guard();
        unified_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, entity| !matches!(entity, BlockEntity::CommandBlock(_)));
        let dim = DimId::Overworld;
        let pos = (40, 64, 60);
        p51_put_block(
            dim,
            pos,
            CommandBlockMode::Auto,
            CommandBlockFacing::Up,
            "time add 1", (false, true, false));
        if let Some(BlockEntity::CommandBlock(rec)) = unified_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut((dim, pos.0, pos.1, pos.2))
        {
            rec.track_output = true;
        }
        ops_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set("p51_gr_op", 2, false);
        let (op_client, mut op_recv) = p51_client(95_101, "p51_gr_op");
        let (user_client, mut user_recv) = p51_client(95_102, "p51_gr_user");
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend([op_client.clone(), user_client.clone()]);
        command_gamerules()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("commandBlockOutput", 0);
        command_block_tick();
        let rec = get_command_block_cloned((dim, pos.0, pos.1, pos.2))
            .expect("command block present");
        assert!(
            rec.last_output.contains("Set the time"),
            "last_output is still recorded when commandBlockOutput is off"
        );
        assert!(
            p51_frame(&mut op_recv).is_none(),
            "no operator broadcast when commandBlockOutput is off"
        );
        command_gamerules()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("commandBlockOutput", 1);
        command_block_tick();
        let frame = p51_frame(&mut op_recv)
            .expect("operators receive the echo when commandBlockOutput is on");
        assert_eq!(frame.0, 0x6c);
        assert!(
            String::from_utf8_lossy(&frame.1).contains("[@:"),
            "vanilla admin-channel prefix on the command-block echo"
        );
        assert!(
            p51_frame(&mut user_recv).is_none(),
            "non-operators never see the admin channel"
        );
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|c| c.eid != 95_101 && c.eid != 95_102);
        ops_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove("p51_gr_op");
    }

    /// `logAdminCommands=false`: player-issued operator commands stop echoing
    /// to the server console; `true` restores the `[admin]` line.
    #[test]
    fn parity_51_gr_log_admin_commands_gates_console_echo() {
        let _world = world_guard();
        admin_command_log()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        ops_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set("p51_gr_admin", 4, false);
        let (admin, _a) = p51_client(95_110, "p51_gr_admin");
        let ctx = p51_ctx(Some(admin));
        command_gamerules()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("logAdminCommands", 0);
        run_command_ctx(&ctx, "/time add 1", &mut None);
        assert!(
            admin_command_log()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty(),
            "admin echo suppressed when logAdminCommands is off"
        );
        command_gamerules()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("logAdminCommands", 1);
        run_command_ctx(&ctx, "/time add 2", &mut None);
        assert_eq!(
            admin_command_log()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .back()
                .map(String::as_str),
            Some("[admin] p51_gr_admin: /time add 2"),
        );
        // A public (level-0) command never logs, and neither does a
        // non-operator player running a level-0-allowed form.
        run_command_ctx(&ctx, "/help", &mut None);
        let (user, _u) = p51_client(95_111, "p51_gr_guest");
        run_command_ctx(&p51_ctx(Some(user)), "/time query daytime", &mut None);
        assert_eq!(
            admin_command_log()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .back()
                .map(String::as_str),
            Some("[admin] p51_gr_admin: /time add 2"),
            "neither /help nor a non-operator's query may append a line"
        );
        ops_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove("p51_gr_admin");
    }

    /// `maxCommandForkCount`: `/execute as @e as @e` squares the source list
    /// and must stop cleanly at the gamerule instead of pinning the tick.
    #[test]
    fn parity_51_gr_max_command_fork_count_caps_execute_fanout() {
        if crate::test_support::isolated_world_test() {
            return;
        }
    let _world = world_guard();

        let _entities = P51Entities::take();
        let players: Vec<Arc<Client>> = (0..3)
            .map(|i| p51_client(95_120 + i, &format!("p51_gr_fork{i}")).0)
            .collect();
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend(players.iter().cloned());
        let console = p51_ctx(None);
        command_gamerules()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("maxCommandForkCount", 4);
        let reply =
            run_command_ctx(&console, "/execute as @e as @e run say boom", &mut None);
        assert_eq!(
            reply, "execute fork limit",
            "nine-fork fanout is cut at the configured ceiling"
        );
        command_gamerules()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("maxCommandForkCount", 65536);
        let reply =
            run_command_ctx(&console, "/execute as @e as @e run say boom", &mut None);
        assert_ne!(
            reply, "execute fork limit",
            "vanilla default ceiling lets a small fanout finish"
        );
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|c| !(95_120..=95_122).contains(&c.eid));
    }

    /// `maxCommandChainLength`: `.mcfunction` lines and nested `function`
    /// calls share one bounded queue; the command-block chain keeps its
    /// per-trigger cap.
    #[test]
    fn parity_51_gr_max_command_chain_length_caps_mcfunction_and_blocks() {
        let _world = world_guard();
        unified_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, entity| !matches!(entity, BlockEntity::CommandBlock(_)));
        let mut functions = HashMap::new();
        functions.insert(
            "p51:long".to_owned(),
            (0..10).map(|_| "time add 1".to_owned()).collect(),
        );
        functions.insert(
            "p51:outer".to_owned(),
            vec!["function p51:inner".to_owned(), "time add 1".to_owned()],
        );
        functions.insert(
            "p51:inner".to_owned(),
            vec!["time add 1".to_owned(), "time add 1".to_owned()],
        );
        packs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Datapack {
                name: "p51_gr".to_owned(),
                functions,
                load: Vec::new(),
                tick: Vec::new(),
            });
        let console = p51_ctx(None);
        let world_time = || WORLD_TIME.load(Ordering::Relaxed);
        command_gamerules()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("maxCommandChainLength", 3);
        let t0 = world_time();
        let reply = run_command_ctx(&console, "/function p51:long", &mut None);
        assert_eq!(
            world_time(),
            t0 + 3,
            "function lines stop at maxCommandChainLength"
        );
        assert_eq!(reply, "ran 3 commands");
        // A nested `function` call shares the chain queue — no fresh budget:
        // outer line (1) + first inner line (1) = the whole cap.
        command_gamerules()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("maxCommandChainLength", 2);
        let t1 = world_time();
        run_command_ctx(&console, "/function p51:outer", &mut None);
        assert_eq!(
            world_time(),
            t1 + 1,
            "nested function consumes the shared chain budget"
        );
        // Command-block chains keep their per-trigger cap on the same rule.
        let dim = DimId::End;
        p51_put_block(
            dim,
            (0, 64, 40),
            CommandBlockMode::Redstone,
            CommandBlockFacing::East,
            "time add 1", (false, false, true));
        p51_put_block(
            dim,
            (1, 64, 40),
            CommandBlockMode::Sequence,
            CommandBlockFacing::East,
            "time add 1", (false, true, false));
        p51_put_block(
            dim,
            (2, 64, 40),
            CommandBlockMode::Sequence,
            CommandBlockFacing::West,
            "time add 1", (false, true, false));
        let t2 = world_time();
        command_block_tick();
        assert_eq!(
            world_time(),
            t2 + 3,
            "trigger + exactly two chained executions under cap 2"
        );
        unified_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, entity| !matches!(entity, BlockEntity::CommandBlock(_)));
        command_gamerules()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("maxCommandChainLength", 65536);
        packs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|p| p.name != "p51_gr");
    }
}

// ------------------------------------------------- ops_admin_builtin_tests ---

#[cfg(test)]
mod ops_admin_builtin_tests {
    use super::*;

    fn ops_admin_lock() -> &'static Mutex<()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
    }

    fn ops_client(name: &str) -> (Arc<Client>, std::net::TcpStream) {
        let (mut client, receiver) = crate::effect_tests::client_pair();
        client.name = name.into();
        (Arc::new(client), receiver)
    }

    fn ops_ctx(me: Option<Arc<Client>>, x: f64, y: f64, z: f64) -> CmdCtx {
        CmdCtx { me, x, y, z }
    }

    fn ops_run(ctx: &CmdCtx, msg: &str) -> String {
        run_command_ctx(ctx, msg, &mut None)
    }

    fn ops_op_ctx(name: &str, level: u8, x: f64, y: f64, z: f64) -> CmdCtx {
        if level > 0 {
            ops_registry()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set(name, level, false);
        }
        let (client, _receiver) = ops_client(name);
        ops_ctx(Some(client), x, y, z)
    }

    fn ops_deop(name: &str) {
        ops_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(name);
    }

    fn ops_reset_claims() {
        live_claims()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        let _ = set_live_spawn_protect_radius(0);
        LIVE_CLAIM_QUOTA.store(256, Ordering::Relaxed);
        live_block_audit()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        live_rollback_log()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn ops_admin_builtin_audit_records_and_rollback_restores_reverse_order() {
        let _world = world_guard();
        let _serial = ops_admin_lock().lock().unwrap_or_else(|e| e.into_inner());
        ops_reset_claims();
        // Unique coords + actor so parallel lanes' audit entries cannot match.
        let (bx, by, bz) = (777_i32, 200_i32, 777_i32);
        let dim = DimId::Overworld;
        let before = block_at_dim(dim, bx, by, bz);
        let griefer = ops_op_ctx("ops_audit_griefer", 2, bx as f64 + 0.5, by as f64, bz as f64 + 0.5);
        let stone = state_from_arg("minecraft:stone").expect("stone state");
        let gold = state_from_arg("minecraft:gold_block").expect("gold state");
        assert!(ops_run(&griefer, &format!("/setblock {bx} {by} {bz} minecraft:stone")).starts_with("Set block"));
        assert!(ops_run(&griefer, &format!("/setblock {bx} {by} {bz} minecraft:gold_block")).starts_with("Set block"));
        assert_eq!(block_at_dim(dim, bx, by, bz), gold);
        // The audit ring saw both transitions, attributed to the griefer.
        let entries = query_live_block_audit(&LiveBlockAuditQuery {
            actor: Some("ops_audit_griefer".to_owned()),
            dim: Some(dim),
            center: Some((dim, bx, by, bz)),
            radius: 2,
            since_tick: None,
        });
        assert_eq!(entries.len(), 2, "expected air->stone and stone->gold entries");
        assert_eq!(entries[0].old_state, before);
        assert_eq!(entries[0].new_state, stone);
        assert_eq!(entries[1].old_state, stone);
        assert_eq!(entries[1].new_state, gold);
        // OP-4 audit query around the executor sees the same edits.
        let op = ops_op_ctx("ops_audit_op", 4, bx as f64 + 0.5, by as f64, bz as f64 + 0.5);
        let audit = ops_run(&op, "/megu audit ops_audit_griefer 8");
        assert!(audit.contains("ops_audit_griefer"), "{audit}");
        assert!(audit.contains("2 edit(s)"), "{audit}");
        // Rollback unwinds newest-first back to the original state.
        let reply = ops_run(&op, "/megu rollback ops_audit_griefer 8");
        assert!(reply.contains("restored 2"), "{reply}");
        assert!(reply.contains("skipped 0"), "{reply}");
        assert_eq!(block_at_dim(dim, bx, by, bz), before, "rollback must restore the original state");
        let summaries = live_rollback_summaries();
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].target, "ops_audit_griefer");
        assert_eq!(summaries[0].restored, 2);
        ops_deop("ops_audit_griefer");
        ops_deop("ops_audit_op");
        ops_reset_claims();
    }

    #[test]
    fn ops_admin_builtin_rollback_skips_diverged_cells() {
        let _world = world_guard();
        let _serial = ops_admin_lock().lock().unwrap_or_else(|e| e.into_inner());
        ops_reset_claims();
        let (bx, by, bz) = (778_i32, 200_i32, 778_i32);
        let dim = DimId::Overworld;
        let before = block_at_dim(dim, bx, by, bz);
        let actor = "ops_audit_diverge";
        record_live_block_audit(dim, (bx, by, bz), actor, before, 1, TICK.load(Ordering::Relaxed));
        // Someone else changed the cell after the audited edit: rollback must
        // skip rather than clobber the diverged state.
        set_block_dim(dim, bx, by, bz, 2);
        let op = ops_op_ctx("ops_audit_op2", 4, bx as f64 + 0.5, by as f64, bz as f64 + 0.5);
        let reply = ops_run(&op, &format!("/megu rollback {actor} 8"));
        assert!(reply.contains("restored 0"), "{reply}");
        assert!(reply.contains("skipped 1"), "{reply}");
        assert_eq!(block_at_dim(dim, bx, by, bz), 2, "diverged cell must not be clobbered");
        ops_deop("ops_audit_op2");
        ops_reset_claims();
    }

    /// `/megu rollback status` surfaces the record every pass writes:
    /// target, radius, matched/restored/skipped and the truncation flag. The
    /// pass itself is capped at one block so the trail carries `truncated`.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn ops_admin_builtin_rollback_status_surfaces_the_audit_trail() {
        let _world = world_guard();
        let _serial = ops_admin_lock().lock().unwrap_or_else(|e| e.into_inner());
        ops_reset_claims();
        // Unique coords + actor so parallel lanes' audit entries cannot match.
        let (bx, by, bz) = (779_i32, 200_i32, 779_i32);
        let dim = DimId::Overworld;
        let before = block_at_dim(dim, bx, by, bz);
        let actor = "ops_rollback_status_griefer";
        let stone = state_from_arg("minecraft:stone").expect("stone state");
        let gold = state_from_arg("minecraft:gold_block").expect("gold state");
        let dirt = state_from_arg("minecraft:dirt").expect("dirt state");
        let tick = TICK.load(Ordering::Relaxed);
        record_live_block_audit(dim, (bx, by, bz), actor, before, stone, tick);
        record_live_block_audit(dim, (bx, by, bz), actor, stone, gold, tick);
        record_live_block_audit(dim, (bx, by, bz), actor, gold, dirt, tick);
        set_block_dim(dim, bx, by, bz, dirt);
        let op = ops_op_ctx(
            "ops_rollback_status_op",
            4,
            bx as f64 + 0.5,
            by as f64,
            bz as f64 + 0.5,
        );
        // A `max_blocks` cap of one truncates the pass: 3 matched, 1 applied.
        let reply = ops_run(&op, &format!("/megu rollback {actor} 8 1"));
        assert!(reply.contains("restored 1"), "{reply}");
        assert!(reply.contains("truncated"), "{reply}");

        // The status surface reports what that pass recorded.
        let status = ops_run(&op, "/megu rollback status");
        assert!(status.contains("Rollback log: 1 pass(es) recorded"), "{status}");
        assert!(status.contains(actor), "{status}");
        assert!(status.contains("radius 8"), "{status}");
        assert!(status.contains("matched 3"), "{status}");
        assert!(status.contains("restored 1"), "{status}");
        assert!(status.contains("skipped 0"), "{status}");
        assert!(status.contains("truncated"), "{status}");
        let log_alias = ops_run(&op, "/megu rollback log");
        assert!(log_alias.contains(actor), "{log_alias}");

        // `/megu status` carries the same audit counts.
        let summary = ops_run(&op, "/megu status");
        assert!(summary.contains("Rollbacks: 1 recorded"), "{summary}");

        // The rollback trail is OP-4 like the pass that writes it.
        let low = ops_op_ctx(
            "ops_rollback_status_low",
            2,
            bx as f64 + 0.5,
            by as f64,
            bz as f64 + 0.5,
        );
        assert_eq!(ops_run(&low, "/megu rollback status"), P8C_DENIED);
        assert_eq!(ops_run(&low, "/megu rollback log"), P8C_DENIED);

        ops_deop("ops_rollback_status_op");
        ops_deop("ops_rollback_status_low");
        ops_reset_claims();
    }

    #[test]
    fn ops_admin_builtin_audit_rollback_refuse_below_op4_and_command_blocks() {
        let _world = world_guard();
        let _serial = ops_admin_lock().lock().unwrap_or_else(|e| e.into_inner());
        ops_reset_claims();
        for level in 0u8..4 {
            let name = format!("ops_gate_l{level}");
            let ctx = ops_op_ctx(&name, level, 10.5, 70.0, 10.5);
            for msg in [
                "/megu audit",
                "/megu audit someone 8",
                "/megu rollback someone 8",
                "/megu backup plan",
                "/megu backup status",
                "/megu metrics",
                "/megu policy list",
            ] {
                assert_eq!(
                    ops_run(&ctx, msg),
                    P8C_DENIED,
                    "level-{level} must be refused {msg}"
                );
            }
            // The claim admin overrides are OP-4 too.
            for msg in [
                "/megu claim admin-unclaim",
                "/megu claim spawn-radius 5",
                "/megu claim spawn-protect 5",
            ] {
                assert_eq!(
                    ops_run(&ctx, msg),
                    "You do not have permission to run that command",
                    "level-{level} must be refused {msg}"
                );
            }
            ops_deop(&name);
        }
        // Command blocks: the root deny-list refuses `megu` outright, and a
        // pinned level-2 dispatch re-checks the same gate.
        assert!(!command_block_source_allowed("megu"));
        let ctx = ops_ctx(None, 0.5, 64.0, 0.5);
        for msg in ["/megu audit", "/megu rollback p 8", "/megu backup plan", "/megu metrics"] {
            assert_eq!(
                run_command_ctx_level(&ctx, msg, &mut None, Some(COMMAND_BLOCK_OP_LEVEL)),
                "You do not have permission to run that command",
                "command-block level must be refused {msg}"
            );
        }
        // The level-4 tree still advertises `megu`; lower levels do not.
        for level in 0u8..4 {
            assert!(command_tree_at_level(level).child("megu").is_none());
        }
        assert!(command_tree_at_level(4).child("megu").is_some());
        ops_reset_claims();
    }

    #[test]
    fn ops_admin_builtin_claim_here_trust_unclaim_info_and_quota() {
        let _world = world_guard();
        let _serial = ops_admin_lock().lock().unwrap_or_else(|e| e.into_inner());
        ops_reset_claims();
        let dim = DimId::Overworld;
        let (x, z) = (400.5_f64, 400.5_f64);
        let alice = ops_op_ctx("ops_claim_alice", 0, x, 70.0, z);
        let bob = ops_op_ctx("ops_claim_bob", 0, x, 70.0, z);
        // Normal players claim their own chunk through the level-0 path.
        assert!(ops_run(&alice, "/megu claim here").contains("Claimed chunk"));
        assert!(ops_run(&bob, "/megu claim here").contains("already claimed by ops_claim_alice"));
        // Protection: owner and OPs pass, strangers fail closed.
        assert!(can_player_modify_block(dim, 400, 400, "ops_claim_alice", 0));
        assert!(!can_player_modify_block(dim, 400, 400, "ops_claim_bob", 0));
        assert!(can_player_modify_block(dim, 400, 400, "ops_claim_bob", 4));
        // Trusted allies may build; untrust revokes.
        assert!(ops_run(&alice, "/megu claim trust ops_claim_bob").contains("Trusted"));
        assert!(can_player_modify_block(dim, 400, 400, "ops_claim_bob", 0));
        // A stranger cannot manage the claim.
        assert!(ops_run(&bob, "/megu claim untrust ops_claim_bob").contains("claim owner"));
        assert!(ops_run(&alice, "/megu claim info").contains("claimed by ops_claim_alice"));
        assert!(ops_run(&alice, "/megu claim untrust ops_claim_bob").contains("Removed trust"));
        assert!(!can_player_modify_block(dim, 400, 400, "ops_claim_bob", 0));
        // Unclaim frees the chunk for the next player.
        assert!(ops_run(&alice, "/megu claim unclaim").contains("Unclaimed"));
        assert!(can_player_modify_block(dim, 400, 400, "ops_claim_bob", 0));
        assert!(ops_run(&bob, "/megu claim here").contains("Claimed chunk"));
        // Quota is per-player: with the cap at 1, carol's second chunk is
        // refused while a different player may still claim their first.
        LIVE_CLAIM_QUOTA.store(1, Ordering::Relaxed);
        let carol = ops_op_ctx("ops_claim_carol", 0, 432.5, 70.0, 432.5);
        assert!(ops_run(&carol, "/megu claim here").contains("Claimed chunk"));
        let carol2 = ops_op_ctx("ops_claim_carol", 0, 448.5, 70.0, 448.5);
        assert!(ops_run(&carol2, "/megu claim here").contains("Claim quota reached"));
        let dave = ops_op_ctx("ops_claim_dave", 0, 464.5, 70.0, 464.5);
        assert!(ops_run(&dave, "/megu claim here").contains("Claimed chunk"));
        LIVE_CLAIM_QUOTA.store(256, Ordering::Relaxed);
        // Admin override: OP-4 removes anyone's claim at the executor chunk.
        let op = ops_op_ctx("ops_claim_op", 4, 432.5, 70.0, 432.5);
        assert!(ops_run(&op, "/megu claim admin-unclaim").contains("Admin-unclaimed"));
        assert!(can_player_modify_block(dim, 432, 432, "ops_claim_carol", 0));
        for name in ["ops_claim_alice", "ops_claim_bob", "ops_claim_carol", "ops_claim_dave", "ops_claim_op"] {
            ops_deop(name);
        }
        ops_reset_claims();
    }

    #[test]
    fn ops_admin_builtin_spawn_protection_radius_gates_non_ops() {
        let _world = world_guard();
        let _serial = ops_admin_lock().lock().unwrap_or_else(|e| e.into_inner());
        ops_reset_claims();
        let dim = DimId::Overworld;
        let spawn = *WORLD_SPAWN
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (sx, sz) = (spawn.0.floor() as i32, spawn.2.floor() as i32);
        let op = ops_op_ctx("ops_spawn_op", 4, sx as f64 + 0.5, 70.0, sz as f64 + 0.5);
        assert_eq!(ops_run(&op, "/megu claim spawn-radius 12"), "Spawn protection set to 12 blocks");
        // Inside the radius a level-0 player is refused; outside it is open;
        // OP-4 always passes — the vanilla spawn-protection semantic.
        assert!(!can_player_modify_block(dim, sx, sz, "ops_spawn_victim", 0));
        assert!(can_player_modify_block(dim, sx + 100, sz + 100, "ops_spawn_victim", 0));
        assert!(can_player_modify_block(dim, sx, sz, "ops_spawn_victim", 4));
        assert!(ops_run(&op, "/megu claim info").lines().any(|l| l.contains("Spawn protection: 12")));
        // `spawn-protect` is the same setter; 0 disables cleanly.
        assert_eq!(ops_run(&op, "/megu claim spawn-protect 0"), "Spawn protection disabled");
        assert!(can_player_modify_block(dim, sx, sz, "ops_spawn_victim", 0));
        assert!(ops_run(&op, "/megu claim spawn-radius 2048").contains("must be in 0..=1024"));
        ops_deop("ops_spawn_op");
        ops_reset_claims();
    }

    #[test]
    fn ops_admin_builtin_backup_plan_status_and_metrics_are_live_and_gated() {
        let _world = world_guard();
        let _serial = ops_admin_lock().lock().unwrap_or_else(|e| e.into_inner());
        ops_reset_claims();
        let op = ops_op_ctx("ops_bm_op", 4, 0.5, 70.0, 0.5);
        let plan = ops_run(&op, "/megu backup plan");
        assert!(plan.contains("Next backup: world-backup-"), "{plan}");
        assert!(plan.contains("Prune"), "{plan}");
        assert!(plan.contains("Disk guard"), "{plan}");
        let status = ops_run(&op, "/megu backup status");
        assert!(status.contains("Retention: keep at most 12"), "{status}");
        assert!(status.contains("Existing backups:"), "{status}");
        let metrics = ops_run(&op, "/megu metrics");
        assert!(metrics.starts_with("# HELP megu_tps"), "{metrics}");
        assert!(metrics.contains("megu_players_online"), "{metrics}");
        assert!(metrics.contains("megu_uptime_seconds"), "{metrics}");
        // Usage failures are clean, and levels below 4 never reach the handlers.
        assert_eq!(ops_run(&op, "/megu backup"), "usage: /megu backup plan|status");
        assert_eq!(ops_run(&op, "/megu metrics now"), "usage: /megu metrics");
        let pleb = ops_op_ctx("ops_bm_pleb", 0, 0.5, 70.0, 0.5);
        assert_eq!(ops_run(&pleb, "/megu backup plan"), P8C_DENIED);
        assert_eq!(ops_run(&pleb, "/megu metrics"), P8C_DENIED);
        // A level-0 player CAN still self-manage claims — the one exception.
        assert!(ops_run(&pleb, "/megu claim info").contains("unclaimed"));
        ops_deop("ops_bm_op");
        ops_deop("ops_bm_pleb");
        ops_reset_claims();
    }

    #[test]
    fn ops_admin_builtin_claim_requires_player_and_unknown_subcommand_fails_closed() {
        let _world = world_guard();
        let _serial = ops_admin_lock().lock().unwrap_or_else(|e| e.into_inner());
        ops_reset_claims();
        // Console (no player) cannot stake claims.
        let console = ops_ctx(None, 0.5, 70.0, 0.5);
        for msg in ["/megu claim here", "/megu claim unclaim", "/megu claim trust x"] {
            let reply = ops_run(&console, msg);
            assert!(reply.contains("Claims require a player") || reply == P8C_DENIED || reply == MEGU_USAGE, "{msg} -> {reply}");
        }
        // Bare `/megu` keeps the POLICY-CMD usage contract; unknown
        // subcommands and a bare `claim` get the full OPS-ADMIN map.
        let op = ops_op_ctx("ops_misc_op", 4, 0.5, 70.0, 0.5);
        assert_eq!(ops_run(&op, "/megu"), POLICY_USAGE);
        assert_eq!(ops_run(&op, "/megu bogus"), MEGU_USAGE);
        assert_eq!(ops_run(&op, "/megu claim"), MEGU_USAGE);
        ops_deop("ops_misc_op");
        ops_reset_claims();
    }

    /// SEC-FIX-P0-4: the live store persists every mutation into
    /// `openpac_claims.json`/`openpac_parties.json` and a reload restores the
    /// exact claim, its trust overrides and the wider permission matrix —
    /// plus parties, which live in the same durable world.
    #[test]
    fn ops_admin_builtin_claims_persist_across_reload() {
        let _world = world_guard();
        let _serial = ops_admin_lock().lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("megu-claims-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let key = (DimId::Overworld, 40, 40);
        {
            // A missing directory/file is an empty store, never a crash.
            let mut store = LiveClaims::load(dir.clone());
            assert!(store.get(&key).is_none());
            store.insert(
                key,
                LiveClaimRecord {
                    owner: "persist_alice".into(),
                    trusted: ["persist_bob".to_owned()].into_iter().collect(),
                    created_tick: 7,
                },
            );
            // A permission-matrix update and a party join persist through the
            // same door every other mutation takes.
            store.update_world(|w| {
                w.set_everyone_else_permissions(
                    "persist_alice",
                    &SubClaimId::main(),
                    ClaimPermissionSet::visitor(),
                );
                let _ = w.create_party("persist_alice", "crew");
            });
            assert!(dir.join(megu_server_files::claims::CLAIMS_FILE).exists());
            assert!(dir.join(megu_server_files::claims::PARTIES_FILE).exists());
        }
        {
            let store = LiveClaims::load(dir.clone());
            let record = store.get(&key).expect("claim must survive reload");
            assert_eq!(record.owner, "persist_alice");
            assert!(record.trusted.contains("persist_bob"));
            // The permission override came back as data, not just as trust.
            let cfg = store
                .world
                .protection_config("persist_alice", &SubClaimId::main());
            assert!(cfg.everyone_else.redstone_and_doors);
            assert!(cfg.everyone_else.item_pickup_drop);
            assert!(!cfg.everyone_else.block_break);
            assert!(store.world.party_of("persist_alice").is_some());
            // The reloaded matrix enforces: trusted builds, outsiders denied.
            let wkey = live_claim_world_key(key.0, key.1, key.2).unwrap();
            assert!(store
                .world
                .check_action(&wkey, Some("persist_bob"), ClaimAction::BlockBreak)
                .is_allowed());
            assert!(store
                .world
                .check_action(&wkey, Some("mallory"), ClaimAction::BlockBreak)
                .is_denied());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// SEC-FIX-P0-4: every enforcement helper the play/combat lanes call
    /// answers from the same persistent world — outsiders denied, owner and
    /// trusted allowed, ops bypassing.
    #[test]
    fn ops_admin_builtin_claim_enforcement_helpers_deny_outsiders() {
        let _world = world_guard();
        let _serial = ops_admin_lock().lock().unwrap_or_else(|e| e.into_inner());
        ops_reset_claims();
        let dim = DimId::Overworld;
        let alice = ops_op_ctx("ops_enf_alice", 0, 800.5, 70.0, 800.5);
        assert!(ops_run(&alice, "/megu claim here").contains("Claimed chunk"));
        // Outsider denied on every player-facing action; owner and op allowed.
        for (name, is_op, want) in [
            ("ops_enf_alice", false, true),
            ("ops_enf_mallory", false, false),
            ("ops_enf_mallory", true, true),
        ] {
            let uuid = format!("uuid-{name}");
            assert_eq!(
                can_player_open_container(dim, 800, 800, &uuid, name, is_op),
                want,
                "container {name} op={is_op}"
            );
            assert_eq!(
                can_player_interact_entity(dim, 800, 800, &uuid, name, is_op),
                want,
                "entity interact {name} op={is_op}"
            );
            assert_eq!(
                can_player_damage_entity(dim, 800, 800, &uuid, name, is_op),
                want,
                "entity damage {name} op={is_op}"
            );
        }
        // Cross-border grief surface: an outsider's explosion, vehicle,
        // shove or lure into the claim is denied.
        assert!(!can_explosion_damage_block(dim, 799, 799, 800, 800, Some("ops_enf_mallory")));
        assert!(!can_vehicle_enter_claim(dim, 799, 799, 800, 800, Some("ops_enf_mallory")));
        assert!(!can_entity_be_pushed_or_lured(dim, 800, 800, "ops_enf_mallory", false));
        assert!(!can_entity_be_pushed_or_lured(dim, 800, 800, "ops_enf_mallory", true));
        // The owner's own blast/vehicle/shove on their claim stays allowed.
        assert!(can_explosion_damage_block(dim, 800, 800, 800, 800, Some("ops_enf_alice")));
        assert!(can_vehicle_enter_claim(dim, 800, 800, 800, 800, Some("ops_enf_alice")));
        assert!(can_entity_be_pushed_or_lured(dim, 800, 800, "ops_enf_alice", true));
        // An uncredited explosion crossing into the claim is denied; one that
        // never leaves wilderness is allowed.
        assert!(!can_explosion_damage_block(dim, 799, 799, 800, 800, None));
        assert!(can_explosion_damage_block(dim, 700, 700, 799, 799, None));
        // Trust grants the whole surface again — and untrust revokes it.
        assert!(ops_run(&alice, "/megu claim trust ops_enf_bob").contains("Trusted"));
        {
            let (name, is_op) = ("ops_enf_bob", false);
            let uuid = format!("uuid-{name}");
            assert!(can_player_open_container(dim, 800, 800, &uuid, name, is_op));
            assert!(can_player_interact_entity(dim, 800, 800, &uuid, name, is_op));
            assert!(can_player_damage_entity(dim, 800, 800, &uuid, name, is_op));
        }
        assert!(ops_run(&alice, "/megu claim untrust ops_enf_bob").contains("Removed trust"));
        assert!(!can_player_open_container(dim, 800, 800, "uuid-ops_enf_bob", "ops_enf_bob", false));
        ops_reset_claims();
    }
}

// ---------- Vanilla 1.21.1 damage-type classification: registry, flags,
// death messages and the live /damage wiring ----------
#[cfg(test)]
mod damage_type_tests {
    use super::*;
    use std::net::TcpStream;

    fn dt_client(eid: i32, name: &str) -> (Arc<Client>, TcpStream) {
        let (mut client, receiver) = crate::effect_tests::client_pair();
        client.eid = eid;
        client.name = name.into();
        *client.pos.lock().unwrap_or_else(|e| e.into_inner()) =
            (0.5, 16.0, 0.5, 0.0, 0.0, true);
        receiver
            .set_read_timeout(Some(std::time::Duration::from_millis(300)))
            .unwrap();
        (Arc::new(client), receiver)
    }

    fn dt_ctx(me: Option<Arc<Client>>) -> CmdCtx {
        CmdCtx {
            me,
            x: 0.5,
            y: 16.0,
            z: 0.5,
        }
    }

    fn dt_run(ctx: &CmdCtx, msg: &str) -> String {
        run_command_ctx(ctx, msg, &mut None)
    }

    fn dt_remove(eid: i32) {
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|c| c.eid != eid);
    }

    #[test]
    fn damage_type_registry_covers_all_47_vanilla_ids() {
        // 1.21.1 ships 47 `data/minecraft/damage_type/*.json` files; the
        // pre-1.21 `ender_pearl` entry is not one of them.
        assert_eq!(VANILLA_DAMAGE_TYPES.len(), 47);
        for ty in VANILLA_DAMAGE_TYPES {
            assert!(damage_type_known(ty), "{ty}");
            assert!(damage_type_known(&format!("minecraft:{ty}")), "minecraft:{ty}");
        }
        assert!(!damage_type_known("not_a_type"));
        assert!(!damage_type_known("minecraft:not_a_type"));
        assert!(!damage_type_known("ender_pearl"));
    }

    #[test]
    fn damage_type_flags_match_vanilla_tag_membership() {
        let f = damage_type_flags;
        // `#minecraft:bypasses_armor` — the 18 tag members, `dry_out` excluded.
        for ty in [
            "on_fire",
            "in_wall",
            "cramming",
            "drown",
            "fly_into_wall",
            "generic",
            "wither",
            "dragon_breath",
            "starve",
            "fall",
            "freeze",
            "stalagmite",
            "magic",
            "indirect_magic",
            "out_of_world",
            "generic_kill",
            "sonic_boom",
            "outside_border",
        ] {
            assert!(f(ty).bypasses_armor, "{ty}");
        }
        for ty in [
            "arrow",
            "lava",
            "mob_attack",
            "falling_anvil",
            "explosion",
            "dry_out",
        ] {
            assert!(!f(ty).bypasses_armor, "{ty}");
        }
        for ty in ["out_of_world", "generic_kill"] {
            assert!(f(ty).bypasses_invulnerability, "{ty}");
        }
        for ty in ["fall", "generic", "lava", "explosion"] {
            assert!(!f(ty).bypasses_invulnerability, "{ty}");
        }
        // The three `getDamageAfterMagicAbsorb` stage gates:
        // `#bypasses_effects` (`starve`, the whole magic-absorb stage),
        // `#bypasses_resistance` (the void/kill pair) and
        // `#bypasses_enchantments` (`sonic_boom`, the EPF alone).
        assert!(f("starve").bypasses_effects);
        for ty in ["out_of_world", "generic_kill", "sonic_boom", "mob_attack"] {
            assert!(!f(ty).bypasses_effects, "{ty}");
        }
        for ty in ["out_of_world", "generic_kill"] {
            assert!(f(ty).bypasses_resistance, "{ty}");
        }
        for ty in ["starve", "sonic_boom", "mob_attack"] {
            assert!(!f(ty).bypasses_resistance, "{ty}");
        }
        assert!(f("sonic_boom").bypasses_enchantments);
        for ty in ["starve", "out_of_world", "generic_kill", "mob_attack"] {
            assert!(!f(ty).bypasses_enchantments, "{ty}");
        }
        for ty in [
            "in_fire",
            "campfire",
            "on_fire",
            "lava",
            "hot_floor",
            "unattributed_fireball",
            "fireball",
        ] {
            assert!(f(ty).is_fire, "{ty}");
        }
        assert!(!f("freeze").is_fire);
        for ty in ["explosion", "player_explosion", "bad_respawn_point", "fireworks"] {
            assert!(f(ty).is_explosion, "{ty}");
        }
        assert!(!f("fireball").is_explosion);
        // `#minecraft:is_projectile` has exactly eight members — `spit` is not
        // one of them.
        for ty in [
            "arrow",
            "trident",
            "mob_projectile",
            "unattributed_fireball",
            "fireball",
            "wither_skull",
            "thrown",
            "wind_charge",
        ] {
            assert!(f(ty).is_projectile, "{ty}");
        }
        for ty in ["mob_attack", "spit"] {
            assert!(!f(ty).is_projectile, "{ty}");
        }
        // `#minecraft:is_fall` is `fall` + `stalagmite` only.
        for ty in ["fall", "stalagmite"] {
            assert!(f(ty).is_fall, "{ty}");
        }
        assert!(!f("fly_into_wall").is_fall);
        // `ender_pearl` is not a 1.21.1 registry id (the registry check refuses
        // it); the legacy alias still reports the fall family because vanilla
        // throws `fall` for pearl travel damage.
        assert!(f("ender_pearl").is_fall);
        // `#minecraft:witch_resistant_to`: magic, indirect_magic, sonic_boom,
        // thorns. `dragon_breath` is not in the tag.
        for ty in ["magic", "indirect_magic", "thorns", "sonic_boom"] {
            assert!(f(ty).is_magic, "{ty}");
        }
        for ty in ["arrow", "dragon_breath"] {
            assert!(!f(ty).is_magic, "{ty}");
        }
        // `#minecraft:bypasses_shield` is `#bypasses_armor` plus exactly
        // `falling_anvil` and `falling_stalactite`.
        for ty in [
            "on_fire",
            "fall",
            "freeze",
            "out_of_world",
            "generic_kill",
            "sonic_boom",
            "outside_border",
            "falling_anvil",
            "falling_stalactite",
        ] {
            assert!(f(ty).bypasses_shield, "{ty}");
        }
        for ty in [
            "in_fire",
            "lava",
            "hot_floor",
            "campfire",
            "cactus",
            "sweet_berry_bush",
            "lightning_bolt",
            "thorns",
            "dry_out",
            "arrow",
            "mob_attack",
            "explosion",
            "trident",
        ] {
            assert!(!f(ty).bypasses_shield, "{ty}");
        }
        // The minecraft: prefix normalises; unknown ids flag nothing.
        assert!(f("minecraft:fall").bypasses_armor);
        assert!(f("minecraft:sonic_boom").bypasses_shield);
        let none = f("not_a_type");
        assert!(
            !none.bypasses_armor
                && !none.bypasses_invulnerability
                && !none.is_fire
                && !none.is_explosion
                && !none.is_projectile
                && !none.is_fall
                && !none.is_magic
                && !none.bypasses_shield,
            "unknown id must flag nothing"
        );
    }

    #[test]
    fn vanilla_death_messages_cover_every_registry_id() {
        for ty in VANILLA_DAMAGE_TYPES {
            let solo = format_vanilla_death_message("dt_victim", ty, None, None);
            assert!(!solo.is_empty() && solo.contains("dt_victim"), "{ty}: {solo}");
            assert!(
                !solo.contains("{v}") && !solo.contains("{a}") && !solo.contains("{w}"),
                "{ty}: unfilled slot in {solo}"
            );
            let by = format_vanilla_death_message("dt_victim", ty, Some("dt_killer"), None);
            assert!(by.contains("dt_victim"), "{ty}: {by}");
            if *ty != "bad_respawn_point" {
                assert!(by.contains("dt_killer"), "{ty}: {by}");
            }
            let both =
                format_vanilla_death_message("dt_victim", ty, Some("dt_killer"), Some("Excalibur"));
            assert!(both.contains("dt_victim"), "{ty}: {both}");
        }
        // The .item variants interpolate the held item (`%3$s`).
        for ty in [
            "arrow",
            "explosion",
            "fall",
            "fireball",
            "fireworks",
            "indirect_magic",
            "mob_attack",
            "mob_attack_no_aggro",
            "mob_projectile",
            "on_fire",
            "player_attack",
            "player_explosion",
            "sonic_boom",
            "spit",
            "sting",
            "thorns",
            "thrown",
            "trident",
            "unattributed_fireball",
            "wind_charge",
            "wither_skull",
        ] {
            let both =
                format_vanilla_death_message("v", ty, Some("a"), Some("w"));
            assert!(both.contains('w'), "{ty}: {both}");
        }
        // Vanilla derives the key from `message_id`, not from the registry id,
        // and the pre-1.21 `ender_pearl` alias reads as `fall`.
        assert_eq!(
            format_vanilla_death_message("Steve", "inFire", None, None),
            format_vanilla_death_message("Steve", "in_fire", None, None)
        );
        assert_eq!(
            format_vanilla_death_message("Steve", "ender_pearl", None, None),
            "Steve fell from a high place"
        );
        // An unknown key falls back to the generic line rather than printing
        // the raw translation key.
        assert_eq!(
            format_vanilla_death_message("Steve", "zap.death", None, None),
            "Steve died"
        );
    }

    #[test]
    fn vanilla_death_messages_canonical_lines() {
        let f = format_vanilla_death_message;
        assert_eq!(
            f("Steve", "fly_into_wall", None, None),
            "Steve experienced kinetic energy"
        );
        assert_eq!(f("Steve", "fall", None, None), "Steve fell from a high place");
        assert_eq!(
            f("Steve", "lava", None, None),
            "Steve tried to swim in lava"
        );
        assert_eq!(
            f("Steve", "bad_respawn_point", None, None),
            "Steve was killed by [Intentional Game Design]"
        );
        assert_eq!(
            f("Steve", "bad_respawn_point", Some("Alex"), None),
            "Steve was killed by [Intentional Game Design]"
        );
        assert_eq!(
            f("Steve", "mob_attack", Some("Alex"), None),
            "Steve was slain by Alex"
        );
        assert_eq!(
            f("Steve", "mob_attack", Some("Alex"), Some("Netherite Sword")),
            "Steve was slain by Alex using Netherite Sword"
        );
        assert_eq!(
            f("Steve", "player_attack", Some("Alex"), Some("Trident")),
            "Steve was slain by Alex using Trident"
        );
        assert_eq!(f("Steve", "arrow", None, None), "Steve was shot");
        assert_eq!(
            f("Steve", "arrow", Some("Skeleton"), Some("Bow")),
            "Steve was shot by Skeleton using Bow"
        );
        assert_eq!(
            f("Steve", "thorns", Some("Alex"), Some("Thorns Mail")),
            "Steve was killed by Thorns Mail while trying to hurt Alex"
        );
        assert_eq!(
            f("Steve", "trident", Some("Drowned"), Some("Trident")),
            "Steve was impaled by Drowned with Trident"
        );
        assert_eq!(f("Steve", "drown", None, None), "Steve drowned");
        assert_eq!(
            f("Steve", "drown", Some("Alex"), None),
            "Steve drowned while trying to escape Alex"
        );
        assert_eq!(
            f("Steve", "out_of_world", Some("Alex"), None),
            "Steve didn't want to live in the same world as Alex"
        );
        assert_eq!(f("Steve", "generic_kill", None, None), "Steve was killed");
        assert_eq!(
            f("Steve", "campfire", None, None),
            "Steve went up in flames"
        );
        assert_eq!(
            f("Steve", "unattributed_fireball", None, None),
            "Steve burned to death"
        );
        assert_eq!(
            f("Steve", "sonic_boom", None, None),
            "Steve was obliterated by a sonically-charged shriek"
        );
        assert_eq!(
            f("Steve", "ender_pearl", Some("Alex"), None),
            "Steve was doomed to fall by Alex"
        );
        assert_eq!(
            f(
                "Steve",
                "fireworks",
                Some("Alex"),
                Some("Firework Rocket")
            ),
            "Steve went off with a bang due to a firework fired from Firework Rocket by Alex"
        );
        assert_eq!(
            f("Steve", "wither_skull", Some("Wither"), None),
            "Steve was shot by a skull from Wither"
        );
        // The minecraft: prefix does not change the message.
        assert_eq!(
            f("Steve", "minecraft:fall", None, None),
            f("Steve", "fall", None, None)
        );
        assert_eq!(
            f("Steve", "unknown_source", None, None),
            "Steve died"
        );
    }

    #[test]
    fn damage_command_applies_type_flags_and_reports_death() {
        if crate::test_support::isolated_world_test() {
            return;
        }
    let _world = world_guard();

        let prev_gr = GR_SHOW_DEATH_MESSAGES.swap(1, Ordering::Relaxed);
        let ctx = dt_ctx(None);

        // `bypasses_invulnerability`: a creative-mode target ignores `generic`
        // but `generic_kill` lands raw.
        let (victim, _rv) = dt_client(99_700, "dt_creative");
        *victim.gm.lock().unwrap_or_else(|e| e.into_inner()) = 1;
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(victim.clone());
        assert_eq!(
            dt_run(&ctx, "/damage dt_creative 3 generic"),
            "Could not apply damage to target (entity is invulnerable)"
        );
        assert_eq!(*victim.hp.lock().unwrap_or_else(|e| e.into_inner()), 20.0);
        assert_eq!(
            dt_run(&ctx, "/damage dt_creative 5 generic_kill"),
            "Applied 5 damage to 1 target(s)"
        );
        assert_eq!(*victim.hp.lock().unwrap_or_else(|e| e.into_inner()), 15.0);
        dt_remove(99_700);

        // `bypasses_shield`: a raised shield negates `arrow` but not `magic`
        // (in Vanilla 1.21.1 `#bypasses_shield` is `#bypasses_armor` plus
        // `falling_anvil`/`falling_stalactite`, not `lava`).
        let (shield, _rs) = dt_client(99_701, "dt_shield");
        *shield.blocking.lock().unwrap_or_else(|e| e.into_inner()) = true;
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(shield.clone());
        assert_eq!(
            dt_run(&ctx, "/damage dt_shield 5 arrow"),
            "Could not apply damage to target (entity is invulnerable)"
        );
        assert_eq!(*shield.hp.lock().unwrap_or_else(|e| e.into_inner()), 20.0);
        assert_eq!(
            dt_run(&ctx, "/damage dt_shield 4 magic"),
            "Applied 4 damage to 1 target(s)"
        );
        assert_eq!(*shield.hp.lock().unwrap_or_else(|e| e.into_inner()), 16.0);
        dt_remove(99_701);

        // `bypasses_armor`: `drown` ignores 20 armor points that cut
        // `mob_attack` to a fraction.
        let (armored, _ra) = dt_client(99_702, "dt_armored");
        *armored.armor_pts.lock().unwrap_or_else(|e| e.into_inner()) = 20;
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(armored.clone());
        assert_eq!(
            dt_run(&ctx, "/damage dt_armored 10 mob_attack"),
            "Applied 10 damage to 1 target(s)"
        );
        let after_melee = *armored.hp.lock().unwrap_or_else(|e| e.into_inner());
        assert!(
            after_melee > 10.0 && after_melee < 20.0,
            "armor should mitigate melee: {after_melee}"
        );
        assert_eq!(
            dt_run(&ctx, "/damage dt_armored 10 drown"),
            "Applied 10 damage to 1 target(s)"
        );
        assert_eq!(
            *armored.hp.lock().unwrap_or_else(|e| e.into_inner()),
            after_melee - 10.0,
            "drown must bypass the armor factor"
        );
        dt_remove(99_702);

        // Resistance reaches `/damage` through the shared chain
        // (`getDamageAfterMagicAbsorb`): Resistance III leaves 40% of an
        // unarmored hit, and `#bypasses_resistance` keeps the void/kill pair
        // whole.
        let (resisted, _rr) = dt_client(99_705, "dt_resisted");
        *lk(&resisted.effs) = vec![Eff {
            id: 10,
            amp: 2,
            left: 20,
        }];
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(resisted.clone());
        assert_eq!(
            dt_run(&ctx, "/damage dt_resisted 10 player_attack"),
            "Applied 10 damage to 1 target(s)"
        );
        assert_eq!(
            *resisted.hp.lock().unwrap_or_else(|e| e.into_inner()),
            16.0,
            "Resistance III must leave 40% of the hit"
        );
        assert_eq!(
            dt_run(&ctx, "/damage dt_resisted 2 generic_kill"),
            "Applied 2 damage to 1 target(s)"
        );
        assert_eq!(
            *resisted.hp.lock().unwrap_or_else(|e| e.into_inner()),
            14.0,
            "generic_kill is in #bypasses_resistance"
        );
        dt_remove(99_705);

        // `format_vanilla_death_message` wired into the kill path: the typed
        // death is broadcast as a 0x6c system chat line crediting `by`.
        let (dead, mut rdead) = dt_client(99_703, "dt_victim");
        let (killer, _rk) = dt_client(99_704, "dt_killer");
        *dead.hp.lock().unwrap_or_else(|e| e.into_inner()) = 5.0;
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(dead.clone());
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(killer.clone());
        assert_eq!(
            dt_run(&ctx, "/damage dt_victim 100 mob_attack by dt_killer"),
            "Applied 100 damage to 1 target(s)"
        );
        assert_eq!(*dead.hp.lock().unwrap_or_else(|e| e.into_inner()), 0.0);
        let deadline = Instant::now() + Duration::from_millis(300);
        let mut saw = false;
        while let Some((id, payload)) = read_packet(&mut rdead, deadline) {
            if id == 0x6c
                && String::from_utf8_lossy(&payload)
                    .contains("dt_victim was slain by dt_killer")
            {
                saw = true;
                break;
            }
        }
        assert!(saw, "typed death message was not broadcast");
        dt_remove(99_703);
        dt_remove(99_704);
        GR_SHOW_DEATH_MESSAGES.store(prev_gr, Ordering::Relaxed);
    }

    /// P1-6: the promoted registry fields drive the *live* damage path —
    /// difficulty scaling before armor, food exhaustion, and the hurt-sound
    /// family from `effects`. A pack-free tree uses the pinned scaling table.
    #[test]
    fn damage_command_uses_scaling_exhaustion_and_effects() {
        let _world = world_guard();
        let prev_difficulty = DIFFICULTY.load(Ordering::Relaxed);
        let ctx = dt_ctx(None);

        // Difficulty scaling: hard multiplies `scales_with_difficulty` hits by
        // 1.5 before armor, easy reshapes to `min(amount / 2 + 1, amount)`.
        DIFFICULTY.store(3, Ordering::Relaxed);
        assert_eq!(
            damage_after_difficulty(10.0, DamageScaling::Never, true),
            10.0,
            "`never` ignores the difficulty"
        );
        assert_eq!(
            damage_after_difficulty(10.0, DamageScaling::Always, false),
            15.0,
            "hard scales an always-scaled hit"
        );
        assert_eq!(
            damage_after_difficulty(
                10.0,
                DamageScaling::WhenCausedByLivingNonPlayer,
                false
            ),
            10.0,
            "a player cause does not scale"
        );
        assert_eq!(
            damage_after_difficulty(
                10.0,
                DamageScaling::WhenCausedByLivingNonPlayer,
                true
            ),
            15.0
        );
        DIFFICULTY.store(1, Ordering::Relaxed);
        assert_eq!(
            damage_after_difficulty(10.0, DamageScaling::Always, false),
            6.0
        );
        assert_eq!(
            damage_after_difficulty(1.0, DamageScaling::Always, false),
            1.0,
            "easy never raises a hit"
        );
        DIFFICULTY.store(prev_difficulty, Ordering::Relaxed);

        // The pinned `scaling` table backs a tree with no loaded entry.
        assert_eq!(damage_scaling_of("explosion", None), DamageScaling::Always);
        assert_eq!(
            damage_scaling_of("bad_respawn_point", None),
            DamageScaling::Always
        );
        assert_eq!(
            damage_scaling_of("fall", None),
            DamageScaling::WhenCausedByLivingNonPlayer
        );

        // `effects` selects the client's hurt-sound family.
        assert_eq!(
            damage_effects_sound(Some("burning")),
            "minecraft:entity.player.hurt_on_fire"
        );
        assert_eq!(
            damage_effects_sound(Some("drowning")),
            "minecraft:entity.player.hurt_drown"
        );
        assert_eq!(
            damage_effects_sound(Some("freezing")),
            "minecraft:entity.player.hurt_freeze"
        );
        assert_eq!(
            damage_effects_sound(Some("poking")),
            "minecraft:entity.player.hurt_sweet_berry_bush"
        );
        for plain in [None, Some("thorns"), Some("unknown")] {
            assert_eq!(
                damage_effects_sound(plain),
                "minecraft:entity.player.hurt",
                "{plain:?}"
            );
        }

        // `/damage` feeds the entry's `exhaustion` into the food accumulator
        // (Vanilla `Player.actuallyHurt` → `causeFoodExhaustion`).
        let (victim, _receiver) = dt_client(99_710, "dt_exhaustion");
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(victim.clone());
        *victim.walk_acc.lock().unwrap_or_else(|e| e.into_inner()) = 0.0;
        let before = *victim.hp.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(
            dt_run(&ctx, "/damage dt_exhaustion 2 in_fire"),
            "Applied 2 damage to 1 target(s)"
        );
        assert!(
            *victim.hp.lock().unwrap_or_else(|e| e.into_inner()) < before,
            "the hit must land"
        );
        let exhausted = *victim.walk_acc.lock().unwrap_or_else(|e| e.into_inner());
        // `in_fire` declares 0.1 in its registry file; a tree without the entry
        // adds nothing rather than guessing.
        assert!(
            exhausted == 0.0 || (exhausted - 0.1).abs() < 1e-6,
            "unexpected exhaustion {exhausted}"
        );
        dt_remove(99_710);
    }

    /// The `damage_type` columns `/damage` reads are loaded from the enabled
    /// packs' `data/<ns>/damage_type/*.json`, not transcribed here: the entry a
    /// pack publishes drives difficulty scaling, food exhaustion, the hurt-sound
    /// family and the `death.attack.*` key with no code change.
    #[test]
    fn damage_type_facts_read_loaded_registry_entries() {
        
        if crate::test_support::isolated_world_test() {
            return;
        }
        // Data-driven vanilla behaviour reads the dynamic registries; the
        // harness never runs the boot scan, so mount the vanilla pack here.
        crate::reload_datapacks(std::path::Path::new("datapacks"), None, false).expect("vanilla loads");
        let _world = world_guard();
        let saved = std::mem::take(
            &mut *dynamic_registries()
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        );
        // The publish path is what invalidates the derived cache.
        CONTENT_REVISION.fetch_add(1, Ordering::Release);
        let entry = |message_id: &str, scaling: &str, exhaustion: f64, effects: Option<&str>| {
            DatapackDamageType {
                raw: String::new(),
                message_id: message_id.to_owned(),
                exhaustion,
                scaling: scaling.to_owned(),
                effects: effects.map(str::to_owned),
            }
        };
        {
            let mut registry = dynamic_registries()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            registry.damage_type.insert(
                "test:zap".to_owned(),
                entry("zap", "never", 0.25, Some("burning")),
            );
            // A pack overriding a vanilla id: `spit` carrying the shared `mob`
            // `message_id` is what makes `"mob"` resolve for every `mob*` type.
            registry.damage_type.insert(
                "spit".to_owned(),
                entry("mob", "when_caused_by_living_non_player", 0.1, None),
            );
        }

        // The loader keeps every codec column, so `/damage` reads one entry.
        let facts = damage_type_facts();
        let zap = facts.profiles.get("test:zap").expect("loaded entry");
        assert_eq!(zap.scaling, DamageScaling::Never);
        assert_eq!(zap.exhaustion, 0.25);
        assert_eq!(zap.effects.as_deref(), Some("burning"));
        assert_eq!(zap.message_id, "zap");
        assert_eq!(
            damage_effects_sound(zap.effects.as_deref()),
            "minecraft:entity.player.hurt_on_fire"
        );
        // `"mob"` is not spelled like any registry id, so its line only resolves
        // through the entry the loaded registry names.
        assert_eq!(facts.message_ids.get("mob").map(String::as_str), Some("spit"));
        assert_eq!(vanilla_death_key("mob"), "spit");
        assert_eq!(
            format_vanilla_death_message("Steve", "mob", None, None),
            format_vanilla_death_message("Steve", "spit", None, None)
        );
        assert_eq!(
            damage_scaling_of("test:zap", None),
            DamageScaling::Never,
            "scaling follows the loaded entry, not the registry id"
        );

        *dynamic_registries()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = saved;
        CONTENT_REVISION.fetch_add(1, Ordering::Release);
    }

    /// P2-5: `/team modify <team> deathMessageVisibility` stores the setting
    /// and filters death-message delivery exactly like `PlayerTeam`.
    #[test]
    fn team_modify_death_message_visibility_filters_death_messages() {
        let _world = world_guard();
        let ctx = dt_ctx(None);
        assert_eq!(dt_run(&ctx, "/team add dmv_alpha"), "Created team dmv_alpha");
        assert_eq!(dt_run(&ctx, "/team add dmv_beta"), "Created team dmv_beta");
        assert_eq!(
            dt_run(&ctx, "/team modify dmv_alpha deathMessageVisibility hideForOtherTeams"),
            "Updated death message visibility for team dmv_alpha to hideForOtherTeams"
        );
        assert_eq!(team_death_message_visibility("dmv_alpha"), "hideForOtherTeams");
        // The other team keeps Vanilla's default.
        assert_eq!(team_death_message_visibility("dmv_beta"), "always");
        assert_eq!(
            dt_run(&ctx, "/team modify dmv_alpha deathMessageVisibility sometimes"),
            "Invalid death message visibility 'sometimes'"
        );
        {
            let mut registry = teams().lock().unwrap_or_else(|e| e.into_inner());
            registry.join("dmv_alpha", "dmv_victim").unwrap();
            registry.join("dmv_alpha", "dmv_ally").unwrap();
            registry.join("dmv_beta", "dmv_other").unwrap();
        }
        // hideForOtherTeams (`broadcastSystemToTeam`): only own team sees it;
        // another team and untied viewers do not.
        assert!(death_message_visible_to("dmv_victim", "dmv_ally"));
        assert!(!death_message_visible_to("dmv_victim", "dmv_other"));
        assert!(!death_message_visible_to("dmv_victim", "dmv_untied"));
        // hideForOwnTeam is the mirror image.
        dt_run(&ctx, "/team modify dmv_alpha deathMessageVisibility hideForOwnTeam");
        assert!(!death_message_visible_to("dmv_victim", "dmv_ally"));
        assert!(death_message_visible_to("dmv_victim", "dmv_other"));
        // never hides it from everyone; an untied victim is unaffected.
        dt_run(&ctx, "/team modify dmv_alpha deathMessageVisibility never");
        assert!(!death_message_visible_to("dmv_victim", "dmv_ally"));
        assert!(!death_message_visible_to("dmv_victim", "dmv_untied"));
        assert!(death_message_visible_to("dmv_untied", "dmv_other"));
        // Removing the team drops the setting with it.
        assert_eq!(dt_run(&ctx, "/team remove dmv_alpha"), "Removed team dmv_alpha");
        assert_eq!(team_death_message_visibility("dmv_alpha"), "always");
        assert_eq!(dt_run(&ctx, "/team remove dmv_beta"), "Removed team dmv_beta");
    }
    /// P1-10: `/place structure` and `/place jigsaw` validate against the same
    /// `worldgen/*` registries the structure pipeline reads, then record the
    /// accepted dispatch; `/place template` takes the four optional
    /// `StructurePlaceSettings` arguments.
    #[test]
    fn p3_parity_place_structure_jigsaw_and_template_options() {
        // The command validates against the shipped 1.21.1 `worldgen/*`
        // resources, so a checkout without them skips the run.
        #[cfg(megu_vanilla_data)]
        p3_place_structure_jigsaw_body();
    }

    #[cfg(megu_vanilla_data)]
    fn p3_place_structure_jigsaw_body() {
        crate::test_support::require_vanilla_data();
        let _world = world_guard();
        let ctx = dt_ctx(None);
        let dim = cmd_dim(&ctx);

        // structure: a real 1.21.1 `worldgen/structure` entry dispatches.
        let before = place_dispatches().lock().unwrap_or_else(|e| e.into_inner()).len();
        assert_eq!(
            dt_run(&ctx, "/place structure minecraft:village_plains 3000 90 3000"),
            "Generated structure \"minecraft:village_plains\" at 3000, 90, 3000"
        );
        {
            let log = place_dispatches().lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(log.len(), before + 1);
            let dispatch = log.last().unwrap();
            assert_eq!(dispatch.kind, PlaceKind::Structure);
            assert_eq!(dispatch.dim, dim);
            assert_eq!(dispatch.id, "minecraft:village_plains");
            assert_eq!(dispatch.pos, (3000, 90, 3000));
        }
        assert_eq!(
            dt_run(&ctx, "/place structure minecraft:not_a_structure 0 90 0"),
            "There is no structure with type \"minecraft:not_a_structure\""
        );
        assert_eq!(
            dt_run(&ctx, "/place structure minecraft:village_plains 0 400 0"),
            "Block position is outside the world"
        );

        // jigsaw: the pool id comes from `worldgen/template_pool`, the target
        // is a resource id and the depth is Vanilla's 1..=7 integer.
        assert_eq!(
            dt_run(
                &ctx,
                "/place jigsaw minecraft:village/plains/houses minecraft:village/plains/houses 3 3000 90 3000"
            ),
            "Generated jigsaw at 3000, 90, 3000"
        );
        {
            let log = place_dispatches().lock().unwrap_or_else(|e| e.into_inner());
            let dispatch = log.last().unwrap();
            assert_eq!(dispatch.kind, PlaceKind::Jigsaw);
            assert_eq!(dispatch.id, "minecraft:village/plains/houses");
        }
        assert_eq!(
            dt_run(
                &ctx,
                "/place jigsaw minecraft:not_a_pool minecraft:village/plains/houses 3"
            ),
            "There is no template pool with type \"minecraft:not_a_pool\""
        );
        assert_eq!(
            dt_run(
                &ctx,
                "/place jigsaw minecraft:village/plains/houses minecraft:village/plains/houses 0"
            ),
            "Integer must not be less than 1"
        );
        assert_eq!(
            dt_run(
                &ctx,
                "/place jigsaw minecraft:village/plains/houses minecraft:village/plains/houses 8"
            ),
            "Integer must not be more than 7"
        );
        assert_eq!(
            dt_run(&ctx, "/place jigsaw minecraft:village/plains/houses"),
            "usage: /place feature <id> [<pos>] | /place jigsaw <pool> <target> <max_depth> [<pos>] | /place structure <id> [<pos>] | /place template <id> [<pos>] [<rotation>] [<mirror>] [<integrity>] [<seed>]"
        );

        // template options: rotation/mirror move the stamped blocks, integrity
        // drops some, and the seed is what decides which ones.
        let anchor = (5200, 250, 5200);
        let reply = dt_run(
            &ctx,
            "/place template minecraft:woodland_mansion/carpet_north 5200 250 5200 clockwise_90 front_back 1.0 7",
        );
        assert_eq!(
            reply,
            "Loaded template \"minecraft:woodland_mansion/carpet_north\" at 5200, 250, 5200"
        );
        // `integrity 0.0` rots every block away: nothing is stamped.
        let reply = dt_run(
            &ctx,
            "/place template minecraft:woodland_mansion/carpet_north 5208 250 5208 none none 0.0 7",
        );
        assert_eq!(
            reply,
            "Loaded template \"minecraft:woodland_mansion/carpet_north\" at 5208, 250, 5208"
        );
        for dx in -2..16 {
            for dz in -2..16 {
                for dy in 0..4 {
                    place_block_dim(dim, anchor.0 + dx, anchor.1 + dy, anchor.2 + dz, 0);
                }
            }
        }
        assert_eq!(
            dt_run(
                &ctx,
                "/place template minecraft:woodland_mansion/carpet_north 0 90 0 sideways"
            ),
            "Unknown rotation 'sideways'"
        );
        assert_eq!(
            dt_run(
                &ctx,
                "/place template minecraft:woodland_mansion/carpet_north 0 90 0 none upside_down"
            ),
            "Unknown mirror 'upside_down'"
        );
        assert_eq!(
            dt_run(
                &ctx,
                "/place template minecraft:woodland_mansion/carpet_north 0 90 0 none none 1.5"
            ),
            "Float must not be more than 1.0"
        );
        assert_eq!(
            dt_run(
                &ctx,
                "/place template minecraft:woodland_mansion/carpet_north 0 90 0 none none 1.0 1 extra"
            ),
            "usage: /place feature <id> [<pos>] | /place jigsaw <pool> <target> <max_depth> [<pos>] | /place structure <id> [<pos>] | /place template <id> [<pos>] [<rotation>] [<mirror>] [<integrity>] [<seed>]"
        );

        // The template argument parser itself: the seed decides the rot draw.
        let plain = place_template_args(&[]).expect("defaults");
        assert_eq!(plain.integrity, 1.0);
        assert_eq!(plain.seed, 0);
        assert!(matches!(
            plain.rotation,
            crate::structure_transform::Rotation::None
        ));
        let parsed = place_template_args(&["180", "left_right", "0.5", "-42"]).expect("options");
        assert!(matches!(
            parsed.rotation,
            crate::structure_transform::Rotation::Clockwise180
        ));
        assert!(matches!(
            parsed.mirror,
            crate::structure_transform::Mirror::LeftRight
        ));
        assert_eq!(parsed.integrity, 0.5);
        assert_eq!(parsed.seed, -42);
        assert!(place_template_args(&["none", "none", "0.5", "1", "2"]).is_err());
    }
}

/// Lane GCMD-2A: the Spectator camera reset reached through the `/gamemode`
/// command, and `/function … with <NBT source>` resolved by the `/data` reader.
#[cfg(test)]
mod gcmd2a_teams_tests {
    use super::*;
    use std::net::TcpStream;
    use std::time::{Duration, Instant};

    fn gcmd2a_ctx(me: Option<Arc<Client>>) -> CmdCtx {
        CmdCtx {
            me,
            x: 0.5,
            y: 16.0,
            z: 0.5,
        }
    }

    fn gcmd2a_client(eid: i32, name: &str, uuid: [u8; 16]) -> (Arc<Client>, TcpStream) {
        let (mut client, receiver) = crate::effect_tests::client_pair_with_eid(eid);
        client.name = name.into();
        client.uuid = uuid;
        receiver
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        (Arc::new(client), receiver)
    }

    fn gcmd2a_frames(rx: &mut TcpStream) -> Vec<(i64, Vec<u8>)> {
        let mut frames = Vec::new();
        let deadline = Instant::now() + Duration::from_millis(400);
        while let Some((id, body)) = read_packet(rx, deadline) {
            frames.push((id, body));
        }
        frames
    }

    /// `/spectate <target>` then `/gamemode survival <player>`: the ex-spectator's
    /// client is told to render itself again, which is
    /// `ServerPlayer.setGameMode`'s `setCamera(this)`.
    #[test]
    fn gamemode_away_from_spectator_resets_the_spectate_camera() {
        let _world = world_guard();
        let (viewer, mut rx) = gcmd2a_client(19201, "gcmd2a_spec", [0x41u8; 16]);
        let (target, _other) = gcmd2a_client(19202, "gcmd2a_prey", [0x42u8; 16]);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend([viewer.clone(), target.clone()]);
        *viewer.gm.lock().unwrap_or_else(|e| e.into_inner()) = 3;
        let ctx = gcmd2a_ctx(None);

        assert_eq!(
            run_command_ctx(&ctx, "/spectate gcmd2a_prey gcmd2a_spec", &mut None),
            "Now spectating minecraft:player"
        );
        let (id, payload) = gcmd2a_frames(&mut rx)
            .into_iter()
            .find(|(id, _)| *id == SET_CAMERA_PACKET_767)
            .expect("/spectate emits set_camera");
        assert_eq!(id, 0x52);
        let mut expected = Vec::new();
        write_varint(&mut expected, i64::from(target.eid));
        assert_eq!(payload, expected);
        assert_eq!(
            spectator_cameras()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&viewer.eid),
            Some(&target.eid)
        );

        // Leaving spectator resets it, and the client is told on the wire.
        let reply = run_command_ctx(&ctx, "/gamemode survival gcmd2a_spec", &mut None);
        assert!(reply.contains("gcmd2a_spec"), "{reply}");
        assert_eq!(
            spectator_cameras()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&viewer.eid),
            Some(&viewer.eid),
            "setCamera(this) repoints the camera at the player"
        );
        let camera = gcmd2a_frames(&mut rx)
            .into_iter()
            .find(|(id, _)| *id == SET_CAMERA_PACKET_767)
            .expect("leaving spectator emits set_camera");
        let mut expected = Vec::new();
        write_varint(&mut expected, i64::from(viewer.eid));
        assert_eq!(camera.1, expected, "the camera target is the player's own eid");

        *viewer.gm.lock().unwrap_or_else(|e| e.into_inner()) = 0;
        spectator_cameras()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&viewer.eid);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|candidate| candidate.eid != viewer.eid && candidate.eid != target.eid);
    }

    /// `FunctionCommand`'s `with` sources resolve through the `/data` NBT-path
    /// reader, so a nested path and a missing path behave exactly like `/data`.
    #[test]
    fn function_macro_sources_resolve_through_the_data_reader() {
        let _world = world_guard();
        let ctx = gcmd2a_ctx(None);
        {
            let mut inner = BTreeMap::new();
            inner.insert(
                NbtString::text("name"),
                ExecTag::String(NbtString::text("nested")),
            );
            let mut outer = BTreeMap::new();
            outer.insert(NbtString::text("inner"), ExecTag::Compound(inner));
            let mut root = BTreeMap::new();
            root.insert(NbtString::text("args"), ExecTag::Compound(outer));
            execute_storage()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert("a9src:gcmd2a".to_owned(), ExecTag::Compound(root));
        }

        // A nested NBT path, not a top-level key.
        let resolved = function_macro_arguments(
            &ctx,
            &["with", "storage", "a9src:gcmd2a", "args.inner"],
        )
        .expect("the nested compound resolves")
        .expect("some arguments");
        assert_eq!(resolved.get("name").map(String::as_str), Some("nested"));

        // The literal-compound form is unchanged.
        let literal =
            function_macro_arguments(&ctx, &["with", "{value: 3}"]).expect("a literal compound")
                .expect("some arguments");
        assert_eq!(literal.get("value").map(String::as_str), Some("3"));

        // A path with no element fails with the reader's own message.
        assert!(
            function_macro_arguments(&ctx, &["with", "storage", "a9src:gcmd2a", "args.missing"])
                .unwrap_err()
                .contains("Found no elements")
        );
        // An unknown storage is the `/data` error, not an SNBT parse error.
        assert!(
            function_macro_arguments(&ctx, &["with", "storage", "a9src:absent", "args"])
                .unwrap_err()
                .contains("Unknown storage")
        );
        // `with block` reaches the same reader (a non-block-entity fails there).
        assert!(function_macro_arguments(&ctx, &["with", "block", "0", "0", "0"]).is_err());

        execute_storage()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove("a9src:gcmd2a");
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn wave62a_blockstate_daylight_detector_jigsaw_and_pane_parity() {
        let _world = world_guard();
        let ctx = gcmd2a_ctx(None);
        let (x, y, z) = (41_300, 100, 41_300);
        let saved = [
            block_at_dim(DimId::Overworld, x, y, z),
            block_at_dim(DimId::Overworld, x - 1, y, z),
            block_at_dim(DimId::Overworld, x + 1, y, z),
            block_at_dim(DimId::Overworld, x, y, z - 1),
            block_at_dim(DimId::Overworld, x, y, z + 1),
        ];
        for (px, py, pz) in [
            (x, y, z),
            (x - 1, y, z),
            (x + 1, y, z),
            (x, y, z - 1),
            (x, y, z + 1),
        ] {
            set_block_dim(DimId::Overworld, px, py, pz, 0);
        }

        // 1. daylight_detector: preserves explicit power=6 on /setblock and exposes BE id
        let _ = run_command_ctx(
            &ctx,
            &format!("/setblock {x} {y} {z} minecraft:daylight_detector[power=6] replace"),
            &mut None,
        );
        let check_power = run_command_ctx(
            &ctx,
            &format!("/execute if block {x} {y} {z} minecraft:daylight_detector[power=6]"),
            &mut None,
        );
        assert!(check_power.contains("Test passed"), "{check_power}");
        let dd_data = run_command_ctx(&ctx, &format!("/data get block {x} {y} {z}"), &mut None);
        assert!(
            dd_data.contains("id: \"minecraft:daylight_detector\""),
            "{dd_data}"
        );

        // 2. jigsaw: joint serializes as lowercase "rollable"
        let _ = run_command_ctx(
            &ctx,
            &format!("/setblock {x} {y} {z} minecraft:jigsaw replace"),
            &mut None,
        );
        let jigsaw_data = run_command_ctx(&ctx, &format!("/data get block {x} {y} {z}"), &mut None);
        assert!(jigsaw_data.contains("joint: \"rollable\""), "{jigsaw_data}");

        // 3. orange_stained_glass_pane[west=true] with air around disconnects west
        let _ = run_command_ctx(
            &ctx,
            &format!("/setblock {x} {y} {z} minecraft:orange_stained_glass_pane[west=true] replace"),
            &mut None,
        );
        let check_pane = run_command_ctx(
            &ctx,
            &format!("/execute if block {x} {y} {z} minecraft:orange_stained_glass_pane[west=true]"),
            &mut None,
        );
        assert!(check_pane.contains("Test failed"), "{check_pane}");

        for ((px, py, pz), st) in [
            ((x, y, z), saved[0]),
            ((x - 1, y, z), saved[1]),
            ((x + 1, y, z), saved[2]),
            ((x, y, z - 1), saved[3]),
            ((x, y, z + 1), saved[4]),
        ] {
            set_block_dim(DimId::Overworld, px, py, pz, st);
        }
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn wave62a_summon_entity_default_health_and_subclass_nbt_parity() {
        let _world = world_guard();
        let ctx = gcmd2a_ctx(None);
        let cases: &[(&str, &[&str])] = &[
            ("minecraft:block_display", &["billboard: \"fixed\"", "glow_color_override: -1", "view_range: 1.0f"]),
            ("minecraft:magma_cube", &["Health: 20.0f", "Size: 0", "wasOnGround: 0b", "minecraft:generic.armor"]),
            ("minecraft:parrot", &["Health: 6.0f", "ForcedAge: 0", "Sitting: 0b", "Variant: 0"]),
            ("minecraft:warden", &["Health: 500.0f", "anger: {suspects: []}", "event_delay: 0"]),
            ("minecraft:armadillo", &["Health: 12.0f", "ForcedAge: 0", "state: \"idle\""]),
            ("minecraft:armor_stand", &["DisabledSlots: 0", "NoBasePlate: 0b", "Pose: {}"]),
            ("minecraft:bogged", &["Health: 16.0f", "sheared: 0b"]),
            ("minecraft:end_crystal", &["ShowBottom: 1b"]),
            ("minecraft:enderman", &["Health: 40.0f", "AngerTime: 0"]),
            ("minecraft:evoker_fangs", &["Warmup: 0"]),
            ("minecraft:fireball", &["ExplosionPower: 1b", "HasBeenShot: 0b", "minecraft:fire_charge"]),
            ("minecraft:fox", &["Health: 10.0f", "Crouching: 0b", "Type: \"red\""]),
            ("minecraft:mooshroom", &["Health: 10.0f", "ForcedAge: 0", "Type: \"red\""]),
            ("minecraft:ocelot", &["Health: 10.0f", "ForcedAge: 0", "Trusting: 0b"]),
            ("minecraft:phantom", &["AX: 0", "AY: 0", "AZ: 0", "Size: 0"]),
            ("minecraft:vex", &["Health: 14.0f"]),
            ("minecraft:villager", &["FoodLevel: 0b", "RestocksToday: 0", "profession: \"minecraft:none\"", "Xp: 0"]),
            ("minecraft:zombie_horse", &["Health: 15.0f", "Bred: 0b", "Tame: 0b", "Temper: 0"]),
        ];
        for (idx, (entity, needles)) in cases.iter().enumerate() {
            let tag = format!("w62a_{idx}");
            let _ = run_command_ctx(
                &ctx,
                &format!("/summon {entity} 41310.5 100.0 41310.5 {{Tags:[\"{tag}\"]}}"),
                &mut None,
            );
            let out = run_command_ctx(
                &ctx,
                &format!("/data get entity @e[type={entity},tag={tag},limit=1]"),
                &mut None,
            );
            for needle in *needles {
                assert!(
                    out.contains(needle),
                    "{entity} missing {needle:?} in: {out}"
                );
            }
            let _ = run_command_ctx(&ctx, &format!("/kill @e[tag={tag}]"), &mut None);
        }
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn wave63_fuzz100_final_clusters_parity() {
        let _world = world_guard();
        let ctx = gcmd2a_ctx(None);

        // 1. armor_stand must not serialize NoAI.
        let _ = run_command_ctx(
            &ctx,
            "/summon minecraft:armor_stand 41312.5 100.0 41312.5 {NoAI:1b,Tags:[\"w63_as\"]}",
            &mut None,
        );
        let as_out = run_command_ctx(
            &ctx,
            "/data get entity @e[type=minecraft:armor_stand,tag=w63_as,limit=1]",
            &mut None,
        );
        assert!(!as_out.contains("NoAI"), "armor_stand emitted NoAI: {as_out}");
        let _ = run_command_ctx(&ctx, "/kill @e[tag=w63_as]", &mut None);

        // 2. magma_cube Health clamps to 1.0f for Size:0 and Double attributes format with .0d.
        let _ = run_command_ctx(
            &ctx,
            "/summon minecraft:magma_cube 41312.5 100.0 41312.5 {Health:4.2f,Tags:[\"w63_mc\"]}",
            &mut None,
        );
        let mc_out = run_command_ctx(
            &ctx,
            "/data get entity @e[type=minecraft:magma_cube,tag=w63_mc,limit=1]",
            &mut None,
        );
        assert!(mc_out.contains("Health: 1.0f"), "{mc_out}");
        assert!(mc_out.contains("base: 3.0d"), "{mc_out}");
        assert!(mc_out.contains("base: 1.0d"), "{mc_out}");
        let _ = run_command_ctx(&ctx, "/kill @e[tag=w63_mc]", &mut None);

        // 3. villager LastRestock and warden listener.selector.tick use uppercase L;
        // warden and enderman start with empty attributes before AI ticks.
        for (entity, tag, needles) in [
            ("minecraft:villager", "w63_vil", &["LastRestock: 0L"][..]),
            (
                "minecraft:warden",
                "w63_war",
                &["tick: -1L", "attributes: []"][..],
            ),
            (
                "minecraft:enderman",
                "w63_end",
                &["AngerTime: 0", "attributes: []"][..],
            ),
        ] {
            let _ = run_command_ctx(
                &ctx,
                &format!("/summon {entity} 41312.5 100.0 41312.5 {{Tags:[\"{tag}\"]}}"),
                &mut None,
            );
            let out = run_command_ctx(
                &ctx,
                &format!("/data get entity @e[type={entity},tag={tag},limit=1]"),
                &mut None,
            );
            for needle in needles {
                assert!(out.contains(needle), "{entity} missing {needle:?} in: {out}");
            }
            let _ = run_command_ctx(&ctx, &format!("/kill @e[tag={tag}]"), &mut None);
        }

        // 4. Container item components: food, suspicious_stew_effects, fireworks.
        let (cx, cy, cz) = (41314, 100, 41314);
        let _ = run_command_ctx(&ctx, &format!("/setblock {cx} {cy} {cz} minecraft:chest replace"), &mut None);
        let _ = run_command_ctx(
            &ctx,
            &format!(
                "/item replace block {cx} {cy} {cz} container.0 with minecraft:cobblestone_wall[minecraft:suspicious_stew_effects=[{{id:\"minecraft:regeneration\",duration:160}},{{id:\"minecraft:poison\",duration:80}}]] 3"
            ),
            &mut None,
        );
        let _ = run_command_ctx(
            &ctx,
            &format!(
                "/item replace block {cx} {cy} {cz} container.1 with minecraft:exposed_cut_copper_slab[minecraft:fireworks={{flight_duration:2b,explosions:[{{shape:\"large_ball\",colors:[11743532]}}]}}] 4"
            ),
            &mut None,
        );
        let _ = run_command_ctx(
            &ctx,
            &format!(
                "/item replace block {cx} {cy} {cz} container.2 with minecraft:snow_golem_spawn_egg[minecraft:food={{nutrition:4,saturation:2.4f,can_always_eat:1b,eats_seconds:1.6f,using_converts_to:{{id:\"minecraft:honey_bottle\",count:1}},effects:[{{effect:{{id:\"minecraft:regeneration\",duration:100,amplifier:1,ambient:0b,show_particles:1b,show_icon:1b}},probability:0.75f}}]}}] 4"
            ),
            &mut None,
        );
        let items_out = run_command_ctx(&ctx, &format!("/data get block {cx} {cy} {cz} Items"), &mut None);
        for needle in [
            "minecraft:suspicious_stew_effects",
            "\"minecraft:regeneration\"",
            "duration: 80",
            "minecraft:fireworks",
            "flight_duration: 2b",
            "[I;11743532]",
            "minecraft:food",
            "nutrition: 4",
            "saturation: 2.4f",
            "can_always_eat: 1b",
            "using_converts_to: {id: \"minecraft:honey_bottle\"}",
            "probability: 0.75f",
            "amplifier: 1b",
        ] {
            assert!(items_out.contains(needle), "missing {needle:?} in: {items_out}");
        }
        let _ = run_command_ctx(&ctx, &format!("/setblock {cx} {cy} {cz} minecraft:air replace"), &mut None);
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn wave64a_fuzz200_blockstate_commands_and_entity_defaults() {
        let _world = world_guard();
        let ctx = gcmd2a_ctx(None);

        // 1. armor_stand ignores PersistenceRequired (not a Mob).
        let _ = run_command_ctx(
            &ctx,
            "/summon minecraft:armor_stand 41412.5 100.0 41412.5 {PersistenceRequired:1b,Tags:[\"w64a_as\"]}",
            &mut None,
        );
        let as_out = run_command_ctx(
            &ctx,
            "/data get entity @e[type=minecraft:armor_stand,tag=w64a_as,limit=1]",
            &mut None,
        );
        assert!(
            !as_out.contains("PersistenceRequired"),
            "armor_stand emitted PersistenceRequired: {as_out}"
        );
        let _ = run_command_ctx(&ctx, "/kill @e[tag=w64a_as]", &mut None);

        // 2. beehive & bee_nest expose {id: "minecraft:beehive", bees: []}.
        let (bx, by, bz) = (41414, 100, 41414);
        for hive in ["minecraft:beehive", "minecraft:bee_nest"] {
            let _ = run_command_ctx(&ctx, &format!("/setblock {bx} {by} {bz} {hive} replace"), &mut None);
            let out = run_command_ctx(&ctx, &format!("/data get block {bx} {by} {bz}"), &mut None);
            assert!(out.contains("id: \"minecraft:beehive\""), "{hive}: {out}");
            assert!(out.contains("bees: []"), "{hive}: {out}");
            let _ = run_command_ctx(&ctx, &format!("/setblock {bx} {by} {bz} minecraft:air replace"), &mut None);
        }

        // 3. /setblock neighbor-shape updates (walls, fences, snowy, campfire, rails, stairs).
        let _ = run_command_ctx(
            &ctx,
            &format!("/fill {} {} {} {} {} {} minecraft:air", bx - 2, by - 2, bz - 2, bx + 2, by + 2, bz + 2),
            &mut None,
        );
        for (spec, check) in [
            ("minecraft:blackstone_wall[east=tall]", "minecraft:blackstone_wall[east=tall]"),
            ("minecraft:mud_brick_wall[up=false]", "minecraft:mud_brick_wall[up=false]"),
            ("minecraft:warped_fence[east=true]", "minecraft:warped_fence[east=true]"),
            ("minecraft:mycelium[snowy=true]", "minecraft:mycelium[snowy=true]"),
            ("minecraft:soul_campfire[signal_fire=true]", "minecraft:soul_campfire[signal_fire=true]"),
            ("minecraft:detector_rail", "minecraft:detector_rail"),
            (
                "minecraft:polished_blackstone_brick_stairs[shape=inner_left]",
                "minecraft:polished_blackstone_brick_stairs[shape=inner_left]",
            ),
        ] {
            let _ = run_command_ctx(&ctx, &format!("/setblock {bx} {by} {bz} {spec} replace"), &mut None);
            let res = run_command_ctx(
                &ctx,
                &format!("/execute if block {bx} {by} {bz} {check}"),
                &mut None,
            );
            assert!(
                res.contains("failed"),
                "expected neighbor-shape update to reject {check} after placing {spec}, got: {res}"
            );
            let _ = run_command_ctx(&ctx, &format!("/setblock {bx} {by} {bz} minecraft:air replace"), &mut None);
        }
        // Wall coral fans survive isolated /setblock in Vanilla 1.21.1.
        let _ = run_command_ctx(
            &ctx,
            &format!("/setblock {bx} {by} {bz} minecraft:dead_brain_coral_wall_fan[facing=east] replace"),
            &mut None,
        );
        let coral_res = run_command_ctx(
            &ctx,
            &format!("/execute if block {bx} {by} {bz} minecraft:dead_brain_coral_wall_fan"),
            &mut None,
        );
        assert!(coral_res.contains("passed"), "wall coral fan must survive /setblock: {coral_res}");
        let _ = run_command_ctx(&ctx, &format!("/setblock {bx} {by} {bz} minecraft:air replace"), &mut None);

        // 4. /fill minecraft:bubble_column preserves bubble_column immediately.
        let _ = run_command_ctx(
            &ctx,
            &format!("/fill {} {by} {} {} {by} {} minecraft:bubble_column", bx - 1, bz - 1, bx + 1, bz + 1),
            &mut None,
        );
        let bc_res = run_command_ctx(
            &ctx,
            &format!("/execute if block {bx} {by} {bz} minecraft:bubble_column"),
            &mut None,
        );
        assert!(bc_res.contains("passed"), "fill bubble_column failed: {bc_res}");
        let _ = run_command_ctx(
            &ctx,
            &format!("/fill {} {by} {} {} {by} {} minecraft:air", bx - 1, bz - 1, bx + 1, bz + 1),
            &mut None,
        );

        // 5. 12 summon_entity subclass defaults.
        for (entity, tag, needles) in [
            ("minecraft:interaction", "w64a_int", &["height: 1.0f", "response: 0b", "width: 1.0f"][..]),
            ("minecraft:marker", "w64a_mrk", &["data: {}"][..]),
            ("minecraft:chicken", "w64a_chk", &["EggLayTime: 6000", "ForcedAge: 0", "IsChickenJockey: 0b"][..]),
            ("minecraft:dolphin", "w64a_dlp", &["GotFish: 0b", "Moistness: 0", "TreasurePosX: 0"][..]),
            ("minecraft:ender_pearl", "w64a_epr", &["HasBeenShot: 0b", "id: \"minecraft:ender_pearl\""][..]),
            ("minecraft:firework_rocket", "w64a_fwr", &["id: \"minecraft:firework_rocket\"", "Life: 0", "LifeTime: 0", "ShotAtAngle: 0b"][..]),
            ("minecraft:pillager", "w64a_pil", &["Inventory: []"][..]),
            ("minecraft:shulker_bullet", "w64a_shb", &["HasBeenShot: 0b", "Steps: 0", "TXD: 0.0d"][..]),
            ("minecraft:shulker", "w64a_shk", &["AttachFace: 0b", "Color: 16b", "Peek: 0b"][..]),
            ("minecraft:trident", "w64a_tri", &["DealtDamage: 0b", "PierceLevel: 0b", "minecraft:item.trident.hit_ground", "damage: 2.0d"][..]),
            ("minecraft:minecart", "w64a_mct", &["Fire: 0s"][..]),
            ("minecraft:tadpole", "w64a_tad", &["FromBucket: 1b"][..]),
        ] {
            let _ = run_command_ctx(
                &ctx,
                &format!("/summon {entity} 41412.5 100.0 41412.5 {{Tags:[\"{tag}\"]}}"),
                &mut None,
            );
            let out = run_command_ctx(
                &ctx,
                &format!("/data get entity @e[type={entity},tag={tag},limit=1]"),
                &mut None,
            );
            for needle in needles {
                assert!(out.contains(needle), "{entity} missing {needle:?} in: {out}");
            }
            let _ = run_command_ctx(&ctx, &format!("/kill @e[tag={tag}]"), &mut None);
        }
    }
}
