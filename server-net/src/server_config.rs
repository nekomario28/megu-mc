// `server.toml`: the one optional settings file.
//
// The server runs without it. On first boot a short, commented file is written next to
// the world so an operator can see the few choices there are; every key in it is
// optional. Environment variables (`MEGU_*`) keep working and win over the file, so
// existing launch scripts behave exactly as before.
//
// Only a small TOML subset is read (tables, `key = value` with strings, integers,
// floats, booleans and arrays of those, `#` comments). That covers every key this file
// has; it keeps the dependency tree at its audited size (see `deny.toml`). A line it
// cannot read, or a key it does not know, is reported and skipped: a typo must never
// stop the server.
use crate::server_ops::set_whitelist_enforced;
use megu_server_files::directional_shadow::DirectionalShadowConfig;
use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

pub const WORLD_GENERATOR_USAGE: &str = "overworld|flat|void|nether|end";
/// The file written when none exists. Short on purpose: anti-cheat thresholds are
/// constants in code, derived from vanilla physics and each player's attributes, so
/// the file only switches the optional protections on or off.
pub const SERVER_CONFIG_DEFAULT_FILE: &str = r#"# megu settings. Every key is optional; delete this file to get it back.
# Environment variables (MEGU_*) override anything set here.

[server]
# port = 25565
# motd = "megu"
# max_players = 20
# The Minecraft release this server runs as: "1.21.1" (default) or "26.3".
# target_version = "1.21.1"
# Opt-in: real directional sun shadows (the same sun vector the client GPU
# renders) modulate spawn light, undead burning and crop growth. Off means
# strict vanilla lighting everywhere.
# directional_shadow_light = false
# Opt-in: O(1) unloaded-chunk catch-up (furnaces, crops, headless
# factories tick without a chunk loader). Off keeps strict Vanilla
# unloaded-chunk behavior.
# lazy_catchup = false

[anticheat]
# Enable or disable movement, fall-damage and placement checks (creative/spectator and ops are skipped by default).
enabled = true
# Opt-in (off = vanilla wire data): hide buried ores (vanilla + #c:ores / #forge:ores), chests and buried block-entity NBT from x-ray clients and mods.
antixray = false
# Opt-in: hide whole deep sections (caves, mineshafts, strongholds) as solid rock until a player descends; needs antixray.
hide_underground = false
# Opt-in: hide light from sealed underground caves (gamma/fullbright can't be blocked by a server).
antifullbright = false
# Set true to check operators too (creative and spectator players are never checked).
check_ops = false
"#;

const LIVE_VIEW_DISTANCE_DEFAULT: i32 = 8;
const LIVE_SIMULATION_DISTANCE_DEFAULT: i32 = 8;
const LIVE_MAX_PLAYERS_DEFAULT: usize = 20;
const LIVE_PVP_DEFAULT: bool = true;
const LIVE_ALLOW_FLIGHT_DEFAULT: bool = false;

pub static LIVE_VIEW_DISTANCE: std::sync::atomic::AtomicI32 =
    std::sync::atomic::AtomicI32::new(LIVE_VIEW_DISTANCE_DEFAULT);
static LIVE_SIMULATION_DISTANCE: std::sync::atomic::AtomicI32 =
    std::sync::atomic::AtomicI32::new(LIVE_SIMULATION_DISTANCE_DEFAULT);
static LIVE_MAX_PLAYERS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(LIVE_MAX_PLAYERS_DEFAULT);
// Named after the variable it is installed from (`MEGU_PVP`, and
// `server.properties pvp`) so a reader of the atomic and a reader of the
// exported variable name the same switch.
static LIVE_PVP: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(LIVE_PVP_DEFAULT);
static LIVE_ALLOW_FLIGHT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(LIVE_ALLOW_FLIGHT_DEFAULT);

/// Install the effective operator settings after file, server.properties and
/// environment precedence has been resolved. `whitelist_enforced` is the
/// boot-time seed for the run-time whitelist switch (`/whitelist on|off`
/// keeps flipping it afterwards — see `set_whitelist_enforced`).
pub fn apply_runtime_server_config(
    view_distance: Option<i32>,
    simulation_distance: Option<i32>,
    max_players: Option<usize>,
    pvp: Option<bool>,
    allow_flight: Option<bool>,
    whitelist_enforced: Option<bool>,
) {
    LIVE_VIEW_DISTANCE.store(
        view_distance.unwrap_or(LIVE_VIEW_DISTANCE_DEFAULT).clamp(2, 32),
        std::sync::atomic::Ordering::Relaxed,
    );
    LIVE_SIMULATION_DISTANCE.store(
        simulation_distance
            .unwrap_or(LIVE_SIMULATION_DISTANCE_DEFAULT)
            .clamp(2, 32),
        std::sync::atomic::Ordering::Relaxed,
    );
    LIVE_MAX_PLAYERS.store(
        max_players.unwrap_or(LIVE_MAX_PLAYERS_DEFAULT).clamp(1, 1000),
        std::sync::atomic::Ordering::Relaxed,
    );
    LIVE_PVP.store(
        pvp.unwrap_or(LIVE_PVP_DEFAULT),
        std::sync::atomic::Ordering::Relaxed,
    );
    LIVE_ALLOW_FLIGHT.store(
        allow_flight.unwrap_or(LIVE_ALLOW_FLIGHT_DEFAULT),
        std::sync::atomic::Ordering::Relaxed,
    );
    if let Some(enforced) = whitelist_enforced {
        set_whitelist_enforced(enforced);
    }
}

/// The server's chunk-tracking radius (`view-distance`, `MEGU_VIEW_DISTANCE`),
/// clamped to Vanilla's `2..=32`.
pub fn live_view_distance() -> i32 {
    LIVE_VIEW_DISTANCE.load(std::sync::atomic::Ordering::Relaxed)
}

/// The entity-ticking radius (`simulation-distance`,
/// `MEGU_SIMULATION_DISTANCE`), clamped to `2..=32`.
pub fn live_simulation_distance() -> i32 {
    LIVE_SIMULATION_DISTANCE.load(std::sync::atomic::Ordering::Relaxed)
}

