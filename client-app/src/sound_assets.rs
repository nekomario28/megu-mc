// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla sound-asset resolution for the live audio pipeline.
//!
//! Vanilla sounds are OGG Vorbis files in the user's own Minecraft asset
//! store — nothing is bundled with this client. Resolution is a two-step
//! lookup:
//!
//! 1. `<assetsDir>/indexes/<assetIndex>.json` maps logical names
//!    (`"minecraft/sounds.json"`, `"minecraft/sounds/entity/levelup.ogg"`)
//!    to content-addressed files under `objects/<hash[..2]>/<hash>`.
//! 2. `minecraft/sounds.json` maps each sound-event name
//!    (`"entity.player.levelup"`) to a weighted list of variants with
//!    per-variant `volume`/`pitch` multipliers.
//!
//! Decoding uses symphonia (`vorbis` + `ogg` only). Events that cannot be
//! resolved or decoded fall back to a deterministic placeholder tone — the
//! caller counts those under `placeholder_voices`, never pretending real
//! audio played.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use symphonia::core::io::MediaSource;

use crate::protocol::{parse_json, JsonValue};

/// Mixer bus rate; decoded OGGs (usually 44.1 kHz) are linear-resampled to
/// this so the [`crate::spatial_audio::SpatialAudioEngine`] voices never see
/// a sample-rate mismatch.
pub const MIX_SAMPLE_RATE: u32 = 48_000;

/// Upper bound on JSON nodes inside an index/sounds.json file. Vanilla
/// `sounds.json` carries ~17k event definitions (~150k nodes); this is far
/// above `MAX_STATUS_JSON_NODES` used for server pings.
const MAX_ASSET_JSON_NODES: usize = 2_000_000;
/// Upper bound on an index or sounds.json file size (vanilla ~1.5 MiB).
const MAX_ASSET_JSON_BYTES: u64 = 32 * 1024 * 1024;
/// Maximum bytes of OGG input a single sound may decode from.
const MAX_OGG_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum decoded mono samples per sound (guards the PCM budget).
const MAX_DECODED_SAMPLES: usize = MIX_SAMPLE_RATE as usize * 300;

/// Hard cap on decoded PCM bytes held by [`SoundLibrary`]'s replay cache.
/// 48 kHz mono `f32` runs ~11 MiB/minute, so 32 MiB is ~3 minutes of
/// resident audio (stored compactly as `i16` in the cache, ~16 MiB actual
/// heap) — long enough for every repeated sound effect while keeping long
/// music tracks from ballooning RSS without bound.
pub const DEFAULT_SOUND_PCM_CACHE_CAP_BYTES: usize = 32 * 1024 * 1024;

/// Tighter decoded-PCM cache cap on constrained-memory hosts (< 4 GiB RAM):
/// 8 MiB logical (~4 MiB actual `i16` heap).
pub const CONSTRAINED_SOUND_PCM_CACHE_CAP_BYTES: usize = 8 * 1024 * 1024;

/// Select the default PCM cache cap from host `total_ram_mib`. Constrained
/// machines (< 4 GiB RAM, e.g. 2 GB Core 2 Duo hosts) receive the 8 MiB cap;
/// unknown (`0`) or >= 4 GiB hosts keep [`DEFAULT_SOUND_PCM_CACHE_CAP_BYTES`].
pub fn default_pcm_cache_cap_for_ram_mib(total_ram_mib: u32) -> usize {
    if total_ram_mib > 0 && total_ram_mib < 4 * 1024 {
        CONSTRAINED_SOUND_PCM_CACHE_CAP_BYTES
    } else {
        DEFAULT_SOUND_PCM_CACHE_CAP_BYTES
    }
}

fn default_sound_pcm_cache_cap_bytes() -> usize {
    static CAP: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *CAP.get_or_init(|| {
        let ram_mib = crate::hardware_profile::probe_host_hardware().total_ram_mib;
        default_pcm_cache_cap_for_ram_mib(ram_mib)
    })
}

/// Built-in, deliberately partial `minecraft:sound_event` ordinal → name
/// fallback, used only when [`SOUND_FACTS_ARTIFACT`] is not mounted.
///
/// Vanilla owner: `BuiltInRegistries.SOUND_EVENT`, a *static* registry filled by
/// `net.minecraft.sounds.SoundEvents`' class initializer — 1611 `Registry.register`
/// calls in 1.21.1, whose insertion order is the protocol id. `Registry.writeById`
/// puts `id + 1` on the wire (holder `0` means "inline identifier"), and the client
/// decodes `holder - 1` ([`crate::protocol::WireSoundEvent::registry_id`]) — i.e.
/// the value handed to [`sound_name_for_id`] is a **zero-based ordinal**, which is
/// what the keys below are.
///
/// Megu owner: [`sound_facts_names`], which reads all 1611 ordinals out of
/// [`SOUND_FACTS_ARTIFACT`] (`Extract.java` -> `build_vanilla_data.py`). This
/// literal is the arm that runs when that artifact is missing, and it logs (see
/// [`load_sound_facts`]) so a fallback is never mistaken for the normal path.
///
/// The rows below were re-derived from the artifact: 17 of the 30 used to name the
/// neighbouring event (`(1106, "entity.player.levelup")` scored
/// `entity.player.breath`, `(1353, "block.stone.break")` scored
/// `block.sponge.step`), which is the drift this lane removes. Keys come from the
/// artifact, never from the `src/play_protocol.rs` `sound_id` table: that one
/// carries `writeById` holder numbers (`ordinal + 1`).
///
/// AGENTS.md debt — a hand table, kept small on purpose and never grown: the data
/// path is the artifact, and the tests pin every row here against it.
const SOUND_ID_TO_NAME: &[(u32, &str)] = &[
    (7, "ambient.cave"),
    (50, "block.anvil.land"),
    (83, "entity.arrow.hit_player"),
    (302, "block.chest.open"),
    (374, "entity.creeper.primed"),
    (455, "entity.egg.throw"),
    (469, "entity.ender_dragon.death"),
    (482, "entity.enderman.teleport"),
    (501, "entity.experience_orb.pickup"),
    (505, "entity.firework_rocket.blast"),
    (509, "entity.firework_rocket.launch"),
    (576, "entity.generic.explode"),
    (628, "block.grass.break"),
    (758, "entity.item_frame.place"),
    (762, "entity.item.pickup"),
    (782, "entity.lightning_bolt.thunder"),
    (988, "block.note_block.bell"),
    (992, "block.note_block.harp"),
    (994, "block.note_block.pling"),
    (1109, "entity.player.hurt"),
    (1114, "entity.player.levelup"),
    (1132, "block.portal.travel"),
    (1255, "entity.skeleton.ambient"),
    (1343, "entity.spider.ambient"),
    (1361, "block.stone.break"),
    (1427, "ui.button.click"),
    (1460, "entity.villager.yes"),
    (1547, "entity.wither.spawn"),
    (1585, "entity.zombie.ambient"),
    (1590, "entity.zombie.death"),
];

/// Pinned 1.21.1 `minecraft:sound_event` registry, relative to the repository (or
/// game) root: all 1611 ordinals, written by `tools/vanilla_data/Extract.java`
/// from the bootstrapped game and `tools/vanilla_data/build_vanilla_data.py` from
/// its TSV, every id and name cross-checked against the data generator's
/// `registries.json`.
pub const SOUND_FACTS_ARTIFACT: &str = "assets/sound_facts_1211.json";
/// Schema the reader understands.
const SOUND_FACTS_FORMAT: i64 = 1;
/// Version, extractor and jar the ordinals belong to: a table from another build
/// would answer another build's event names, so it is refused instead.
const SOUND_FACTS_MINECRAFT: &str = "1.21.1";
const SOUND_FACTS_EXTRACTOR: &str = "tools/vanilla_data/Extract.java";
const SOUND_FACTS_JAR_SHA1: &str = "59353fb40c36d304f2035d51e7d6e6baa98dc05c";
const SOUND_FACTS_GENERATOR: &str = "tools/vanilla_data/gen_vanilla_data.sh";

/// Process-wide cache slot: the registry names in ordinal order, or `None` once
/// the artifact was looked for and not found (the reason was logged).
static SOUND_FACTS: std::sync::OnceLock<Option<Vec<String>>> = std::sync::OnceLock::new();

/// `sound_events[i]` is the event the registry places at ordinal `i`, or `None`
/// when no artifact is mounted and [`SOUND_ID_TO_NAME`] is the only source.
fn sound_facts_names() -> Option<&'static [String]> {
    SOUND_FACTS.get_or_init(load_sound_facts).as_deref()
}

fn load_sound_facts() -> Option<Vec<String>> {
    let mut searched: Vec<String> = Vec::new();
    for candidate in sound_facts_candidates() {
        searched.push(candidate.display().to_string());
        if !candidate.is_file() {
            continue;
        }
        return match read_capped(&candidate, MAX_ASSET_JSON_BYTES)
            .and_then(|raw| parse_sound_facts(&raw, &candidate))
        {
            Ok(names) => Some(names),
            Err(error) => {
                report(&format!(
                    "{error}; regenerate {SOUND_FACTS_ARTIFACT} with `{SOUND_FACTS_GENERATOR}`"
                ));
                None
            }
        };
    }
    report(&format!(
        "{SOUND_FACTS_ARTIFACT} not found (searched {}); holder-form sound packets resolve \
         through the built-in 30-event table, so every other id plays unnamed",
        searched.join(", ")
    ));
    None
}

/// The artifact, from the repository (or game) root and from the executable's
/// ancestors, the same roots [`crate::visual_facts`] reads its artifact from.
fn sound_facts_candidates() -> Vec<PathBuf> {
    let mut paths = vec![
        PathBuf::from(SOUND_FACTS_ARTIFACT),
        PathBuf::from(format!("../{SOUND_FACTS_ARTIFACT}")),
    ];
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1).take(4) {
            paths.push(ancestor.join(SOUND_FACTS_ARTIFACT));
        }
    }
    paths
}

/// Header pins keep another build's registry from being read as this one's; the
/// rows must be a dense, duplicate-free list of bare paths, because the ordinal
/// *is* the index and a prefix- or namespace-carrying name never reaches a lookup.
fn parse_sound_facts(raw: &[u8], path: &Path) -> Result<Vec<String>, String> {
    let text = std::str::from_utf8(raw)
        .map_err(|_| format!("{} is not UTF-8 JSON", path.display()))?;
    let doc = parse_json(text, MAX_ASSET_JSON_NODES)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let format = doc.get("format").and_then(JsonValue::as_i64);
    if format != Some(SOUND_FACTS_FORMAT) {
        return Err(format!(
            "{}: format {format:?} != {SOUND_FACTS_FORMAT}",
            path.display()
        ));
    }
    for (key, want) in [
        ("minecraft", SOUND_FACTS_MINECRAFT),
        ("extractor", SOUND_FACTS_EXTRACTOR),
        ("jar_sha1", SOUND_FACTS_JAR_SHA1),
    ] {
        let got = doc.get(key).and_then(JsonValue::as_str);
        if got != Some(want) {
            return Err(format!("{}: {key} {got:?} != {want:?}", path.display()));
        }
    }
    let Some(JsonValue::Arr(rows)) = doc.get("sound_events") else {
        return Err(format!("{}: no sound_events array", path.display()));
    };
    let mut names: Vec<String> = Vec::with_capacity(rows.len());
    let mut seen: std::collections::HashSet<&str> =
        std::collections::HashSet::with_capacity(rows.len());
    for (ordinal, row) in rows.iter().enumerate() {
        let name = row.as_str().ok_or_else(|| {
            format!("{}: sound event {ordinal} is not a string", path.display())
        })?;
        if name.is_empty() || name.contains(':') {
            return Err(format!(
                "{}: sound event {ordinal} {name:?} is not a bare path",
                path.display()
            ));
        }
        if !seen.insert(name) {
            return Err(format!("{}: duplicate sound event {name}", path.display()));
        }
        names.push(name.to_owned());
    }
    if names.is_empty() {
        return Err(format!("{}: sound_events is empty", path.display()));
    }
    Ok(names)
}

/// One line, once per process: a missing or rejected artifact is a defect to
/// report, not a silent variant.
fn report(reason: &str) {
    eprintln!("megu-client: sound facts: {reason}");
}

/// Zero-based `minecraft:sound_event` ordinal → event name. `id` is the decoded
/// wire ordinal (`Registry.writeById`'s holder id minus one), never the holder
/// number itself.
///
/// The answer is the pinned registry ([`SOUND_FACTS_ARTIFACT`]) for every one of
/// its 1611 ordinals; [`SOUND_ID_TO_NAME`] is the logged fallback for a checkout
/// or game directory without the artifact.
pub fn sound_name_for_id(id: u32) -> Option<&'static str> {
    match sound_facts_names() {
        Some(names) => names.get(id as usize).map(String::as_str),
        None => sound_fallback_name(id),
    }
}

/// The built-in table's answer, used only when no artifact is mounted.
fn sound_fallback_name(id: u32) -> Option<&'static str> {
    SOUND_ID_TO_NAME
        .iter()
        .find(|(k, _)| *k == id)
        .map(|(_, v)| *v)
}

/// Full `minecraft:sound_event` numeric-id → name table — populated either
/// from the server's `registry_data` packet (authoritative, covers every
/// Mod namespace too) or from a `registries.json`-shaped document on disk.
/// [`sound_name_for_id`] answers the pinned vanilla registry
/// ([`SOUND_FACTS_ARTIFACT`]) when no server registry was loaded.
#[derive(Clone, Debug, Default)]
pub struct SoundEventRegistry {
    /// `names[id]` is the entry name (`"entity.player.levelup"`).
    names: Vec<String>,
}

