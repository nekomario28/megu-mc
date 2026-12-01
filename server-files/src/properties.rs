//! `server.properties`: a Java `.properties` file kept losslessly, plus the
//! typed [`ServerProperties`] view with Vanilla's defaults.
//!
//! [`PropertiesFile`] follows `java.util.Properties.load` for what the files
//! actually contain: `#`/`!` comment lines, `=`/`:` (and bare whitespace)
//! separators, `\uXXXX`/`\n`/`\t`/`\\` escapes, and backslash-newline
//! continuation. What it keeps that `Properties` does not is the document
//! itself — comments, blanks, entry order and the original text of every
//! untouched entry — so a parse -> store round trip is byte-identical except
//! where the caller actually changed a value.
//!
//! A malformed `\uXXXX` escape is an error (Java's `IllegalArgumentException`),
//! never a silently repaired value.

use crate::atomic::write_atomic;
use std::borrow::Cow;
use std::fmt;
use std::io::{self, Read};
use std::path::Path;

/// The file's Vanilla name; [`ServerProperties::load_from`] and
/// [`ServerProperties::save_to`] take any path, but this is what a dedicated
/// server reads in its working directory.
pub const PROPERTIES_FILE: &str = "server.properties";

/// Maximum on-disk size accepted by the startup properties loader.
/// Unbounded user-supplied configuration must not exhaust server memory.
pub const MAX_PROPERTIES_BYTES: usize = 1024 * 1024;

/// A `\uXXXX` escape without four hex digits (Java's `Malformed \uxxxx
/// encoding.`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MalformedEscape {
    /// Byte offset inside the logical line being unescaped.
    pub offset: usize,
}

impl fmt::Display for MalformedEscape {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Malformed \\uxxxx encoding (offset {})", self.offset)
    }
}
impl std::error::Error for MalformedEscape {}

/// One physical-or-logical line of the document.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Line {
    /// A comment or blank line, emitted back exactly as read.
    Verbatim(String),
    /// A `key`/`value` pair. `raw` is the original logical line; `set`
    /// rewrites it, so untouched entries write back byte-identical.
    Entry {
        raw: String,
        key: String,
        value: String,
    },
}

/// A parsed `.properties` document: comment/blank/entry lines in file order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PropertiesFile {
    lines: Vec<Line>,
}

impl PropertiesFile {
    /// Parse text already decoded to UTF-8 (see [`Self::parse_bytes`] for the
    /// byte-level entry point with the ISO-8859-1 fallback).
    pub fn parse(text: &str) -> Result<Self, MalformedEscape> {
        let mut file = PropertiesFile::default();
        let physical = physical_lines(text);
        let mut i = 0;
        while i < physical.len() {
            let line = physical[i];
            i += 1;
            let trimmed = trim_leading_ws(line);
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('!') {
                file.lines.push(Line::Verbatim(line.to_owned()));
                continue;
            }
            // Join continuation lines: an odd run of trailing backslashes eats
            // one and pulls in the next line (whose leading whitespace Java
            // skips). `raw` keeps the untouched spelling when there is one
            // physical line; a joined entry emits its logical form.
            let mut logical = Cow::Borrowed(trimmed);
            let mut joined = false;
            while trailing_backslash_odd(&logical) {
                logical.to_mut().pop();
                joined = true;
                if i < physical.len() {
                    logical.to_mut().push_str(trim_leading_ws(physical[i]));
                    i += 1;
                } else {
                    break;
                }
            }
            let (key, value) = split_entry(&logical)?;
            let raw = if joined {
                logical.into_owned()
            } else {
                line.to_owned()
            };
            file.lines.push(Line::Entry { raw, key, value });
        }
        Ok(file)
    }

    /// Read `bytes` the way Vanilla's `Settings.loadFromFile` does: UTF-8
    /// first, ISO-8859-1 for the whole file when it is not.
    pub fn parse_bytes(bytes: &[u8]) -> Result<Self, MalformedEscape> {
        match std::str::from_utf8(bytes) {
            Ok(text) => Self::parse(text),
            Err(_) => Self::parse(&bytes.iter().map(|&b| char::from(b)).collect::<String>()),
        }
    }

    /// Load `path`; a missing file is an empty document, not an error.
    pub fn load_from(path: &Path) -> io::Result<Self> {
        let file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        // The extra byte distinguishes a full valid file from an oversized
        // one without reading an attacker-controlled amount into memory.
        let mut bytes = Vec::new();
        file.take((MAX_PROPERTIES_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_PROPERTIES_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "server.properties exceeds maximum size",
            ));
        }
        Self::parse_bytes(&bytes)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
    }

    /// Serialize the document. Untouched lines are emitted verbatim; edited
    /// and appended entries are written `escaped_key=escaped_value`. Always
    /// ends with a newline.
    pub fn render(&self) -> String {
        let mut out = String::new();
        for line in &self.lines {
            match line {
                Line::Verbatim(raw) => out.push_str(raw),
                Line::Entry { raw, .. } => out.push_str(raw),
            }
            out.push('\n');
        }
        out
    }

    /// Atomically write [`Self::render`] to `path`.
    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        write_atomic(path, self.render().as_bytes())
    }

    /// Value for `key`, if the document has one. On duplicates the last
    /// occurrence wins, as Java's `Hashtable.put` resolves them.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.lines.iter().rev().find_map(|line| match line {
            Line::Entry { key: k, value, .. } if k == key => Some(value.as_str()),
            _ => None,
        })
    }

    /// Set `key` in place (keeping its position) or append it; `true` when the
    /// stored value actually changed. Empty keys are refused: they can only be
    /// produced by a malformed file, and rewriting one would corrupt the line.
    pub fn set(&mut self, key: &str, value: &str) -> bool {
        if key.is_empty() {
            return false;
        }
        // Update the entry `get` resolves to (the last of any duplicates), so
        // a set always takes effect on the value callers read back.
        for line in self.lines.iter_mut().rev() {
            if let Line::Entry {
                raw,
                key: k,
                value: v,
            } = line
            {
                if k == key {
                    if v == value {
                        return false;
                    }
                    *v = value.to_owned();
                    *raw = format!("{}={}", escape_component(key, true), escape_component(value, false));
                    return true;
                }
            }
        }
        self.lines.push(Line::Entry {
            raw: format!("{}={}", escape_component(key, true), escape_component(value, false)),
            key: key.to_owned(),
            value: value.to_owned(),
        });
        true
    }

    /// Drop every entry named `key`; `true` when any went away.
    pub fn remove(&mut self, key: &str) -> bool {
        let before = self.lines.len();
        self.lines.retain(|line| !matches!(line, Line::Entry { key: k, .. } if k == key));
        before != self.lines.len()
    }

    /// Keys in document order (duplicates included, as the file has them).
    pub fn keys(&self) -> Vec<&str> {
        self.lines
            .iter()
            .filter_map(|line| match line {
                Line::Entry { key, .. } => Some(key.as_str()),
                _ => None,
            })
            .collect()
    }
}

/// `\r\n`, `\n` and bare `\r` all terminate a physical line.
fn physical_lines(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut lines = Vec::new();
    let (mut start, mut i) = (0usize, 0usize);
    while i < bytes.len() {
        match bytes[i] {
            b'\r' => {
                lines.push(&text[start..i]);
                i += 1;
                if bytes.get(i) == Some(&b'\n') {
                    i += 1;
                }
                start = i;
            }
            b'\n' => {
                lines.push(&text[start..i]);
                i += 1;
                start = i;
            }
            _ => i += 1,
        }
    }
    if start < bytes.len() {
        lines.push(&text[start..]);
    }
    lines
}

fn trim_leading_ws(s: &str) -> &str {
    s.trim_start_matches([' ', '\t', '\u{0c}'])
}

/// `true` when `s` ends in an odd run of backslashes: the line continues.
fn trailing_backslash_odd(s: &str) -> bool {
    s.bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 1
}

/// Split a logical line into its unescaped key and value, Java-style: the key
/// runs to the first unescaped `=`/`:` or whitespace, an optional separator
/// follows, and the remainder is the value (trailing whitespace kept, as Java
/// keeps it).
fn split_entry(line: &str) -> Result<(String, String), MalformedEscape> {
    let mut key_end = line.len();
    let mut value_start = line.len();
    let mut has_sep = false;
    let mut backslash = false;
    for (index, c) in line.char_indices() {
        if (c == '=' || c == ':') && !backslash {
            key_end = index;
            value_start = index + c.len_utf8();
            has_sep = true;
            break;
        } else if (c == ' ' || c == '\t' || c == '\u{0c}') && !backslash {
            key_end = index;
            value_start = index + c.len_utf8();
            break;
        }
        backslash = c == '\\' && !backslash;
    }
    while let Some(c) = line[value_start..].chars().next() {
        if c != ' ' && c != '\t' && c != '\u{0c}' {
            if !has_sep && (c == '=' || c == ':') {
                has_sep = true;
            } else {
                break;
            }
        }
        value_start += c.len_utf8();
    }
    Ok((unescape(&line[..key_end])?, unescape(&line[value_start..])?))
}

/// `loadConvert`: `\t` `\r` `\n` `\f` and `\uXXXX` produce the named
/// character; any other escaped character (including `\=`, `\:` and `\\`)
/// stands for itself. `\u` escapes decode as UTF-16 units so a surrogate pair
/// combines; a lone one reads as U+FFFD.
fn unescape(input: &str) -> Result<String, MalformedEscape> {
    if !input.contains('\\') {
        return Ok(input.to_owned());
    }
    fn flush(units: &mut Vec<u16>, out: &mut String) {
        if !units.is_empty() {
            out.extend(char::decode_utf16(units.drain(..)).map(|r| r.unwrap_or('\u{fffd}')));
        }
    }
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut units: Vec<u16> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '\\' {
            flush(&mut units, &mut out);
            out.push(chars[i]);
            i += 1;
            continue;
        }
        i += 1;
        match chars.get(i) {
            None => break, // a trailing lone backslash is dropped
            Some(&'u') => {
                if i + 4 >= chars.len() {
                    return Err(MalformedEscape { offset: i - 1 });
                }
                let mut unit: u16 = 0;
                for k in 1..=4 {
                    let d = chars[i + k]
                        .to_digit(16)
                        .ok_or(MalformedEscape { offset: i + k })?;
                    unit = unit * 16 + d as u16;
                }
                i += 5;
                units.push(unit);
                // A pending high surrogate waits for the next `\u`; anything
                // else completes the run (a lone low one reads as U+FFFD).
                if !(0xD800..0xDC00).contains(&unit) {
                    flush(&mut units, &mut out);
                }
            }
            Some(&c) => {
                i += 1;
                flush(&mut units, &mut out);
                out.push(match c {
                    't' => '\t',
                    'r' => '\r',
                    'n' => '\n',
                    'f' => '\u{0c}',
                    other => other,
                });
            }
        }
    }
    flush(&mut units, &mut out);
    Ok(out)
}

/// `saveConvert` for one key or value: `\`, the separators, `#`/`!`, control
/// characters and everything non-ASCII are escaped (`\uXXXX`, so the file
/// stays ASCII regardless of platform encoding). `escape_space` is Java's
/// key-side rule (every space); values escape only a leading space.
fn escape_component(s: &str, escape_space: bool) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for (index, unit) in s.encode_utf16().enumerate() {
        match unit {
            u if u == u16::from(b'\\') => out.push_str("\\\\"),
            0x20 => {
                if index == 0 || escape_space {
                    out.push('\\');
                }
                out.push(' ');
            }
            0x09 => out.push_str("\\t"),
            0x0a => out.push_str("\\n"),
            0x0d => out.push_str("\\r"),
            0x0c => out.push_str("\\f"),
            u if matches!(u, 0x3d | 0x3a | 0x23 | 0x21) => {
                out.push('\\');
                out.push(char::from(u as u8));
            }
            u if !(0x20..=0x7e).contains(&u) => out.push_str(&format!("\\u{u:04x}")),
            u => out.push(char::from_u32(u32::from(u)).unwrap_or('\u{fffd}')),
        }
    }
    out
}

// -------------------------------------------------------- typed server view

fn prop_bool(doc: &PropertiesFile, key: &str, default: bool) -> bool {
    doc.get(key)
        .map(|v| v.trim().eq_ignore_ascii_case("true"))
        .unwrap_or(default)
}

