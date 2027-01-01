// SPDX-License-Identifier: LGPL-3.0-or-later
//! Canonical mod synchronization wire codecs shared by server and client.
//!
//! `MRS1` is the dynamic mod-registry frame on channel
//! `megu:mod_registry_sync_v1`:
//!
//! ```text
//! MRS1 | u16 version | u32 base_block_state_id | u32 base_item_id
//!      | u32 block_state_count | block states... | u32 item_count | items...
//!      | u32 crc32_ieee(all preceding bytes)
//! block state = u32 state_id | u16len block_id | u16 property_count
//!             | (u16len key | u16len value)* | [u8 facts_byte on v2]
//! item        = u32 item_id | u16len item_id
//! ```
//!
//! Version 2 differs only by the trailing per-state `facts_byte`
//! `(luminance << 4) | opacity`; version 1 decoders derive the same value
//! through the generic rules below. State ids, item ids, and property keys are
//! strictly monotonic. All integers are big-endian and all strings are non-empty
//! UTF-8 with `u16` byte lengths.
//!
//! The canonical per-state property cap is 64, the cap enforced by the registry
//! planner and server decoder. Some older client-side code used 4,096 as a
//! local pre-allocation ceiling; that value is documented as
//! [`MAX_MRS1_LEGACY_CLIENT_PROPERTY_BUDGET`] but is not the interoperable wire
//! contract. Canonical encoders and decoders therefore reject 65 or more
//! properties, eliminating the server/client drift rather than widening the
//! server contract after the fact.
//!
//! `MSY1` is the mod-sync manifest on channel `megu:mod_sync_v1`:
//!
//! ```text
//! MSY1 | u16 count | entries...
//! entry = u8 mod_id_len | mod_id | u8 file_name_len | file_name
//!       | u16be download_url_len | download_url | u64be size_bytes
//!       | 32-byte sha256 digest
//! ```
//!
//! MSY1 structural validation (safe mod id, jailed `.jar` basename, HTTPS URL
//! syntax, digest and size bounds) is part of the wire contract. CDN/mirror
//! trust is client policy layered above it and is exposed separately through
//! [`validate_msy1_canonical_download_url`].

use std::collections::BTreeMap;

/// Protocol 767 custom-payload channel carrying `MRS1` frames.
pub const MOD_REGISTRY_SYNC_CHANNEL: &str = "megu:mod_registry_sync_v1";
/// Protocol 767 custom-payload channel carrying `MSY1` manifests.
pub const MOD_SYNC_CHANNEL: &str = "megu:mod_sync_v1";

pub const MRS1_MAGIC: [u8; 4] = *b"MRS1";
pub const MRS1_VERSION_V1: u16 = 1;
pub const MRS1_VERSION_V2: u16 = 2;
pub const MRS1_VERSION_V3: u16 = 3;

/// `Mrs1VisualFacts::visual_flags` render-layer bits (bits `0..=1`).
pub const MRS1_LAYER_SOLID: u8 = 0;
pub const MRS1_LAYER_CUTOUT: u8 = 1;
pub const MRS1_LAYER_CUTOUT_MIPPED: u8 = 2;
pub const MRS1_LAYER_TRANSLUCENT: u8 = 3;
/// `Mrs1VisualFacts::visual_flags` bit 2: state carries water (`waterlogged=true`).
pub const MRS1_FLAG_WATERLOGGED: u8 = 1 << 2;
/// `Mrs1VisualFacts::visual_flags` bit 3: skip face between identical states (e.g. stained glass).
pub const MRS1_FLAG_SAME_STATE_CULL: u8 = 1 << 3;
/// `Mrs1VisualFacts::occlusion_mask` bits `0..=5`: 6-face occlusion bitmask.
pub const MRS1_OCC_ALL_FACES: u8 = 0x3f;
/// `Mrs1VisualFacts::occlusion_mask` bit 6: Vanilla `BlockState.isSolidRender()`.
pub const MRS1_OCC_SOLID_RENDER: u8 = 1 << 6;
/// `Mrs1VisualFacts::occlusion_mask` bit 7: state has a non-empty collision shape.
pub const MRS1_OCC_HAS_COLLISION: u8 = 1 << 7;
/// `Mrs1VisualFacts::tint_lane` values.
pub const MRS1_TINT_NONE: u8 = 0;
pub const MRS1_TINT_GRASS: u8 = 1;
pub const MRS1_TINT_FOLIAGE: u8 = 2;
pub const MRS1_TINT_WATER: u8 = 3;
pub const MAX_MRS1_BLOCK_STATES: usize = 65_536;
pub const MAX_MRS1_ITEMS: usize = 65_536;
/// Canonical producer/consumer property cap for one block state.
pub const MAX_MRS1_PROPERTIES_PER_STATE: usize = 64;
/// Historical client-only allocation ceiling. Frames in the 65..=4096 range
/// are not canonical because the server-side contract rejects them.
pub const MAX_MRS1_LEGACY_CLIENT_PROPERTY_BUDGET: usize = 4_096;
pub const MAX_MRS1_STRING_BYTES: usize = u16::MAX as usize;
pub const MAX_MRS1_FRAME_BYTES: usize = 8 * 1024 * 1024;
/// Facts byte of an opaque, non-luminous full cube (`0x0f`).
pub const MRS1_DEFAULT_FACTS_BYTE: u8 = 0x0f;

pub const MSY1_MAGIC: [u8; 4] = *b"MSY1";
pub const MAX_MSY1_MODS: usize = 512;
pub const MAX_MSY1_MOD_ID_LEN: usize = 128;
pub const MAX_MSY1_FILE_NAME_LEN: usize = 255;
pub const MAX_MSY1_URL_LEN: usize = 2048;
pub const MAX_MSY1_JAR_BYTES: u64 = 256 * 1024 * 1024;
const MIN_MSY1_ENTRY_WIRE_BYTES: usize = 1 + 1 + 2 + 8 + 32;
/// Canonical trusted mod-host CDNs. This is client download policy, not a
/// structural property required to parse the frame.
pub const TRUSTED_MSY1_CDN_HOSTS: &[&str] = &[
    "cdn.modrinth.com",
    "edge.forgecdn.net",
    "mediafilez.forgecdn.net",
];

/// Protocol 767 custom-payload channel carrying license-clean `MMT1`
/// distribution manifests.
pub const MOD_MANIFEST_CHANNEL: &str = "megu:mod_manifest_v1";

/// Canonical path suffixes for kinetic sync/update custom payload channels,
/// matching any mod namespace that speaks the `KNT1` wire contract.
pub const KINETIC_SYNC_CHANNEL_PATH: &str = "kinetic_sync_v1";
pub const KINETIC_UPDATE_CHANNEL_PATH: &str = "kinetic_update_v1";

/// Namespace-generic predicate: `true` when `channel` is
/// `<namespace>:kinetic_sync_v1` or `<namespace>:kinetic_update_v1` with a
/// valid non-empty namespace.
pub fn is_kinetic_channel_id(channel: &str) -> bool {
    let Some((namespace, path)) = channel.split_once(':') else {
        return false;
    };
    !namespace.is_empty()
        && matches!(path, KINETIC_SYNC_CHANNEL_PATH | KINETIC_UPDATE_CHANNEL_PATH)
}

pub const MMT1_MAGIC: [u8; 4] = *b"MMT1";
pub const MAX_MMT1_ENTRIES: usize = 512;
pub const MAX_MMT1_ID_LEN: usize = 128;
pub const MAX_MMT1_VERSION_LEN: usize = 128;
pub const MAX_MMT1_LICENSE_LEN: usize = 128;
pub const MAX_MMT1_PROJECT_ID_LEN: usize = 128;
pub const MAX_MMT1_VERSION_ID_LEN: usize = 128;
pub const MAX_MMT1_URL_LEN: usize = MAX_MSY1_URL_LEN;
pub const MAX_MMT1_FRAME_BYTES: usize = 8 * 1024 * 1024;
/// Smallest legal entry: source tag + two `u16` string lengths + digest +
/// flags + fallback + license length, with every string empty.
const MIN_MMT1_ENTRY_WIRE_BYTES: usize = 1 + 2 + 2 + 32 + 1 + 1 + 2;

fn err(message: impl Into<String>) -> String {
    message.into()
}

// ---------------------------------------------------------------------------
// DMO1 — runtime (modded) `MenuType` screens
// ---------------------------------------------------------------------------

/// Custom-payload channel a server opens a modded `MenuType` screen on.
///
/// Vanilla's `ClientboundOpenScreenPacket` names a `minecraft:menu` registry
/// id; a mod's `MenuType` has no such id on a Megu client, so its descriptor
/// travels once per open on this channel:
///
/// ```text
/// DMO1 | u8 version | u8 flags | u8 window_id | u16len menu_id
///      | u16len title | u16 panel_w | u16 panel_h | u8 has_texture
///      | [u16len texture] | u16 slot_count
///      | slot_count * (u16 index | i16 x | i16 y | u8 kind) | u16 bar_count
///      | bar_count  * (u16 property | u16 max_property | u8 kind
///                     | i16 x | i16 y | u16 w | u16 h)
/// ```
///
/// The frame codec itself lives with the ABI it belongs to:
/// `megu-client-ui::gui_bridge::{encode_dynamic_menu_open,
/// decode_dynamic_menu_open}` — the Tier-2 GUI ABI crate that also owns the
/// `GGB1` draw-op frame. It is deliberately not mirrored here: `megu-client-ui`
/// is the zero-dependency ABI crate (it cannot depend on `megu-proto`), so a
/// second implementation in this module would be a second authority for one
/// byte layout, while every frame that *is* here is a big-endian
/// registry/manifest frame and the GUI ABI is little-endian.
///
/// trademark-hygiene:allow Megu's own `megu:mod_menu_open_v1` wire channel name
pub const MOD_MENU_OPEN_CHANNEL: &str = "megu:mod_menu_open_v1";