impl SoundEventRegistry {
    /// Build from the registry entries in wire order (`names[i]` ↔ id `i`).
    pub fn from_names(names: Vec<String>) -> Self {
        Self { names }
    }

    /// Load a vanilla `registries.json`-shaped document:
    /// `{"minecraft:sound_event": {"entries": {"name": {"protocol_id": N}}}}`.
    /// Missing registry/entries keys fail closed.
    pub fn load_registries_json(path: &Path) -> Result<Self, String> {
        let raw = read_capped(path, MAX_ASSET_JSON_BYTES)?;
        let text = String::from_utf8(raw)
            .map_err(|_| format!("{} is not UTF-8 JSON", path.display()))?;
        let doc = parse_json(&text, MAX_ASSET_JSON_NODES)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let entries = doc
            .get("minecraft:sound_event")
            .and_then(|r| r.get("entries"))
            .and_then(|e| match e {
                JsonValue::Obj(m) => Some(m),
                _ => None,
            })
            .ok_or_else(|| {
                format!("{}: no minecraft:sound_event entries", path.display())
            })?;
        let mut pairs: Vec<(u32, &str)> = Vec::with_capacity(entries.len());
        for (name, val) in entries {
            let Some(id) = val.get("protocol_id").and_then(JsonValue::as_i64) else {
                continue;
            };
            let id = u16::try_from(id).map_err(|_| {
                format!(
                    "{}: sound event {name} has out-of-range protocol_id {id}",
                    path.display()
                )
            })?;
            pairs.push((u32::from(id), name.as_str()));
        }
        if pairs.is_empty() {
            return Err(format!("{}: empty minecraft:sound_event", path.display()));
        }
        pairs.sort_unstable_by_key(|(id, _)| *id);
        let max_id = pairs.last().map(|(id, _)| *id as usize).unwrap_or(0);
        let mut names = vec![String::new(); max_id + 1];
        for (id, name) in pairs {
            names[id as usize] = name.to_string();
        }
        Ok(Self { names })
    }

    /// Event name for `id` (`"entity.player.levelup"`), normalized to the
    /// bare path form. `None` when the registry does not cover the id.
    pub fn name(&self, id: u32) -> Option<&str> {
        self.names
            .get(id as usize)
            .map(String::as_str)
            .filter(|n| !n.is_empty())
            .map(normalize_sound_name)
    }

    /// Number of id slots the registry covers.
    pub fn len(&self) -> usize {
        self.names.len()
    }

    /// `true` when no entries loaded.
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
}

/// Strip a `minecraft:` namespace prefix — sounds.json keys, stop-sound
/// names, and holder identifiers all normalize to the bare path form.
pub fn normalize_sound_name(name: &str) -> &str {
    name.strip_prefix("minecraft:").unwrap_or(name)
}