fn prop_str(doc: &PropertiesFile, key: &str, default: &str) -> String {
    doc.get(key)
        .filter(|v| !v.is_empty())
        .unwrap_or(default)
        .to_owned()
}

fn prop_u16(doc: &PropertiesFile, key: &str, default: u16) -> u16 {
    doc.get(key)
        .and_then(|v| v.trim().parse::<i64>().ok())
        .map(|n| n.clamp(0, u16::MAX as i64) as u16)
        .unwrap_or(default)
}

fn prop_i64(doc: &PropertiesFile, key: &str, default: i64) -> i64 {
    doc.get(key)
        .and_then(|v| v.trim().parse::<i64>().ok())
        .unwrap_or(default)
}

/// Vanilla's `Settings.get(String, String)`: a present key wins, empty
/// included. [`prop_str`] keeps the older Megu rule (an empty value reads as
/// the key being absent) because the accessors that shipped with it document
/// that behavior; the Vanilla 1.21.1 keys added here follow the file.
fn prop_text(doc: &PropertiesFile, key: &str, default: &str) -> String {
    doc.get(key)
        .map(|v| v.trim().to_owned())
        .unwrap_or_else(|| default.to_owned())
}

/// A comma-separated key (`initial-enabled-packs`), trimmed, empty entries
/// dropped; an absent key reads as `default` split the same way.
fn prop_list(doc: &PropertiesFile, key: &str, default: &str) -> Vec<String> {
    prop_text(doc, key, default)
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(str::to_owned)
        .collect()
}

// ------------------------------------------------- Vanilla 1.21.1 key schema
//
// Every key below is one `DedicatedServerProperties.<init>(Properties)` reads
// in the pinned Vanilla 1.21.1 `server.jar` (`javap -c apo`), with the default
// its bytecode pushes and the `Settings` accessor it reads through
// (`get(String, boolean)`, `get(String, int)`, `get(String, String)`), so the
// parser, the validation diagnostics, [`ServerProperties::fill_vanilla_defaults`]
// and the typed accessors all come from one table instead of three copies.

/// The value Vanilla 1.21.1's reader for a `server.properties` key expects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropertyKind {
    /// `Settings.get(String, boolean)` — `Boolean.parseBoolean`, so any spelling
    /// but `true` reads as `false` (Megu reports that instead of coercing it
    /// silently).
    Bool,
    /// `Settings.get(String, int)` — `Integer.parseInt`.
    Int,
    /// One of a fixed set of file spellings (`RegionFileVersion.get(String)`).
    Choice(&'static [&'static str]),
    /// `Settings.get(String, String)` — any text is valid.
    Str,
    /// A deprecated spelling of another key. Vanilla still reads it (with a
    /// warning naming the replacement) and never writes it back.
    Alias(&'static str),
    /// A key 1.21.1 still reads into a field nothing uses. Vanilla no longer
    /// honours it and never writes it back.
    Removed,
}

/// One `server.properties` key, its reader's type, Vanilla's default and — for
/// the keys Megu validates — the range it clamps to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VanillaPropertySpec {
    /// The key exactly as the file spells it (dots included: `rcon.port` is a
    /// single key, Java `Properties` has no sections).
    pub key: &'static str,
    /// The type Vanilla's reader for this key expects.
    pub kind: PropertyKind,
    /// Vanilla's default, spelled the way a first-boot file writes it.
    pub default: &'static str,
    /// Inclusive `(min, max)` range the typed accessor clamps to. Vanilla's
    /// own `DedicatedServerProperties` clamps only `max-world-size` (1…29999984,
    /// `Mth.clamp`) and `entity-broadcast-range-percentage` (10…1000); the two
    /// permission levels carry no bytecode clamp but are bounded here because
    /// Vanilla's command tree has no level above `PermissionLevel.ALL` (4).
    pub range: Option<(i64, i64)>,
}

/// The const-table constructor: keeps [`VANILLA_PROPERTY_SPECS`] one line per
/// key.
const fn spec(
    key: &'static str,
    kind: PropertyKind,
    default: &'static str,
    range: Option<(i64, i64)>,
) -> VanillaPropertySpec {
    VanillaPropertySpec {
        key,
        kind,
        default,
        range,
    }
}

/// The file spellings `RegionFileVersion` accepts. `gzip` is read-only in
/// Vanilla (`VERSION_GZIP` is registered with a null name), so these three are
/// the whole writable set.
const REGION_FILE_COMPRESSION_VALUES: &[&str] = &["deflate", "none", "lz4"];

/// Every `server.properties` key Vanilla 1.21.1 reads, in the order Vanilla's
/// own first-boot file lists them (alphabetical).
pub const VANILLA_PROPERTY_SPECS: &[VanillaPropertySpec] = &[
    spec("accepts-transfers", PropertyKind::Bool, "false", None),
    spec("allow-flight", PropertyKind::Bool, "false", None),
    spec("allow-nether", PropertyKind::Bool, "true", None),
    spec("announce-player-achievements", PropertyKind::Removed, "", None),
    spec("broadcast-console-to-ops", PropertyKind::Bool, "true", None),
    spec("broadcast-rcon-to-ops", PropertyKind::Bool, "true", None),
    spec("bug-report-link", PropertyKind::Str, "", None),
    spec("difficulty", PropertyKind::Str, "easy", None),
    spec("enable-command-block", PropertyKind::Bool, "false", None),
    spec("enable-jmx-monitoring", PropertyKind::Bool, "false", None),
    spec("enable-query", PropertyKind::Bool, "false", None),
    spec("enable-rcon", PropertyKind::Bool, "false", None),
    spec("enable-status", PropertyKind::Bool, "true", None),
    // Vanilla's own default; `ServerProperties::enforce_secure_profile` keeps
    // Megu's absent-key default at `false` on purpose (see that accessor).
    spec("enforce-secure-profile", PropertyKind::Bool, "true", None),
    spec("enforce-whitelist", PropertyKind::Bool, "false", None),
    spec(
        "entity-broadcast-range-percentage",
        PropertyKind::Int,
        "100",
        Some((10, 1000)),
    ),
    spec("force-gamemode", PropertyKind::Bool, "false", None),
    spec(
        "function-permission-level",
        PropertyKind::Int,
        "2",
        Some((1, 4)),
    ),
    spec("gamemode", PropertyKind::Str, "survival", None),
    spec("generate-structures", PropertyKind::Bool, "true", None),
    spec("generator-settings", PropertyKind::Str, "{}", None),
    spec("hardcore", PropertyKind::Bool, "false", None),
    spec("hide-online-players", PropertyKind::Bool, "false", None),
    spec("initial-disabled-packs", PropertyKind::Str, "", None),
    spec("initial-enabled-packs", PropertyKind::Str, "vanilla", None),
    spec("level-name", PropertyKind::Str, "world", None),
    spec("level-seed", PropertyKind::Str, "", None),
    spec("level-type", PropertyKind::Str, "minecraft:normal", None),
    spec("log-ips", PropertyKind::Bool, "true", None),
    spec("max-chained-neighbor-updates", PropertyKind::Int, "1000000", None),
    spec("max-players", PropertyKind::Int, "20", None),
    // `TimeUnit.MINUTES.toMillis(1L)` in the constructor: 60000 ms. Negative
    // disables the watchdog entirely, as Vanilla treats any value <= 0.
    spec("max-tick-time", PropertyKind::Int, "60000", None),
    spec(
        "max-world-size",
        PropertyKind::Int,
        "29999984",
        Some((1, 29_999_984)),
    ),
    spec("motd", PropertyKind::Str, "A Minecraft Server", None),
    spec("network-compression-threshold", PropertyKind::Int, "256", None),
    spec("online-mode", PropertyKind::Bool, "true", None),
    spec("op-permission-level", PropertyKind::Int, "4", Some((1, 4))),
    spec("player-idle-timeout", PropertyKind::Int, "0", None),
    spec("prevent-proxy-connections", PropertyKind::Bool, "false", None),
    spec("pvp", PropertyKind::Bool, "true", None),
    spec("query.port", PropertyKind::Int, "25565", None),
    spec("rate-limit", PropertyKind::Int, "0", None),
    spec("rcon.password", PropertyKind::Str, "", None),
    spec("rcon.port", PropertyKind::Int, "25575", None),
    spec(
        "region-file-compression",
        PropertyKind::Choice(REGION_FILE_COMPRESSION_VALUES),
        "deflate",
        None,
    ),
    spec("require-resource-pack", PropertyKind::Bool, "false", None),
    spec("resource-pack", PropertyKind::Str, "", None),
    // Deprecated alias of `resource-pack-sha1`: 1.21.1 still honours it and logs
    // "resource-pack-hash is deprecated. Please use resource-pack-sha1 instead."
    spec(
        "resource-pack-hash",
        PropertyKind::Alias("resource-pack-sha1"),
        "",
        None,
    ),
    spec("resource-pack-id", PropertyKind::Str, "", None),
    spec("resource-pack-prompt", PropertyKind::Str, "", None),
    spec("resource-pack-sha1", PropertyKind::Str, "", None),
    spec("server-ip", PropertyKind::Str, "", None),
    spec("server-port", PropertyKind::Int, "25565", None),
    spec("simulation-distance", PropertyKind::Int, "10", None),
    spec("spawn-animals", PropertyKind::Bool, "true", None),
    spec("spawn-monsters", PropertyKind::Bool, "true", None),
    spec("spawn-npcs", PropertyKind::Bool, "true", None),
    // Vanilla pushes 16 and never clamps it; `<= 0` turns spawn protection off
    // (`ServerGamePacketListenerImpl.isBlockProtected` short-circuits).
    spec("spawn-protection", PropertyKind::Int, "16", None),
    spec("sync-chunk-writes", PropertyKind::Bool, "true", None),
    spec("text-filtering-config", PropertyKind::Str, "", None),
    spec("use-native-transport", PropertyKind::Bool, "true", None),
    spec("view-distance", PropertyKind::Int, "10", None),
    spec("white-list", PropertyKind::Bool, "false", None),
];

/// `server.properties` keys Megu defines itself (the fair-play policy in
/// [`ServerFairPlayPolicy`]). They are recognized so a dropped-in file is not
/// reported as carrying unknown keys.
pub const MEGU_PROPERTY_KEYS: &[&str] = &[
    "allow-cave-map",
    "allow-mob-radar",
    "allow-waypoint-teleport",
    "minimap-mode",
    "player-radar-scope",
];

/// The schema entry for `key`, when Vanilla 1.21.1 reads that key.
pub fn vanilla_property_spec(key: &str) -> Option<&'static VanillaPropertySpec> {
    VANILLA_PROPERTY_SPECS.iter().find(|spec| spec.key == key)
}

/// `true` when `key` belongs to the Vanilla 1.21.1 schema or to Megu's own
/// keys — i.e. when the file spelling is not a typo.
pub fn is_known_property_key(key: &str) -> bool {
    vanilla_property_spec(key).is_some() || MEGU_PROPERTY_KEYS.contains(&key)
}

/// `function-permission-level` clamp (`1…=4`): the level `/function` runs at.
/// Vanilla's `DedicatedServerProperties` reads the raw integer; the bound is
/// Megu's, because no Vanilla permission level exceeds `PermissionLevel.ALL`.
pub fn clamp_function_permission_level(level: i64) -> i64 {
    level.clamp(1, 4)
}

/// `max-world-size` clamp, exactly Vanilla's `Mth.clamp(value, 1, 29999984)`.
pub fn clamp_max_world_size(size: i64) -> i64 {
    size.clamp(1, 29_999_984)
}

/// `entity-broadcast-range-percentage` clamp, exactly Vanilla's
/// `Mth.clamp(value, 10, 1000)`.
pub fn clamp_entity_broadcast_range_percentage(percent: i64) -> i64 {
    percent.clamp(10, 1000)
}

impl VanillaPropertySpec {
    /// `true` when `value` (trimmed, as the file spells it) is one the reader
    /// for this key accepts.
    fn accepts(&self, value: &str) -> bool {
        match self.kind {
            PropertyKind::Bool => parse_bool(value).is_some(),
            PropertyKind::Int => value.parse::<i64>().is_ok(),
            PropertyKind::Choice(allowed) => allowed.contains(&value),
            PropertyKind::Str | PropertyKind::Alias(_) => true,
            PropertyKind::Removed => false,
        }
    }