// ---------------------------------------------------------------------------
// MRS1 physical facts derivation
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mrs1Shape {
    Empty,
    Thin,
    Partial,
    Leaves,
    Liquid,
    Full,
}

fn mrs1_block_shape(path: &str) -> Mrs1Shape {
    // `_block` names are cubes first: `grass_block` must not read as `grass`.
    if path == "block" || path.ends_with("_block") {
        return Mrs1Shape::Full;
    }
    // Suffixes, not substrings: `fluid_pipe` and `water_wheel` are mounts,
    // not fluids.
    if ["water", "lava", "fluid", "liquid"]
        .iter()
        .any(|k| path.ends_with(k))
    {
        return Mrs1Shape::Liquid;
    }
    if path.contains("leaves") {
        return Mrs1Shape::Leaves;
    }
    const EMPTY: &[&str] = &[
        "torch", "rail", "flower", "sapling", "crop", "vine", "wire", "button", "lever", "sign",
        "banner", "candle", "mushroom", "fern", "coral", "reed", "lichen", "grass", "plant",
        "seed",
    ];
    if EMPTY.iter().any(|k| path.contains(k)) {
        return Mrs1Shape::Empty;
    }
    const THIN: &[&str] = &[
        "glass",
        "pane",
        "grate",
        "bars",
        "chain",
        "lantern",
        "pipe",
        "shaft",
        "belt",
        "cogwheel",
        "wheel",
        "funnel",
        "chute",
        "spout",
        "depot",
        "basin",
        "pump",
        "bearing",
        "ladder",
        "scaffold",
        "frame",
        "pressure_plate",
        "door",
        "trapdoor",
        "hopper",
        "cauldron",
        "anvil",
        "conduit",
    ];
    if THIN.iter().any(|k| path.contains(k)) {
        return Mrs1Shape::Thin;
    }
    const PARTIAL: &[&str] = &[
        "slab", "stair", "fence", "wall", "carpet", "snow", "path", "farmland",
    ];
    if PARTIAL.iter().any(|k| path.contains(k)) || path.ends_with("_bed") {
        return Mrs1Shape::Partial;
    }
    Mrs1Shape::Full
}

fn mrs1_state_luminance(path: &str, properties: &[(String, String)]) -> u8 {
    let base = if path.contains("magma") {
        7
    } else if [
        "lamp",
        "lantern",
        "torch",
        "glow",
        "blaze_burner",
        "light",
        "crystal",
        "luminous",
        "forge",
    ]
    .iter()
    .any(|k| path.contains(k))
    {
        14
    } else {
        0
    };
    let mut luminance = base;
    for (key, value) in properties {
        match (key.as_str(), value.as_str()) {
            ("lit", "true") => luminance = 15,
            ("lit", _) => luminance = 0,
            ("blaze", level) => {
                luminance = match level {
                    "seething" => 15,
                    "kindled" => 11,
                    "smouldering" => 7,
                    _ => 0,
                }
            }
            ("powered", "true") if base > 0 => luminance = 15,
            _ => {}
        }
    }
    luminance.min(15)
}

fn mrs1_state_opacity(path: &str, properties: &[(String, String)]) -> u8 {
    let mut opacity = match mrs1_block_shape(path) {
        Mrs1Shape::Empty | Mrs1Shape::Thin => 0,
        Mrs1Shape::Partial | Mrs1Shape::Leaves | Mrs1Shape::Liquid => 1,
        Mrs1Shape::Full => 15,
    };
    // Carried water dims light by one level even on a transparent mount.
    if opacity == 0
        && properties
            .iter()
            .any(|(k, v)| k == "waterlogged" && v == "true")
    {
        opacity = 1;
    }
    opacity
}

/// `(luminance << 4) | opacity` for one mod block state, derived through the
/// same generic name/property rules on every peer. This is what v2 carries on
/// the wire and what v1 implies.
pub fn derive_mrs1_facts_byte(block_id: &str, properties: &[(String, String)]) -> u8 {
    let path = block_id.rsplit(':').next().unwrap_or(block_id);
    (mrs1_state_luminance(path, properties) << 4) | mrs1_state_opacity(path, properties)
}

// ---------------------------------------------------------------------------
// MRS1 registry frame
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mrs1BlockStateEntry {
    pub state_id: u32,
    pub block_id: String,
    /// Property pairs in strictly ascending key order — the canonical wire
    /// order produced by the registry planner.
    pub properties: Vec<(String, String)>,
}

impl Mrs1BlockStateEntry {
    pub fn facts_byte(&self) -> u8 {
        derive_mrs1_facts_byte(&self.block_id, &self.properties)
    }
}

/// Registry content encoded in one `MRS1` frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mrs1Registry {
    pub base_block_state_id: u32,
    pub base_item_id: u32,
    pub block_states: Vec<Mrs1BlockStateEntry>,
    pub items: BTreeMap<u32, String>,
}

/// Per-state visual/occlusion/tint metadata carried losslessly by `MRS1` v3
/// (and derived deterministically for legacy v1/v2 frames).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mrs1VisualFacts {
    /// Bits `0..=1`: render layer (`SOLID`/`CUTOUT`/`CUTOUT_MIPPED`/`TRANSLUCENT`);
    /// bit 2: `WATERLOGGED`; bit 3: `SAME_STATE_CULL`.
    pub visual_flags: u8,
    /// Bits `0..=5`: 6-face occlusion bitmask; bit 6: `SOLID_RENDER`; bit 7: `HAS_COLLISION`.
    pub occlusion_mask: u8,
    /// Biome tint lane (`NONE`/`GRASS`/`FOLIAGE`/`WATER`).
    pub tint_lane: u8,
}

impl Mrs1VisualFacts {
    pub fn from_legacy(facts_byte: u8, properties: &[(String, String)]) -> Self {
        let opacity = facts_byte & 0x0f;
        let waterlogged = properties
            .iter()
            .any(|(k, v)| k == "waterlogged" && v == "true");
        let opaque_full = opacity >= 15 && !waterlogged;
        Self {
            visual_flags: if opaque_full {
                MRS1_LAYER_SOLID
            } else {
                MRS1_LAYER_CUTOUT | if waterlogged { MRS1_FLAG_WATERLOGGED } else { 0 }
            },
            occlusion_mask: if opaque_full {
                MRS1_OCC_ALL_FACES | MRS1_OCC_SOLID_RENDER | MRS1_OCC_HAS_COLLISION
            } else {
                MRS1_OCC_HAS_COLLISION
            },
            tint_lane: MRS1_TINT_NONE,
        }
    }

    pub fn to_bytes(self) -> [u8; 3] {
        [self.visual_flags, self.occlusion_mask, self.tint_lane]
    }

    pub fn from_bytes(bytes: [u8; 3]) -> Self {
        Self {
            visual_flags: bytes[0],
            occlusion_mask: bytes[1],
            tint_lane: bytes[2],
        }
    }
}

/// Decoded registry. `facts_bytes` and `visual_facts` are parallel to
/// `block_states`: wire bytes for v2/v3 frames, derived bytes for earlier versions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DecodedMrs1Registry {
    pub base_block_state_id: u32,
    pub base_item_id: u32,
    pub block_states: Vec<Mrs1BlockStateEntry>,
    pub facts_bytes: Vec<u8>,
    pub visual_facts: Vec<Mrs1VisualFacts>,
    pub items: BTreeMap<u32, String>,
    pub version: u16,
}

fn valid_mrs1_string(value: &str) -> bool {
    !value.is_empty() && value.len() <= MAX_MRS1_STRING_BYTES
}

fn validate_mrs1_registry(registry: &Mrs1Registry) -> Result<(), String> {
    if registry.block_states.len() > MAX_MRS1_BLOCK_STATES {
        return Err(err("MRS1 block state count exceeds canonical cap"));
    }
    if registry.items.len() > MAX_MRS1_ITEMS {
        return Err(err("MRS1 item count exceeds canonical cap"));
    }
    let mut previous_state = None;
    for entry in &registry.block_states {
        if entry.state_id < registry.base_block_state_id
            || previous_state.is_some_and(|previous| entry.state_id <= previous)
        {
            return Err(err(
                "MRS1 block state ids must be monotonic and at/above base",
            ));
        }
        previous_state = Some(entry.state_id);
        if !valid_mrs1_string(&entry.block_id) {
            return Err(err("invalid MRS1 block id string"));
        }
        if entry.properties.len() > MAX_MRS1_PROPERTIES_PER_STATE {
            return Err(err("MRS1 property count exceeds canonical cap"));
        }
        let mut previous_key: Option<&str> = None;
        for (key, value) in &entry.properties {
            if !valid_mrs1_string(key) || !valid_mrs1_string(value) {
                return Err(err("invalid MRS1 property string"));
            }
            if previous_key.is_some_and(|previous| key.as_str() <= previous) {
                return Err(err("MRS1 property keys must be strictly ascending"));
            }
            previous_key = Some(key);
        }
    }
    let mut previous_item = None;
    for (id, name) in &registry.items {
        if *id < registry.base_item_id || previous_item.is_some_and(|previous| *id <= previous) {
            return Err(err("MRS1 item ids must be monotonic and at/above base"));
        }
        previous_item = Some(*id);
        if !valid_mrs1_string(name) {
            return Err(err("invalid MRS1 item string"));
        }
    }
    Ok(())
}