/// The login cap (`max-players`, `MEGU_MAX_PLAYERS`).
pub fn live_max_players() -> usize {
    LIVE_MAX_PLAYERS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Vanilla `pvp` (`MEGU_PVP`): `false` cancels player-vs-player damage. The
/// melee that reaches it is `play_c2s_use_entity_attack` and the sweep through
/// `effective_pvp_enabled`, which resolves this switch per dimension.
pub fn live_pvp_enabled() -> bool {
    LIVE_PVP.load(std::sync::atomic::Ordering::Relaxed)
}

/// Vanilla `allow-flight` (`MEGU_ALLOW_FLIGHT`): `false` kicks survival and
/// adventure players who hover 80 ticks without falling (see
/// `flight_kick_tick`); default off like Vanilla.
pub fn live_allow_flight() -> bool {
    LIVE_ALLOW_FLIGHT.load(std::sync::atomic::Ordering::Relaxed)
}

// ------------------------------------------- create-world environment options
//
// The three choices a vanilla "Create New World" screen sends before the world
// exists: the world preset (`level-type`), whether structures generate, and
// whether the spawn bonus chest is planted. They are **creation** options, so
// their only correct reader is the boot path that creates the world — an
// existing save's recorded generator and its already-materialized structures win
// over every one of them, exactly like vanilla's `WorldGenSettings`.

/// `level-type` for the world this boot creates (`MEGU_LEVEL_TYPE`, which a
/// dropped-in `server.properties` `level-type` and a `server.toml`
/// `level_type` both fill).
///
/// Transport only: the name's meaning — the legacy `default`/`largebiomes`
/// spellings, the `minecraft:` preset lookup and the unknown-name diagnostic —
/// belongs to `worldgen::resolve_overworld_generator`, which reads this string.
/// A launch script that leaves a trailing newline on the value still names the
/// preset it meant, so the value is trimmed here rather than in the consumer.
pub fn level_type_from_env(env: Option<&str>) -> String {
    env.unwrap_or_default().trim().to_string()
}

/// `generate-structures` (`MEGU_GENERATE_STRUCTURES`): the environment wins
/// over the dropped-in file, and a world nobody configured keeps vanilla's
/// default of generating structures.
pub fn resolve_generate_structures(env: Option<&str>, from_file: bool) -> bool {
    env.and_then(ops_bool_str).unwrap_or(from_file)
}

/// `bonus_chest` (`MEGU_BONUS_CHEST`, or `bonus_chest` in `server.toml`): the
/// spawn chest a vanilla "Create New World" screen can request. It is not a
/// `server.properties` key — vanilla keeps it in the world's `LevelSettings`,
/// not the dedicated-server file — so there is no file layer underneath.
pub fn resolve_bonus_chest(env: Option<&str>) -> bool {
    env.and_then(ops_bool_str).unwrap_or(false)
}

// ------------------------------- Vanilla `server.properties` runtime view ----
//
// `DedicatedServerProperties` reads 60+ keys. The boot export above carries the
// ones an existing `MEGU_*` consumer already owns; the rest — the gameplay
// gates and limits that had no reader at all — land here, resolved once at boot
// from the same dropped-in file through the typed accessors (and their Vanilla
// clamps) in `megu_server_files::properties::ServerProperties`.
//
// The field names are `DedicatedServerProperties`' own names, so a consumer can
// be read against the jar field by field. Reads go through
// `vanilla_properties()`, never through a second parse of the file.

/// Every Vanilla 1.21.1 `server.properties` value the server now parses but
/// still has no `MEGU_*` consumer for. Values are already defaulted and
/// clamped by the typed accessors, so a consumer never re-validates.
///
/// A key keeps exactly one owner: the ones `SERVER_PROPERTIES_KEYS` already
/// exports stay out of this struct (`view-distance`, `simulation-distance`,
/// `max-players`, `pvp`, `allow-flight`, `enable-command-block`,
/// `op-permission-level`, `level-type`, `generator-settings`,
/// `player-idle-timeout`, `resource-pack`, `require-resource-pack`), so there is
/// never a second, silently-different resolution of the same key.
pub struct VanillaServerProperties {
    pub spawn_protection: i64,
    pub force_gamemode: bool,
    pub allow_nether: bool,
    pub spawn_monsters: bool,
    pub spawn_animals: bool,
    pub spawn_npcs: bool,
    pub hide_online_players: bool,
    pub enable_status: bool,
    pub log_ips: bool,
    pub prevent_proxy_connections: bool,
    pub function_permission_level: i64,
    pub rate_limit: i64,
    pub max_world_size: i64,
    pub entity_broadcast_range_percentage: i64,
    pub max_tick_time: i64,
    pub max_chained_neighbor_updates: i64,
    pub accepts_transfers: bool,
    pub bug_report_link: String,
    pub region_file_compression: megu_server_files::properties::RegionFileCompression,
    pub resource_pack_id: String,
    pub resource_pack_sha1: String,
    pub resource_pack_prompt: String,
    pub generate_structures: bool,
    pub sync_chunk_writes: bool,
    pub use_native_transport: bool,
    pub initial_enabled_packs: Vec<String>,
    pub initial_disabled_packs: Vec<String>,
    pub text_filtering_config: String,
}

impl VanillaServerProperties {
    /// Read the typed view of the file. `ServerProperties::new()` — the state a
    /// missing `server.properties` produces — reads exactly Vanilla's defaults.
    fn from_properties(props: &megu_server_files::properties::ServerProperties) -> Self {
        Self {
            spawn_protection: props.spawn_protection(),
            force_gamemode: props.force_gamemode(),
            allow_nether: props.allow_nether(),
            spawn_monsters: props.spawn_monsters(),
            spawn_animals: props.spawn_animals(),
            spawn_npcs: props.spawn_npcs(),
            hide_online_players: props.hide_online_players(),
            enable_status: props.enable_status(),
            log_ips: props.log_ips(),
            prevent_proxy_connections: props.prevent_proxy_connections(),
            function_permission_level: props.function_permission_level(),
            rate_limit: props.rate_limit(),
            max_world_size: props.max_world_size(),
            entity_broadcast_range_percentage: props.entity_broadcast_range_percentage(),
            max_tick_time: props.max_tick_time(),
            max_chained_neighbor_updates: props.max_chained_neighbor_updates(),
            accepts_transfers: props.accepts_transfers(),
            bug_report_link: props.bug_report_link(),
            region_file_compression: props.region_file_compression(),
            resource_pack_id: props.resource_pack_id(),
            resource_pack_sha1: props.resource_pack_sha1(),
            resource_pack_prompt: props.resource_pack_prompt(),
            generate_structures: props.generate_structures(),
            sync_chunk_writes: props.sync_chunk_writes(),
            use_native_transport: props.use_native_transport(),
            initial_enabled_packs: props.initial_enabled_packs(),
            initial_disabled_packs: props.initial_disabled_packs(),
            text_filtering_config: props.text_filtering_config(),
        }
    }

    /// Every resolved value as `(server.properties key, value)`, in Vanilla's
    /// own key order — the form the boot line and the tests read.
    fn key_values(&self) -> Vec<(&'static str, String)> {
        vec![
            ("spawn-protection", self.spawn_protection.to_string()),
            ("force-gamemode", self.force_gamemode.to_string()),
            ("allow-nether", self.allow_nether.to_string()),
            ("spawn-monsters", self.spawn_monsters.to_string()),
            ("spawn-animals", self.spawn_animals.to_string()),
            ("spawn-npcs", self.spawn_npcs.to_string()),
            (
                "function-permission-level",
                self.function_permission_level.to_string(),
            ),
            ("rate-limit", self.rate_limit.to_string()),
            ("max-world-size", self.max_world_size.to_string()),
            (
                "entity-broadcast-range-percentage",
                self.entity_broadcast_range_percentage.to_string(),
            ),
            ("hide-online-players", self.hide_online_players.to_string()),
            ("enable-status", self.enable_status.to_string()),
            ("log-ips", self.log_ips.to_string()),
            (
                "prevent-proxy-connections",
                self.prevent_proxy_connections.to_string(),
            ),
            ("max-tick-time", self.max_tick_time.to_string()),
            (
                "max-chained-neighbor-updates",
                self.max_chained_neighbor_updates.to_string(),
            ),
            ("accepts-transfers", self.accepts_transfers.to_string()),
            ("bug-report-link", self.bug_report_link.clone()),
            (
                "region-file-compression",
                self.region_file_compression.as_str().to_owned(),
            ),
            ("resource-pack-id", self.resource_pack_id.clone()),
            ("resource-pack-sha1", self.resource_pack_sha1.clone()),
            ("resource-pack-prompt", self.resource_pack_prompt.clone()),
            (
                "generate-structures",
                self.generate_structures.to_string(),
            ),
            ("sync-chunk-writes", self.sync_chunk_writes.to_string()),
            (
                "use-native-transport",
                self.use_native_transport.to_string(),
            ),
            (
                "initial-enabled-packs",
                self.initial_enabled_packs.join(","),
            ),
            (
                "initial-disabled-packs",
                self.initial_disabled_packs.join(","),
            ),
            ("text-filtering-config", self.text_filtering_config.clone()),
        ]
    }

    /// The one boot line reporting what the file resolved to: the audit that
    /// opened this lane found these keys silently absent, so the values now in
    /// effect are logged instead of being invisible.
    pub fn summary(&self) -> String {
        let mut out = String::from("vanilla properties:");
        for (key, value) in self.key_values() {
            out.push(' ');
            out.push_str(key);
            out.push('=');
            out.push_str(&value);
        }
        out
    }
}

impl Default for VanillaServerProperties {
    fn default() -> Self {
        Self::from_properties(&megu_server_files::properties::ServerProperties::new())
    }
}

static VANILLA_PROPERTIES: OnceLock<VanillaServerProperties> = OnceLock::new();

/// The Vanilla 1.21.1 settings resolved at boot. Before `server_config_boot`
/// runs — or when no `server.properties` exists — this is Vanilla's defaults.
pub fn vanilla_properties() -> &'static VanillaServerProperties {
    VANILLA_PROPERTIES.get_or_init(VanillaServerProperties::default)
}

/// Install the boot resolution. A second call is ignored, like every other
/// boot-time `OnceLock` in this module.
pub fn install_vanilla_properties_only(props: &megu_server_files::properties::ServerProperties) {
    let _ = VANILLA_PROPERTIES.set(VanillaServerProperties::from_properties(props));
}