    /// What the reader is willing to accept, for a diagnostic message.
    fn expectation(&self) -> String {
        match self.kind {
            PropertyKind::Bool => "`true` or `false`".to_owned(),
            PropertyKind::Int => match self.range {
                Some((min, max)) => format!("an integer within {min}..={max}"),
                None => "an integer".to_owned(),
            },
            PropertyKind::Choice(allowed) => format!("one of {}", allowed.join(", ")),
            PropertyKind::Str => "any text".to_owned(),
            PropertyKind::Alias(canonical) => {
                format!("any text (deprecated: use `{canonical}` instead)")
            }
            PropertyKind::Removed => "no value (removed from Vanilla)".to_owned(),
        }
    }
}

/// `region-file-compression` (Vanilla `RegionFileVersion`): the codec a region
/// file is compressed with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RegionFileCompression {
    /// `deflate` — Vanilla's default (`VERSION_DEFLATE`, id 2).
    #[default]
    Deflate,
    /// `none` — stored uncompressed (`VERSION_NONE`, id 3).
    Uncompressed,
    /// `lz4` (`VERSION_LZ4`, id 4).
    Lz4,
}

impl RegionFileCompression {
    /// The `server.properties` spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Deflate => "deflate",
            Self::Uncompressed => "none",
            Self::Lz4 => "lz4",
        }
    }

    /// The exact [`Self::as_str`] spellings — `RegionFileVersion.get` is
    /// case-sensitive and has no fallback, so an unrecognized spelling is
    /// `None`, never the default.
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "deflate" => Some(Self::Deflate),
            "none" => Some(Self::Uncompressed),
            "lz4" => Some(Self::Lz4),
            _ => None,
        }
    }
}

/// `true`/`false` exactly as `Boolean.parseBoolean` reads them (ASCII
/// case-insensitive); anything else is `None`.
fn parse_bool(value: &str) -> Option<bool> {
    if value.eq_ignore_ascii_case("true") {
        Some(true)
    } else if value.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

/// `true` for 40 hexadecimal digits — the shape Vanilla's
/// `^[a-fA-F0-9]{40}$` check accepts for `resource-pack-sha1`.
fn is_sha1_hex(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `true` for the canonical `8-4-4-4-12` UUID spelling
/// `UUID.fromString` accepts for `resource-pack-id`.
fn is_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                *byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

/// A recognized `server.properties` key whose value Megu cannot use as the
/// file spells it. [`ServerProperties::diagnostics`] reports these so an
/// operator sees why a setting did nothing instead of the parser silently
/// substituting the default.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PropertyDiagnostic {
    /// The key as the file spells it.
    pub key: String,
    /// The offending value.
    pub value: String,
    /// What Vanilla's reader for the key accepts / what the key now means.
    pub expected: String,
    /// The effective value Megu uses instead.
    pub using: String,
}

impl fmt::Display for PropertyDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "`{}={}`: expected {}, using {}",
            self.key, self.value, self.expected, self.using
        )
    }
}

// -------------------------------------------------------- fair-play policy

/// `minimap-mode`: how much minimap/world-map mods may do on this server.
///
/// Default-permissive by contract — a file that omits the key reads as
/// [`MinimapMode::Unrestricted`], so no map feature is ever locked unless an
/// operator opts in. An unrecognized value fails *closed* to
/// [`MinimapMode::Disabled`] rather than silently permitting everything.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MinimapMode {
    /// Map mods run with every feature enabled (the default).
    #[default]
    Unrestricted,
    /// Maps run, gated by the server's `allow-*` restriction keys.
    FairPlay,
    /// No minimap/world-map features at all.
    Disabled,
}

impl MinimapMode {
    /// The `server.properties` spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unrestricted => "unrestricted",
            Self::FairPlay => "fair_play",
            Self::Disabled => "disabled",
        }
    }

    /// The exact [`Self::as_str`] spellings (ASCII-case-insensitive,
    /// surrounding whitespace tolerated); anything else is `None` — an
    /// unrecognized restriction is never silently accepted.
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "unrestricted" => Self::Unrestricted,
            "fair_play" => Self::FairPlay,
            "disabled" => Self::Disabled,
            _ => return None,
        })
    }
}

/// `player-radar-scope`: who may appear on a player's map radar.
///
/// Like [`MinimapMode`], absent reads as the permissive default
/// [`PlayerRadarScope::All`] and an unrecognized value fails closed to
/// [`PlayerRadarScope::None`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlayerRadarScope {
    /// Every player is visible on every radar (the default).
    #[default]
    All,
    /// Self, operators, and party members / allied parties only.
    PartyOnly,
    /// Self and operators only — nobody else appears on the radar.
    None,
}

impl PlayerRadarScope {
    /// The `server.properties` spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::PartyOnly => "party_only",
            Self::None => "none",
        }
    }

    /// The exact [`Self::as_str`] spellings (ASCII-case-insensitive,
    /// surrounding whitespace tolerated); anything else is `None`.
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "all" => Self::All,
            "party_only" => Self::PartyOnly,
            "none" => Self::None,
            _ => return None,
        })
    }
}

/// The granular map fair-play policy read from `server.properties`.
///
/// Every switch is strictly opt-in: [`Default`] is the fully permissive
/// policy — unrestricted mode, cave map and mob radar allowed, every player
/// on the radar, waypoint teleports allowed — so a file that omits the keys
/// (including every file written before they existed) changes nothing for
/// players. An operator can opt into just `"minimap ON + party-only radar"`
/// or lock every feature down.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServerFairPlayPolicy {
    /// `minimap-mode` (default [`MinimapMode::Unrestricted`]).
    pub minimap_mode: MinimapMode,
    /// `allow-cave-map` (default `true`): cave-map rendering may run.
    pub allow_cave_map: bool,
    /// `allow-mob-radar` (default `true`): entity/mob radar may run.
    pub allow_mob_radar: bool,
    /// `player-radar-scope` (default [`PlayerRadarScope::All`]).
    pub player_radar_scope: PlayerRadarScope,
    /// `allow-waypoint-teleport` (default `true`): world-map waypoint
    /// teleports may run.
    pub allow_waypoint_teleport: bool,
}

impl Default for ServerFairPlayPolicy {
    /// The fully permissive policy — every map feature allowed, every
    /// player on the radar. Non-negotiable: nothing here may ever default
    /// to a restriction.
    fn default() -> Self {
        Self {
            minimap_mode: MinimapMode::Unrestricted,
            allow_cave_map: true,
            allow_mob_radar: true,
            player_radar_scope: PlayerRadarScope::All,
            allow_waypoint_teleport: true,
        }
    }
}

/// Radar visibility under `policy`: whether `viewer_uuid`'s map may show
/// `target_uuid`. `are_party_or_allies` carries the claims engine's
/// party/ally verdict for the pair — see [`players_are_party_or_allies`] —
/// and `viewer_is_op` the operator bypass. A player always sees themself,
/// and operators always see everyone, in every scope.
/// [`MinimapMode::Disabled`] is a map-feature concern, not a radar filter,
/// so it plays no part here.
pub fn can_see_player_on_radar(
    policy: &ServerFairPlayPolicy,
    viewer_uuid: &str,
    target_uuid: &str,
    are_party_or_allies: bool,
    viewer_is_op: bool,
) -> bool {
    if viewer_uuid == target_uuid || viewer_is_op {
        return true;
    }
    match policy.player_radar_scope {
        PlayerRadarScope::All => true,
        PlayerRadarScope::PartyOnly => are_party_or_allies,
        PlayerRadarScope::None => false,
    }
}

/// The `are_party_or_allies` input [`can_see_player_on_radar`] expects,
/// computed from the claims engine's public party data: the two players are
/// in the same party, or either one's party declared the other's an ally —
/// the symmetric alliance rule [`crate::claims::ClaimsWorld`] applies to
/// claim access.
pub fn players_are_party_or_allies(
    world: &crate::claims::ClaimsWorld,
    viewer_uuid: &str,
    target_uuid: &str,
) -> bool {
    let (Some(viewer), Some(target)) = (
        world.party_of(viewer_uuid),
        world.party_of(target_uuid),
    ) else {
        return false;
    };
    viewer.id == target.id
        || viewer.allies.contains(&target.id)
        || target.allies.contains(&viewer.id)
}

/// Typed `server.properties`: every accessor returns the file's value or the
/// Vanilla default, and the matching setter writes it back into the document.
/// Unknown keys are untouched — [`Self::doc`] exposes them.
#[derive(Clone, Default)]
pub struct ServerProperties {
    doc: PropertiesFile,
}

impl ServerProperties {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn parse(text: &str) -> Result<Self, MalformedEscape> {
        Ok(Self {
            doc: PropertiesFile::parse(text)?,
        })
    }

    /// Load `path` (typically `dir.join(PROPERTIES_FILE)`); a missing file is
    /// the defaults.
    pub fn load_from(path: &Path) -> io::Result<Self> {
        Ok(Self {
            doc: PropertiesFile::load_from(path)?,
        })
    }