fn put_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn put_mrs1_string(out: &mut Vec<u8>, value: &str) {
    put_u16(out, value.len() as u16);
    out.extend_from_slice(value.as_bytes());
}

/// Encode one canonical `MRS1` frame at version 1 or 2. Encoded bytes are
/// identical to the deployed server implementation for every valid registry.
pub fn encode_mrs1_frame(registry: &Mrs1Registry, version: u16) -> Result<Vec<u8>, String> {
    if version != MRS1_VERSION_V1 && version != MRS1_VERSION_V2 {
        return Err(err("unsupported MRS1 encoder version"));
    }
    validate_mrs1_registry(registry)?;
    let mut out = Vec::new();
    out.extend_from_slice(&MRS1_MAGIC);
    put_u16(&mut out, version);
    put_u32(&mut out, registry.base_block_state_id);
    put_u32(&mut out, registry.base_item_id);
    put_u32(&mut out, registry.block_states.len() as u32);
    for entry in &registry.block_states {
        put_u32(&mut out, entry.state_id);
        put_mrs1_string(&mut out, &entry.block_id);
        put_u16(&mut out, entry.properties.len() as u16);
        for (key, value) in &entry.properties {
            put_mrs1_string(&mut out, key);
            put_mrs1_string(&mut out, value);
        }
        if version == MRS1_VERSION_V2 {
            out.push(entry.facts_byte());
        }
    }
    put_u32(&mut out, registry.items.len() as u32);
    for (id, name) in &registry.items {
        put_u32(&mut out, *id);
        put_mrs1_string(&mut out, name);
    }
    if out.len() + 4 > MAX_MRS1_FRAME_BYTES {
        return Err(err("MRS1 frame exceeds byte budget"));
    }
    let checksum = megu_core::hash::crc32_ieee(&out);
    put_u32(&mut out, checksum);
    Ok(out)
}

pub fn encode_mrs1_frame_v1(registry: &Mrs1Registry) -> Result<Vec<u8>, String> {
    encode_mrs1_frame(registry, MRS1_VERSION_V1)
}

pub fn encode_mrs1_frame_v2(registry: &Mrs1Registry) -> Result<Vec<u8>, String> {
    encode_mrs1_frame(registry, MRS1_VERSION_V2)
}

/// Encode one canonical `MRS1` v3 frame carrying explicit `(facts_byte, visual_facts)`
/// per block state so modded translucent, partial-occlusion, waterlogged, and
/// biome-tinted blocks cross the wire losslessly.
pub fn encode_mrs1_frame_v3(
    registry: &Mrs1Registry,
    facts_bytes: &[u8],
    visual_facts: &[Mrs1VisualFacts],
) -> Result<Vec<u8>, String> {
    validate_mrs1_registry(registry)?;
    if facts_bytes.len() != registry.block_states.len()
        || visual_facts.len() != registry.block_states.len()
    {
        return Err(err("MRS1 v3 facts/visual_facts length mismatch"));
    }
    let mut out = Vec::new();
    out.extend_from_slice(&MRS1_MAGIC);
    put_u16(&mut out, MRS1_VERSION_V3);
    put_u32(&mut out, registry.base_block_state_id);
    put_u32(&mut out, registry.base_item_id);
    put_u32(&mut out, registry.block_states.len() as u32);
    for (idx, entry) in registry.block_states.iter().enumerate() {
        put_u32(&mut out, entry.state_id);
        put_mrs1_string(&mut out, &entry.block_id);
        put_u16(&mut out, entry.properties.len() as u16);
        for (key, value) in &entry.properties {
            put_mrs1_string(&mut out, key);
            put_mrs1_string(&mut out, value);
        }
        out.push(facts_bytes[idx]);
        out.extend_from_slice(&visual_facts[idx].to_bytes());
    }
    put_u32(&mut out, registry.items.len() as u32);
    for (id, name) in &registry.items {
        put_u32(&mut out, *id);
        put_mrs1_string(&mut out, name);
    }
    if out.len() + 4 > MAX_MRS1_FRAME_BYTES {
        return Err(err("MRS1 frame exceeds byte budget"));
    }
    let checksum = megu_core::hash::crc32_ieee(&out);
    put_u32(&mut out, checksum);
    Ok(out)
}

/// Shared bounded big-endian slice reader for `MRS1`, `MSY1`, and `MMT1` frames.
struct FrameReader<'a> {
    bytes: &'a [u8],
    cursor: usize,
    tag: &'static str,
    eof_noun: &'static str,
}

impl<'a> FrameReader<'a> {
    fn new(bytes: &'a [u8], cursor: usize, tag: &'static str, eof_noun: &'static str) -> Self {
        Self {
            bytes,
            cursor,
            tag,
            eof_noun,
        }
    }

    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.cursor)
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], String> {
        let end = self
            .cursor
            .checked_add(len)
            .filter(|end| *end <= self.bytes.len())
            .ok_or_else(|| format!("truncated {} {}", self.tag, self.eof_noun))?;
        let out = &self.bytes[self.cursor..end];
        self.cursor = end;
        Ok(out)
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_be_bytes(
            self.take(2)?
                .try_into()
                .map_err(|_| format!("truncated {} u16", self.tag))?,
        ))
    }

    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_be_bytes(
            self.take(4)?
                .try_into()
                .map_err(|_| format!("truncated {} u32", self.tag))?,
        ))
    }

    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_be_bytes(
            self.take(8)?
                .try_into()
                .map_err(|_| format!("truncated {} u64", self.tag))?,
        ))
    }

    fn mrs1_string(&mut self) -> Result<String, String> {
        let len = usize::from(self.u16()?);
        if len == 0 || len > MAX_MRS1_STRING_BYTES {
            return Err(err("invalid MRS1 string length"));
        }
        String::from_utf8(self.take(len)?.to_vec()).map_err(|_| err("invalid MRS1 UTF-8"))
    }

    fn bounded_string(&mut self, len: usize, cap: usize, what: &str) -> Result<String, String> {
        if len > cap {
            return Err(format!("{} {what} length exceeds cap", self.tag));
        }
        let bytes = self.take(len)?;
        String::from_utf8(bytes.to_vec()).map_err(|_| format!("invalid {} {what} UTF-8", self.tag))
    }

    fn string(&mut self, cap: usize, what: &str) -> Result<String, String> {
        let len = usize::from(self.u16()?);
        self.bounded_string(len, cap, what)
    }
}

/// Decode one canonical `MRS1` v1/v2 frame. Checksum, truncation, trailing
/// bytes, monotonicity, canonical budgets and string validity all fail closed.
pub fn decode_mrs1_frame(bytes: &[u8]) -> Result<DecodedMrs1Registry, String> {
    if bytes.len() > MAX_MRS1_FRAME_BYTES {
        return Err(err("MRS1 frame exceeds byte budget"));
    }
    if bytes.len() < 4 + 2 + 4 + 4 + 4 + 4 + 4 {
        return Err(err("truncated MRS1 frame"));
    }
    let payload_len = bytes.len() - 4;
    let expected_crc = u32::from_be_bytes(
        bytes[payload_len..]
            .try_into()
            .map_err(|_| err("truncated MRS1 crc32"))?,
    );
    if megu_core::hash::crc32_ieee(&bytes[..payload_len]) != expected_crc {
        return Err(err("MRS1 crc32 mismatch"));
    }
    let mut reader = FrameReader::new(&bytes[..payload_len], 0, "MRS1", "frame");
    if reader.take(4)? != MRS1_MAGIC {
        return Err(err("invalid MRS1 magic"));
    }
    let version = reader.u16()?;
    if version != MRS1_VERSION_V1 && version != MRS1_VERSION_V2 && version != MRS1_VERSION_V3 {
        return Err(err("unsupported MRS1 version"));
    }
    let has_wire_facts = version >= MRS1_VERSION_V2;
    let has_visual_facts = version == MRS1_VERSION_V3;
    let base_block_state_id = reader.u32()?;
    let base_item_id = reader.u32()?;
    let state_count = reader.u32()? as usize;
    if state_count > MAX_MRS1_BLOCK_STATES {
        return Err(err("MRS1 block state count exceeds canonical cap"));
    }
    // Each MRS1 block state consumes at least: state_id (4) + block_id len (2)
    // + block_id (>=1) + property_count (2) + v2 facts (1) + v3 visual (3).
    let min_state_bytes = 9 + usize::from(has_wire_facts) + if has_visual_facts { 3 } else { 0 };
    if state_count > reader.remaining() / min_state_bytes {
        return Err(err("MRS1 declared block state count exceeds remaining body"));
    }
    let mut block_states = Vec::with_capacity(state_count);
    let mut facts_bytes = Vec::with_capacity(state_count);
    let mut visual_facts = Vec::with_capacity(state_count);
    let mut previous_state = None;
    for _ in 0..state_count {
        let state_id = reader.u32()?;
        if state_id < base_block_state_id
            || previous_state.is_some_and(|previous| state_id <= previous)
        {
            return Err(err("non-monotonic MRS1 block state id"));
        }
        previous_state = Some(state_id);
        let block_id = reader.mrs1_string()?;
        let property_count = usize::from(reader.u16()?);
        if property_count > MAX_MRS1_PROPERTIES_PER_STATE {
            return Err(err("MRS1 property count exceeds canonical cap"));
        }
        let mut properties = Vec::with_capacity(property_count.min(reader.remaining() / 6));
        let mut previous_key: Option<String> = None;
        for _ in 0..property_count {
            let key = reader.mrs1_string()?;
            if previous_key
                .as_ref()
                .is_some_and(|previous| key <= *previous)
            {
                return Err(err("MRS1 property keys must be strictly ascending"));
            }
            previous_key = Some(key.clone());
            properties.push((key, reader.mrs1_string()?));
        }
        let facts_byte = if has_wire_facts {
            reader.take(1)?[0]
        } else {
            derive_mrs1_facts_byte(&block_id, &properties)
        };
        let visual = if has_visual_facts {
            let b = reader.take(3)?;
            Mrs1VisualFacts::from_bytes([b[0], b[1], b[2]])
        } else {
            Mrs1VisualFacts::from_legacy(facts_byte, &properties)
        };
        facts_bytes.push(facts_byte);
        visual_facts.push(visual);
        block_states.push(Mrs1BlockStateEntry {
            state_id,
            block_id,
            properties,
        });
    }
    let item_count = reader.u32()? as usize;
    if item_count > MAX_MRS1_ITEMS {
        return Err(err("MRS1 item count exceeds canonical cap"));
    }
    let mut items = BTreeMap::new();
    let mut previous_item = None;
    for _ in 0..item_count {
        let id = reader.u32()?;
        if id < base_item_id || previous_item.is_some_and(|previous| id <= previous) {
            return Err(err("non-monotonic MRS1 item id"));
        }
        previous_item = Some(id);
        items.insert(id, reader.mrs1_string()?);
    }
    if reader.cursor != reader.bytes.len() {
        return Err(err("trailing bytes in MRS1 frame"));
    }
    Ok(DecodedMrs1Registry {
        base_block_state_id,
        base_item_id,
        block_states,
        facts_bytes,
        visual_facts,
        items,
        version,
    })
}