#[derive(Clone, Debug, PartialEq)]
pub enum ServerConfigValue {
    Str(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    Array(Vec<ServerConfigValue>),
}

impl ServerConfigValue {
    pub fn as_env(&self) -> String {
        match self {
            ServerConfigValue::Str(s) => s.clone(),
            ServerConfigValue::Int(i) => i.to_string(),
            ServerConfigValue::Float(f) => f.to_string(),
            ServerConfigValue::Bool(b) => {
                if *b {
                    "1".into()
                } else {
                    "0".into()
                }
            }
            ServerConfigValue::Array(items) => items
                .iter()
                .map(ServerConfigValue::as_env)
                .collect::<Vec<_>>()
                .join(","),
        }
    }
}

/// `table -> key -> value`; the root table is `""`.
pub type ServerConfigDoc = BTreeMap<String, BTreeMap<String, ServerConfigValue>>;

/// Parse the TOML subset. Returns the document and a warning per line it skipped.
pub fn server_config_parse(text: &str) -> (ServerConfigDoc, Vec<String>) {
    let mut doc: ServerConfigDoc = BTreeMap::new();
    let mut warnings = Vec::new();
    let mut table = String::new();
    // `[[name]]` array-of-tables entries are flattened into `name#0`, `name#1`,
    // … synthetic tables — the flat `BTreeMap<table, keys>` document shape
    // stays, and consumers iterate the numbered range in order.
    let mut array_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut pending: Option<(usize, String)> = None; // multi-line array being joined
    for (index, raw) in text.lines().enumerate() {
        let line_no = index + 1;
        let line = server_config_strip_comment(raw);
        let (line_no, line) = match pending.take() {
            Some((start, mut joined)) => {
                joined.push(' ');
                joined.push_str(line.trim());
                (start, joined)
            }
            None => (line_no, line.trim().to_owned()),
        };
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && !line.contains('=') {
            if let Some(inner) = line
                .strip_prefix("[[")
                .and_then(|l| l.strip_suffix("]]"))
            {
                let base = inner.trim();
                if base.is_empty() || base.starts_with('[') {
                    warnings.push(format!("line {line_no}: cannot read table header `{line}`"));
                } else {
                    let count = array_counts.entry(base.to_owned()).or_insert(0);
                    table = format!("{base}#{count}");
                    *count += 1;
                    doc.entry(table.clone()).or_default();
                }
                continue;
            }
            match line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                Some(name) if !name.trim().is_empty() && !name.starts_with('[') => {
                    table = name.trim().to_owned();
                    doc.entry(table.clone()).or_default();
                }
                _ => warnings.push(format!("line {line_no}: cannot read table header `{line}`")),
            }
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            warnings.push(format!("line {line_no}: expected `key = value`"));
            continue;
        };
        let key = key.trim().trim_matches('"').to_owned();
        let value = value.trim();
        if value.starts_with('[') && server_config_bracket_depth(value) > 0 {
            pending = Some((line_no, line.clone()));
            continue;
        }
        match server_config_parse_value(value) {
            Some(v) if !key.is_empty() => {
                doc.entry(table.clone()).or_default().insert(key, v);
            }
            _ => warnings.push(format!("line {line_no}: cannot read value for `{key}`")),
        }
    }
    if let Some((start, _)) = pending {
        warnings.push(format!("line {start}: array is never closed"));
    }
    (doc, warnings)
}

fn server_config_bracket_depth(s: &str) -> i32 {
    let mut depth = 0;
    let mut in_str: Option<char> = None;
    for c in s.chars() {
        match (in_str, c) {
            (Some(q), c) if c == q => in_str = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => in_str = Some(c),
            (None, '[') => depth += 1,
            (None, ']') => depth -= 1,
            _ => {}
        }
    }
    depth
}

fn server_config_strip_comment(line: &str) -> &str {
    let mut in_str: Option<char> = None;
    let mut escaped = false;
    for (i, c) in line.char_indices() {
        match in_str {
            Some(q) => {
                if escaped {
                    escaped = false;
                } else if c == '\\' && q == '"' {
                    escaped = true;
                } else if c == q {
                    in_str = None;
                }
            }
            None if c == '"' || c == '\'' => in_str = Some(c),
            None if c == '#' => return &line[..i],
            None => {}
        }
    }
    line
}

fn server_config_parse_value(s: &str) -> Option<ServerConfigValue> {
    let s = s.trim();
    if let Some(inner) = s.strip_prefix('"').and_then(|r| r.strip_suffix('"')) {
        let mut out = String::new();
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            match chars.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                _ => return None,
            }
        }
        return Some(ServerConfigValue::Str(out));
    }
    if let Some(inner) = s.strip_prefix('\'').and_then(|r| r.strip_suffix('\'')) {
        return Some(ServerConfigValue::Str(inner.to_owned()));
    }
    if let Some(inner) = s.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
        let mut items = Vec::new();
        let mut current = String::new();
        let mut in_str: Option<char> = None;
        for c in inner.chars() {
            match (in_str, c) {
                (Some(q), c) if c == q => {
                    in_str = None;
                    current.push(c);
                }
                (None, '"' | '\'') => {
                    in_str = Some(c);
                    current.push(c);
                }
                (None, ',') => {
                    if !current.trim().is_empty() {
                        items.push(server_config_parse_value(&current)?);
                    }
                    current.clear();
                }
                _ => current.push(c),
            }
        }
        if !current.trim().is_empty() {
            items.push(server_config_parse_value(&current)?);
        }
        return Some(ServerConfigValue::Array(items));
    }
    match s {
        "true" => return Some(ServerConfigValue::Bool(true)),
        "false" => return Some(ServerConfigValue::Bool(false)),
        _ => {}
    }
    let digits = s.replace('_', "");
    if let Ok(i) = digits.parse::<i64>() {
        return Some(ServerConfigValue::Int(i));
    }
    digits
        .parse::<f64>()
        .ok()
        .filter(|f| f.is_finite())
        .map(ServerConfigValue::Float)
}

/// Vanilla `server.properties` keys and the environment variable each stands for. A
/// dropped-in Vanilla file is the lowest layer: it only fills a variable that neither
/// the environment nor `server.toml` set. Keys with a dot in their name (`rcon.port`)
/// are still single properties keys; Java has no nested sections. `enforce-whitelist`
/// is listed first so it wins over `white-list` for the shared target variable, the
/// same precedence Vanilla gives it.
const SERVER_PROPERTIES_KEYS: &[(&str, &str)] = &[
    ("server-port", "MEGU_PORT"),
    ("server-ip", "MEGU_BIND_ADDR"),
    ("motd", "MEGU_MOTD"),
    ("max-players", "MEGU_MAX_PLAYERS"),
    ("level-seed", "MEGU_SEED"),
    // Vanilla's world preset selection (`DedicatedServerProperties`): the world
    // preset key and the flat generator's settings JSON. They only choose a NEW
    // world's generator — an existing save's WGS1 record wins, like level.dat.
    ("level-type", "MEGU_LEVEL_TYPE"),
    ("generator-settings", "MEGU_GENERATOR_SETTINGS"),
    (
        "network-compression-threshold",
        "MEGU_COMPRESSION_THRESHOLD",
    ),
    ("enforce-whitelist", "MEGU_WHITELIST_ENABLED"),
    ("white-list", "MEGU_WHITELIST_ENABLED"),
    ("difficulty", "MEGU_DIFFICULTY"),
    ("gamemode", "MEGU_DEFAULT_GAMEMODE"),
    ("view-distance", "MEGU_VIEW_DISTANCE"),
    ("simulation-distance", "MEGU_SIMULATION_DISTANCE"),
    ("rcon.port", "MEGU_RCON_PORT"),
    // The RCON listener reads `MEGU_RCON_PASS`; map `rcon.password` directly
    // so a Vanilla file's `rcon.password` takes effect without a dead alias.
    ("rcon.password", "MEGU_RCON_PASS"),
    ("enable-query", "MEGU_ENABLE_QUERY"),
    ("query.port", "MEGU_QUERY_PORT"),
    ("player-idle-timeout", "MEGU_IDLE_TIMEOUT_SECS"),
    ("op-permission-level", "MEGU_OP_PERMISSION_LEVEL"),
    ("pvp", "MEGU_PVP"),
    ("allow-flight", "MEGU_ALLOW_FLIGHT"),
    ("online-mode", "MEGU_ONLINE_MODE"),
    ("enable-command-block", "MEGU_ENABLE_COMMAND_BLOCK"),
    ("resource-pack", "MEGU_RESOURCE_PACK_URL"),
    ("require-resource-pack", "MEGU_RESOURCE_PACK_REQUIRED"),
    ("enforce-secure-profile", "MEGU_ENFORCE_SECURE_PROFILE"),
    ("broadcast-console-to-ops", "MEGU_BROADCAST_CONSOLE_TO_OPS"),
    ("broadcast-rcon-to-ops", "MEGU_BROADCAST_RCON_TO_OPS"),
    ("hardcore", "MEGU_HARDCORE"),
];