    /// Atomically write the document to `path`.
    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        self.doc.save_to(path)
    }

    /// The underlying document (unknown keys included).
    pub fn doc(&self) -> &PropertiesFile {
        &self.doc
    }
    pub fn doc_mut(&mut self) -> &mut PropertiesFile {
        &mut self.doc
    }

    pub fn server_port(&self) -> u16 {
        prop_u16(&self.doc, "server-port", 25565)
    }
    pub fn set_server_port(&mut self, port: u16) {
        self.doc.set("server-port", &port.to_string());
    }

    /// Vanilla default: `A Minecraft Server`.
    pub fn motd(&self) -> String {
        prop_str(&self.doc, "motd", "A Minecraft Server")
    }
    pub fn set_motd(&mut self, motd: &str) {
        self.doc.set("motd", motd);
    }

    pub fn max_players(&self) -> i64 {
        prop_i64(&self.doc, "max-players", 20)
    }
    pub fn set_max_players(&mut self, max_players: i64) {
        self.doc.set("max-players", &max_players.to_string());
    }

    /// Vanilla default `true`: authentication on unless the file says
    /// otherwise. [`Self::set_online_mode`] is the explicit override.
    pub fn online_mode(&self) -> bool {
        prop_bool(&self.doc, "online-mode", true)
    }
    pub fn set_online_mode(&mut self, online: bool) {
        self.doc.set("online-mode", if online { "true" } else { "false" });
    }

    pub fn white_list(&self) -> bool {
        prop_bool(&self.doc, "white-list", false)
    }
    pub fn set_white_list(&mut self, enabled: bool) {
        self.doc.set("white-list", if enabled { "true" } else { "false" });
    }

    /// `enforce-whitelist`: when `white-list` is on, kick players who get
    /// removed from it. Vanilla default `false`.
    pub fn enforce_whitelist(&self) -> bool {
        prop_bool(&self.doc, "enforce-whitelist", false)
    }
    pub fn set_enforce_whitelist(&mut self, enabled: bool) {
        self.doc
            .set("enforce-whitelist", if enabled { "true" } else { "false" });
    }

    pub fn view_distance(&self) -> i64 {
        prop_i64(&self.doc, "view-distance", 10)
    }
    pub fn set_view_distance(&mut self, distance: i64) {
        self.doc.set("view-distance", &distance.to_string());
    }

    pub fn simulation_distance(&self) -> i64 {
        prop_i64(&self.doc, "simulation-distance", 10)
    }
    pub fn set_simulation_distance(&mut self, distance: i64) {
        self.doc.set("simulation-distance", &distance.to_string());
    }

    /// `level-seed`; empty means a random seed, as Vanilla treats it.
    pub fn level_seed(&self) -> String {
        prop_str(&self.doc, "level-seed", "")
    }
    pub fn set_level_seed(&mut self, seed: &str) {
        self.doc.set("level-seed", seed);
    }

    pub fn level_name(&self) -> String {
        prop_str(&self.doc, "level-name", "world")
    }
    pub fn set_level_name(&mut self, name: &str) {
        self.doc.set("level-name", name);
    }

    /// `difficulty` as the file writes it (`peaceful`/`easy`/`normal`/`hard`
    /// or the legacy numeric); Vanilla default `easy`.
    pub fn difficulty(&self) -> String {
        prop_str(&self.doc, "difficulty", "easy")
    }
    pub fn set_difficulty(&mut self, difficulty: &str) {
        self.doc.set("difficulty", difficulty);
    }

    /// `gamemode` as the file writes it; Vanilla default `survival`.
    pub fn gamemode(&self) -> String {
        prop_str(&self.doc, "gamemode", "survival")
    }
    pub fn set_gamemode(&mut self, gamemode: &str) {
        self.doc.set("gamemode", gamemode);
    }

    pub fn pvp(&self) -> bool {
        prop_bool(&self.doc, "pvp", true)
    }
    pub fn set_pvp(&mut self, pvp: bool) {
        self.doc.set("pvp", if pvp { "true" } else { "false" });
    }

    pub fn enable_rcon(&self) -> bool {
        prop_bool(&self.doc, "enable-rcon", false)
    }
    pub fn set_enable_rcon(&mut self, enabled: bool) {
        self.doc.set("enable-rcon", if enabled { "true" } else { "false" });
    }

    pub fn rcon_port(&self) -> u16 {
        prop_u16(&self.doc, "rcon.port", 25575)
    }
    pub fn set_rcon_port(&mut self, port: u16) {
        self.doc.set("rcon.port", &port.to_string());
    }

    /// `rcon.password`, empty when unset — never log it; [`fmt::Debug`] for
    /// this struct redacts it as `[REDACTED]`.
    pub fn rcon_password(&self) -> String {
        self.doc.get("rcon.password").unwrap_or("").to_owned()
    }
    pub fn set_rcon_password(&mut self, password: &str) {
        self.doc.set("rcon.password", password);
    }

    /// `network-compression-threshold`; Vanilla default `256`.
    pub fn network_compression_threshold(&self) -> i64 {
        prop_i64(&self.doc, "network-compression-threshold", 256)
    }
    pub fn set_network_compression_threshold(&mut self, threshold: i64) {
        self.doc
            .set("network-compression-threshold", &threshold.to_string());
    }

    /// `enable-query`: the opt-in GS4 UDP query responder; Vanilla default
    /// `false`.
    pub fn enable_query(&self) -> bool {
        prop_bool(&self.doc, "enable-query", false)
    }
    pub fn set_enable_query(&mut self, enabled: bool) {
        self.doc
            .set("enable-query", if enabled { "true" } else { "false" });
    }

    /// `query.port`: the GS4 responder's UDP port; Vanilla's default is the
    /// game port itself, so this follows [`Self::server_port`].
    pub fn query_port(&self) -> u16 {
        prop_u16(&self.doc, "query.port", self.server_port())
    }
    pub fn set_query_port(&mut self, port: u16) {
        self.doc.set("query.port", &port.to_string());
    }

    /// `enforce-secure-profile`: require Mojang-signed chat profiles.
    /// Default `false` — an absent key must not flip chat enforcement on for
    /// a server that never asked for it.
    pub fn enforce_secure_profile(&self) -> bool {
        prop_bool(&self.doc, "enforce-secure-profile", false)
    }
    pub fn set_enforce_secure_profile(&mut self, enabled: bool) {
        self.doc.set(
            "enforce-secure-profile",
            if enabled { "true" } else { "false" },
        );
    }

    // --------------------------------------- Vanilla 1.21.1 gameplay gates
    //
    // These are the keys a dedicated server silently ignored in Megu: the
    // file accepted them (they are Vanilla keys) but nothing read them.

    /// `spawn-protection` (Vanilla `spawnProtection`, default `16`): the
    /// half-width, in blocks, of the spawn area ordinary players may not edit.
    /// Vanilla never clamps it and `<= 0` disables spawn protection
    /// (`ServerGamePacketListenerImpl.isBlockProtected` short-circuits).
    pub fn spawn_protection(&self) -> i64 {
        prop_i64(&self.doc, "spawn-protection", 16)
    }
    pub fn set_spawn_protection(&mut self, radius: i64) {
        self.doc.set("spawn-protection", &radius.to_string());
    }

    /// `force-gamemode` (default `false`): re-apply [`Self::gamemode`] on every
    /// join instead of only for a player the world has never seen.
    pub fn force_gamemode(&self) -> bool {
        prop_bool(&self.doc, "force-gamemode", false)
    }
    pub fn set_force_gamemode(&mut self, force: bool) {
        self.set_bool("force-gamemode", force);
    }

    /// `allow-nether` (default `true`): nether portals may carry players.
    pub fn allow_nether(&self) -> bool {
        prop_bool(&self.doc, "allow-nether", true)
    }
    pub fn set_allow_nether(&mut self, allow: bool) {
        self.set_bool("allow-nether", allow);
    }

    /// `spawn-monsters` (default `true`): hostile natural spawning.
    pub fn spawn_monsters(&self) -> bool {
        prop_bool(&self.doc, "spawn-monsters", true)
    }
    pub fn set_spawn_monsters(&mut self, spawn: bool) {
        self.set_bool("spawn-monsters", spawn);
    }

    /// `spawn-animals` (default `true`): passive natural spawning.
    pub fn spawn_animals(&self) -> bool {
        prop_bool(&self.doc, "spawn-animals", true)
    }
    pub fn set_spawn_animals(&mut self, spawn: bool) {
        self.set_bool("spawn-animals", spawn);
    }

    /// `spawn-npcs` (default `true`): villager and other NPC spawning.
    pub fn spawn_npcs(&self) -> bool {
        prop_bool(&self.doc, "spawn-npcs", true)
    }
    pub fn set_spawn_npcs(&mut self, spawn: bool) {
        self.set_bool("spawn-npcs", spawn);
    }

    /// `hide-online-players` (default `false`): the status reply and `/list`
    /// carry no player sample.
    pub fn hide_online_players(&self) -> bool {
        prop_bool(&self.doc, "hide-online-players", false)
    }
    pub fn set_hide_online_players(&mut self, hide: bool) {
        self.set_bool("hide-online-players", hide);
    }

    /// `enable-status` (default `true`): answer server-list pings at all.
    pub fn enable_status(&self) -> bool {
        prop_bool(&self.doc, "enable-status", true)
    }
    pub fn set_enable_status(&mut self, enabled: bool) {
        self.set_bool("enable-status", enabled);
    }

    /// `log-ips` (default `true`): log the address a player joined from.
    pub fn log_ips(&self) -> bool {
        prop_bool(&self.doc, "log-ips", true)
    }
    pub fn set_log_ips(&mut self, log: bool) {
        self.set_bool("log-ips", log);
    }

    /// `prevent-proxy-connections` (default `false`): reject a client whose
    /// authentication address differs from the address it connected from.
    pub fn prevent_proxy_connections(&self) -> bool {
        prop_bool(&self.doc, "prevent-proxy-connections", false)
    }
    pub fn set_prevent_proxy_connections(&mut self, prevent: bool) {
        self.set_bool("prevent-proxy-connections", prevent);
    }

    // ------------------------------------------ Vanilla 1.21.1 limits

    /// `function-permission-level` (Vanilla default `2`): the permission level
    /// `/function` runs at, clamped to Vanilla's highest level (4) and its
    /// lowest (1) — see [`clamp_function_permission_level`].
    pub fn function_permission_level(&self) -> i64 {
        clamp_function_permission_level(prop_i64(&self.doc, "function-permission-level", 2))
    }
    pub fn set_function_permission_level(&mut self, level: i64) {
        self.doc.set(
            "function-permission-level",
            &clamp_function_permission_level(level).to_string(),
        );
    }

    /// `rate-limit` (Vanilla `rateLimitPacketsPerSecond`, default `0`): packets
    /// per second one connection may send before it is throttled; `0` (or any
    /// value `<= 0`) leaves the limiter off, as Vanilla does.
    pub fn rate_limit(&self) -> i64 {
        prop_i64(&self.doc, "rate-limit", 0)
    }
    pub fn set_rate_limit(&mut self, packets_per_second: i64) {
        self.doc
            .set("rate-limit", &packets_per_second.to_string());
    }

    /// `max-world-size` (default `29999984`), clamped exactly as Vanilla's
    /// `Mth.clamp(value, 1, 29999984)` — the world border radius ceiling.
    pub fn max_world_size(&self) -> i64 {
        clamp_max_world_size(prop_i64(&self.doc, "max-world-size", 29_999_984))
    }
    pub fn set_max_world_size(&mut self, size: i64) {
        self.doc
            .set("max-world-size", &clamp_max_world_size(size).to_string());
    }

    /// `entity-broadcast-range-percentage` (default `100`), clamped exactly as
    /// Vanilla's `Mth.clamp(value, 10, 1000)`: the percentage of the
    /// view-distance tracking range entities sync at.
    pub fn entity_broadcast_range_percentage(&self) -> i64 {
        clamp_entity_broadcast_range_percentage(prop_i64(
            &self.doc,
            "entity-broadcast-range-percentage",
            100,
        ))
    }
    pub fn set_entity_broadcast_range_percentage(&mut self, percent: i64) {
        self.doc.set(
            "entity-broadcast-range-percentage",
            &clamp_entity_broadcast_range_percentage(percent).to_string(),
        );
    }

    /// `max-tick-time` (default `60000` ms, `TimeUnit.MINUTES.toMillis(1)`): the
    /// watchdog's single-tick budget. Vanilla stops watching at `<= 0`.
    pub fn max_tick_time(&self) -> i64 {
        prop_i64(&self.doc, "max-tick-time", 60_000)
    }
    pub fn set_max_tick_time(&mut self, millis: i64) {
        self.doc.set("max-tick-time", &millis.to_string());
    }

    /// `max-chained-neighbor-updates` (default `1000000`): how many chained
    /// block updates one edit may trigger before Vanilla stops the cascade.
    pub fn max_chained_neighbor_updates(&self) -> i64 {
        prop_i64(&self.doc, "max-chained-neighbor-updates", 1_000_000)
    }
    pub fn set_max_chained_neighbor_updates(&mut self, updates: i64) {
        self.doc
            .set("max-chained-neighbor-updates", &updates.to_string());
    }

    /// `player-idle-timeout` (default `0` minutes, i.e. never kick).
    pub fn player_idle_timeout(&self) -> i64 {
        prop_i64(&self.doc, "player-idle-timeout", 0)
    }
    pub fn set_player_idle_timeout(&mut self, minutes: i64) {
        self.doc
            .set("player-idle-timeout", &minutes.to_string());
    }

    // ---------------------------------- Vanilla 1.21.1 admin / world keys

    /// `hardcore` (default `false`): one life, spectators on death.
    pub fn hardcore(&self) -> bool {
        prop_bool(&self.doc, "hardcore", false)
    }

    /// `allow-flight` (default `false`): keep survival/adventure players who
    /// hover airborne instead of kicking them.
    pub fn allow_flight(&self) -> bool {
        prop_bool(&self.doc, "allow-flight", false)
    }

    /// `enable-command-block` (default `false`).
    pub fn enable_command_block(&self) -> bool {
        prop_bool(&self.doc, "enable-command-block", false)
    }

    /// `op-permission-level` (default `4`, clamped `1..=4`): the level a fresh
    /// `/op` grants.
    pub fn op_permission_level(&self) -> i64 {
        prop_i64(&self.doc, "op-permission-level", 4).clamp(1, 4)
    }

    /// `accepts-transfers` (default `false`): accept a `Transfer` packet from
    /// another server.
    pub fn accepts_transfers(&self) -> bool {
        prop_bool(&self.doc, "accepts-transfers", false)
    }

    /// `generate-structures` (default `true`): only chooses what a *new* world
    /// generates; an existing save's level data wins.
    pub fn generate_structures(&self) -> bool {
        prop_bool(&self.doc, "generate-structures", true)
    }

    /// `sync-chunk-writes` (default `true`): flush region writes before the
    /// write returns.
    pub fn sync_chunk_writes(&self) -> bool {
        prop_bool(&self.doc, "sync-chunk-writes", true)
    }

    /// `use-native-transport` (default `true`): `epoll`/`kqueue` socket
    /// transport on Linux.
    pub fn use_native_transport(&self) -> bool {
        prop_bool(&self.doc, "use-native-transport", true)
    }

    /// `enable-jmx-monitoring` (default `false`).
    pub fn enable_jmx_monitoring(&self) -> bool {
        prop_bool(&self.doc, "enable-jmx-monitoring", false)
    }

    /// `broadcast-rcon-to-ops` (default `true`): operator chat sees RCON.
    pub fn broadcast_rcon_to_ops(&self) -> bool {
        prop_bool(&self.doc, "broadcast-rcon-to-ops", true)
    }

    /// `broadcast-console-to-ops` (default `true`): operator chat sees console
    /// commands.
    pub fn broadcast_console_to_ops(&self) -> bool {
        prop_bool(&self.doc, "broadcast-console-to-ops", true)
    }

    /// `bug-report-link` (default empty): the URL the client's bug-report
    /// screen submits to; empty turns the screen off.
    pub fn bug_report_link(&self) -> String {
        prop_text(&self.doc, "bug-report-link", "")
    }

    /// `text-filtering-config` (default empty): the chat-filtering service
    /// config blob Vanilla forwards to clients; empty disables filtering.
    pub fn text_filtering_config(&self) -> String {
        prop_text(&self.doc, "text-filtering-config", "")
    }

    /// `region-file-compression` (default `deflate`), an unrecognized spelling
    /// reading as [`RegionFileCompression::Deflate`] — Vanilla logs the bad
    /// value and keeps writing deflate.
    pub fn region_file_compression(&self) -> RegionFileCompression {
        self.doc
            .get("region-file-compression")
            .and_then(RegionFileCompression::parse)
            .unwrap_or_default()
    }
    pub fn set_region_file_compression(&mut self, compression: RegionFileCompression) {
        self.doc
            .set("region-file-compression", compression.as_str());
    }

    /// `announce-player-achievements`: 1.21.1 still reads it into a field
    /// nothing uses and never writes it back. `Some` when the file still
    /// carries a readable value, so a caller can tell the operator.
    pub fn announce_player_achievements(&self) -> Option<bool> {
        self.doc
            .get("announce-player-achievements")
            .and_then(|v| parse_bool(v.trim()))
    }

    /// `level-type` (default `minecraft:normal`): only chooses a *new* world's
    /// generator; an existing save's level data wins.
    pub fn level_type(&self) -> String {
        prop_text(&self.doc, "level-type", "minecraft:normal")
    }
    pub fn set_level_type(&mut self, level_type: &str) {
        self.doc.set("level-type", level_type);
    }

    /// `generator-settings` (default `{}`): the flat generator's settings JSON,
    /// again only for a new world.
    pub fn generator_settings(&self) -> String {
        prop_text(&self.doc, "generator-settings", "{}")
    }

    /// `resource-pack` (default empty): the pack URL clients download.
    pub fn resource_pack(&self) -> String {
        prop_text(&self.doc, "resource-pack", "")
    }

    /// `resource-pack-id` (default empty): the pack's UUID, so a client can
    /// tell two packs at one URL apart.
    pub fn resource_pack_id(&self) -> String {
        prop_text(&self.doc, "resource-pack-id", "")
    }

    /// `resource-pack-sha1` (default empty): the pack's SHA-1. The deprecated
    /// `resource-pack-hash` still stands in when `resource-pack-sha1` is empty,
    /// exactly as 1.21.1 resolves the pair (it logs the deprecation and uses
    /// the hash); see [`Self::diagnostics`] for the report.
    pub fn resource_pack_sha1(&self) -> String {
        let sha1 = prop_text(&self.doc, "resource-pack-sha1", "");
        if !sha1.is_empty() {
            return sha1;
        }
        prop_text(&self.doc, "resource-pack-hash", "")
    }

    /// `resource-pack-prompt` (default empty): the JSON chat component the
    /// prompt shows instead of Vanilla's default text.
    pub fn resource_pack_prompt(&self) -> String {
        prop_text(&self.doc, "resource-pack-prompt", "")
    }

    /// `require-resource-pack` (default `false`): refuse a client that declines
    /// the pack.
    pub fn require_resource_pack(&self) -> bool {
        prop_bool(&self.doc, "require-resource-pack", false)
    }

    /// `initial-enabled-packs` (default `vanilla`): the datapacks a new world
    /// enables, comma separated.
    pub fn initial_enabled_packs(&self) -> Vec<String> {
        prop_list(&self.doc, "initial-enabled-packs", "vanilla")
    }

    /// `initial-disabled-packs` (default empty): the datapacks a new world
    /// leaves off, comma separated.
    pub fn initial_disabled_packs(&self) -> Vec<String> {
        prop_list(&self.doc, "initial-disabled-packs", "")
    }

    // ------------------------------------------------------- diagnostics

    /// Every recognized key this document carries with a value Megu cannot use
    /// as written: an unparseable boolean/integer, an unrecognized
    /// `region-file-compression` spelling, a number outside the range Vanilla
    /// (or Megu) clamps to, or a key Vanilla 1.21.1 no longer honours.
    ///
    /// Vanilla coerces silently (`Boolean.parseBoolean("maybe")` is `false`);
    /// Megu still resolves the same value, but reports it — an operator must be
    /// able to see why a setting did nothing. Unknown keys are not reported
    /// here (that is the env bridge's job, [`is_known_property_key`] is the
    /// shared predicate), and neither is an absent key.
    pub fn diagnostics(&self) -> Vec<PropertyDiagnostic> {
        let mut out = Vec::new();
        for spec in VANILLA_PROPERTY_SPECS {
            let Some(raw) = self.doc.get(spec.key) else {
                continue;
            };
            let value = raw.trim();
            if matches!(spec.kind, PropertyKind::Removed) {
                out.push(PropertyDiagnostic {
                    key: spec.key.to_owned(),
                    value: value.to_owned(),
                    expected: spec.expectation(),
                    using: "nothing".to_owned(),
                });
                continue;
            }
            // An empty value is legal only for text keys; Vanilla writes
            // `server-ip=` and `resource-pack=` to mean "unset".
            let parses = value.is_empty() && matches!(spec.kind, PropertyKind::Str)
                || spec.accepts(value);
            if !parses {
                out.push(PropertyDiagnostic {
                    key: spec.key.to_owned(),
                    value: value.to_owned(),
                    expected: spec.expectation(),
                    using: self.resolved_value(spec),
                });
                continue;
            }
            if let Some((min, max)) = spec.range {
                if let Ok(number) = value.parse::<i64>() {
                    if !(min..=max).contains(&number) {
                        out.push(PropertyDiagnostic {
                            key: spec.key.to_owned(),
                            value: value.to_owned(),
                            expected: spec.expectation(),
                            using: number.clamp(min, max).to_string(),
                        });
                    }
                }
            }
        }
        // Vanilla's own `resource-pack*` checks (`DedicatedServerProperties`
        // logs each of these and then resolves the pack anyway), so an operator
        // whose pack silently does not update or does not serve sees why.
        let sha1 = prop_text(&self.doc, "resource-pack-sha1", "");
        let hash = prop_text(&self.doc, "resource-pack-hash", "");
        if !hash.is_empty() {
            // The alias is ignored when the canonical key is set, and used as
            // the SHA-1 when it is not.
            let (expected, using) = if sha1.is_empty() {
                (
                    "no separate value (deprecated: use `resource-pack-sha1` instead)",
                    hash.clone(),
                )
            } else {
                (
                    "no value alongside `resource-pack-sha1` (deprecated, ignored)",
                    sha1.clone(),
                )
            };
            out.push(PropertyDiagnostic {
                key: "resource-pack-hash".to_owned(),
                value: hash.clone(),
                expected: expected.to_owned(),
                using,
            });
        }
        let effective_sha1 = if sha1.is_empty() { hash } else { sha1 };
        if !effective_sha1.is_empty() && !is_sha1_hex(&effective_sha1) {
            out.push(PropertyDiagnostic {
                key: "resource-pack-sha1".to_owned(),
                value: effective_sha1.clone(),
                expected: "40 hexadecimal digits".to_owned(),
                using: effective_sha1.clone(),
            });
        }
        let pack_id = prop_text(&self.doc, "resource-pack-id", "");
        if !pack_id.is_empty() && !is_uuid(&pack_id) {
            // Vanilla fails closed here: a pack whose id is not a UUID is
            // dropped, so the server serves no resource pack at all.
            out.push(PropertyDiagnostic {
                key: "resource-pack-id".to_owned(),
                value: pack_id,
                expected: "a UUID (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`)".to_owned(),
                using: "no resource pack".to_owned(),
            });
        }
        // Megu's own enum keys fail closed to the restrictive variant on an
        // unrecognized spelling; say so rather than let the lock-down look like
        // the operator's intent.
        for (key, expected, using) in [
            (
                "minimap-mode",
                "one of unrestricted, fair_play or disabled",
                MinimapMode::Disabled.as_str(),
            ),
            (
                "player-radar-scope",
                "one of all, party_only or none",
                PlayerRadarScope::None.as_str(),
            ),
        ] {
            let Some(raw) = self.doc.get(key) else { continue };
            let valid = if key == "minimap-mode" {
                MinimapMode::parse(raw).is_some()
            } else {
                PlayerRadarScope::parse(raw).is_some()
            };
            if valid {
                continue;
            }
            out.push(PropertyDiagnostic {
                key: key.to_owned(),
                value: raw.trim().to_owned(),
                expected: expected.to_owned(),
                using: using.to_owned(),
            });
        }
        out
    }

    /// The value the typed accessors resolve `spec` to, for a diagnostic.
    fn resolved_value(&self, spec: &VanillaPropertySpec) -> String {
        match spec.kind {
            PropertyKind::Bool => {
                prop_bool(&self.doc, spec.key, spec.default == "true").to_string()
            }
            PropertyKind::Int => {
                let default = spec.default.parse::<i64>().unwrap_or(0);
                let number = prop_i64(&self.doc, spec.key, default);
                match spec.range {
                    Some((min, max)) => number.clamp(min, max),
                    None => number,
                }
                .to_string()
            }
            PropertyKind::Choice(_) => spec.default.to_owned(),
            PropertyKind::Str | PropertyKind::Alias(_) => {
                prop_text(&self.doc, spec.key, spec.default)
            }
            PropertyKind::Removed => "nothing".to_owned(),
        }
    }

    // ------------------------------------------------------ serialization

    /// Append every Vanilla key the document is missing with the default a
    /// first-boot Vanilla file carries; `true` when anything was written.
    ///
    /// Existing entries are never touched, so an operator's comments, ordering
    /// and hand-picked values survive — Vanilla's `Settings.store` instead
    /// rewrites the whole file from its resolved state.
    pub fn fill_vanilla_defaults(&mut self) -> bool {
        let mut written = false;
        for spec in VANILLA_PROPERTY_SPECS {
            if matches!(spec.kind, PropertyKind::Removed | PropertyKind::Alias(_))
                || self.doc.get(spec.key).is_some()
            {
                continue;
            }
            written |= self.doc.set(spec.key, spec.default);
        }
        written
    }

    /// Write one Vanilla key, refusing a value the reader for that key would
    /// not accept (and clamping a numeric key to its range); `false` means the
    /// document was left untouched.
    pub fn set_vanilla_property(&mut self, key: &str, value: &str) -> bool {
        let Some(spec) = vanilla_property_spec(key) else {
            return false;
        };
        let value = value.trim();
        if !spec.accepts(value) {
            return false;
        }
        if let (Some((min, max)), Ok(number)) = (spec.range, value.parse::<i64>()) {
            return self.doc.set(key, &number.clamp(min, max).to_string());
        }
        self.doc.set(key, value)
    }

    /// `true`/`false` as the file spells it.
    fn set_bool(&mut self, key: &str, value: bool) {
        self.doc.set(key, if value { "true" } else { "false" });
    }

    /// The whole fair-play policy: every key defaults permissive when
    /// absent, and an unrecognized `minimap-mode`/`player-radar-scope`
    /// fails closed to that enum's most restrictive variant rather than
    /// silently permitting everything.
    pub fn fair_play_policy(&self) -> ServerFairPlayPolicy {
        ServerFairPlayPolicy {
            minimap_mode: self
                .doc
                .get("minimap-mode")
                .map(|v| MinimapMode::parse(v).unwrap_or(MinimapMode::Disabled))
                .unwrap_or_default(),
            allow_cave_map: prop_bool(&self.doc, "allow-cave-map", true),
            allow_mob_radar: prop_bool(&self.doc, "allow-mob-radar", true),
            player_radar_scope: self
                .doc
                .get("player-radar-scope")
                .map(|v| PlayerRadarScope::parse(v).unwrap_or(PlayerRadarScope::None))
                .unwrap_or_default(),
            allow_waypoint_teleport: prop_bool(&self.doc, "allow-waypoint-teleport", true),
        }
    }

    /// Write all five fair-play keys at once. Callers that only want some
    /// keys set them individually through [`Self::doc_mut`] so unrequested
    /// keys stay absent — `init`'s opt-in flags rely on that.
    pub fn set_fair_play_policy(&mut self, policy: &ServerFairPlayPolicy) {
        self.doc.set("minimap-mode", policy.minimap_mode.as_str());
        self.doc.set(
            "allow-cave-map",
            if policy.allow_cave_map { "true" } else { "false" },
        );
        self.doc.set(
            "allow-mob-radar",
            if policy.allow_mob_radar { "true" } else { "false" },
        );
        self.doc
            .set("player-radar-scope", policy.player_radar_scope.as_str());
        self.doc.set(
            "allow-waypoint-teleport",
            if policy.allow_waypoint_teleport {
                "true"
            } else {
                "false"
            },
        );
    }
}