// ---------------------------------------------------------------------------
// MSY1 manifest validation and wire codec
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Msy1Entry {
    pub mod_id: String,
    pub file_name: String,
    pub download_url: String,
    /// Lowercase 64-character SHA-256 hex. Uppercase input is accepted by
    /// structure validation but decoders always render lowercase, matching
    /// the deployed server codec.
    pub sha256_hex: String,
    pub size_bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Msy1Manifest {
    pub entries: Vec<Msy1Entry>,
}

/// Lowercase hex rendering of a 32-byte digest.
pub fn msy1_digest_hex(digest: &[u8; 32]) -> String {
    megu_core::crypto::hex_encode(digest)
}

/// Parse a strict 64-hex-character SHA-256 digest (either case).
pub fn parse_msy1_sha256_hex(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !text.is_ascii() {
        return None;
    }
    let bytes = text.as_bytes();
    let mut out = [0u8; 32];
    for i in 0..32 {
        let hi = (bytes[2 * i] as char).to_digit(16)?;
        let lo = (bytes[2 * i + 1] as char).to_digit(16)?;
        out[i] = ((hi << 4) | lo) as u8;
    }
    Some(out)
}

/// Jailed `.jar` basename contract: pure ASCII, non-empty stem, no path
/// separators, controls, dotfile/traversal forms, `:` or shell metacharacters.
pub fn validate_msy1_jar_file_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > MAX_MSY1_FILE_NAME_LEN {
        return Err(err("MSY1 file name length out of bounds"));
    }
    if !name.is_ascii() {
        return Err(err("MSY1 file name is not ASCII"));
    }
    for byte in name.bytes() {
        match byte {
            0x00..=0x1f | 0x7f => return Err(err("MSY1 file name has a control byte")),
            b'/' | b'\\' => return Err(err("MSY1 file name contains a path separator")),
            b':' => return Err(err("MSY1 file name contains ':'")),
            b'`' | b'$' | b'(' | b')' | b'{' | b'}' | b'[' | b']' | b'&' | b';' | b'|' | b'<'
            | b'>' | b'*' | b'?' | b'!' | b'\'' | b'"' | b'~' | b'#' => {
                return Err(err("MSY1 file name contains a shell metacharacter"))
            }
            _ => {}
        }
    }
    if name.starts_with('.') {
        return Err(err("MSY1 file name is a hidden dotfile"));
    }
    if name.contains("..") {
        return Err(err("MSY1 file name contains '..'"));
    }
    if name.len() <= 4 || !name[name.len() - 4..].eq_ignore_ascii_case(".jar") {
        return Err(err("MSY1 file name is not a .jar basename"));
    }
    Ok(())
}

/// Structural entry validation independent of download trust policy.
pub fn validate_msy1_entry_structure(entry: &Msy1Entry) -> Result<(), String> {
    if entry.mod_id.is_empty()
        || entry.mod_id.len() > MAX_MSY1_MOD_ID_LEN
        || !entry
            .mod_id
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-' | b'.'))
    {
        return Err(err(
            "MSY1 mod id is empty, over-cap, or has an illegal byte",
        ));
    }
    validate_msy1_jar_file_name(&entry.file_name)?;
    if parse_msy1_sha256_hex(&entry.sha256_hex).is_none() {
        return Err(err("MSY1 sha256 is not a 64-hex digest"));
    }
    if !(1..=MAX_MSY1_JAR_BYTES).contains(&entry.size_bytes) {
        return Err(err("MSY1 jar size out of range"));
    }
    Ok(())
}

fn normalize_msy1_host(host: &str) -> Result<String, String> {
    if host.is_empty() || host.len() > 253 {
        return Err(err("MSY1 host length out of bounds"));
    }
    let mut normalized = host.to_ascii_lowercase();
    if normalized.ends_with('.') {
        normalized.pop();
    }
    if normalized.is_empty()
        || !normalized
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-'))
    {
        return Err(err("MSY1 host is not a strict DNS name"));
    }
    for label in normalized.split('.') {
        if label.is_empty() || label.starts_with('-') || label.ends_with('-') {
            return Err(err("MSY1 host has a malformed DNS label"));
        }
    }
    Ok(normalized)
}

fn is_msy1_ip_literal_host(host: &str) -> bool {
    host.parse::<std::net::Ipv4Addr>().is_ok()
        || host.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        || host.starts_with("0x")
}

fn is_msy1_local_or_internal_host(host: &str) -> bool {
    host == "localhost"
        || host.ends_with(".localhost")
        || host == "local"
        || host.ends_with(".local")
        || host.ends_with(".internal")
        || host.ends_with(".lan")
        || host.ends_with(".home")
        || host.ends_with(".corp")
        || host.ends_with(".intranet")
}

/// Validate HTTPS URL syntax without applying CDN trust policy. Returns the
/// normalized hostname. This matches the deployed server-side structural
/// contract: ASCII HTTPS, no credentials/control bytes/IPv6/raw IP/local
/// names, and no non-443 explicit port.
pub fn validate_msy1_url_syntax(url: &str) -> Result<String, String> {
    if url.is_empty() || url.len() > MAX_MSY1_URL_LEN {
        return Err(err("MSY1 URL length out of bounds"));
    }
    if !url.is_ascii() {
        return Err(err("MSY1 URL must be pure ASCII"));
    }
    if url.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err(err("MSY1 URL contains a control or space byte"));
    }
    if url.len() < 9 || !url.as_bytes()[..8].eq_ignore_ascii_case(b"https://") {
        return Err(err("MSY1 URL is not an https:// URL"));
    }
    let rest = &url[8..];
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..auth_end];
    if authority.is_empty() {
        return Err(err("MSY1 URL has an empty authority"));
    }
    if authority.contains('@') {
        return Err(err("MSY1 URL embeds credentials or userinfo"));
    }
    let host = if authority.starts_with('[') {
        return Err(err("MSY1 URL uses an IPv6 literal"));
    } else if let Some(colon) = authority.rfind(':') {
        if &authority[colon + 1..] != "443" {
            return Err(err("MSY1 URL uses a non-443 port"));
        }
        &authority[..colon]
    } else {
        authority
    };
    let host = normalize_msy1_host(host)?;
    if is_msy1_ip_literal_host(&host) {
        return Err(err("MSY1 URL uses a raw IP literal host"));
    }
    if is_msy1_local_or_internal_host(&host) {
        return Err(err("MSY1 URL targets a local or internal host"));
    }
    Ok(host)
}

/// Canonical client download policy: exact trusted CDN host match only.
pub fn validate_msy1_canonical_download_url(url: &str) -> Result<(), String> {
    let host = validate_msy1_url_syntax(url)?;
    if TRUSTED_MSY1_CDN_HOSTS.contains(&host.as_str()) {
        Ok(())
    } else {
        Err(err("MSY1 URL host is not a trusted canonical mod CDN"))
    }
}