/// Java `.properties` escape sequences. `\n`, `\t`, `\r`, `\f` and `\uXXXX` produce
/// the named character; any other escaped character (including `\=`, `\:` and `\\`)
/// stands for itself.
fn server_properties_unescape(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            None => out.push('\\'),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('f') => out.push('\u{0C}'),
            Some('u') => {
                let hex: String = chars.by_ref().take(4).collect();
                match u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                    Some(c) => out.push(c),
                    None => {
                        out.push('\\');
                        out.push('u');
                        out.push_str(&hex);
                    }
                }
            }
            Some(other) => out.push(other),
        }
    }
    out
}

/// Parse a Vanilla `server.properties` body: `#`/`!` comment lines, `key=value` and
/// `key:value` pairs, Java escapes. Later duplicate keys win, as they do in Vanilla.
pub fn server_properties_parse(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('!') {
            continue;
        }
        // The first unescaped `=` or `:` separates key from value.
        let mut split = None;
        let mut escaped = false;
        for (i, c) in line.char_indices() {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '=' || c == ':' {
                split = Some(i);
                break;
            }
        }
        let (key, value) = match split {
            Some(i) => (&line[..i], &line[i + 1..]),
            None => (line, ""),
        };
        let key = server_properties_unescape(key.trim());
        if key.is_empty() {
            continue;
        }
        out.insert(key, server_properties_unescape(value.trim()));
    }
    out
}

/// `server.properties` lives next to the `server.toml` in use (the working directory
/// for the default `server.toml`, the custom file's directory under `MEGU_CONFIG`).
pub fn server_properties_path(config_path: &std::path::Path) -> std::path::PathBuf {
    config_path
        .parent()
        .map(|dir| dir.join("server.properties"))
        .unwrap_or_else(|| std::path::PathBuf::from("server.properties"))
}

/// Read the Vanilla file's text when one exists. Unlike `server.toml` it is never
/// created: the commented `server.toml` stays the clean default, an operator's
/// dropped-in `server.properties` is simply honored.
fn server_properties_read_text(path: &std::path::Path) -> Option<String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            eprintln!("[config] could not read {}: {e}; skipping", path.display());
            None
        }
    }
}

/// Read the Vanilla file when one exists, as the flat key/value map the env
/// bridge and the ops knobs consume.
pub fn server_properties_read(path: &std::path::Path) -> Option<BTreeMap<String, String>> {
    server_properties_read_text(path).map(|text| server_properties_parse(&text))
}

/// The `MEGU_*` text for one properties key. The typed view already owns the
/// keys whose unit or Vanilla clamp it resolves, so the export asks the
/// accessor instead of re-deriving the rule from the raw text: a second
/// resolution of the same key is how the two drift apart. A file the typed
/// parser rejected (`typed` is `None`) keeps the raw text and the conversions
/// the export has always done, so a file with an unusable value still exports
/// everything else.
fn server_properties_key_value(
    key: &str,
    raw: &str,
    typed: Option<&megu_server_files::properties::ServerProperties>,
) -> Option<String> {
    let Some(typed) = typed else {
        return match key {
            "player-idle-timeout" => raw
                .parse::<u64>()
                .ok()
                .map(|minutes| minutes.saturating_mul(60).to_string()),
            "op-permission-level" => Some(
                raw.parse::<i64>()
                    .map(|level| level.clamp(1, 4))
                    .unwrap_or(4)
                    .to_string(),
            ),
            _ => Some(raw.to_owned()),
        };
    };
    match key {
        // Minutes on disk, seconds in `MEGU_IDLE_TIMEOUT_SECS`. A negative
        // value stays unexported, exactly as the raw `u64` parse above leaves
        // it unexported — no Vanilla spelling of the key means "never kick"
        // with a negative number.
        "player-idle-timeout" => u64::try_from(typed.player_idle_timeout())
            .ok()
            .map(|minutes| minutes.saturating_mul(60).to_string()),
        "op-permission-level" => Some(typed.op_permission_level().to_string()),
        "allow-flight" => Some(typed.allow_flight().to_string()),
        "enable-command-block" => Some(typed.enable_command_block().to_string()),
        "level-type" => Some(typed.level_type()),
        "generator-settings" => Some(typed.generator_settings()),
        "resource-pack" => Some(typed.resource_pack()),
        "require-resource-pack" => Some(typed.require_resource_pack().to_string()),
        "enable-query" => Some(typed.enable_query().to_string()),
        "query.port" => Some(typed.query_port().to_string()),
        "enforce-secure-profile" => Some(typed.enforce_secure_profile().to_string()),
        "broadcast-console-to-ops" => Some(typed.broadcast_console_to_ops().to_string()),
        "broadcast-rcon-to-ops" => Some(typed.broadcast_rcon_to_ops().to_string()),
        "hardcore" => Some(typed.hardcore().to_string()),
        _ => Some(raw.to_owned()),
    }
}

/// Vanilla keys as `(env var, value)` for every variable not already set. Empty
/// values are skipped: Vanilla writes e.g. `server-ip=` to mean "unset".
/// [`server_properties_key_value`] decides each value.
fn server_properties_env(
    props: &BTreeMap<String, String>,
    typed: Option<&megu_server_files::properties::ServerProperties>,
    is_set: impl Fn(&str) -> bool,
) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    let mut emitted = HashSet::new();
    // `enable-rcon=false` (or absent — the Vanilla default) suppresses the
    // `rcon.*` exports entirely: the port alone must not open the socket. The
    // switch itself exports nothing: it never becomes a `MEGU_*` variable
    // nothing would read.
    let rcon_enabled = props
        .get("enable-rcon")
        .map(|value| ops_bool_str(value).unwrap_or(false))
        .unwrap_or(false);
    for &(key, env) in SERVER_PROPERTIES_KEYS {
        if !rcon_enabled && matches!(env, "MEGU_RCON_PORT" | "MEGU_RCON_PASS") {
            continue;
        }
        if emitted.contains(env) || is_set(env) {
            continue;
        }
        let Some(raw) = props.get(key) else { continue };
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let value = server_properties_key_value(key, raw, typed);
        if let Some(value) = value {
            out.push((env, value));
            emitted.insert(env);
        }
    }
    out
}

/// Properties keys Megu does not read, one warning each — the same `(ignored)`
/// treatment `server.toml` unknown keys get, so a typo in a dropped-in Vanilla
/// file is reported instead of vanishing silently.
///
/// The predicate is the properties crate's schema
/// (`megu_server_files::properties::is_known_property_key`),
/// not this module's env table: every Vanilla 1.21.1 key is a *known* key even
/// when no `MEGU_*` variable carries it (the keys the typed
/// [`VanillaServerProperties`] view reads), and Megu's own fair-play keys are
/// known too. One table decides what "recognized" means.
fn server_properties_unknown_keys(props: &BTreeMap<String, String>) -> Vec<String> {
    props
        .keys()
        .filter(|key| !megu_server_files::properties::is_known_property_key(key))
        .map(|key| format!("unknown key `{key}`"))
        .collect()
}