/// `true` for a namespace directory name under `assets/`: non-empty, never a
/// traversal segment, and limited to the characters a resource location may
/// carry (`[A-Za-z0-9_.-]`). A namespaced `sounds.json` whose directory fails
/// this check is ignored instead of being read as an index path.
fn valid_sound_namespace(namespace: &str) -> bool {
    !namespace.is_empty()
        && namespace != "."
        && namespace != ".."
        && namespace
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

/// FNV-1a over a sound name — stable `SoundKey::sound_id` for limiter
/// coalescing and deterministic placeholder/variant hashing.
pub fn sound_name_hash(name: &str) -> u64 {
    megu_core::hash::fnv1a64(normalize_sound_name(name).as_bytes())
}

/// One playable variant of a sound event from `sounds.json`.
#[derive(Clone, Debug)]
pub struct SoundVariant {
    /// Logical object key in the index (`"minecraft/sounds/x/y.ogg"`).
    pub object_key: String,
    /// Per-variant volume multiplier (default 1.0) — the sampled value of
    /// vanilla's `SampledFloat` field `Sound.c` (see `parse_sampled_float`).
    pub volume: f32,
    /// Per-variant pitch multiplier (default 1.0) — `Sound.d`.
    pub pitch: f32,
    /// Selection weight (default 1). The packet `seed` picks within the
    /// cumulative weights the way vanilla's `seed`-seeded RNG does.
    pub weight: u32,
    /// `type: "event"` redirects to another event's variants.
    pub redirect: Option<String>,
    /// Per-variant Vanilla attenuation distance (`attenuation_distance`,
    /// default 16 — jukeboxes declare 64, explosions reach 16 × volume).
    pub attenuation_distance: Option<f32>,
    /// `stream: true` — vanilla marks long music files; kept for API
    /// completeness (the client decodes once into bounded memory either way).
    pub stream: bool,
}

/// A `sounds.json` event definition.
#[derive(Clone, Debug, Default)]
pub struct SoundEventDef {
    /// Variants in declaration order.
    pub variants: Vec<SoundVariant>,
    /// `subtitle` translation key, when declared (e.g.
    /// `subtitles.entity.player.levelup`).
    pub subtitle: Option<String>,
    /// `replace: true` — a higher-priority layer discards lower layers'
    /// variants entirely instead of appending (resource packs use this).
    pub replace: bool,
}

/// Where a resolved `.ogg` actually lives — the multi-layer equivalent of
/// "a path in the vanilla object store".
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SoundSourceData {
    /// Plain filesystem path (vanilla object store or resource-pack dir).
    File(PathBuf),
    /// One entry inside a ZIP/JAR — decompressed in memory on decode; no
    /// file is ever extracted to disk.
    ZipEntry {
        /// Archive path (Mod JAR or pack ZIP).
        archive_path: PathBuf,
        /// Safe entry name (`assets/<ns>/sounds/...`), indexed at layer
        /// merge time.
        entry_name: String,
    },
}

/// Decoded PCM payload — `Mono` for world sounds and legacy callers,
/// `Stereo` for 2D-bypassed assets (Music/UI) that must keep their L/R.
/// Samples live behind `Arc` so the synchronous mixer and the dedicated
/// `AudioMixThread` share one decode allocation with zero copies.
#[derive(Clone, Debug)]
pub enum DecodedPcm {
    /// 48 kHz mono samples.
    Mono(std::sync::Arc<Vec<f32>>),
    /// 48 kHz `[L, R]` frames.
    Stereo(std::sync::Arc<Vec<[f32; 2]>>),
}

impl DecodedPcm {
    /// Mono copy — downmixes stereo `(L+R)*0.5` for 3D use.
    pub fn to_mono(&self) -> Vec<f32> {
        match self {
            Self::Mono(v) => (**v).clone(),
            Self::Stereo(v) => v.iter().map(|f| (f[0] + f[1]) * 0.5).collect(),
        }
    }

    /// Frame count (samples for mono, `[L,R]` pairs for stereo).
    pub fn frames(&self) -> usize {
        match self {
            Self::Mono(v) => v.len(),
            Self::Stereo(v) => v.len(),
        }
    }

    /// Decoded byte footprint (cache accounting).
    pub fn bytes(&self) -> usize {
        self.frames() * std::mem::size_of::<f32>() * if self.is_stereo() { 2 } else { 1 }
    }

    /// `true` for the stereo variant.
    pub fn is_stereo(&self) -> bool {
        matches!(self, Self::Stereo(_))
    }
}

/// A resolved variant ready to decode.
#[derive(Clone, Debug)]
pub struct ResolvedSound {
    /// Filesystem path of the `.ogg` (object store or pack dir); for
    /// archive-resident entries this is a `jar!/entry` surrogate used for
    /// display and cache keys — never opened directly.
    pub path: PathBuf,
    /// Where to read the OGG bytes from.
    pub source: SoundSourceData,
    /// Combined volume multiplier (variant-level).
    pub volume: f32,
    /// Combined pitch multiplier (variant-level).
    pub pitch: f32,
    /// `stream: true` variant flag (vanilla long-form/music marker).
    pub stream: bool,
    /// Variant `attenuation_distance` when declared (default 16 vanilla).
    pub attenuation_distance: Option<f32>,
}

#[inline]
fn f32_to_i16_sample(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

#[inline]
fn i16_to_f32_sample(sample: i16) -> f32 {
    f32::from(sample) * (1.0 / 32767.0)
}

/// Compact 16-bit PCM storage inside [`SoundLibrary`]'s replay cache, cutting
/// resident audio-cache RAM by 50% while preserving the `f32` [`DecodedPcm`]
/// API for mixers and callers.
enum CachedPcmSamples {
    Mono(Box<[i16]>),
    Stereo(Box<[[i16; 2]]>),
}

impl CachedPcmSamples {
    fn from_mono(samples: &[f32]) -> Self {
        Self::Mono(
            samples
                .iter()
                .map(|&s| f32_to_i16_sample(s))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        )
    }

    fn from_decoded(pcm: &DecodedPcm) -> Self {
        match pcm {
            DecodedPcm::Mono(v) => Self::from_mono(v),
            DecodedPcm::Stereo(v) => Self::Stereo(
                v.iter()
                    .map(|&[l, r]| [f32_to_i16_sample(l), f32_to_i16_sample(r)])
                    .collect::<Vec<_>>()
                    .into_boxed_slice(),
            ),
        }
    }

    fn to_decoded(&self) -> DecodedPcm {
        match self {
            Self::Mono(v) => DecodedPcm::Mono(Arc::new(
                v.iter().map(|&s| i16_to_f32_sample(s)).collect(),
            )),
            Self::Stereo(v) => DecodedPcm::Stereo(Arc::new(
                v.iter()
                    .map(|&[l, r]| [i16_to_f32_sample(l), i16_to_f32_sample(r)])
                    .collect(),
            )),
        }
    }
}

/// One decoded sound held by [`SoundLibrary`]'s LRU replay cache.
struct CachedPcm {
    /// Compact 16-bit 48 kHz PCM (mono or stereo), expanded to `f32` on hit.
    samples: CachedPcmSamples,
    /// Decoded `f32` byte footprint (`pcm.bytes()`) counted against the cap.
    bytes: usize,
    /// Last `lru_clock` tick that inserted or touched this entry; the
    /// smallest value in the map is the eviction victim.
    last_used: u64,
}

/// One merged `sounds.json` layer — a resource-pack directory or a ZIP/JAR
/// archive (Mod JAR or zipped resource pack). Layers are ordered
/// lowest→highest priority at merge time; object lookups scan them
/// highest→lowest so packs always win over Mod assets, which always win
/// over the vanilla index.
struct SoundLayer {
    /// Resource-pack root directory (`assets/` sits directly under it).
    dir: Option<PathBuf>,
    /// Indexed archive (Mod JAR / zipped pack) with safe entry names.
    zip: Option<crate::zip_entries::ZipArchive>,
}

/// The parsed asset index + `sounds.json` for one `--assetsDir`/
/// `--assetIndex` pair, layered with any Mod JARs and resource packs merged
/// through [`SoundLibrary::merge_sound_layer`], plus a decoded-PCM cache so
/// replayed sounds decode once. The cache is strictly bounded to
/// [`DEFAULT_SOUND_PCM_CACHE_CAP_BYTES`] (configurable via
/// [`SoundLibrary::with_pcm_cache_cap_bytes`]) and evicts
/// least-recently-used entries when an insert would overflow it; a single
/// clip larger than the whole cap is played without being cached so
/// resident decoded PCM never exceeds the budget.
pub struct SoundLibrary {
    objects: HashMap<String, PathBuf>,
    events: HashMap<String, SoundEventDef>,
    /// Extra layers in lowest→highest priority order (Mod JARs first, then
    /// resource packs). Their merged event definitions already live in
    /// `events`; the layer list exists to resolve object paths.
    layers: Vec<SoundLayer>,
    decode_cache: HashMap<PathBuf, CachedPcm>,
    /// Byte cap applied to `decode_cache` on every insert.
    pcm_cache_cap_bytes: usize,
    /// Sum of `CachedPcm::bytes` currently in `decode_cache`.
    pcm_cache_bytes: usize,
    /// Lifetime count of LRU evictions (telemetry).
    pcm_cache_evictions: u64,
    /// Lifetime count of `decode` calls served from the cache (telemetry).
    pcm_cache_hits: u64,
    /// Monotonic recency counter — never wall time, so eviction order is
    /// deterministic and identical on every replay of the same call order.
    lru_clock: u64,
}

impl SoundLibrary {
    /// Load `indexes/<asset_index>.json` plus `minecraft/sounds.json` out of
    /// `assets_dir`. `asset_index` may be passed with or without `.json`.
    /// Errors are descriptive strings; callers fall back to placeholder
    /// tones. A `sounds.json` document that parses but is semantically invalid
    /// (for example a zero/negative `volume`) is logged and skipped — vanilla's
    /// per-pack granularity — so it does not cost the session the rest of the
    /// library.
    pub fn load(assets_dir: &Path, asset_index: &str) -> Result<Self, String> {
        let index_name = if asset_index.ends_with(".json") {
            asset_index.to_string()
        } else {
            format!("{asset_index}.json")
        };
        if index_name.contains('/') || index_name.contains('\\') || index_name.contains("..") {
            return Err(format!("refusing asset index name '{index_name}'"));
        }
        let index_path = assets_dir.join("indexes").join(index_name);
        let raw = read_capped(&index_path, MAX_ASSET_JSON_BYTES)?;
        let text = String::from_utf8(raw)
            .map_err(|_| format!("{} is not UTF-8 JSON", index_path.display()))?;
        let doc = parse_json(&text, MAX_ASSET_JSON_NODES)
            .map_err(|e| format!("{}: {e}", index_path.display()))?;
        let Some(JsonValue::Obj(object_entries)) = doc.get("objects") else {
            return Err(format!("{} has no \"objects\" map", index_path.display()));
        };
        let mut objects = HashMap::with_capacity(object_entries.len());
        for (key, value) in object_entries {
            let Some(hash) = value.get("hash").and_then(JsonValue::as_str) else {
                continue;
            };
            if !is_object_hash(hash) {
                continue;
            }
            objects.insert(
                key.clone(),
                assets_dir.join("objects").join(&hash[..2]).join(hash),
            );
        }

        // Every `<namespace>/sounds.json` in the object index merges under its
        // own namespace — not just `minecraft/sounds.json`. Vanilla ships the
        // one document, but a Mod-indexed asset store (or a rebuilt index that
        // includes Mod namespaces) carries `<ns>/sounds.json` next to
        // `<ns>/sounds/**.ogg`, and those events must load and play instead of
        // being restricted to `minecraft:`.
        let mut sounds_documents: Vec<(String, PathBuf)> = objects
            .iter()
            .filter_map(|(key, path)| {
                let (namespace, file) = key.split_once('/')?;
                (file == "sounds.json" && valid_sound_namespace(namespace))
                    .then(|| (namespace.to_owned(), path.clone()))
            })
            .collect();
        sounds_documents.sort();
        let mut library = Self {
            objects,
            events: HashMap::new(),
            layers: Vec::new(),
            decode_cache: HashMap::new(),
            pcm_cache_cap_bytes: default_sound_pcm_cache_cap_bytes(),
            pcm_cache_bytes: 0,
            pcm_cache_evictions: 0,
            pcm_cache_hits: 0,
            lru_clock: 0,
        };
        for (namespace, sounds_path) in sounds_documents {
            let raw = read_capped(&sounds_path, MAX_ASSET_JSON_BYTES)?;
            // Vanilla drops only the offending document: `SoundManager` logs
            // `Invalid sounds.json in resourcepack: '<pack>'` and keeps every
            // other pack, so one malformed Mod/named document must not cost
            // the session its whole vanilla library.
            match parse_sounds_json_bytes(&raw, &sounds_path) {
                Ok(defs) => library.merge_defs(&namespace, defs),
                Err(e) => eprintln!("megu-client audio: skipping sounds.json: {e}"),
            }
        }
        Ok(library)
    }

    /// An empty library (no vanilla index); layers can still be merged.
    /// Used by Mod-only sessions and by tests building pack/JAR layers.
    pub fn empty() -> Self {
        Self {
            objects: HashMap::new(),
            events: HashMap::new(),
            layers: Vec::new(),
            decode_cache: HashMap::new(),
            pcm_cache_cap_bytes: default_sound_pcm_cache_cap_bytes(),
            pcm_cache_bytes: 0,
            pcm_cache_evictions: 0,
            pcm_cache_hits: 0,
            lru_clock: 0,
        }
    }

    /// Merge one `sounds.json` layer into the library. `path` may be:
    ///
    /// * a resource-pack **directory** — every `assets/<ns>/sounds.json`
    ///   under it merges, and `.ogg` files resolve from disk;
    /// * a **ZIP/JAR** (Mod JAR or zipped pack) — indexed by the bounded
    ///   reader; `assets/<ns>/sounds.json` merges and `.ogg` entries decode
    ///   straight from memory (nothing is extracted).
    ///
    /// Call order defines priority: later merges sit above earlier ones —
    /// the intended order is vanilla → Mod JARs → resource packs.
    /// `replace: true` in a higher layer discards lower layers' variants
    /// for that event; `replace` absent/`false` appends variants.
    ///
    /// Returns the number of `sounds.json` documents merged.
    pub fn merge_sound_layer(&mut self, path: &Path) -> Result<usize, String> {
        if path.is_dir() {
            let assets = path.join("assets");
            let ns_entries = std::fs::read_dir(&assets)
                .map_err(|e| format!("cannot scan {}: {e}", assets.display()))?;
            let mut count = 0usize;
            for ns_entry in ns_entries {
                let ns_entry = ns_entry.map_err(|e| format!("read_dir: {e}"))?;
                let sj = ns_entry.path().join("sounds.json");
                if sj.is_file() {
                    let ns = ns_entry.file_name().to_string_lossy().into_owned();
                    let raw = read_capped(&sj, MAX_ASSET_JSON_BYTES)?;
                    // Per-document granularity, like `SoundManager`: an invalid
                    // layer document is logged and skipped, the rest of the
                    // layer still merges.
                    match parse_sounds_json_bytes(&raw, &sj) {
                        Ok(defs) => {
                            self.merge_defs(ns.as_str(), defs);
                            count += 1;
                        }
                        Err(e) => eprintln!("megu-client audio: skipping sounds.json: {e}"),
                    }
                }
            }
            self.layers.push(SoundLayer {
                dir: Some(path.to_path_buf()),
                zip: None,
            });
            return Ok(count);
        }
        let zip = crate::zip_entries::ZipArchive::open(path)?;
        let mut count = 0usize;
        let names: Vec<String> = zip
            .entry_names()
            .filter(|n| {
                n.starts_with("assets/")
                    && n.ends_with("/sounds.json")
                    && n.split('/').count() == 3
            })
            .map(str::to_string)
            .collect();
        for name in names {
            let bytes = zip
                .read_entry(&name, MAX_ASSET_JSON_BYTES as usize)?
                .ok_or_else(|| format!("{name} vanished from archive"))?;
            let ns = name.split('/').nth(1).unwrap_or_default();
            match parse_sounds_json_bytes(&bytes, &PathBuf::from(&name)) {
                Ok(defs) => {
                    self.merge_defs(ns, defs);
                    count += 1;
                }
                Err(e) => eprintln!("megu-client audio: skipping sounds.json: {e}"),
            }
        }
        self.layers.push(SoundLayer {
            dir: None,
            zip: Some(zip),
        });
        Ok(count)
    }

    /// Apply one layer's definitions under namespace `ns`, honoring
    /// `replace`. `sounds.json` keys carry no namespace on the wire — the
    /// namespace comes from the `assets/<ns>/` directory — so each event
    /// merges as `<ns>:<event>` (`minecraft:` normalizes to the bare
    /// vanilla form the wire packets already use), so `events` is keyed by
    /// exactly the `namespace:path` form the server's `sound_event` registry
    /// hands [`SoundLibrary::resolve`] — Mod namespaces included.
    fn merge_defs(&mut self, ns: &str, defs: Vec<(String, SoundEventDef)>) {
        for (raw_name, def) in defs {
            let qualified = if raw_name.contains(':') {
                raw_name
            } else {
                format!("{ns}:{raw_name}")
            };
            let name = normalize_sound_name(&qualified).to_string();
            if def.replace {
                self.events.insert(name, def);
            } else {
                match self.events.get_mut(&name) {
                    Some(existing) => {
                        existing.variants.extend(def.variants);
                        if def.subtitle.is_some() {
                            existing.subtitle = def.subtitle;
                        }
                    }
                    None => {
                        self.events.insert(name, def);
                    }
                }
            }
        }
    }

    /// Override the decoded-PCM cache byte cap. Builder-style so tests can
    /// pin a tiny deterministic budget; shrinking below the current
    /// occupancy evicts least-recently-used entries immediately.
    pub fn with_pcm_cache_cap_bytes(mut self, cap_bytes: usize) -> Self {
        self.pcm_cache_cap_bytes = cap_bytes;
        self.evict_pcm_over_cap();
        self
    }

    /// Number of event definitions loaded from `sounds.json`.
    pub fn event_count(&self) -> usize {
        self.events.len()
    }

    /// The `sounds.json` `subtitle` translation key for `event`, if it has one
    /// (`subtitles.entity.player.levelup`, `subtitles.block.generic.break`, …).
    ///
    /// `event` is normalized exactly like [`SoundLibrary::resolve`]
    /// (`minecraft:` prefix optional), so wire names and registry names hit the
    /// same definition. `type: "event"` redirects are followed the same way
    /// `resolve` follows them (bounded at 4 hops): vanilla's `Sound` for such an
    /// event is the target event, so the subtitle the overlay prints is the
    /// target's. `None` means vanilla shows no subtitle at all for this event
    /// (`ui.button.click` and most UI sounds carry no `subtitle` field), which
    /// is what lets the subtitle overlay suppress rather than invent a line.
    pub fn subtitle_key(&self, event: &str) -> Option<&str> {
        let mut name = normalize_sound_name(event);
        for _ in 0..4 {
            let def = self.events.get(name)?;
            if let Some(subtitle) = def.subtitle.as_deref() {
                return Some(subtitle);
            }
            // Only a pure redirect carries the subtitle: a mixed event keeps
            // its own (absent) subtitle rather than borrowing one variant's.
            let redirect = def
                .variants
                .iter()
                .map(|v| v.redirect.as_deref())
                .collect::<Option<Vec<&str>>>()?;
            let target = redirect.first()?;
            let target = normalize_sound_name(target);
            if target == name {
                return None;
            }
            name = target;
        }
        None
    }

    /// Configured decoded-PCM cache cap in bytes.
    pub fn pcm_cache_cap_bytes(&self) -> usize {
        self.pcm_cache_cap_bytes
    }

    /// Decoded PCM bytes currently held by the replay cache. Never exceeds
    /// [`SoundLibrary::pcm_cache_cap_bytes`] after an insert returns.
    pub fn pcm_cache_bytes(&self) -> usize {
        self.pcm_cache_bytes
    }

    /// Alias of [`SoundLibrary::pcm_cache_bytes`] kept for call sites that
    /// describe the same total in cache terms.
    pub fn cached_pcm_bytes(&self) -> usize {
        self.pcm_cache_bytes
    }

    /// Lifetime count of least-recently-used evictions (telemetry).
    pub fn pcm_cache_evictions(&self) -> u64 {
        self.pcm_cache_evictions
    }

    /// Lifetime count of `decode` calls served from cache (telemetry).
    pub fn pcm_cache_hits(&self) -> u64 {
        self.pcm_cache_hits
    }

    /// Whether `path` currently has decoded PCM cached.
    pub fn is_cached(&self, path: &Path) -> bool {
        self.decode_cache.contains_key(path)
    }

    /// Drop least-recently-used entries until `pcm_cache_bytes` fits the
    /// cap. `last_used` ticks are unique per `decode`/`insert_decoded_pcm`
    /// call, so the victim choice is deterministic.
    fn evict_pcm_over_cap(&mut self) {
        while self.pcm_cache_bytes > self.pcm_cache_cap_bytes {
            let mut victim: Option<(&PathBuf, u64)> = None;
            for (key, entry) in &self.decode_cache {
                let older = match victim {
                    None => true,
                    Some((_, best_tick)) => entry.last_used < best_tick,
                };
                if older {
                    victim = Some((key, entry.last_used));
                }
            }
            let Some((key, _)) = victim else {
                break;
            };
            let key = key.clone();
            if let Some(entry) = self.decode_cache.remove(&key) {
                self.pcm_cache_bytes -= entry.bytes;
                self.pcm_cache_evictions += 1;
            }
        }
    }

    /// Insert already-decoded 48 kHz mono PCM under `path`, bounded by the
    /// same LRU budget [`SoundLibrary::decode`] uses — the prewarm/decode
    /// worker entry point. Returns `false` without caching when the clip
    /// alone exceeds the cap, so resident decoded PCM can never overflow
    /// the budget.
    pub fn insert_decoded_pcm(&mut self, path: &Path, pcm: Arc<Vec<f32>>) -> bool {
        self.lru_clock += 1;
        let tick = self.lru_clock;
        let bytes = pcm.len() * std::mem::size_of::<f32>();
        if bytes > self.pcm_cache_cap_bytes {
            // A single clip bigger than the whole budget is played
            // uncached; dropping any previous entry keeps the invariant
            // that cached bytes never exceed the cap.
            if let Some(entry) = self.decode_cache.remove(path) {
                self.pcm_cache_bytes -= entry.bytes;
            }
            return false;
        }
        let samples = CachedPcmSamples::from_mono(&pcm);
        if let Some(entry) = self.decode_cache.get_mut(path) {
            self.pcm_cache_bytes -= entry.bytes;
            entry.samples = samples;
            entry.bytes = bytes;
            entry.last_used = tick;
            self.pcm_cache_bytes += bytes;
            self.evict_pcm_over_cap();
            return true;
        }
        self.decode_cache.insert(
            path.to_path_buf(),
            CachedPcm {
                samples,
                bytes,
                last_used: tick,
            },
        );
        self.pcm_cache_bytes += bytes;
        self.evict_pcm_over_cap();
        true
    }

    /// Resolve `event_name` (`"entity.player.levelup"` or namespaced) to a
    /// playable OGG source plus its variant multipliers. `seed` (the
    /// packet's sound seed) picks the variant by cumulative weight,
    /// following vanilla's seeded-variant rule. `type: "event"`
    /// indirections resolve through their target, bounded at 4 hops. The
    /// winning layer supplies the object: resource packs first, then Mod
    /// JARs, then the vanilla object index.
    pub fn resolve(&self, event_name: &str, seed: i64) -> Option<ResolvedSound> {
        let mut name = normalize_sound_name(event_name);
        for _ in 0..4 {
            let def = self.events.get(name)?;
            let total: u64 = def
                .variants
                .iter()
                .map(|v| u64::from(v.weight.max(1)))
                .sum();
            if total == 0 {
                return None;
            }
            let mut pick = (seed as u64).rem_euclid(total);
            let mut chosen = &def.variants[0];
            for v in &def.variants {
                let w = u64::from(v.weight.max(1));
                if pick < w {
                    chosen = v;
                    break;
                }
                pick -= w;
            }
            if let Some(redirect) = &chosen.redirect {
                name = normalize_sound_name(redirect);
                continue;
            }
            let (source, path) = self.resolve_source(&chosen.object_key)?;
            return Some(ResolvedSound {
                path,
                source,
                volume: chosen.volume,
                pitch: chosen.pitch,
                stream: chosen.stream,
                attenuation_distance: chosen.attenuation_distance,
            });
        }
        None
    }

    /// Locate `object_key` (`"ns/sounds/path.ogg"`) across layers —
    /// resource packs first, then Mod JARs, then the vanilla object index.
    /// Fail-closed: a hostile `sounds.json` name containing `..`, leading
    /// slashes, or backslashes resolves to nothing rather than escaping
    /// the layer root.
    fn resolve_source(&self, object_key: &str) -> Option<(SoundSourceData, PathBuf)> {
        if object_key.is_empty()
            || object_key.contains('\0')
            || object_key.contains('\\')
            || object_key.starts_with('/')
            || object_key.split('/').any(|p| p == "..")
        {
            return None;
        }
        let entry_name = format!("assets/{object_key}");
        for layer in self.layers.iter().rev() {
            if let Some(dir) = &layer.dir {
                let candidate = dir.join(&entry_name);
                if candidate.is_file() {
                    return Some((SoundSourceData::File(candidate.clone()), candidate));
                }
            }
            if let Some(zip) = &layer.zip {
                if zip.entry_names().any(|n| n == entry_name) {
                    let archive_path = zip_archive_path(zip);
                    return Some((
                        SoundSourceData::ZipEntry {
                            archive_path: archive_path.clone(),
                            entry_name: entry_name.clone(),
                        },
                        PathBuf::from(format!("{}!{entry_name}", archive_path.display())),
                    ));
                }
            }
        }
        self.objects
            .get(object_key)
            .cloned()
            .map(|p| (SoundSourceData::File(p.clone()), p))
    }

    /// Decode a resolved source to 48 kHz [`DecodedPcm`] (mono or stereo),
    /// memoized under the bounded LRU replay cache. Implemented as the
    /// three phased steps below so the async decode worker can hold a
    /// read lock through the expensive decode while ingest-side
    /// `resolve` calls stay shared.
    pub fn decode_source(&mut self, source: &SoundSourceData) -> Result<Arc<DecodedPcm>, String> {
        if let Some(hit) = self.cached_pcm(source) {
            return Ok(hit);
        }
        let pcm = self.decode_uncached(source)?;
        let shared: Arc<DecodedPcm> = Arc::new(pcm);
        self.cache_pcm(source, shared.clone());
        Ok(shared)
    }

    /// Replay-cache probe for [`SoundLibrary::decode_source`]: `Some` on
    /// hit with recency refreshed, `None` on miss. Brief `&mut` critical
    /// section — safe under a write lock.
    pub fn cached_pcm(&mut self, source: &SoundSourceData) -> Option<Arc<DecodedPcm>> {
        let cache_key = Self::cache_key(source);
        self.lru_clock += 1;
        let tick = self.lru_clock;
        let entry = self.decode_cache.get_mut(&cache_key)?;
        entry.last_used = tick;
        self.pcm_cache_hits += 1;
        Some(Arc::new(entry.samples.to_decoded()))
    }

    /// Decode `source` to 48 kHz [`DecodedPcm`] *without* consulting or
    /// updating the replay cache — read-only against the layer tables,
    /// so it is safe (and intended) to run under a shared read lock while
    /// ingest-side lookups proceed concurrently.
    pub fn decode_uncached(&self, source: &SoundSourceData) -> Result<DecodedPcm, String> {
        let pcm = match source {
            SoundSourceData::File(p) => decode_ogg(p, MAX_OGG_BYTES, MAX_DECODED_SAMPLES)?,
            SoundSourceData::ZipEntry {
                archive_path,
                entry_name,
            } => {
                let zip = self
                    .layers
                    .iter()
                    .filter_map(|l| l.zip.as_ref())
                    .find(|z| {
                        archive_path == &zip_archive_path(z)
                            && z.entry_names().any(|n| n == entry_name.as_str())
                    });
                let bytes = match zip {
                    Some(z) => z
                        .read_entry(entry_name, MAX_OGG_BYTES as usize)?
                        .ok_or_else(|| format!("zip entry {entry_name} vanished"))?,
                    None => {
                        // Source resolved before a later merge reordered
                        // layers — open the archive fresh rather than fail.
                        crate::zip_entries::ZipArchive::open(archive_path)?
                            .read_entry(entry_name, MAX_OGG_BYTES as usize)?
                            .ok_or_else(|| format!("zip entry {entry_name} vanished"))?
                    }
                };
                decode_ogg_mem(&bytes, MAX_DECODED_SAMPLES)?
            }
        };
        Ok(match pcm {
            (DecodedPcm::Mono(v), rate) => {
                DecodedPcm::Mono(std::sync::Arc::new(resample_if_needed(&v, rate)))
            }
            (DecodedPcm::Stereo(v), rate) => {
                DecodedPcm::Stereo(std::sync::Arc::new(resample_stereo(&v, rate)))
            }
        })
    }

    /// Insert freshly decoded PCM into the bounded LRU replay cache —
    /// brief `&mut` critical section. Clips larger than the whole cap are
    /// played uncached, exactly like [`SoundLibrary::decode_source`].
    pub fn cache_pcm(&mut self, source: &SoundSourceData, pcm: Arc<DecodedPcm>) {
        let bytes = pcm.bytes();
        if bytes > self.pcm_cache_cap_bytes {
            return;
        }
        self.lru_clock += 1;
        let tick = self.lru_clock;
        if let Some(prev) = self.decode_cache.insert(
            Self::cache_key(source),
            CachedPcm {
                samples: CachedPcmSamples::from_decoded(&pcm),
                bytes,
                last_used: tick,
            },
        ) {
            self.pcm_cache_bytes -= prev.bytes;
        }
        self.pcm_cache_bytes += bytes;
        self.evict_pcm_over_cap();
    }

    /// Cache key for a resolved source: the filesystem path for plain
    /// files, the `archive!entry` surrogate for ZIP/JAR members.
    fn cache_key(source: &SoundSourceData) -> PathBuf {
        match source {
            SoundSourceData::File(p) => p.clone(),
            SoundSourceData::ZipEntry {
                archive_path,
                entry_name,
            } => PathBuf::from(format!("{}!{entry_name}", archive_path.display())),
        }
    }

    /// Encoded-size hint for decode-queue budgeting: the file length for
    /// plain files, the compressed entry size for archive members, `0`
    /// when neither is cheaply known (a job-count cap still bounds those).
    pub fn source_size_hint(&self, source: &SoundSourceData) -> usize {
        match source {
            SoundSourceData::File(p) => std::fs::metadata(p)
                .map(|m| m.len() as usize)
                .unwrap_or(0),
            SoundSourceData::ZipEntry {
                archive_path,
                entry_name,
            } => self
                .layers
                .iter()
                .rev()
                .filter_map(|l| l.zip.as_ref())
                .find(|z| archive_path == &zip_archive_path(z) && z.contains(entry_name))
                .and_then(|z| z.entry_comp_size(entry_name))
                .map(|n| n as usize)
                .unwrap_or(0),
        }
    }

    /// Decode an object-store OGG to 48 kHz mono `f32`, memoized by path
    /// under the bounded LRU replay cache. Cache hits refresh the entry's
    /// recency; decoded clips that would push the cache over
    /// [`SoundLibrary::pcm_cache_cap_bytes`] evict least-recently-used
    /// entries first, and a clip larger than the whole cap is returned
    /// uncached so resident PCM never exceeds the budget. Stereo assets
    /// are downmixed — channel-preserving callers use
    /// [`SoundLibrary::decode_source`].
    pub fn decode(&mut self, path: &Path) -> Result<Arc<Vec<f32>>, String> {
        let pcm = self.decode_source(&SoundSourceData::File(path.to_path_buf()))?;
        Ok(Arc::new(pcm.to_mono()))
    }
}

/// The path a stored [`SoundLayer::zip`] was opened from (used for cache
/// keys and `SoundSourceData::ZipEntry::archive_path`).
fn zip_archive_path(zip: &crate::zip_entries::ZipArchive) -> PathBuf {
    zip.path().to_path_buf()
}

/// Resample mono PCM to [`MIX_SAMPLE_RATE`] when needed.
fn resample_if_needed(pcm: &[f32], rate: u32) -> Vec<f32> {
    if rate == MIX_SAMPLE_RATE {
        pcm.to_vec()
    } else {
        resample_linear(pcm, rate, MIX_SAMPLE_RATE)
    }
}

/// Stereo-aware resample: each channel runs the same linear interpolator.
fn resample_stereo(pcm: &[[f32; 2]], rate: u32) -> Vec<[f32; 2]> {
    if rate == MIX_SAMPLE_RATE {
        return pcm.to_vec();
    }
    let l: Vec<f32> = pcm.iter().map(|f| f[0]).collect();
    let r: Vec<f32> = pcm.iter().map(|f| f[1]).collect();
    let l = resample_linear(&l, rate, MIX_SAMPLE_RATE);
    let r = resample_linear(&r, rate, MIX_SAMPLE_RATE);
    l.into_iter().zip(r).map(|(a, b)| [a, b]).collect()
}

/// Parse one `sounds.json` document into `(event, def)` pairs.
///
/// A single invalid variant rejects the whole document, matching vanilla's
/// granularity: `SoundEventRegistrationSerializer` throws for the document and
/// `SoundManager` keeps the other packs, logging
/// `Invalid sounds.json in resourcepack: '<pack>'`.
fn parse_sounds_json_bytes(
    raw: &[u8],
    origin: &Path,
) -> Result<Vec<(String, SoundEventDef)>, String> {
    let text = String::from_utf8(raw.to_vec())
        .map_err(|_| format!("{} is not UTF-8 JSON", origin.display()))?;
    let doc = parse_json(&text, MAX_ASSET_JSON_NODES)
        .map_err(|e| format!("{}: {e}", origin.display()))?;
    let JsonValue::Obj(top) = doc else {
        return Err(format!("{} is not a sounds.json object", origin.display()));
    };
    let mut out = Vec::with_capacity(top.len());
    for (event, def) in &top {
        let def = parse_sound_event_def(def)
            .map_err(|e| format!("{}: event `{event}`: {e}", origin.display()))?;
        out.push((event.clone(), def));
    }
    Ok(out)
}

/// One `sounds.json` variant's `volume`/`pitch` — vanilla's `SampledFloat`.
///
/// Vanilla owner: `SoundEventRegistrationSerializer` (`gtz`), method `b`
/// (`deserializeSound`). Both keys are read with
/// `GsonHelper.getAsFloat(obj, key, 1.0F)`, i.e. **a bare JSON number or the
/// key's absence**, then checked with `Validate.isTrue(v > 0.0F, "Invalid
/// volume" / "Invalid pitch")`, and the value is stored as
/// `ConstantFloat.of(v)` in `Sound.c`/`Sound.d`, whose declared type is
/// `net.minecraft.util.valueproviders.SampledFloat` (`bpz`).
///
/// `SampledFloat` is the runtime interface (`sample(RandomSource)`), not the
/// JSON shape. The `{"type":…}` object encodings belong to the
/// `ConstantFloat`/`UniformFloat` *MapCodecs*: `ConstantFloat` is
/// `{"value": float}` and `UniformFloat` is
/// `{"min_inclusive": float, "max_exclusive": float}` validated `max > min`.
/// Those codecs are reached by loot tables and worldgen data, never by
/// `sounds.json`: an object under `volume`/`pitch` hits
/// `GsonHelper.getAsFloat(JsonElement)`'s
/// `isJsonPrimitive() && getAsJsonPrimitive().isNumber()` guard, throws
/// `JsonSyntaxException`, and `SoundManager` drops that pack's entire
/// `sounds.json` with `LOGGER.warn("Invalid {} in resourcepack: '{}'")`.
/// The vanilla asset agrees — all 1,946 `volume` and 794 `pitch` values in
/// 1.21.1 are bare floats — so accepting a `{"type":"uniform",…}` range here
/// would *broaden* the vanilla format instead of matching it.
///
/// Consequence: every value this loader can produce is a `ConstantFloat`, whose
/// `sample` is the identity, which is why [`SoundVariant::volume`] and
/// [`SoundVariant::pitch`] stay `f32`. A range-shaped requirement has to come
/// from vanilla data first, not from a Megu-invented JSON form.
///
/// Deliberate hardening (documented divergence): `GsonHelper.getAsFloat`
/// parses through `Float.parseFloat`, so `1e40` yields `Infinity` and passes
/// `Validate`, leaving `SoundEngine` with an infinite audible range. Non-finite
/// values are rejected here together with the zero/negative case, and the
/// rejection is reported to the caller instead of silently becoming `1.0` (the
/// old `unwrap_or(1.0)` behaviour, which was a silent approximate fallback).
fn parse_sampled_float(entry: &JsonValue, key: &str) -> Result<f32, String> {
    let Some(value) = entry.get(key) else {
        return Ok(1.0);
    };
    let Some(raw) = value.as_f64() else {
        return Err(format!(
            "{key} must be a JSON number (`SampledFloat` is a bare float in sounds.json)"
        ));
    };
    let sampled = raw as f32;
    if !sampled.is_finite() {
        return Err(format!("{key} {raw} is not representable as a finite f32"));
    }
    if sampled <= 0.0 {
        return Err(format!(
            "{key} {raw} must be > 0 (vanilla rejects zero/negative volume and pitch)"
        ));
    }
    Ok(sampled)
}

/// One parsed `sounds.json` event: `{sounds: [...], subtitle?, replace?}`.
fn parse_sound_event_def(value: &JsonValue) -> Result<SoundEventDef, String> {
    let mut def = SoundEventDef::default();
    if let Some(subtitle) = value.get("subtitle").and_then(JsonValue::as_str) {
        def.subtitle = Some(subtitle.to_string());
    }
    def.replace = matches!(value.get("replace"), Some(JsonValue::Bool(true)));
    let Some(JsonValue::Arr(sounds)) = value.get("sounds") else {
        return Ok(def);
    };
    for entry in sounds {
        // Bare-string shorthand: {"sounds": ["entity/levelup"]}.
        if let Some(name) = entry.as_str() {
            def.variants.push(SoundVariant {
                object_key: sound_object_key(name),
                volume: 1.0,
                pitch: 1.0,
                weight: 1,
                redirect: None,
                attenuation_distance: None,
                stream: false,
            });
            continue;
        }
        let Some(name) = entry.get("name").and_then(JsonValue::as_str) else {
            continue;
        };
        let is_event = entry
            .get("type")
            .and_then(JsonValue::as_str)
            .is_some_and(|t| t == "event");
        def.variants.push(SoundVariant {
            object_key: if is_event {
                String::new()
            } else {
                sound_object_key(name)
            },
            volume: parse_sampled_float(entry, "volume")?,
            pitch: parse_sampled_float(entry, "pitch")?,
            weight: entry
                .get("weight")
                .and_then(JsonValue::as_i64)
                .and_then(|w| u32::try_from(w).ok())
                .unwrap_or(1),
            redirect: if is_event {
                Some(normalize_sound_name(name).to_string())
            } else {
                None
            },
            attenuation_distance: entry
                .get("attenuation_distance")
                .and_then(JsonValue::as_f64)
                .map(|d| (d as f32).max(0.0))
                .filter(|d| d.is_finite() && *d > 0.0),
            stream: matches!(entry.get("stream"), Some(JsonValue::Bool(true))),
        });
    }
    Ok(def)
}

/// `"entity/levelup"` → `"minecraft/sounds/entity/levelup.ogg"`;
/// `"other:path/to/snd"` → `"other/sounds/path/to/snd.ogg"`. Names that
/// already carry a file suffix keep it (custom packs ship `.ogg` spelled
/// out, and vanilla tolerates it).
fn sound_object_key(name: &str) -> String {
    let (ns, path) = match name.split_once(':') {
        Some((ns, path)) => (ns, path),
        None => ("minecraft", name),
    };
    if path.ends_with(".ogg") {
        format!("{ns}/sounds/{path}")
    } else {
        format!("{ns}/sounds/{path}.ogg")
    }
}

/// Object hashes are sha1 hex; anything else is refused so a hostile index
/// cannot traverse out of `objects/`.
fn is_object_hash(hash: &str) -> bool {
    hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

fn read_capped(path: &Path, cap: u64) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let meta =
        std::fs::metadata(path).map_err(|e| format!("cannot stat {}: {e}", path.display()))?;
    if meta.len() > cap {
        return Err(format!("{} exceeds {cap}-byte cap", path.display()));
    }
    let f =
        std::fs::File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let mut out = Vec::with_capacity(meta.len() as usize);
    f.take(cap + 1)
        .read_to_end(&mut out)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if out.len() as u64 > cap {
        return Err(format!("{} exceeds {cap}-byte cap", path.display()));
    }
    Ok(out)
}

/// Decode OGG bytes entirely in memory — the entry point for
/// ZIP/JAR-resident sounds; `cap_samples` bounds decoded frames.
/// Channel count is preserved (mono stays `Mono`, multi-channel keeps
/// `Stereo` L/R — extra channels fold into L/R symmetrically).
pub fn decode_ogg_mem(
    bytes: &[u8],
    cap_samples: usize,
) -> Result<(DecodedPcm, u32), String> {
    struct MemSource {
        inner: std::io::Cursor<Vec<u8>>,
        len: u64,
    }
    impl std::io::Read for MemSource {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.inner.read(buf)
        }
    }
    impl std::io::Seek for MemSource {
        fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
            self.inner.seek(pos)
        }
    }
    impl MediaSource for MemSource {
        fn is_seekable(&self) -> bool {
            true
        }
        fn byte_len(&self) -> Option<u64> {
            Some(self.len)
        }
    }
    let len = bytes.len() as u64;
    let src = MemSource {
        inner: std::io::Cursor::new(bytes.to_vec()),
        len,
    };
    decode_vorbis(Box::new(src), cap_samples, "memory")
}