/// Deterministically encode an `MSY1` manifest. Byte order and field widths
/// exactly match the deployed server implementation.
pub fn encode_msy1_manifest(manifest: &Msy1Manifest) -> Result<Vec<u8>, String> {
    if manifest.entries.len() > MAX_MSY1_MODS {
        return Err(err("MSY1 entry count exceeds cap"));
    }
    let mut out = Vec::with_capacity(6 + manifest.entries.len() * 96);
    out.extend_from_slice(&MSY1_MAGIC);
    out.extend_from_slice(&(manifest.entries.len() as u16).to_be_bytes());
    for entry in &manifest.entries {
        validate_msy1_entry_structure(entry)?;
        validate_msy1_url_syntax(&entry.download_url)?;
        let digest = parse_msy1_sha256_hex(&entry.sha256_hex)
            .ok_or_else(|| err("MSY1 sha256 is not a 64-hex digest"))?;
        out.push(entry.mod_id.len() as u8);
        out.extend_from_slice(entry.mod_id.as_bytes());
        out.push(entry.file_name.len() as u8);
        out.extend_from_slice(entry.file_name.as_bytes());
        out.extend_from_slice(&(entry.download_url.len() as u16).to_be_bytes());
        out.extend_from_slice(entry.download_url.as_bytes());
        out.extend_from_slice(&entry.size_bytes.to_be_bytes());
        out.extend_from_slice(&digest);
    }
    Ok(out)
}



/// Decode and structurally validate one `MSY1` manifest. Bad magic, over-cap
/// or provably impossible counts, truncation, unsafe entry data, malformed URL
/// syntax and trailing bytes all reject the complete frame.
pub fn decode_msy1_manifest(bytes: &[u8]) -> Result<Msy1Manifest, String> {
    if bytes.len() < 6 {
        return Err(err("MSY1 body shorter than header"));
    }
    if bytes[..4] != MSY1_MAGIC {
        return Err(err("bad MSY1 magic"));
    }
    let count = usize::from(u16::from_be_bytes([bytes[4], bytes[5]]));
    if count > MAX_MSY1_MODS {
        return Err(err("MSY1 mod count exceeds cap"));
    }
    if count > (bytes.len() - 6) / MIN_MSY1_ENTRY_WIRE_BYTES {
        return Err(err("MSY1 declared count exceeds remaining body"));
    }
    let mut reader = FrameReader::new(bytes, 6, "MSY1", "body");
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        let id_len = usize::from(reader.u8()?);
        let mod_id = reader.bounded_string(id_len, MAX_MSY1_MOD_ID_LEN, "mod id")?;
        let file_len = usize::from(reader.u8()?);
        let file_name = reader.bounded_string(file_len, MAX_MSY1_FILE_NAME_LEN, "file name")?;
        let url_len = usize::from(reader.u16()?);
        let download_url = reader.bounded_string(url_len, MAX_MSY1_URL_LEN, "download URL")?;
        let size_bytes = reader.u64()?;
        let digest_bytes = reader.take(32)?;
        let mut digest = [0u8; 32];
        digest.copy_from_slice(digest_bytes);
        let entry = Msy1Entry {
            mod_id,
            file_name,
            download_url,
            sha256_hex: msy1_digest_hex(&digest),
            size_bytes,
        };
        validate_msy1_entry_structure(&entry)?;
        validate_msy1_url_syntax(&entry.download_url)?;
        entries.push(entry);
    }
    if reader.cursor != bytes.len() {
        return Err(err("trailing bytes in MSY1 body"));
    }
    Ok(Msy1Manifest { entries })
}

// ---------------------------------------------------------------------------
// MMT1 license-clean distribution manifest
// ---------------------------------------------------------------------------

/// What vanilla clients may do when the native/megu implementation cannot
/// satisfy a manifest entry. This is a policy hint carried on the wire; the
/// client still fails closed when `required_on_client` is set and no verified
/// artifact resolves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModVanillaFallbackMode {
    /// No vanilla substitute — resolution failure blocks the session.
    Disabled,
    /// Vanilla gameplay may continue without the mod's behavior.
    Vanilla,
    /// Only the mod's declarative data/assets may be served to vanilla.
    ResourcePack,
}

impl ModVanillaFallbackMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Vanilla => "vanilla",
            Self::ResourcePack => "resource_pack",
        }
    }

    fn from_wire(tag: u8) -> Result<Self, String> {
        match tag {
            0 => Ok(Self::Disabled),
            1 => Ok(Self::Vanilla),
            2 => Ok(Self::ResourcePack),
            _ => Err(err("MMT1 unknown vanilla fallback mode")),
        }
    }

    fn wire_tag(self) -> u8 {
        match self {
            Self::Disabled => 0,
            Self::Vanilla => 1,
            Self::ResourcePack => 2,
        }
    }
}

/// Where the client is allowed to obtain the exact artifact bytes named by
/// [`ModManifestEntry::sha256`]. The server never sends JAR bytes here — only
/// resolver references.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModDistributionSource {
    /// Resolve through Modrinth's official CDN. `file_url` must already be a
    /// canonical `cdn.modrinth.com` HTTPS URL; the client still verifies the
    /// manifest SHA-256 after download.
    Modrinth {
        project_id: String,
        version_id: String,
        file_url: String,
    },
    /// No network source: only an already verified local artifact with the
    /// manifest SHA-256 may satisfy this entry.
    LocalOnly,
    /// A self-authored resource pack distributed over allowlisted HTTPS.
    /// `sha1` is the pack checksum carried for resource-pack consumers; the
    /// artifact pin remains [`ModManifestEntry::sha256`].
    SelfAuthoredResourcePack { url: String, sha1: [u8; 20] },
}

/// One license-clean mod distribution reference. Unlike `MSY1`, this frame
/// carries no file name or byte size and never authorizes server-pushed JAR
/// bytes — resolution is local-cache or official-HTTPS only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModManifestEntry {
    pub mod_id: String,
    pub version: String,
    /// Raw 32-byte SHA-256 of the exact artifact bytes.
    pub sha256: [u8; 32],
    pub required_on_client: bool,
    pub source: ModDistributionSource,
    /// SPDX license expression (`MIT`, `Apache-2.0`, …), when declared.
    pub license_spdx: String,
    pub vanilla_fallback_mode: ModVanillaFallbackMode,
}

impl ModManifestEntry {
    /// Lowercase 64-hex rendering of [`Self::sha256`].
    pub fn sha256_hex(&self) -> String {
        msy1_digest_hex(&self.sha256)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModManifest {
    pub entries: Vec<ModManifestEntry>,
}

/// Lowercase hex rendering of a 20-byte SHA-1 digest (resource-pack checksums).
pub fn mod_manifest_sha1_hex(digest: &[u8; 20]) -> String {
    megu_core::crypto::hex_encode(digest)
}

/// Parse a strict 40-hex-character SHA-1 digest (either case).
pub fn parse_mod_manifest_sha1_hex(text: &str) -> Option<[u8; 20]> {
    if text.len() != 40 || !text.is_ascii() {
        return None;
    }
    let bytes = text.as_bytes();
    let mut out = [0u8; 20];
    for i in 0..20 {
        let hi = (bytes[2 * i] as char).to_digit(16)?;
        let lo = (bytes[2 * i + 1] as char).to_digit(16)?;
        out[i] = ((hi << 4) | lo) as u8;
    }
    Some(out)
}

fn valid_mmt1_mod_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_MMT1_ID_LEN
        && value
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-' | b'.'))
}

fn valid_mmt1_version(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_MMT1_VERSION_LEN
        && value.is_ascii()
        && !value.bytes().any(|b| b <= 0x20 || b == 0x7f)
}

fn valid_mmt1_license(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_MMT1_LICENSE_LEN
        && value.is_ascii()
        && value.bytes().all(|b| (0x20..=0x7e).contains(&b))
}

fn valid_mmt1_project_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_MMT1_PROJECT_ID_LEN
        && value.is_ascii()
        && value
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-'))
}

fn validate_mmt1_source(source: &ModDistributionSource) -> Result<(), String> {
    match source {
        ModDistributionSource::Modrinth {
            project_id,
            version_id,
            file_url,
        } => {
            if !valid_mmt1_project_id(project_id) {
                return Err(err("MMT1 Modrinth project id is invalid"));
            }
            if !valid_mmt1_project_id(version_id) {
                return Err(err("MMT1 Modrinth version id is invalid"));
            }
            let host = validate_msy1_url_syntax(file_url)
                .map_err(|e| err(format!("MMT1 Modrinth file URL rejected: {e}")))?;
            if host != "cdn.modrinth.com" {
                return Err(err("MMT1 Modrinth file URL is not on cdn.modrinth.com"));
            }
        }
        ModDistributionSource::LocalOnly => {}
        ModDistributionSource::SelfAuthoredResourcePack { url, .. } => {
            validate_msy1_url_syntax(url)
                .map_err(|e| err(format!("MMT1 resource-pack URL rejected: {e}")))?;
        }
    }
    Ok(())
}

/// Structural validation for one manifest reference: bounded ASCII fields,
/// a parseable source, and — for Modrinth — the official CDN host. This is
/// the wire contract; client cache/trust policy lives above it.
pub fn validate_mod_manifest_entry(entry: &ModManifestEntry) -> Result<(), String> {
    if !valid_mmt1_mod_id(&entry.mod_id) {
        return Err(err(
            "MMT1 mod id is empty, over-cap, or has an illegal byte",
        ));
    }
    if !valid_mmt1_version(&entry.version) {
        return Err(err(
            "MMT1 version is empty, over-cap, or has a control byte",
        ));
    }
    if !valid_mmt1_license(&entry.license_spdx) {
        return Err(err("MMT1 license SPDX expression is missing or invalid"));
    }
    validate_mmt1_source(&entry.source)
}