/// `[server]` keys and the environment variable each one stands for. The file only
/// fills a variable that is not already set, so the environment keeps priority.
const SERVER_CONFIG_KEYS: &[(&str, &str)] = &[
    ("port", "MEGU_PORT"),
    ("bind_addr", "MEGU_BIND_ADDR"),
    ("motd", "MEGU_MOTD"),
    ("max_players", "MEGU_MAX_PLAYERS"),
    ("seed", "MEGU_SEED"),
    // The world preset (`level-type`/`generator-settings` in server.properties
    // land on the same variables): only a NEW world's generator — an existing
    // save's WGS1 record wins, like vanilla's level.dat WorldGenSettings.
    ("level_type", "MEGU_LEVEL_TYPE"),
    ("generator_settings", "MEGU_GENERATOR_SETTINGS"),
    // The other two "Create New World" choices. Both are creation options: they
    // only ever describe the world a *new* save creates, never one already on
    // disk. `generate_structures` fills `MEGU_GENERATE_STRUCTURES`, which
    // `resolve_generate_structures` resolves over a dropped-in
    // `server.properties` value; `bonus_chest` has no properties key at all
    // (vanilla keeps it in the world's `LevelSettings`), so the variable is its
    // only layer.
    ("generate_structures", "MEGU_GENERATE_STRUCTURES"),
    ("bonus_chest", "MEGU_BONUS_CHEST"),
    ("compression_threshold", "MEGU_COMPRESSION_THRESHOLD"),
    ("allowlist", "MEGU_ALLOWLIST"),
    ("idle_timeout_secs", "MEGU_IDLE_TIMEOUT_SECS"),
    ("login_timeout_secs", "MEGU_LOGIN_TIMEOUT_SECS"),
    ("max_conn_per_ip", "MEGU_MAX_CONN_PER_IP"),
    ("resource_pack_url", "MEGU_RESOURCE_PACK_URL"),
    ("resource_pack_required", "MEGU_RESOURCE_PACK_REQUIRED"),
    ("rcon_port", "MEGU_RCON_PORT"),
    // Reliability / ops / multi-version keys read by `RuntimeOpsConfig`. Keeping
    // them in the shared table means the boot export reaches the consumers that
    // already read the variable directly (`MEGU_VERSION_DIR` in
    // block_registry, `MEGU_TARGET_VERSION`/`MEGU_MC_VERSION` in
    // save_v2). `target_version` is the canonical Two-Target knob;
    // `target_mc_version` is the pre-Two-Target spelling kept so existing files
    // keep working.
    ("online_mode", "MEGU_ONLINE_MODE"),
    ("velocity_forwarding", "MEGU_VELOCITY_FORWARDING"),
    ("velocity_forwarding_secret", "MEGU_VELOCITY_SECRET"),
    ("autosave_interval_secs", "MEGU_AUTOSAVE_SECS"),
    ("lan_broadcast", "MEGU_LAN_BROADCAST"),
    ("auto_load_balance", "MEGU_AUTO_LOAD_BALANCE"),
    ("target_version", "MEGU_TARGET_VERSION"),
    ("target_mc_version", "MEGU_MC_VERSION"),
    ("version_pack_dir", "MEGU_VERSION_DIR"),
    // Vanilla `op-permission-level` — the level a fresh `/op` grants. The
    // properties layer exports the same variable for `op-permission-level`.
    ("op_permission_level", "MEGU_OP_PERMISSION_LEVEL"),
    // Opt-in directional shadow gameplay (SERVER-DIRECTIONAL-SHADOW-GAMEPLAY):
    // not a vanilla gamerule, so it fills an env var like every other server
    // key instead of touching the gamerule table.
    ("directional_shadow_light", "MEGU_DIRECTIONAL_SHADOW_LIGHT"),
    // Opt-in unloaded-chunk catch-up: not a vanilla gamerule either, so it
    // fills an env var like every other server key.
    ("lazy_catchup", "MEGU_LAZY_CATCHUP"),
];

/// `[anticheat]` keys: the ones in the default file, then old ones that still work
/// (with a deprecation note from `anticheat::AcConfig::from_doc`).
const SERVER_CONFIG_ANTICHEAT_KEYS: &[&str] = &[
    "antixray",
    "antifullbright",
    "hide_underground",
    "check_ops",
    "enabled",
    "preset",
    "alerts",
    "exempt",
    "exempt_ops",
    "ops_bypass",
    "anti_xray",
];

/// The file in use: `MEGU_CONFIG`, else `server.toml` in the working directory
/// (where the world files live).
pub fn server_config_path() -> std::path::PathBuf {
    std::env::var_os("MEGU_CONFIG")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("server.toml"))
}

/// Read the file (writing the default one when it is missing) and return the document.
/// Never fails: problems are printed and the defaults are used.
fn server_config_read_or_create(path: &std::path::Path) -> ServerConfigDoc {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            match std::fs::write(path, SERVER_CONFIG_DEFAULT_FILE) {
                Ok(()) => eprintln!("[config] wrote default {}", path.display()),
                Err(e) => eprintln!(
                    "[config] could not write {}: {e}; using defaults",
                    path.display()
                ),
            }
            SERVER_CONFIG_DEFAULT_FILE.to_owned()
        }
        Err(e) => {
            eprintln!(
                "[config] could not read {}: {e}; using defaults",
                path.display()
            );
            SERVER_CONFIG_DEFAULT_FILE.to_owned()
        }
    };
    let (doc, warnings) = server_config_parse(&text);
    for w in warnings {
        eprintln!("[config] {}: {w} (skipped)", path.display());
    }
    for w in server_config_unknown_keys(&doc) {
        eprintln!("[config] {}: {w} (ignored)", path.display());
    }
    doc
}

pub fn server_config_unknown_keys(doc: &ServerConfigDoc) -> Vec<String> {
    let mut out = Vec::new();
    for (table, keys) in doc {
        let known: Vec<&str> = match table.as_str() {
            "server" => SERVER_CONFIG_KEYS.iter().map(|(k, _)| *k).collect(),
            "anticheat" => SERVER_CONFIG_ANTICHEAT_KEYS.to_vec(),
            "lifecycle" => vec!["idle_sleep_secs", "idle_shutdown_secs"],
            "remote_control" => vec!["enabled", "bind_addr", "admin_token", "start_only_token"],
            "servers" => vec!["fallback"],
            _ if table.starts_with("servers.") => vec!["host", "port"],
            _ if table.starts_with("worlds#") => {
                vec!["id", "generator", "seed", "pvp", "gamemode", "spawn"]
            }
            _ => {
                out.push(format!("unknown table [{table}]"));
                continue;
            }
        };
        for key in keys.keys() {
            if !known.contains(&key.as_str()) {
                out.push(format!("unknown key `{key}` in [{table}]"));
            }
        }
    }
    out
}

/// `[server]` values as `(env var, value)` for every variable not already set.
fn server_config_server_env(doc: &ServerConfigDoc, is_set: impl Fn(&str) -> bool) -> Vec<(&'static str, String)> {
    let Some(server) = doc.get("server") else {
        return Vec::new();
    };
    SERVER_CONFIG_KEYS
        .iter()
        .filter(|(_, env)| !is_set(env))
        .filter_map(|(key, env)| server.get(*key).map(|v| (*env, v.as_env())))
        .collect()
}

/// Boot step, first thing in `main` while the process is still single-threaded: read the
/// file and export `[server]` keys as the variables the rest of the server already reads.
/// Returns the document so the caller can install the `[anticheat]` table.
pub fn server_config_boot_with_hooks(
    on_fair_play: impl FnOnce(&megu_server_files::properties::ServerProperties),
    whitelist_switch: impl FnOnce() -> Option<bool>,
    on_operator_tables: impl FnOnce(&ServerConfigDoc) -> Vec<String>,
) -> ServerConfigDoc {
    let path = server_config_path();
    let doc = server_config_read_or_create(&path);
    for (env, value) in server_config_server_env(&doc, |name| std::env::var_os(name).is_some()) {
        // Single-threaded here (called before any thread is spawned).
        std::env::set_var(env, value);
    }
    // A Vanilla `server.properties` next to the config sits under both layers above:
    // it only fills variables still unset after the environment and `server.toml`.
    let properties_path = server_properties_path(&path);
    if let Some(text) = server_properties_read_text(&properties_path) {
        let props = server_properties_parse(&text);
        // The same text through the typed layer: `.properties` escapes,
        // continuation lines and Java's duplicate-key rule come from the
        // `megu-server-files` parser (the authority for them), the values the
        // export below carries resolve through it too, the keys the env bridge
        // does not carry land in `vanilla_properties()`, and every value the
        // file spells in a way Vanilla cannot use is reported instead of being
        // silently coerced.
        let typed = match megu_server_files::properties::ServerProperties::parse(&text) {
            Ok(typed) => Some(typed),
            Err(e) => {
                eprintln!(
                    "[config] {}: {e}; Vanilla keys ignored",
                    properties_path.display()
                );
                None
            }
        };
        for (env, value) in
            server_properties_env(&props, typed.as_ref(), |name| std::env::var_os(name).is_some())
        {
            std::env::set_var(env, value);
        }
        for w in server_properties_unknown_keys(&props) {
            eprintln!("[config] {}: {w} (ignored)", properties_path.display());
        }
        if let Some(typed) = &typed {
            for diagnostic in typed.diagnostics() {
                eprintln!("[config] {}: {diagnostic}", properties_path.display());
            }
            install_vanilla_properties_only(typed);
            on_fair_play(typed);
        }
        eprintln!("[config] {}", vanilla_properties().summary());
    }
    // `MEGU_WHITELIST` is the historical variable; `MEGU_WHITELIST_ENABLED` is
    // the canonical name `white-list`/`enforce-whitelist` export into. Both are
    // resolved next to the login gate that enforces them
    // (`whitelist_switch_from_config`), so the switch and its file layer are
    // never read through two different rules.
    let whitelist_enforced = whitelist_switch();
    apply_runtime_server_config(
        std::env::var("MEGU_VIEW_DISTANCE")
            .ok()
            .and_then(|value| value.parse().ok()),
        std::env::var("MEGU_SIMULATION_DISTANCE")
            .ok()
            .and_then(|value| value.parse().ok()),
        std::env::var("MEGU_MAX_PLAYERS")
            .ok()
            .and_then(|value| value.parse().ok()),
        std::env::var("MEGU_PVP")
            .ok()
            .and_then(|value| ops_bool_str(&value)),
        std::env::var("MEGU_ALLOW_FLIGHT")
            .ok()
            .and_then(|value| ops_bool_str(&value)),
        whitelist_enforced,
    );
    // The environment now carries every file layer, so resolving the ops knobs
    // sees the same values the env-reading consumers do. Reported once, like
    // the unknown-key warnings above.
    let ops = RuntimeOpsConfig::from_doc(&doc, |name| std::env::var(name).ok());
    let _ = RUNTIME_OPS.set(ops.clone());
    for note in &ops.notes {
        eprintln!("[config] {note}");
    }
    eprintln!("[config] {}", ops.summary());
    for w in on_operator_tables(&doc) {
        eprintln!("[config] {}: {w} (skipped)", path.display());
    }
    // The opt-in directional-shadow lane resolves from the environment the
    // file layers just populated; single-threaded still, like every other
    // boot switch. Anything the strict reader cannot parse stays off.
    directional_shadow_light_set(
        std::env::var("MEGU_DIRECTIONAL_SHADOW_LIGHT")
            .ok()
            .as_deref()
            .and_then(ops_bool_str)
            .unwrap_or(false),
    );
    // Same single-threaded resolution for the opt-in unloaded-chunk
    // catch-up lane; anything the strict reader cannot parse stays off.
    lazy_catchup_set(
        std::env::var("MEGU_LAZY_CATCHUP")
            .ok()
            .as_deref()
            .and_then(ops_bool_str)
            .unwrap_or(false),
    );
    doc
}