/// Decode an OGG Vorbis file preserving channels at its native rate —
/// mono yields [`DecodedPcm::Mono`], multi-channel yields `Stereo` L/R.
/// `cap_bytes`/`cap_samples` bound hostile inputs.
pub fn decode_ogg(
    path: &Path,
    cap_bytes: u64,
    cap_samples: usize,
) -> Result<(DecodedPcm, u32), String> {
    let src = file_source(path, cap_bytes)?;
    decode_vorbis(src, cap_samples, &path.display().to_string())
}

/// Decode an OGG Vorbis file to mono `f32` at its native rate.
/// `cap_bytes`/`cap_samples` bound hostile inputs. All channels are
/// downmixed equally; symphonia already sanitizes non-finite output, and
/// the mixer bus limiter clamps whatever survives.
pub fn decode_ogg_mono(
    path: &Path,
    cap_bytes: u64,
    cap_samples: usize,
) -> Result<(Vec<f32>, u32), String> {
    let src = file_source(path, cap_bytes)?;
    let (pcm, rate) = decode_vorbis(src, cap_samples, &path.display().to_string())?;
    Ok((pcm.to_mono(), rate))
}

/// Bounded `File` as a symphonia `MediaSource`: reads never yield more
/// than `cap` absolute bytes, even across seeks (the OGG demuxer seeks to
/// the tail for duration).
fn file_source(path: &Path, cap_bytes: u64) -> Result<Box<dyn MediaSource>, String> {
    struct Capped {
        inner: std::fs::File,
        pos: u64,
        cap: u64,
    }
    impl std::io::Read for Capped {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let take = buf.len().min(self.cap.saturating_sub(self.pos) as usize);
            let n = self.inner.read(&mut buf[..take])?;
            self.pos += n as u64;
            Ok(n)
        }
    }
    impl std::io::Seek for Capped {
        fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
            let target = match pos {
                std::io::SeekFrom::Start(p) => p as i64,
                std::io::SeekFrom::End(d) => self.cap as i64 + d,
                std::io::SeekFrom::Current(d) => self.pos as i64 + d,
            };
            let target = target.clamp(0, self.cap as i64) as u64;
            self.pos = self.inner.seek(std::io::SeekFrom::Start(target))?;
            Ok(self.pos)
        }
    }
    impl MediaSource for Capped {
        fn is_seekable(&self) -> bool {
            true
        }
        fn byte_len(&self) -> Option<u64> {
            Some(self.cap)
        }
    }

    let file =
        std::fs::File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let len = file
        .metadata()
        .map(|m| m.len().min(cap_bytes))
        .unwrap_or(cap_bytes);
    Ok(Box::new(Capped {
        inner: file,
        pos: 0,
        cap: len,
    }))
}