/// Validate a whole `MMT1` manifest before it is encoded or trusted.
pub fn validate_mod_manifest(manifest: &ModManifest) -> Result<(), String> {
    if manifest.entries.len() > MAX_MMT1_ENTRIES {
        return Err(err("MMT1 entry count exceeds cap"));
    }
    let mut seen = std::collections::BTreeSet::new();
    for entry in &manifest.entries {
        validate_mod_manifest_entry(entry)?;
        if !seen.insert(entry.mod_id.to_ascii_lowercase()) {
            return Err(err("MMT1 duplicate mod id"));
        }
    }
    Ok(())
}

fn put_mmt1_string(out: &mut Vec<u8>, value: &str) {
    put_u16(out, value.len() as u16);
    out.extend_from_slice(value.as_bytes());
}

/// Deterministically encode a license-clean `MMT1` manifest. The frame is a
/// reference handshake only: it can name resolver URLs and digests but can
/// never carry JAR bytes.
pub fn encode_mod_manifest(manifest: &ModManifest) -> Result<Vec<u8>, String> {
    validate_mod_manifest(manifest)?;
    let mut out = Vec::with_capacity(6 + manifest.entries.len() * 96);
    out.extend_from_slice(&MMT1_MAGIC);
    put_u16(&mut out, manifest.entries.len() as u16);
    for entry in &manifest.entries {
        let source_tag = match &entry.source {
            ModDistributionSource::Modrinth { .. } => 0u8,
            ModDistributionSource::LocalOnly => 1u8,
            ModDistributionSource::SelfAuthoredResourcePack { .. } => 2u8,
        };
        out.push(source_tag);
        put_mmt1_string(&mut out, &entry.mod_id);
        put_mmt1_string(&mut out, &entry.version);
        out.extend_from_slice(&entry.sha256);
        out.push(u8::from(entry.required_on_client));
        out.push(entry.vanilla_fallback_mode.wire_tag());
        put_mmt1_string(&mut out, &entry.license_spdx);
        match &entry.source {
            ModDistributionSource::Modrinth {
                project_id,
                version_id,
                file_url,
            } => {
                put_mmt1_string(&mut out, project_id);
                put_mmt1_string(&mut out, version_id);
                put_mmt1_string(&mut out, file_url);
            }
            ModDistributionSource::LocalOnly => {}
            ModDistributionSource::SelfAuthoredResourcePack { url, sha1 } => {
                put_mmt1_string(&mut out, url);
                out.extend_from_slice(sha1);
            }
        }
    }
    if out.len() > MAX_MMT1_FRAME_BYTES {
        return Err(err("MMT1 frame exceeds byte budget"));
    }
    Ok(out)
}