/// Re-read the file for a live reload (only the tables that can change at run time are
/// used by the caller). Returns the document and every warning about it.
pub fn server_config_reread() -> Result<(ServerConfigDoc, Vec<String>), String> {
    let path = server_config_path();
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    let (doc, mut warnings) = server_config_parse(&text);
    warnings.extend(server_config_unknown_keys(&doc));
    Ok((doc, warnings))
}

// ----------------------------------------------------- operator tables ----

/// `[lifecycle]` — the sleep/shutdown policy for an empty server. `None` when
/// the table is absent; the loop that owns `ServerLifecycleController` reads
/// this once at startup.
pub struct LifecycleBootConfig {
    /// Seconds with zero players before the world saves and the server
    /// hibernates (`sleeping_motd` + `RejectLogin` wake).
    pub idle_sleep_secs: u64,
    /// Seconds with zero players before the server exits instead — when set,
    /// it wins over hibernation.
    pub idle_shutdown_secs: Option<u64>,
}

/// `[remote_control]` — the loopback admin page's bind and tokens. `None`
/// when `enabled` is absent or not true.
pub struct RemoteControlBootConfig {
    pub bind_addr: String,
    pub admin_token: String,
    pub start_only_token: Option<String>,
}

/// The loopback address `[remote_control]` binds when `bind_addr` is absent.
const REMOTE_CONTROL_DEFAULT_BIND: &str = "127.0.0.1:25575";

/// How long an empty server runs before it hibernates when neither the
/// environment nor `[lifecycle]` names a delay.
const LIFECYCLE_DEFAULT_IDLE_SLEEP_SECS: u64 = 300;

/// What the operator tables resolved to at boot.
pub struct OperatorTablesConfig {
    pub lifecycle: Option<LifecycleBootConfig>,
    pub remote_control: Option<RemoteControlBootConfig>,
}

static OPERATOR_TABLES: OnceLock<OperatorTablesConfig> = OnceLock::new();

/// The boot-resolved `[lifecycle]`/`[remote_control]` pair — empty before
/// `server_config_boot` runs or when neither table is present.
pub fn operator_tables() -> &'static OperatorTablesConfig {
    OPERATOR_TABLES.get_or_init(|| OperatorTablesConfig {
        lifecycle: None,
        remote_control: None,
    })
}

/// The `[lifecycle]` policy the boot controller runs with, plus one note for
/// every layer a bad value made it skip.
pub struct ResolvedLifecycleBoot {
    pub idle_sleep_secs: u64,
    pub idle_shutdown_secs: Option<u64>,
    pub notes: Vec<String>,
}

/// Empty-server policy precedence: `MEGU_IDLE_SLEEP_SECS` /
/// `MEGU_IDLE_SHUTDOWN_SECS` win over `[lifecycle]`, which wins over the
/// built-in default. An unparsable env value is reported and falls through to
/// the file layer instead of being silently dropped.
pub fn resolve_lifecycle_boot(
    tables: &OperatorTablesConfig,
    env: impl Fn(&str) -> Option<String>,
) -> ResolvedLifecycleBoot {
    let mut notes = Vec::new();
    let mut idle_sleep_secs = tables
        .lifecycle
        .as_ref()
        .map_or(LIFECYCLE_DEFAULT_IDLE_SLEEP_SECS, |cfg| cfg.idle_sleep_secs);
    let mut idle_shutdown_secs = tables.lifecycle.as_ref().and_then(|cfg| cfg.idle_shutdown_secs);
    if let Some(raw) = env("MEGU_IDLE_SLEEP_SECS") {
        let value = raw.trim();
        match value.parse::<u64>() {
            Ok(secs) => idle_sleep_secs = secs,
            Err(error) => notes.push(format!(
                "MEGU_IDLE_SLEEP_SECS={value:?} is not a non-negative integer ({error}); \
                 keeping {idle_sleep_secs}s"
            )),
        }
    }
    if let Some(raw) = env("MEGU_IDLE_SHUTDOWN_SECS") {
        let value = raw.trim();
        match value.parse::<u64>() {
            Ok(secs) => idle_shutdown_secs = Some(secs),
            Err(error) => notes.push(format!(
                "MEGU_IDLE_SHUTDOWN_SECS={value:?} is not a non-negative integer ({error}); \
                 keeping {}",
                match idle_shutdown_secs {
                    Some(secs) => format!("{secs}s"),
                    None => "no idle shutdown".to_owned(),
                }
            )),
        }
    }
    ResolvedLifecycleBoot {
        idle_sleep_secs,
        idle_shutdown_secs,
        notes,
    }
}

pub fn cfg_table_str<'a>(table: &'a BTreeMap<String, ServerConfigValue>, key: &str) -> Option<&'a str> {
    match table.get(key) {
        Some(ServerConfigValue::Str(s)) => Some(s.as_str()),
        _ => None,
    }
}

pub fn cfg_table_i64(table: &BTreeMap<String, ServerConfigValue>, key: &str) -> Option<i64> {
    match table.get(key) {
        Some(ServerConfigValue::Int(i)) => Some(*i),
        _ => None,
    }
}

pub fn cfg_table_bool(table: &BTreeMap<String, ServerConfigValue>, key: &str) -> Option<bool> {
    match table.get(key) {
        Some(ServerConfigValue::Bool(b)) => Some(*b),
        _ => None,
    }
}

/// Install resolved `[lifecycle]`/`[remote_control]` operator tables once at boot.
pub fn install_operator_tables(tables: OperatorTablesConfig) {
    let _ = OPERATOR_TABLES.set(tables);
}

/// The `[lifecycle]`/`[remote_control]` half of the operator tables, resolved
/// from one parsed document. Split out from `apply_operator_tables` so the boot
/// policy can be tested against a document without filling the hub/world
/// registries that function also owns.
pub fn operator_tables_from_doc(doc: &ServerConfigDoc) -> OperatorTablesConfig {
    let lifecycle = doc.get("lifecycle").map(|keys| LifecycleBootConfig {
        idle_sleep_secs: cfg_table_i64(keys, "idle_sleep_secs")
            .map(|v| v.max(0) as u64)
            .unwrap_or(LIFECYCLE_DEFAULT_IDLE_SLEEP_SECS),
        idle_shutdown_secs: cfg_table_i64(keys, "idle_shutdown_secs").map(|v| v.max(0) as u64),
    });
    let remote_control = doc
        .get("remote_control")
        .filter(|keys| cfg_table_bool(keys, "enabled").unwrap_or(false))
        .and_then(|keys| {
            let admin_token = cfg_table_str(keys, "admin_token")?.to_owned();
            Some(RemoteControlBootConfig {
                bind_addr: cfg_table_str(keys, "bind_addr")
                    .unwrap_or(REMOTE_CONTROL_DEFAULT_BIND)
                    .to_owned(),
                admin_token,
                start_only_token: cfg_table_str(keys, "start_only_token").map(str::to_owned),
            })
        });
    OperatorTablesConfig {
        lifecycle,
        remote_control,
    }
}