/// Every field except `rcon.password`, which always prints `[REDACTED]` — a
/// `Debug` dump in a log must never carry the live password.
impl fmt::Debug for ServerProperties {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerProperties")
            .field("server_port", &self.server_port())
            .field("motd", &self.motd())
            .field("max_players", &self.max_players())
            .field("online_mode", &self.online_mode())
            .field("white_list", &self.white_list())
            .field("enforce_whitelist", &self.enforce_whitelist())
            .field("view_distance", &self.view_distance())
            .field("simulation_distance", &self.simulation_distance())
            .field("level_seed", &self.level_seed())
            .field("level_name", &self.level_name())
            .field("difficulty", &self.difficulty())
            .field("gamemode", &self.gamemode())
            .field("pvp", &self.pvp())
            .field("enable_rcon", &self.enable_rcon())
            .field("rcon_port", &self.rcon_port())
            .field("rcon_password", &"[REDACTED]")
            .field(
                "network_compression_threshold",
                &self.network_compression_threshold(),
            )
            .field("enable_query", &self.enable_query())
            .field("query_port", &self.query_port())
            .field("enforce_secure_profile", &self.enforce_secure_profile())
            .field("spawn_protection", &self.spawn_protection())
            .field("force_gamemode", &self.force_gamemode())
            .field("allow_nether", &self.allow_nether())
            .field("spawn_monsters", &self.spawn_monsters())
            .field("spawn_animals", &self.spawn_animals())
            .field("spawn_npcs", &self.spawn_npcs())
            .field("function_permission_level", &self.function_permission_level())
            .field("rate_limit", &self.rate_limit())
            .field("max_world_size", &self.max_world_size())
            .field("hide_online_players", &self.hide_online_players())
            .field("enable_status", &self.enable_status())
            .field(
                "entity_broadcast_range_percentage",
                &self.entity_broadcast_range_percentage(),
            )
            .field("log_ips", &self.log_ips())
            .field("prevent_proxy_connections", &self.prevent_proxy_connections())
            .field("fair_play_policy", &self.fair_play_policy())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn tmp_dir(tag: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("server-files-props-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parses_comments_separators_and_escapes_like_java() {
        let doc = PropertiesFile::parse(
            "# comment\n  ! other\nkey=value\na:b\nc d\n e  =  f g \nmulti=one\\\n    two\nesc=\\u00e9\\t\\x\nempty\nlast=1\nlast=2",
        )
        .unwrap();
        assert_eq!(doc.get("key"), Some("value"));
        assert_eq!(doc.get("a"), Some("b"));
        assert_eq!(doc.get("c"), Some("d"));
        assert_eq!(doc.get("e"), Some("f g ")); // trailing space kept, as Java
        assert_eq!(doc.get("multi"), Some("onetwo")); // backslash continuation
        assert_eq!(doc.get("esc"), Some("é\tx"));
        assert_eq!(doc.get("empty"), Some("")); // no separator -> empty value
        assert_eq!(doc.get("last"), Some("2")); // last occurrence wins, as Java
        assert_eq!(doc.keys(), ["key", "a", "c", "e", "multi", "esc", "empty", "last", "last"]);
    }

    #[test]
    fn roundtrip_is_byte_identical_until_edited() {
        let original = "#Minecraft server properties\n#Thu Nov 21 00:00:00 UTC 2026\n\
                        server-port=25565\nmotd=A\\: line\\ntwo\nmodded-key=keep me\n\n!tail\n";
        let mut doc = PropertiesFile::parse(original).unwrap();
        assert_eq!(doc.render(), original, "untouched parse must re-emit verbatim");

        doc.set("server-port", "25570");
        doc.set("new-key", "a b");
        let rendered = doc.render();
        assert!(rendered.contains("server-port=25570"), "{rendered}");
        assert!(rendered.contains("new-key=a b"), "{rendered}");
        // Comments, blanks and the unknown key survived, in order; the new key
        // appended at the end.
        assert!(rendered.contains("#Minecraft server properties"), "{rendered}");
        assert!(rendered.contains("modded-key=keep me"), "{rendered}");
        assert!(rendered.contains("!tail\n"), "{rendered}");
        assert!(rendered.find("!tail") < rendered.find("new-key"), "{rendered}");

        let reparsed = PropertiesFile::parse(&rendered).unwrap();
        assert_eq!(reparsed.get("server-port"), Some("25570"));
        assert_eq!(reparsed.get("motd"), Some("A: line\ntwo"));
        assert_eq!(reparsed.get("new-key"), Some("a b"));
        assert_eq!(reparsed.get("modded-key"), Some("keep me"));
    }

    #[test]
    fn escapes_and_malformed_unicode() {
        let mut doc = PropertiesFile::default();
        doc.set("weird key", "va=lue: #é\u{1f64f}");
        let rendered = doc.render();
        assert_eq!(rendered, "weird\\ key=va\\=lue\\: \\#\\u00e9\\ud83d\\ude4f\n");
        let back = PropertiesFile::parse(&rendered).unwrap();
        assert_eq!(back.get("weird key"), Some("va=lue: #é\u{1f64f}"));

        for bad in ["k=\\u12", "k=\\uzzzz", "k=\\u"] {
            assert!(PropertiesFile::parse(bad).is_err(), "{bad}");
        }
        // Latin-1 bytes still read (ISO-8859-1 fallback).
        let doc = PropertiesFile::parse_bytes(b"motd=caf\xe9").unwrap();
        assert_eq!(doc.get("motd"), Some("café"));
    }

    #[test]
    fn multibyte_keys_whitespace_and_escaped_separators_roundtrip() {
        let original = "  é\\=k:\tvalue\nkey\\ name  =   café\nemoji=😀\n";
        let doc = PropertiesFile::parse(original).unwrap();
        assert_eq!(doc.get("é=k"), Some("value"));
        assert_eq!(doc.get("key name"), Some("café"));
        assert_eq!(doc.get("emoji"), Some("😀"));
        assert_eq!(doc.render(), original);
    }

    #[test]
    fn load_from_enforces_size_boundary_and_rejects_malformed_escapes() {
        let path = std::env::temp_dir().join(format!(
            "megu-properties-boundary-{}.properties",
            std::process::id()
        ));
        let valid = format!("k={}", "a".repeat(MAX_PROPERTIES_BYTES - 2));
        std::fs::write(&path, &valid).unwrap();
        assert_eq!(PropertiesFile::load_from(&path).unwrap().get("k"), Some(&valid[2..]));

        std::fs::write(&path, format!("{valid}x")).unwrap();
        assert_eq!(
            PropertiesFile::load_from(&path).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        std::fs::write(&path, b"ok=1\nbroken=\\u12\n").unwrap();
        assert_eq!(
            PropertiesFile::load_from(&path).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn typed_accessors_use_vanilla_defaults_and_override() {
        let mut props = ServerProperties::new();
        assert_eq!(props.server_port(), 25565);
        assert_eq!(props.motd(), "A Minecraft Server");
        assert_eq!(props.max_players(), 20);
        assert!(props.online_mode()); // Vanilla default is authenticated
        assert!(!props.white_list());
        assert!(!props.enforce_whitelist());
        assert_eq!(props.view_distance(), 10);
        assert_eq!(props.simulation_distance(), 10);
        assert_eq!(props.level_seed(), "");
        assert_eq!(props.level_name(), "world");
        assert_eq!(props.difficulty(), "easy");
        assert_eq!(props.gamemode(), "survival");
        assert!(props.pvp());
        assert!(!props.enable_rcon());
        assert_eq!(props.rcon_port(), 25575);
        assert_eq!(props.rcon_password(), "");
        assert_eq!(props.network_compression_threshold(), 256);

        props.set_online_mode(false); // explicit offline-mode override
        props.set_server_port(25570);
        props.set_rcon_password("hunter2");
        props.set_white_list(true);
        assert!(!props.online_mode());
        assert_eq!(props.server_port(), 25570);
        assert_eq!(props.rcon_password(), "hunter2");
        assert!(props.white_list());
    }

    #[test]
    fn rcon_password_is_redacted_in_debug() {
        let mut props = ServerProperties::new();
        props.set_rcon_password("super-secret-123");
        let debug = format!("{props:?}");
        assert!(debug.contains("[REDACTED]"), "{debug}");
        assert!(!debug.contains("super-secret-123"), "{debug}");
        // The value is still in the document itself; only Debug hides it.
        assert_eq!(props.rcon_password(), "super-secret-123");
        assert!(props.doc().get("rcon.password").is_some());
    }

    #[test]
    fn load_save_roundtrip_through_disk() {
        let dir = tmp_dir("disk");
        let path = dir.join(PROPERTIES_FILE);
        let mut props = ServerProperties::load_from(&path).unwrap(); // missing -> defaults
        assert_eq!(props.server_port(), 25565);
        props.set_max_players(8);
        props.save_to(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("max-players=8"), "{text}");
        assert_eq!(ServerProperties::load_from(&path).unwrap().max_players(), 8);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ------------------------------------------------- fair-play coverage

    const UUID_1: &str = "00000000-0000-0000-0000-000000000001";
    const UUID_2: &str = "00000000-0000-0000-0000-000000000002";
    const UUID_3: &str = "00000000-0000-0000-0000-000000000003";
    const UUID_4: &str = "00000000-0000-0000-0000-000000000004";

    #[test]
    fn fair_play_defaults_are_fully_permissive() {
        let props = ServerProperties::new();
        let policy = props.fair_play_policy();
        assert_eq!(policy, ServerFairPlayPolicy::default());
        assert_eq!(policy.minimap_mode, MinimapMode::Unrestricted);
        assert!(policy.allow_cave_map);
        assert!(policy.allow_mob_radar);
        assert_eq!(policy.player_radar_scope, PlayerRadarScope::All);
        assert!(policy.allow_waypoint_teleport);
        // Scope `all`: everyone sees everyone — uuid, party and op inputs
        // never gate anything.
        for (viewer, target, allies, op) in [
            (UUID_1, UUID_2, false, false),
            (UUID_1, UUID_2, true, true),
            (UUID_1, UUID_1, false, false),
        ] {
            assert!(
                can_see_player_on_radar(&policy, viewer, target, allies, op),
                "viewer={viewer} target={target} allies={allies} op={op}"
            );
        }
        // The query/secure-profile accessors default off as well.
        assert!(!props.enable_query());
        assert!(!props.enforce_secure_profile());
        assert_eq!(props.query_port(), props.server_port());
    }

    #[test]
    fn fair_play_policy_roundtrips_through_the_document() {
        let mut props = ServerProperties::new();
        props.set_fair_play_policy(&ServerFairPlayPolicy {
            minimap_mode: MinimapMode::FairPlay,
            allow_cave_map: false,
            allow_mob_radar: false,
            player_radar_scope: PlayerRadarScope::PartyOnly,
            allow_waypoint_teleport: false,
        });
        let text = props.doc().render();
        for line in [
            "minimap-mode=fair_play",
            "allow-cave-map=false",
            "allow-mob-radar=false",
            "player-radar-scope=party_only",
            "allow-waypoint-teleport=false",
        ] {
            assert!(text.contains(line), "{line} missing:\n{text}");
        }
        let back = ServerProperties::parse(&text).unwrap().fair_play_policy();
        assert_eq!(back.minimap_mode, MinimapMode::FairPlay);
        assert!(!back.allow_cave_map);
        assert!(!back.allow_mob_radar);
        assert_eq!(back.player_radar_scope, PlayerRadarScope::PartyOnly);
        assert!(!back.allow_waypoint_teleport);
    }

    #[test]
    fn radar_scope_gates_visibility_but_self_and_ops_pass() {
        let policy = ServerFairPlayPolicy {
            minimap_mode: MinimapMode::FairPlay,
            allow_cave_map: false,
            allow_mob_radar: false,
            player_radar_scope: PlayerRadarScope::PartyOnly,
            allow_waypoint_teleport: false,
        };
        let (me, ally, stranger) = (UUID_1, UUID_2, UUID_3);
        assert!(can_see_player_on_radar(&policy, me, ally, true, false));
        assert!(!can_see_player_on_radar(&policy, me, stranger, false, false));
        assert!(can_see_player_on_radar(&policy, me, stranger, false, true)); // op
        assert!(can_see_player_on_radar(&policy, me, me, false, false)); // self

        let none = ServerFairPlayPolicy {
            player_radar_scope: PlayerRadarScope::None,
            ..policy
        };
        assert!(can_see_player_on_radar(&none, me, me, false, false));
        assert!(can_see_player_on_radar(&none, me, stranger, false, true));
        assert!(!can_see_player_on_radar(&none, me, ally, true, false));
        assert!(!can_see_player_on_radar(&none, me, stranger, false, false));
    }

    #[test]
    fn radar_party_check_uses_claims_parties_and_allies() {
        use crate::claims::ClaimsWorld;
        let mut world = ClaimsWorld::new();
        let (owner, member, ally, stranger) = (UUID_1, UUID_2, UUID_3, UUID_4);
        let raiders = world.create_party(owner, "Raiders").unwrap();
        world.invite_player(owner, member).unwrap();
        world.accept_invite(member, None).unwrap();
        let friends = world.create_party(ally, "Friends").unwrap();
        world.add_ally(ally, &raiders).unwrap();
        assert_eq!(friends, "party-2");

        // Same party -> party; declared alliance counts in both directions;
        // a stranger (and a party-less player) gets nothing.
        assert!(players_are_party_or_allies(&world, owner, member));
        assert!(players_are_party_or_allies(&world, member, owner));
        assert!(players_are_party_or_allies(&world, owner, ally));
        assert!(players_are_party_or_allies(&world, ally, member));
        assert!(!players_are_party_or_allies(&world, owner, stranger));
        assert!(!players_are_party_or_allies(&world, stranger, member));
        assert!(!players_are_party_or_allies(&world, stranger, UUID_4));

        // And the wired-up predicate: party_only scope + the claims verdict.
        let policy = ServerFairPlayPolicy {
            minimap_mode: MinimapMode::FairPlay,
            allow_cave_map: false,
            allow_mob_radar: false,
            player_radar_scope: PlayerRadarScope::PartyOnly,
            allow_waypoint_teleport: false,
        };
        let see = |viewer: &str, target: &str, op: bool| {
            can_see_player_on_radar(
                &policy,
                viewer,
                target,
                players_are_party_or_allies(&world, viewer, target),
                op,
            )
        };
        assert!(see(member, owner, false));
        assert!(see(member, ally, false));
        assert!(!see(member, stranger, false));
        assert!(see(member, stranger, true));
    }

    #[test]
    fn fair_play_unrecognized_values_fail_closed() {
        // `parse` accepts exactly the file spellings (case/whitespace free).
        assert_eq!(
            MinimapMode::parse("unrestricted"),
            Some(MinimapMode::Unrestricted)
        );
        assert_eq!(MinimapMode::parse("FAIR_PLAY"), Some(MinimapMode::FairPlay));
        assert_eq!(
            MinimapMode::parse(" disabled \t"),
            Some(MinimapMode::Disabled)
        );
        for bad in ["", "yes", "on", "fair-play", "fairplay"] {
            assert_eq!(MinimapMode::parse(bad), None, "{bad}");
        }
        assert_eq!(PlayerRadarScope::parse("all"), Some(PlayerRadarScope::All));
        assert_eq!(
            PlayerRadarScope::parse(" Party_Only"),
            Some(PlayerRadarScope::PartyOnly)
        );
        for bad in ["", "everyone", "party-only", "off"] {
            assert_eq!(PlayerRadarScope::parse(bad), None, "{bad}");
        }

        // A key the operator typo'd fails closed to the restrictive end of
        // its enum — never silently back to the permissive default — while
        // untouched keys keep their permissive defaults.
        let props = ServerProperties::parse(
            "minimap-mode=fair-play\nplayer-radar-scope=party-only\nallow-cave-map=maybe\n",
        )
        .unwrap();
        let policy = props.fair_play_policy();
        assert_eq!(policy.minimap_mode, MinimapMode::Disabled);
        assert_eq!(policy.player_radar_scope, PlayerRadarScope::None);
        assert!(!policy.allow_cave_map); // unparseable bool reads as false
        assert!(policy.allow_mob_radar);
        assert!(policy.allow_waypoint_teleport);
    }

    #[test]
    fn query_and_secure_profile_accessors() {
        let mut props = ServerProperties::parse("server-port=25570\n").unwrap();
        assert!(!props.enable_query());
        assert!(!props.enforce_secure_profile());
        assert_eq!(props.query_port(), 25570); // defaults to the game port
        props.set_enable_query(true);
        props.set_query_port(25577);
        props.set_enforce_secure_profile(true);
        let back = ServerProperties::parse(&props.doc().render()).unwrap();
        assert!(back.enable_query());
        assert!(back.enforce_secure_profile());
        assert_eq!(back.query_port(), 25577);
    }

    #[test]
    fn untouched_fair_play_keys_preserve_byte_identical_roundtrip() {
        // Reading the policy writes nothing.
        let original = "#server\nmotd=hi\nminimap-mode=fair_play\n";
        let props = ServerProperties::parse(original).unwrap();
        assert_eq!(
            props.fair_play_policy().minimap_mode,
            MinimapMode::FairPlay
        );
        assert_eq!(props.doc().render(), original);

        // Absent keys stay absent through an unrelated edit.
        let mut props = ServerProperties::parse("motd=hi\n").unwrap();
        props.set_motd("bye");
        let rendered = props.doc().render();
        assert_eq!(rendered, "motd=bye\n");
        for key in [
            "minimap-mode",
            "allow-cave-map",
            "allow-mob-radar",
            "player-radar-scope",
            "allow-waypoint-teleport",
        ] {
            assert!(!rendered.contains(key), "{rendered}");
        }
    }

    // ------------------------------------------- Vanilla 1.21.1 key coverage

    /// The keys `DedicatedServerProperties.<init>(Properties)` reads in the
    /// pinned 1.21.1 jar that Megu accepted nothing of before this lane. The
    /// expected defaults are the constants that constructor pushes (see the
    /// bytecode citation on [`VANILLA_PROPERTY_SPECS`]).
    const NEWLY_READ_KEYS: &[(&str, &str)] = &[
        ("accepts-transfers", "false"),
        ("allow-nether", "true"),
        ("broadcast-console-to-ops", "true"),
        ("broadcast-rcon-to-ops", "true"),
        ("bug-report-link", ""),
        ("enable-jmx-monitoring", "false"),
        ("enable-status", "true"),
        ("entity-broadcast-range-percentage", "100"),
        ("force-gamemode", "false"),
        ("function-permission-level", "2"),
        ("generate-structures", "true"),
        ("hardcore", "false"),
        ("hide-online-players", "false"),
        ("initial-disabled-packs", ""),
        ("initial-enabled-packs", "vanilla"),
        ("level-type", "minecraft:normal"),
        ("log-ips", "true"),
        ("max-chained-neighbor-updates", "1000000"),
        ("max-tick-time", "60000"),
        ("max-world-size", "29999984"),
        ("player-idle-timeout", "0"),
        ("prevent-proxy-connections", "false"),
        ("rate-limit", "0"),
        ("region-file-compression", "deflate"),
        ("resource-pack-id", ""),
        ("resource-pack-prompt", ""),
        ("resource-pack-sha1", ""),
        ("spawn-animals", "true"),
        ("spawn-monsters", "true"),
        ("spawn-npcs", "true"),
        ("spawn-protection", "16"),
        ("sync-chunk-writes", "true"),
        ("text-filtering-config", ""),
        ("use-native-transport", "true"),
    ];

    #[test]
    fn schema_pins_every_newly_read_vanilla_key_and_its_default() {
        for &(key, default) in NEWLY_READ_KEYS {
            let spec = vanilla_property_spec(key).unwrap_or_else(|| panic!("{key} missing"));
            assert_eq!(spec.default, default, "{key} default");
            assert!(
                is_known_property_key(key),
                "{key} must not be reported unknown"
            );
        }
        // No duplicate entries: the schema is one row per key.
        let mut keys: Vec<&str> = VANILLA_PROPERTY_SPECS.iter().map(|s| s.key).collect();
        keys.sort_unstable();
        let unique = keys.len();
        keys.dedup();
        assert_eq!(keys.len(), unique, "duplicate key in VANILLA_PROPERTY_SPECS");
        // The two Megu-only families are recognized, not "unknown key".
        for &key in MEGU_PROPERTY_KEYS {
            assert!(is_known_property_key(key), "{key}");
        }
        assert!(!is_known_property_key("spawn-protecton")); // typo
        assert!(!is_known_property_key("totally-made-up"));
    }

    #[test]
    fn absent_new_keys_read_their_vanilla_defaults() {
        let props = ServerProperties::new();
        assert_eq!(props.spawn_protection(), 16);
        assert!(!props.force_gamemode());
        assert!(props.allow_nether());
        assert!(props.spawn_monsters());
        assert!(props.spawn_animals());
        assert!(props.spawn_npcs());
        assert_eq!(props.function_permission_level(), 2);
        assert_eq!(props.rate_limit(), 0);
        assert_eq!(props.max_world_size(), 29_999_984);
        assert!(!props.hide_online_players());
        assert!(props.enable_status());
        assert_eq!(props.entity_broadcast_range_percentage(), 100);
        assert!(props.log_ips());
        assert!(!props.prevent_proxy_connections());
        // The rest of the constructor's reads.
        assert_eq!(props.max_tick_time(), 60_000);
        assert_eq!(props.max_chained_neighbor_updates(), 1_000_000);
        assert_eq!(props.player_idle_timeout(), 0);
        assert!(!props.accepts_transfers());
        assert!(!props.hardcore());
        assert!(!props.allow_flight());
        assert!(!props.enable_command_block());
        assert_eq!(props.op_permission_level(), 4);
        assert!(props.generate_structures());
        assert!(props.sync_chunk_writes());
        assert!(props.use_native_transport());
        assert!(!props.enable_jmx_monitoring());
        assert!(props.broadcast_rcon_to_ops());
        assert!(props.broadcast_console_to_ops());
        assert_eq!(props.bug_report_link(), "");
        assert_eq!(props.text_filtering_config(), "");
        assert_eq!(props.region_file_compression(), RegionFileCompression::Deflate);
        assert_eq!(props.level_type(), "minecraft:normal");
        assert_eq!(props.generator_settings(), "{}");
        assert_eq!(props.resource_pack(), "");
        assert_eq!(props.resource_pack_id(), "");
        assert_eq!(props.resource_pack_sha1(), "");
        assert_eq!(props.resource_pack_prompt(), "");
        assert!(!props.require_resource_pack());
        assert_eq!(props.initial_enabled_packs(), ["vanilla"]);
        assert!(props.initial_disabled_packs().is_empty());
        assert_eq!(props.announce_player_achievements(), None);
        // `enforce-secure-profile` is the one accessor whose *absent-key*
        // default is Megu's (`false`), not the jar's (`Settings.get(key, true)`):
        // flipping chat enforcement on for a file that never mentions it would
        // change behavior no operator asked for. The key itself reads
        // Vanilla's value the moment the file carries it.
        assert!(!props.enforce_secure_profile());
        let with_key = ServerProperties::parse("enforce-secure-profile=true\n").unwrap();
        assert!(with_key.enforce_secure_profile());
    }

    #[test]
    fn clamps_reproduce_vanillas_mth_clamp_ranges() {
        // function-permission-level: Megu clamps 1..=4 (the jar reads it raw,
        // but no Vanilla permission level exceeds ALL = 4).
        for (raw, expected) in [("0", 1), ("1", 1), ("2", 2), ("4", 4), ("9", 4), ("-3", 1)] {
            let props =
                ServerProperties::parse(&format!("function-permission-level={raw}\n")).unwrap();
            assert_eq!(props.function_permission_level(), expected, "raw={raw}");
        }
        // max-world-size: Mth.clamp(value, 1, 29999984).
        for (raw, expected) in [
            ("0", 1),
            ("1", 1),
            ("29999984", 29_999_984),
            ("30000000", 29_999_984),
            ("-5", 1),
        ] {
            let props = ServerProperties::parse(&format!("max-world-size={raw}\n")).unwrap();
            assert_eq!(props.max_world_size(), expected, "raw={raw}");
        }
        // entity-broadcast-range-percentage: Mth.clamp(value, 10, 1000).
        for (raw, expected) in [("0", 10), ("9", 10), ("10", 10), ("100", 100), ("5000", 1000)] {
            let props = ServerProperties::parse(&format!(
                "entity-broadcast-range-percentage={raw}\n"
            ))
            .unwrap();
            assert_eq!(
                props.entity_broadcast_range_percentage(),
                expected,
                "raw={raw}"
            );
        }
        // The setters clamp too, so a command cannot write out-of-range text.
        let mut props = ServerProperties::new();
        props.set_function_permission_level(7);
        props.set_max_world_size(0);
        props.set_entity_broadcast_range_percentage(1);
        assert_eq!(props.doc().get("function-permission-level"), Some("4"));
        assert_eq!(props.doc().get("max-world-size"), Some("1"));
        assert_eq!(props.doc().get("entity-broadcast-range-percentage"), Some("10"));
        // And the exported clamp helpers the env bridge shares, so the env
        // layer and the typed accessor cannot drift apart.
        assert_eq!(clamp_function_permission_level(9), 4);
        assert_eq!(clamp_max_world_size(99_999_999), 29_999_984);
        assert_eq!(clamp_entity_broadcast_range_percentage(0), 10);
    }

    #[test]
    fn fill_vanilla_defaults_writes_a_complete_vanilla_file() {
        let mut props = ServerProperties::new();
        assert!(props.fill_vanilla_defaults());
        // Second call is a no-op: every key is present.
        assert!(!props.fill_vanilla_defaults());
        let text = props.doc().render();
        for &(key, default) in NEWLY_READ_KEYS {
            let escaped = default.replace(':', "\\:");
            let line = format!("{key}={escaped}");
            assert!(
                text.lines().any(|l| l == line),
                "{line} missing from\n{text}"
            );
        }
        // The removed key is never written back, and a filled file has no
        // diagnostics at all: the parser can use every value it wrote.
        assert!(!text.contains("announce-player-achievements"), "{text}");
        // A deprecated alias is read, never written back.
        assert!(!text.contains("resource-pack-hash"), "{text}");
        assert!(props.diagnostics().is_empty(), "{:?}", props.diagnostics());
        // A filled file round-trips byte-identically and still reads vanilla.
        let reparsed = ServerProperties::parse(&text).unwrap();
        assert_eq!(reparsed.doc().render(), text);
        assert_eq!(reparsed.spawn_protection(), 16);
        // An existing operator value and its comment survive the fill.
        let mut props = ServerProperties::parse("#keep me\nspawn-protection=0\n").unwrap();
        assert!(props.fill_vanilla_defaults());
        let text = props.doc().render();
        assert!(text.contains("#keep me"), "{text}");
        assert!(text.contains("spawn-protection=0"), "{text}");
        assert_eq!(props.spawn_protection(), 0);
    }

    #[test]
    fn diagnostics_report_malformed_and_out_of_range_values() {
        let props = ServerProperties::parse(
            "spawn-protection=lots\n\
             force-gamemode=maybe\n\
             max-world-size=99999999\n\
             entity-broadcast-range-percentage=5\n\
             function-permission-level=9\n\
             region-file-compression=snappy\n\
             minimap-mode=fair-play\n\
             player-radar-scope=party-only\n\
             motd=A Megu Server\n",
        )
        .unwrap();
        let diagnostics = props.diagnostics();
        let keys: Vec<&str> = diagnostics.iter().map(|d| d.key.as_str()).collect();
        assert_eq!(
            keys,
            [
                "entity-broadcast-range-percentage",
                "force-gamemode",
                "function-permission-level",
                "max-world-size",
                "region-file-compression",
                "spawn-protection",
                "minimap-mode",
                "player-radar-scope",
            ],
            "{diagnostics:?}"
        );
        let message = |key: &str| {
            diagnostics
                .iter()
                .find(|d| d.key == key)
                .map(|d| d.to_string())
                .unwrap_or_default()
        };
        // A malformed value still resolves (fail-closed), and the message names
        // the effective value rather than only the complaint.
        assert_eq!(props.spawn_protection(), 16);
        assert!(
            message("spawn-protection").contains("using 16"),
            "{:?}",
            message("spawn-protection")
        );
        assert!(message("spawn-protection").contains("an integer"));
        assert!(!props.force_gamemode());
        assert!(message("force-gamemode").contains("`true` or `false`"));
        // Out-of-range numbers report the clamped value actually in effect.
        assert_eq!(props.max_world_size(), 29_999_984);
        assert!(message("max-world-size").contains("29999984"));
        assert_eq!(props.entity_broadcast_range_percentage(), 10);
        assert_eq!(props.function_permission_level(), 4);
        // An unrecognized codec name lists what the jar accepts and keeps
        // deflate, as `RegionFileVersion.get` does.
        assert_eq!(props.region_file_compression(), RegionFileCompression::Deflate);
        assert!(message("region-file-compression").contains("deflate, none, lz4"));
        // Megu's own keys fail closed and say so.
        assert!(message("minimap-mode").contains("using disabled"));
        assert!(message("player-radar-scope").contains("using none"));
        // A well-formed key is never reported.
        assert!(diagnostics.iter().all(|d| d.key != "motd"), "{diagnostics:?}");

        // A clean file reports nothing at all.
        assert!(ServerProperties::new().diagnostics().is_empty());
        assert!(ServerProperties::parse("motd=hi\nspawn-protection=8\n")
            .unwrap()
            .diagnostics()
            .is_empty());
    }

    #[test]
    fn announce_player_achievements_is_reported_as_removed() {
        let props = ServerProperties::parse("announce-player-achievements=true\n").unwrap();
        assert_eq!(props.announce_player_achievements(), Some(true));
        let diagnostics = props.diagnostics();
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert_eq!(diagnostics[0].key, "announce-player-achievements");
        assert!(diagnostics[0].to_string().contains("removed"), "{diagnostics:?}");
    }

    #[test]
    fn set_vanilla_property_validates_clamps_and_refuses_nonsense() {
        let mut props = ServerProperties::new();
        assert!(props.set_vanilla_property("spawn-protection", "4"));
        assert_eq!(props.spawn_protection(), 4);
        // Out-of-range numbers are clamped, not rejected: Vanilla accepts them
        // and clamps at read time.
        assert!(props.set_vanilla_property("max-world-size", "999999999"));
        assert_eq!(props.doc().get("max-world-size"), Some("29999984"));
        // A value the reader cannot parse, an unknown key, and a removed key are
        // all refused without touching the document.
        assert!(!props.set_vanilla_property("spawn-protection", "lots"));
        assert!(!props.set_vanilla_property("spawn-protecton", "4"));
        assert!(!props.set_vanilla_property("announce-player-achievements", "true"));
        assert!(!props.set_vanilla_property("region-file-compression", "snappy"));
        assert!(props.set_vanilla_property("region-file-compression", "lz4"));
        assert_eq!(props.region_file_compression(), RegionFileCompression::Lz4);
        assert_eq!(props.doc().get("spawn-protection"), Some("4"));
        assert_eq!(props.doc().get("spawn-protecton"), None);
    }

    #[test]
    fn new_keys_roundtrip_through_parse_and_render() {
        let mut props = ServerProperties::new();
        props.set_spawn_protection(0);
        props.set_force_gamemode(true);
        props.set_allow_nether(false);
        props.set_spawn_monsters(false);
        props.set_spawn_animals(false);
        props.set_spawn_npcs(false);
        props.set_hide_online_players(true);
        props.set_enable_status(false);
        props.set_log_ips(false);
        props.set_prevent_proxy_connections(true);
        props.set_function_permission_level(4);
        props.set_rate_limit(20);
        props.set_max_world_size(1000);
        props.set_entity_broadcast_range_percentage(250);
        props.set_region_file_compression(RegionFileCompression::Uncompressed);
        props.set_level_type("minecraft:flat");
        let text = props.doc().render();
        for line in [
            "spawn-protection=0",
            "force-gamemode=true",
            "allow-nether=false",
            "spawn-monsters=false",
            "spawn-animals=false",
            "spawn-npcs=false",
            "hide-online-players=true",
            "enable-status=false",
            "log-ips=false",
            "prevent-proxy-connections=true",
            "function-permission-level=4",
            "rate-limit=20",
            "max-world-size=1000",
            "entity-broadcast-range-percentage=250",
            "region-file-compression=none",
            "level-type=minecraft\\:flat",
        ] {
            assert!(text.lines().any(|l| l == line), "{line} missing in\n{text}");
        }
        let back = ServerProperties::parse(&text).unwrap();
        assert_eq!(back.spawn_protection(), 0);
        assert!(back.force_gamemode());
        assert!(!back.allow_nether());
        assert!(!back.spawn_monsters());
        assert!(!back.spawn_animals());
        assert!(!back.spawn_npcs());
        assert!(back.hide_online_players());
        assert!(!back.enable_status());
        assert!(!back.log_ips());
        assert!(back.prevent_proxy_connections());
        assert_eq!(back.function_permission_level(), 4);
        assert_eq!(back.rate_limit(), 20);
        assert_eq!(back.max_world_size(), 1000);
        assert_eq!(back.entity_broadcast_range_percentage(), 250);
        assert_eq!(
            back.region_file_compression(),
            RegionFileCompression::Uncompressed
        );
        assert_eq!(back.level_type(), "minecraft:flat");
        assert_eq!(back.doc().render(), text);
    }

    #[test]
    fn resource_pack_keys_report_vanillas_own_warnings() {
        let sha1 = "0123456789abcdef0123456789abcdef01234567";
        // The deprecated alias alone stands in for the SHA-1 (Vanilla logs the
        // deprecation and uses it), and the report says so.
        let alias_only = ServerProperties::parse(&format!(
            "resource-pack=https://example.invalid/p.zip\nresource-pack-hash={sha1}\n"
        ))
        .unwrap();
        assert_eq!(alias_only.resource_pack_sha1(), sha1);
        let diagnostics = alias_only.diagnostics();
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert_eq!(diagnostics[0].key, "resource-pack-hash");
        assert!(
            diagnostics[0].to_string().contains("deprecated"),
            "{diagnostics:?}"
        );

        // Alongside the canonical key it is ignored, and the report says that.
        let both = ServerProperties::parse(&format!(
            "resource-pack-sha1={sha1}\nresource-pack-hash={}\n",
            "b".repeat(40)
        ))
        .unwrap();
        assert_eq!(both.resource_pack_sha1(), sha1);
        let diagnostics = both.diagnostics();
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert!(
            diagnostics[0].to_string().contains("ignored"),
            "{diagnostics:?}"
        );

        // A SHA-1 that is not 40 hex digits, and a pack id that is not a UUID
        // (Vanilla drops the pack entirely for the latter).
        let bad =
            ServerProperties::parse("resource-pack-sha1=deadbeef\nresource-pack-id=not-a-uuid\n")
                .unwrap();
        let diags = bad.diagnostics();
        let keys: Vec<&str> = diags.iter().map(|d| d.key.as_str()).collect();
        assert_eq!(keys, ["resource-pack-sha1", "resource-pack-id"]);
        assert!(is_uuid("0123abcd-0000-0000-0000-000000000000"));
        assert!(!is_uuid("0123abcd-0000-0000-0000-00000000000"));
        assert!(!is_uuid("0123abcdx0000-0000-0000-000000000000"));
        assert!(is_sha1_hex(sha1));
        assert!(!is_sha1_hex("deadbeef"));
        assert!(!is_sha1_hex(&"g".repeat(40)));
    }

    #[test]
    fn region_file_compression_spellings_are_exact() {
        assert_eq!(
            RegionFileCompression::parse("deflate"),
            Some(RegionFileCompression::Deflate)
        );
        assert_eq!(
            RegionFileCompression::parse(" none "),
            Some(RegionFileCompression::Uncompressed)
        );
        assert_eq!(
            RegionFileCompression::parse("lz4"),
            Some(RegionFileCompression::Lz4)
        );
        // `RegionFileVersion.get` is case-sensitive and knows no `gzip` name.
        for bad in ["", "DEFLATE", "gzip", "zlib", "lz"] {
            assert_eq!(RegionFileCompression::parse(bad), None, "{bad}");
        }
        assert_eq!(RegionFileCompression::default().as_str(), "deflate");
    }
}