/// Decode one `MMT1` manifest fail-closed: bad magic, over-cap or
/// provably impossible counts, unknown source/fallback tags, unsafe fields,
/// truncation and trailing bytes all reject the whole frame.
pub fn decode_mod_manifest(bytes: &[u8]) -> Result<ModManifest, String> {
    if bytes.len() > MAX_MMT1_FRAME_BYTES {
        return Err(err("MMT1 frame exceeds byte budget"));
    }
    if bytes.len() < 6 {
        return Err(err("MMT1 body shorter than header"));
    }
    if bytes[..4] != MMT1_MAGIC {
        return Err(err("bad MMT1 magic"));
    }
    let count = usize::from(u16::from_be_bytes([bytes[4], bytes[5]]));
    if count > MAX_MMT1_ENTRIES {
        return Err(err("MMT1 entry count exceeds cap"));
    }
    if count > (bytes.len() - 6) / MIN_MMT1_ENTRY_WIRE_BYTES {
        return Err(err("MMT1 declared count exceeds remaining body"));
    }
    let mut reader = FrameReader::new(bytes, 6, "MMT1", "body");
    let mut entries = Vec::with_capacity(count);
    let mut seen_mod_ids = std::collections::BTreeSet::new();
    for _ in 0..count {
        let source_tag = reader.u8()?;
        let mod_id_len = usize::from(reader.u16()?);
        let mod_id = reader.bounded_string(mod_id_len, MAX_MMT1_ID_LEN, "mod id")?;
        let version_len = usize::from(reader.u16()?);
        let version = reader.bounded_string(version_len, MAX_MMT1_VERSION_LEN, "version")?;
        let digest_bytes = reader.take(32)?;
        let mut sha256 = [0u8; 32];
        sha256.copy_from_slice(digest_bytes);
        let flags = reader.u8()?;
        if flags & !1 != 0 {
            return Err(err("MMT1 entry has unknown flag bits"));
        }
        let required_on_client = flags & 1 != 0;
        let vanilla_fallback_mode = ModVanillaFallbackMode::from_wire(reader.u8()?)?;
        let license_spdx = reader.string(MAX_MMT1_LICENSE_LEN, "license SPDX")?;
        let source = match source_tag {
            0 => ModDistributionSource::Modrinth {
                project_id: reader.string(MAX_MMT1_PROJECT_ID_LEN, "Modrinth project id")?,
                version_id: reader.string(MAX_MMT1_VERSION_ID_LEN, "Modrinth version id")?,
                file_url: reader.string(MAX_MMT1_URL_LEN, "Modrinth file URL")?,
            },
            1 => ModDistributionSource::LocalOnly,
            2 => {
                let url = reader.string(MAX_MMT1_URL_LEN, "resource-pack URL")?;
                let sha1_bytes = reader.take(20)?;
                let mut sha1 = [0u8; 20];
                sha1.copy_from_slice(sha1_bytes);
                ModDistributionSource::SelfAuthoredResourcePack { url, sha1 }
            }
            _ => return Err(err("MMT1 unknown distribution source")),
        };
        let entry = ModManifestEntry {
            mod_id,
            version,
            sha256,
            required_on_client,
            source,
            license_spdx,
            vanilla_fallback_mode,
        };
        validate_mod_manifest_entry(&entry)?;
        if !seen_mod_ids.insert(entry.mod_id.to_ascii_lowercase()) {
            return Err(err("MMT1 duplicate mod id"));
        }
        entries.push(entry);
    }
    if reader.cursor != bytes.len() {
        return Err(err("trailing bytes in MMT1 body"));
    }
    Ok(ModManifest { entries })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prop(key: &str, value: &str) -> (String, String) {
        (key.to_string(), value.to_string())
    }

    fn entry(state_id: u32, block_id: &str, props: &[(&str, &str)]) -> Mrs1BlockStateEntry {
        Mrs1BlockStateEntry {
            state_id,
            block_id: block_id.to_string(),
            properties: props.iter().map(|(k, v)| prop(k, v)).collect(),
        }
    }

    fn registry() -> Mrs1Registry {
        let mut items = BTreeMap::new();
        items.insert(70, "create:wrench".to_string());
        Mrs1Registry {
            base_block_state_id: 40,
            base_item_id: 70,
            block_states: vec![
                entry(40, "create:brass_block", &[]),
                entry(41, "create:arc_lamp", &[("lit", "true")]),
                entry(42, "create:framed_glass", &[]),
            ],
            items,
        }
    }

    fn msy_entry() -> Msy1Entry {
        Msy1Entry {
            mod_id: "create".to_string(),
            file_name: "create-1.0.jar".to_string(),
            download_url: "https://cdn.modrinth.com/data/create/create-1.0.jar".to_string(),
            sha256_hex: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
                .to_string(),
            size_bytes: 12_345,
        }
    }

    #[test]
    fn mrs1_v1_and_v2_round_trip_and_derive_identical_facts() {
        let registry = registry();
        let v1 = encode_mrs1_frame_v1(&registry).unwrap();
        let v2 = encode_mrs1_frame_v2(&registry).unwrap();
        assert!(v1.starts_with(&MRS1_MAGIC));
        assert!(v2.starts_with(&MRS1_MAGIC));
        assert_ne!(v1, v2);

        let d1 = decode_mrs1_frame(&v1).unwrap();
        let d2 = decode_mrs1_frame(&v2).unwrap();
        assert_eq!(d1.version, 1);
        assert_eq!(d2.version, 2);
        assert_eq!(d1.block_states, registry.block_states);
        assert_eq!(d2.block_states, registry.block_states);
        assert_eq!(d1.items, registry.items);
        assert_eq!(d2.items, registry.items);
        assert_eq!(d1.facts_bytes, d2.facts_bytes);
        assert_eq!(d2.facts_bytes, vec![0x0f, 0xff, 0x00]);
    }

    #[test]
    fn mrs1_encoder_matches_deployed_v1_byte_layout_exactly() {
        let registry = Mrs1Registry {
            base_block_state_id: 40,
            base_item_id: 70,
            block_states: vec![entry(40, "create:wheel", &[("axis", "y")])],
            items: BTreeMap::from([(70, "create:wrench".to_string())]),
        };
        let encoded = encode_mrs1_frame_v1(&registry).unwrap();
        let mut expected = b"MRS1".to_vec();
        expected.extend_from_slice(&1u16.to_be_bytes());
        expected.extend_from_slice(&40u32.to_be_bytes());
        expected.extend_from_slice(&70u32.to_be_bytes());
        expected.extend_from_slice(&1u32.to_be_bytes());
        expected.extend_from_slice(&40u32.to_be_bytes());
        push_wire_string(&mut expected, "create:wheel");
        expected.extend_from_slice(&1u16.to_be_bytes());
        for string in ["axis", "y"] {
            expected.extend_from_slice(&(string.len() as u16).to_be_bytes());
            expected.extend_from_slice(string.as_bytes());
        }
        expected.extend_from_slice(&1u32.to_be_bytes());
        expected.extend_from_slice(&70u32.to_be_bytes());
        push_wire_string(&mut expected, "create:wrench");
        let crc = megu_core::hash::crc32_ieee(&expected);
        expected.extend_from_slice(&crc.to_be_bytes());
        assert_eq!(encoded, expected);
    }

    #[test]
    fn mrs1_malformed_frames_fail_closed() {
        let valid = encode_mrs1_frame_v2(&registry()).unwrap();
        assert!(decode_mrs1_frame(&valid[..valid.len() - 1]).is_err());
        let mut bad_crc = valid.clone();
        let last = bad_crc.len() - 1;
        bad_crc[last] ^= 0xff;
        assert!(decode_mrs1_frame(&bad_crc).is_err());

        let mut wrong_magic = valid.clone();
        wrong_magic[0] = b'X';
        let len = wrong_magic.len();
        let crc = megu_core::hash::crc32_ieee(&wrong_magic[..len - 4]);
        wrong_magic[len - 4..].copy_from_slice(&crc.to_be_bytes());
        assert!(decode_mrs1_frame(&wrong_magic).is_err());

        let mut wrong_version = valid.clone();
        wrong_version[4] = 0;
        wrong_version[5] = 3;
        let crc = megu_core::hash::crc32_ieee(&wrong_version[..len - 4]);
        wrong_version[len - 4..].copy_from_slice(&crc.to_be_bytes());
        assert!(decode_mrs1_frame(&wrong_version).is_err());
    }

    #[test]
    fn mrs1_caps_order_and_trailing_bytes_are_enforced() {
        let mut too_many_props = Vec::new();
        for i in 0..=MAX_MRS1_PROPERTIES_PER_STATE {
            too_many_props.push((format!("p{i:03}"), "v".to_string()));
        }
        let registry = Mrs1Registry {
            base_block_state_id: 1,
            base_item_id: 1,
            block_states: vec![Mrs1BlockStateEntry {
                state_id: 1,
                block_id: "test:block".to_string(),
                properties: too_many_props,
            }],
            items: BTreeMap::new(),
        };
        assert!(encode_mrs1_frame_v1(&registry).is_err());
        assert_eq!(MAX_MRS1_LEGACY_CLIENT_PROPERTY_BUDGET, 4_096);

        let disordered = Mrs1Registry {
            block_states: vec![entry(1, "test:a", &[]), entry(1, "test:b", &[])],
            ..registry
        };
        assert!(encode_mrs1_frame_v1(&disordered).is_err());

        let mut valid = encode_mrs1_frame_v1(&Mrs1Registry::default()).unwrap();
        // Rewriting the checksum makes the extra byte a trailing-byte failure
        // rather than a checksum failure.
        valid.insert(valid.len() - 4, 0);
        let len = valid.len();
        let crc = megu_core::hash::crc32_ieee(&valid[..len - 4]);
        valid[len - 4..].copy_from_slice(&crc.to_be_bytes());
        assert!(decode_mrs1_frame(&valid).is_err());
    }

    #[test]
    fn mrs1_fact_derivation_matches_server_shape_rules() {
        assert_eq!(derive_mrs1_facts_byte("mymod:brass_block", &[]), 0x0f);
        assert_eq!(derive_mrs1_facts_byte("mymod:arc_lamp", &[]), 0xef);
        assert_eq!(
            derive_mrs1_facts_byte("mymod:arc_lamp", &[prop("lit", "false")]),
            0x0f
        );
        assert_eq!(
            derive_mrs1_facts_byte("mymod:shaft", &[prop("waterlogged", "true")]),
            0x01
        );
        assert_eq!(derive_mrs1_facts_byte("mymod:grass_block", &[]), 0x0f);
        assert_eq!(derive_mrs1_facts_byte("mymod:fluid_pipe", &[]), 0x00);
    }

    #[test]
    fn msy1_round_trip_matches_deployed_byte_layout() {
        let manifest = Msy1Manifest {
            entries: vec![msy_entry()],
        };
        let encoded = encode_msy1_manifest(&manifest).unwrap();
        let entry = msy_entry();
        let mut expected = b"MSY1".to_vec();
        expected.extend_from_slice(&1u16.to_be_bytes());
        expected.push(entry.mod_id.len() as u8);
        expected.extend_from_slice(entry.mod_id.as_bytes());
        expected.push(entry.file_name.len() as u8);
        expected.extend_from_slice(entry.file_name.as_bytes());
        expected.extend_from_slice(&(entry.download_url.len() as u16).to_be_bytes());
        expected.extend_from_slice(entry.download_url.as_bytes());
        expected.extend_from_slice(&entry.size_bytes.to_be_bytes());
        expected.extend_from_slice(&parse_msy1_sha256_hex(&entry.sha256_hex).unwrap());
        assert_eq!(encoded, expected);
        assert_eq!(decode_msy1_manifest(&encoded).unwrap(), manifest);
    }

    #[test]
    fn msy1_empty_manifest_round_trips() {
        let manifest = Msy1Manifest::default();
        let encoded = encode_msy1_manifest(&manifest).unwrap();
        assert_eq!(encoded, b"MSY1\0\0");
        assert_eq!(decode_msy1_manifest(&encoded).unwrap(), manifest);
    }

    #[test]
    fn msy1_malformed_frames_fail_closed() {
        let valid = encode_msy1_manifest(&Msy1Manifest {
            entries: vec![msy_entry()],
        })
        .unwrap();
        assert!(decode_msy1_manifest(b"MSY").is_err());
        assert!(decode_msy1_manifest(b"NOPE\0\0").is_err());
        assert!(decode_msy1_manifest(&valid[..valid.len() - 1]).is_err());
        let mut trailing = valid.clone();
        trailing.push(0);
        assert!(decode_msy1_manifest(&trailing).is_err());

        let mut impossible_count = b"MSY1".to_vec();
        impossible_count.extend_from_slice(&1u16.to_be_bytes());
        assert!(decode_msy1_manifest(&impossible_count).is_err());
    }

    #[test]
    fn msy1_entry_and_url_validation_are_structural_then_policy_layered() {
        let mut entry = msy_entry();
        validate_msy1_entry_structure(&entry).unwrap();
        validate_msy1_canonical_download_url(&entry.download_url).unwrap();

        entry.file_name = "../evil.jar".to_string();
        assert!(validate_msy1_entry_structure(&entry).is_err());
        entry.file_name = "evil.jar".to_string();
        entry.sha256_hex = "not hex".to_string();
        assert!(validate_msy1_entry_structure(&entry).is_err());
        entry.sha256_hex = msy_entry().sha256_hex;
        entry.size_bytes = 0;
        assert!(validate_msy1_entry_structure(&entry).is_err());

        assert!(validate_msy1_url_syntax("http://cdn.modrinth.com/x.jar").is_err());
        assert!(validate_msy1_url_syntax("https://cdn.modrinth.com@evil.example/x.jar").is_err());
        assert!(validate_msy1_url_syntax("https://127.0.0.1/x.jar").is_err());
        assert!(validate_msy1_url_syntax("https://cdn.modrinth.com:444/x.jar").is_err());

        // Structural syntax and client trust policy are intentionally separate:
        // operator mirrors can be structurally valid without being canonical CDNs.
        let mirror = "https://mirror.example.org/create.jar";
        assert!(validate_msy1_url_syntax(mirror).is_ok());
        assert!(validate_msy1_canonical_download_url(mirror).is_err());
    }

    #[test]
    fn msy1_caps_are_enforced_before_allocation() {
        let mut entries = Vec::new();
        for _ in 0..=MAX_MSY1_MODS {
            entries.push(msy_entry());
        }
        assert!(encode_msy1_manifest(&Msy1Manifest { entries }).is_err());

        let mut entry = msy_entry();
        entry.mod_id = "x".repeat(MAX_MSY1_MOD_ID_LEN + 1);
        assert!(validate_msy1_entry_structure(&entry).is_err());
        entry = msy_entry();
        entry.file_name = format!("{}.jar", "x".repeat(MAX_MSY1_FILE_NAME_LEN));
        assert!(validate_msy1_entry_structure(&entry).is_err());
        entry = msy_entry();
        entry.download_url = format!("https://cdn.modrinth.com/{}", "x".repeat(MAX_MSY1_URL_LEN));
        assert!(encode_msy1_manifest(&Msy1Manifest {
            entries: vec![entry]
        })
        .is_err());
    }

    fn push_wire_string(out: &mut Vec<u8>, value: &str) {
        out.extend_from_slice(&(value.len() as u16).to_be_bytes());
        out.extend_from_slice(value.as_bytes());
    }

    fn finish_mrs1_crc(mut frame: Vec<u8>) -> Vec<u8> {
        let crc = megu_core::hash::crc32_ieee(&frame);
        frame.extend_from_slice(&crc.to_be_bytes());
        frame
    }

    #[test]
    fn mrs1_property_boundary_64_passes_and_65_decode_fails() {
        let properties: Vec<_> = (0..MAX_MRS1_PROPERTIES_PER_STATE)
            .map(|i| (format!("p{i:03}"), "v".to_string()))
            .collect();
        let registry = Mrs1Registry {
            base_block_state_id: 1,
            base_item_id: 1,
            block_states: vec![Mrs1BlockStateEntry {
                state_id: 1,
                block_id: "test:boundary".to_string(),
                properties: properties.clone(),
            }],
            items: BTreeMap::new(),
        };
        let encoded = encode_mrs1_frame_v1(&registry).unwrap();
        let decoded = decode_mrs1_frame(&encoded).unwrap();
        assert_eq!(decoded.block_states[0].properties, properties);

        // Hand-encode one byte-valid but over-contract 65-property frame:
        // the old 4,096 client allocation ceiling must not widen the shared
        // canonical decode contract.
        let mut frame = b"MRS1".to_vec();
        frame.extend_from_slice(&1u16.to_be_bytes());
        frame.extend_from_slice(&1u32.to_be_bytes());
        frame.extend_from_slice(&1u32.to_be_bytes());
        frame.extend_from_slice(&1u32.to_be_bytes());
        frame.extend_from_slice(&1u32.to_be_bytes());
        push_wire_string(&mut frame, "test:boundary");
        frame.extend_from_slice(&65u16.to_be_bytes());
        for i in 0..65 {
            push_wire_string(&mut frame, &format!("p{i:03}"));
            push_wire_string(&mut frame, "v");
        }
        frame.extend_from_slice(&0u32.to_be_bytes());
        assert!(decode_mrs1_frame(&finish_mrs1_crc(frame)).is_err());
    }

    #[test]
    fn mrs1_decode_rejects_non_monotonic_state_ids_after_valid_crc() {
        let mut frame = encode_mrs1_frame_v2(&registry()).unwrap();
        // The second state id starts immediately after the first entry. Make
        // it duplicate the first id while preserving a valid checksum, so the
        // failure is specifically monotonicity validation.
        let first_len = 4 + 2 + "create:brass_block".len() + 2 + 1;
        let second_state_offset = 18 + first_len;
        frame[second_state_offset..second_state_offset + 4].copy_from_slice(&40u32.to_be_bytes());
        let len = frame.len();
        let crc = megu_core::hash::crc32_ieee(&frame[..len - 4]);
        frame[len - 4..].copy_from_slice(&crc.to_be_bytes());
        assert!(decode_mrs1_frame(&frame).is_err());
    }

    #[test]
    fn msy1_exact_field_and_size_boundaries_round_trip() {
        let prefix = "https://cdn.modrinth.com/";
        let mut entry = msy_entry();
        entry.mod_id = "m".repeat(MAX_MSY1_MOD_ID_LEN);
        entry.file_name = format!("{}.jar", "f".repeat(MAX_MSY1_FILE_NAME_LEN - 4));
        entry.download_url = format!("{}{}", prefix, "u".repeat(MAX_MSY1_URL_LEN - prefix.len()));
        entry.size_bytes = MAX_MSY1_JAR_BYTES;
        assert_eq!(entry.download_url.len(), MAX_MSY1_URL_LEN);
        let manifest = Msy1Manifest {
            entries: vec![entry],
        };
        let encoded = encode_msy1_manifest(&manifest).unwrap();
        assert_eq!(decode_msy1_manifest(&encoded).unwrap(), manifest);
    }

    // -- MMT1 license-clean distribution manifest ---------------------------

    fn mmt1_entry(source: ModDistributionSource) -> ModManifestEntry {
        ModManifestEntry {
            mod_id: "sodium".to_string(),
            version: "0.6.13+mc1.21.1".to_string(),
            sha256: [0x5a; 32],
            required_on_client: true,
            source,
            license_spdx: "MIT".to_string(),
            vanilla_fallback_mode: ModVanillaFallbackMode::Vanilla,
        }
    }

    #[test]
    fn mmt1_manifest_round_trip_with_modrinth_metadata_and_sha256() {
        let mut sha1 = [0u8; 20];
        sha1[19] = 0xff;
        let manifest = ModManifest {
            entries: vec![
                mmt1_entry(ModDistributionSource::Modrinth {
                    project_id: "AANobbMI".to_string(),
                    version_id: "HjCIGFHK".to_string(),
                    file_url: "https://cdn.modrinth.com/data/AANobbMI/versions/HjCIGFHK/sodium.jar"
                        .to_string(),
                }),
                ModManifestEntry {
                    mod_id: "local_pack".to_string(),
                    required_on_client: false,
                    vanilla_fallback_mode: ModVanillaFallbackMode::ResourcePack,
                    license_spdx: "CC0-1.0".to_string(),
                    ..mmt1_entry(ModDistributionSource::LocalOnly)
                },
                ModManifestEntry {
                    mod_id: "self_pack".to_string(),
                    ..mmt1_entry(ModDistributionSource::SelfAuthoredResourcePack {
                        url: "https://cdn.modrinth.com/data/AAAA/versions/B/pack.zip".to_string(),
                        sha1,
                    })
                },
            ],
        };
        let encoded = encode_mod_manifest(&manifest).unwrap();
        assert!(encoded.len() < MAX_MMT1_FRAME_BYTES);
        let decoded = decode_mod_manifest(&encoded).unwrap();
        assert_eq!(decoded, manifest);
        assert_eq!(
            decoded.entries[0].sha256_hex(),
            "5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a"
        );
        assert_eq!(
            mod_manifest_sha1_hex(&sha1),
            "00000000000000000000000000000000000000ff"
        );
        assert_eq!(
            parse_mod_manifest_sha1_hex("00000000000000000000000000000000000000FF"),
            Some(sha1)
        );
    }

    #[test]
    fn mmt1_fails_closed_on_unsafe_references_and_malformed_frames() {
        // A Modrinth resolver pinned to anything but cdn.modrinth.com cannot
        // even be encoded — the frame is reference-only by construction.
        let mut bad = mmt1_entry(ModDistributionSource::Modrinth {
            project_id: "AANobbMI".to_string(),
            version_id: "HjCIGFHK".to_string(),
            file_url: "https://evil.example.com/mod.jar".to_string(),
        });
        assert!(encode_mod_manifest(&ModManifest {
            entries: vec![bad.clone()]
        })
        .is_err());
        bad.source = ModDistributionSource::LocalOnly;
        bad.mod_id = "bad id".to_string();
        assert!(validate_mod_manifest_entry(&bad).is_err());

        // Non-HTTPS resource-pack URL is rejected at encode time.
        let mut pack = mmt1_entry(ModDistributionSource::SelfAuthoredResourcePack {
            url: "http://cdn.modrinth.com/data/x/y.zip".to_string(),
            sha1: [0u8; 20],
        });
        assert!(encode_mod_manifest(&ModManifest {
            entries: vec![pack.clone()]
        })
        .is_err());
        pack.source = ModDistributionSource::LocalOnly;

        // Duplicate mod ids and over-cap manifests are rejected.
        let dup = ModManifest {
            entries: vec![pack.clone(), pack],
        };
        assert!(validate_mod_manifest(&dup).is_err());

        // Wire-level fail-closed checks: bad magic, truncation, trailing
        // bytes, unknown source tag, and unknown fallback tag.
        let good = encode_mod_manifest(&ModManifest {
            entries: vec![mmt1_entry(ModDistributionSource::LocalOnly)],
        })
        .unwrap();
        let mut bad_magic = good.clone();
        bad_magic[0] = b'X';
        assert!(decode_mod_manifest(&bad_magic).is_err());
        assert!(decode_mod_manifest(&good[..good.len() - 1]).is_err());
        let mut trailing = good.clone();
        trailing.push(0);
        assert!(decode_mod_manifest(&trailing).is_err());

        // Flip the source tag (first byte after the 6-byte header) to an
        // unknown value.
        let mut unknown_source = good.clone();
        unknown_source[6] = 9;
        assert!(decode_mod_manifest(&unknown_source).is_err());

        // Flip the vanilla-fallback tag: layout is source(1) + mod_id(2+len)
        // + version(2+len) + sha256(32) + flags(1) → fallback byte.
        let mod_id_len = usize::from(u16::from_be_bytes([good[7], good[8]]));
        let version_off = 6 + 1 + 2 + mod_id_len;
        let version_len = usize::from(u16::from_be_bytes([
            good[version_off],
            good[version_off + 1],
        ]));
        let fallback_off = version_off + 2 + version_len + 32 + 1;
        let mut unknown_fallback = good.clone();
        unknown_fallback[fallback_off] = 7;
        assert!(decode_mod_manifest(&unknown_fallback).is_err());
    }

    #[test]
    fn decode_mrs1_rejects_impossible_state_count_before_allocating() {
        let mut payload = Vec::new();
        payload.extend_from_slice(&MRS1_MAGIC);
        payload.extend_from_slice(&MRS1_VERSION_V2.to_be_bytes());
        payload.extend_from_slice(&30_000u32.to_be_bytes());
        payload.extend_from_slice(&2_000u32.to_be_bytes());
        payload.extend_from_slice(&(MAX_MRS1_BLOCK_STATES as u32).to_be_bytes());
        payload.extend_from_slice(&0u32.to_be_bytes());
        let crc = megu_core::hash::crc32_ieee(&payload);
        payload.extend_from_slice(&crc.to_be_bytes());
        let err = decode_mrs1_frame(&payload).unwrap_err();
        assert!(err.contains("exceeds remaining body"), "unexpected err: {err}");
    }
}