// ---------- production ops knobs ----------
//
// The typed view of the `[server]` keys the reliability, operator-UX and
// multi-version lanes read. Resolution is deliberately small: the file fills
// what the environment leaves unset and `MEGU_*` always wins, exactly like
// `AcConfig::from_doc`. A dropped-in vanilla `server.properties` reaches the
// same variables through `server_config_boot` (`online-mode` is the only one
// of these that has a vanilla key).

/// The MC release the bundled data pack targets; `MEGU_TARGET_VERSION` and
/// the `[server] target_version` key move it together (the legacy
/// `MEGU_MC_VERSION` / `target_mc_version` pair still fills it).
pub const RUNTIME_OPS_DEFAULT_MC_VERSION: &str = "1.21.1";
/// The two first-class MC releases this server can run as
/// (`specs/multi-version-architecture.md`): the native `1.21.1` line and the
/// latest vanilla `26.3` line. `target_version` must name one of these; any
/// other value fails closed to the default.
pub const RUNTIME_OPS_TARGET_VERSIONS: &[&str] = &["1.21.1", "26.3"];
// Autosave cadence bounds: tight enough that a typo cannot stall saving for a
// day or spin the writer every tick.
const AUTOSAVE_SECS_DEFAULT: u64 = 300;
const AUTOSAVE_SECS_MIN: u64 = 10;
const AUTOSAVE_SECS_MAX: u64 = 86_400;

/// The ops-facing switches for authentication, persistence, LAN/UX smoothing
/// and version-pack selection. Every field is optional; the defaults keep a
/// loopback development server behaving exactly as it did before the lanes
/// landed (offline mode, no forwarding, five-minute autosave, five backups,
/// no LAN broadcast, load smoothing on, bundled 1.21.1 data).
#[derive(Clone, PartialEq)]
pub struct RuntimeOpsConfig {
    /// Mojang session authentication (vanilla `online-mode`,
    /// `MEGU_ONLINE_MODE`). Off keeps the loopback test behaviour: no
    /// encryption request, offline UUIDs.
    pub online_mode: bool,
    /// Velocity modern forwarding (`MEGU_VELOCITY_FORWARDING`): the login
    /// handshake trusts the signed `velocity:player_info` payload instead of a
    /// Mojang session lookup. Meaningful only with a secret.
    pub velocity_forwarding: bool,
    /// Shared secret Velocity signs forwarding data with
    /// (`MEGU_VELOCITY_SECRET`). Never printed: `Debug` and `summary()`
    /// show `[REDACTED]`; the raw value leaves the struct only through
    /// `velocity_forwarding_secret()`.
    velocity_forwarding_secret: Option<String>,
    /// Autosave cadence for the background save worker
    /// (`MEGU_AUTOSAVE_SECS`), clamped to
    /// `AUTOSAVE_SECS_MIN..=AUTOSAVE_SECS_MAX`.
    pub autosave_interval_secs: u64,
    /// Vanilla-style LAN broadcast announcements (`MEGU_LAN_BROADCAST`) so
    /// the server appears in the client multiplayer list.
    pub lan_broadcast: bool,
    /// `AutoLoadBalancer` tick smoothing (`MEGU_AUTO_LOAD_BALANCE`). On
    /// unless an operator explicitly turns it off.
    pub auto_load_balance: bool,
    /// The MC release the active version pack describes
    /// (`MEGU_TARGET_VERSION` / `[server] target_version`, validated
    /// against `RUNTIME_OPS_TARGET_VERSIONS`).
    pub target_version: String,
    /// Explicit version-pack directory (`MEGU_VERSION_DIR`); unset means
    /// the bundled tables.
    pub version_pack_dir: Option<String>,
    /// One line per value that had to be repaired, ignored or is incomplete,
    /// like `AcConfig::notes`.
    pub notes: Vec<String>,
}

impl Default for RuntimeOpsConfig {
    fn default() -> Self {
        RuntimeOpsConfig {
            online_mode: false,
            velocity_forwarding: false,
            velocity_forwarding_secret: None,
            autosave_interval_secs: AUTOSAVE_SECS_DEFAULT,
            lan_broadcast: false,
            auto_load_balance: true,
            target_version: RUNTIME_OPS_DEFAULT_MC_VERSION.to_owned(),
            version_pack_dir: None,
            notes: Vec::new(),
        }
    }
}

impl std::fmt::Debug for RuntimeOpsConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimeOpsConfig")
            .field("online_mode", &self.online_mode)
            .field("velocity_forwarding", &self.velocity_forwarding)
            .field(
                "velocity_forwarding_secret",
                &self.redacted_secret(),
            )
            .field("autosave_interval_secs", &self.autosave_interval_secs)
            .field("lan_broadcast", &self.lan_broadcast)
            .field("auto_load_balance", &self.auto_load_balance)
            .field("target_version", &self.target_version)
            .field("version_pack_dir", &self.version_pack_dir)
            .field("notes", &self.notes)
            .finish()
    }
}

/// Strict boolean reading of an env-var string: the same spellings `truthy`
/// accepts, plus the explicit-off set, so a mistyped value is a note rather
/// than a silent `false`.
pub fn ops_bool_str(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn ops_bool(
    notes: &mut Vec<String>,
    label: &str,
    file: Option<&ServerConfigValue>,
    env: Option<String>,
    default: bool,
) -> bool {
    let file = match file {
        Some(ServerConfigValue::Bool(b)) => Some(*b),
        Some(v) => {
            notes.push(format!("[server] {label} must be true or false, got {v:?}"));
            None
        }
        None => None,
    };
    match env.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
        Some(v) => match ops_bool_str(v) {
            Some(b) => b,
            None => {
                notes.push(format!("{label}: unrecognized value `{v}`; using {}", file.unwrap_or(default)));
                file.unwrap_or(default)
            }
        },
        None => file.unwrap_or(default),
    }
}

fn ops_u64(
    notes: &mut Vec<String>,
    label: &str,
    file: Option<&ServerConfigValue>,
    env: Option<String>,
    default: u64,
) -> u64 {
    let file = match file {
        Some(ServerConfigValue::Int(i)) if *i >= 0 => Some(*i as u64),
        Some(v) => {
            notes.push(format!("[server] {label} must be a non-negative integer, got {v:?}"));
            None
        }
        None => None,
    };
    match env.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
        Some(v) => match v.parse::<u64>() {
            Ok(n) => n,
            Err(_) => {
                notes.push(format!("{label}: unrecognized value `{v}`; using {}", file.unwrap_or(default)));
                file.unwrap_or(default)
            }
        },
        None => file.unwrap_or(default),
    }
}

fn ops_str(
    notes: &mut Vec<String>,
    label: &str,
    file: Option<&ServerConfigValue>,
    env: Option<String>,
) -> Option<String> {
    let file = match file {
        Some(ServerConfigValue::Str(s)) => Some(s.clone()),
        Some(v) => {
            notes.push(format!("[server] {label} must be a string, got {v:?}"));
            None
        }
        None => None,
    };
    env.map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or(file)
        .filter(|s| !s.is_empty())
}

/// The MC release the server runs as. Layers, highest first:
/// `MEGU_TARGET_VERSION`, `[server] target_version`, then the legacy pair
/// `MEGU_MC_VERSION` / `[server] target_mc_version`. A layer must name one
/// of `RUNTIME_OPS_TARGET_VERSIONS`; an unrecognized value is noted and the
/// next layer is tried, so a typo can never make the server claim a release it
/// does not implement.
fn ops_target_version(
    notes: &mut Vec<String>,
    file: impl Fn(&str) -> Option<ServerConfigValue>,
    env: impl Fn(&str) -> Option<String>,
) -> String {
    let mut file_str = |key: &str| match file(key) {
        Some(ServerConfigValue::Str(s)) => Some(s),
        Some(v) => {
            notes.push(format!("[server] {key} must be a string, got {v:?}"));
            None
        }
        None => None,
    };
    let layers = [
        env("MEGU_TARGET_VERSION"),
        file_str("target_version"),
        env("MEGU_MC_VERSION"),
        file_str("target_mc_version"),
    ];
    for raw in layers.into_iter().flatten() {
        let value = raw.trim();
        if value.is_empty() {
            continue;
        }
        if RUNTIME_OPS_TARGET_VERSIONS.contains(&value) {
            return value.to_owned();
        }
        notes.push(format!(
            "target_version `{value}` is not a supported release (expected \"1.21.1\" or \"26.3\"); ignoring"
        ));
    }
    RUNTIME_OPS_DEFAULT_MC_VERSION.to_owned()
}