/// Channel-preserving symphonia decode shared by the file and memory
/// entry points. Mono/stereo assets keep their channel layout; assets
/// with more channels fold into symmetric L/R pairs so 2D playback stays
/// binaural and 3D downmixes correctly.
fn decode_vorbis(
    src: Box<dyn MediaSource>,
    cap_samples: usize,
    what: &str,
) -> Result<(DecodedPcm, u32), String> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::DecoderOptions;
    use symphonia::core::errors::Error as SymphoniaError;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let mss = MediaSourceStream::new(src, Default::default());
    let mut hint = Hint::new();
    hint.with_extension("ogg");
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| format!("{what}: probe failed: {e}"))?;
    let mut format = probed.format;
    let track = format
        .default_track()
        .ok_or_else(|| format!("{what}: no audio track"))?;
    let rate = track.codec_params.sample_rate.unwrap_or(MIX_SAMPLE_RATE);
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| format!("{what}: decoder init failed: {e}"))?;
    let track_id = track.id;
    let mut mono: Vec<f32> = Vec::new();
    let mut stereo: Vec<[f32; 2]> = Vec::new();
    let mut stereo_mode = false;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(_)) => break,
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(e) => return Err(format!("{what}: demux failed: {e}")),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(SymphoniaError::IoError(_)) => break,
            Err(e) => return Err(format!("{what}: decode failed: {e}")),
        };
        let spec = *decoded.spec();
        let channels = spec.channels.count().max(1);
        let frames = decoded.frames();
        let mut buf = SampleBuffer::<f32>::new(frames as u64, spec);
        buf.copy_interleaved_ref(decoded);
        let samples = buf.samples();
        if channels == 1 {
            for &s in samples.iter().take(frames.min(samples.len())) {
                mono.push(s);
                if mono.len() >= cap_samples {
                    return Ok((DecodedPcm::Mono(std::sync::Arc::new(mono)), rate));
                }
            }
        } else {
            // Once any packet decodes multi-channel the asset is stereo —
            // earlier mono frames can never occur (channel count is fixed
            // per Vorbis stream), so `stereo` starts empty on first use.
            stereo_mode = true;
            let l_idx = 0usize;
            let r_idx = if channels == 2 { 1 } else { channels / 2 };
            for i in 0..frames.min(samples.len() / channels) {
                let l = samples[i * channels + l_idx];
                let mut r_acc = 0.0f32;
                for c in r_idx..channels {
                    r_acc += samples[i * channels + c];
                }
                stereo.push([l, r_acc / (channels - r_idx) as f32]);
                if stereo.len() >= cap_samples {
                    return Ok((DecodedPcm::Stereo(std::sync::Arc::new(stereo)), rate));
                }
            }
        }
    }
    if stereo_mode {
        Ok((DecodedPcm::Stereo(std::sync::Arc::new(stereo)), rate))
    } else {
        Ok((DecodedPcm::Mono(std::sync::Arc::new(mono)), rate))
    }
}

/// Linear-interpolation resampler — deterministic, cheap, and accurate
/// enough for game sounds (vanilla resamples with a similar-quality path).
pub fn resample_linear(pcm: &[f32], src_rate: u32, dst_rate: u32) -> Vec<f32> {
    if pcm.is_empty() || src_rate == 0 || src_rate == dst_rate {
        return pcm.to_vec();
    }
    let ratio = dst_rate as f64 / src_rate as f64;
    let out_len = ((pcm.len() as f64) * ratio).ceil() as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let src_pos = i as f64 / ratio;
        let i0 = src_pos.floor() as usize;
        let i1 = (i0 + 1).min(pcm.len() - 1);
        let frac = (src_pos - i0 as f64) as f32;
        let a = pcm[i0.min(pcm.len() - 1)];
        let b = pcm[i1];
        out.push(a + (b - a) * frac);
    }
    out
}

// ---------------------------------------------------------------------------
// MusicManager — vanilla background-music scheduler
// ---------------------------------------------------------------------------
//
// Bytecode citations (megu-1.21.1.jar, javap):
// * `gva` = `net.minecraft.client.sounds.MusicManager` — `a()` is `tick()`,
//   `a(avm)` `startPlaying`, `b()`/`b(avm)` `stopPlaying`, `c(avm)`
//   `isPlayingMusic`; field `e` is `nextSongDelay` (ctor seeds `100`).
// * `avm` = the `Music` record `{sound: Holder<SoundEvent>, min_delay,
//   max_delay, replace_current_music}`.
// * `avn` = the `Music` constants (`MENU`, `CREATIVE`, `CREDITS`,
//   `END_BOSS`, `END`, `UNDER_WATER`, `GAME`); `a(jm)` builds the
//   12000–24000 biome/nether track.
// * `fgo.ak()` = `Minecraft.getSituationalMusic()` — the context picker.
// * `ayo.a(ayw,II)I` = `Mth.nextInt(RandomSource, min, max)` — *inclusive*
//   on both ends, `origin` when `origin >= bound`.

/// One background-music track — the vanilla `avm`/`Music` record
/// `{sound, min_delay, max_delay, replace_current_music}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MusicTrack<'a> {
    /// Sound event name (`"music.game"`, `"music.overworld.forest"`, …).
    pub sound: &'a str,
    /// `min_delay`: upper bound (`min_delay / 2`, inclusive roll) of the
    /// gap rolled when a `replace_current_music` context cuts the track.
    pub min_delay: i32,
    /// `max_delay`: hard ceiling `next_song_delay` is clamped to every
    /// tick and the upper bound of the post-track gap roll.
    pub max_delay: i32,
    /// `replace_current_music`: a different context track stops the
    /// playing one immediately instead of letting it finish.
    pub replace_current_music: bool,
}

impl<'a> MusicTrack<'a> {
    pub const fn new(sound: &'a str, min_delay: i32, max_delay: i32, replace: bool) -> Self {
        Self {
            sound,
            min_delay,
            max_delay,
            replace_current_music: replace,
        }
    }
}

/// `avn.a` — `Music(MUSIC_MENU, 20, 600, true)`.
pub const MUSIC_MENU: MusicTrack<'static> = MusicTrack::new("music.menu", 20, 600, true);
/// `avn.b` — `Music(MUSIC_CREATIVE, 12000, 24000, false)`.
pub const MUSIC_CREATIVE: MusicTrack<'static> =
    MusicTrack::new("music.creative", 12000, 24000, false);