impl RuntimeOpsConfig {
    /// `[server]` from the parsed file, then the environment on top:
    /// `MEGU_ONLINE_MODE`, `MEGU_VELOCITY_FORWARDING`,
    /// `MEGU_VELOCITY_SECRET`, `MEGU_AUTOSAVE_SECS`,
    /// `MEGU_LAN_BROADCAST`,
    /// `MEGU_AUTO_LOAD_BALANCE`, `MEGU_TARGET_VERSION` (and the legacy
    /// `MEGU_MC_VERSION`), `MEGU_VERSION_DIR`.
    pub fn from_doc(
        doc: &ServerConfigDoc,
        env: impl Fn(&str) -> Option<String>,
    ) -> RuntimeOpsConfig {
        let table = doc.get("server");
        let get = |k: &str| table.and_then(|t| t.get(k));
        let mut notes = Vec::new();
        let mut c = RuntimeOpsConfig {
            online_mode: ops_bool(&mut notes, "online_mode", get("online_mode"), env("MEGU_ONLINE_MODE"), false),
            velocity_forwarding: ops_bool(&mut notes, "velocity_forwarding", get("velocity_forwarding"), env("MEGU_VELOCITY_FORWARDING"), false),
            velocity_forwarding_secret: ops_str(&mut notes, "velocity_forwarding_secret", get("velocity_forwarding_secret"), env("MEGU_VELOCITY_SECRET")),
            autosave_interval_secs: {
                let raw = ops_u64(&mut notes, "autosave_interval_secs", get("autosave_interval_secs"), env("MEGU_AUTOSAVE_SECS"), AUTOSAVE_SECS_DEFAULT);
                let clamped = raw.clamp(AUTOSAVE_SECS_MIN, AUTOSAVE_SECS_MAX);
                if raw != clamped {
                    notes.push(format!(
                        "autosave_interval_secs {raw} outside {AUTOSAVE_SECS_MIN}..={AUTOSAVE_SECS_MAX}; clamped to {clamped}"
                    ));
                }
                clamped
            },
            lan_broadcast: ops_bool(&mut notes, "lan_broadcast", get("lan_broadcast"), env("MEGU_LAN_BROADCAST"), false),
            auto_load_balance: ops_bool(&mut notes, "auto_load_balance", get("auto_load_balance"), env("MEGU_AUTO_LOAD_BALANCE"), true),
            target_version: ops_target_version(&mut notes, |k| get(k).cloned(), |n| env(n)),
            version_pack_dir: ops_str(&mut notes, "version_pack_dir", get("version_pack_dir"), env("MEGU_VERSION_DIR")),
            notes: Vec::new(),
        };
        if c.velocity_forwarding && c.velocity_forwarding_secret.is_none() {
            notes.push(
                "velocity_forwarding is on but no secret is set (velocity_forwarding_secret / MEGU_VELOCITY_SECRET); forwarding data cannot be verified"
                    .to_owned(),
            );
        }
        if !c.velocity_forwarding && c.velocity_forwarding_secret.is_some() {
            notes.push(
                "velocity_forwarding_secret is set but velocity_forwarding is off; the secret has no effect"
                    .to_owned(),
            );
        }
        c.notes = notes;
        c
    }

    /// The forwarding secret for the handshake code — the only place the raw
    /// value leaves this struct. `None` means forwarding cannot be verified.
    pub fn velocity_forwarding_secret(&self) -> Option<&str> {
        self.velocity_forwarding_secret.as_deref()
    }

    fn redacted_secret(&self) -> Option<&'static str> {
        self.velocity_forwarding_secret.as_ref().map(|_| "[REDACTED]")
    }

    /// One operator-log line naming every effective knob; the forwarding
    /// secret stays `[REDACTED]` so a pasted startup log cannot leak it.
    pub fn summary(&self) -> String {
        format!(
            "ops: online_mode={} velocity_forwarding={} (secret {}) autosave={}s lan={} load_balance={} target_version={} pack_dir={}",
            self.online_mode,
            self.velocity_forwarding,
            if self.velocity_forwarding_secret.is_some() { "[REDACTED]" } else { "unset" },
            self.autosave_interval_secs,
            self.lan_broadcast,
            self.auto_load_balance,
            self.target_version,
            self.version_pack_dir.as_deref().unwrap_or("<bundled>"),
        )
    }
}

static RUNTIME_OPS: OnceLock<RuntimeOpsConfig> = OnceLock::new();

/// The resolved boot-time [`RuntimeOpsConfig`] installed by `server_config_boot`.
pub fn runtime_ops() -> Option<&'static RuntimeOpsConfig> {
    RUNTIME_OPS.get()
}

// ---------- opt-in directional shadow gameplay ----------
//
// SERVER-DIRECTIONAL-SHADOW-GAMEPLAY: real 3D sun shadows — the same vector
// `client-port`'s GPU shadow map renders — feed spawn light, undead burning
// and crop growth. Strictly opt-in: `false` keeps every light, burn and grow
// path bit-exact Vanilla 1.21.1, and `sample_directional_shadow` answers
// without casting a single ray. Not a gamerule, so the vanilla gamerule
// table and its persistence stay untouched. Layers: `[server]
// directional_shadow_light` fills `MEGU_DIRECTIONAL_SHADOW_LIGHT` like every
// other server key, the environment wins, `server_config_boot` resolves the
// switch below while still single-threaded.

/// The runtime switch. An atomic, not a resolved `RuntimeOpsConfig` field, so
/// a live admin toggle can flip it without a reboot.
pub static DIRECTIONAL_SHADOW_LIGHT: AtomicBool = AtomicBool::new(false);

/// Whether the directional shadow gameplay lane is live right now.
pub fn directional_shadow_light_enabled() -> bool {
    DIRECTIONAL_SHADOW_LIGHT.load(Ordering::Relaxed)
}

/// The runtime admin toggle: flips the atomic the live probes read, no
/// reboot needed. `server_config_boot` resolves the boot value through it
/// and tests flip it directly.
pub fn directional_shadow_light_set(on: bool) {
    DIRECTIONAL_SHADOW_LIGHT.store(on, Ordering::Relaxed);
}

/// The feature config a probe builds per query: the live switch plus the
/// tuned defaults (`DirectionalShadowConfig::default` keeps every lane on so
/// the single switch is the whole policy).
pub fn directional_shadow_cfg() -> DirectionalShadowConfig {
    DirectionalShadowConfig {
        enabled: directional_shadow_light_enabled(),
        ..DirectionalShadowConfig::default()
    }
}

// ---------- opt-in unloaded-chunk catch-up ----------
//
// LAZY-CATCHUP: furnaces, crops and headless factories keep ticking while
// their chunk is unloaded, resolved in O(1) per due machine instead of a
// chunk-loader scan. Strictly opt-in: `false` keeps every unloaded-chunk
// path bit-exact Vanilla 1.21.1. Not a gamerule, so the vanilla gamerule
// table and its persistence stay untouched. Layers: `[server]
// lazy_catchup` fills `MEGU_LAZY_CATCHUP` like every other server key, the
// environment wins, `server_config_boot` resolves the switch below while
// still single-threaded.

/// The runtime switch. An atomic, not a resolved `RuntimeOpsConfig` field, so
/// a live admin toggle can flip it without a reboot.
pub static LAZY_CATCHUP_ENABLED: AtomicBool = AtomicBool::new(false);

/// Whether the unloaded-chunk catch-up lane is live right now.
pub fn lazy_catchup_enabled() -> bool {
    LAZY_CATCHUP_ENABLED.load(Ordering::Relaxed)
}

/// The runtime admin toggle: flips the atomic the live probes read, no
/// reboot needed. `server_config_boot` resolves the boot value through it
/// and tests flip it directly.
pub fn lazy_catchup_set(enabled: bool) {
    LAZY_CATCHUP_ENABLED.store(enabled, Ordering::Relaxed);
}

#[cfg(test)]
#[path = "server_config_tests.rs"]
mod server_config_tests_suite;