/// `avn.c` — `Music(MUSIC_CREDITS, 0, 0, true)`.
pub const MUSIC_CREDITS: MusicTrack<'static> = MusicTrack::new("music.credits", 0, 0, true);
/// `avn.d` — `Music(MUSIC_DRAGON, 0, 0, true)`; the End boss track.
pub const MUSIC_END_BOSS: MusicTrack<'static> = MusicTrack::new("music.dragon", 0, 0, true);
/// `avn.e` — `Music(MUSIC_END, 6000, 24000, true)`.
pub const MUSIC_END: MusicTrack<'static> = MusicTrack::new("music.end", 6000, 24000, true);
/// `avn.a(jm)` applied to `MUSIC_UNDER_WATER` — 12000–24000, no replace.
pub const MUSIC_UNDER_WATER: MusicTrack<'static> =
    MusicTrack::new("music.under_water", 12000, 24000, false);
/// `avn.a(jm)` applied to `MUSIC_GAME` — 12000–24000, no replace.
pub const MUSIC_GAME: MusicTrack<'static> = MusicTrack::new("music.game", 12000, 24000, false);

/// `avn.a(jm<avo>)`: the shared constructor for biome, Nether and
/// underwater tracks — `min_delay 12000`, `max_delay 24000`,
/// `replace_current_music false`.
pub const fn context_music(sound: &'static str) -> MusicTrack<'static> {
    MusicTrack::new(sound, 12000, 24000, false)
}

/// `dcw.i`/`dcw.j`/`dcw.h` — the `ResourceKey<Level>` dimensions
/// `getSituationalMusic` branches on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MusicDimension {
    /// `Level.OVERWORLD` (`dcw.h`).
    Overworld,
    /// `Level.NETHER` (`dcw.i`) — suppresses the creative-music branch.
    Nether,
    /// `Level.END` (`dcw.j`). `dragon_alive` is the `EndDragonFight`
    /// check (`fhy.j().b()`): alive → `music.dragon`, killed → `music.end`.
    End { dragon_alive: bool },
}

/// Inputs to `Minecraft.getSituationalMusic` (`fgo.ak`).
#[derive(Clone, Debug)]
pub struct MusicContext<'a> {
    /// Screen-provided track — the head of `fgo.ak`
    /// (`x.a(screen, Screen::B)`; the credits/win screens return
    /// [`MUSIC_CREDITS`]). `None` = no screen override.
    pub screen_music: Option<MusicTrack<'a>>,
    /// `None` models `player == null` (title/loading) → [`MUSIC_MENU`].
    pub dimension: Option<MusicDimension>,
    /// `LocalPlayer.isEyeInWater` (`geb.bk` → the `cmx` eye-fluid flag).
    pub eye_in_water: bool,
    /// The camera biome carries `minecraft:plays_underwater_music`
    /// (`awd.Z` = `BiomeTags.PLAYS_UNDERWATER_MUSIC`, tested via `jm.a`).
    pub biome_plays_underwater_music: bool,
    /// `dimension != NETHER && abilities.instabuild && abilities.mayfly`
    /// (`cmu.d`/`cmu.c` on `Player.fZ()`): creative *and* spectator both
    /// carry those ability bits, so both get [`MUSIC_CREATIVE`].
    pub creative_flight_abilities: bool,
    /// `Biome.getBackgroundMusic()` (`ddw.o`) — the biome's own
    /// `min_delay`/`max_delay`/`replace_current_music` triple; `None`
    /// falls back to [`MUSIC_GAME`] (`avn.g`).
    pub biome_music: Option<MusicTrack<'a>>,
}

/// Port of `fgo.ak()` (`Minecraft.getSituationalMusic`): pick this tick's
/// context track. `playing_underwater_music` is
/// `MusicManager::is_playing_music(&MUSIC_UNDER_WATER)` — vanilla re-reads
/// it through `gva.c(avn.f)` so the water track is not re-selected while
/// it is already the playing one.
pub fn situational_music<'a>(
    ctx: &MusicContext<'a>,
    playing_underwater_music: bool,
) -> MusicTrack<'a> {
    // `fgo.ak` head: a screen-provided track wins outright.
    if let Some(music) = &ctx.screen_music {
        return music.clone();
    }
    // `player == null` (title/loading screens) → MENU (`avn.a`).
    let Some(dimension) = ctx.dimension else {
        return MUSIC_MENU;
    };
    // END: dragon fight alive → DRAGON (`avn.d`), killed → END (`avn.e`).
    if let MusicDimension::End { dragon_alive } = dimension {
        return if dragon_alive {
            MUSIC_END_BOSS
        } else {
            MUSIC_END
        };
    }
    // UNDER_WATER only while the water track isn't already playing and
    // the biome opts in via `plays_underwater_music` (`awd.Z`).
    if !playing_underwater_music && ctx.eye_in_water && ctx.biome_plays_underwater_music {
        return MUSIC_UNDER_WATER;
    }
    // Creative/spectator flight abilities outside the Nether → CREATIVE.
    if dimension != MusicDimension::Nether && ctx.creative_flight_abilities {
        return MUSIC_CREATIVE;
    }
    // Biome background music (`ddw.o`) or `music.game` (`avn.g`).
    ctx.biome_music.clone().unwrap_or(MUSIC_GAME)
}

/// Channel command the host must apply after [`MusicManager::tick`] /
/// [`MusicManager::stop_playing`], in emission order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MusicCommand {
    /// `gvf.b(channel)` — stop the playing channel.
    Stop,
    /// `gvf.a(channel)` after `gtv.a(sound)` — start `sound` as music.
    Play(String),
}

/// Deterministic stand-in for vanilla's `ayw`/`RandomSource` (`Util.getRandom`
/// is nondeterministic; megu seeds the scheduler so replays and tests are
/// bit-stable).
#[derive(Clone, Debug)]
struct MusicRng(u64);

impl MusicRng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        // SplitMix64.
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// `ayo.a(ayw, origin, bound)` = `Mth.nextInt(random, min, max)`:
    /// *inclusive* on both ends, `origin` when `origin >= bound`.
    fn next_int_inclusive(&mut self, origin: i64, bound: i64) -> i32 {
        if origin >= bound {
            return origin.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        }
        let span = (bound - origin + 1) as u64;
        // Lemire multiply-high with rejection — unbiased uniform draw.
        let value = loop {
            let v = self.next_u64();
            let m = (v as u128) * (span as u128);
            if (m as u64) >= span {
                break (m >> 64) as u64;
            }
        };
        (origin + value as i64).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
    }
}

/// Vanilla `gva`/`MusicManager`: owns `next_song_delay`, the playing
/// channel's sound, and the delay RNG. [`Self::tick`] runs once per
/// client tick (20 Hz game clock); the host applies the returned
/// [`MusicCommand`]s to its audio engine.
#[derive(Clone, Debug)]
pub struct MusicManager {
    /// `gva.e` — ticks until the next track may start. `100` at
    /// construction, `i32::MAX` while a track plays.
    next_song_delay: i32,
    /// Sound event of the playing channel (`d`'s `Sound` location),
    /// `None` between tracks.
    playing_sound: Option<String>,
    rng: MusicRng,
}

impl Default for MusicManager {
    fn default() -> Self {
        Self::new(0)
    }
}

impl MusicManager {
    /// `next_song_delay` starts at `100` (`gva.<init>` `e = 100`).
    pub fn new(seed: u64) -> Self {
        Self {
            next_song_delay: 100,
            playing_sound: None,
            rng: MusicRng::new(seed),
        }
    }

    /// Current `next_song_delay` (`gva.e`).
    pub fn next_song_delay(&self) -> i32 {
        self.next_song_delay
    }

    /// Sound event of the playing channel, `None` between tracks.
    pub fn playing_sound(&self) -> Option<&str> {
        self.playing_sound.as_deref()
    }

    /// `gva.c(avm)` — `isPlayingMusic`: a channel exists *and* its sound
    /// location equals the track's.
    pub fn is_playing_music(&self, music: &MusicTrack) -> bool {
        self.playing_sound.as_deref() == Some(music.sound)
    }

    /// Port of `gva.a()` (`MusicManager.tick`). `music` is this tick's
    /// [`situational_music`] result; `channel_still_playing` reports the
    /// audio engine's channel liveness (`gvf.c(d)` — `false` once the
    /// track finished or was stopped). Returns the channel commands to
    /// apply, in order.
    pub fn tick(&mut self, music: &MusicTrack, channel_still_playing: bool) -> Vec<MusicCommand> {
        let mut commands = Vec::new();
        // A stop issued this tick reads inactive to `gvf.c` — track it
        // locally so the same tick also runs the finished-channel branch.
        let mut channel_active = channel_still_playing;
        if let Some(playing) = self.playing_sound.clone() {
            // `music.sound != channel.sound && music.replace_current_music`
            // → stop now and roll `nextInt(0, min_delay / 2)`.
            if playing != music.sound && music.replace_current_music {
                commands.push(MusicCommand::Stop);
                channel_active = false;
                self.next_song_delay = self
                    .rng
                    .next_int_inclusive(0, i64::from(music.min_delay) / 2);
            }
            if !channel_active {
                // Channel ended (`!gvf.c(d)`): drop it and clamp the gap
                // roll into `[0, max_delay]` — `min(e, nextInt(0, max))`.
                self.playing_sound = None;
                self.next_song_delay = self
                    .next_song_delay
                    .min(self.rng.next_int_inclusive(0, i64::from(music.max_delay)));
            }
        }
        // Unconditional ceiling: `e = min(e, music.max_delay)` (vanilla `gva.a()`).
        self.next_song_delay = self.next_song_delay.min(music.max_delay);
        if self.playing_sound.is_none() {
            self.next_song_delay -= 1;
            if self.next_song_delay <= 0 {
                // `gva.a(avm)` startPlaying: `e = Integer.MAX_VALUE` so the
                // gap only re-arms once the channel reports finished.
                commands.push(MusicCommand::Play(music.sound.to_string()));
                self.playing_sound = Some(music.sound.to_string());
                self.next_song_delay = i32::MAX;
            }
        }
        commands
    }

    /// `gva.b()` — `stopPlaying()`: stop the channel if one exists and
    /// push `next_song_delay` out by 100 ticks (vanilla `e += 100`,
    /// wrapping like the JVM `iadd`).
    pub fn stop_playing(&mut self) -> Vec<MusicCommand> {
        if self.playing_sound.is_none() {
            return Vec::new();
        }
        self.playing_sound = None;
        self.next_song_delay = self.next_song_delay.wrapping_add(100);
        vec![MusicCommand::Stop]
    }

    /// `gva.b(avm)` — `stopPlaying(Music)`: only stops when the playing
    /// track *is* `music`.
    pub fn stop_playing_music(&mut self, music: &MusicTrack) -> Vec<MusicCommand> {
        if self.is_playing_music(music) {
            self.stop_playing()
        } else {
            Vec::new()
        }
    }
}

/// Deterministic placeholder voice for events with no resolvable/decodable
/// asset: a short decaying sine whose fundamental is hashed from the event
/// name and shifted per category, so distinct events are audibly distinct
/// but always reproduce bit-for-bit. ~0.9 s at `sample_rate`.
pub fn placeholder_pcm(name: &str, category: i32, sample_rate: u32) -> Vec<f32> {
    let h = sound_name_hash(name);
    let base_hz = 180.0 + ((h >> 8) % 480) as f32;
    let freq = base_hz * (1.0 + 0.07 * (category.rem_euclid(10) as f32));
    let seconds = 0.9;
    let n = (seconds * sample_rate as f32) as usize;
    let mut out = Vec::with_capacity(n);
    let w = 2.0 * std::f32::consts::PI * freq / sample_rate as f32;
    let w2 = w * 2.02; // near-octave second partial keeps it from sounding pure-sine dead
    for i in 0..n {
        let t = i as f32;
        let env = (-3.5 * t / n as f32).exp();
        let s = (0.55 * (w * t).sin() + 0.18 * (w2 * t).sin()) * env;
        // 8 ms fade-in avoids a start click.
        let fade = (t / (0.008 * sample_rate as f32)).min(1.0);
        out.push(s * 0.5 * fade);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_assets(root: &Path) -> PathBuf {
        let objects = root.join("objects/ab");
        std::fs::create_dir_all(&objects).unwrap();
        std::fs::create_dir_all(root.join("indexes")).unwrap();
        let ogg_hash = "ab".repeat(20); // 40 hex chars
        let sounds_json_hash = "cd".repeat(20);
        std::fs::create_dir_all(root.join("objects/cd")).unwrap();
        std::fs::write(objects.join(&ogg_hash), b"OggS fake").unwrap();
        std::fs::write(
            root.join("objects/cd").join(&sounds_json_hash),
            r#"{"entity.player.levelup":{"subtitle":"subtitles.levelup","sounds":[{"name":"event/levelup","volume":0.8,"pitch":1.2,"weight":3},{"name":"event/levelup2","weight":1}]},"redirect.test":{"sounds":[{"name":"entity.player.levelup","type":"event"}]}}"#,
        )
        .unwrap();
        let index = format!(
            r#"{{"objects":{{"minecraft/sounds.json":{{"hash":"{sounds_json_hash}","size":10}},"minecraft/sounds/event/levelup.ogg":{{"hash":"{ogg_hash}","size":9}},"minecraft/sounds/event/levelup2.ogg":{{"hash":"{ogg_hash}","size":9}}}}}}"#
        );
        let idx = root.join("indexes/test.json");
        std::fs::write(&idx, index).unwrap();
        root.to_path_buf()
    }

    /// `sounds.json`'s `subtitle` field is parsed and kept (it rides
    /// [`SoundEventDef::subtitle`]); the subtitle overlay needs it exposed, and
    /// needs `None` for the events vanilla never subtitles so it can stay
    /// silent instead of printing a bare event name.
    #[test]
    fn sound_library_exposes_parsed_subtitle_key_and_none_for_unsubtitled_events() {
        let json = br#"{
            "entity.player.levelup": {
                "subtitle": "subtitles.entity.player.levelup",
                "sounds": [{"name": "random/orb"}]
            },
            "ui.button.click": {"sounds": [{"name": "random/click"}]},
            "redirect.test": {"sounds": [{"name": "entity.player.levelup", "type": "event"}]},
            "redirect.nowhere": {"sounds": [{"name": "does.not.exist", "type": "event"}]}
        }"#;
        let mut library = SoundLibrary::empty();
        library.merge_defs(
            "minecraft",
            parse_sounds_json_bytes(json, Path::new("sounds.json")).unwrap(),
        );

        assert_eq!(
            library.subtitle_key("entity.player.levelup"),
            Some("subtitles.entity.player.levelup")
        );
        // The optional namespace prefix normalizes exactly like `resolve`.
        assert_eq!(
            library.subtitle_key("minecraft:entity.player.levelup"),
            Some("subtitles.entity.player.levelup")
        );
        // No `subtitle` field → no subtitle line, the vanilla UI-sound case.
        assert_eq!(library.subtitle_key("ui.button.click"), None);
        assert_eq!(library.subtitle_key("minecraft:ui.button.click"), None);
        assert_eq!(library.subtitle_key("does.not.exist"), None);
        // A `type: "event"` redirect plays the target event, so it carries the
        // target's subtitle; a redirect into nothing carries none.
        assert_eq!(
            library.subtitle_key("redirect.test"),
            Some("subtitles.entity.player.levelup")
        );
        assert_eq!(library.subtitle_key("redirect.nowhere"), None);
    }

    #[test]
    fn sound_registry_rejects_protocol_ids_past_u16() {        let path =
            std::env::temp_dir().join(format!("megu-sound-registry-{}.json", std::process::id()));
        let registry = |id| {
            format!(
                r#"{{"minecraft:sound_event":{{"entries":{{"minecraft:test":{{"protocol_id":{id}}}}}}}}}"#
            )
        };
        std::fs::write(&path, registry(65535)).unwrap();
        let valid = SoundEventRegistry::load_registries_json(&path).unwrap();
        assert_eq!(valid.name(65535), Some("test"));
        std::fs::write(&path, registry(65536)).unwrap();
        let invalid = SoundEventRegistry::load_registries_json(&path);
        std::fs::remove_file(path).unwrap();
        assert!(invalid
            .unwrap_err()
            .contains("out-of-range protocol_id 65536"));
    }

    #[test]
    fn resolver_maps_event_to_object_and_seed_picks_variant() {
        let dir = std::env::temp_dir().join(format!("mc-assets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        write_assets(&dir);
        let mut lib = SoundLibrary::load(&dir, "test").unwrap();
        assert_eq!(lib.event_count(), 2);

        // seed in the first 3 weight slots picks variant 0 (vol 0.8, pitch 1.2).
        let r0 = lib.resolve("minecraft:entity.player.levelup", 1).unwrap();
        assert!(r0.path.ends_with("ab".repeat(20)));
        assert!((r0.volume - 0.8).abs() < 1e-6 && (r0.pitch - 1.2).abs() < 1e-6);
        // seed 3 lands in variant 1's weight slot (defaults vol/pitch 1.0).
        let r1 = lib.resolve("entity.player.levelup", 3).unwrap();
        assert!((r1.volume - 1.0).abs() < 1e-6 && (r1.pitch - 1.0).abs() < 1e-6);
        // type:event redirect follows through.
        assert!(lib.resolve("redirect.test", 0).is_some());
        assert!(lib.resolve("no.such.event", 0).is_none());

        // Decode failure on the fake OGG is an error, not a panic.
        assert!(lib.decode(&r0.path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hostile_index_entries_are_refused() {
        let dir = std::env::temp_dir().join(format!("mc-assets-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("indexes")).unwrap();
        std::fs::write(
            dir.join("indexes/bad.json"),
            r#"{"objects":{"x/y.ogg":{"hash":"../etc/passwd0000000000000000000000000000"},"z":{"hash":7}}}"#,
        )
        .unwrap();
        let lib = SoundLibrary::load(&dir, "bad").unwrap();
        assert!(lib.objects.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn placeholder_is_deterministic_and_bounded() {
        let a = placeholder_pcm("entity.player.levelup", 4, MIX_SAMPLE_RATE);
        let b = placeholder_pcm("entity.player.levelup", 4, MIX_SAMPLE_RATE);
        assert_eq!(a, b);
        assert_ne!(a, placeholder_pcm("block.stone.break", 4, MIX_SAMPLE_RATE));
        assert!(a.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
        assert!(a.iter().any(|s| s.abs() > 0.01));
    }

    #[test]
    fn resample_stays_finite() {
        let src: Vec<f32> = (0..4410).map(|i| (i as f32 * 0.1).sin()).collect();
        let up = resample_linear(&src, 44_100, MIX_SAMPLE_RATE);
        assert!((up.len() as f64 - src.len() as f64 * 48000.0 / 44100.0).abs() <= 1.0);
        assert!(up.iter().all(|s| s.is_finite()));
        assert_eq!(
            resample_linear(&[], 44_100, MIX_SAMPLE_RATE),
            Vec::<f32>::new()
        );
        assert_eq!(resample_linear(&src, MIX_SAMPLE_RATE, MIX_SAMPLE_RATE), src);
    }

    #[test]
    fn modded_namespace_sounds_load_from_the_asset_index() {
        // A Mod-indexed asset store: `mymod/sounds.json` next to
        // `mymod/sounds/**.ogg`, exactly like `minecraft/` ships them.
        let dir = std::env::temp_dir().join(format!("mc-assets-mod-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("indexes")).unwrap();
        for prefix in ["ab", "cd", "ef"] {
            std::fs::create_dir_all(dir.join("objects").join(prefix)).unwrap();
        }
        let vanilla_json = "ab".repeat(20);
        let mod_json = "cd".repeat(20);
        let mod_ogg = "ef".repeat(20);
        std::fs::write(
            dir.join("objects/ab").join(&vanilla_json),
            r#"{"entity.player.levelup":{"sounds":[{"name":"entity/levelup"}]}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("objects/cd").join(&mod_json),
            r#"{"alpaca.ambient":{"subtitle":"subtitles.mymod.alpaca","sounds":[{"name":"mymod:alpaca/ambient","volume":0.5}]}}"#,
        )
        .unwrap();
        std::fs::write(dir.join("objects/ef").join(&mod_ogg), b"OggS fake").unwrap();
        std::fs::write(
            dir.join("indexes/modtest.json"),
            format!(
                r#"{{"objects":{{"minecraft/sounds.json":{{"hash":"{vanilla_json}"}},"minecraft/sounds/entity/levelup.ogg":{{"hash":"{mod_ogg}"}},"mymod/sounds.json":{{"hash":"{mod_json}"}},"mymod/sounds/alpaca/ambient.ogg":{{"hash":"{mod_ogg}"}}}}}}"#
            ),
        )
        .unwrap();

        let lib = SoundLibrary::load(&dir, "modtest").unwrap();
        assert_eq!(lib.event_count(), 2);
        // The Mod event resolves by its registry-style `namespace:event` name
        // and points at the Mod's own `.ogg` object.
        let resolved = lib.resolve("mymod:alpaca.ambient", 0).unwrap();
        assert!(resolved.path.ends_with(&mod_ogg));
        assert!((resolved.volume - 0.5).abs() < 1e-6);
        // Vanilla still resolves through the same library.
        assert!(lib.resolve("minecraft:entity.player.levelup", 0).is_some());
        // A namespaced lookup is not satisfied by another namespace.
        assert!(lib.resolve("othermod:alpaca.ambient", 0).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // -- MusicManager (`gva`) ----------------------------------------------

    fn overworld_ctx() -> MusicContext<'static> {
        MusicContext {
            screen_music: None,
            dimension: Some(MusicDimension::Overworld),
            eye_in_water: false,
            biome_plays_underwater_music: false,
            creative_flight_abilities: false,
            biome_music: None,
        }
    }

    #[test]
    fn music_manager_counts_down_then_starts_context_track() {
        let mut m = MusicManager::new(7);
        assert_eq!(m.next_song_delay(), 100);
        // MENU min/max are 20/600 but the *initial* delay is the ctor's 100.
        let mut played = None;
        for tick in 1..=100 {
            let cmds = m.tick(&MUSIC_MENU, false);
            if let Some(MusicCommand::Play(s)) =
                cmds.iter().find(|c| matches!(c, MusicCommand::Play(_)))
            {
                played = Some((tick, s.clone()));
                break;
            }
        }
        // delay 100 → decremented once per tick, fires when it reaches 0.
        assert_eq!(played, Some((100, "music.menu".to_string())));
        assert_eq!(m.playing_sound(), Some("music.menu"));
        assert_eq!(m.next_song_delay(), i32::MAX);
        // While the channel plays, `gva.a()` clamps `e = min(MAX, max_delay)`
        // without decrementing or starting another track.
        assert!(m.tick(&MUSIC_MENU, true).is_empty());
        assert_eq!(m.next_song_delay(), MUSIC_MENU.max_delay);
    }

    #[test]
    fn music_manager_end_boss_replaces_immediately() {
        let mut m = MusicManager::new(3);
        m.playing_sound = Some("music.game".to_string());
        m.next_song_delay = i32::MAX;

        // Context switches to the End with the dragon alive: DRAGON has
        // min=max=0 and replace=true → Stop+Play in the same tick.
        let cmds = m.tick(&MUSIC_END_BOSS, true);
        assert_eq!(
            cmds,
            vec![
                MusicCommand::Stop,
                MusicCommand::Play("music.dragon".to_string())
            ]
        );
        assert_eq!(m.playing_sound(), Some("music.dragon"));
        assert_eq!(m.next_song_delay(), i32::MAX);
    }

    #[test]
    fn music_manager_menu_context_also_replaces_immediately() {
        let mut m = MusicManager::new(5);
        m.playing_sound = Some("music.game".to_string());
        m.next_song_delay = i32::MAX;
        // MENU is replace=true with min 20/max 600: stop now, roll
        // nextInt(0, 10) then clamp — the channel must already be
        // stopped; a lucky 0 roll may restart `music.menu` the same tick.
        let cmds = m.tick(&MUSIC_MENU, true);
        assert_eq!(cmds.first(), Some(&MusicCommand::Stop));
        assert!(
            m.playing_sound().is_none() || m.playing_sound() == Some("music.menu"),
            "unexpected track: {:?}",
            m.playing_sound()
        );
        if m.playing_sound().is_none() {
            assert!(m.next_song_delay() <= 600);
            assert!(m.next_song_delay() >= -1);
        } else {
            assert_eq!(m.next_song_delay(), i32::MAX);
        }
    }

    #[test]
    fn music_manager_context_switch_clamps_delay_to_track_max() {
        let mut m = MusicManager::new(11);
        m.playing_sound = Some("music.game".to_string());
        m.next_song_delay = i32::MAX;
        // GAME → CREATIVE: both replace=false, so the channel keeps
        // playing — but `e = min(e, max_delay)` still applies, so the
        // parked MAX collapses into the new track's 24000 ceiling.
        let cmds = m.tick(&MUSIC_CREATIVE, true);
        assert!(cmds.is_empty(), "non-replace must not stop: {cmds:?}");
        assert_eq!(m.playing_sound(), Some("music.game"));
        // Parked Integer.MAX_VALUE collapses to the track's 24000 ceiling.
        assert_eq!(m.next_song_delay(), 24_000);

        // Same clamp on the finished-channel path: a biome track switch
        // while the channel ended rolls `min(e, nextInt(0, max_delay))`.
        let mut m2 = MusicManager::new(11);
        m2.playing_sound = Some("music.overworld.forest".to_string());
        m2.next_song_delay = i32::MAX;
        let biome = MusicTrack::new("music.overworld.desert", 12000, 24000, false);
        let cmds = m2.tick(&biome, false);
        // Delay may have hit <= 0 and started the desert track already.
        if m2.playing_sound().is_none() {
            assert!(m2.next_song_delay() < 24_000 && m2.next_song_delay() >= -1);
        } else {
            assert_eq!(m2.playing_sound(), Some("music.overworld.desert"));
            assert!(cmds.contains(&MusicCommand::Play("music.overworld.desert".to_string())));
        }
    }

    #[test]
    fn music_manager_non_replace_context_keeps_current_track() {
        let mut m = MusicManager::new(13);
        m.playing_sound = Some("music.menu".to_string());
        m.next_song_delay = i32::MAX;
        // Title → world join: GAME is replace=false, so the menu track
        // plays to completion before biome/game music takes over.
        let cmds = m.tick(&MUSIC_GAME, true);
        assert!(cmds.is_empty());
        assert_eq!(m.playing_sound(), Some("music.menu"));
        assert!(m.is_playing_music(&MUSIC_MENU));
        assert!(!m.is_playing_music(&MUSIC_GAME));
    }

    #[test]
    fn music_manager_finished_channel_rolls_gap_within_max_delay() {
        let mut m = MusicManager::new(17);
        m.playing_sound = Some("music.game".to_string());
        m.next_song_delay = i32::MAX;
        // Channel finished (`!gvf.c`): delay = min(MAX, nextInt(0, 24000])
        // then min(·, 24000) → a fresh roll inside [0, 24000], then -1.
        let cmds = m.tick(&MUSIC_GAME, false);
        // The finished channel is already this track, so vanilla issues no
        // Stop here and the gap is edited in place.
        assert!(
            !cmds.contains(&MusicCommand::Stop),
            "same-track finished channel must not stop: {cmds:?}"
        );
        assert_eq!(m.playing_sound(), None);
        assert!(m.next_song_delay() < 24_000 && m.next_song_delay() >= -1);
        // Same seed + same inputs → identical roll (deterministic RNG).
        let mut m2 = MusicManager::new(17);
        m2.playing_sound = Some("music.game".to_string());
        m2.next_song_delay = i32::MAX;
        m2.tick(&MUSIC_GAME, false);
        assert_eq!(m.next_song_delay(), m2.next_song_delay());
    }

    #[test]
    fn music_manager_stop_playing_pushes_delay_by_100() {
        let mut m = MusicManager::new(19);
        m.playing_sound = Some("music.game".to_string());
        m.next_song_delay = i32::MAX;
        assert_eq!(m.stop_playing(), vec![MusicCommand::Stop]);
        assert_eq!(m.playing_sound(), None);
        // wrapping iadd like the JVM: MAX + 100 wraps negative, then the
        // next tick's `min(e, max_delay)` leaves it negative → immediate
        // restart, exactly like vanilla's overflow.
        assert_eq!(m.next_song_delay(), i32::MAX.wrapping_add(100));
        // stopPlaying(Music) only fires for the playing track.
        m.playing_sound = Some("music.game".to_string());
        m.next_song_delay = 500;
        assert!(m.stop_playing_music(&MUSIC_MENU).is_empty());
        assert_eq!(m.stop_playing_music(&MUSIC_GAME), vec![MusicCommand::Stop]);
        assert_eq!(m.next_song_delay(), 600);
    }

    #[test]
    fn situational_music_selects_vanilla_contexts() {
        // No level/player → MENU regardless of anything else.
        let mut ctx = overworld_ctx();
        ctx.dimension = None;
        assert_eq!(situational_music(&ctx, false).sound, "music.menu");

        // Screen override (credits/win screen) wins over everything.
        ctx.screen_music = Some(MUSIC_CREDITS);
        assert_eq!(situational_music(&ctx, false).sound, "music.credits");
        ctx.screen_music = None;

        // End: dragon alive → dragon track; killed → end track.
        ctx.dimension = Some(MusicDimension::End { dragon_alive: true });
        assert_eq!(situational_music(&ctx, false).sound, "music.dragon");
        ctx.dimension = Some(MusicDimension::End {
            dragon_alive: false,
        });
        assert_eq!(situational_music(&ctx, false).sound, "music.end");

        // Underwater: needs eye-in-water AND the biome opt-in, and never
        // re-selects while the water track is already playing.
        ctx.dimension = Some(MusicDimension::Overworld);
        ctx.eye_in_water = true;
        ctx.biome_plays_underwater_music = true;
        assert_eq!(situational_music(&ctx, false).sound, "music.under_water");
        assert_eq!(situational_music(&ctx, true).sound, "music.game");
        ctx.eye_in_water = false;
        ctx.biome_plays_underwater_music = false;

        // Creative flight abilities → creative music, except in Nether.
        ctx.creative_flight_abilities = true;
        assert_eq!(situational_music(&ctx, false).sound, "music.creative");
        ctx.dimension = Some(MusicDimension::Nether);
        assert_eq!(situational_music(&ctx, false).sound, "music.game");
        ctx.dimension = Some(MusicDimension::Overworld);
        ctx.creative_flight_abilities = false;

        // Biome background music wins over the game default.
        let forest = context_music("music.overworld.forest");
        ctx.biome_music = Some(forest.clone());
        assert_eq!(situational_music(&ctx, false), forest);
        ctx.biome_music = None;
        assert_eq!(situational_music(&ctx, false).sound, "music.game");
        // Track delay tables match the `avn.a(jm)` constants.
        assert_eq!(forest.min_delay, 12_000);
        assert_eq!(forest.max_delay, 24_000);
        assert!(!forest.replace_current_music);
        // The vanilla constant table itself, as `avn.a`..`avn.e` register it.
        for (track, min_delay, max_delay) in [
            (MUSIC_MENU, 20, 600),
            (MUSIC_END, 6000, 24000),
            (MUSIC_END_BOSS, 0, 0),
        ] {
            assert_eq!(track.min_delay, min_delay, "{} min_delay", track.sound);
            assert_eq!(track.max_delay, max_delay, "{} max_delay", track.sound);
            assert!(
                track.replace_current_music,
                "{} must replace current music",
                track.sound
            );
        }
    }

    #[test]
    fn registry_table_keys_are_zero_based_wire_ordinals() {
        // `Registry.writeById` writes `ordinal + 1` and the decoder stores
        // `holder - 1` in `WireSoundEvent::registry_id`, so the table must be
        // keyed by ordinals. The previous table held the neighbouring number
        // (the +1 holder form for its first half, an eight-entry-shifted list
        // for the rest), so every holder-form lookup named a different event.
        assert_eq!(sound_fallback_name(7), Some("ambient.cave"));
        assert_eq!(sound_fallback_name(1114), Some("entity.player.levelup"));
        assert_eq!(sound_fallback_name(1361), Some("block.stone.break"));
        assert_eq!(sound_fallback_name(1610), None, "the table is a subset");
        assert_eq!(sound_fallback_name(u32::MAX), None);
        // The holder form is not a key: this is the old off-by-one convention.
        assert_ne!(sound_fallback_name(8), Some("ambient.cave"), "holder ids are not keys");
    }

    #[test]
    fn the_artifact_is_the_answer_and_the_table_is_its_subset() {
        // The production path reads `assets/sound_facts_1211.json`; the 30-row
        // table only answers when that artifact is not mounted. A checkout
        // without the artifact skips this half instead of failing.
        let Some(names) = sound_facts_names() else {
            eprintln!(
                "skipping the sound-facts assertion: run `{SOUND_FACTS_GENERATOR}` to \
                 generate {SOUND_FACTS_ARTIFACT}"
            );
            return;
        };
        assert_eq!(names.len(), 1611, "1.21.1 registers 1611 sound events");
        for ordinal in [0usize, 7, 992, 1114, 1361, 1427, 1610] {
            assert_eq!(sound_name_for_id(ordinal as u32), Some(names[ordinal].as_str()));
        }
        assert_eq!(sound_name_for_id(1611), None);
        assert_eq!(sound_name_for_id(u32::MAX), None);
        // Every fallback row must be the artifact's row at that ordinal: 17 of
        // the 30 were the neighbouring event before this lane re-derived them.
        for (ordinal, name) in SOUND_ID_TO_NAME {
            assert_eq!(names[*ordinal as usize], *name, "fallback row {ordinal}");
            assert_eq!(sound_name_for_id(*ordinal), Some(*name), "row {ordinal}");
        }
        assert!(SOUND_ID_TO_NAME.len() < names.len(), "the fallback became the table");
        let _ = std::io::stdout().flush();
    }

    #[test]
    fn a_foreign_or_corrupt_sound_facts_artifact_is_refused() {
        let path = Path::new(SOUND_FACTS_ARTIFACT);
        let pins = format!(
            r#"{{"format":{SOUND_FACTS_FORMAT},"minecraft":"{SOUND_FACTS_MINECRAFT}","extractor":"{SOUND_FACTS_EXTRACTOR}","jar_sha1":"{SOUND_FACTS_JAR_SHA1}","sound_events":["ambient.cave","step"]}}"#
        );
        let names = parse_sound_facts(pins.as_bytes(), path).expect("the pinned header loads");
        assert_eq!(names, vec!["ambient.cave".to_string(), "step".to_string()]);
        // Ordinals are positional, so a namespaced or repeated name would make
        // `sound_name_for_id` answer a name no lookup can be called with.
        for (what, body) in [
            ("namespace", pins.replace(r#""step""#, r#""minecraft:step""#)),
            ("duplicate", pins.replace(r#""step""#, r#""ambient.cave""#)),
            ("empty", pins.replace(r#""step""#, r#""""#)),
            ("another jar", pins.replace(SOUND_FACTS_JAR_SHA1, "0000000000000000000000000000000000000000")),
            ("another version", pins.replace(SOUND_FACTS_MINECRAFT, "1.20.6")),
            ("another format", pins.replace(r#""format":1"#, r#""format":2"#)),
            ("no rows", pins.replace(r#"["ambient.cave","step"]"#, "[]")),
        ] {
            assert!(
                parse_sound_facts(body.as_bytes(), path).is_err(),
                "accepted a {what} table"
            );
        }
        assert!(parse_sound_facts(&b"{"[..], path).is_err(), "accepted broken JSON");
        assert!(
            parse_sound_facts(&[0xffu8, 0xfe][..], path).is_err(),
            "accepted non-UTF-8"
        );
    }

    /// Parse a single `sounds.json` event body through the production path.
    fn def_of(body: &str) -> Result<SoundEventDef, String> {
        let doc = parse_json(body, MAX_ASSET_JSON_NODES).expect("fixture is valid JSON");
        parse_sound_event_def(&doc)
    }

    #[test]
    fn sampled_float_reads_bare_floats_and_defaults_to_one() {
        // Vanilla `SoundEventRegistrationSerializer`: `GsonHelper.getAsFloat`
        // for both keys, `1.0` when the key is absent.
        let def = def_of(r#"{"sounds":[{"name":"a/b","volume":0.8,"pitch":1.2}]}"#).unwrap();
        assert_eq!(def.variants.len(), 1);
        assert!((def.variants[0].volume - 0.8).abs() < 1e-6);
        assert!((def.variants[0].pitch - 1.2).abs() < 1e-6);

        let def = def_of(r#"{"sounds":[{"name":"a/b"}]}"#).unwrap();
        assert_eq!(def.variants[0].volume, 1.0);
        assert_eq!(def.variants[0].pitch, 1.0);
    }

    #[test]
    fn sampled_float_rejects_codec_object_forms() {
        // `ConstantFloat`/`UniformFloat` are the *codec* shapes for loot tables
        // and worldgen; `sounds.json` reads a bare float, so an object is a
        // `JsonSyntaxException` in vanilla and must fail closed here instead of
        // silently becoming 1.0 — or of being accepted as a range Megu invented.
        for body in [
            r#"{"sounds":[{"name":"a/b","volume":{"type":"constant","value":0.8}}]}"#,
            r#"{"sounds":[{"name":"a/b","volume":{"type":"uniform","value":{"min_inclusive":0.8,"max_exclusive":1.2}}}]}"#,
            r#"{"sounds":[{"name":"a/b","pitch":{"min_inclusive":0.8,"max_exclusive":1.2}}]}"#,
        ] {
            let err = def_of(body).expect_err("object form must be rejected");
            assert!(
                err.contains("volume") || err.contains("pitch"),
                "diagnostic must name the key: {err}"
            );
        }
    }

    #[test]
    fn sampled_float_rejects_zero_negative_and_overflowing_values() {
        // `Validate.isTrue(value > 0)` in vanilla; the finite check is Megu's
        // documented hardening (`Float.parseFloat("1e40")` is positive
        // infinity and would otherwise give an infinite audible range).
        for body in [
            r#"{"sounds":[{"name":"a/b","volume":0}]}"#,
            r#"{"sounds":[{"name":"a/b","volume":-0.5}]}"#,
            r#"{"sounds":[{"name":"a/b","pitch":0}]}"#,
            r#"{"sounds":[{"name":"a/b","volume":1e40}]}"#,
        ] {
            assert!(
                def_of(body).is_err(),
                "invalid SampledFloat must fail closed: {body}"
            );
        }
    }

    #[test]
    fn invalid_sounds_document_is_skipped_without_losing_the_library() {
        // Vanilla granularity: `SoundManager` logs the offending pack's
        // `sounds.json` and keeps the rest, so one bad Mod namespace must not
        // turn the whole session into placeholder tones.
        let dir = std::env::temp_dir().join(format!("mc-assets-invalid-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("indexes")).unwrap();
        for prefix in ["ab", "cd", "ef"] {
            std::fs::create_dir_all(dir.join("objects").join(prefix)).unwrap();
        }
        let good = "ab".repeat(20);
        let bad = "cd".repeat(20);
        let ogg = "ef".repeat(20);
        std::fs::write(
            dir.join("objects/ab").join(&good),
            r#"{"entity.player.levelup":{"sounds":[{"name":"entity/levelup","volume":0.8}]}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("objects/cd").join(&bad),
            r#"{"brokenmod.boom":{"sounds":[{"name":"brokenmod:boom","volume":0}]}}"#,
        )
        .unwrap();
        std::fs::write(dir.join("objects/ef").join(&ogg), b"OggS fake").unwrap();
        std::fs::write(
            dir.join("indexes/invalid.json"),
            format!(
                r#"{{"objects":{{"minecraft/sounds.json":{{"hash":"{good}"}},"minecraft/sounds/entity/levelup.ogg":{{"hash":"{ogg}"}},"brokenmod/sounds.json":{{"hash":"{bad}"}}}}}}"#
            ),
        )
        .unwrap();

        let lib = SoundLibrary::load(&dir, "invalid").expect("the valid document still loads");
        assert_eq!(lib.event_count(), 1, "only the valid document merged");
        let resolved = lib
            .resolve("entity.player.levelup", 0)
            .expect("vanilla event still resolves");
        assert!((resolved.volume - 0.8).abs() < 1e-6);
        assert!(lib.resolve("brokenmod:boom", 0).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
