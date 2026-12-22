// SPDX-License-Identifier: LGPL-3.0-or-later
//! Zero-dependency Minecraft 1.21.1 (Protocol 767) TCP wire codec, RFC 1950 zlib,
//! and Handshake -> Login -> Configuration -> Play state machine.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use megu_proto::channel_router::{
    decode_register_payload_lenient, validate_channel_name, MAX_BULK_PAYLOAD_BYTES,
    MAX_CHANNEL_NAME_BYTES, MAX_REGISTERED_CHANNELS_PER_PEER,
};
use megu_proto::{PacketDir, PacketPhase, ProtocolCodec, RecipeSyncMode};

use crate::online_auth::{self, Aes128Cfb8, SessionJoinClient};

// The protocol surface owns the wire-level auth options: live session setup
// passes them through `connect`-family APIs, so the type is re-exported here
// rather than making integration consumers reach into the auth module.
pub use crate::online_auth::OnlineAuthOptions;
use crate::render::ClientVfxHost;
use crate::world::WorldAnimationHost;
use megu_client_mesh::vfx_engine::Vfx1Packet;
use megu_kernel::skeletal_anim::decode_animation_trigger;

/// Protocol 767 / Minecraft 1.21.1 — the single canonical version constant,
/// sourced from `megu-proto` rather than a local literal.
pub const PROTOCOL_767: i32 = megu_proto::ProtocolVersion::V1_21_1.number();
pub const MAX_PACKET_SIZE: usize = 16 * 1024 * 1024;
pub const CHANNEL_MAGIC_V1: &str = "megu:magic_v1";
pub const CHANNEL_VFX_V1: &str = "megu:vfx_v1";
pub const CHANNEL_ANIM_V1: &str = "megu:anim_v1";
pub const CHANNEL_MOTION_V1: &str = "megu:motion_v1";
pub const CHANNEL_SEASON_V1: &str = "megu:season_v1";
/// Product-level alias the "megu" custom-payload family is addressed by on
/// some peers; decoded identically to [`CHANNEL_SEASON_V1`].
pub const CHANNEL_MEGU_SEASON: &str = "megu:season";

const MAX_MAGIC_COOLDOWNS: usize = 512;
const MAX_MAGIC_STATUSES: usize = 256;
const MAX_MAGIC_ID_LEN: usize = 128;
/// Vanilla's `ByteBufCodecs.STRING_UTF8` cap, which is also the bound
/// `ResourceLocation`'s stream codec (`akr.b`) reads an id under.
const MAX_RESOURCE_LOCATION_LEN: usize = 32_767;

/// The two active MAG1 wire cast variants. An instant cast has no wire progress.
#[derive(Clone, Debug, PartialEq)]
pub enum DecodedMagicCastState {
    CastTime {
        total_ticks: u32,
        elapsed_ticks: u32,
    },
    Channeled {
        interval_ticks: u32,
        max_ticks: u32,
        elapsed_ticks: u32,
        mana_per_pulse: f32,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct DecodedMagicCast {
    pub spell_id: String,
    pub state: DecodedMagicCastState,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DecodedMagicStatus {
    pub id: String,
    pub amplifier: u8,
    pub remaining_ticks: u32,
    pub absorption_remaining: f32,
}

/// Complete MAG1 state, matching the server's `MagicSyncState` wire fields.
#[derive(Clone, Debug, PartialEq)]
pub struct DecodedMagicSync {
    pub mana: f32,
    pub max_mana: f32,
    pub cast: Option<DecodedMagicCast>,
    pub cooldowns: BTreeMap<String, u32>,
    pub statuses: Vec<DecodedMagicStatus>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodedMotionHand {
    MainHand,
    OffHand,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodedMotionPhase {
    Idle,
    Anticipation,
    ActiveHitWindow,
    Recovery,
}

/// MOT1 fixed-width combat trigger. Multi-byte integers use network byte order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DecodedMotionTrigger {
    pub entity_id: u64,
    pub action_id: u32,
    pub combo_index: u16,
    pub hand: DecodedMotionHand,
    pub speed_multiplier: f32,
    pub elapsed_ticks: u32,
    pub phase: DecodedMotionPhase,
}

/// Season sync payload carried by one fixed 19-byte `SSN1` frame on
/// [`CHANNEL_SEASON_V1`]. The layout is byte-identical to the `SSN1` codec
/// in `mod-adapter-core::season_primitives` (`encode_ssn1`/`decode_ssn1`):
/// `SSN1 | u8 version | u8 sub_season | u16 progress_q16 | u16
/// day_of_season | u16 daylight_q16 | u8 foliage_rgb[3] | u8 grass_rgb[3]
/// | u8 flags`, all multi-byte fields big-endian.
#[derive(Clone, Debug, PartialEq)]
pub struct SeasonWireSync {
    /// Sub-season calendar index `0..12` (EarlySpring .. LateWinter).
    pub sub_season_idx: u8,
    /// Progress through the current sub-season, `0.0..=1.0` (q16 on the wire).
    pub progress_in_sub_season: f32,
    /// Whole days elapsed inside the current broad season.
    pub day_of_season: u16,
    /// Fraction of the day that is daylight, `0.0..=1.0` (q16 on the wire).
    pub daylight_fraction: f32,
    /// Quantized foliage RGB multiplier (`255` = 1.0).
    pub foliage_rgb: [u8; 3],
    /// Quantized grass RGB multiplier (`255` = 1.0).
    pub grass_rgb: [u8; 3],
    /// Dimension runs wet/dry seasons (tropical climate).
    pub tropical_dim: bool,
    /// Calendar is locked server-side.
    pub frozen_season: bool,
    /// Seasonal snow/freeze is enabled on this dimension.
    pub snow_enabled: bool,
}

pub const SSN1_MAGIC: &[u8; 4] = b"SSN1";
pub const SSN1_VERSION: u8 = 1;
/// Exact `SSN1` frame length in bytes.
pub const SSN1_FRAME_LEN: usize = 19;

const SSN1_FLAG_TROPICAL_DIM: u8 = 1 << 0;
const SSN1_FLAG_FROZEN_SEASON: u8 = 1 << 1;
const SSN1_FLAG_SNOW_ENABLED: u8 = 1 << 2;
const SSN1_FLAG_KNOWN_MASK: u8 =
    SSN1_FLAG_TROPICAL_DIM | SSN1_FLAG_FROZEN_SEASON | SSN1_FLAG_SNOW_ENABLED;

#[derive(Clone, Debug, PartialEq)]
pub enum ClientCustomChannelEvent {
    Vfx(Vec<u8>),
    Anim(Vec<u8>),
    Magic(DecodedMagicSync),
    Motion(DecodedMotionTrigger),
    Season(SeasonWireSync),
    Unknown { channel: String, payload: Vec<u8> },
}

fn magic_f32(reader: &mut WireReader<'_>) -> Result<f32, String> {
    let value = f32::from_le_bytes(reader.read_array()?);
    if !value.is_finite() {
        return Err("non-finite MAG1 float".to_string());
    }
    Ok(value)
}

fn magic_id(reader: &mut WireReader<'_>) -> Result<String, String> {
    let id = reader.read_string(MAX_MAGIC_ID_LEN)?;
    if id.is_empty() {
        return Err("empty MAG1 identifier".to_string());
    }
    Ok(id)
}

// The upstream MAG1 codec writes unsigned u32 Minecraft VarInts.
fn magic_varint(reader: &mut WireReader<'_>) -> Result<u32, String> {
    Ok(reader.read_varint()? as u32)
}

pub fn decode_magic_sync_payload(payload: &[u8]) -> Result<DecodedMagicSync, String> {
    let mut reader = WireReader::new(payload);
    if reader.take(4)? != b"MAG1" {
        return Err("invalid MAG1 magic".to_string());
    }
    let mana = magic_f32(&mut reader)?;
    let max_mana = magic_f32(&mut reader)?;
    let cast = match reader.read_u8()? {
        0 => None,
        tag @ (1 | 2) => {
            let spell_id = magic_id(&mut reader)?;
            let state = if tag == 1 {
                let total_ticks = magic_varint(&mut reader)?;
                let elapsed_ticks = magic_varint(&mut reader)?;
                if total_ticks == 0 {
                    return Err("zero MAG1 cast duration".to_string());
                }
                DecodedMagicCastState::CastTime {
                    total_ticks,
                    elapsed_ticks,
                }
            } else {
                let interval_ticks = magic_varint(&mut reader)?;
                let max_ticks = magic_varint(&mut reader)?;
                let elapsed_ticks = magic_varint(&mut reader)?;
                let mana_per_pulse = magic_f32(&mut reader)?;
                if interval_ticks == 0 || max_ticks == 0 {
                    return Err("zero MAG1 channel duration".to_string());
                }
                DecodedMagicCastState::Channeled {
                    interval_ticks,
                    max_ticks,
                    elapsed_ticks,
                    mana_per_pulse,
                }
            };
            Some(DecodedMagicCast { spell_id, state })
        }
        _ => return Err("invalid MAG1 cast tag".to_string()),
    };

    let cooldown_count = magic_varint(&mut reader)? as usize;
    if cooldown_count > MAX_MAGIC_COOLDOWNS {
        return Err("MAG1 cooldown count exceeds limit".to_string());
    }
    let mut cooldowns = BTreeMap::new();
    for _ in 0..cooldown_count {
        let id = magic_id(&mut reader)?;
        if cooldowns
            .last_key_value()
            .is_some_and(|(previous, _)| id <= *previous)
        {
            return Err("noncanonical MAG1 cooldown ids".to_string());
        }
        cooldowns.insert(id, magic_varint(&mut reader)?);
    }

    let status_count = magic_varint(&mut reader)? as usize;
    if status_count > MAX_MAGIC_STATUSES {
        return Err("MAG1 status count exceeds limit".to_string());
    }
    let mut statuses: Vec<DecodedMagicStatus> = Vec::with_capacity(status_count);
    for _ in 0..status_count {
        let id = magic_id(&mut reader)?;
        if statuses.last().is_some_and(|previous| id <= previous.id) {
            return Err("noncanonical MAG1 status ids".to_string());
        }
        let amplifier = reader.read_u8()?;
        let remaining_ticks = magic_varint(&mut reader)?;
        let absorption_remaining = magic_f32(&mut reader)?;
        statuses.push(DecodedMagicStatus {
            id,
            amplifier,
            remaining_ticks,
            absorption_remaining,
        });
    }

    if reader.remaining() != 0 {
        return Err("trailing MAG1 bytes".to_string());
    }
    Ok(DecodedMagicSync {
        mana,
        max_mana,
        cast,
        cooldowns,
        statuses,
    })
}

pub fn decode_motion_trigger_payload(payload: &[u8]) -> Result<DecodedMotionTrigger, String> {
    if payload.len() != 28 || &payload[..4] != b"MOT1" {
        return Err("invalid MOT1 packet length or magic".to_string());
    }
    let mut reader = WireReader::new(&payload[4..]);
    let entity_id = reader.read_u64()?;
    let action_id = reader.read_u32()?;
    let combo_index = reader.read_u16()?;
    let hand = match reader.read_u8()? {
        0 => DecodedMotionHand::MainHand,
        1 => DecodedMotionHand::OffHand,
        _ => return Err("invalid MOT1 hand".to_string()),
    };
    let speed_multiplier = reader.read_f32()?;
    if !speed_multiplier.is_finite() || !(0.25..=4.0).contains(&speed_multiplier) {
        return Err("invalid MOT1 speed".to_string());
    }
    let elapsed_ticks = reader.read_u32()?;
    let phase = match reader.read_u8()? {
        0 => DecodedMotionPhase::Idle,
        1 => DecodedMotionPhase::Anticipation,
        2 => DecodedMotionPhase::ActiveHitWindow,
        3 => DecodedMotionPhase::Recovery,
        _ => return Err("invalid MOT1 phase".to_string()),
    };
    Ok(DecodedMotionTrigger {
        entity_id,
        action_id,
        combo_index,
        hand,
        speed_multiplier,
        elapsed_ticks,
        phase,
    })
}

/// Decode a fixed 19-byte `SSN1` season sync frame, fail-closed: wrong
/// length, bad magic, unknown `version`, `sub_season_idx >= 12`, or any
/// flag bit outside the known mask all reject.
pub fn decode_season_sync_payload(payload: &[u8]) -> Result<SeasonWireSync, String> {
    if payload.len() != SSN1_FRAME_LEN {
        return Err("invalid SSN1 frame length".to_string());
    }
    let mut reader = WireReader::new(payload);
    if reader.take(4)? != SSN1_MAGIC {
        return Err("invalid SSN1 magic".to_string());
    }
    if reader.read_u8()? != SSN1_VERSION {
        return Err("unsupported SSN1 version".to_string());
    }
    let sub_season_idx = reader.read_u8()?;
    if sub_season_idx >= 12 {
        return Err("SSN1 sub-season index out of range".to_string());
    }
    let progress_in_sub_season = f32::from(reader.read_u16()?) / 65535.0;
    let day_of_season = reader.read_u16()?;
    let daylight_fraction = f32::from(reader.read_u16()?) / 65535.0;
    let foliage_rgb = reader.read_array()?;
    let grass_rgb = reader.read_array()?;
    let flags = reader.read_u8()?;
    if flags & !SSN1_FLAG_KNOWN_MASK != 0 {
        return Err("SSN1 unknown flag bits".to_string());
    }
    debug_assert_eq!(reader.remaining(), 0);
    Ok(SeasonWireSync {
        sub_season_idx,
        progress_in_sub_season,
        day_of_season,
        daylight_fraction,
        foliage_rgb,
        grass_rgb,
        tropical_dim: flags & SSN1_FLAG_TROPICAL_DIM != 0,
        frozen_season: flags & SSN1_FLAG_FROZEN_SEASON != 0,
        snow_enabled: flags & SSN1_FLAG_SNOW_ENABLED != 0,
    })
}

/// Validate recognized channels before a host is permitted to mutate state.
pub fn decode_custom_channel_event(
    channel: &str,
    payload: &[u8],
) -> Result<ClientCustomChannelEvent, String> {
    match channel {
        CHANNEL_VFX_V1 => {
            Vfx1Packet::decode(payload).map_err(|err| format!("invalid VFX1: {err:?}"))?;
            Ok(ClientCustomChannelEvent::Vfx(payload.to_vec()))
        }
        CHANNEL_ANIM_V1 => {
            decode_animation_trigger(payload).map_err(|err| format!("invalid ANM1: {err:?}"))?;
            Ok(ClientCustomChannelEvent::Anim(payload.to_vec()))
        }
        CHANNEL_MAGIC_V1 => decode_magic_sync_payload(payload).map(ClientCustomChannelEvent::Magic),
        CHANNEL_MOTION_V1 => {
            decode_motion_trigger_payload(payload).map(ClientCustomChannelEvent::Motion)
        }
        CHANNEL_SEASON_V1 | CHANNEL_MEGU_SEASON => {
            decode_season_sync_payload(payload).map(ClientCustomChannelEvent::Season)
        }
        _ => Ok(ClientCustomChannelEvent::Unknown {
            channel: channel.to_string(),
            payload: payload.to_vec(),
        }),
    }
}

/// One decoded frame from the "megu" custom-payload family (MAG1 / VFX1 /
/// ANM1 / MOT1 / SSN1). Unlike [`decode_custom_channel_event`], which keeps
/// host-bound bytes opaque and reports unknown channels, this router
/// resolves every recognized frame into a typed value and fails closed.
#[derive(Clone, Debug, PartialEq)]
pub enum MeguCustomPayload {
    Magic(DecodedMagicSync),
    Vfx(Vec<u8>),
    Anim(Vec<u8>),
    Motion(DecodedMotionTrigger),
    Season(SeasonWireSync),
}

/// Decode a "megu" custom-payload frame for live session routing.
/// Returns `None` — ignored, never an error — on an unrecognized channel
/// or any malformed payload (unknown version, truncation, out-of-range
/// fields).
pub fn decode_megu_custom_payload(channel: &str, data: &[u8]) -> Option<MeguCustomPayload> {
    match decode_custom_channel_event(channel, data).ok()? {
        ClientCustomChannelEvent::Magic(sync) => Some(MeguCustomPayload::Magic(sync)),
        ClientCustomChannelEvent::Vfx(bytes) => Some(MeguCustomPayload::Vfx(bytes)),
        ClientCustomChannelEvent::Anim(bytes) => Some(MeguCustomPayload::Anim(bytes)),
        ClientCustomChannelEvent::Motion(trigger) => Some(MeguCustomPayload::Motion(trigger)),
        ClientCustomChannelEvent::Season(sync) => Some(MeguCustomPayload::Season(sync)),
        ClientCustomChannelEvent::Unknown { .. } => None,
    }
}

/// Apply VFX1/ANM1 to the respective host and return decoded non-host events.
pub fn dispatch_custom_channel_to_hosts(
    channel: &str,
    payload: &[u8],
    vfx_host: &mut ClientVfxHost,
    anim_host: &mut WorldAnimationHost,
) -> Result<ClientCustomChannelEvent, String> {
    let event = decode_custom_channel_event(channel, payload)?;
    match &event {
        ClientCustomChannelEvent::Vfx(data) => {
            vfx_host
                .ingest_vfx1_payload(data)
                .map_err(|err| format!("VFX1 host rejected payload: {err:?}"))?;
        }
        ClientCustomChannelEvent::Anim(data) => {
            anim_host
                .ingest_anm1_payload(data)
                .map_err(|err| format!("ANM1 host rejected payload: {err:?}"))?;
        }
        _ => {}
    }
    Ok(event)
}

/// Decode the body of a clientbound `custom_payload` packet (VarInt-length
/// channel identifier followed by unframed channel bytes).
pub fn decode_custom_payload_packet(body: &[u8]) -> Result<ClientCustomChannelEvent, String> {
    let mut reader = WireReader::new(body);
    let channel = reader.read_string(32767)?;
    decode_custom_channel_event(&channel, reader.rest())
}

/// Retained bytes for the generic custom-payload inbox. One full-size bulk
/// frame (plus its channel name) fits; older entries are evicted first so a
/// modded server cannot grow client memory unboundedly.
pub const MAX_CUSTOM_PAYLOAD_INBOX_BYTES: usize = MAX_BULK_PAYLOAD_BYTES + MAX_CHANNEL_NAME_BYTES;
/// Retained entry count for the generic custom-payload inbox.
pub const MAX_CUSTOM_PAYLOAD_INBOX_ENTRIES: usize = 256;

/// One validated, namespace-generic `custom_payload` frame that is not one of
/// megu's typed `megu:*` frames. The channel is a canonical `namespace:path`
/// resource location and the payload is the unframed body exactly as received.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomPayloadEntry {
    pub channel: String,
    pub payload: Vec<u8>,
}

/// What [`CustomPayloadInbox::accept`] did with one frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CustomPayloadDisposition {
    /// Validated and queued for a generic mod consumer.
    Queued,
    /// `minecraft:register` / `minecraft:unregister` channel negotiation:
    /// the named channels were added to (or removed from) the tracked set.
    ChannelNegotiation { added: usize, removed: usize },
    /// The channel was not a valid `namespace:path` resource location.
    RejectedMalformedChannel,
    /// The payload exceeded the bulk custom-payload bound.
    RejectedOversized,
    /// A register/unregister payload was malformed; the tracked set is
    /// unchanged.
    RejectedRegisterPayload,
}

/// Counters so a dropped frame never looks like a clean negative result.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CustomPayloadInboxStats {
    pub queued: u64,
    pub rejected_malformed_channel: u64,
    pub rejected_oversized: u64,
    pub rejected_register_payload: u64,
    pub evicted: u64,
    pub registered: u64,
    pub unregistered: u64,
}

/// Bounded, namespace-generic inbox for clientbound `custom_payload` frames
/// outside the typed `megu:*` family.
///
/// Any valid `namespace:path` channel (`minecraft:register`,
/// `minecraft:unregister`, `c:version`, `mymod:sync`, …) is validated through
/// [`megu_proto::channel_router`], tracked (`minecraft:register` /
/// `minecraft:unregister` update [`Self::registered_channels`]) and surfaced to
/// mod consumers in arrival order instead of being silently dropped. The
/// clean-room client never interprets an untracked channel body itself — it
/// only validates the envelope and exposes the bytes.
#[derive(Clone, Debug, Default)]
pub struct CustomPayloadInbox {
    entries: VecDeque<CustomPayloadEntry>,
    registered: BTreeSet<String>,
    bytes: usize,
    stats: CustomPayloadInboxStats,
}

impl CustomPayloadInbox {
    /// Validate and track one clientbound custom-payload frame.
    pub fn accept(&mut self, channel: &str, payload: &[u8]) -> CustomPayloadDisposition {
        if validate_channel_name(channel).is_err() {
            self.stats.rejected_malformed_channel =
                self.stats.rejected_malformed_channel.saturating_add(1);
            return CustomPayloadDisposition::RejectedMalformedChannel;
        }
        if payload.len() > MAX_BULK_PAYLOAD_BYTES {
            self.stats.rejected_oversized = self.stats.rejected_oversized.saturating_add(1);
            return CustomPayloadDisposition::RejectedOversized;
        }
        match channel {
            "minecraft:register" | "minecraft:unregister" => {
                let Ok(decoded) = decode_register_payload_lenient(payload) else {
                    self.stats.rejected_register_payload =
                        self.stats.rejected_register_payload.saturating_add(1);
                    return CustomPayloadDisposition::RejectedRegisterPayload;
                };
                if decoded.ignored_count > 0 {
                    // Lenient decoding drops malformed names; record it so a
                    // partially applied registration is observable.
                    self.stats.rejected_register_payload =
                        self.stats.rejected_register_payload.saturating_add(1);
                }
                let mut added = 0usize;
                let mut removed = 0usize;
                for name in decoded.channels {
                    if channel == "minecraft:register" {
                        if self.registered.len() < MAX_REGISTERED_CHANNELS_PER_PEER
                            && self.registered.insert(name)
                        {
                            added += 1;
                        }
                    } else if self.registered.remove(&name) {
                        removed += 1;
                    }
                }
                self.stats.registered = self
                    .stats
                    .registered
                    .saturating_add(u64::try_from(added).unwrap_or(u64::MAX));
                self.stats.unregistered = self
                    .stats
                    .unregistered
                    .saturating_add(u64::try_from(removed).unwrap_or(u64::MAX));
                CustomPayloadDisposition::ChannelNegotiation { added, removed }
            }
            _ => {
                self.push(channel, payload);
                CustomPayloadDisposition::Queued
            }
        }
    }

    fn push(&mut self, channel: &str, payload: &[u8]) {
        let entry_bytes = channel.len().saturating_add(payload.len());
        while !self.entries.is_empty()
            && (self.entries.len() >= MAX_CUSTOM_PAYLOAD_INBOX_ENTRIES
                || self.bytes.saturating_add(entry_bytes) > MAX_CUSTOM_PAYLOAD_INBOX_BYTES)
        {
            if let Some(evicted) = self.entries.pop_front() {
                self.bytes = self
                    .bytes
                    .saturating_sub(evicted.channel.len().saturating_add(evicted.payload.len()));
                self.stats.evicted = self.stats.evicted.saturating_add(1);
            }
        }
        if entry_bytes > MAX_CUSTOM_PAYLOAD_INBOX_BYTES {
            // Cannot happen with the per-frame bulk bound, but keep the
            // accounting honest if that bound ever widens.
            self.stats.rejected_oversized = self.stats.rejected_oversized.saturating_add(1);
            return;
        }
        self.bytes = self.bytes.saturating_add(entry_bytes);
        self.stats.queued = self.stats.queued.saturating_add(1);
        self.entries.push_back(CustomPayloadEntry {
            channel: channel.to_owned(),
            payload: payload.to_vec(),
        });
    }

    /// Inbox entries in arrival order.
    pub fn entries(&self) -> &VecDeque<CustomPayloadEntry> {
        &self.entries
    }

    /// Take every queued entry in arrival order.
    pub fn drain(&mut self) -> Vec<CustomPayloadEntry> {
        self.bytes = 0;
        self.entries.drain(..).collect()
    }

    /// Channels currently advertised via `minecraft:register`.
    pub fn registered_channels(&self) -> impl Iterator<Item = &str> {
        self.registered.iter().map(String::as_str)
    }

    /// `true` when the peer registered this channel (or its namespace is
    /// implicitly registered by the caller's policy).
    pub fn is_registered(&self, channel: &str) -> bool {
        self.registered.contains(channel)
    }

    pub fn queued_len(&self) -> usize {
        self.entries.len()
    }

    pub fn queued_bytes(&self) -> usize {
        self.bytes
    }

    pub fn stats(&self) -> CustomPayloadInboxStats {
        self.stats
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }
}
const MAX_NBT_DEPTH: usize = 64;
const MAX_NBT_ARRAY: usize = 1_048_576;
const MAX_NBT_TAGS: usize = 262_144;
/// Upper bound on the section count a `level_chunk_with_light` /
/// `light_update` packet may claim. The count derives from server-sent
/// `dimension_type` NBT (`height / 16`), so it is attacker-controlled:
/// 256 sections is a 4096-block world height, covering the 1.21.1
/// dimension span while keeping per-section `Vec` pre-allocations bounded.
const MAX_WORLD_SECTIONS: usize = 256;
/// Smallest legal paletted section on the 767 wire: 2-byte block count,
/// a 3-byte single-value block container, and a 3-byte single-value biome
/// container.
const MIN_WIRE_SECTION_BYTES: usize = 8;

// ---------------------------------------------------------------------------
// Wire reader / writer primitives
// ---------------------------------------------------------------------------

pub struct WireReader<'a> {
    data: &'a [u8],
    pos: usize,
    remaining_tags: usize,
}

impl<'a> WireReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            remaining_tags: MAX_NBT_TAGS,
        }
    }

    pub fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    pub fn rest(&self) -> &'a [u8] {
        &self.data[self.pos..]
    }

    pub fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| "wire length overflow".to_string())?;
        if end > self.data.len() {
            return Err(format!(
                "truncated wire field: needed {n} bytes, {} remaining",
                self.remaining()
            ));
        }
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_array<const N: usize>(&mut self) -> Result<[u8; N], String> {
        let bytes = self.rest().first_chunk().ok_or_else(|| {
            format!(
                "truncated wire field: needed {N} bytes, {} remaining",
                self.remaining()
            )
        })?;
        self.pos += N;
        Ok(*bytes)
    }

    pub fn read_u8(&mut self) -> Result<u8, String> {
        let [byte] = self.read_array()?;
        Ok(byte)
    }

    pub fn read_i8(&mut self) -> Result<i8, String> {
        Ok(self.read_u8()? as i8)
    }

    pub fn read_bool(&mut self) -> Result<bool, String> {
        Ok(self.read_u8()? != 0)
    }

    pub fn read_i16(&mut self) -> Result<i16, String> {
        Ok(i16::from_be_bytes(self.read_array()?))
    }

    pub fn read_u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_be_bytes(self.read_array()?))
    }

    pub fn read_i32(&mut self) -> Result<i32, String> {
        Ok(i32::from_be_bytes(self.read_array()?))
    }

    fn read_u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_be_bytes(self.read_array()?))
    }

    pub fn read_i64(&mut self) -> Result<i64, String> {
        Ok(i64::from_be_bytes(self.read_array()?))
    }

    pub fn read_u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_be_bytes(self.read_array()?))
    }

    pub fn read_f32(&mut self) -> Result<f32, String> {
        Ok(f32::from_be_bytes(self.read_array()?))
    }

    pub fn read_f64(&mut self) -> Result<f64, String> {
        Ok(f64::from_be_bytes(self.read_array()?))
    }

    /// Delegated to `megu_core`'s canonical reader — identical bounds
    /// (final byte `& 0xf0` rejected, five bytes max); the `String` error
    /// surface this module's callers use is kept.
    pub fn read_varint(&mut self) -> Result<i32, String> {
        let (value, len) =
            megu_core::varint::read_varint_i32(self.rest()).map_err(|e| match e {
                megu_core::varint::VarIntError::UnexpectedEof => {
                    "truncated wire: need 1 byte(s), 0 left".to_string()
                }
                other => other.to_string(),
            })?;
        self.pos += len;
        Ok(value)
    }

    /// Delegated to `megu_core`'s canonical reader — identical bounds
    /// (final byte `& 0xfe` rejected, ten bytes max).
    pub fn read_varlong(&mut self) -> Result<i64, String> {
        let (value, len) =
            megu_core::varint::read_varlong_i64(self.rest()).map_err(|e| match e {
                megu_core::varint::VarIntError::UnexpectedEof => {
                    "truncated wire: need 1 byte(s), 0 left".to_string()
                }
                other => other.to_string(),
            })?;
        self.pos += len;
        Ok(value)
    }

    fn read_nonnegative_varint(&mut self, negative_error: &str) -> Result<usize, String> {
        usize::try_from(self.read_varint()?).map_err(|_| negative_error.to_string())
    }

    fn read_byte_array(&mut self, negative_error: &str) -> Result<Vec<u8>, String> {
        let len = self.read_nonnegative_varint(negative_error)?;
        Ok(self.take(len)?.to_vec())
    }

    /// A list count whose entries each need at least `min_entry_bytes` on the wire.
    fn read_count(&mut self, min_entry_bytes: usize, label: &str) -> Result<usize, String> {
        let count =
            usize::try_from(self.read_varint()?).map_err(|_| format!("negative {label} count"))?;
        if count > self.remaining() / min_entry_bytes {
            return Err(format!("{label} count exceeds remaining input"));
        }
        Ok(count)
    }

    fn read_list<T>(
        &mut self,
        count: usize,
        capacity_limit: usize,
        mut read: impl FnMut(&mut Self) -> Result<T, String>,
    ) -> Result<Vec<T>, String> {
        let mut list = Vec::with_capacity(count.min(capacity_limit));
        for _ in 0..count {
            list.push(read(self)?);
        }
        Ok(list)
    }

    fn read_optional<T>(
        &mut self,
        read: impl FnOnce(&mut Self) -> Result<T, String>,
    ) -> Result<Option<T>, String> {
        if self.read_bool()? {
            Ok(Some(read(self)?))
        } else {
            Ok(None)
        }
    }

    fn read_nbt_bytes(&mut self) -> Result<Vec<u8>, String> {
        Ok(read_nbt_raw(self)?.to_vec())
    }

    // Anonymous optional NBT uses a zero tag to indicate absence.
    fn read_nbt_or_empty(&mut self) -> Result<Vec<u8>, String> {
        if self.rest().first() == Some(&0) {
            self.read_u8()?;
            Ok(Vec::new())
        } else {
            self.read_nbt_bytes()
        }
    }

    pub fn read_string(&mut self, max_bytes: usize) -> Result<String, String> {
        let len = usize::try_from(self.read_varint()?)
            .map_err(|_| "negative string length".to_string())?;
        if len > max_bytes {
            return Err(format!("string length {len} exceeds bound {max_bytes}"));
        }
        let raw = self.take(len)?;
        std::str::from_utf8(raw)
            .map(str::to_string)
            .map_err(|_| "invalid UTF-8 string".to_string())
    }

    pub fn read_uuid(&mut self) -> Result<[u8; 16], String> {
        self.read_array()
    }

    pub fn read_position(&mut self) -> Result<[i32; 3], String> {
        let packed = self.read_i64()?;
        Ok(unpack_position(packed))
    }

    pub fn read_bitset(&mut self, max_longs: usize) -> Result<Vec<u64>, String> {
        let count = usize::try_from(self.read_varint()?)
            .map_err(|_| "negative bitset length".to_string())?;
        if count > max_longs {
            return Err(format!("bitset length {count} exceeds bound {max_longs}"));
        }
        let mut words = Vec::with_capacity(count);
        for _ in 0..count {
            words.push(self.read_u64()?);
        }
        Ok(words)
    }

    /// 1.21.5+ `java.util.BitSet` wire form: `VarInt` byte count then
    /// little-endian bytes (`byte[i/8] >> (i%8)`), normalized to the u64-word
    /// representation [`bitset_get`] reads.
    pub fn read_bitset_bytes(&mut self, max_bytes: usize) -> Result<Vec<u64>, String> {
        let count = usize::try_from(self.read_varint()?)
            .map_err(|_| "negative bitset byte length".to_string())?;
        if count > max_bytes {
            return Err(format!(
                "bitset byte length {count} exceeds bound {max_bytes}"
            ));
        }
        let bytes = self.take(count)?;
        let mut words = Vec::with_capacity(count.div_ceil(8));
        for chunk in bytes.chunks(8) {
            let mut word = [0u8; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            words.push(u64::from_le_bytes(word));
        }
        Ok(words)
    }

    pub fn read_nbt(&mut self) -> Result<NbtValue, String> {
        let tag = self.read_u8()?;
        self.read_nbt_payload(tag, 0)
    }

    fn read_nbt_string(&mut self) -> Result<String, String> {
        let len = usize::from(self.read_u16()?);
        let raw = self.take(len)?;
        if let Ok(text) = std::str::from_utf8(raw) {
            return Ok(text.to_owned());
        }

        // Java's DataInput.readUTF encodes UTF-16 units separately, including
        // surrogate pairs and the two-byte representation of NUL.
        fn continuation(byte: u8) -> Result<u16, String> {
            if byte & 0xc0 != 0x80 {
                return Err("invalid modified UTF-8 continuation".to_string());
            }
            Ok(u16::from(byte & 0x3f))
        }
        let mut bytes = WireReader::new(raw);
        let mut units = Vec::with_capacity(raw.len());
        while bytes.remaining() != 0 {
            let lead = bytes.read_u8()?;
            let unit = match lead {
                0x00..=0x7f => u16::from(lead),
                0xc0..=0xdf => (u16::from(lead & 0x1f) << 6) | continuation(bytes.read_u8()?)?,
                0xe0..=0xef => {
                    (u16::from(lead & 0x0f) << 12)
                        | (continuation(bytes.read_u8()?)? << 6)
                        | continuation(bytes.read_u8()?)?
                }
                _ => return Err("invalid modified UTF-8 lead byte".to_string()),
            };
            units.push(unit);
        }
        Ok(String::from_utf16_lossy(&units))
    }

    fn consume_nbt_tag_budget(&mut self) -> Result<(), String> {
        if self.remaining_tags == 0 {
            return Err("NBT tag budget exceeded".to_string());
        }
        self.remaining_tags -= 1;
        Ok(())
    }

    fn read_nbt_array_len(
        &mut self,
        element_size: usize,
        label: &str,
    ) -> Result<(usize, usize), String> {
        let raw_len = self.read_i32()?;
        if raw_len < 0 {
            return Err(format!("negative NBT {label} length"));
        }
        let len = raw_len as usize;
        if len > MAX_NBT_ARRAY {
            return Err(format!("NBT {label} length exceeds bound"));
        }
        let bytes = len
            .checked_mul(element_size)
            .ok_or_else(|| format!("NBT {label} length overflow"))?;
        if bytes > self.remaining() {
            return Err(format!(
                "NBT {label} requires {bytes} bytes, {} remain",
                self.remaining()
            ));
        }
        Ok((len, bytes))
    }

    fn read_nbt_payload(&mut self, tag: u8, depth: usize) -> Result<NbtValue, String> {
        if depth >= MAX_NBT_DEPTH {
            return Err("NBT nesting depth exceeded".to_string());
        }
        self.consume_nbt_tag_budget()?;
        match tag {
            0 => Ok(NbtValue::End),
            1 => Ok(NbtValue::Byte(self.read_u8()? as i8)),
            2 => Ok(NbtValue::Short(self.read_i16()?)),
            3 => Ok(NbtValue::Int(self.read_i32()?)),
            4 => Ok(NbtValue::Long(self.read_i64()?)),
            5 => Ok(NbtValue::Float(self.read_f32()?)),
            6 => Ok(NbtValue::Double(self.read_f64()?)),
            7 => {
                let (len, bytes) = self.read_nbt_array_len(1, "byte array")?;
                let _ = self.take(bytes)?;
                Ok(NbtValue::ArrayLen(len))
            }
            8 => Ok(NbtValue::String(self.read_nbt_string()?)),
            9 => {
                let elem_tag = self.read_u8()?;
                let len = usize::try_from(self.read_i32()?)
                    .map_err(|_| "negative NBT list".to_string())?;
                if len > MAX_NBT_ARRAY {
                    return Err("NBT list exceeds bound".to_string());
                }
                if elem_tag == 0 && len != 0 {
                    return Err(format!(
                        "NBT list declares TAG_End elements with non-zero length {len}"
                    ));
                }
                if elem_tag > 12 {
                    return Err(format!("invalid NBT list element tag {elem_tag}"));
                }
                if len > self.remaining() {
                    return Err(format!(
                        "NBT list length {len} exceeds {} remaining bytes",
                        self.remaining()
                    ));
                }
                let mut items = Vec::with_capacity(len.min(self.remaining()).min(4096));
                for _ in 0..len {
                    items.push(self.read_nbt_payload(elem_tag, depth + 1)?);
                }
                Ok(NbtValue::List(items))
            }
            10 => {
                let mut map = HashMap::new();
                loop {
                    let child = self.read_u8()?;
                    if child == 0 {
                        return Ok(NbtValue::Compound(map));
                    }
                    let key = self.read_nbt_string()?;
                    let value = self.read_nbt_payload(child, depth + 1)?;
                    map.insert(key, value);
                }
            }
            11 => {
                let (len, bytes) = self.read_nbt_array_len(4, "int array")?;
                let _ = self.take(bytes)?;
                Ok(NbtValue::ArrayLen(len))
            }
            12 => {
                let (len, bytes) = self.read_nbt_array_len(8, "long array")?;
                let _ = self.take(bytes)?;
                Ok(NbtValue::ArrayLen(len))
            }
            other => Err(format!("unknown NBT tag {other}")),
        }
    }
}

/// Read one anonymous-NBT value and return its raw wire bytes. The bytes are
/// validated by [`WireReader::read_nbt`] (bounded depth/array lengths) before
/// being handed back, so callers keep the exact payload without re-parsing.
fn read_nbt_raw<'a>(reader: &mut WireReader<'a>) -> Result<&'a [u8], String> {
    let before = reader.rest();
    let _ = reader.read_nbt()?;
    let consumed = before.len() - reader.remaining();
    Ok(&before[..consumed])
}

#[derive(Clone, Debug, PartialEq)]
pub enum NbtValue {
    End,
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    String(String),
    List(Vec<NbtValue>),
    Compound(HashMap<String, NbtValue>),
    ArrayLen(usize),
}

impl NbtValue {
    pub fn as_i32(&self) -> Option<i32> {
        match *self {
            Self::Byte(v) => Some(i32::from(v)),
            Self::Short(v) => Some(i32::from(v)),
            Self::Int(v) => Some(v),
            Self::Long(v) => i32::try_from(v).ok(),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        self.as_i32().map(|v| v != 0)
    }

    pub fn extract_text(&self) -> String {
        match self {
            Self::String(s) => s.clone(),
            Self::Compound(map) => {
                let mut out = String::new();
                if let Some(Self::String(text)) = map.get("text") {
                    out.push_str(text);
                } else if let Some(Self::String(trans)) = map.get("translate") {
                    out.push_str(trans);
                }
                if let Some(Self::List(extra)) = map.get("extra") {
                    for part in extra {
                        out.push_str(&part.extract_text());
                    }
                }
                out
            }
            Self::List(items) => items.iter().map(Self::extract_text).collect(),
            _ => String::new(),
        }
    }
}

/// Delegated to `megu_core`'s canonical VarInt encoder.
pub fn write_varint(buf: &mut Vec<u8>, value: i32) {
    megu_core::varint::write_varint_i32(value, buf);
}

/// Delegated to `megu_core`'s canonical VarLong encoder.
pub fn write_varlong(buf: &mut Vec<u8>, value: i64) {
    megu_core::varint::write_varlong_i64(value, buf);
}

pub fn write_string(buf: &mut Vec<u8>, s: &str) {
    write_varint(buf, s.len() as i32);
    buf.extend_from_slice(s.as_bytes());
}

/// `x:26 | z:26 | y:12` packing, delegated to `megu_proto::BlockPos`.
pub fn pack_position(pos: [i32; 3]) -> i64 {
    let [x, y, z] = pos;
    megu_proto::BlockPos::new(x, y, z).pack()
}

/// Inverse of [`pack_position`], sign-extending each field.
pub fn unpack_position(packed: i64) -> [i32; 3] {
    let p = megu_proto::BlockPos::unpack(packed);
    [p.x, p.y, p.z]
}

pub fn bitset_get(words: &[u64], index: usize) -> bool {
    let word = index / 64;
    let bit = index % 64;
    words.get(word).is_some_and(|w| (w >> bit) & 1 != 0)
}

pub fn bitset_count_ones(words: &[u64]) -> usize {
    words.iter().map(|w| w.count_ones() as usize).sum()
}

pub fn parse_uuid(input: &str) -> Result<[u8; 16], String> {
    let hex: String = input.chars().filter(|&c| c != '-').collect();
    if hex.len() != 32 {
        return Err(format!("invalid UUID length: '{input}'"));
    }
    let mut out = [0u8; 16];
    for (idx, slot) in out.iter_mut().enumerate() {
        let part = &hex[idx * 2..idx * 2 + 2];
        *slot = u8::from_str_radix(part, 16).map_err(|_| format!("invalid UUID hex: '{input}'"))?;
    }
    Ok(out)
}

/// Vanilla Minecraft offline-mode UUID v3 (`MD5("OfflinePlayer:" + name)`).
pub fn offline_uuid(username: &str) -> [u8; 16] {
    megu_core::crypto::offline_player_uuid(username)
}

// ---------------------------------------------------------------------------
// Pure-Rust RFC 1950 Zlib / RFC 1951 DEFLATE (zero external dependencies)
// ---------------------------------------------------------------------------

/// Adler-32 over the plain input, re-exported from its one implementation in
/// `megu_core::zip_archive` rather than wrapped: the encoder below and the
/// trailer this verifies must be the *same* function, or a green round trip
/// only proves the two copies still agree.
pub use megu_core::zip_archive::adler32;

/// Encode bytes into a valid RFC 1950 zlib stream using RFC 1951 stored blocks.
pub fn zlib_compress_stored(input: &[u8]) -> Vec<u8> {
    megu_core::zip_archive::zlib_compress_stored(input)
}

/// Decode an RFC 1950 zlib stream with an explicit uncompressed byte budget.
pub fn zlib_decompress(input: &[u8], budget: usize) -> Result<Vec<u8>, String> {
    megu_core::zip_archive::zlib_decompress_capped(input, budget).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Packet framing (uncompressed and compressed)
// ---------------------------------------------------------------------------

pub fn encode_packet(pid: i32, payload: &[u8], compression: Option<usize>) -> Vec<u8> {
    let mut raw = Vec::with_capacity(5 + payload.len());
    write_varint(&mut raw, pid);
    raw.extend_from_slice(payload);

    let mut frame = Vec::new();
    match compression {
        None => {
            write_varint(&mut frame, raw.len() as i32);
            frame.extend_from_slice(&raw);
        }
        Some(threshold) => {
            let mut body = Vec::new();
            if raw.len() < threshold {
                write_varint(&mut body, 0);
                body.extend_from_slice(&raw);
            } else {
                write_varint(&mut body, raw.len() as i32);
                body.extend_from_slice(&zlib_compress_stored(&raw));
            }
            write_varint(&mut frame, body.len() as i32);
            frame.extend_from_slice(&body);
        }
    }
    frame
}

pub fn decode_packet_body(
    body: &[u8],
    compression: Option<usize>,
) -> Result<(i32, Vec<u8>), String> {
    let uncompressed = match compression {
        None => body.to_vec(),
        Some(_threshold) => {
            let mut r = WireReader::new(body);
            let data_len = usize::try_from(r.read_varint()?)
                .map_err(|_| "negative compressed data length".to_string())?;
            if data_len == 0 {
                if r.remaining() > MAX_PACKET_SIZE {
                    return Err("uncompressed frame exceeds max packet size".to_string());
                }
                r.rest().to_vec()
            } else {
                if data_len > MAX_PACKET_SIZE {
                    return Err("compressed packet exceeds max packet size".to_string());
                }
                let out = zlib_decompress(r.rest(), data_len)?;
                if out.len() != data_len {
                    return Err(format!(
                        "zlib decoded length {} does not match header {}",
                        out.len(),
                        data_len
                    ));
                }
                out
            }
        }
    };
    let mut r = WireReader::new(&uncompressed);
    let pid = r.read_varint()?;
    let payload = r.rest().to_vec();
    Ok((pid, payload))
}

// ---------------------------------------------------------------------------
// Paletted container & Chunk / Light decoders
// ---------------------------------------------------------------------------

pub fn decode_paletted_container(
    reader: &mut WireReader<'_>,
    entry_count: usize,
    indirect_max: u8,
    min_bits: u8,
    direct_bits: u8,
) -> Result<Vec<u32>, String> {
    let mut out = vec![0; entry_count];
    decode_paletted_container_into(
        reader,
        entry_count,
        indirect_max,
        min_bits,
        direct_bits,
        &mut out,
    )?;
    Ok(out)
}

fn decode_paletted_container_into(
    reader: &mut WireReader<'_>,
    entry_count: usize,
    indirect_max: u8,
    min_bits: u8,
    direct_bits: u8,
    out: &mut [u32],
) -> Result<(), String> {
    if out.len() != entry_count {
        return Err(format!(
            "palette output length {} != {entry_count}",
            out.len()
        ));
    }
    let bits = reader.read_u8()?;
    if bits == 0 {
        let single = u32::try_from(reader.read_varint()?)
            .map_err(|_| "negative singleton palette id".to_string())?;
        let data_len = usize::try_from(reader.read_varint()?)
            .map_err(|_| "negative singleton long count".to_string())?;
        if data_len != 0 {
            let _ = reader.take(data_len * 8)?;
        }
        out.fill(single);
        return Ok(());
    }

    let palette = if bits <= indirect_max {
        if bits < min_bits {
            return Err(format!("palette bits {bits} below minimum {min_bits}"));
        }
        let plen = usize::try_from(reader.read_varint()?)
            .map_err(|_| "negative palette length".to_string())?;
        // Every palette entry is a VarInt of at least one byte, so a length
        // past the remaining input can never be satisfied — reject before
        // `with_capacity` turns a hostile count into a huge allocation.
        if plen > reader.remaining() {
            return Err(format!(
                "palette length {plen} exceeds {} remaining bytes",
                reader.remaining()
            ));
        }
        let mut values = Vec::with_capacity(plen);
        for _ in 0..plen {
            values.push(
                u32::try_from(reader.read_varint()?)
                    .map_err(|_| "negative palette entry".to_string())?,
            );
        }
        Some(values)
    } else {
        if bits != direct_bits && bits > 32 {
            return Err(format!("invalid direct palette width {bits}"));
        }
        None
    };

    let data_len = usize::try_from(reader.read_varint()?)
        .map_err(|_| "negative palette data long count".to_string())?;
    let per_word = 64 / usize::from(bits);
    let expected_len = entry_count.div_ceil(per_word);
    if data_len != expected_len {
        return Err(format!(
            "palette long count {data_len} != expected {expected_len} for {bits} bits"
        ));
    }

    let mask = (1u64 << bits) - 1;
    let mut words = Vec::with_capacity(data_len);
    for _ in 0..data_len {
        words.push(reader.read_u64()?);
    }

    for i in 0..entry_count {
        let word = words[i / per_word];
        let shift = (i % per_word) * usize::from(bits);
        let raw = ((word >> shift) & mask) as u32;
        let state = match &palette {
            Some(pal) => *pal
                .get(raw as usize)
                .ok_or_else(|| format!("palette index {raw} out of range {}", pal.len()))?,
            None => raw,
        };
        out[i] = state;
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub struct DecodedSection {
    pub non_air: i16,
    pub states: Box<[u32; 4096]>,
    pub biomes: [u32; 64],
}

#[derive(Clone, Debug)]
pub struct DecodedLightData {
    pub sky_mask: Vec<u64>,
    pub block_mask: Vec<u64>,
    pub empty_sky_mask: Vec<u64>,
    pub empty_block_mask: Vec<u64>,
    pub sky_arrays: Vec<[u8; 2048]>,
    pub block_arrays: Vec<[u8; 2048]>,
}

/// One block-entity record from a `level_chunk_with_light` packet: the
/// packed local X/Z byte, section-relative Y, block-entity type id, and
/// the raw anonymous-NBT payload exactly as it arrived on the wire.
#[derive(Clone, Debug)]
pub struct DecodedBlockEntity {
    pub packed_xz: u8,
    pub y: i16,
    pub kind: i32,
    pub nbt_bytes: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct DecodedChunk {
    pub cx: i32,
    pub cz: i32,
    pub sections: Vec<DecodedSection>,
    pub light: DecodedLightData,
    /// Block entities embedded in the chunk payload, in wire order.
    pub block_entities: Vec<DecodedBlockEntity>,
}

fn decode_light_section_payload(
    reader: &mut WireReader<'_>,
    light_section_count: usize,
    byte_array_masks: bool,
) -> Result<DecodedLightData, String> {
    let read_mask = |r: &mut WireReader<'_>| -> Result<Vec<u64>, String> {
        if byte_array_masks {
            r.read_bitset_bytes(light_section_count.div_ceil(8))
        } else {
            r.read_bitset(light_section_count.div_ceil(64))
        }
    };
    let sky_mask = read_mask(reader)?;
    let block_mask = read_mask(reader)?;
    let empty_sky_mask = read_mask(reader)?;
    let empty_block_mask = read_mask(reader)?;

    let sky_count = usize::try_from(reader.read_varint()?)
        .map_err(|_| "negative sky light array count".to_string())?;
    if sky_count != bitset_count_ones(&sky_mask) {
        return Err(format!(
            "sky light array count {sky_count} != mask popcount {}",
            bitset_count_ones(&sky_mask)
        ));
    }
    let mut sky_arrays = Vec::with_capacity(sky_count);
    for _ in 0..sky_count {
        let len = reader.read_varint()?;
        if len != 2048 {
            return Err(format!("expected 2048-byte sky light array, got {len}"));
        }
        let mut arr = [0u8; 2048];
        arr.copy_from_slice(reader.take(2048)?);
        sky_arrays.push(arr);
    }

    let block_count = usize::try_from(reader.read_varint()?)
        .map_err(|_| "negative block light array count".to_string())?;
    if block_count != bitset_count_ones(&block_mask) {
        return Err(format!(
            "block light array count {block_count} != mask popcount {}",
            bitset_count_ones(&block_mask)
        ));
    }
    let mut block_arrays = Vec::with_capacity(block_count);
    for _ in 0..block_count {
        let len = reader.read_varint()?;
        if len != 2048 {
            return Err(format!("expected 2048-byte block light array, got {len}"));
        }
        let mut arr = [0u8; 2048];
        arr.copy_from_slice(reader.take(2048)?);
        block_arrays.push(arr);
    }

    Ok(DecodedLightData {
        sky_mask,
        block_mask,
        empty_sky_mask,
        empty_block_mask,
        sky_arrays,
        block_arrays,
    })
}

/// Version-sensitive knobs for `level_chunk_with_light` decoding: the
/// block-state bound a version pack declares (`registry.state_count()`),
/// whether the heightmaps field is the 1.21.5+ array-of-`Heightmap`-records
/// form (`false` is the 767 single-NBT-compound form), and whether the four
/// light masks are the 1.21.5+ `java.util.BitSet` byte-array form (`false`
/// is the 767 `VarInt` + `u64` word form).
#[derive(Clone, Copy, Debug)]
pub struct ChunkDecodeProfile {
    pub state_count: usize,
    pub heightmaps_are_records: bool,
    pub byte_array_light_masks: bool,
}

impl ChunkDecodeProfile {
    /// The pinned 1.21.1 profile: kernel `STATE_COUNT` + NBT heightmaps +
    /// long-array light masks.
    pub fn v767() -> Self {
        Self {
            state_count: megu_kernel::STATE_COUNT as usize,
            heightmaps_are_records: false,
            byte_array_light_masks: false,
        }
    }
}

pub fn decode_chunk_packet(
    body: &[u8],
    section_count: usize,
    biome_count: usize,
) -> Result<DecodedChunk, String> {
    decode_chunk_packet_profiled(body, section_count, biome_count, ChunkDecodeProfile::v767())
}

pub fn decode_chunk_packet_profiled(
    body: &[u8],
    section_count: usize,
    biome_count: usize,
    profile: ChunkDecodeProfile,
) -> Result<DecodedChunk, String> {
    if section_count > MAX_WORLD_SECTIONS {
        return Err(format!(
            "section count {section_count} exceeds bound {MAX_WORLD_SECTIONS}"
        ));
    }
    let mut reader = WireReader::new(body);
    let cx = reader.read_i32()?;
    let cz = reader.read_i32()?;
    if profile.heightmaps_are_records {
        // 1.21.5+ form: VarInt count of {type VarInt, packed long array}.
        let count = usize::try_from(reader.read_varint()?)
            .map_err(|_| "negative heightmap count".to_string())?;
        for _ in 0..count {
            let _hm_type = reader.read_varint()?;
            let longs = usize::try_from(reader.read_varint()?)
                .map_err(|_| "negative heightmap long count".to_string())?;
            let longs_bytes = longs
                .checked_mul(8)
                .ok_or_else(|| "heightmap long count overflow".to_string())?;
            let _ = reader.take(longs_bytes)?;
        }
    } else {
        let _heightmaps = reader.read_nbt()?;
    }

    let data_len = usize::try_from(reader.read_varint()?)
        .map_err(|_| "negative chunk data length".to_string())?;
    let section_bytes = reader.take(data_len)?;
    let min_section_bytes = section_count
        .checked_mul(MIN_WIRE_SECTION_BYTES)
        .ok_or_else(|| "chunk section count overflow".to_string())?;
    if data_len < min_section_bytes {
        return Err(format!(
            "chunk section data length {data_len} is below minimum {min_section_bytes} for {section_count} sections"
        ));
    }
    let mut sec_reader = WireReader::new(section_bytes);

    let biome_direct_bits = if biome_count <= 1 {
        0
    } else {
        (usize::BITS - (biome_count - 1).leading_zeros()) as u8
    };
    let state_bound = u32::try_from(profile.state_count.saturating_sub(1)).unwrap_or(u32::MAX);
    let state_direct_bits = (u32::BITS - state_bound.leading_zeros()) as u8;

    let mut sections = Vec::with_capacity(section_count);
    for _ in 0..section_count {
        let non_air = sec_reader.read_i16()?;
        let mut states = Box::new([0u32; 4096]);
        let mut biomes = [0u32; 64];
        decode_paletted_container_into(
            &mut sec_reader,
            states.len(),
            8,
            4,
            state_direct_bits,
            &mut states[..],
        )?;
        decode_paletted_container_into(
            &mut sec_reader,
            biomes.len(),
            3,
            1,
            biome_direct_bits,
            &mut biomes,
        )?;
        sections.push(DecodedSection {
            non_air,
            states,
            biomes,
        });
    }
    if sec_reader.remaining() != 0 {
        return Err(format!(
            "unparsed {} bytes in chunk section payload",
            sec_reader.remaining()
        ));
    }

    let block_entity_count = usize::try_from(reader.read_varint()?)
        .map_err(|_| "negative block entity count".to_string())?;
    // Each record is at least 4 bytes (xz + y + kind varint), so a count past
    // the remaining input can never be satisfied.
    if block_entity_count > reader.remaining() {
        return Err(format!(
            "block entity count {block_entity_count} exceeds {} remaining bytes",
            reader.remaining()
        ));
    }
    let mut block_entities = Vec::with_capacity(block_entity_count);
    for _ in 0..block_entity_count {
        let packed_xz = reader.read_u8()?;
        let y = reader.read_i16()?;
        let kind = reader.read_varint()?;
        let nbt_bytes = read_nbt_raw(&mut reader)?.to_vec();
        block_entities.push(DecodedBlockEntity {
            packed_xz,
            y,
            kind,
            nbt_bytes,
        });
    }

    let light = decode_light_section_payload(
        &mut reader,
        section_count + 2,
        profile.byte_array_light_masks,
    )?;
    Ok(DecodedChunk {
        cx,
        cz,
        sections,
        light,
        block_entities,
    })
}

pub fn decode_update_light_packet(
    body: &[u8],
    section_count: usize,
    byte_array_masks: bool,
) -> Result<(i32, i32, DecodedLightData), String> {
    if section_count > MAX_WORLD_SECTIONS {
        return Err(format!(
            "section count {section_count} exceeds bound {MAX_WORLD_SECTIONS}"
        ));
    }
    let mut reader = WireReader::new(body);
    let cx = reader.read_varint()?;
    let cz = reader.read_varint()?;
    let light = decode_light_section_payload(&mut reader, section_count + 2, byte_array_masks)?;
    Ok((cx, cz, light))
}

pub fn decode_section_blocks_update(body: &[u8]) -> Result<Vec<([i32; 3], u32)>, String> {
    let mut reader = WireReader::new(body);
    let section_pos = reader.read_i64()?;
    let sx = (section_pos >> 42) as i32;
    let sz = ((section_pos << 22) >> 42) as i32;
    let sy = ((section_pos << 44) >> 44) as i32;

    let count = usize::try_from(reader.read_varint()?)
        .map_err(|_| "negative section update count".to_string())?;
    // Each update record is a VarLong of at least one byte, so a count past
    // the remaining input can never be satisfied.
    if count > reader.remaining() {
        return Err(format!(
            "section update count {count} exceeds {} remaining bytes",
            reader.remaining()
        ));
    }
    let mut updates = Vec::with_capacity(count);
    for _ in 0..count {
        let record = reader.read_varlong()? as u64;
        let state = (record >> 12) as u32;
        let lx = ((record >> 8) & 0x0f) as i32;
        let lz = ((record >> 4) & 0x0f) as i32;
        let ly = (record & 0x0f) as i32;
        updates.push(([sx * 16 + lx, sy * 16 + ly, sz * 16 + lz], state));
    }
    Ok(updates)
}

// ---------------------------------------------------------------------------
// Dimension metadata & Play events
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DimensionMeta {
    pub name: String,
    pub min_y: i32,
    pub height: i32,
    pub has_skylight: bool,
}

impl Default for DimensionMeta {
    fn default() -> Self {
        Self {
            name: "minecraft:overworld".to_string(),
            min_y: -64,
            height: 384,
            has_skylight: true,
        }
    }
}

impl DimensionMeta {
    pub fn section_count(&self) -> usize {
        (self.height / 16).max(1) as usize
    }

    pub fn min_section_y(&self) -> i32 {
        self.min_y.div_euclid(16)
    }

    fn builtin(name: &str) -> Option<(i32, i32, bool)> {
        match name {
            "minecraft:overworld" | "minecraft:overworld_caves" => Some((-64, 384, true)),
            "minecraft:the_nether" | "minecraft:the_end" => Some((0, 256, false)),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct TeleportSync {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f32,
    pub pitch: f32,
    /// Relative-flag bitmask — a `u8` on the 767 wire but a full `Int` on
    /// 26.x (which adds `DELTA_*`/`ROTATE_DELTA` bits above `0x10`).
    pub flags: i32,
    pub teleport_id: i32,
}

/// One decoded `sound_effect` (0x68) or `sound_entity` (0x67) payload —
/// the typed wire event [`crate::audio_out::AudioRuntime`] ingests.
#[derive(Clone, Debug)]
pub struct WireSoundEvent {
    /// Inline `sound_event` identifier (holder id `0`), e.g.
    /// `minecraft:entity.player.levelup`.
    pub name: Option<String>,
    /// `minecraft:sound_event` registry id (holder id `>0`, minus one).
    pub registry_id: Option<u32>,
    /// Vanilla sound-source category (0=master .. 9=voice).
    pub category: i32,
    /// World position in blocks — fixed-point /8 decoded (`sound_effect`
    /// only).
    pub position: Option<[f32; 3]>,
    /// Attached entity id (`sound_entity` only).
    pub entity_id: Option<i32>,
    /// Wire volume (0..=1 typical; the server may send larger).
    pub volume: f32,
    /// Wire pitch multiplier (0.5..=2.0 per vanilla).
    pub pitch: f32,
    /// Wire seed — used for variant selection like vanilla's seeded pick.
    pub seed: i64,
    /// Optional fixed audible range on inline events (blocks).
    pub fixed_range: Option<f32>,
}

/// One decoded `stop_sound` (0x6A) payload: flags byte, optional category
/// varint, optional sound-event identifier.
#[derive(Clone, Debug)]
pub struct WireStopSound {
    /// Sound-source category filter when flag 0x01 is set.
    pub category: Option<i32>,
    /// Event-name filter when flag 0x02 is set.
    pub name: Option<String>,
}

/// One decoded `system_chat` payload retained bounded for consumers that
/// need the raw NBT component (styled text, click events, translatable
/// keys). `PlayEvent::SystemChat` carries only the extracted plain text —
/// its field shape is frozen by downstream consumers — so the raw bytes
/// ride this side channel exactly like [`WireSoundEvent`] does for audio.
#[derive(Clone, Debug)]
pub struct WireChatEvent {
    /// Anonymous-NBT component bytes exactly as received on the wire.
    pub nbt_bytes: Vec<u8>,
    /// Action-bar (overlay) flag from the packet trailer.
    pub overlay: bool,
}

// ---------------------------------------------------------------------------
// Chat component interactive spans
// ---------------------------------------------------------------------------
//
// Vanilla `net.minecraft.network.chat.Component` is a *style tree*: every node
// carries a `Style` (`color`, the five decorations, `clickEvent`,
// `hoverEvent`, `insertion`) and its `extra` children inherit whatever they do
// not override (`Style.applyTo`). `Component.getString` — the only thing this
// tree used to expose — throws all of that away, so a clickable
// `run_command` span or a `show_item` tooltip vanished before the HUD could
// see it.
//
// The decoders below flatten one component into display-ready runs: the style
// is resolved during the walk (so no consumer re-walks the tree or inherits
// twice), the colour is packed `0xRRGGBB`, and the bounded walk fails closed on
// a hostile payload instead of allocating per node. Both wire forms decode
// through the same walk — the anonymous NBT one `system_chat` /
// `player_chat` / `disguised_chat` carry, and the JSON one a resource pack or
// a legacy plugin still speaks.

/// Bound on the flattened run count of one chat component. Vanilla bounds
/// component nesting (§512 siblings) but a legitimately styled message still
/// prints far fewer runs than this, so the cap never truncates a real line.
pub const MAX_CHAT_SPANS: usize = 512;

/// Bound on the component tree walk depth — deeper nesting is dropped rather
/// than recursed into.
const CHAT_COMPONENT_DEPTH: usize = 32;

/// `ClickEvent.Action` cases this client can act on. `open_file` and
/// `change_page` are deliberately absent: one is a filesystem open and the
/// other only means something inside a written book, so neither becomes a
/// live chat action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WireClickEvent {
    /// `open_url` — the click site validates the scheme, never this decoder.
    OpenUrl(String),
    /// `run_command` — sent to the server as-is (a leading `/` is optional in
    /// the packet form).
    RunCommand(String),
    /// `suggest_command` — replaces the chat input buffer.
    SuggestCommand(String),
    /// `copy_to_clipboard`.
    CopyToClipboard(String),
}

/// `HoverEvent.Action` cases with a rendering rule this client owns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WireHoverEvent {
    /// `show_text` — the contents component flattened to display lines.
    ShowText(Vec<String>),
    /// `show_item` — the item stack the tooltip stands for.
    ShowItem {
        /// Namespaced item id (`minecraft:stone`).
        id: String,
        /// Stack count (`count`, or the legacy `Count` tag).
        count: i32,
    },
    /// `show_entity` — the entity the tooltip stands for.
    ShowEntity {
        /// Display name flattened to text (`name`), empty when absent.
        name: String,
        /// Entity type id (`minecraft:pig`).
        entity_type: String,
        /// Entity UUID in canonical dashed form, when the payload names one.
        uuid: Option<String>,
    },
}

/// One flattened chat run: the text plus the *resolved* style it prints with.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WireChatStyle {
    /// `Style.getColor().getValue()` packed as `0xRRGGBB`; `None` keeps the
    /// chat row's own foreground colour.
    pub color: Option<u32>,
    pub bold: bool,
    pub italic: bool,
    pub underlined: bool,
    pub strikethrough: bool,
    pub obfuscated: bool,
    pub click: Option<WireClickEvent>,
    pub hover: Option<WireHoverEvent>,
    pub insertion: Option<String>,
}

impl WireChatStyle {
    /// `Style.applyTo` in the child direction: the child's own values win, the
    /// parent fills in the rest.
    fn with_patch(&self, patch: &WireStylePatch) -> Self {
        Self {
            color: patch.color.or(self.color),
            bold: patch.bold.unwrap_or(self.bold),
            italic: patch.italic.unwrap_or(self.italic),
            underlined: patch.underlined.unwrap_or(self.underlined),
            strikethrough: patch.strikethrough.unwrap_or(self.strikethrough),
            obfuscated: patch.obfuscated.unwrap_or(self.obfuscated),
            click: patch.click.clone().or_else(|| self.click.clone()),
            hover: patch.hover.clone().or_else(|| self.hover.clone()),
            insertion: patch.insertion.clone().or_else(|| self.insertion.clone()),
        }
    }
}

/// One flattened chat run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WireChatSpan {
    pub text: String,
    pub style: WireChatStyle,
}

/// The style fields a component node *declares*; `None` means "inherit".
#[derive(Clone, Debug, Default)]
struct WireStylePatch {
    color: Option<u32>,
    bold: Option<bool>,
    italic: Option<bool>,
    underlined: Option<bool>,
    strikethrough: Option<bool>,
    obfuscated: Option<bool>,
    click: Option<WireClickEvent>,
    hover: Option<WireHoverEvent>,
    insertion: Option<String>,
}

/// One component node in wire-independent form.
#[derive(Clone, Debug, Default)]
struct ChatComponentNode {
    text: String,
    patch: WireStylePatch,
    extra: Vec<ChatComponentNode>,
}

/// Flatten one anonymous-NBT chat component into display-ready runs.
pub fn decode_chat_spans_nbt(nbt_bytes: &[u8]) -> Result<Vec<WireChatSpan>, String> {
    if nbt_bytes.is_empty() {
        return Ok(Vec::new());
    }
    let value = WireReader::new(nbt_bytes).read_nbt()?;
    Ok(chat_spans_from_node(&chat_component_from_nbt(&value, 0)))
}

/// Flatten one JSON chat component (`Component.Serializer.fromJson`) into
/// display-ready runs.
pub fn decode_chat_spans_json(text: &str) -> Result<Vec<WireChatSpan>, String> {
    let limits = megu_core::json::JsonLimits {
        max_depth: CHAT_COMPONENT_DEPTH,
        max_nodes: 20_000,
        max_bytes: 1 << 20,
    };
    let value = megu_core::json::parse_json_with_limits(text, limits, true)
        .map_err(|error| error.to_string())?;
    Ok(chat_spans_from_node(&chat_component_from_json(&value, 0)))
}

/// Flatten a component tree into style-resolved runs.
fn chat_spans_from_node(node: &ChatComponentNode) -> Vec<WireChatSpan> {
    let mut spans = Vec::new();
    push_chat_spans(node, &WireChatStyle::default(), &mut spans);
    spans
}

fn push_chat_spans(node: &ChatComponentNode, parent: &WireChatStyle, out: &mut Vec<WireChatSpan>) {
    if out.len() >= MAX_CHAT_SPANS {
        return;
    }
    let style = parent.with_patch(&node.patch);
    if !node.text.is_empty() {
        out.push(WireChatSpan {
            text: node.text.clone(),
            style: style.clone(),
        });
    }
    for child in &node.extra {
        if out.len() >= MAX_CHAT_SPANS {
            return;
        }
        push_chat_spans(child, &style, out);
    }
}

fn chat_component_from_nbt(value: &NbtValue, depth: usize) -> ChatComponentNode {
    if depth >= CHAT_COMPONENT_DEPTH {
        return ChatComponentNode::default();
    }
    match value {
        NbtValue::String(text) => ChatComponentNode {
            text: text.clone(),
            ..ChatComponentNode::default()
        },
        NbtValue::List(items) => ChatComponentNode {
            extra: items
                .iter()
                .map(|item| chat_component_from_nbt(item, depth + 1))
                .collect(),
            ..ChatComponentNode::default()
        },
        NbtValue::Compound(map) => {
            let mut node = ChatComponentNode {
                text: chat_component_text(
                    map.get("text"),
                    map.get("translate"),
                ),
                patch: WireStylePatch {
                    color: map
                        .get("color")
                        .and_then(nbt_str)
                        .and_then(parse_chat_color),
                    bold: map.get("bold").and_then(NbtValue::as_bool),
                    italic: map.get("italic").and_then(NbtValue::as_bool),
                    underlined: map.get("underlined").and_then(NbtValue::as_bool),
                    strikethrough: map.get("strikethrough").and_then(NbtValue::as_bool),
                    obfuscated: map.get("obfuscated").and_then(NbtValue::as_bool),
                    click: map.get("clickEvent").and_then(click_event_from_nbt),
                    hover: map
                        .get("hoverEvent")
                        .and_then(|hover| hover_event_from_nbt(hover, depth + 1)),
                    insertion: map.get("insertion").and_then(nbt_str).map(str::to_owned),
                },
                extra: Vec::new(),
            };
            if let Some(NbtValue::List(extra)) = map.get("extra") {
                node.extra = extra
                    .iter()
                    .map(|item| chat_component_from_nbt(item, depth + 1))
                    .collect();
            }
            node
        }
        _ => ChatComponentNode::default(),
    }
}

fn chat_component_from_json(value: &megu_core::json::JsonValue, depth: usize) -> ChatComponentNode {
    use megu_core::json::JsonValue;
    if depth >= CHAT_COMPONENT_DEPTH {
        return ChatComponentNode::default();
    }
    match value {
        JsonValue::Null => ChatComponentNode::default(),
        JsonValue::String(text) => ChatComponentNode {
            text: text.clone(),
            ..ChatComponentNode::default()
        },
        // Vanilla's JSON codec accepts a bare number/bool as literal text.
        JsonValue::Number(number) => ChatComponentNode {
            text: trim_json_number(*number),
            ..ChatComponentNode::default()
        },
        JsonValue::Bool(flag) => ChatComponentNode {
            text: flag.to_string(),
            ..ChatComponentNode::default()
        },
        JsonValue::Array(items) => ChatComponentNode {
            extra: items
                .iter()
                .map(|item| chat_component_from_json(item, depth + 1))
                .collect(),
            ..ChatComponentNode::default()
        },
        JsonValue::Object(_) => {
            let mut node = ChatComponentNode {
                text: chat_component_text_json(value.get("text"), value.get("translate")),
                patch: WireStylePatch {
                    color: parse_chat_color(value.get_str("color").unwrap_or_default()),
                    bold: value.get("bold").and_then(JsonValue::as_bool),
                    italic: value.get("italic").and_then(JsonValue::as_bool),
                    underlined: value.get("underlined").and_then(JsonValue::as_bool),
                    strikethrough: value.get("strikethrough").and_then(JsonValue::as_bool),
                    obfuscated: value.get("obfuscated").and_then(JsonValue::as_bool),
                    click: value.get("clickEvent").and_then(click_event_from_json),
                    hover: value
                        .get("hoverEvent")
                        .and_then(|hover| hover_event_from_json(hover, depth + 1)),
                    insertion: value.get_str("insertion").map(str::to_owned),
                },
                extra: Vec::new(),
            };
            if let Some(extra) = value.get("extra").and_then(JsonValue::as_array) {
                node.extra = extra
                    .iter()
                    .map(|item| chat_component_from_json(item, depth + 1))
                    .collect();
            }
            node
        }
    }
}

/// The text a single node contributes: `text`, else the `translate` key. A
/// translatable component with no language table renders its key — the same
/// text `NbtValue::extract_text` has always produced for this tree — and
/// `score` / `selector` / `keybind` / `nbt` nodes resolve to nothing, exactly
/// as they did before the style was carried.
fn chat_component_text(text: Option<&NbtValue>, translate: Option<&NbtValue>) -> String {
    if let Some(text) = text.and_then(nbt_str) {
        return text.to_owned();
    }
    translate.and_then(nbt_str).map(str::to_owned).unwrap_or_default()
}

/// [`chat_component_text`] over the JSON wire form.
fn chat_component_text_json(
    text: Option<&megu_core::json::JsonValue>,
    translate: Option<&megu_core::json::JsonValue>,
) -> String {
    use megu_core::json::JsonValue;
    if let Some(text) = text.and_then(JsonValue::as_str) {
        return text.to_owned();
    }
    translate
        .and_then(JsonValue::as_str)
        .map(str::to_owned)
        .unwrap_or_default()
}

fn nbt_str(value: &NbtValue) -> Option<&str> {
    match value {
        NbtValue::String(text) => Some(text),
        _ => None,
    }
}

fn trim_json_number(number: f64) -> String {
    if number.fract() == 0.0 && number.abs() < 1e15 {
        (number as i64).to_string()
    } else {
        format!("{number}")
    }
}

/// `TextColor.fromSerialized` — `#RRGGBB` or one of `ChatFormatting`'s sixteen
/// colour names. The names are the enum's own codec constant (the same sixteen
/// `vanilla_team_color` carries for team colours), not content data.
fn parse_chat_color(name: &str) -> Option<u32> {
    let name = name.trim();
    if let Some(hex) = name.strip_prefix('#') {
        if hex.len() != 6 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        return u32::from_str_radix(hex, 16).ok();
    }
    const NAMED: [(&str, u32); 16] = [
        ("black", 0x000000),
        ("dark_blue", 0x0000aa),
        ("dark_green", 0x00aa00),
        ("dark_aqua", 0x00aaaa),
        ("dark_red", 0xaa0000),
        ("dark_purple", 0xaa00aa),
        ("gold", 0xffaa00),
        ("gray", 0xaaaaaa),
        ("dark_gray", 0x555555),
        ("blue", 0x5555ff),
        ("green", 0x55ff55),
        ("aqua", 0x55ffff),
        ("red", 0xff5555),
        ("light_purple", 0xff55ff),
        ("yellow", 0xffff55),
        ("white", 0xffffff),
    ];
    NAMED
        .iter()
        .find(|(label, _)| label.eq_ignore_ascii_case(name))
        .map(|(_, rgb)| *rgb)
}

fn click_event_from_nbt(value: &NbtValue) -> Option<WireClickEvent> {
    let map = match value {
        NbtValue::Compound(map) => map,
        _ => return None,
    };
    let action = map.get("action").and_then(nbt_str)?;
    let value = map.get("value").and_then(nbt_str)?;
    click_event(action, value)
}

fn click_event_from_json(value: &megu_core::json::JsonValue) -> Option<WireClickEvent> {
    click_event(value.get_str("action")?, value.get_str("value")?)
}

fn click_event(action: &str, value: &str) -> Option<WireClickEvent> {
    Some(match action {
        "open_url" => WireClickEvent::OpenUrl(value.to_owned()),
        "run_command" => WireClickEvent::RunCommand(value.to_owned()),
        "suggest_command" => WireClickEvent::SuggestCommand(value.to_owned()),
        "copy_to_clipboard" => WireClickEvent::CopyToClipboard(value.to_owned()),
        _ => return None,
    })
}

fn hover_event_from_nbt(value: &NbtValue, depth: usize) -> Option<WireHoverEvent> {
    let map = match value {
        NbtValue::Compound(map) => map,
        _ => return None,
    };
    let action = map.get("action").and_then(nbt_str)?;
    // 1.21.1 renamed the payload key to `contents`; `value` is the 1.16 spelling
    // older servers and datapacks still emit.
    let contents = map.get("contents").or_else(|| map.get("value"))?;
    Some(match action {
        "show_text" => WireHoverEvent::ShowText(hover_text_lines(
            chat_component_from_nbt(contents, depth),
        )),
        "show_item" => {
            let item = match contents {
                NbtValue::Compound(item) => item,
                _ => return None,
            };
            WireHoverEvent::ShowItem {
                id: item.get("id").and_then(nbt_str)?.to_owned(),
                count: item
                    .get("count")
                    .or_else(|| item.get("Count"))
                    .and_then(NbtValue::as_i32)
                    .unwrap_or(1),
            }
        }
        "show_entity" => {
            let entity = match contents {
                NbtValue::Compound(entity) => entity,
                _ => return None,
            };
            WireHoverEvent::ShowEntity {
                name: hover_entity_name(entity.get("name"), depth),
                entity_type: entity
                    .get("type")
                    .or_else(|| entity.get("id"))
                    .and_then(nbt_str)
                    .unwrap_or_default()
                    .to_owned(),
                uuid: entity_string_uuid(entity.get("id")),
            }
        }
        _ => return None,
    })
}

fn hover_event_from_json(
    value: &megu_core::json::JsonValue,
    depth: usize,
) -> Option<WireHoverEvent> {
    use megu_core::json::JsonValue;
    let action = value.get_str("action")?;
    let contents = value.get("contents").or_else(|| value.get("value"))?;
    Some(match action {
        "show_text" => WireHoverEvent::ShowText(hover_text_lines(chat_component_from_json(
            contents, depth,
        ))),
        "show_item" => WireHoverEvent::ShowItem {
            id: contents.get_str("id")?.to_owned(),
            count: contents
                .get("count")
                .or_else(|| contents.get("Count"))
                .and_then(JsonValue::as_i64)
                .and_then(|count| i32::try_from(count).ok())
                .unwrap_or(1),
        },
        "show_entity" => WireHoverEvent::ShowEntity {
            name: hover_entity_name_json(contents.get("name"), depth),
            entity_type: contents
                .get("type")
                .or_else(|| contents.get("id"))
                .and_then(JsonValue::as_str)
                .unwrap_or_default()
                .to_owned(),
            uuid: contents
                .get("id")
                .and_then(JsonValue::as_str)
                .filter(|id| !is_entity_type_id(id))
                .map(str::to_owned),
        },
        _ => return None,
    })
}

/// The `show_text` tooltip body: the flattened component split on hard line
/// breaks, one tooltip row per line.
fn hover_text_lines(node: ChatComponentNode) -> Vec<String> {
    let spans = chat_spans_from_node(&node);
    let mut lines = Vec::new();
    let mut current = String::new();
    for span in spans {
        for (index, piece) in span.text.split('\n').enumerate() {
            if index > 0 {
                lines.push(std::mem::take(&mut current));
            }
            current.push_str(piece);
        }
    }
    lines.push(current);
    lines.retain(|line| !line.is_empty());
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

fn hover_entity_name(name: Option<&NbtValue>, depth: usize) -> String {
    name.map(|name| {
        chat_spans_from_node(&chat_component_from_nbt(name, depth))
            .iter()
            .map(|span| span.text.as_str())
            .collect::<String>()
    })
    .unwrap_or_default()
}

fn hover_entity_name_json(name: Option<&megu_core::json::JsonValue>, depth: usize) -> String {
    name.map(|name| {
        chat_spans_from_node(&chat_component_from_json(name, depth))
            .iter()
            .map(|span| span.text.as_str())
            .collect::<String>()
    })
    .unwrap_or_default()
}

/// `show_entity.id` is the entity UUID in the modern form. Keep it only when it
/// parses as one, so a payload that spells a type id there cannot render as a
/// UUID row.
fn entity_string_uuid(id: Option<&NbtValue>) -> Option<String> {
    let id = id.and_then(nbt_str)?;
    parse_uuid(id).ok()?;
    Some(id.to_owned())
}

fn is_entity_type_id(id: &str) -> bool {
    id.contains(':') && parse_uuid(id).is_err()
}

/// Decode `sound_effect`/`sound_entity` payloads (`entity_bound` selects
/// entity-id vs fixed-point-position layout) on the 767 wire.
pub fn decode_play_sound_body(body: &[u8], entity_bound: bool) -> Result<WireSoundEvent, String> {
    let mut r = WireReader::new(body);
    let holder = r.read_varint()?;
    let (name, registry_id, fixed_range) = if holder == 0 {
        let name = r.read_string(256)?;
        let has_range = r.read_bool()?;
        let range = if has_range { Some(r.read_f32()?) } else { None };
        (Some(name), None, range)
    } else {
        let id =
            u32::try_from(holder - 1).map_err(|_| "invalid sound_event registry id".to_string())?;
        (None, Some(id), None)
    };
    let category = r.read_varint()?;
    let (position, entity_id) = if entity_bound {
        (None, Some(r.read_varint()?))
    } else {
        // Effect positions are fixed-point Ints: real = raw / 8.
        let x = r.read_i32()?;
        let y = r.read_i32()?;
        let z = r.read_i32()?;
        (Some([x as f32 / 8.0, y as f32 / 8.0, z as f32 / 8.0]), None)
    };
    Ok(WireSoundEvent {
        name,
        registry_id,
        category,
        position,
        entity_id,
        volume: r.read_f32()?,
        pitch: r.read_f32()?,
        seed: r.read_i64()?,
        fixed_range,
    })
}

/// Decode a `stop_sound` payload on the 767 wire: flags byte (0x01 category
/// present, 0x02 name present), optional category varint, optional
/// sound-event identifier.
pub fn decode_stop_sound_body(body: &[u8]) -> Result<WireStopSound, String> {
    let mut r = WireReader::new(body);
    let flags = r.read_u8()?;
    let category = if flags & 0x01 != 0 {
        Some(r.read_varint()?)
    } else {
        None
    };
    let name = if flags & 0x02 != 0 {
        Some(r.read_string(256)?)
    } else {
        None
    };
    Ok(WireStopSound { category, name })
}

// ---------------------------------------------------------------------------
// Accounting for clientbound play packets that have no `PlayEvent` model
// ---------------------------------------------------------------------------
//
// audit lane-unbiased-audit-1 P1-1/P1-2: nine protocol-767 clientbound play
// packets had no decoder and every one of them fell through to
// `PlayEvent::Other(pid)`, which `client-app/src/world.rs` and
// `client-gpu/src/live_session.rs` consume as a no-op — so a whole family could
// vanish with no counter and no log. `PlayEvent` is not extendable here: those
// two consumers are outside this lane, and
// `tools/client_vertical_wiring_audit.py`'s `s2c_play_event_consumption` check
// fails on any variant no non-test consumer names. The replacement is this
// ledger: every frame that does not become a modeled event is decoded (where the
// vanilla codec is walkable without a content table this tree does not carry)
// and counted, and the first frame of each family produces one diagnostic.

/// Why a clientbound play frame did not become a modeled [`PlayEvent`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum S2cUnmodeled {
    /// The body was decoded and validated end to end, but no consumer owns the
    /// value yet, so it is deliberately not modeled as an event.
    DecodedNoConsumer,
    /// No bytecode-verified body walker exists: the packet's shape depends on a
    /// vanilla content table this tree does not carry yet.
    NoShapeOwner,
    /// The body (or a component inside it) failed validation and the frame was
    /// tolerated instead of aborting the session.
    InvalidBody,
    /// 26.x wire: the 767 family decoders do not apply to this shape.
    OtherVersionWire,
    /// The id is not in the active protocol table at all.
    UnknownPacketId,
}

impl S2cUnmodeled {
    fn reason(self) -> &'static str {
        match self {
            Self::DecodedNoConsumer => "decoded, but no client model consumes it yet",
            Self::NoShapeOwner => {
                "no bytecode-verified decoder: its shape needs a vanilla content table \
                 this tree does not carry"
            }
            Self::InvalidBody => "payload failed validation; tolerated instead of aborting",
            Self::OtherVersionWire => {
                "26.x wire: the protocol-767 family decoders do not apply to its shape"
            }
            Self::UnknownPacketId => "packet id is absent from the active protocol table",
        }
    }
}

/// Per-id accounting for one clientbound play packet family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct S2cPacketTally {
    /// Frames seen for this id.
    pub frames: u64,
    /// The reason recorded for the first frame.
    pub cause: S2cUnmodeled,
}

/// Counts of clientbound play frames that did not become a modeled
/// [`PlayEvent`], keyed by packet id, plus the once-per-session diagnostics
/// already emitted.
///
/// Both maps are keyed by packet id (bounded by the active protocol table) and
/// by `(id, cause)`, so a peer repeating a bad packet can neither grow the
/// ledger nor repeat the log line.
///
/// `frames()` is the drop counter audit P1-1 asked for: a session can report
/// how many play frames were accounted for without a model, and how many
/// distinct families they belonged to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct S2cLedger {
    tallies: BTreeMap<i32, S2cPacketTally>,
    reported: BTreeSet<(i32, S2cUnmodeled)>,
}

impl S2cLedger {
    /// Record one frame of `pid` that did not become a modeled event.
    ///
    /// Returns the diagnostic to print when this is the first frame for
    /// `(pid, cause)`; later frames only advance the counter, so a hostile peer
    /// repeating a bad packet cannot flood the log.
    pub fn note(&mut self, pid: i32, cause: S2cUnmodeled, name: Option<&str>) -> Option<String> {
        let tally = self
            .tallies
            .entry(pid)
            .or_insert(S2cPacketTally { frames: 0, cause });
        tally.frames = tally.frames.saturating_add(1);
        if !self.reported.insert((pid, cause)) {
            return None;
        }
        let label = match name {
            Some(name) => name.to_string(),
            None => format!("0x{pid:02x}"),
        };
        Some(format!(
            "clientbound play {label}: {} ({})",
            cause.reason(),
            tally.frames
        ))
    }

    /// The tally recorded for one packet id, if any frame was accounted.
    pub fn tally(&self, pid: i32) -> Option<S2cPacketTally> {
        self.tallies.get(&pid).copied()
    }

    /// Total accounted frames across every family.
    pub fn frames(&self) -> u64 {
        self.tallies.values().map(|tally| tally.frames).sum()
    }

    /// Number of distinct packet ids accounted.
    pub fn families(&self) -> usize {
        self.tallies.len()
    }

    /// One-line session summary; `None` when every frame was modeled.
    pub fn summary(&self) -> Option<String> {
        if self.tallies.is_empty() {
            return None;
        }
        Some(format!(
            "{} clientbound play frames across {} packet families were accounted without a client model",
            self.frames(),
            self.families()
        ))
    }
}

#[derive(Clone, Debug)]
pub enum PlayEvent {
    JoinGame {
        entity_id: i32,
        dimension: DimensionMeta,
        /// `login.is_hardcore` — the death screen switches to the
        /// hardcore "Game over!" / spectate-only variant on this.
        hardcore: bool,
    },
    Respawn {
        dimension: DimensionMeta,
    },
    KeepAlive(i64),
    Teleport(TeleportSync),
    ChunkBatchStart,
    ChunkData(Box<DecodedChunk>),
    ChunkBatchFinished(i32),
    UpdateLight {
        cx: i32,
        cz: i32,
        light: DecodedLightData,
    },
    BlockUpdate {
        pos: [i32; 3],
        state_id: u32,
    },
    SectionBlocksUpdate(Vec<([i32; 3], u32)>),
    UnloadChunk {
        cx: i32,
        cz: i32,
    },
    SetCenterChunk {
        cx: i32,
        cz: i32,
    },
    SetHealth {
        health: f32,
        food: i32,
        saturation: f32,
    },
    /// `system_chat` — extracted plain text plus the overlay (action-bar)
    /// flag; the NBT component itself stays in `protocol`'s decoder.
    SystemChat {
        text: String,
        overlay: bool,
    },
    // -- Entities ---------------------------------------------------------
    /// `add_entity` — a non-player entity spawn.
    AddEntity {
        eid: i32,
        uuid: [u8; 16],
        entity_type: i32,
        x: f64,
        y: f64,
        z: f64,
        /// Head yaw in degrees (wire angle byte decoded as `byte * 360/256`).
        pitch: f32,
        yaw: f32,
        head_yaw: f32,
        /// `objectData` — entity-type-specific spawn data (e.g. falling-block
        /// state id, area-effect cloud radius).
        data: i32,
        /// Velocity in blocks/tick (wire i16 fixed-point / 8000).
        vx: f64,
        vy: f64,
        vz: f64,
    },
    /// `remove_entities` — entity ids destroyed this tick.
    RemoveEntities {
        eids: Vec<i32>,
    },
    /// `move_entity_pos` — relative position delta in blocks (wire i16 / 4096).
    MoveEntityPos {
        eid: i32,
        dx: f64,
        dy: f64,
        dz: f64,
        on_ground: bool,
    },
    /// `move_entity_pos_rot` — relative move plus yaw/pitch (degrees).
    MoveEntityPosRot {
        eid: i32,
        dx: f64,
        dy: f64,
        dz: f64,
        yaw: f32,
        pitch: f32,
        on_ground: bool,
    },
    /// `move_entity_rot` — yaw/pitch only (degrees).
    MoveEntityRot {
        eid: i32,
        yaw: f32,
        pitch: f32,
        on_ground: bool,
    },
    /// `teleport_entity` — absolute entity teleport.
    TeleportEntity {
        eid: i32,
        x: f64,
        y: f64,
        z: f64,
        yaw: f32,
        pitch: f32,
        on_ground: bool,
    },
    /// `rotate_head` — entity head-yaw rotation (degrees).
    RotateHead {
        eid: i32,
        head_yaw: f32,
    },
    /// `set_entity_motion` — entity velocity (wire i16 / 8000).
    SetEntityMotion {
        eid: i32,
        vx: f64,
        vy: f64,
        vz: f64,
    },
    /// `entity_event` — entity status byte (hurt flash, death, totem, ...).
    EntityEvent {
        eid: i32,
        status: i8,
    },
    /// `hurt_animation` — red hurt-flash yaw for the entity.
    HurtAnimation {
        eid: i32,
        yaw: f32,
    },
    /// `damage_event` — damage source ids plus an optional source position.
    DamageEvent {
        eid: i32,
        source_type: i32,
        source_cause: i32,
        source_direct: i32,
        source_position: Option<[f64; 3]>,
    },
    /// `set_equipment` — equipment slot entries; each `item_wire` is the raw
    /// `Slot` payload exactly as it arrived (bounded by the slot skipper).
    SetEquipment {
        eid: i32,
        entries: Vec<EquipmentEntry>,
    },
    /// `set_entity_data` — entity metadata entries kept as raw wire bytes
    /// (index/type/value records terminated by `0xFF`).
    SetEntityData {
        eid: i32,
        raw_entries: Vec<u8>,
    },
    // -- World / time / weather / particles / block entities ----------------
    /// `set_time` — world age and time-of-day (both i64 game ticks).
    SetTime {
        world_age: i64,
        time_of_day: i64,
    },
    /// `game_event` — game-state change (weather, game mode, win, ...).
    GameEvent {
        event: u8,
        value: f32,
    },
    /// `level_event` — world effect at a position (particles, sounds, ...).
    LevelEvent {
        event: i32,
        pos: [i32; 3],
        data: i32,
        disable_relative_volume: bool,
    },
    /// `level_particles` — particle spawn; `particle_data` is the raw
    /// particle-type-specific payload following the type id.
    LevelParticles {
        particle_id: i32,
        long_distance: bool,
        x: f64,
        y: f64,
        z: f64,
        offset_x: f32,
        offset_y: f32,
        offset_z: f32,
        max_speed: f32,
        count: i32,
        particle_data: Vec<u8>,
    },
    /// `block_destruction` — block-break stage animation.
    BlockDestruction {
        breaker_eid: i32,
        pos: [i32; 3],
        stage: i8,
    },
    /// `explode` — blast effect: centre, per-block destruction records,
    /// local-player knockback, interaction kind, emitter particle ids and
    /// the explosion sound-event holder.
    Explosion {
        x: f64,
        y: f64,
        z: f64,
        /// Blast strength (`radius`).
        power: f32,
        /// `(dx, dy, dz)` byte offsets of destroyed blocks, relative to
        /// `floor(x, y, z)` — capped by the packet bounds and
        /// [`MAX_EXPLOSION_RECORDS`].
        records: Vec<[i8; 3]>,
        /// Knockback delta applied to the local player's motion.
        knockback: [f32; 3],
        /// `block_interaction` enum ordinal (0 keep, 1 destroy,
        /// 2 destroy-with-decay, 3 trigger).
        block_interaction: i32,
        /// Small explosion emitter `ParticleOptions` id (payload-free
        /// kinds only — see the `explode` decoder).
        small_particle_id: i32,
        /// Large explosion emitter `ParticleOptions` id.
        large_particle_id: i32,
        /// Explosion sound event: inline holder name or `sound_event`
        /// registry id.
        sound_name: Option<String>,
        sound_id: Option<u32>,
    },
    /// `block_entity_data` — block-entity NBT update; `nbt_bytes` is empty
    /// when the packet carries the absent-NBT marker (`0x00`).
    BlockEntityData {
        pos: [i32; 3],
        kind: i32,
        nbt_bytes: Vec<u8>,
    },
    // -- Containers / menus -------------------------------------------------
    /// `open_screen` — menu open; `title_nbt` is the raw anonymous-NBT title.
    OpenScreen {
        window_id: i32,
        menu_type: i32,
        title_nbt: Vec<u8>,
    },
    /// `container_set_content` — full container contents. `slot_count` is the
    /// item-array count; `raw_payload` holds the remaining slot bytes
    /// (items plus the carried item) exactly as received.
    ContainerSetContent {
        window_id: u8,
        state_id: i32,
        slot_count: i32,
        raw_payload: Vec<u8>,
    },
    /// `container_set_slot` — single slot update; `raw_item` is the raw
    /// `Slot` wire bytes.
    ContainerSetSlot {
        window_id: u8,
        state_id: i32,
        slot: i16,
        raw_item: Vec<u8>,
    },
    /// `container_set_data` — container property update (progress, fuel, ...).
    ContainerSetData {
        window_id: u8,
        property: i16,
        value: i16,
    },
    /// `container_close` — server-initiated container close.
    ContainerClose {
        window_id: u8,
    },
    // -- HUD / player / chat ------------------------------------------------
    /// `set_experience` — experience bar fill, level, and total.
    SetExperience {
        bar: f32,
        level: i32,
        total: i32,
    },
    /// `update_mob_effect` — mob-effect add/refresh.
    UpdateMobEffect {
        eid: i32,
        effect_id: i32,
        amplifier: i32,
        duration: i32,
        flags: u8,
    },
    /// `remove_mob_effect` — mob-effect removal.
    RemoveMobEffect {
        eid: i32,
        effect_id: i32,
    },
    /// `set_action_bar_text` — action-bar text as raw anonymous-NBT bytes.
    SetActionBarText {
        nbt_bytes: Vec<u8>,
    },
    /// `set_title_text` — title text as raw anonymous-NBT bytes.
    SetTitleText {
        nbt_bytes: Vec<u8>,
    },
    /// `set_subtitle_text` — subtitle text as raw anonymous-NBT bytes.
    SetSubtitleText {
        nbt_bytes: Vec<u8>,
    },
    /// `boss_event` — boss-bar action; `raw_payload` holds the
    /// action-dependent fields (title/health/color/dividers/flags) raw.
    BossEvent {
        uuid: [u8; 16],
        action: i32,
        raw_payload: Vec<u8>,
    },
    /// `player_info_remove` — player-info entries removed by UUID.
    PlayerInfoRemove {
        uuids: Vec<[u8; 16]>,
    },
    /// `player_info_update` — tab-list entry mutations; `actions` is the
    /// wire bitmask (0x01 add, 0x02 init-chat, 0x04 gamemode, 0x08 listed,
    /// 0x10 latency, 0x20 display-name) shared by every entry.
    PlayerInfo {
        actions: u8,
        entries: Vec<PlayerInfoUpdateEntry>,
    },
    /// `set_objective` — scoreboard objective create/remove/update; the
    /// display fields are `Some` only for create/update (`mode` 0 or 2).
    SetObjective {
        objective: String,
        mode: i8,
        display_name_nbt: Option<Vec<u8>>,
        render_type: Option<i32>,
        number_format_kind: Option<i32>,
        number_format_nbt: Option<Vec<u8>>,
    },
    /// `set_score` — one score line under an objective.
    SetScore {
        owner: String,
        objective: String,
        value: i32,
        display_nbt: Option<Vec<u8>>,
        number_format_kind: Option<i32>,
    },
    /// `set_display_objective` — pins an objective to a sidebar slot
    /// (0 = sidebar, 3..=18 = per-team colors, 1 = below-name, 2 = list).
    SetDisplayObjective {
        slot: i32,
        objective: String,
    },
    /// `reset_score` — clears one owner's lines, optionally scoped to a
    /// single objective.
    ResetScore {
        owner: String,
        objective: Option<String>,
    },
    /// `set_titles_animation` — title timing in ticks (vanilla
    /// `ClientboundSetTitlesAnimationPacket`).
    SetTitle {
        fade_in: i32,
        stay: i32,
        fade_out: i32,
    },
    /// `transfer` — server instructs the client to reconnect to another
    /// `host`/`port` pair (1.20.5+ cross-server handoff).
    Transfer {
        host: String,
        port: i32,
    },
    // -- Play coverage expansion (v1211 lane) --------------------------------
    /// `pong_response` — echoes the client's play `ping_request` i64 payload.
    PongResponse {
        id: i64,
    },
    /// `initialize_border` — full world-border state pushed on join/respawn.
    InitializeBorder {
        x: f64,
        z: f64,
        old_diameter: f64,
        new_diameter: f64,
        /// Lerp time in real-time milliseconds (`VarLong`; 0 when static).
        lerp_ms: i64,
        portal_boundary: i32,
        warning_blocks: i32,
        warning_time: i32,
    },
    /// `set_border_center` — world-border centre move.
    SetBorderCenter {
        x: f64,
        z: f64,
    },
    /// `set_border_size` — instant world-border diameter.
    SetBorderSize {
        diameter: f64,
    },
    /// `set_border_lerp_size` — animated diameter change (VarLong ms).
    SetBorderLerpSize {
        old_diameter: f64,
        new_diameter: f64,
        lerp_ms: i64,
    },
    SetBorderWarningDelay {
        warning_time: i32,
    },
    SetBorderWarningDistance {
        warning_blocks: i32,
    },
    Animate {
        eid: i32,
        animation: u8,
    },
    BlockEvent {
        pos: [i32; 3],
        action: u8,
        parameter: u8,
        block_type: i32,
    },
    SetDefaultSpawnPosition {
        pos: [i32; 3],
        angle: f32,
    },
    SetChunkCacheRadius(i32),
    SetSimulationDistance(i32),
    TickingState {
        tick_rate: f32,
        frozen: bool,
    },
    TickingStep {
        steps: i32,
    },
    MoveVehicle {
        x: f64,
        y: f64,
        z: f64,
        yaw: f32,
        pitch: f32,
    },
    SetPassengers {
        vehicle: i32,
        passengers: Vec<i32>,
    },
    SetEntityLink {
        source: i32,
        destination: i32,
    },
    TakeItemEntity {
        item_entity: i32,
        player: i32,
        amount: i32,
    },
    UpdateAttributes {
        eid: i32,
        attributes: Vec<WireAttribute>,
    },
    SetCamera {
        eid: i32,
    },
    OpenBook {
        hand: u8,
    },
    OpenSignEditor {
        pos: [i32; 3],
        front_side: bool,
    },
    TabList {
        header_nbt: Vec<u8>,
        footer_nbt: Vec<u8>,
    },
    CommandSuggestions {
        transaction_id: i32,
        start: i32,
        length: i32,
        matches: Vec<WireSuggestion>,
    },
    PlayerChat {
        sender: [u8; 16],
        index: i32,
        signature: Option<[u8; 256]>,
        text: String,
        nbt_bytes: Vec<u8>,
    },
    DisguisedChat {
        text: String,
        nbt_bytes: Vec<u8>,
    },
    ChatCompletions {
        action: i32,
        entries: Vec<String>,
    },
    Ping(i32),
    CookieRequest(String),
    PlaceGhostRecipe {
        window_id: u8,
        recipe: String,
    },
    TagQuery {
        transaction_id: i32,
        nbt_bytes: Vec<u8>,
    },
    SetProjectilePower {
        eid: i32,
        acceleration: f64,
    },
    CustomReportDetails(Vec<(String, String)>),
    ServerLinks(Vec<WireServerLink>),
    BlockChangedAck(i32),
    ChangeDifficulty {
        difficulty: u8,
        locked: bool,
    },
    ClearTitles,
    Cooldown {
        item: i32,
        ticks: i32,
    },
    PlayerAbilities {
        flags: u8,
        flying_speed: f32,
        walking_speed: f32,
    },
    PlayerCombatEnd {
        duration: i32,
    },
    PlayerCombatEnter,
    PlayerCombatKill {
        player_id: i32,
        message_nbt: Vec<u8>,
    },
    ResourcePackPop {
        uuid: Option<[u8; 16]>,
    },
    ResourcePackPush {
        uuid: [u8; 16],
        url: String,
        hash: String,
        forced: bool,
        prompt_nbt: Option<Vec<u8>>,
    },
    SetCarriedItem(i16),
    StoreCookie {
        key: String,
        payload: Vec<u8>,
    },
    ResetChat,
    DeleteChat {
        message_index: Option<i32>,
        signature: Option<[u8; 256]>,
    },
    /// `set_player_team` — scoreboard-team create/remove/update/membership.
    SetPlayerTeam {
        name: String,
        /// 0 create, 1 remove, 2 update info, 3 add entities, 4 remove
        /// entities; `info` is `Some` only for modes 0 and 2.
        mode: u8,
        info: Option<Box<PlayerTeamInfo>>,
        entities: Vec<String>,
    },
    /// `merchant_offers` — villager trade list for the open merchant window.
    MerchantOffers {
        window_id: i32,
        offers: Vec<MerchantOfferEntry>,
        villager_level: i32,
        villager_xp: i32,
        show_progress: bool,
        can_restock: bool,
    },
    /// `horse_screen_open` — horse inventory screen request.
    HorseScreenOpen {
        window_id: u8,
        slots: i32,
        entity_id: i32,
    },
    /// `map_item_data` — map-item patch; `colors` is the `columns * rows`
    /// pixel block when `columns > 0` (empty otherwise).
    MapItemData {
        map_id: i32,
        scale: i8,
        locked: bool,
        icons: Option<Vec<MapItemIcon>>,
        columns: u8,
        rows: u8,
        x: u8,
        y: u8,
        colors: Vec<u8>,
    },
    /// `player_look_at` — rotate the client player toward a point or entity.
    PlayerLookAt {
        /// 0 = feet, 1 = eyes.
        anchor: i32,
        target: [f64; 3],
        /// `(entity_id, entity_anchor)` when `is_entity` was set.
        entity: Option<(i32, i32)>,
    },
    /// `update_advancements` — full advancement tree + progress sync.
    UpdateAdvancements {
        reset: bool,
        advancements: Vec<WireAdvancement>,
        removed: Vec<String>,
        progress: Vec<WireAdvancementProgress>,
    },
    /// `select_advancements_tab` — switch the advancements screen tab.
    SelectAdvancementsTab {
        tab: Option<String>,
    },
    /// `award_stats` — statistic counter updates (stat-request reply).
    AwardStats {
        entries: Vec<AwardStatEntry>,
    },
    /// `server_data` — MOTD component plus optional PNG favicon bytes.
    ServerData {
        motd_nbt: Vec<u8>,
        icon: Option<Vec<u8>>,
    },
    /// `chunks_biomes` — per-chunk-column biome payloads (opaque `data`
    /// kept raw; the biome paletted-container lives inside it).
    ChunksBiomes {
        chunks: Vec<ChunkBiomeData>,
    },
    /// `add_experience_orb` (767 play `0x02`, `ClientboundAddExperienceOrbPacket`).
    AddExperienceOrb {
        eid: i32,
        x: f64,
        y: f64,
        z: f64,
        amount: i16,
    },
    /// `bundle_delimiter` (767 play `0x00`, `ClientboundBundleDelimiterPacket`).
    /// Marks the start or end of an atomic server packet bundle.
    BundleDelimiter,
    /// `start_configuration` (767 play `0x69`, `ClientboundStartConfigurationPacket`).
    /// Signals a server-initiated Play -> Configuration phase transition.
    StartConfiguration,
    /// `update_tags` (767 play `0x78`, `ClientboundUpdateTagsPacket`).
    UpdateTags {
        registries: Vec<WireTagRegistry>,
    },
    /// `recipe` (767 play `0x41`, `ClientboundRecipePacket`) — the recipe
    /// book's `init`/`add`/`remove` state transition. Boxed because the
    /// `init` body carries every unlocked recipe id of the session.
    RecipeBookUpdate(Box<WireRecipeBookUpdate>),
    Disconnect(String),
    Other(i32),
}

#[derive(Clone, Debug)]
pub struct WireAttribute {
    pub attribute: i32,
    pub base: f64,
    pub modifiers: Vec<WireAttributeModifier>,
}

/// One `AttributeModifier` of an `update_attributes` (`0x75` /
/// `ClientboundUpdateAttributesPacket`) snapshot.
///
/// Protocol 767's `AttributeModifier.STREAM_CODEC` (`buu.<clinit>` in the
/// pinned 1.21.1 jar) is the tuple `(akr.b, yv.j, buu$a.e)`:
/// `ResourceLocation` id (`ByteBufCodecs.STRING_UTF8` mapped through
/// `ResourceLocation`'s validator), `Double` amount, `VarInt` operation. The
/// 16-byte UUID this decoder used to read was the 1.20.4 form and made every
/// modifier-carrying row fail closed — the shape a vanilla server always
/// sends.
#[derive(Clone, Debug)]
pub struct WireAttributeModifier {
    /// The modifier's `ResourceLocation` id in canonical `namespace:path`
    /// spelling, e.g. `minecraft:enchantment.swift_sneak`.
    pub id: String,
    pub amount: f64,
    pub operation: i32,
}

#[derive(Clone, Debug)]
pub struct WireSuggestion {
    pub text: String,
    pub tooltip_nbt: Option<Vec<u8>>,
}

#[derive(Clone, Debug)]
pub struct WireServerLink {
    pub label: Option<i32>,
    pub custom_label_nbt: Option<Vec<u8>>,
    pub url: String,
}

#[derive(Clone, Debug)]
pub struct ChatLogEntry {
    pub index: Option<i32>,
    pub signature: Option<[u8; 256]>,
    pub text: String,
}

/// Parameter block of `set_player_team` modes 0 (create) and 2 (update).
#[derive(Clone, Debug)]
pub struct PlayerTeamInfo {
    /// Display-name text component as raw anonymous-NBT bytes.
    pub display_name_nbt: Vec<u8>,
    /// Friendly-fire (0x01) / see-invisible-teammates (0x02) bitmask.
    pub friendly_flags: u8,
    /// `always`/`never`/`hide_for_other_teams`/`hide_for_own_team`.
    pub nametag_visibility: String,
    /// `always`/`never`/`push_other_teams`/`push_own_team`.
    pub collision_rule: String,
    /// Team colour/formatting id (-1 = none).
    pub color: i32,
    /// Prefix/suffix text components as raw anonymous-NBT bytes.
    pub prefix_nbt: Vec<u8>,
    pub suffix_nbt: Vec<u8>,
}

/// One merchant `ItemCost` (item id, count, added-component wire blob).
#[derive(Clone, Debug)]
pub struct MerchantItemCost {
    pub item: i64,
    pub count: i32,
    /// Raw bytes of the `addedComponentCount` varint plus every
    /// `SlotComponent` entry — kept verbatim for component-aware consumers.
    pub components_wire: Vec<u8>,
}

/// One `merchant_offers` trade entry.
#[derive(Clone, Debug)]
pub struct MerchantOfferEntry {
    pub cost_a: MerchantItemCost,
    /// Result stack as raw `Slot` wire bytes.
    pub result_slot_wire: Vec<u8>,
    pub cost_b: Option<MerchantItemCost>,
    pub disabled: bool,
    pub uses: i32,
    pub max_uses: i32,
    pub xp: i32,
    /// Special price adjustment (reputation discounts go negative).
    pub special_price: i32,
    pub price_multiplier: f32,
    pub demand: i32,
}

/// One `map_item_data` icon.
#[derive(Clone, Debug)]
pub struct MapItemIcon {
    pub kind: i32,
    pub x: i8,
    pub z: i8,
    pub direction: u8,
    /// Display-name text component as raw anonymous-NBT bytes.
    pub name_nbt: Option<Vec<u8>>,
}

/// Display block of one `update_advancements` entry.
#[derive(Clone, Debug)]
pub struct WireAdvancementDisplay {
    pub title_nbt: Vec<u8>,
    pub description_nbt: Vec<u8>,
    /// Icon `Slot` as raw wire bytes.
    pub icon_slot_wire: Vec<u8>,
    /// 0 = task, 1 = challenge, 2 = goal.
    pub frame_type: i32,
    /// 0x01 background texture, 0x02 show toast, 0x04 hidden.
    pub flags: i32,
    pub background: Option<String>,
    pub x: f32,
    pub y: f32,
}

/// One `update_advancements` tree entry.
#[derive(Clone, Debug)]
pub struct WireAdvancement {
    pub key: String,
    pub parent_id: Option<String>,
    pub display: Option<WireAdvancementDisplay>,
    /// OR-of-ANDs criterion lists.
    pub requirements: Vec<Vec<String>>,
    pub sends_telemetry: bool,
}

/// One `update_advancements` progress entry.
#[derive(Clone, Debug)]
pub struct WireAdvancementProgress {
    pub key: String,
    /// `(criterion_id, achieved_millis)` — `None` when not yet achieved.
    pub criteria: Vec<(String, Option<i64>)>,
}

/// One `award_stats` counter update.
#[derive(Clone, Debug)]
pub struct AwardStatEntry {
    pub category: i32,
    pub statistic: i32,
    pub value: i32,
}

/// One `chunks_biomes` column payload.
#[derive(Clone, Debug)]
pub struct ChunkBiomeData {
    pub cx: i32,
    pub cz: i32,
    /// Raw biome paletted-container bytes for the column.
    pub data: Vec<u8>,
}

/// One `player_info_update` entry: the UUID plus each field carried by the
/// packet's action bitmask. Signature/verification blobs stay bounded-raw.
#[derive(Clone, Debug)]
pub struct PlayerInfoUpdateEntry {
    pub uuid: [u8; 16],
    /// `add_player` (0x01): profile name plus up to 16 (name, value,
    /// signature) property triples.
    pub name: Option<String>,
    pub properties: Vec<(String, String, Option<String>)>,
    /// `initialize_chat` (0x02): raw chat-session blob, retained bounded
    /// for future signature verification.
    pub chat_session: Option<Vec<u8>>,
    /// `update_game_mode` (0x04).
    pub game_mode: Option<i32>,
    /// `update_listed` (0x08).
    pub listed: Option<bool>,
    /// `update_latency` (0x10), milliseconds.
    pub latency: Option<i32>,
    /// `update_display_name` (0x20): raw anonymous-NBT display name.
    pub display_name_nbt: Option<Vec<u8>>,
}

/// One `set_equipment` entry: the 7-bit equipment slot and the raw `Slot`
/// wire bytes for the item in that slot.
#[derive(Clone, Debug)]
pub struct EquipmentEntry {
    pub slot: u8,
    pub item_wire: Vec<u8>,
}

/// Typed payload carried after the particle id in Protocol 767
/// `level_particles`. Unknown particle ids retain their bytes so a newer
/// registry entry cannot desynchronize the packet stream.
#[derive(Clone, Debug, PartialEq)]
pub enum DecodedParticleOptions {
    Empty,
    BlockState(i32),
    Dust {
        red: f32,
        green: f32,
        blue: f32,
        scale: f32,
    },
    DustColorTransition {
        from: [f32; 3],
        scale: f32,
        to: [f32; 3],
    },
    SculkCharge {
        roll: f32,
    },
    Item {
        slot_wire: Vec<u8>,
    },
    Vibration {
        source: VibrationSource,
        arrival_ticks: i32,
    },
    Shriek {
        delay: i32,
    },
    EntityEffect {
        argb: i32,
    },
    Unknown(Vec<u8>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum VibrationSource {
    Block([i32; 3]),
    Entity { entity_id: i32, eye_height: f32 },
}

#[derive(Clone, Debug, PartialEq)]
pub enum DecodedBossBarAction {
    Add {
        name_nbt: Vec<u8>,
        progress: f32,
        color: i32,
        divisions: i32,
        flags: u8,
    },
    Remove,
    UpdateProgress(f32),
    UpdateName(Vec<u8>),
    UpdateStyle {
        color: i32,
        divisions: i32,
    },
    UpdateFlags(u8),
}

/// Decode one action-dependent `boss_event` payload on the 767 wire.
pub fn decode_boss_bar_action(action: i32, raw: &[u8]) -> Result<DecodedBossBarAction, String> {
    let mut r = WireReader::new(raw);
    let decoded = match action {
        0 => DecodedBossBarAction::Add {
            name_nbt: read_nbt_raw(&mut r)?.to_vec(),
            progress: r.read_f32()?,
            color: r.read_varint()?,
            divisions: r.read_varint()?,
            flags: r.read_u8()?,
        },
        1 => DecodedBossBarAction::Remove,
        2 => DecodedBossBarAction::UpdateProgress(r.read_f32()?),
        3 => DecodedBossBarAction::UpdateName(read_nbt_raw(&mut r)?.to_vec()),
        4 => DecodedBossBarAction::UpdateStyle {
            color: r.read_varint()?,
            divisions: r.read_varint()?,
        },
        5 => DecodedBossBarAction::UpdateFlags(r.read_u8()?),
        _ => return Err(format!("unknown boss bar action {action}")),
    };
    if r.remaining() != 0 {
        return Err("trailing bytes in boss bar action".to_string());
    }
    Ok(decoded)
}

/// First particle registry id past the vanilla 1.21.1 table (`0..=108`).
///
/// A Mod that adds a particle type gets an id at or above this bound, so the
/// client learns that type's payload width only from a registered
/// [`CustomParticleWireCodec`].
pub const FIRST_CUSTOM_PARTICLE_ID: i32 = 109;
/// Most custom particle wire codecs one process may register. The registry is
/// a bounded map so a mod-loader bug cannot grow it without limit.
pub const MAX_CUSTOM_PARTICLE_CODECS: usize = 1024;
/// Largest payload a [`CustomParticleWireCodec::FixedBytes`] may declare.
pub const MAX_CUSTOM_PARTICLE_FIXED_BYTES: usize = 4096;
/// Largest suffix one `level_particles` frame may carry for a Mod particle
/// whose codec is not registered. The packet's options sit at the frame tail,
/// so the bytes are recoverable there — but only under this bound.
pub const MAX_LEVEL_PARTICLE_TAIL_BYTES: usize = 4096;

/// Wire payload shape of one Mod-registered particle type.
///
/// Vanilla particle options are decoded from fixed layouts; a Mod particle's
/// payload width is whatever the server's registry says it is. Registering the
/// shape here lets every stream that embeds a particle (entity metadata,
/// `level_particles`) consume exactly the declared bytes instead of guessing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CustomParticleWireCodec {
    /// No options payload at all.
    Empty,
    /// Exactly `n` opaque bytes (capped at [`MAX_CUSTOM_PARTICLE_FIXED_BYTES`]).
    FixedBytes(usize),
    /// One protocol varint.
    VarInt,
    /// One block-state registry id as a protocol varint.
    BlockState,
    /// One ARGB colour as a big-endian `i32`.
    ColorArgba,
    /// One `Slot` item stack, in the same wire form `Item` particles use.
    ItemStack,
}

impl CustomParticleWireCodec {
    /// Whether this codec stays inside its bounds, so a registration can be
    /// refused instead of accepting a payload width nobody can satisfy.
    #[must_use]
    fn supported(self) -> bool {
        match self {
            Self::FixedBytes(bytes) => bytes <= MAX_CUSTOM_PARTICLE_FIXED_BYTES,
            Self::Empty | Self::VarInt | Self::BlockState | Self::ColorArgba | Self::ItemStack => {
                true
            }
        }
    }
}

/// Registered Mod particle codecs, keyed by registry id.
///
/// [`CUSTOM_PARTICLE_GATE`] is the zero-idle-cost guard in front of this map:
/// `custom_particle_codec` answers `None` from one relaxed atomic load while no
/// codec is registered, so an unmodded client pays no lock on the particle
/// path. Registration publishes into the map before arming the gate, and the
/// mutex acquisition on the lookup side provides the required ordering.
static CUSTOM_PARTICLE_CODECS: Mutex<BTreeMap<i32, CustomParticleWireCodec>> =
    Mutex::new(BTreeMap::new());
static CUSTOM_PARTICLE_GATE: megu_core::ext_gate::ExtGate = megu_core::ext_gate::ExtGate::new();

/// Lock the codec registry, recovering the map from a poisoned mutex: the map
/// itself is always a valid `BTreeMap`, so a panic elsewhere cannot corrupt it
/// and poison must not disable particle decoding for the rest of the process.
fn custom_particle_codecs() -> std::sync::MutexGuard<'static, BTreeMap<i32, CustomParticleWireCodec>>
{
    CUSTOM_PARTICLE_CODECS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Register the wire codec for one Mod particle id.
///
/// Returns `false` without touching the registry when `particle_id` is below
/// [`FIRST_CUSTOM_PARTICLE_ID`] (a vanilla id keeps its fixed layout), when the
/// codec declares more than [`MAX_CUSTOM_PARTICLE_FIXED_BYTES`], or when a new
/// id would exceed [`MAX_CUSTOM_PARTICLE_CODECS`]. Re-registering an existing
/// id replaces its codec and always succeeds.
///
/// Callers must re-register on every mod reload; [`clear_custom_particle_codecs`]
/// drops the previous generation.
pub fn register_custom_particle_codec(particle_id: i32, codec: CustomParticleWireCodec) -> bool {
    if particle_id < FIRST_CUSTOM_PARTICLE_ID || !codec.supported() {
        return false;
    }
    {
        let mut codecs = custom_particle_codecs();
        if !codecs.contains_key(&particle_id) && codecs.len() >= MAX_CUSTOM_PARTICLE_CODECS {
            return false;
        }
        codecs.insert(particle_id, codec);
    }
    CUSTOM_PARTICLE_GATE.arm();
    true
}

/// Drop every registered custom particle codec and park the guard.
///
/// Particles from a previous mod generation then decode exactly like any other
/// unregistered Mod particle, and the registry walks back to its zero-idle
/// fast path.
pub fn clear_custom_particle_codecs() {
    custom_particle_codecs().clear();
    CUSTOM_PARTICLE_GATE.disarm();
}

/// The wire codec registered for `particle_id`, if any.
///
/// One relaxed atomic load when nothing is registered: the unmodded client's
/// particle path never takes the registry lock.
#[must_use]
pub fn custom_particle_codec(particle_id: i32) -> Option<CustomParticleWireCodec> {
    if !CUSTOM_PARTICLE_GATE.is_armed() {
        return None;
    }
    custom_particle_codecs().get(&particle_id).copied()
}

/// Consume exactly the payload one registered codec declares, keeping the raw
/// bytes so a caller that only forwards particles loses nothing. A truncated
/// payload is an error: guessing a shorter width is what desynchronizes the
/// surrounding stream.
fn decode_custom_particle_options(
    r: &mut WireReader<'_>,
    codec: CustomParticleWireCodec,
) -> Result<DecodedParticleOptions, String> {
    let start = r.rest();
    match codec {
        CustomParticleWireCodec::Empty => return Ok(DecodedParticleOptions::Empty),
        CustomParticleWireCodec::FixedBytes(bytes) => {
            r.take(bytes)?;
        }
        CustomParticleWireCodec::VarInt | CustomParticleWireCodec::BlockState => {
            r.read_varint()?;
        }
        CustomParticleWireCodec::ColorArgba => {
            r.read_i32()?;
        }
        CustomParticleWireCodec::ItemStack => {
            read_slot_wire(r)?;
        }
    }
    let consumed = start.len() - r.rest().len();
    Ok(DecodedParticleOptions::Unknown(start[..consumed].to_vec()))
}

/// Decode the Protocol 767 particle-specific suffix, where `payload` is exactly
/// this particle's bytes (a frame tail or a caller-supplied slice).
///
/// Vanilla ids `0..=108` keep their fixed 1.21.1 layouts. An id at or above
/// [`FIRST_CUSTOM_PARTICLE_ID`] is a Mod particle: a registered
/// [`CustomParticleWireCodec`] consumes its exact declared payload (truncation
/// and trailing bytes fail closed), while an unregistered id keeps its tail
/// bytes as [`DecodedParticleOptions::Unknown`] under
/// [`MAX_LEVEL_PARTICLE_TAIL_BYTES`] — valid here because the caller supplied
/// the whole suffix, so there is nothing after it to desynchronize.
///
/// Use [`read_particle_options`] for a particle embedded mid-frame (entity
/// metadata), where an unknown width cannot be recovered; that path fails
/// closed instead. Negative ids are malformed varints and always fail closed.
pub fn decode_particle_options(
    particle_id: i32,
    payload: &[u8],
) -> Result<DecodedParticleOptions, String> {
    if particle_id < 0 {
        return Err(format!("negative Protocol 767 particle {particle_id}"));
    }
    if particle_id >= FIRST_CUSTOM_PARTICLE_ID {
        if let Some(codec) = custom_particle_codec(particle_id) {
            let mut r = WireReader::new(payload);
            let decoded = decode_custom_particle_options(&mut r, codec)?;
            if r.remaining() != 0 {
                return Err(format!(
                    "trailing bytes in custom particle {particle_id} options"
                ));
            }
            return Ok(decoded);
        }
        if payload.len() > MAX_LEVEL_PARTICLE_TAIL_BYTES {
            return Err(format!(
                "unregistered modded particle {particle_id} payload is {} bytes, over the {} cap",
                payload.len(),
                MAX_LEVEL_PARTICLE_TAIL_BYTES
            ));
        }
        return Ok(if payload.is_empty() {
            DecodedParticleOptions::Empty
        } else {
            DecodedParticleOptions::Unknown(payload.to_vec())
        });
    }
    let mut r = WireReader::new(payload);
    let decoded = read_particle_options(&mut r, particle_id)?;
    if matches!(decoded, DecodedParticleOptions::Empty) && !payload.is_empty() {
        return Ok(DecodedParticleOptions::Unknown(payload.to_vec()));
    }
    if r.remaining() != 0 {
        return Err("trailing bytes in particle options".to_string());
    }
    Ok(decoded)
}

fn read_particle_options(
    r: &mut WireReader<'_>,
    particle_id: i32,
) -> Result<DecodedParticleOptions, String> {
    Ok(match particle_id {
        1 | 2 | 28 | 105 => DecodedParticleOptions::BlockState(r.read_varint()?),
        13 => DecodedParticleOptions::Dust {
            red: r.read_f32()?,
            green: r.read_f32()?,
            blue: r.read_f32()?,
            scale: r.read_f32()?,
        },
        14 => DecodedParticleOptions::DustColorTransition {
            from: [r.read_f32()?, r.read_f32()?, r.read_f32()?],
            to: [r.read_f32()?, r.read_f32()?, r.read_f32()?],
            scale: r.read_f32()?,
        },
        20 => DecodedParticleOptions::EntityEffect {
            argb: r.read_i32()?,
        },
        35 => DecodedParticleOptions::SculkCharge {
            roll: r.read_f32()?,
        },
        44 => DecodedParticleOptions::Item {
            slot_wire: read_slot_wire(r)?,
        },
        45 => {
            let source = match r.read_varint()? {
                0 => VibrationSource::Block(r.read_position()?),
                1 => VibrationSource::Entity {
                    entity_id: r.read_varint()?,
                    eye_height: r.read_f32()?,
                },
                kind => return Err(format!("invalid vibration position source {kind}")),
            };
            DecodedParticleOptions::Vibration {
                source,
                arrival_ticks: r.read_varint()?,
            }
        }
        99 => DecodedParticleOptions::Shriek {
            delay: r.read_varint()?,
        },
        // A Mod (or a newer vanilla) may register particle ids past the
        // vanilla 1.21.1 table. This reader is called mid-frame — entity
        // metadata continues after the particle — so consuming zero bytes
        // would silently misread every later entry. Only a registered codec
        // supplies a width; otherwise the particle fails closed.
        FIRST_CUSTOM_PARTICLE_ID.. => match custom_particle_codec(particle_id) {
            Some(codec) => decode_custom_particle_options(r, codec)?,
            None => {
                return Err(format!(
                    "unregistered modded particle {particle_id}: unknown payload length"
                ))
            }
        },
        // Vanilla ids 0..=108 not listed above carry no options payload.
        0..FIRST_CUSTOM_PARTICLE_ID => DecodedParticleOptions::Empty,
        _ => return Err(format!("negative Protocol 767 particle {particle_id}")),
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct DecodedParticle {
    pub id: i32,
    pub options: DecodedParticleOptions,
}

fn read_particle(r: &mut WireReader<'_>) -> Result<DecodedParticle, String> {
    let id = r.read_varint()?;
    let options = read_particle_options(r, id)?;
    Ok(DecodedParticle { id, options })
}

/// Read one `ByteBufCodecs.holder` registry reference — the form used by the
/// `wolf_variant` (23) and `painting_variant` (26) serializers.
///
/// `ByteBufCodecs.holder(ResourceKey, StreamCodec)` writes `VarInt(id + 1)` for
/// a registry reference and `VarInt(0)` followed by the inline value for a
/// direct holder. This decoder models references only, so a direct payload has
/// no width it can trust: consuming the zero alone would leave the inline value
/// in the stream and shift every later entry of the same packet. It therefore
/// fails closed, and a reference decodes to the zero-based registry id that
/// registry-derived facts are indexed by.
fn read_holder_reference(r: &mut WireReader<'_>, field: &str) -> Result<i32, String> {
    let encoded = r.read_varint()?;
    if encoded <= 0 {
        return Err(format!(
            "{field} carries the inline direct-holder payload (wire {encoded}), whose width this \
             decoder does not model"
        ));
    }
    Ok(encoded - 1)
}

/// Protocol 767 entity metadata value. The metadata index is retained
/// separately so entity-specific fields (sheep color, creeper charge, etc.)
/// can be interpreted using that entity's metadata layout.
#[derive(Clone, Debug, PartialEq)]
pub enum DecodedEntityMetadataValue {
    Byte(i8),
    VarInt(i32),
    Float(f32),
    String(String),
    Component(Vec<u8>),
    OptionalComponent(Option<Vec<u8>>),
    ItemStack(Vec<u8>),
    Bool(bool),
    Rotations([f32; 3]),
    Position([i32; 3]),
    OptionalPosition(Option<[i32; 3]>),
    Direction(i32),
    OptionalUuid(Option<[u8; 16]>),
    BlockState(i32),
    OptionalBlockState(Option<i32>),
    Nbt(Vec<u8>),
    Particle(DecodedParticle),
    Particles(Vec<DecodedParticle>),
    VillagerData {
        kind: i32,
        profession: i32,
        level: i32,
    },
    OptionalVarInt(Option<i32>),
    Pose(i32),
    /// `cat_variant` (serializer 22). `CatVariant.STREAM_CODEC` is
    /// `ByteBufCodecs.holderRegistry`, which writes the bare zero-based
    /// registry id — no offset, unlike [`Self::WolfVariant`].
    CatVariant(i32),
    /// `wolf_variant` (serializer 23): the zero-based `minecraft:wolf_variant`
    /// registry id. `WolfVariant.STREAM_CODEC` is `ByteBufCodecs.holder`, whose
    /// reference form is `VarInt(id + 1)`; zero is reserved for an inline
    /// direct payload, which [`read_holder_reference`] rejects. Consumers index
    /// registry facts with this id as-is — the wire offset is not part of the
    /// decoded value.
    WolfVariant(i32),
    /// `frog_variant` (serializer 24) — `ByteBufCodecs.holderRegistry`, a bare
    /// zero-based registry id like [`Self::CatVariant`].
    FrogVariant(i32),
    /// `optional_global_pos` (serializer 25): presence flag, dimension
    /// identifier, packed position.
    OptionalGlobalPosition(Option<(String, [i32; 3])>),
    /// `painting_variant` (serializer 26) — `ByteBufCodecs.holder`, the same
    /// `VarInt(id + 1)` reference form as [`Self::WolfVariant`], decoded to the
    /// zero-based `minecraft:painting_variant` registry id.
    PaintingVariant(i32),
    SnifferState(i32),
    ArmadilloState(i32),
    Vector3([f32; 3]),
    Quaternion([f32; 4]),
    Raw(Vec<u8>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct DecodedEntityMetadataEntry {
    pub index: u8,
    pub value: DecodedEntityMetadataValue,
}

/// Typed projection of Protocol 767's `level_event` packet effect ids.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VisualLevelEvent {
    BlockDestroy { block_state: i32 },
    SplashPotion { rgb: i32, instant: bool },
    Bonemeal { count: i32 },
    DragonDeath,
    WitherSpawn,
    EndPortalOpen,
    PortalTravel,
    Other { event: i32, data: i32 },
}

/// Map the Protocol 767 `level_event` id and its data payload to a renderer-facing value.
pub fn visual_level_event(event: i32, data: i32) -> VisualLevelEvent {
    match event {
        2001 => VisualLevelEvent::BlockDestroy { block_state: data },
        2002 => VisualLevelEvent::SplashPotion {
            rgb: data,
            instant: false,
        },
        2007 => VisualLevelEvent::SplashPotion {
            rgb: data,
            instant: true,
        },
        1505 => VisualLevelEvent::Bonemeal { count: data },
        1028 => VisualLevelEvent::DragonDeath,
        1023 => VisualLevelEvent::WitherSpawn,
        1038 => VisualLevelEvent::EndPortalOpen,
        1032 => VisualLevelEvent::PortalTravel,
        _ => VisualLevelEvent::Other { event, data },
    }
}

/// Decode the index/type/value sequence held in `set_entity_data`.
pub fn decode_entity_metadata(raw: &[u8]) -> Result<Vec<DecodedEntityMetadataEntry>, String> {
    let mut r = WireReader::new(raw);
    let mut entries = Vec::new();
    while let Some((index, _, value)) = read_entity_metadata_entry(&mut r)? {
        if entries.len() >= 256 {
            return Err("entity metadata entry count exceeds bound".to_string());
        }
        entries.push(DecodedEntityMetadataEntry { index, value });
    }
    if r.remaining() != 0 {
        return Err("trailing bytes after entity metadata terminator".to_string());
    }
    Ok(entries)
}

fn read_entity_metadata_entry(
    r: &mut WireReader<'_>,
) -> Result<Option<(u8, i32, DecodedEntityMetadataValue)>, String> {
    use DecodedEntityMetadataValue as Value;

    let index = r.read_u8()?;
    if index == 0xff {
        return Ok(None);
    }
    let kind = r.read_varint()?;
    // Registration order in vanilla 1.21.1 EntityDataSerializers.
    let value = match kind {
        0 => Value::Byte(r.read_i8()?),
        1 => Value::VarInt(r.read_varint()?),
        2 => Value::Raw(r.read_varlong()?.to_be_bytes().to_vec()),
        3 => Value::Float(r.read_f32()?),
        4 => Value::String(r.read_string(32767 * 3)?),
        5 => Value::Component(read_nbt_raw(r)?.to_vec()),
        6 => Value::OptionalComponent(if r.read_bool()? {
            Some(read_nbt_raw(r)?.to_vec())
        } else {
            None
        }),
        7 => Value::ItemStack(read_slot_wire(r)?),
        8 => Value::Bool(r.read_bool()?),
        9 => Value::Rotations([r.read_f32()?, r.read_f32()?, r.read_f32()?]),
        10 => Value::Position(r.read_position()?),
        11 => Value::OptionalPosition(if r.read_bool()? {
            Some(r.read_position()?)
        } else {
            None
        }),
        12 => Value::Direction(r.read_varint()?),
        13 => Value::OptionalUuid(if r.read_bool()? {
            Some(r.read_uuid()?)
        } else {
            None
        }),
        14 => Value::BlockState(r.read_varint()?),
        15 => {
            let id = r.read_varint()?;
            Value::OptionalBlockState((id != 0).then_some(id))
        }
        16 => Value::Nbt(read_nbt_raw(r)?.to_vec()),
        17 => Value::Particle(read_particle(r)?),
        18 => {
            let count = usize::try_from(r.read_varint()?)
                .map_err(|_| "negative entity metadata particle count")?;
            if count > r.remaining() {
                return Err("entity metadata particle count exceeds remaining bytes".to_string());
            }
            Value::Particles(
                (0..count)
                    .map(|_| read_particle(r))
                    .collect::<Result<_, _>>()?,
            )
        }
        19 => Value::VillagerData {
            kind: r.read_varint()?,
            profession: r.read_varint()?,
            level: r.read_varint()?,
        },
        20 => {
            let encoded = r.read_varint()?;
            Value::OptionalVarInt((encoded != 0).then_some(encoded.wrapping_sub(1)))
        }
        21 => Value::Pose(r.read_varint()?),
        22 => Value::CatVariant(r.read_varint()?),
        23 => Value::WolfVariant(read_holder_reference(r, "wolf variant")?),
        24 => Value::FrogVariant(r.read_varint()?),
        25 => Value::OptionalGlobalPosition(if r.read_bool()? {
            Some((r.read_string(32767 * 3)?, r.read_position()?))
        } else {
            None
        }),
        26 => Value::PaintingVariant(read_holder_reference(r, "painting variant")?),
        27 => Value::SnifferState(r.read_varint()?),
        28 => Value::ArmadilloState(r.read_varint()?),
        29 => Value::Vector3([r.read_f32()?, r.read_f32()?, r.read_f32()?]),
        30 => Value::Quaternion([r.read_f32()?, r.read_f32()?, r.read_f32()?, r.read_f32()?]),
        _ => return Err(format!("unsupported entity metadata type {kind}")),
    };
    Ok(Some((index, kind, value)))
}

/// Opt-in play receiver result with decoded clientbound custom payloads.
// `Play` is the hot variant; boxing it would put an allocation on every frame.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug)]
pub enum ClientPlayEvent {
    Play(PlayEvent),
    CustomChannel(ClientCustomChannelEvent),
}

// ---------------------------------------------------------------------------
// Extended Protocol 767 play decoding (entities, world, containers, HUD/chat)
// ---------------------------------------------------------------------------
//
// Packet layouts follow the canonical 1.21.1 (protocol 767) schemas resolved
// through `megu_proto`'s packet table — names, never hardcoded ids. Every
// reader is bounded: counts are capped by remaining input or explicit limits,
// NBT goes through the depth/array-bounded `WireReader::read_nbt`, and `Slot`
// payloads are skipped by a fail-closed walker that mirrors the server-side
// `slot_read_*` family in `src/menus_and_items.rs`.

/// `explode` block-destruction records are byte offsets; vanilla blasts
/// stay under a few hundred but the wire count is unbounded, so the
/// decoder caps it like the other collection fields (a malicious count
/// can never drive an allocation or a per-block apply storm).
pub const MAX_EXPLOSION_RECORDS: usize = 1 << 16;

/// Decode the `explosion_sound` `Holder<SoundEvent>` trailer of an
/// `explode` body: `0` = inline name (followed by the optional
/// fixed-range pair), `>0` = `sound_event` registry id minus one. The
/// field sits after two `ParticleOptions` whose payload-carrying kinds
/// vanilla never emits here, so a misaligned or truncated holder
/// degrades to `None` rather than failing the packet.
fn decode_explosion_sound(r: &mut WireReader<'_>) -> (Option<String>, Option<u32>) {
    let Ok(holder) = r.read_varint() else {
        return (None, None);
    };
    if holder == 0 {
        let name = r.read_string(256).ok();
        if name.is_some() && matches!(r.read_bool(), Ok(true)) {
            let _ = r.read_f32();
        }
        (name, None)
    } else {
        (None, u32::try_from(holder - 1).ok())
    }
}

/// Wire angle byte -> degrees (`byte * 360 / 256`, signed).
fn wire_angle(byte: i8) -> f32 {
    f32::from(byte) * (360.0 / 256.0)
}

/// Velocity fixed-point i16 -> blocks/tick (`raw / 8000`).
fn wire_velocity(raw: i16) -> f64 {
    f64::from(raw) / 8000.0
}

/// Relative-move fixed-point i16 -> blocks (`raw / 4096`).
fn wire_delta(raw: i16) -> f64 {
    f64::from(raw) / 4096.0
}

/// Read a count-prefixed UUID array bounded by the remaining input (each
/// entry is exactly 16 bytes).
fn read_uuid_list(r: &mut WireReader<'_>) -> Result<Vec<[u8; 16]>, String> {
    let count = usize::try_from(r.read_varint()?).map_err(|_| "negative uuid count".to_string())?;
    if count > r.remaining() / 16 {
        return Err(format!(
            "uuid count {count} exceeds {} remaining bytes",
            r.remaining()
        ));
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(r.read_uuid()?);
    }
    Ok(out)
}

// --- Bounded `Slot` framing -------------------------------------------------
//
// A `Slot` is `VarInt count`; when non-zero: `VarInt itemId`,
// `VarInt addedComponentCount`, `VarInt removedComponentCount`, then
// `addedComponentCount` (component-type VarInt + payload) pairs and
// `removedComponentCount` bare component-type VarInts.
//
// The component *payloads* carry no length prefix, so their boundary can only
// be recovered by walking the shape vanilla's `DataComponentType` stream codec
// defines. That shape has exactly one owner in this tree —
// `megu_proto::item_components`, reached through
// `megu_proto::codec::skip_component_payload` — and this file must not keep a
// second table of it: a wrong field width here does not "fail to read a field",
// it hands the next component's bytes to the wrong type.

/// Component-type ids a `Slot` may reference, sourced from `megu-proto`'s
/// `V767_COMPONENTS` table rather than a local literal: a component added to
/// the protocol must not leave this skipper rejecting valid ids.
pub const SLOT_COMPONENT_TYPE_COUNT: i64 = megu_proto::V767_COMPONENT_COUNT as i64;

/// VarInt reader over a raw slice mirroring the server's `read_protocol_i32`:
/// at most five bytes, values must fit `u32`, then sign-extend like i32.
fn slot_varint(b: &[u8], p: &mut usize) -> Option<i64> {
    let mut v = 0i64;
    for i in 0..5 {
        let byte = *b.get(*p)?;
        *p += 1;
        v |= ((byte & 0x7f) as i64) << (7 * i);
        if byte & 0x80 == 0 {
            return Some(i64::from(u32::try_from(v).ok()? as i32));
        }
    }
    None
}

fn slot_count(b: &[u8], p: &mut usize, max: i64) -> Option<usize> {
    usize::try_from(slot_varint(b, p)?)
        .ok()
        .filter(|&n| n <= max as usize)
}

/// Advance `*p` over one protocol-767 component payload. Delegates to the one
/// owner: the walker *is* the decoder, because a component value has no length
/// prefix, so a second implementation here would be a second wire authority.
fn slot_component(b: &[u8], p: &mut usize, ty: i64) -> Option<()> {
    let type_id = u32::try_from(ty).ok()?;
    megu_proto::codec::skip_component_payload(b, p, type_id).ok()
}

/// Skip one full `Slot` (count + optional item payload) starting at `*p`;
/// advances `p` past it. Nested stacks (food conversion, bundle/container
/// contents) are bounded by the owner's own depth rules.
fn slot_stack(b: &[u8], p: &mut usize) -> Option<()> {
    let cnt = slot_varint(b, p)?;
    if cnt == 0 {
        return Some(());
    }
    if !(1..=127).contains(&cnt) {
        return None;
    }
    let item = slot_varint(b, p)?;
    if !(0..=i64::from(i32::MAX)).contains(&item) {
        return None;
    }
    let nadd = slot_count(b, p, 128)?;
    let nrem = slot_count(b, p, 128)?;
    for _ in 0..nadd {
        let ty = slot_varint(b, p)?;
        if !(0..SLOT_COMPONENT_TYPE_COUNT).contains(&ty) {
            return None;
        }
        slot_component(b, p, ty)?;
    }
    for _ in 0..nrem {
        let ty = slot_varint(b, p)?;
        if !(0..SLOT_COMPONENT_TYPE_COUNT).contains(&ty) {
            return None;
        }
    }
    Some(())
}

/// Skip one `Slot` at `start`; returns the offset just past it.
fn slot_skip_extent(b: &[u8], start: usize) -> Option<usize> {
    let mut p = start;
    slot_stack(b, &mut p)?;
    Some(p)
}

/// One scalar `set_entity_data` metadata record value, keyed by serializer
/// type in [`parse_entity_metadata`]'s `(index, type, value)` triples.
/// Payloads the client does not model surface as
/// [`EntityMetaValue::Skipped`] — the walker still advances over them so
/// later scalars stay reachable.
#[derive(Clone, Debug, PartialEq)]
pub enum EntityMetaValue {
    Byte(u8),
    VarInt(i32),
    Float(f32),
    Text(String),
    OptionalText(Option<String>),
    Bool(bool),
    /// Raw `Slot` wire bytes (item-entity stacks decode via
    /// [`decode_item_stack_components`]).
    Slot(Vec<u8>),
    /// Recognized-but-unmodeled payload; the walker skipped it.
    Skipped,
}

/// Project decoded metadata into the legacy HUD scalar view. A malformed
/// record ends the walk and leaves previously decoded entries available.
pub fn parse_entity_metadata(raw: &[u8]) -> Vec<(u8, i32, EntityMetaValue)> {
    use DecodedEntityMetadataValue as Value;

    fn text(nbt: &[u8]) -> String {
        WireReader::new(nbt)
            .read_nbt()
            .map(|v| v.extract_text())
            .unwrap_or_default()
    }

    let mut out = Vec::new();
    let mut r = WireReader::new(raw);
    while let Ok(Some((index, kind, value))) = read_entity_metadata_entry(&mut r) {
        let value = match value {
            Value::Byte(byte) => EntityMetaValue::Byte(byte as u8),
            Value::VarInt(value)
            | Value::Direction(value)
            | Value::BlockState(value)
            | Value::Pose(value)
            | Value::CatVariant(value)
            | Value::WolfVariant(value)
            | Value::FrogVariant(value)
            | Value::PaintingVariant(value)
            | Value::SnifferState(value)
            | Value::ArmadilloState(value) => EntityMetaValue::VarInt(value),
            Value::OptionalBlockState(value) => EntityMetaValue::VarInt(value.unwrap_or(0)),
            Value::OptionalVarInt(value) => {
                EntityMetaValue::VarInt(value.map_or(0, |id| id.wrapping_add(1)))
            }
            Value::Float(value) => EntityMetaValue::Float(value),
            Value::String(value) => EntityMetaValue::Text(value),
            Value::Component(value) => EntityMetaValue::Text(text(&value)),
            Value::OptionalComponent(value) => {
                EntityMetaValue::OptionalText(value.as_deref().map(text))
            }
            Value::ItemStack(value) => EntityMetaValue::Slot(value),
            Value::Bool(value) => EntityMetaValue::Bool(value),
            _ => EntityMetaValue::Skipped,
        };
        out.push((index, kind, value));
    }
    out
}

/// One added `Slot` component: the verified 767 `data_component_type` id
/// plus its exact wire payload bytes (boundary recovered by the
/// `slot_component` walker, retained raw for consumers).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemComponentPatch {
    pub type_id: i32,
    pub data: Vec<u8>,
}

/// Decoded component patch of one raw `Slot` wire blob — the payload shape
/// retained in `container_set_content`/`container_set_slot` `raw_*` fields
/// and `set_equipment` `item_wire` entries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemStackComponents {
    /// Stack count; `0` means the empty stack (no further fields encoded).
    pub count: i32,
    /// `minecraft:item` registry id (0 for an empty stack).
    pub item_id: i32,
    /// Components added over the item prototype, in wire order.
    pub added: Vec<ItemComponentPatch>,
    /// Prototype component ids removed, in wire order.
    pub removed: Vec<i32>,
}

/// Decode one raw `Slot` component patch, mirroring `slot_stack`'s bounds:
/// counts are capped, component type ids must fall inside the verified
/// `SLOT_COMPONENT_TYPE_COUNT` table, and unknown component shapes fail
/// closed rather than desynchronizing the patch list.
///
/// Returns the decoded patch plus the number of bytes consumed, so callers
/// walking a `container_set_content` slot array can advance per slot.
pub fn decode_item_stack_components(wire: &[u8]) -> Result<(ItemStackComponents, usize), String> {
    const MALFORMED: &str = "malformed item stack component patch";
    let mut p = 0usize;
    let cnt = slot_varint(wire, &mut p).ok_or(MALFORMED)?;
    if cnt == 0 {
        return Ok((
            ItemStackComponents {
                count: 0,
                item_id: 0,
                added: Vec::new(),
                removed: Vec::new(),
            },
            p,
        ));
    }
    if !(1..=127).contains(&cnt) {
        return Err(MALFORMED.into());
    }
    let item = slot_varint(wire, &mut p).ok_or(MALFORMED)?;
    if !(0..=i64::from(i32::MAX)).contains(&item) {
        return Err(MALFORMED.into());
    }
    let nadd = slot_count(wire, &mut p, 128).ok_or(MALFORMED)?;
    let nrem = slot_count(wire, &mut p, 128).ok_or(MALFORMED)?;
    let mut added = Vec::with_capacity(nadd.min(16));
    for _ in 0..nadd {
        let ty = slot_varint(wire, &mut p).ok_or(MALFORMED)?;
        if !(0..SLOT_COMPONENT_TYPE_COUNT).contains(&ty) {
            return Err(MALFORMED.into());
        }
        let start = p;
        slot_component(wire, &mut p, ty).ok_or(MALFORMED)?;
        added.push(ItemComponentPatch {
            type_id: ty as i32,
            data: wire[start..p].to_vec(),
        });
    }
    let mut removed = Vec::with_capacity(nrem.min(16));
    for _ in 0..nrem {
        let ty = slot_varint(wire, &mut p).ok_or(MALFORMED)?;
        if !(0..SLOT_COMPONENT_TYPE_COUNT).contains(&ty) {
            return Err(MALFORMED.into());
        }
        removed.push(ty as i32);
    }
    Ok((
        ItemStackComponents {
            count: cnt as i32,
            item_id: item as i32,
            added,
            removed,
        },
        p,
    ))
}

/// A validated `transfer` reconnect target: the host string plus a port
/// normalized into the `u16` range the socket path expects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransferTarget {
    pub host: String,
    pub port: u16,
}

/// Handle one decoded play-phase `transfer` instruction: validate the
/// advertised `host`/`port` (matching `megu_proto`'s wire-side
/// `validate_transfer` rules) and return the reconnect target the session
/// should dial next. Fails closed on empty/oversized hosts and
/// out-of-range ports so a hostile packet cannot steer the reconnect.
pub fn handle_transfer_packet(host: &str, port: i32) -> Result<TransferTarget, String> {
    if host.is_empty() || host.len() > 255 {
        return Err(format!("invalid transfer host ({} bytes)", host.len()));
    }
    if !(1..=65535).contains(&port) {
        return Err(format!("invalid transfer port {port}"));
    }
    Ok(TransferTarget {
        host: host.to_string(),
        port: port as u16,
    })
}

/// Read one `Slot` payload from `r`, returning its raw wire bytes — bounded
/// by the same fail-closed walker the container decoders use.
fn read_slot_wire(r: &mut WireReader<'_>) -> Result<Vec<u8>, String> {
    read_slot_wire_with_error(r, "malformed slot payload")
}

fn read_slot_wire_with_error(r: &mut WireReader<'_>, malformed: &str) -> Result<Vec<u8>, String> {
    let end = slot_skip_extent(r.rest(), 0).ok_or(malformed)?;
    Ok(r.take(end)?.to_vec())
}

/// Read one merchant `ItemCost`: varint item id, varint count, then the
/// `addedComponentCount` varint plus every `SlotComponent` entry kept as
/// raw wire bytes (`components_wire` covers the count prefix too).
fn read_merchant_item_cost(r: &mut WireReader<'_>) -> Result<MerchantItemCost, String> {
    let item = i64::from(r.read_varint()?);
    let count = r.read_varint()?;
    let body = r.rest();
    let mut p = 0usize;
    let ncomp_raw = slot_varint(body, &mut p).ok_or("truncated component count")?;
    if ncomp_raw < 0 {
        return Err("negative component count".into());
    }
    let ncomp = ncomp_raw as usize;
    // Each component is at least a type varint plus a payload byte.
    if ncomp > body.len().saturating_sub(p) {
        return Err("component count exceeds remaining input".into());
    }
    for _ in 0..ncomp {
        let ty = slot_varint(body, &mut p).ok_or("truncated component type")?;
        if !(0..SLOT_COMPONENT_TYPE_COUNT).contains(&ty) {
            return Err("unknown component type".into());
        }
        slot_component(body, &mut p, ty).ok_or("malformed component payload")?;
    }
    let components_wire = r.take(p)?.to_vec();
    Ok(MerchantItemCost {
        item,
        count,
        components_wire,
    })
}

/// Read one `update_advancements` display block (title/description NBT,
/// icon slot, frame, flags, optional background texture, x/y floats).
fn read_advancement_display(r: &mut WireReader<'_>) -> Result<WireAdvancementDisplay, String> {
    let title_nbt = r.read_nbt_bytes()?;
    let description_nbt = r.read_nbt_bytes()?;
    let icon_slot_wire = read_slot_wire(r)?;
    let frame_type = r.read_varint()?;
    let flags = r.read_i32()?;
    let background = if flags & 0x01 != 0 {
        Some(r.read_string(256)?)
    } else {
        None
    };
    let x = r.read_f32()?;
    let y = r.read_f32()?;
    Ok(WireAdvancementDisplay {
        title_nbt,
        description_nbt,
        icon_slot_wire,
        frame_type,
        flags,
        background,
        x,
        y,
    })
}

/// Read one `update_advancements` tree entry.
fn read_wire_advancement(r: &mut WireReader<'_>) -> Result<WireAdvancement, String> {
    let key = r.read_string(32767)?;
    let parent_id = r.read_optional(|r| r.read_string(32767))?;
    let display = r.read_optional(read_advancement_display)?;
    let nreq = r.read_count(1, "requirement")?;
    let mut requirements = Vec::with_capacity(nreq.min(64));
    for _ in 0..nreq {
        let ncrit = r.read_count(1, "criterion")?;
        let group = r.read_list(ncrit, 32, |r| r.read_string(32767))?;
        requirements.push(group);
    }
    let sends_telemetry = r.read_bool()?;
    Ok(WireAdvancement {
        key,
        parent_id,
        display,
        requirements,
        sends_telemetry,
    })
}

// --- Clientbound play packets outside the extended-event families ----------
//
// audit lane-unbiased-audit-1 P1-2: nine protocol-767 clientbound play packets
// had no decoder and fell through to `PlayEvent::Other(pid)`. Seven of them
// carry a shape that is fully walkable from the vanilla `StreamCodec` alone, so
// they are decoded and validated here and accounted for by [`S2cLedger`]. The
// other two are documented at their dispatch arm with the vanilla content table
// that is still missing.

/// Vanilla `zn.d` = `1048576`: `ClientboundCustomPayloadPacket`'s cap on a
/// play-phase payload whose channel has no registered codec (the
/// `DiscardPayload` reader consumes the remainder under this bound).
pub const MAX_PLAY_CUSTOM_PAYLOAD_BYTES: usize = 1_048_576;

/// Vanilla `crj` (`RecipeBookType`) cardinality, walked by
/// `RecipeBookSettings.read` (`avt.a(vw)`): four books, two booleans each
/// (`isGuiOpen` + `isFilteringCraftable`).
pub const RECIPE_BOOK_TYPE_COUNT: usize = 4;

/// One `add_experience_orb` (767 play `0x02`, `abw` =
/// `ClientboundAddExperienceOrbPacket`): VarInt entity id, three doubles and a
/// **Short** experience amount — `abw.<init>` calls `readShort`, so a VarInt
/// reader would desync the next packet.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WireExperienceOrb {
    pub entity_id: i32,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub amount: i16,
}

/// Decode one `add_experience_orb` body (`abw`).
pub fn decode_add_experience_orb(body: &[u8]) -> Result<WireExperienceOrb, String> {
    let mut r = WireReader::new(body);
    let orb = WireExperienceOrb {
        entity_id: r.read_varint()?,
        x: r.read_f64()?,
        y: r.read_f64()?,
        z: r.read_f64()?,
        amount: r.read_i16()?,
    };
    if r.remaining() != 0 {
        return Err(format!(
            "add_experience_orb has {} trailing bytes",
            r.remaining()
        ));
    }
    Ok(orb)
}

/// One `debug_sample` (767 play `0x1b`, `acv` =
/// `ClientboundDebugSamplePacket`): a `LongArray` (`VarInt` count plus that many
/// longs) followed by the sample-type enum, which has a single constant
/// (`bls` → `TICK_TIME`, wire ordinal `0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WireDebugSample {
    pub sample_type: i32,
    pub samples: usize,
}

/// Decode one `debug_sample` body (`acv`).
pub fn decode_debug_sample(body: &[u8]) -> Result<WireDebugSample, String> {
    let mut r = WireReader::new(body);
    let samples = r.read_count(8, "debug sample")?;
    for _ in 0..samples {
        r.read_i64()?;
    }
    let sample_type = r.read_varint()?;
    if sample_type != 0 {
        return Err(format!("unknown debug sample type {sample_type}"));
    }
    if r.remaining() != 0 {
        return Err(format!("debug_sample has {} trailing bytes", r.remaining()));
    }
    Ok(WireDebugSample {
        sample_type,
        samples,
    })
}

/// One play-phase `custom_payload` (767 play `0x19`, `zn` =
/// `ClientboundCustomPayloadPacket`): `ResourceLocation` channel then the
/// payload. `zn.b` (the play-phase `CustomPacketPayload` codec) registers only
/// `minecraft:brand` (`aah` = `BrandPayload`, one UTF-8 string); every other
/// channel is a discarded payload whose body is the rest of the frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WirePlayCustomPayload<'a> {
    pub channel: String,
    pub payload: &'a [u8],
    /// The decoded `minecraft:brand` string, `Some` only for that channel.
    pub brand: Option<String>,
}

/// Decode one play-phase `custom_payload` body (`zn.b`).
pub fn decode_play_custom_payload(body: &[u8]) -> Result<WirePlayCustomPayload<'_>, String> {
    let mut r = WireReader::new(body);
    let channel = r.read_string(MAX_CHANNEL_NAME_BYTES)?;
    validate_channel_name(&channel).map_err(|err| format!("invalid channel {channel}: {err:?}"))?;
    let payload = r.rest();
    if payload.len() > MAX_PLAY_CUSTOM_PAYLOAD_BYTES {
        return Err(format!(
            "custom payload of {} bytes exceeds {MAX_PLAY_CUSTOM_PAYLOAD_BYTES}",
            payload.len()
        ));
    }
    let brand = if channel == "minecraft:brand" {
        // `BrandPayload`: exactly one UTF-8 string, nothing after it.
        let mut brand_reader = WireReader::new(payload);
        let brand = brand_reader.read_string(MAX_PLAY_CUSTOM_PAYLOAD_BYTES)?;
        if brand_reader.remaining() != 0 {
            return Err(format!(
                "minecraft:brand has {} trailing bytes",
                brand_reader.remaining()
            ));
        }
        Some(brand)
    } else {
        None
    };
    Ok(WirePlayCustomPayload {
        channel,
        payload,
        brand,
    })
}

/// One recipe book in `RecipeBookSettings` (`avt.a`): `open` then `filtering`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WireRecipeBookSettings {
    pub open: bool,
    pub filtering: bool,
}

/// One `recipe` (767 play `0x41`, `aee` = `ClientboundRecipePacket`): the book
/// `State` enum (`aee.a`: `0` init, `1` add, `2` remove), `RecipeBookSettings`,
/// the recipe identifier list and — on `init` only — the highlight list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WireRecipeBookUpdate {
    pub state: i32,
    pub settings: Vec<WireRecipeBookSettings>,
    pub recipes: Vec<String>,
    pub highlights: Vec<String>,
}

/// Decode one `recipe` body (`aee.<init>`).
pub fn decode_recipe_book_update(body: &[u8]) -> Result<WireRecipeBookUpdate, String> {
    let mut r = WireReader::new(body);
    let state = r.read_varint()?;
    if !(0..=2).contains(&state) {
        return Err(format!("invalid recipe book state {state}"));
    }
    let mut settings = Vec::with_capacity(RECIPE_BOOK_TYPE_COUNT);
    for _ in 0..RECIPE_BOOK_TYPE_COUNT {
        settings.push(WireRecipeBookSettings {
            open: r.read_bool()?,
            filtering: r.read_bool()?,
        });
    }
    let recipes = read_identifier_list(&mut r, "recipe")?;
    // `aee.<init>` reads the highlight list only for the `init` state.
    let highlights = if state == 0 {
        read_identifier_list(&mut r, "highlight")?
    } else {
        Vec::new()
    };
    if r.remaining() != 0 {
        return Err(format!("recipe has {} trailing bytes", r.remaining()));
    }
    Ok(WireRecipeBookUpdate {
        state,
        settings,
        recipes,
        highlights,
    })
}

/// One registry's slice of `update_tags` (767 play `0x78`, `zx` =
/// `ClientboundUpdateTagsPacket`): the registry key (`vw::r`, a resource
/// location) and its tags, each named by a resource location with a list of
/// `VarInt` registry ids (`awx.a.b`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WireTagRegistry {
    pub registry: String,
    pub tags: Vec<(String, Vec<i32>)>,
}

/// Decode one `update_tags` body (`zx.<init>`: `vw.a(vw::r, awx.a::b)`).
pub fn decode_update_tags(body: &[u8]) -> Result<Vec<WireTagRegistry>, String> {
    let mut r = WireReader::new(body);
    let registries = r.read_count(4, "tag registry")?;
    let mut out = Vec::with_capacity(registries.min(64));
    for _ in 0..registries {
        let registry = r.read_string(MAX_RESOURCE_LOCATION_LEN)?;
        let tags = r.read_count(4, "tag")?;
        let mut entries = Vec::with_capacity(tags.min(64));
        for _ in 0..tags {
            let name = r.read_string(MAX_RESOURCE_LOCATION_LEN)?;
            let id_count = r.read_count(1, "tag entry")?;
            let ids = r.read_list(id_count, 1024, WireReader::read_varint)?;
            entries.push((name, ids));
        }
        out.push(WireTagRegistry {
            registry,
            tags: entries,
        });
    }
    if r.remaining() != 0 {
        return Err(format!("update_tags has {} trailing bytes", r.remaining()));
    }
    Ok(out)
}

/// `bundle_delimiter` (767 play `0x00`, `acf` =
/// `ClientboundBundleDelimiterPacket`) brackets one atomic bundle and carries no
/// body at all (`acf` overrides nothing but its packet type).
pub fn decode_bundle_delimiter(body: &[u8]) -> Result<(), String> {
    expect_empty_play_body(body, "bundle_delimiter")
}

/// `start_configuration` (767 play `0x69`, `afq` =
/// `ClientboundStartConfigurationPacket`) asks the client to re-enter the
/// configuration phase and carries no body (`afq.b = yx.a(a)`, a unit codec).
pub fn decode_start_configuration(body: &[u8]) -> Result<(), String> {
    expect_empty_play_body(body, "start_configuration")
}

fn expect_empty_play_body(body: &[u8], what: &str) -> Result<(), String> {
    if body.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{what} must have an empty body, got {} bytes",
            body.len()
        ))
    }
}

/// `ByteBufCodecs.list()` of `ResourceLocation` (`vw::q`): VarInt count then one
/// identifier per entry. A vanilla identifier costs at least a one-byte length
/// plus `ns:path` (`a:b`), so four bytes is the structural lower bound
/// [`WireReader::read_count`] uses to keep the count honest.
fn read_identifier_list(r: &mut WireReader<'_>, label: &str) -> Result<Vec<String>, String> {
    let count = r.read_count(4, label)?;
    r.read_list(count, 1024, |r| r.read_string(MAX_RESOURCE_LOCATION_LEN))
}

// ---------------------------------------------------------------------------
// `commands` (0x11) — the Brigadier command graph
// ---------------------------------------------------------------------------

/// Node-kind mask of a `commands` node's flags byte (`acn.a`, kind `3`).
pub const COMMAND_NODE_KIND_MASK: u8 = 0x03;
/// Node kind `1`: a literal node, whose body is its name.
pub const COMMAND_NODE_LITERAL: u8 = 0x01;
/// Node kind `2`: an argument node, whose body is its name, parser id and the
/// parser's own payload.
pub const COMMAND_NODE_ARGUMENT: u8 = 0x02;
/// Node flag `4`: the node runs a command.
pub const COMMAND_NODE_EXECUTABLE: u8 = 0x04;
/// Node flag `8`: a redirect index follows the children.
pub const COMMAND_NODE_REDIRECT: u8 = 0x08;
/// Node flag `16`: a custom suggestion provider resource location follows the
/// parser payload.
pub const COMMAND_NODE_SUGGESTIONS: u8 = 0x10;
/// Structural ceiling on `commands` node count. Vanilla's own tree is a few
/// thousand nodes; a larger count than this cannot fit the frame that carries
/// it anyway.
const MAX_COMMAND_NODES: usize = 65_536;
/// `ArgumentSignatures` caps one signed command at eight signers.
const MAX_SIGNED_COMMAND_SIGNATURES: usize = 8;
/// `ArgumentSignatures.Entry` name cap (`writeUtf(..., 16)`).
const MAX_SIGNATURE_NAME_CHARS: usize = 16;
/// `MessageSignature` is always 256 bytes.
pub const MESSAGE_SIGNATURE_BYTES: usize = 256;
/// `LastSeenMessages.Update` acknowledges a fixed 20-message window.
const LAST_SEEN_BITSET_BYTES: usize = 3;
/// `zz`/`ProfilePublicKey.Data` key and signature blob caps.
const MAX_CHAT_KEY_BLOB_BYTES: usize = 4096;
/// `ServerboundCustomPayloadPacket` payload cap (`aak.a($$0, 32767)`).
const MAX_SERVERBOUND_PAYLOAD_BYTES: usize = 32_767;
/// `ClientboundStoreCookiePacket`/`ServerboundCookieResponsePacket` payload cap
/// (`ByteBufCodecs.byteArray(5120)`).
const MAX_COOKIE_BYTES: usize = 5120;
/// `ClientboundCustomReportDetailsPacket` caps its map at 32 entries, keys at
/// 128 characters and values at 4096 characters; the byte bounds below are the
/// UTF-8 worst case (four bytes per character) of those caps.
const MAX_CUSTOM_REPORT_DETAILS: usize = 32;
const MAX_REPORT_DETAIL_KEY_BYTES: usize = 512;
const MAX_REPORT_DETAIL_VALUE_BYTES: usize = 16_384;
/// `ServerboundSignUpdatePacket` caps each of its four lines at 384 characters.
const MAX_SIGN_LINE_CHARS: usize = 384;
/// `ServerboundSetStructureBlockPacket` metadata cap (`writeUtf(..., 128)`).
const MAX_STRUCTURE_METADATA_CHARS: usize = 128;
/// `StructureBlockEntity` offset/size clamp the server applies on the wire.
const MAX_STRUCTURE_EXTENT: i32 = 48;
/// Vanilla's `commands` parser ids are the `ArgumentTypeInfos` bootstrap
/// order. The last entry is `uuid` (`53`); a development server also registers
/// the two game-test parsers before it, so `54`/`55` are accepted as the same
/// empty payload rather than refused.
const MAX_COMMAND_ARGUMENT_TYPE_ID: i32 = 55;

/// One node of a clientbound `commands` (`0x11`) Brigadier graph
/// (`ClientboundCommandsPacket.NodeBuilder`): the flags byte, the children as
/// VarInt indices, an optional redirect index, and the node body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WireCommandNode {
    /// The raw flags byte; [`COMMAND_NODE_KIND_MASK`] selects the node kind.
    pub flags: u8,
    /// Child node indices, in the order the server wrote them.
    pub children: Vec<u32>,
    /// The `redirect` node index when [`COMMAND_NODE_REDIRECT`] is set.
    pub redirect: Option<u32>,
    /// The literal name or the argument name; empty for root and stub nodes.
    pub name: String,
    /// `minecraft:command_argument_type` registry id, argument nodes only.
    pub argument_type: Option<i32>,
    /// The custom suggestion provider's resource location, when the node
    /// carries one.
    pub suggestions: Option<String>,
}

impl WireCommandNode {
    /// The node has a command to run.
    pub fn is_executable(&self) -> bool {
        self.flags & COMMAND_NODE_EXECUTABLE != 0
    }

    /// The node is a literal (`/home`'s `home`).
    pub fn is_literal(&self) -> bool {
        self.flags & COMMAND_NODE_KIND_MASK == COMMAND_NODE_LITERAL
    }

    /// The node is an argument (its `name` is the placeholder Brigadier suggests
    /// under, e.g. `target`).
    pub fn is_argument(&self) -> bool {
        self.flags & COMMAND_NODE_KIND_MASK == COMMAND_NODE_ARGUMENT
    }
}

/// A decoded `commands` (`0x11`) graph: the node array plus the root index the
/// packet names last.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WireCommandGraph {
    pub nodes: Vec<WireCommandNode>,
    pub root: u32,
}

impl WireCommandGraph {
    /// The root node, when `root` indexes a node this graph carries.
    pub fn root_node(&self) -> Option<&WireCommandNode> {
        self.nodes.get(self.root as usize)
    }

    /// The root's literal children in wire order — the top-level command names
    /// `/help` lists for the issuing player.
    pub fn top_level_literals(&self) -> Vec<&str> {
        let Some(root) = self.root_node() else {
            return Vec::new();
        };
        root.children
            .iter()
            .filter_map(|index| self.nodes.get(*index as usize))
            .filter(|node| node.is_literal())
            .map(|node| node.name.as_str())
            .collect()
    }

    /// How many nodes the graph marks executable.
    pub fn executable_count(&self) -> usize {
        self.nodes
            .iter()
            .filter(|node| node.is_executable())
            .count()
    }
}

/// Read one command argument parser's payload.
///
/// `ArgumentTypeInfos` (`ip.a(jz)`) registers the entries of
/// `minecraft:command_argument_type` in this order, and only the types with a
/// `deserializeFromNetwork` body write bytes here — every other entry is a
/// `SingletonArgumentInfo` (`ir.a(...)`), i.e. an empty payload:
///
/// | id | type | payload |
/// |---|---|---|
/// | 0 | `brigadier:bool` | — |
/// | 1 | `brigadier:float` | presence byte, then each present bound as an f32 |
/// | 2 | `brigadier:double` | presence byte, then each present bound as an f64 |
/// | 3 | `brigadier:integer` | presence byte, then each present bound as an i32 |
/// | 4 | `brigadier:long` | presence byte, then each present bound as an i64 |
/// | 5 | `brigadier:string` | VarInt `StringType` (0 word, 1 phrase, 2 greedy) |
/// | 6 | `entity` | flags byte (`0x01` single, `0x02` players only) |
/// | 7 | `game_profile` | — |
/// | 8 | `block_pos` | — |
/// | 9 | `column_pos` | — |
/// | 10 | `vec3` | — |
/// | 11 | `vec2` | — |
/// | 12 | `block_state` | — |
/// | 13 | `block_predicate` | — |
/// | 14 | `item_stack` | — |
/// | 15 | `item_predicate` | — |
/// | 16 | `color` | — |
/// | 17 | `component` | — |
/// | 18 | `style` | — |
/// | 19 | `message` | — |
/// | 20 | `nbt_compound_tag` | — |
/// | 21 | `nbt_tag` | — |
/// | 22 | `nbt_path` | — |
/// | 23 | `objective` | — |
/// | 24 | `objective_criteria` | — |
/// | 25 | `operation` | — |
/// | 26 | `particle` | — |
/// | 27 | `angle` | — |
/// | 28 | `rotation` | — |
/// | 29 | `scoreboard_slot` | — |
/// | 30 | `score_holder` | flags byte (`0x01` multiple) |
/// | 31 | `swizzle` | — |
/// | 32 | `team` | — |
/// | 33 | `item_slot` | — |
/// | 34 | `item_slots` | — |
/// | 35 | `resource_location` | — |
/// | 36 | `function` | — |
/// | 37 | `entity_anchor` | — |
/// | 38 | `int_range` | — |
/// | 39 | `float_range` | — |
/// | 40 | `dimension` | — |
/// | 41 | `gamemode` | — |
/// | 42 | `time` | i32 minimum (big-endian) |
/// | 43 | `resource_or_tag` | the registry key as a resource location |
/// | 44 | `resource_or_tag_key` | the registry key as a resource location |
/// | 45 | `resource` | the registry key as a resource location |
/// | 46 | `resource_key` | the registry key as a resource location |
/// | 47 | `template_mirror` | — |
/// | 48 | `template_rotation` | — |
/// | 49 | `heightmap` | — |
/// | 50 | `loot_table` | — |
/// | 51 | `loot_predicate` | — |
/// | 52 | `loot_modifier` | — |
/// | 53 | `uuid` (or a dev build's `test_argument`) | — |
/// | 54/55 | a dev build's `test_class`/`uuid` | — |
///
/// The bounds-flag bits are the only ones vanilla inspects (`iq.a`/`iq.b`), so a
/// byte with higher bits set costs exactly the two defined bounds; an unknown
/// parser id is refused because a wrong payload length would desync every node
/// after it.
fn read_command_argument_payload(r: &mut WireReader<'_>, argument_type: i32) -> Result<(), String> {
    match argument_type {
        1 => {
            let bounds = r.read_u8()?;
            if bounds & 0x01 != 0 {
                let _minimum = r.read_f32()?;
            }
            if bounds & 0x02 != 0 {
                let _maximum = r.read_f32()?;
            }
        }
        2 => {
            let bounds = r.read_u8()?;
            if bounds & 0x01 != 0 {
                let _minimum = r.read_f64()?;
            }
            if bounds & 0x02 != 0 {
                let _maximum = r.read_f64()?;
            }
        }
        3 => {
            let bounds = r.read_u8()?;
            if bounds & 0x01 != 0 {
                let _minimum = r.read_i32()?;
            }
            if bounds & 0x02 != 0 {
                let _maximum = r.read_i32()?;
            }
        }
        4 => {
            let bounds = r.read_u8()?;
            if bounds & 0x01 != 0 {
                let _minimum = r.read_i64()?;
            }
            if bounds & 0x02 != 0 {
                let _maximum = r.read_i64()?;
            }
        }
        5 => {
            // `StringType` is read as an enum id, so an ordinal outside the
            // three variants is malformed rather than ignored.
            let mode = r.read_varint()?;
            if !(0..=2).contains(&mode) {
                return Err(format!("invalid brigadier:string mode {mode}"));
            }
        }
        6 | 30 => {
            let _flags = r.read_u8()?;
        }
        42 => {
            let _minimum_ticks = r.read_i32()?;
        }
        43..=46 => {
            let _registry = r.read_string(MAX_RESOURCE_LOCATION_LEN)?;
        }
        0 | 7..=29 | 31..=41 | 47..=MAX_COMMAND_ARGUMENT_TYPE_ID => {}
        other => {
            return Err(format!("unknown command argument type id {other}"));
        }
    }
    Ok(())
}

/// Decode one clientbound `commands` (`0x11`, `acn` =
/// `ClientboundCommandsPacket`) body: VarInt node count, the nodes, then the
/// root index.
pub fn decode_commands(body: &[u8]) -> Result<WireCommandGraph, String> {
    let mut r = WireReader::new(body);
    let count =
        usize::try_from(r.read_varint()?).map_err(|_| "negative command node count".to_string())?;
    if count > MAX_COMMAND_NODES {
        return Err(format!(
            "command node count {count} exceeds {MAX_COMMAND_NODES}"
        ));
    }
    let mut nodes = Vec::with_capacity(count.min(256));
    for _ in 0..count {
        let flags = r.read_u8()?;
        let child_count = r.read_count(1, "command node child")?;
        let mut children = Vec::with_capacity(child_count.min(256));
        for _ in 0..child_count {
            children.push(
                u32::try_from(r.read_varint()?)
                    .map_err(|_| "negative command node child index".to_string())?,
            );
        }
        let redirect = if flags & COMMAND_NODE_REDIRECT != 0 {
            Some(
                u32::try_from(r.read_varint()?)
                    .map_err(|_| "negative command redirect index".to_string())?,
            )
        } else {
            None
        };
        let (name, argument_type, suggestions) = match flags & COMMAND_NODE_KIND_MASK {
            COMMAND_NODE_ARGUMENT => {
                let name = r.read_string(MAX_RESOURCE_LOCATION_LEN)?;
                let argument_type = r.read_varint()?;
                read_command_argument_payload(&mut r, argument_type)?;
                let suggestions = if flags & COMMAND_NODE_SUGGESTIONS != 0 {
                    Some(r.read_string(MAX_RESOURCE_LOCATION_LEN)?)
                } else {
                    None
                };
                (name, Some(argument_type), suggestions)
            }
            COMMAND_NODE_LITERAL => (r.read_string(MAX_RESOURCE_LOCATION_LEN)?, None, None),
            kind => {
                // Root (0) and stub (3) nodes carry no body of their own, so a
                // suggestions flag on one describes a provider vanilla cannot
                // attach.
                if flags & COMMAND_NODE_SUGGESTIONS != 0 {
                    return Err(format!(
                        "command node kind {kind} cannot carry a suggestion provider"
                    ));
                }
                (String::new(), None, None)
            }
        };
        nodes.push(WireCommandNode {
            flags,
            children,
            redirect,
            name,
            argument_type,
            suggestions,
        });
    }
    let root =
        u32::try_from(r.read_varint()?).map_err(|_| "negative command root index".to_string())?;
    expect_consumed(&r, "commands")?;
    let graph = WireCommandGraph { nodes, root };
    validate_command_graph(&graph)?;
    Ok(graph)
}

/// Refuse a graph whose indices leave the array or whose nodes the root cannot
/// reach — vanilla resolves every index from the root before accepting the tree
/// (`acn.a(List, BiPredicate)` throws "Server sent an impossible command tree"),
/// and a node the walk never reaches would silently vanish from the client's
/// dispatcher.
fn validate_command_graph(graph: &WireCommandGraph) -> Result<(), String> {
    let count = graph.nodes.len();
    if graph.root as usize >= count {
        return Err(format!(
            "command root index {} is outside {count} nodes",
            graph.root
        ));
    }
    for (index, node) in graph.nodes.iter().enumerate() {
        for child in &node.children {
            if *child as usize >= count {
                return Err(format!(
                    "command node {index} child index {child} is outside {count} nodes"
                ));
            }
        }
        if let Some(redirect) = node.redirect {
            if redirect as usize >= count {
                return Err(format!(
                    "command node {index} redirect index {redirect} is outside {count} nodes"
                ));
            }
        }
    }
    let mut reached = vec![false; count];
    let mut pending = vec![graph.root as usize];
    reached[graph.root as usize] = true;
    while let Some(index) = pending.pop() {
        let node = &graph.nodes[index];
        let mut visit = |target: u32| {
            let target = target as usize;
            if !reached[target] {
                reached[target] = true;
                pending.push(target);
            }
        };
        for child in &node.children {
            visit(*child);
        }
        if let Some(redirect) = node.redirect {
            visit(redirect);
        }
    }
    match reached.iter().position(|visited| !visited) {
        Some(index) => Err(format!(
            "command node {index} is not reachable from the root"
        )),
        None => Ok(()),
    }
}

// ---------------------------------------------------------------------------
// `update_recipes` (0x77) — the server's recipe table
// ---------------------------------------------------------------------------

/// One `update_recipes` (`0x77`, `RecipeHolder` `czb.a`) entry: the recipe id
/// and its `minecraft:recipe_serializer` registry id. The serializer payload that
/// follows is validated in place but not retained — it is the loaded datapack's
/// recipe body, which `megu`'s server already owns for `place_recipe` layout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WireRecipeEntry {
    pub id: String,
    pub serializer: i32,
}

/// Decode one clientbound `update_recipes` (`0x77`, `agc` =
/// `ClientboundUpdateRecipesPacket`) body: VarInt count, then per entry the id,
/// the serializer registry id and that serializer's payload.
pub fn decode_update_recipes(body: &[u8]) -> Result<Vec<WireRecipeEntry>, String> {
    let mut r = WireReader::new(body);
    // Every entry carries a `namespace:path` id (one length byte plus at least
    // three characters) and a one-byte serializer id.
    let count = r.read_count(5, "recipe")?;
    let mut entries = Vec::with_capacity(count.min(1024));
    for _ in 0..count {
        let id = r.read_string(MAX_RESOURCE_LOCATION_LEN)?;
        let serializer = r.read_varint()?;
        read_recipe_serializer_payload(&mut r, serializer)?;
        entries.push(WireRecipeEntry { id, serializer });
    }
    expect_consumed(&r, "update_recipes")?;
    Ok(entries)
}

/// Read one recipe serializer's payload. The ids are the 1.21.1
/// `minecraft:recipe_serializer` registry order (`cze.b` dispatch through
/// `lu.ae`):
///
/// | id | serializer | payload |
/// |---|---|---|
/// | 0 | `crafting_shaped` | group, category, width, height, `width*height` ingredients, result, `show_notification` |
/// | 1 | `crafting_shapeless` | group, category, ingredient count, ingredients, result |
/// | 2–14 | `crafting_special_*` | one `CraftingBookCategory` |
/// | 15 | `smelting` | group, cooking category, ingredient, result, experience, cooking time |
/// | 16 | `blasting` | as `smelting` |
/// | 17 | `smoking` | as `smelting` |
/// | 18 | `campfire_cooking` | as `smelting` |
/// | 19 | `stonecutting` | group, ingredient, result |
/// | 20 | `smithing_transform` | template, base, addition, result |
/// | 21 | `smithing_trim` | template, base, addition |
/// | 22 | `crafting_decorated_pot` | one `CraftingBookCategory` |
///
/// An id outside that registry cannot be walked — the payload length is the
/// serializer's own — so it is refused instead of leaving the reader mid-entry.
fn read_recipe_serializer_payload(r: &mut WireReader<'_>, serializer: i32) -> Result<(), String> {
    match serializer {
        0 => {
            let _group = r.read_string(MAX_RESOURCE_LOCATION_LEN)?;
            read_crafting_book_category(r)?;
            let width = r.read_count(1, "shaped recipe row")?;
            let height = r.read_count(1, "shaped recipe row")?;
            let cells = width
                .checked_mul(height)
                .ok_or_else(|| "shaped recipe grid overflow".to_string())?;
            for _ in 0..cells {
                read_recipe_ingredient(r)?;
            }
            read_recipe_item_stack(r)?;
            let _show_notification = r.read_bool()?;
        }
        1 => {
            let _group = r.read_string(MAX_RESOURCE_LOCATION_LEN)?;
            read_crafting_book_category(r)?;
            let ingredients = r.read_count(1, "shapeless recipe ingredient")?;
            for _ in 0..ingredients {
                read_recipe_ingredient(r)?;
            }
            read_recipe_item_stack(r)?;
        }
        // `crafting_special_*` (`czn`: `SimpleCraftingRecipeSerializer`) and
        // `crafting_decorated_pot` share the lone-category shape.
        2..=14 | 22 => read_crafting_book_category(r)?,
        // `smelting`/`blasting`/`smoking`/`campfire_cooking` (`czm`).
        15..=18 => {
            let _group = r.read_string(MAX_RESOURCE_LOCATION_LEN)?;
            read_cooking_book_category(r)?;
            read_recipe_ingredient(r)?;
            read_recipe_item_stack(r)?;
            let _experience = r.read_f32()?;
            let _cooking_time = r.read_varint()?;
        }
        // `stonecutting` (`czo.b`).
        19 => {
            let _group = r.read_string(MAX_RESOURCE_LOCATION_LEN)?;
            read_recipe_ingredient(r)?;
            read_recipe_item_stack(r)?;
        }
        // `smithing_transform` (`czt.a`): template, base, addition, result.
        20 => {
            read_recipe_ingredient(r)?;
            read_recipe_ingredient(r)?;
            read_recipe_ingredient(r)?;
            read_recipe_item_stack(r)?;
        }
        // `smithing_trim` (`czu.a`): template, base, addition.
        21 => {
            read_recipe_ingredient(r)?;
            read_recipe_ingredient(r)?;
            read_recipe_ingredient(r)?;
        }
        other => return Err(format!("unknown recipe serializer id {other}")),
    }
    Ok(())
}

/// `CraftingBookCategory`: 0 building, 1 redstone, 2 equipment, 3 misc, read as
/// an enum id so an out-of-range ordinal is refused.
fn read_crafting_book_category(r: &mut WireReader<'_>) -> Result<(), String> {
    let category = r.read_varint()?;
    if !(0..=3).contains(&category) {
        return Err(format!("invalid crafting book category {category}"));
    }
    Ok(())
}

/// `CookingBookCategory`: 0 food, 1 blocks, 2 misc.
fn read_cooking_book_category(r: &mut WireReader<'_>) -> Result<(), String> {
    let category = r.read_varint()?;
    if !(0..=2).contains(&category) {
        return Err(format!("invalid cooking book category {category}"));
    }
    Ok(())
}

/// One `Ingredient` (`cyw.b`): a VarInt count of non-empty item stacks.
fn read_recipe_ingredient(r: &mut WireReader<'_>) -> Result<(), String> {
    let count = r.read_count(1, "ingredient")?;
    for _ in 0..count {
        read_recipe_item_stack(r)?;
    }
    Ok(())
}

/// One `ItemStack` inside a recipe (`cuq.i`), which refuses an empty stack.
fn read_recipe_item_stack(r: &mut WireReader<'_>) -> Result<(), String> {
    let wire = read_slot_wire_with_error(r, "malformed recipe item stack")?;
    if wire.len() <= 1 {
        return Err("recipe entry carries an empty item stack".to_string());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Shared configuration/login packet bodies
// ---------------------------------------------------------------------------

/// Refuse a body with bytes left after its last field.
fn expect_consumed(r: &WireReader<'_>, what: &str) -> Result<(), String> {
    if r.remaining() == 0 {
        Ok(())
    } else {
        Err(format!("{what} has {} trailing bytes", r.remaining()))
    }
}

/// `ByteBufCodecs.byteArray(5120)` (`zv.b`): a VarInt byte count then the bytes.
fn read_cookie_payload(r: &mut WireReader<'_>) -> Result<Vec<u8>, String> {
    let len = r.read_nonnegative_varint("negative cookie payload length")?;
    if len > MAX_COOKIE_BYTES {
        return Err(format!(
            "cookie payload of {len} bytes exceeds {MAX_COOKIE_BYTES}"
        ));
    }
    Ok(r.take(len)?.to_vec())
}

/// `store_cookie` (config `0x0a`, play `0x6b`; `zv`): a resource location key
/// and its bounded payload.
pub fn decode_store_cookie(body: &[u8]) -> Result<(String, Vec<u8>), String> {
    let mut r = WireReader::new(body);
    let key = r.read_string(MAX_RESOURCE_LOCATION_LEN)?;
    let payload = read_cookie_payload(&mut r)?;
    expect_consumed(&r, "store_cookie")?;
    Ok((key, payload))
}

/// `remove_resource_pack` (config `0x08`; `zs`): `Optional<UUID>` — `None` pops
/// every pushed pack, `Some` pops that one.
pub fn decode_remove_resource_pack(body: &[u8]) -> Result<Option<[u8; 16]>, String> {
    let mut r = WireReader::new(body);
    let uuid = r.read_optional(WireReader::read_uuid)?;
    expect_consumed(&r, "remove_resource_pack")?;
    Ok(uuid)
}

/// `feature_flags` (config `0x0c`; `abh`): a collection of resource locations —
/// a VarInt count then one identifier per entry.
pub fn decode_feature_flags(body: &[u8]) -> Result<Vec<String>, String> {
    let mut r = WireReader::new(body);
    let features = read_identifier_list(&mut r, "feature flag")?;
    expect_consumed(&r, "feature_flags")?;
    Ok(features)
}

/// One `server_links` link list (config `0x10`, play `0x7b`; `zu`). Each entry
/// is a label kind byte — `0` a component NBT, `1` a built-in label id — then the
/// URL.
fn read_server_links(r: &mut WireReader<'_>) -> Result<Vec<WireServerLink>, String> {
    let count = r.read_count(2, "server link")?;
    r.read_list(count, 64, |r| {
        let (label, custom_label_nbt) = match r.read_u8()? {
            0 => (None, Some(r.read_nbt_bytes()?)),
            1 => (Some(r.read_varint()?), None),
            kind => return Err(format!("invalid server link label kind {kind}")),
        };
        Ok(WireServerLink {
            label,
            custom_label_nbt,
            url: r.read_string(2048)?,
        })
    })
}

/// `server_links` (config `0x10`; `zu.view()`).
pub fn decode_server_links(body: &[u8]) -> Result<Vec<WireServerLink>, String> {
    let mut r = WireReader::new(body);
    let links = read_server_links(&mut r)?;
    expect_consumed(&r, "server_links")?;
    Ok(links)
}

/// One `custom_report_details` map (config `0x0f`, play `0x7a`; `zo`): at most
/// 32 `(key, value)` pairs of `writeUtf(..., 128)` / `writeUtf(..., 4096)`.
fn read_custom_report_details(r: &mut WireReader<'_>) -> Result<Vec<(String, String)>, String> {
    let count = r.read_count(2, "report detail")?;
    if count > MAX_CUSTOM_REPORT_DETAILS {
        return Err(format!(
            "report detail count {count} exceeds {MAX_CUSTOM_REPORT_DETAILS}"
        ));
    }
    r.read_list(count, MAX_CUSTOM_REPORT_DETAILS, |r| {
        Ok((
            r.read_string(MAX_REPORT_DETAIL_KEY_BYTES)?,
            r.read_string(MAX_REPORT_DETAIL_VALUE_BYTES)?,
        ))
    })
}

/// `custom_report_details` (config `0x0f`; `zo.b()`).
pub fn decode_custom_report_details(body: &[u8]) -> Result<Vec<(String, String)>, String> {
    let mut r = WireReader::new(body);
    let details = read_custom_report_details(&mut r)?;
    expect_consumed(&r, "custom_report_details")?;
    Ok(details)
}

/// `login_plugin_request` (login `0x04`; `aip` = `ClientboundCustomQueryPacket`):
/// a VarInt transaction id, the channel, then the payload as every remaining
/// byte of the frame (vanilla caps it at 1 MiB).
pub fn decode_login_plugin_request(body: &[u8]) -> Result<(i32, String, Vec<u8>), String> {
    let mut r = WireReader::new(body);
    let message_id = r.read_varint()?;
    let channel = r.read_string(MAX_CHANNEL_NAME_BYTES)?;
    validate_channel_name(&channel).map_err(|err| format!("invalid channel {channel}: {err:?}"))?;
    let payload = r.rest();
    if payload.len() > MAX_PLAY_CUSTOM_PAYLOAD_BYTES {
        return Err(format!(
            "login plugin payload of {} bytes exceeds {MAX_PLAY_CUSTOM_PAYLOAD_BYTES}",
            payload.len()
        ));
    }
    Ok((message_id, channel, payload.to_vec()))
}

/// `login_plugin_response` (login `0x02`; `aix` =
/// `ServerboundCustomQueryAnswerPacket`): the transaction id echoed back, then
/// the `Optional` payload. `None` is vanilla's "this client does not understand
/// the channel" answer, which leaves the server's login flow unblocked.
pub fn encode_login_plugin_response(
    message_id: i32,
    payload: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    let mut p = Vec::with_capacity(16);
    write_varint(&mut p, message_id);
    match payload {
        Some(data) => {
            if data.len() > MAX_PLAY_CUSTOM_PAYLOAD_BYTES {
                return Err(format!(
                    "login plugin payload of {} bytes exceeds {MAX_PLAY_CUSTOM_PAYLOAD_BYTES}",
                    data.len()
                ));
            }
            p.push(1);
            write_varint(
                &mut p,
                i32::try_from(data.len())
                    .map_err(|_| "login plugin payload too large".to_string())?,
            );
            p.extend_from_slice(data);
        }
        None => p.push(0),
    }
    Ok(p)
}

/// `cookie_response` (login `0x04`, config `0x01`, play `0x11`; `abs`): the key
/// echoed back, then the stored payload as an `Optional`.
pub fn encode_cookie_response(key: &str, payload: Option<&[u8]>) -> Result<Vec<u8>, String> {
    if key.len() > MAX_RESOURCE_LOCATION_LEN {
        return Err(format!(
            "cookie key is longer than {MAX_RESOURCE_LOCATION_LEN} bytes"
        ));
    }
    let mut p = Vec::with_capacity(key.len() + 16);
    write_string(&mut p, key);
    match payload {
        Some(data) => {
            if data.len() > MAX_COOKIE_BYTES {
                return Err(format!(
                    "cookie payload of {} bytes exceeds {MAX_COOKIE_BYTES}",
                    data.len()
                ));
            }
            p.push(1);
            write_varint(
                &mut p,
                i32::try_from(data.len()).map_err(|_| "cookie payload too large".to_string())?,
            );
            p.extend_from_slice(data);
        }
        None => p.push(0),
    }
    Ok(p)
}

/// The `legacy_server_list_ping` (`0xfe`) frame.
///
/// The 1.6-era server list probe is two bare bytes (`[0xFE, 0x01]`) with **no**
/// `VarInt` length prefix; [`ProtocolClient::send_legacy_server_list_ping`]
/// sends it unframed through [`ProtocolClient::send_named`].
pub fn legacy_server_list_ping_bytes() -> [u8; 2] {
    [0xFE, 0x01]
}

// --- Extended play event decoding -----------------------------------------

/// Decode one clientbound play packet body into a [`PlayEvent`] for the
/// families added beyond the original 18: entities, world/time/weather/
/// particles/block entities, containers, and HUD/chat. Returns `Ok(None)`
/// for packet names outside this set so the caller falls back to
/// [`PlayEvent::Other`]. Only valid on the 767 wire — callers gate on
/// `!wire_26x()`.
pub fn decode_extended_play_event(name: &str, body: &[u8]) -> Result<Option<PlayEvent>, String> {
    let mut r = WireReader::new(body);
    // A family only reads from the packet after matching its name.
    if let Some(event) = decode_entity_play_event(name, &mut r)? {
        return Ok(Some(event));
    }
    if let Some(event) = decode_world_play_event(name, &mut r)? {
        return Ok(Some(event));
    }
    if let Some(event) = decode_container_play_event(name, &mut r)? {
        return Ok(Some(event));
    }
    if let Some(event) = decode_player_play_event(name, &mut r)? {
        return Ok(Some(event));
    }
    if let Some(event) = decode_hud_play_event(name, &mut r)? {
        return Ok(Some(event));
    }
    if let Some(event) = decode_chat_play_event(name, &mut r)? {
        return Ok(Some(event));
    }
    decode_session_play_event(name, &mut r)
}

fn decode_entity_play_event(
    name: &str,
    r: &mut WireReader<'_>,
) -> Result<Option<PlayEvent>, String> {
    Ok(Some(match name {
        "add_entity" => {
            let eid = r.read_varint()?;
            let uuid = r.read_uuid()?;
            let entity_type = r.read_varint()?;
            let x = r.read_f64()?;
            let y = r.read_f64()?;
            let z = r.read_f64()?;
            let pitch = wire_angle(r.read_i8()?);
            let yaw = wire_angle(r.read_i8()?);
            let head_yaw = wire_angle(r.read_i8()?);
            let data = r.read_varint()?;
            let vx = wire_velocity(r.read_i16()?);
            let vy = wire_velocity(r.read_i16()?);
            let vz = wire_velocity(r.read_i16()?);
            PlayEvent::AddEntity {
                eid,
                uuid,
                entity_type,
                x,
                y,
                z,
                pitch,
                yaw,
                head_yaw,
                data,
                vx,
                vy,
                vz,
            }
        }
        "remove_entities" => {
            let count = r.read_nonnegative_varint("negative entity count")?;
            // Each id is at least one VarInt byte.
            if count > r.remaining() {
                return Err(format!(
                    "entity count {count} exceeds {} remaining bytes",
                    r.remaining()
                ));
            }
            let eids = r.read_list(count, count, WireReader::read_varint)?;
            PlayEvent::RemoveEntities { eids }
        }
        "move_entity_pos" => {
            let eid = r.read_varint()?;
            let dx = wire_delta(r.read_i16()?);
            let dy = wire_delta(r.read_i16()?);
            let dz = wire_delta(r.read_i16()?);
            let on_ground = r.read_bool()?;
            PlayEvent::MoveEntityPos {
                eid,
                dx,
                dy,
                dz,
                on_ground,
            }
        }
        "move_entity_pos_rot" => {
            let eid = r.read_varint()?;
            let dx = wire_delta(r.read_i16()?);
            let dy = wire_delta(r.read_i16()?);
            let dz = wire_delta(r.read_i16()?);
            let yaw = wire_angle(r.read_i8()?);
            let pitch = wire_angle(r.read_i8()?);
            let on_ground = r.read_bool()?;
            PlayEvent::MoveEntityPosRot {
                eid,
                dx,
                dy,
                dz,
                yaw,
                pitch,
                on_ground,
            }
        }
        "move_entity_rot" => {
            let eid = r.read_varint()?;
            let yaw = wire_angle(r.read_i8()?);
            let pitch = wire_angle(r.read_i8()?);
            let on_ground = r.read_bool()?;
            PlayEvent::MoveEntityRot {
                eid,
                yaw,
                pitch,
                on_ground,
            }
        }
        "teleport_entity" => {
            let eid = r.read_varint()?;
            let x = r.read_f64()?;
            let y = r.read_f64()?;
            let z = r.read_f64()?;
            let yaw = wire_angle(r.read_i8()?);
            let pitch = wire_angle(r.read_i8()?);
            let on_ground = r.read_bool()?;
            PlayEvent::TeleportEntity {
                eid,
                x,
                y,
                z,
                yaw,
                pitch,
                on_ground,
            }
        }
        "rotate_head" => {
            let eid = r.read_varint()?;
            let head_yaw = wire_angle(r.read_i8()?);
            PlayEvent::RotateHead { eid, head_yaw }
        }
        "set_entity_motion" => {
            let eid = r.read_varint()?;
            let vx = wire_velocity(r.read_i16()?);
            let vy = wire_velocity(r.read_i16()?);
            let vz = wire_velocity(r.read_i16()?);
            PlayEvent::SetEntityMotion { eid, vx, vy, vz }
        }
        "entity_event" => {
            // entity_status writes the entity id as a fixed i32, not a VarInt.
            let eid = r.read_i32()?;
            let status = r.read_i8()?;
            PlayEvent::EntityEvent { eid, status }
        }
        "animate" => PlayEvent::Animate {
            eid: r.read_varint()?,
            animation: r.read_u8()?,
        },
        "hurt_animation" => {
            let eid = r.read_varint()?;
            let yaw = r.read_f32()?;
            PlayEvent::HurtAnimation { eid, yaw }
        }
        "damage_event" => {
            let eid = r.read_varint()?;
            let source_type = r.read_varint()?;
            let source_cause = r.read_varint()?;
            let source_direct = r.read_varint()?;
            let source_position = if r.read_bool()? {
                Some([r.read_f64()?, r.read_f64()?, r.read_f64()?])
            } else {
                None
            };
            PlayEvent::DamageEvent {
                eid,
                source_type,
                source_cause,
                source_direct,
                source_position,
            }
        }
        "set_equipment" => {
            let eid = r.read_varint()?;
            // topBitSetTerminatedArray: each entry is a slot byte (0x80 = more
            // follow) plus a Slot; the entry without 0x80 terminates. Vanilla
            // equipment slots are a small fixed enum, so cap the walk to keep
            // hostile continuation bytes from amplifying into huge vecs.
            let mut entries = Vec::new();
            loop {
                if entries.len() >= 64 {
                    return Err("set_equipment entry count exceeds bound".to_string());
                }
                let byte = r.read_u8()?;
                let slot = byte & 0x7f;
                let item_wire = read_slot_wire_with_error(r, "malformed set_equipment slot")?;
                entries.push(EquipmentEntry { slot, item_wire });
                if byte & 0x80 == 0 {
                    break;
                }
            }
            PlayEvent::SetEquipment { eid, entries }
        }
        "set_entity_data" => {
            let eid = r.read_varint()?;
            PlayEvent::SetEntityData {
                eid,
                raw_entries: r.rest().to_vec(),
            }
        }
        "update_mob_effect" => {
            let eid = r.read_varint()?;
            let effect_id = r.read_varint()?;
            let amplifier = r.read_varint()?;
            let duration = r.read_varint()?;
            let flags = r.read_u8()?;
            PlayEvent::UpdateMobEffect {
                eid,
                effect_id,
                amplifier,
                duration,
                flags,
            }
        }
        "remove_mob_effect" => {
            let eid = r.read_varint()?;
            let effect_id = r.read_varint()?;
            PlayEvent::RemoveMobEffect { eid, effect_id }
        }
        "move_vehicle" => PlayEvent::MoveVehicle {
            x: r.read_f64()?,
            y: r.read_f64()?,
            z: r.read_f64()?,
            yaw: r.read_f32()?,
            pitch: r.read_f32()?,
        },
        "set_passengers" => {
            let vehicle = r.read_varint()?;
            let count = r.read_count(1, "passenger")?;
            let passengers = r.read_list(count, 256, WireReader::read_varint)?;
            PlayEvent::SetPassengers {
                vehicle,
                passengers,
            }
        }
        "set_entity_link" => PlayEvent::SetEntityLink {
            source: r.read_varint()?,
            destination: r.read_varint()?,
        },
        "take_item_entity" => PlayEvent::TakeItemEntity {
            item_entity: r.read_varint()?,
            player: r.read_varint()?,
            amount: r.read_varint()?,
        },
        "update_attributes" => {
            let eid = r.read_varint()?;
            let count = r.read_count(9, "attribute")?;
            let mut attributes = Vec::with_capacity(count.min(128));
            for _ in 0..count {
                let attribute = r.read_varint()?;
                let base = r.read_f64()?;
                let modifier_count = r.read_count(25, "attribute modifier")?;
                let mut modifiers = Vec::with_capacity(modifier_count.min(64));
                for _ in 0..modifier_count {
                    // `AttributeModifier.STREAM_CODEC` (`buu`): `ResourceLocation
                    // id, Double amount, VarInt operation`. `ResourceLocation`'s
                    // stream codec is `STRING_UTF8` (vanilla's 32767-byte cap)
                    // behind its own validator, so an unparsable id fails the
                    // row exactly like the vanilla client throwing out of
                    // `ResourceLocation.read`.
                    let id = r.read_string(MAX_RESOURCE_LOCATION_LEN)?;
                    let id = megu_core::id::ResourceLocation::parse(&id)
                        .map_err(|_| "invalid attribute modifier id".to_string())?
                        .to_string();
                    let amount = r.read_f64()?;
                    let operation = r.read_varint()?;
                    if !(0..=2).contains(&operation) {
                        return Err("invalid attribute modifier operation".into());
                    }
                    modifiers.push(WireAttributeModifier {
                        id,
                        amount,
                        operation,
                    });
                }
                attributes.push(WireAttribute {
                    attribute,
                    base,
                    modifiers,
                });
            }
            PlayEvent::UpdateAttributes { eid, attributes }
        }
        "set_projectile_power" => PlayEvent::SetProjectilePower {
            eid: r.read_varint()?,
            acceleration: r.read_f64()?,
        },
        "player_combat_end" => PlayEvent::PlayerCombatEnd {
            duration: r.read_varint()?,
        },
        "player_combat_enter" => PlayEvent::PlayerCombatEnter,
        "player_combat_kill" => PlayEvent::PlayerCombatKill {
            player_id: r.read_varint()?,
            message_nbt: r.read_nbt_bytes()?,
        },
        _ => return Ok(None),
    }))
}

fn decode_world_play_event(
    name: &str,
    r: &mut WireReader<'_>,
) -> Result<Option<PlayEvent>, String> {
    Ok(Some(match name {
        "set_time" => {
            let world_age = r.read_i64()?;
            let time_of_day = r.read_i64()?;
            PlayEvent::SetTime {
                world_age,
                time_of_day,
            }
        }
        "game_event" => {
            let event = r.read_u8()?;
            let value = r.read_f32()?;
            PlayEvent::GameEvent { event, value }
        }
        "level_event" => {
            let event = r.read_i32()?;
            let pos = r.read_position()?;
            let data = r.read_i32()?;
            let disable_relative_volume = r.read_bool()?;
            PlayEvent::LevelEvent {
                event,
                pos,
                data,
                disable_relative_volume,
            }
        }
        "level_particles" => {
            let long_distance = r.read_bool()?;
            let x = r.read_f64()?;
            let y = r.read_f64()?;
            let z = r.read_f64()?;
            let offset_x = r.read_f32()?;
            let offset_y = r.read_f32()?;
            let offset_z = r.read_f32()?;
            let max_speed = r.read_f32()?;
            let count = r.read_i32()?;
            let particle_id = r.read_varint()?;
            if particle_id < 0 {
                return Err(format!("negative Protocol 767 particle {particle_id}"));
            }
            // The options are the packet's tail, so a Mod particle's payload
            // length is unambiguous here: keep it verbatim under a bound
            // instead of forcing a registration. `>= 109` never fails the
            // packet for being unregistered — only for exceeding the cap.
            if r.remaining() > MAX_LEVEL_PARTICLE_TAIL_BYTES {
                return Err(format!(
                    "level_particles payload is {} bytes, over the {} cap",
                    r.remaining(),
                    MAX_LEVEL_PARTICLE_TAIL_BYTES
                ));
            }
            PlayEvent::LevelParticles {
                particle_id,
                long_distance,
                x,
                y,
                z,
                offset_x,
                offset_y,
                offset_z,
                max_speed,
                count,
                particle_data: r.rest().to_vec(),
            }
        }
        "block_destruction" => {
            let breaker_eid = r.read_varint()?;
            let pos = r.read_position()?;
            let stage = r.read_i8()?;
            PlayEvent::BlockDestruction {
                breaker_eid,
                pos,
                stage,
            }
        }
        "explode" => {
            let x = r.read_f64()?;
            let y = r.read_f64()?;
            let z = r.read_f64()?;
            let power = r.read_f32()?;
            let record_count = r.read_nonnegative_varint("negative explosion record count")?;
            if record_count > MAX_EXPLOSION_RECORDS || record_count > r.remaining() / 3 {
                return Err(format!(
                    "explosion record count {record_count} exceeds {} remaining bytes",
                    r.remaining()
                ));
            }
            let mut records = Vec::with_capacity(record_count);
            for _ in 0..record_count {
                records.push([r.read_i8()?, r.read_i8()?, r.read_i8()?]);
            }
            let knockback = [r.read_f32()?, r.read_f32()?, r.read_f32()?];
            let block_interaction = r.read_varint()?;
            // `ParticleOptions` ids: vanilla only ever sends payload-free
            // emitters in this packet (`poof`, `explosion`,
            // `explosion_emitter`, `gust*`), so each id is a bare varint.
            let small_particle_id = r.read_varint()?;
            let large_particle_id = r.read_varint()?;
            let (sound_name, sound_id) = decode_explosion_sound(r);
            PlayEvent::Explosion {
                x,
                y,
                z,
                power,
                records,
                knockback,
                block_interaction,
                small_particle_id,
                large_particle_id,
                sound_name,
                sound_id,
            }
        }
        "block_entity_data" => {
            let pos = r.read_position()?;
            let kind = r.read_varint()?;
            // anonOptionalNbt: a leading 0x00 tag byte means absent; any other
            // byte is the NBT tag type and the value follows.
            let nbt_bytes = r.read_nbt_or_empty()?;
            PlayEvent::BlockEntityData {
                pos,
                kind,
                nbt_bytes,
            }
        }
        "block_event" => PlayEvent::BlockEvent {
            pos: r.read_position()?,
            action: r.read_u8()?,
            parameter: r.read_u8()?,
            block_type: r.read_varint()?,
        },
        "block_changed_ack" => PlayEvent::BlockChangedAck(r.read_varint()?),
        "tag_query" => {
            let transaction_id = r.read_varint()?;
            let nbt_bytes = r.read_nbt_or_empty()?;
            PlayEvent::TagQuery {
                transaction_id,
                nbt_bytes,
            }
        }
        "set_default_spawn_position" => PlayEvent::SetDefaultSpawnPosition {
            pos: r.read_position()?,
            angle: r.read_f32()?,
        },
        "initialize_border" => PlayEvent::InitializeBorder {
            x: r.read_f64()?,
            z: r.read_f64()?,
            old_diameter: r.read_f64()?,
            new_diameter: r.read_f64()?,
            lerp_ms: r.read_varlong()?,
            portal_boundary: r.read_varint()?,
            warning_blocks: r.read_varint()?,
            warning_time: r.read_varint()?,
        },
        "set_border_center" => PlayEvent::SetBorderCenter {
            x: r.read_f64()?,
            z: r.read_f64()?,
        },
        "set_border_size" => PlayEvent::SetBorderSize {
            diameter: r.read_f64()?,
        },
        "set_border_lerp_size" => PlayEvent::SetBorderLerpSize {
            old_diameter: r.read_f64()?,
            new_diameter: r.read_f64()?,
            lerp_ms: r.read_varlong()?,
        },
        "set_border_warning_delay" => PlayEvent::SetBorderWarningDelay {
            warning_time: r.read_varint()?,
        },
        "set_border_warning_distance" => PlayEvent::SetBorderWarningDistance {
            warning_blocks: r.read_varint()?,
        },
        "set_chunk_cache_radius" => PlayEvent::SetChunkCacheRadius(r.read_varint()?),
        "set_simulation_distance" => PlayEvent::SetSimulationDistance(r.read_varint()?),
        "ticking_state" => PlayEvent::TickingState {
            tick_rate: r.read_f32()?,
            frozen: r.read_bool()?,
        },
        "ticking_step" => {
            let steps = r.read_varint()?;
            if steps < 0 {
                return Err("negative ticking step count".into());
            }
            PlayEvent::TickingStep { steps }
        }
        "change_difficulty" => PlayEvent::ChangeDifficulty {
            difficulty: r.read_u8()?,
            locked: r.read_bool()?,
        },
        "chunks_biomes" => {
            // Each entry is at least nine bytes (8-byte packed pos + a
            // one-byte data length).
            let count = r.read_count(9, "chunk")?;
            let mut chunks = Vec::with_capacity(count.min(256));
            for _ in 0..count {
                // ChunkPos wire order is Z then X (big-endian i64 layout).
                let cz = r.read_i32()?;
                let cx = r.read_i32()?;
                let data = r.read_byte_array("negative biome data length")?;
                chunks.push(ChunkBiomeData { cx, cz, data });
            }
            PlayEvent::ChunksBiomes { chunks }
        }
        _ => return Ok(None),
    }))
}

fn decode_container_play_event(
    name: &str,
    r: &mut WireReader<'_>,
) -> Result<Option<PlayEvent>, String> {
    Ok(Some(match name {
        "open_screen" => {
            let window_id = r.read_varint()?;
            let menu_type = r.read_varint()?;
            let title_nbt = r.read_nbt_bytes()?;
            PlayEvent::OpenScreen {
                window_id,
                menu_type,
                title_nbt,
            }
        }
        "container_set_content" => {
            let window_id = r.read_u8()?;
            let state_id = r.read_varint()?;
            let slot_count = r.read_varint()?;
            PlayEvent::ContainerSetContent {
                window_id,
                state_id,
                slot_count,
                raw_payload: r.rest().to_vec(),
            }
        }
        "container_set_slot" => {
            let window_id = r.read_u8()?;
            let state_id = r.read_varint()?;
            let slot = r.read_i16()?;
            PlayEvent::ContainerSetSlot {
                window_id,
                state_id,
                slot,
                raw_item: r.rest().to_vec(),
            }
        }
        "container_set_data" => {
            let window_id = r.read_u8()?;
            let property = r.read_i16()?;
            let value = r.read_i16()?;
            PlayEvent::ContainerSetData {
                window_id,
                property,
                value,
            }
        }
        "container_close" => {
            let window_id = r.read_u8()?;
            PlayEvent::ContainerClose { window_id }
        }
        "horse_screen_open" => PlayEvent::HorseScreenOpen {
            window_id: r.read_u8()?,
            slots: r.read_varint()?,
            entity_id: r.read_i32()?,
        },
        "merchant_offers" => {
            let window_id = r.read_varint()?;
            // Each offer needs at least ~30 bytes (two costs + slot + two
            // flags + six i32 fields); reject impossible counts up front.
            let count = r.read_count(30, "trade")?;
            let mut offers = Vec::with_capacity(count.min(64));
            for _ in 0..count {
                let cost_a = read_merchant_item_cost(r)?;
                let result_slot_wire = read_slot_wire(r)?;
                let cost_b = r.read_optional(read_merchant_item_cost)?;
                let disabled = r.read_bool()?;
                let uses = r.read_i32()?;
                let max_uses = r.read_i32()?;
                let xp = r.read_i32()?;
                let special_price = r.read_i32()?;
                let price_multiplier = r.read_f32()?;
                let demand = r.read_i32()?;
                offers.push(MerchantOfferEntry {
                    cost_a,
                    result_slot_wire,
                    cost_b,
                    disabled,
                    uses,
                    max_uses,
                    xp,
                    special_price,
                    price_multiplier,
                    demand,
                });
            }
            let villager_level = r.read_varint()?;
            let villager_xp = r.read_varint()?;
            let show_progress = r.read_bool()?;
            let can_restock = r.read_bool()?;
            PlayEvent::MerchantOffers {
                window_id,
                offers,
                villager_level,
                villager_xp,
                show_progress,
                can_restock,
            }
        }
        "place_ghost_recipe" => PlayEvent::PlaceGhostRecipe {
            window_id: r.read_u8()?,
            recipe: r.read_string(32767)?,
        },
        "open_book" => {
            let hand = r.read_varint()?;
            if !(0..=1).contains(&hand) {
                return Err("invalid hand in open_book".into());
            }
            PlayEvent::OpenBook { hand: hand as u8 }
        }
        "open_sign_editor" => PlayEvent::OpenSignEditor {
            pos: r.read_position()?,
            front_side: r.read_bool()?,
        },
        "set_carried_item" => PlayEvent::SetCarriedItem(i16::from(r.read_i8()?)),
        "cooldown" => PlayEvent::Cooldown {
            item: r.read_varint()?,
            ticks: r.read_varint()?,
        },
        _ => return Ok(None),
    }))
}

fn decode_player_play_event(
    name: &str,
    r: &mut WireReader<'_>,
) -> Result<Option<PlayEvent>, String> {
    Ok(Some(match name {
        "set_experience" => {
            let bar = r.read_f32()?;
            let level = r.read_varint()?;
            let total = r.read_varint()?;
            PlayEvent::SetExperience { bar, level, total }
        }
        "player_abilities" => PlayEvent::PlayerAbilities {
            flags: r.read_u8()?,
            flying_speed: r.read_f32()?,
            walking_speed: r.read_f32()?,
        },
        "set_camera" => PlayEvent::SetCamera {
            eid: r.read_varint()?,
        },
        "player_look_at" => {
            let anchor = r.read_varint()?;
            if !(0..=1).contains(&anchor) {
                return Err("invalid look-at anchor".into());
            }
            let target = [r.read_f64()?, r.read_f64()?, r.read_f64()?];
            let entity = if r.read_bool()? {
                let entity_id = r.read_varint()?;
                let entity_anchor = r.read_varint()?;
                if !(0..=1).contains(&entity_anchor) {
                    return Err("invalid entity look-at anchor".into());
                }
                Some((entity_id, entity_anchor))
            } else {
                None
            };
            PlayEvent::PlayerLookAt {
                anchor,
                target,
                entity,
            }
        }
        "player_info_remove" => PlayEvent::PlayerInfoRemove {
            uuids: read_uuid_list(r)?,
        },
        "player_info_update" => {
            let actions = r.read_u8()?;
            let count = r.read_varint()?;
            if !(0..=1024).contains(&count) {
                return Err(format!(
                    "player_info_update entry count {count} out of range"
                ));
            }
            let mut entries = Vec::with_capacity(count as usize & 0xff);
            for _ in 0..count {
                let uuid = r.read_uuid()?;
                let mut entry = PlayerInfoUpdateEntry {
                    uuid,
                    name: None,
                    properties: Vec::new(),
                    chat_session: None,
                    game_mode: None,
                    listed: None,
                    latency: None,
                    display_name_nbt: None,
                };
                if actions & 0x01 != 0 {
                    entry.name = Some(r.read_string(16)?);
                    let props = r.read_varint()?;
                    if !(0..=16).contains(&props) {
                        return Err(format!("player_info property count {props} out of range"));
                    }
                    for _ in 0..props {
                        let pname = r.read_string(64)?;
                        let pvalue = r.read_string(32767)?;
                        let sig = r.read_optional(|r| r.read_string(1024))?;
                        entry.properties.push((pname, pvalue, sig));
                    }
                }
                if actions & 0x02 != 0 && r.read_bool()? {
                    entry.chat_session = Some(read_chat_session_wire(r)?);
                }
                if actions & 0x04 != 0 {
                    entry.game_mode = Some(r.read_varint()?);
                }
                if actions & 0x08 != 0 {
                    entry.listed = Some(r.read_bool()?);
                }
                if actions & 0x10 != 0 {
                    entry.latency = Some(r.read_varint()?);
                }
                if actions & 0x20 != 0 && r.read_bool()? {
                    entry.display_name_nbt = Some(r.read_nbt_bytes()?);
                }
                entries.push(entry);
            }
            PlayEvent::PlayerInfo { actions, entries }
        }
        "update_advancements" => {
            let reset = r.read_bool()?;
            // Each entry needs at least a key string, two option flags, a
            // requirements count and the telemetry byte.
            let count = r.read_count(5, "advancement")?;
            let advancements = r.read_list(count, 64, read_wire_advancement)?;
            let nremoved = r.read_count(1, "removed")?;
            let removed = r.read_list(nremoved, 64, |r| r.read_string(32767))?;
            let nprogress = r.read_count(2, "progress")?;
            let mut progress = Vec::with_capacity(nprogress.min(64));
            for _ in 0..nprogress {
                let key = r.read_string(32767)?;
                let ncrit = r.read_count(1, "criterion")?;
                let mut criteria = Vec::with_capacity(ncrit.min(64));
                for _ in 0..ncrit {
                    let criterion = r.read_string(32767)?;
                    let achieved = r.read_optional(WireReader::read_i64)?;
                    criteria.push((criterion, achieved));
                }
                progress.push(WireAdvancementProgress { key, criteria });
            }
            PlayEvent::UpdateAdvancements {
                reset,
                advancements,
                removed,
                progress,
            }
        }
        "select_advancements_tab" => PlayEvent::SelectAdvancementsTab {
            tab: r.read_optional(|r| r.read_string(256))?,
        },
        "award_stats" => {
            // Each entry is three varints — at least three bytes.
            let count = r.read_count(3, "stat")?;
            let mut entries = Vec::with_capacity(count.min(256));
            for _ in 0..count {
                entries.push(AwardStatEntry {
                    category: r.read_varint()?,
                    statistic: r.read_varint()?,
                    value: r.read_varint()?,
                });
            }
            PlayEvent::AwardStats { entries }
        }
        _ => return Ok(None),
    }))
}

fn decode_hud_play_event(name: &str, r: &mut WireReader<'_>) -> Result<Option<PlayEvent>, String> {
    Ok(Some(match name {
        "set_action_bar_text" => PlayEvent::SetActionBarText {
            nbt_bytes: r.read_nbt_bytes()?,
        },
        "set_title_text" => PlayEvent::SetTitleText {
            nbt_bytes: r.read_nbt_bytes()?,
        },
        "set_subtitle_text" => PlayEvent::SetSubtitleText {
            nbt_bytes: r.read_nbt_bytes()?,
        },
        "set_titles_animation" => PlayEvent::SetTitle {
            fade_in: r.read_i32()?,
            stay: r.read_i32()?,
            fade_out: r.read_i32()?,
        },
        "clear_titles" => PlayEvent::ClearTitles,
        "boss_event" => {
            let uuid = r.read_uuid()?;
            let action = r.read_varint()?;
            PlayEvent::BossEvent {
                uuid,
                action,
                raw_payload: r.rest().to_vec(),
            }
        }
        "tab_list" => PlayEvent::TabList {
            header_nbt: r.read_nbt_bytes()?,
            footer_nbt: r.read_nbt_bytes()?,
        },
        "set_objective" => {
            let objective = r.read_string(16)?;
            let mode = r.read_i8()?;
            let (display_name_nbt, render_type, number_format_kind, number_format_nbt) =
                if mode == 0 || mode == 2 {
                    let display = r.read_nbt_bytes()?;
                    let render = r.read_varint()?;
                    let (kind, nbt) = if r.read_bool()? {
                        let kind = r.read_varint()?;
                        let nbt = if kind == 1 || kind == 2 {
                            Some(r.read_nbt_bytes()?)
                        } else {
                            None
                        };
                        (Some(kind), nbt)
                    } else {
                        (None, None)
                    };
                    (Some(display), Some(render), kind, nbt)
                } else {
                    (None, None, None, None)
                };
            PlayEvent::SetObjective {
                objective,
                mode,
                display_name_nbt,
                render_type,
                number_format_kind,
                number_format_nbt,
            }
        }
        "set_score" => {
            let owner = r.read_string(32767)?;
            let objective = r.read_string(32767)?;
            let value = r.read_varint()?;
            let display_nbt = r.read_optional(WireReader::read_nbt_bytes)?;
            let number_format_kind = if r.read_bool()? {
                let kind = r.read_varint()?;
                if kind == 1 || kind == 2 {
                    let _ = read_nbt_raw(r)?;
                }
                Some(kind)
            } else {
                None
            };
            PlayEvent::SetScore {
                owner,
                objective,
                value,
                display_nbt,
                number_format_kind,
            }
        }
        "set_display_objective" => PlayEvent::SetDisplayObjective {
            slot: r.read_varint()?,
            objective: r.read_string(16)?,
        },
        "reset_score" => {
            let owner = r.read_string(32767)?;
            let objective = r.read_optional(|r| r.read_string(32767))?;
            PlayEvent::ResetScore { owner, objective }
        }
        "set_player_team" => {
            let name = r.read_string(32767)?;
            let mode = r.read_u8()?;
            if mode > 4 {
                return Err("invalid team mode".into());
            }
            let info = if mode == 0 || mode == 2 {
                Some(Box::new(PlayerTeamInfo {
                    display_name_nbt: r.read_nbt_bytes()?,
                    friendly_flags: r.read_u8()?,
                    nametag_visibility: r.read_string(64)?,
                    collision_rule: r.read_string(64)?,
                    color: r.read_varint()?,
                    prefix_nbt: r.read_nbt_bytes()?,
                    suffix_nbt: r.read_nbt_bytes()?,
                }))
            } else {
                None
            };
            let entities = if matches!(mode, 0 | 3 | 4) {
                // Each entity entry is at least a one-byte length prefix.
                let count = r.read_count(1, "entity")?;
                r.read_list(count, 64, |r| r.read_string(32767))?
            } else {
                Vec::new()
            };
            PlayEvent::SetPlayerTeam {
                name,
                mode,
                info,
                entities,
            }
        }
        "map_item_data" => {
            let map_id = r.read_varint()?;
            let scale = r.read_i8()?;
            let locked = r.read_bool()?;
            let icons = if r.read_bool()? {
                // Each icon is at least five bytes (type, x, z, direction,
                // name flag).
                let count = r.read_count(5, "icon")?;
                let mut list = Vec::with_capacity(count.min(64));
                for _ in 0..count {
                    let kind = r.read_varint()?;
                    let x = r.read_i8()?;
                    let z = r.read_i8()?;
                    let direction = r.read_u8()?;
                    let name_nbt = r.read_optional(WireReader::read_nbt_bytes)?;
                    list.push(MapItemIcon {
                        kind,
                        x,
                        z,
                        direction,
                        name_nbt,
                    });
                }
                Some(list)
            } else {
                None
            };
            let columns = r.read_u8()?;
            let (rows, x, y, colors) = if columns == 0 {
                (0, 0, 0, Vec::new())
            } else {
                let rows = r.read_u8()?;
                let x = r.read_u8()?;
                let y = r.read_u8()?;
                let len = r.read_nonnegative_varint("negative color count")?;
                // Vanilla always sends exactly columns * rows pixels.
                if len != usize::from(columns) * usize::from(rows) {
                    return Err("map color count mismatch".into());
                }
                let colors = r.take(len)?.to_vec();
                (rows, x, y, colors)
            };
            PlayEvent::MapItemData {
                map_id,
                scale,
                locked,
                icons,
                columns,
                rows,
                x,
                y,
                colors,
            }
        }
        _ => return Ok(None),
    }))
}

fn decode_chat_play_event(name: &str, r: &mut WireReader<'_>) -> Result<Option<PlayEvent>, String> {
    Ok(Some(match name {
        "command_suggestions" => {
            let transaction_id = r.read_varint()?;
            let start = r.read_varint()?;
            let length = r.read_varint()?;
            let count = r.read_count(2, "command suggestion")?;
            let mut matches = Vec::with_capacity(count.min(1024));
            for _ in 0..count {
                let text = r.read_string(32767)?;
                let tooltip_nbt = r.read_optional(WireReader::read_nbt_bytes)?;
                matches.push(WireSuggestion { text, tooltip_nbt });
            }
            PlayEvent::CommandSuggestions {
                transaction_id,
                start,
                length,
                matches,
            }
        }
        "custom_chat_completions" => {
            let action = r.read_varint()?;
            if !(0..=2).contains(&action) {
                return Err("invalid chat completions action".into());
            }
            let count = r.read_count(1, "chat completion")?;
            let entries = r.read_list(count, 1024, |r| r.read_string(32767))?;
            PlayEvent::ChatCompletions { action, entries }
        }
        "reset_chat" => PlayEvent::ResetChat,
        "delete_chat" => {
            let encoded_index = r.read_varint()?;
            if encoded_index < 0 {
                return Err("negative delete-chat index".into());
            }
            if encoded_index == 0 {
                let signature = r.read_array()?;
                PlayEvent::DeleteChat {
                    message_index: None,
                    signature: Some(signature),
                }
            } else {
                PlayEvent::DeleteChat {
                    message_index: Some(encoded_index - 1),
                    signature: None,
                }
            }
        }
        "disguised_chat" => {
            let nbt_bytes = r.read_nbt_bytes()?;
            let text = WireReader::new(&nbt_bytes)
                .read_nbt()
                .map(|v| v.extract_text())
                .unwrap_or_default();
            let _chat_type = r.read_varint()?;
            let _sender_name = read_nbt_raw(r)?;
            if r.read_bool()? {
                let _target_name = read_nbt_raw(r)?;
            }
            PlayEvent::DisguisedChat { text, nbt_bytes }
        }
        "player_chat" => {
            let sender = r.read_uuid()?;
            let index = r.read_varint()?;
            let signature = if r.read_bool()? {
                Some(r.read_array()?)
            } else {
                None
            };
            let message = r.read_string(32767)?;
            let _timestamp = r.read_i64()?;
            let _salt = r.read_i64()?;
            let _last_seen_offset = r.read_varint()?;
            r.take(3)?; // fixed 20-bit acknowledgement bitset
            if r.read_bool()? {
                let _unsigned_content = read_nbt_raw(r)?;
            }
            let filter_type = r.read_varint()?;
            match filter_type {
                0 | 1 => {}
                2 => {
                    let _filter = r.read_bitset(64)?;
                }
                _ => return Err("invalid chat filter type".into()),
            }
            let _chat_type = r.read_varint()?;
            let sender_name = read_nbt_raw(r)?;
            let mut nbt_bytes = sender_name.to_vec();
            if r.read_bool()? {
                nbt_bytes.extend_from_slice(read_nbt_raw(r)?);
            }
            PlayEvent::PlayerChat {
                sender,
                index,
                signature,
                text: message,
                nbt_bytes,
            }
        }
        _ => return Ok(None),
    }))
}

fn decode_session_play_event(
    name: &str,
    r: &mut WireReader<'_>,
) -> Result<Option<PlayEvent>, String> {
    Ok(Some(match name {
        "ping" => PlayEvent::Ping(r.read_i32()?),
        "pong_response" => PlayEvent::PongResponse { id: r.read_i64()? },
        "cookie_request" => PlayEvent::CookieRequest(r.read_string(32767)?),
        "store_cookie" => {
            let key = r.read_string(MAX_RESOURCE_LOCATION_LEN)?;
            PlayEvent::StoreCookie {
                key,
                payload: read_cookie_payload(r)?,
            }
        }
        "custom_report_details" => PlayEvent::CustomReportDetails(read_custom_report_details(r)?),
        "server_links" => PlayEvent::ServerLinks(read_server_links(r)?),
        "server_data" => {
            let motd_nbt = r.read_nbt_bytes()?;
            let icon = r.read_optional(|r| r.read_byte_array("negative icon length"))?;
            PlayEvent::ServerData { motd_nbt, icon }
        }
        "resource_pack_pop" => PlayEvent::ResourcePackPop {
            uuid: r.read_optional(WireReader::read_uuid)?,
        },
        "resource_pack_push" => {
            let offer = read_resource_pack_offer(r)?;
            PlayEvent::ResourcePackPush {
                uuid: offer.uuid,
                url: offer.url,
                hash: offer.hash,
                forced: offer.forced,
                prompt_nbt: offer.prompt_nbt,
            }
        }
        "transfer" => PlayEvent::Transfer {
            host: r.read_string(255)?,
            port: r.read_varint()?,
        },
        _ => return Ok(None),
    }))
}

/// Keep the session ID, expiry and both key/signature blobs exactly as sent.
fn read_chat_session_wire(r: &mut WireReader<'_>) -> Result<Vec<u8>, String> {
    let start = r.pos;
    r.read_uuid()?;
    r.read_i64()?;
    for length_error in [
        "player_info key blob out of range",
        "player_info signature blob out of range",
    ] {
        let len = r.read_varint()?;
        if !(0..=4096).contains(&len) {
            return Err(length_error.into());
        }
        // Preserve the single-byte truncation diagnostic for incomplete blobs.
        for _ in 0..len {
            r.read_u8()?;
        }
    }
    Ok(r.data[start..r.pos].to_vec())
}

// ---------------------------------------------------------------------------
// Serverbound (C2S) gameplay encoder helpers
// ---------------------------------------------------------------------------
//
// Each helper returns `(packet_name, payload)`: the canonical 767 packet name
// that `megu_proto`'s table resolves to the version-correct packet id at
// send time (via `ProtocolClient::send_named` / `c2s_id`), plus the encoded
// body. Names come from the Protocol 767 table — never hardcoded ids.

/// `swing` — arm swing animation. `hand`: 0 = main hand, 1 = off hand.
pub fn encode_swing(hand: i32) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(6);
    write_varint(&mut p, hand);
    ("swing", p)
}

/// `use_item_on` — use item on a block face. `face` is the direction id
/// (0..=5); `cursor` is the hit position inside the block (`[x, y, z]`,
/// 0..=1 each); `sequence` is the acknowledged-use sequence.
pub fn encode_use_item_on(
    hand: i32,
    pos: [i32; 3],
    face: i32,
    cursor: [f32; 3],
    inside: bool,
    sequence: i32,
) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(32);
    write_varint(&mut p, hand);
    p.extend_from_slice(&pack_position(pos).to_be_bytes());
    write_varint(&mut p, face);
    p.extend_from_slice(&cursor[0].to_be_bytes());
    p.extend_from_slice(&cursor[1].to_be_bytes());
    p.extend_from_slice(&cursor[2].to_be_bytes());
    p.push(u8::from(inside));
    write_varint(&mut p, sequence);
    ("use_item_on", p)
}

/// `client_command` — the play-phase server-bound command the death
/// screen rides on (C2S `0x09` on 767): action `0` = `PERFORM_RESPAWN`,
/// action `1` = `REQUEST_STATS`. The body is a single VarInt action.
pub fn encode_client_command(action: i32) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(5);
    write_varint(&mut p, action);
    ("client_command", p)
}

/// `use_item` — use item in air. `yaw`/`pitch` are the player look angles.
pub fn encode_use_item(hand: i32, sequence: i32, yaw: f32, pitch: f32) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(15);
    write_varint(&mut p, hand);
    write_varint(&mut p, sequence);
    p.extend_from_slice(&yaw.to_be_bytes());
    p.extend_from_slice(&pitch.to_be_bytes());
    ("use_item", p)
}

/// `player_action` — start/abort/finish digging or item use at `pos` on `face`
/// (wire i8). `status` is the player-action id (0 = start digging, ...).
pub fn encode_player_action(
    status: i32,
    pos: [i32; 3],
    face: i8,
    sequence: i32,
) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(18);
    write_varint(&mut p, status);
    p.extend_from_slice(&pack_position(pos).to_be_bytes());
    p.push(face as u8);
    write_varint(&mut p, sequence);
    ("player_action", p)
}

/// `player_action` status 5 — release the currently used item.
pub fn encode_release_use_item() -> (&'static str, Vec<u8>) {
    encode_player_action(5, [0; 3], 0, 0)
}

/// `pick_item` — pick-block / pick-entity-from-hotbar slot request.
pub fn encode_pick_item(slot: i32) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(5);
    write_varint(&mut p, slot);
    ("pick_item", p)
}

/// `move_vehicle` — client-controlled vehicle pose.
pub fn encode_move_vehicle(
    x: f64,
    y: f64,
    z: f64,
    yaw: f32,
    pitch: f32,
) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(28);
    p.extend_from_slice(&x.to_be_bytes());
    p.extend_from_slice(&y.to_be_bytes());
    p.extend_from_slice(&z.to_be_bytes());
    p.extend_from_slice(&yaw.to_be_bytes());
    p.extend_from_slice(&pitch.to_be_bytes());
    ("move_vehicle", p)
}

/// `paddle_boat` — the two paddle state booleans.
pub fn encode_paddle_boat(left: bool, right: bool) -> (&'static str, Vec<u8>) {
    ("paddle_boat", vec![u8::from(left), u8::from(right)])
}

/// `set_creative_mode_slot` — slot index followed by the Protocol 767 Slot.
pub fn encode_set_creative_mode_slot(
    slot: i16,
    item_id: i32,
    count: i32,
) -> (&'static str, Vec<u8>) {
    let mut p = slot.to_be_bytes().to_vec();
    p.extend_from_slice(&encode_slot_stack(item_id, count));
    ("set_creative_mode_slot", p)
}

/// `interact` with `mouse` = 1 — attack the target entity.
pub fn encode_interact_attack(target: i32, sneaking: bool) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(8);
    write_varint(&mut p, target);
    write_varint(&mut p, 1); // mouse: attack
    p.push(u8::from(sneaking));
    ("interact", p)
}

/// `interact` with `mouse` = 0 — interact (right-click) the target entity
/// with `hand`.
pub fn encode_interact_use(target: i32, hand: i32, sneaking: bool) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(9);
    write_varint(&mut p, target);
    write_varint(&mut p, 0); // mouse: interact
    write_varint(&mut p, hand);
    p.push(u8::from(sneaking));
    ("interact", p)
}

/// `interact` with `mouse` = 2 — interact-at the target entity at the
/// exact crosshair hit position `at` (absolute world coordinates) with
/// `hand`.
pub fn encode_interact_at(
    target: i32,
    at: [f32; 3],
    hand: i32,
    sneaking: bool,
) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(21);
    write_varint(&mut p, target);
    write_varint(&mut p, 2); // mouse: interact_at
    p.extend_from_slice(&at[0].to_be_bytes());
    p.extend_from_slice(&at[1].to_be_bytes());
    p.extend_from_slice(&at[2].to_be_bytes());
    write_varint(&mut p, hand);
    p.push(u8::from(sneaking));
    ("interact", p)
}

/// Unified `interact` encoder: `action` 0 = interact (right-click,
/// `hand`), 1 = attack, 2 = interact-at (`at` = absolute hit position,
/// `hand`). Actions 1/2 keep `hand`/`at` unused per the vanilla layout.
pub fn encode_interact(
    target: i32,
    action: i32,
    at: Option<[f32; 3]>,
    hand: i32,
    sneaking: bool,
) -> (&'static str, Vec<u8>) {
    match action {
        1 => encode_interact_attack(target, sneaking),
        2 => encode_interact_at(target, at.unwrap_or([0.0; 3]), hand, sneaking),
        _ => encode_interact_use(target, hand, sneaking),
    }
}

/// `set_carried_item` — held hotbar slot (0..=8) echo so the server can
/// attribute dig/attack/use packets to the right stack.
pub fn encode_set_carried_item(slot: i32) -> (&'static str, Vec<u8>) {
    ("set_carried_item", (slot as i16).to_be_bytes().to_vec())
}

/// `player_command` — entity action ids (vanilla
/// `ServerboundPlayerCommandPacket`): 0 start-sneak, 1 stop-sneak,
/// 2 leave-bed, 3 start-sprint, 4 stop-sprint, 5 start-horse-jump,
/// 6 stop-horse-jump, 7 open-vehicle-inventory, 8 start-flying-elytra.
/// `jump_boost` rides the horse-jump actions (`0` elsewhere).
pub fn encode_player_command(
    entity_id: i32,
    action: i32,
    jump_boost: i32,
) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(15);
    write_varint(&mut p, entity_id);
    write_varint(&mut p, action);
    write_varint(&mut p, jump_boost);
    ("player_command", p)
}

/// Encode one minimal `Slot` payload for [`encode_container_click`]: an empty
/// slot (`count = 0`) or a component-free stack (`count`, `item_id`).
pub fn encode_slot_stack(item_id: i32, count: i32) -> Vec<u8> {
    let mut p = Vec::with_capacity(8);
    write_varint(&mut p, count);
    if count > 0 {
        write_varint(&mut p, item_id);
        write_varint(&mut p, 0); // added components
        write_varint(&mut p, 0); // removed components
    }
    p
}

/// Encode the exact added and removed component patch for a Protocol 767
/// stack. A caller may change the count after decoding without dropping the
/// component payloads or relying on item defaults for removed components.
pub fn encode_item_stack_components(stack: &ItemStackComponents) -> Result<Vec<u8>, String> {
    if stack.count == 0 {
        return Ok(vec![0]);
    }
    if !(1..=127).contains(&stack.count) || stack.item_id < 0 {
        return Err("invalid item stack count or ID".to_string());
    }
    if stack.added.len() > 128 || stack.removed.len() > 128 {
        return Err("item stack component count exceeds 128".to_string());
    }

    let mut out = Vec::new();
    write_varint(&mut out, stack.count);
    write_varint(&mut out, stack.item_id);
    write_varint(&mut out, stack.added.len() as i32);
    write_varint(&mut out, stack.removed.len() as i32);
    for patch in &stack.added {
        let id = i64::from(patch.type_id);
        let mut end = 0;
        if !(0..SLOT_COMPONENT_TYPE_COUNT).contains(&id)
            || slot_component(&patch.data, &mut end, id).is_none()
            || end != patch.data.len()
        {
            return Err(format!("invalid item stack component payload for ID {id}"));
        }
        write_varint(&mut out, patch.type_id);
        out.extend_from_slice(&patch.data);
    }
    for &id in &stack.removed {
        if !(0..SLOT_COMPONENT_TYPE_COUNT).contains(&i64::from(id)) {
            return Err(format!("invalid removed item stack component ID {id}"));
        }
        write_varint(&mut out, id);
    }
    Ok(out)
}

const MAX_CLICK_CHANGED_SLOTS: usize = 128;

/// `container_click` — inventory/menu click. `changed_slots` pairs a window
/// slot index (i16) with its raw `Slot` wire bytes (see [`encode_slot_stack`]
/// for simple stacks); `cursor_item` is the carried-item `Slot` payload.
/// An oversized prediction is omitted in full so the server can reconcile
/// the changes. The connection-level sender rejects oversized predictions.
pub fn encode_container_click(
    window_id: u8,
    state_id: i32,
    slot: i16,
    mouse_button: i8,
    mode: i32,
    changed_slots: &[(i16, &[u8])],
    cursor_item: &[u8],
) -> (&'static str, Vec<u8>) {
    let changed_slots = if changed_slots.len() <= MAX_CLICK_CHANGED_SLOTS {
        changed_slots
    } else {
        &[]
    };
    let mut p = Vec::with_capacity(64);
    p.push(window_id);
    write_varint(&mut p, state_id);
    p.extend_from_slice(&slot.to_be_bytes());
    p.push(mouse_button as u8);
    write_varint(&mut p, mode);
    write_varint(&mut p, changed_slots.len() as i32);
    for (location, item) in changed_slots {
        p.extend_from_slice(&location.to_be_bytes());
        p.extend_from_slice(item);
    }
    p.extend_from_slice(cursor_item);
    ("container_click", p)
}

/// `container_button_click` (a.k.a. `enchant_item`) — enchant-table-style
/// button press. Both fields are VarInts: Vanilla 1.21.1
/// `ServerboundContainerButtonClickPacket` composites
/// `ByteBufCodecs.VAR_INT` (container id) with `ByteBufCodecs.VAR_INT`
/// (button id), and `containerId` is a plain `int`, so an id above 127 needs
/// the two-byte form.
pub fn encode_container_button_click(container_id: i32, button_id: i32) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(10);
    write_varint(&mut p, container_id);
    write_varint(&mut p, button_id);
    ("container_button_click", p)
}

/// `container_close` — close the open container window.
pub fn encode_container_close(window_id: u8) -> (&'static str, Vec<u8>) {
    ("container_close", vec![window_id])
}

/// `chat_command` — unsigned chat command (no leading `/`).
pub fn encode_chat_command(command: &str) -> (&'static str, Vec<u8>) {
    let mut p = Vec::new();
    write_string(&mut p, command);
    ("chat_command", p)
}

/// `command_suggestion` — play-phase tab-completion request: a
/// monotonically increasing `transaction_id` plus the full input text
/// (vanilla sends the buffer verbatim, `/` included).
pub fn encode_command_suggestion(transaction_id: i32, text: &str) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(8 + text.len());
    write_varint(&mut p, transaction_id);
    write_string(&mut p, text);
    ("command_suggestion", p)
}

/// `chat` — unsigned chat message. Produces the unsigned envelope: message,
/// client timestamp (unix millis), zero salt, no signature, offset 0, and an
/// empty acknowledged bitset. Servers that require signed chat will reject
/// this form; signed envelopes need the session's signature chain.
pub fn encode_chat_message(message: &str) -> (&'static str, Vec<u8>) {
    let timestamp_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let mut p = Vec::with_capacity(64 + message.len());
    write_string(&mut p, message);
    p.extend_from_slice(&timestamp_ms.to_be_bytes());
    p.extend_from_slice(&0i64.to_be_bytes()); // salt
    p.push(0); // signature: absent
    write_varint(&mut p, 0); // offset / last seen index
    p.extend_from_slice(&[0, 0, 0]); // acknowledged bitset
    ("chat", p)
}

/// `ping_request` — play-phase latency probe; the server mirrors the i64
/// back on `pong_response` (S2C 0x36).
pub fn encode_ping_request(id: i64) -> (&'static str, Vec<u8>) {
    ("ping_request", id.to_be_bytes().to_vec())
}

/// `pong` — answers the clientbound play `ping` (S2C 0x35) with its i32 id.
pub fn encode_pong(id: i32) -> (&'static str, Vec<u8>) {
    ("pong", id.to_be_bytes().to_vec())
}

/// `player_abilities` — flags byte (bit 0x02 flying); vanilla 767 carries
/// only the flags byte on this packet.
pub fn encode_player_abilities(flags: u8) -> (&'static str, Vec<u8>) {
    ("player_abilities", vec![flags])
}

/// `resource_pack` action code: the pack's contents were applied.
pub const RESOURCE_PACK_SUCCESSFULLY_LOADED: i32 = 0;
/// `resource_pack` action code: the player declined the pack.
pub const RESOURCE_PACK_DECLINED: i32 = 1;
/// `resource_pack` action code: the download failed.
pub const RESOURCE_PACK_FAILED_DOWNLOAD: i32 = 2;
/// `resource_pack` action code: the player accepted the offer.
pub const RESOURCE_PACK_ACCEPTED: i32 = 3;
/// `resource_pack` action code: the download finished.
pub const RESOURCE_PACK_DOWNLOADED: i32 = 4;
/// `resource_pack` action code: the pushed URL was invalid.
pub const RESOURCE_PACK_INVALID_URL: i32 = 5;
/// `resource_pack` action code: applying the downloaded pack failed.
pub const RESOURCE_PACK_FAILED_RELOAD: i32 = 6;
/// `resource_pack` action code: the pack was discarded (pop echo).
pub const RESOURCE_PACK_DISCARDED: i32 = 7;

/// A decoded `resource_pack_push` offer — the Configuration `0x09` /
/// Play `0x46` clientbound packet on 767 (same shape on 777). Every field
/// the server sent is preserved so the session layer can run the real
/// download → SHA-1 verify → apply contract instead of answering blind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourcePackOffer {
    pub uuid: [u8; 16],
    pub url: String,
    /// Server-advertised SHA-1 hex digest; empty means "no check" (vanilla).
    pub hash: String,
    pub forced: bool,
    pub prompt_nbt: Option<Vec<u8>>,
}

/// Read a `resource_pack_push` body from an in-progress reader (play-phase
/// decode path).
fn read_resource_pack_offer(r: &mut WireReader<'_>) -> Result<ResourcePackOffer, String> {
    Ok(ResourcePackOffer {
        uuid: r.read_uuid()?,
        url: r.read_string(32767)?,
        hash: r.read_string(40)?,
        forced: r.read_bool()?,
        prompt_nbt: r.read_optional(WireReader::read_nbt_bytes)?,
    })
}

/// Decode a whole `resource_pack_push` body (configuration-phase path,
/// where the packet arrives outside the play event decoder).
pub fn decode_resource_pack_push(body: &[u8]) -> Result<ResourcePackOffer, String> {
    read_resource_pack_offer(&mut WireReader::new(body))
}

/// `http`/`https` scheme guard for server-pushed pack URLs, plus a
/// fail-closed SSRF host check (rejects loopback, RFC1918 private, link-local /
/// cloud-metadata, ULA, unspecified, multicast, CGNAT, and userinfo credentials)
/// and a `..` path-segment check so a crafted URL cannot probe internal
/// services or traverse out of the download directory. Anything else (`file:`,
/// `ftp:`, `javascript:`, whitespace/control bytes) is rejected.
pub fn resource_pack_url_allowed(url: &str) -> bool {
    if url.is_empty() || url.len() > 4096 {
        return false;
    }
    if !url
        .bytes()
        .all(|b| !b.is_ascii_control() && !b.is_ascii_whitespace())
    {
        return false;
    }
    let Some(after_scheme) =
        strip_url_scheme(url, "https://").or_else(|| strip_url_scheme(url, "http://"))
    else {
        return false;
    };
    // A scheme with no authority is not a fetchable pack URL.
    if after_scheme.is_empty()
        || after_scheme.starts_with('/')
        || after_scheme.starts_with('?')
        || after_scheme.starts_with('#')
    {
        return false;
    }
    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    if !resource_pack_authority_allowed(authority) {
        return false;
    }
    // Path-traversal guard on the URL path (before any `?`/`#` suffix).
    let path_end = after_scheme.find(['?', '#']).unwrap_or(after_scheme.len());
    let path = &after_scheme[..path_end];
    !path.split('/').any(|seg| seg == "..")
}

/// Fail-closed authority/host guard for server-pushed resource pack URLs.
/// Rejects embedded credentials (`@`), malformed ports, loopback hostnames,
/// non-public IPv4/IPv6 literals (loopback, RFC1918, link-local/metadata,
/// ULA, CGNAT, unspecified, broadcast, multicast, IPv4-mapped IPv6), and
/// obfuscated numeric-only hostnames (decimal/octal/hex IPv4 encodings).
fn resource_pack_authority_allowed(authority: &str) -> bool {
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let host_raw = if let Some(rest) = authority.strip_prefix('[') {
        let Some(end) = rest.find(']') else {
            return false;
        };
        let after_bracket = &rest[end + 1..];
        if !after_bracket.is_empty() {
            let Some(port_str) = after_bracket.strip_prefix(':') else {
                return false;
            };
            if port_str.is_empty() || port_str.parse::<u16>().ok().is_none_or(|p| p == 0) {
                return false;
            }
        }
        &rest[..end]
    } else if let Some((host_part, port_str)) = authority.split_once(':') {
        if port_str.is_empty() || port_str.parse::<u16>().ok().is_none_or(|p| p == 0) {
            return false;
        }
        host_part
    } else {
        authority
    };
    let host = host_raw.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return false;
    }
    if host == "localhost"
        || host.ends_with(".localhost")
        || host == "ip6-localhost"
        || host == "ip6-loopback"
        || host == "metadata.google.internal"
    {
        return false;
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return resource_pack_ip_allowed(ip);
    }
    // Reject obfuscated integer/octal/hex IPv4 forms like `2130706433`,
    // `0x7f000001`, or `0177.0.0.1` where every label is numeric/hex-only.
    let all_numeric_labels = host.split('.').all(|label| {
        !label.is_empty()
            && (label.bytes().all(|b| b.is_ascii_digit())
                || label
                    .strip_prefix("0x")
                    .is_some_and(|hex| !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit())))
    });
    !all_numeric_labels
}

/// `true` only for globally routable IPv4/IPv6 addresses.
fn resource_pack_ip_allowed(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => resource_pack_ipv4_allowed(v4),
        std::net::IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return resource_pack_ipv4_allowed(mapped);
            }
            let first = v6.segments()[0];
            let is_ula = (first & 0xfe00) == 0xfc00;
            let is_link_local = (first & 0xffc0) == 0xfe80;
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || is_ula
                || is_link_local)
        }
    }
}

fn resource_pack_ipv4_allowed(v4: std::net::Ipv4Addr) -> bool {
    let octets = v4.octets();
    let is_this_network = octets[0] == 0;
    let is_cgnat = octets[0] == 100 && (octets[1] & 0b1100_0000) == 64;
    !(v4.is_loopback()
        || v4.is_private()
        || v4.is_link_local()
        || v4.is_unspecified()
        || v4.is_broadcast()
        || v4.is_multicast()
        || is_this_network
        || is_cgnat)
}

/// Case-insensitive scheme strip that never splits a UTF-8 boundary.
fn strip_url_scheme<'a>(url: &'a str, scheme: &str) -> Option<&'a str> {
    url.get(..scheme.len())
        .filter(|head| head.eq_ignore_ascii_case(scheme))
        .map(|_| &url[scheme.len()..])
}

/// Wire-format check for the pushed `hash`: empty (vanilla "no integrity
/// check") or exactly 40 hex chars.
pub fn resource_pack_hash_format_ok(hash: &str) -> bool {
    crate::resource_pack::is_sha1_hex(hash)
}

/// Post-download integrity check: the fetched bytes must SHA-1-match the
/// pushed `hash` (empty hash skips verification, vanilla semantics).
pub fn resource_pack_bytes_match_hash(bytes: &[u8], hash: &str) -> bool {
    crate::resource_pack::validate_sha1(bytes, hash)
}

/// Offer validation *before* accepting: `Some(status)` is the honest
/// failure code to send instead of ACCEPTED — `RESOURCE_PACK_INVALID_URL`
/// for a rejected URL, `RESOURCE_PACK_FAILED_DOWNLOAD` for a malformed
/// hash field. `None` means the offer is well-formed enough to accept.
pub fn resource_pack_offer_rejection(offer: &ResourcePackOffer) -> Option<i32> {
    if !resource_pack_url_allowed(&offer.url) {
        return Some(RESOURCE_PACK_INVALID_URL);
    }
    if !resource_pack_hash_format_ok(&offer.hash) {
        return Some(RESOURCE_PACK_FAILED_DOWNLOAD);
    }
    None
}

/// Terminal status for a completed download attempt against `offer`:
/// `Ok(bytes)` is verified against the pushed SHA-1; `Err(())` means the
/// fetch itself failed. Callers that never fetch must not use
/// `RESOURCE_PACK_SUCCESSFULLY_LOADED` — that code asserts the pack was
/// applied.
pub fn resource_pack_terminal_status(
    offer: &ResourcePackOffer,
    downloaded: Result<&[u8], ()>,
) -> i32 {
    if resource_pack_offer_rejection(offer).is_some() {
        return RESOURCE_PACK_INVALID_URL;
    }
    match downloaded {
        Err(()) => RESOURCE_PACK_FAILED_DOWNLOAD,
        Ok(bytes) if !resource_pack_bytes_match_hash(bytes, &offer.hash) => {
            RESOURCE_PACK_FAILED_DOWNLOAD
        }
        Ok(_) => RESOURCE_PACK_SUCCESSFULLY_LOADED,
    }
}

/// `resource_pack` — serverbound status answer for a `resource_pack_push`:
/// the pack UUID followed by the vanilla action varint (1.20.3+ shape for
/// both 767 and 777). The configuration-phase sibling carries the same
/// payload under a different table name on 767 (`resource_pack_response`).
pub fn encode_resource_pack(uuid: [u8; 16], status: i32) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(21);
    p.extend_from_slice(&uuid);
    write_varint(&mut p, status);
    ("resource_pack", p)
}

/// `edit_book` — writable-book page edits with the Protocol 767 codec limits.
pub fn encode_edit_book(
    slot: i32,
    pages: &[&str],
    title: Option<&str>,
) -> Result<(&'static str, Vec<u8>), String> {
    if pages.len() > 200 {
        return Err("edit_book exceeds 200 pages".to_string());
    }
    if pages
        .iter()
        .any(|page| page.encode_utf16().take(8193).count() > 8192)
    {
        return Err("edit_book page exceeds 8192 UTF-16 units".to_string());
    }
    if title.is_some_and(|text| text.encode_utf16().take(129).count() > 128) {
        return Err("edit_book title exceeds 128 UTF-16 units".to_string());
    }
    let mut p = Vec::with_capacity(16 + pages.iter().map(|s| s.len() + 5).sum::<usize>());
    write_varint(&mut p, slot);
    write_varint(&mut p, pages.len() as i32);
    for page in pages {
        write_string(&mut p, page);
    }
    match title {
        Some(t) => {
            p.push(1);
            write_string(&mut p, t);
        }
        None => p.push(0),
    }
    Ok(("edit_book", p))
}

/// `set_command_block` — command-block editor update: packed `BlockPos`,
/// command string, mode (`0` sequence, `1` auto, `2` redstone) and the
/// track-output/conditional/automatic flag bits (0x01/0x02/0x04).
pub fn encode_set_command_block(
    pos: [i32; 3],
    command: &str,
    mode: i32,
    track_output: bool,
    conditional: bool,
    automatic: bool,
) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(16 + command.len());
    p.extend_from_slice(&pack_position(pos).to_be_bytes());
    write_string(&mut p, command);
    write_varint(&mut p, mode);
    p.push((u8::from(track_output)) | (u8::from(conditional) << 1) | (u8::from(automatic) << 2));
    ("set_command_block", p)
}

/// `set_command_minecart` — command-minecart update: entity id, command
/// string, track-output flag.
pub fn encode_set_command_minecart(
    entity_id: i32,
    command: &str,
    track_output: bool,
) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(8 + command.len());
    write_varint(&mut p, entity_id);
    write_string(&mut p, command);
    p.push(u8::from(track_output));
    ("set_command_minecart", p)
}

/// `set_beacon` — beacon effect selection: primary/secondary mob-effect
/// zero-based registry IDs, each `None` for "no effect". Menu property
/// values use a separate registry-ID-plus-one encoding.
pub fn encode_set_beacon(primary: Option<i32>, secondary: Option<i32>) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(10);
    for effect in [primary, secondary] {
        match effect {
            Some(id) => {
                p.push(1);
                write_varint(&mut p, id);
            }
            None => p.push(0),
        }
    }
    ("set_beacon", p)
}

/// `select_trade` — pick a villager trade index in the open merchant menu.
pub fn encode_select_trade(index: i32) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(5);
    write_varint(&mut p, index);
    ("select_trade", p)
}

/// `place_recipe` — recipe-book "place recipe" request: `window_id` is the
/// open container id, `recipe` the recipe identifier, `make_all` requests
/// the shift-click (fill-all) variant.
pub fn encode_place_recipe(window_id: u8, recipe: &str, make_all: bool) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(8 + recipe.len());
    p.push(window_id);
    write_string(&mut p, recipe);
    p.push(u8::from(make_all));
    ("place_recipe", p)
}

/// `recipe_book_change_settings` — recipe-book category (`book_type`),
/// open state and active-filter flags.
pub fn encode_recipe_book_change_settings(
    book_type: i32,
    book_open: bool,
    filter_active: bool,
) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(6);
    write_varint(&mut p, book_type);
    p.push(u8::from(book_open));
    p.push(u8::from(filter_active));
    ("recipe_book_change_settings", p)
}

/// `recipe_book_seen_recipe` — mark one recipe id as seen in the book.
pub fn encode_recipe_book_seen_recipe(recipe: &str) -> (&'static str, Vec<u8>) {
    let mut p = Vec::new();
    write_string(&mut p, recipe);
    ("recipe_book_seen_recipe", p)
}

/// `rename_item` — anvil rename text (vanilla caps at 150 chars).
pub fn encode_rename_item(name: &str) -> (&'static str, Vec<u8>) {
    let mut p = Vec::new();
    write_string(&mut p, name);
    ("rename_item", p)
}

/// `container_slot_state_changed` — crafter-grid slot toggle: slot index,
/// window id, new enabled state (vanilla only honours slots 0..9).
pub fn encode_container_slot_state_changed(
    slot_id: i32,
    window_id: i32,
    enabled: bool,
) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(10);
    write_varint(&mut p, slot_id);
    write_varint(&mut p, window_id);
    p.push(u8::from(enabled));
    ("container_slot_state_changed", p)
}

/// `seen_advancements` — advancements screen opened on `tab` (when `Some`)
/// or closed (`None`).
pub fn encode_seen_advancements(tab: Option<&str>) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(8);
    match tab {
        Some(id) => {
            write_varint(&mut p, 0);
            write_string(&mut p, id);
        }
        None => write_varint(&mut p, 1),
    }
    ("seen_advancements", p)
}

/// `teleport_to_entity` — spectator `/spectate`-style request carrying the
/// bare 16-byte target entity UUID.
pub fn encode_teleport_to_entity(uuid: [u8; 16]) -> (&'static str, Vec<u8>) {
    ("teleport_to_entity", uuid.to_vec())
}

/// `lock_difficulty` — OP-level difficulty lock flag.
pub fn encode_lock_difficulty(locked: bool) -> (&'static str, Vec<u8>) {
    ("lock_difficulty", vec![u8::from(locked)])
}

/// The brand this client announces on `minecraft:brand` (`BrandPayload`) in the
/// configuration phase, the way vanilla sends `"vanilla"`.
pub const CLIENT_BRAND: &str = "megu";

/// The `BrandPayload` body: one UTF-8 string, nothing else.
pub fn brand_payload() -> Vec<u8> {
    let mut p = Vec::with_capacity(CLIENT_BRAND.len() + 1);
    write_string(&mut p, CLIENT_BRAND);
    p
}

/// `custom_payload` — one registered channel plus its payload. The serverbound
/// cap is `32767` bytes for every channel the server registered
/// (`ServerboundCustomPayloadPacket`'s dispatch codec).
pub fn encode_custom_payload(
    channel: &str,
    payload: &[u8],
) -> Result<(&'static str, Vec<u8>), String> {
    validate_channel_name(channel).map_err(|err| format!("invalid channel {channel}: {err:?}"))?;
    if payload.len() > MAX_SERVERBOUND_PAYLOAD_BYTES {
        return Err(format!(
            "custom payload of {} bytes exceeds {MAX_SERVERBOUND_PAYLOAD_BYTES}",
            payload.len()
        ));
    }
    let mut p = Vec::with_capacity(channel.len() + payload.len() + 2);
    write_string(&mut p, channel);
    p.extend_from_slice(payload);
    Ok(("custom_payload", p))
}

/// `block_entity_tag_query` — ask for a block entity's NBT (`/data get
/// block ...`); the reply arrives as a `tag_query` play event.
pub fn encode_block_entity_tag_query(
    transaction_id: i32,
    pos: [i32; 3],
) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(10);
    write_varint(&mut p, transaction_id);
    p.extend_from_slice(&pack_position(pos).to_be_bytes());
    ("block_entity_tag_query", p)
}

/// `change_difficulty` — OP-level `Difficulty` id as one unsigned byte
/// (0 peaceful … 3 hard).
pub fn encode_change_difficulty(difficulty: u8) -> (&'static str, Vec<u8>) {
    ("change_difficulty", vec![difficulty])
}

/// `chat_ack` — how many of the server's `player_chat` messages have been
/// displayed, as a VarInt.
pub fn encode_chat_ack(count: i32) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(5);
    write_varint(&mut p, count);
    ("chat_ack", p)
}

/// `chat_command_signed` — a chat-signed `/command`: the command text, the
/// epoch-millisecond timestamp, the salt, up to eight signer records, and the
/// last-seen update.
///
/// Each signature is a `MessageSignature.Packed`: `id + 1` as a VarInt, where a
/// zero (`id == -1`) means the full 256-byte signature follows. This encoder
/// always writes the full signature.
pub fn encode_chat_command_signed(
    command: &str,
    timestamp_millis: i64,
    salt: i64,
    signatures: &[(String, [u8; MESSAGE_SIGNATURE_BYTES])],
    last_seen: (i32, [u8; LAST_SEEN_BITSET_BYTES]),
) -> Result<(&'static str, Vec<u8>), String> {
    if signatures.len() > MAX_SIGNED_COMMAND_SIGNATURES {
        return Err(format!(
            "chat_command_signed carries {} signatures, more than \
             {MAX_SIGNED_COMMAND_SIGNATURES}",
            signatures.len()
        ));
    }
    let mut p = Vec::with_capacity(command.len() + 32 + signatures.len() * 320);
    write_string(&mut p, command);
    p.extend_from_slice(&timestamp_millis.to_be_bytes());
    p.extend_from_slice(&salt.to_be_bytes());
    write_varint(
        &mut p,
        i32::try_from(signatures.len()).map_err(|_| "too many signatures".to_string())?,
    );
    for (name, signature) in signatures {
        if name.chars().count() > MAX_SIGNATURE_NAME_CHARS {
            return Err(format!(
                "signature name {name:?} is longer than {MAX_SIGNATURE_NAME_CHARS} characters"
            ));
        }
        write_string(&mut p, name);
        write_varint(&mut p, 0);
        p.extend_from_slice(signature);
    }
    write_varint(&mut p, last_seen.0);
    p.extend_from_slice(&last_seen.1);
    Ok(("chat_command_signed", p))
}

/// `chat_session_update` — the player's profile public key
/// (`RemoteChatSession.Data`): session UUID, expiry in epoch milliseconds, then
/// the key and its signature blob.
pub fn encode_chat_session_update(
    session_id: [u8; 16],
    expires_at_millis: i64,
    public_key: &[u8],
    signature: &[u8],
) -> Result<(&'static str, Vec<u8>), String> {
    for (label, blob) in [("key", public_key), ("signature", signature)] {
        if blob.len() > MAX_CHAT_KEY_BLOB_BYTES {
            return Err(format!(
                "chat session {label} blob of {} bytes exceeds {MAX_CHAT_KEY_BLOB_BYTES}",
                blob.len()
            ));
        }
    }
    let mut p = Vec::with_capacity(24 + public_key.len() + signature.len() + 4);
    p.extend_from_slice(&session_id);
    p.extend_from_slice(&expires_at_millis.to_be_bytes());
    for blob in [public_key, signature] {
        write_varint(
            &mut p,
            i32::try_from(blob.len()).map_err(|_| "chat session blob too large".to_string())?,
        );
        p.extend_from_slice(blob);
    }
    Ok(("chat_session_update", p))
}

/// `configuration_acknowledged` — the client agrees to re-enter the
/// configuration phase after a play `start_configuration`. The packet carries no
/// body at all (`agv.b = yx.a(a)`, a unit codec).
pub fn encode_configuration_acknowledged() -> (&'static str, Vec<u8>) {
    ("configuration_acknowledged", Vec::new())
}

/// `debug_sample_subscription` — which remote debug sample stream to subscribe
/// to, as the `RemoteDebugSampleType` enum id (0 is the only 1.21.1 value:
/// tick timing).
pub fn encode_debug_sample_subscription(sample_type: i32) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(5);
    write_varint(&mut p, sample_type);
    ("debug_sample_subscription", p)
}

/// `entity_tag_query` — ask for an entity's NBT (`/data get entity ...`).
pub fn encode_entity_tag_query(transaction_id: i32, entity_id: i32) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(10);
    write_varint(&mut p, transaction_id);
    write_varint(&mut p, entity_id);
    ("entity_tag_query", p)
}

/// `jigsaw_generate` — regenerate a jigsaw block's structure in place, `levels`
/// deep, keeping the surrounding pieces when `keep_jigsaws` is set.
pub fn encode_jigsaw_generate(
    pos: [i32; 3],
    levels: i32,
    keep_jigsaws: bool,
) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(14);
    p.extend_from_slice(&pack_position(pos).to_be_bytes());
    write_varint(&mut p, levels);
    p.push(u8::from(keep_jigsaws));
    ("jigsaw_generate", p)
}

/// `move_player_status_only` — the "on ground" bit on its own, sent when the
/// player moved less than the vanilla `0.0002` block threshold. The flag is one
/// unsigned byte (`ahg$d`), so a boolean-as-VarInt encoding would desync.
pub fn encode_move_player_status_only(on_ground: bool) -> (&'static str, Vec<u8>) {
    ("move_player_status_only", vec![u8::from(on_ground)])
}

/// `move_player_pos` — position only. 767 ends with a bare on-ground boolean,
/// 26.x with a flag byte whose `0x01` bit is on-ground — the encoding is
/// identical for a client that never reports horizontal collision.
pub fn encode_move_player_pos(x: f64, y: f64, z: f64, on_ground: bool) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(25);
    p.extend_from_slice(&x.to_be_bytes());
    p.extend_from_slice(&y.to_be_bytes());
    p.extend_from_slice(&z.to_be_bytes());
    p.push(u8::from(on_ground));
    ("move_player_pos", p)
}

/// `move_player_pos_rot` — position plus look plus the on-ground flag.
pub fn encode_move_player_pos_rot(
    x: f64,
    y: f64,
    z: f64,
    yaw: f32,
    pitch: f32,
    on_ground: bool,
) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(33);
    p.extend_from_slice(&x.to_be_bytes());
    p.extend_from_slice(&y.to_be_bytes());
    p.extend_from_slice(&z.to_be_bytes());
    p.extend_from_slice(&yaw.to_be_bytes());
    p.extend_from_slice(&pitch.to_be_bytes());
    p.push(u8::from(on_ground));
    ("move_player_pos_rot", p)
}

/// `move_player_rot` — rotation only, the packet vanilla's `LocalPlayer.tick`
/// sends while `isPassenger()`: a seated player's position belongs to
/// `Entity.positionRider`, so the client reports just its look and on-ground
/// flag.
pub fn encode_move_player_rot(yaw: f32, pitch: f32, on_ground: bool) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(9);
    p.extend_from_slice(&yaw.to_be_bytes());
    p.extend_from_slice(&pitch.to_be_bytes());
    p.push(u8::from(on_ground));
    ("move_player_rot", p)
}

/// `player_input` — steering axes plus jump/unmount. `packed_flags` selects the
/// wire shape the codec's `player_input_flags` capability names: `false` is the
/// 767 body (f32 sideways, f32 forward, one flags byte); `true` is the 26.x
/// body (one packed flags byte, bit 0x01 forward, 0x02 back, 0x04 left,
/// 0x08 right, 0x10 jump, 0x20 unmount).
pub fn encode_player_input(
    sideways: f32,
    forward: f32,
    jump: bool,
    unmount: bool,
    packed_flags: bool,
) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(9);
    if packed_flags {
        let mut bits = 0u8;
        if forward > 0.0 {
            bits |= 0x01;
        }
        if forward < 0.0 {
            bits |= 0x02;
        }
        if sideways < 0.0 {
            bits |= 0x04;
        }
        if sideways > 0.0 {
            bits |= 0x08;
        }
        if jump {
            bits |= 0x10;
        }
        if unmount {
            bits |= 0x20;
        }
        p.push(bits);
    } else {
        p.extend_from_slice(&sideways.to_be_bytes());
        p.extend_from_slice(&forward.to_be_bytes());
        p.push(u8::from(jump) | (u8::from(unmount) << 1));
    }
    ("player_input", p)
}

/// `chunk_batch_received` — the client's desired chunks-per-tick as one
/// big-endian f32 (Java 1.21.1 `ChunkBatchReceivedPacket`).
pub fn encode_chunk_batch_received(chunks_per_tick: f32) -> (&'static str, Vec<u8>) {
    ("chunk_batch_received", chunks_per_tick.to_be_bytes().to_vec())
}

/// `keep_alive` — echoes the server's i64 challenge as eight big-endian bytes.
pub fn encode_keep_alive(id: i64) -> (&'static str, Vec<u8>) {
    ("keep_alive", id.to_be_bytes().to_vec())
}

/// `accept_teleportation` — the 767 body is the bare teleport id VarInt; the
/// 26.x pose echo lives in [`ProtocolClient::send_accept_teleportation`].
pub fn encode_confirm_teleport(teleport_id: i32) -> (&'static str, Vec<u8>) {
    let mut p = Vec::with_capacity(5);
    write_varint(&mut p, teleport_id);
    ("accept_teleportation", p)
}

/// One `set_jigsaw_block` save action, in the field order
/// `ServerboundSetJigsawBlockPacket` writes (`ahz`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JigsawPlacement {
    pub pos: [i32; 3],
    pub name: String,
    pub target: String,
    pub pool: String,
    pub final_state: String,
    /// `JigsawJointType` name — `aligned` or `rollable`.
    pub joint_type: String,
    pub selection_priority: i32,
    pub placement_priority: i32,
}

/// `set_jigsaw_block` — the jigsaw editor's save action: the block position,
/// the placement's name/target/pool/final-state resource locations, its joint
/// type name, and the selection/placement priorities.
pub fn encode_set_jigsaw_block(
    placement: &JigsawPlacement,
) -> Result<(&'static str, Vec<u8>), String> {
    let mut p = Vec::with_capacity(64);
    p.extend_from_slice(&pack_position(placement.pos).to_be_bytes());
    for (label, value) in [
        ("name", &placement.name),
        ("target", &placement.target),
        ("pool", &placement.pool),
        ("final state", &placement.final_state),
        ("joint type", &placement.joint_type),
    ] {
        if value.chars().count() > MAX_RESOURCE_LOCATION_LEN {
            return Err(format!("jigsaw {label} is longer than the wire cap"));
        }
        write_string(&mut p, value);
    }
    write_varint(&mut p, placement.selection_priority);
    write_varint(&mut p, placement.placement_priority);
    Ok(("set_jigsaw_block", p))
}

/// One `set_structure_block` save action, in the field order
/// `ServerboundSetStructureBlockPacket` writes (`aia`).
#[derive(Clone, Debug, PartialEq)]
pub struct StructureBlockUpdate {
    pub pos: [i32; 3],
    /// `StructureBlockEntity.Action` id: 0 update, 1 save, 2 load, 3 detect.
    pub action: i32,
    /// `StructureMode` id: 0 save, 1 load, 2 corner, 3 data.
    pub mode: i32,
    pub name: String,
    /// Signed offset from the structure block, each within ±48.
    pub offset: [i8; 3],
    /// Structure size, each within 0..=48.
    pub size: [u8; 3],
    /// `Mirror` id: 0 none, 1 left-right, 2 front-back.
    pub mirror: i32,
    /// `Rotation` id: 0 none, 1 clockwise 90, 2 180, 3 counter-clockwise 90.
    pub rotation: i32,
    pub metadata: String,
    pub integrity: f32,
    pub seed: i64,
    pub ignore_entities: bool,
    pub show_air: bool,
    pub show_bounding_box: bool,
}

/// `set_structure_block` — the structure block screen's save action. The six
/// extent bytes, the metadata cap (`writeUtf(..., 128)`) and the trailing flag
/// byte (`0x01` ignore entities, `0x02` show air, `0x04` show bounding box) are
/// the shapes `aia` reads back.
pub fn encode_set_structure_block(
    update: &StructureBlockUpdate,
) -> Result<(&'static str, Vec<u8>), String> {
    if update.metadata.chars().count() > MAX_STRUCTURE_METADATA_CHARS {
        return Err(format!(
            "structure metadata is longer than {MAX_STRUCTURE_METADATA_CHARS} characters"
        ));
    }
    for offset in update.offset {
        if i32::from(offset).abs() > MAX_STRUCTURE_EXTENT {
            return Err(format!(
                "structure offset {offset} is outside ±{MAX_STRUCTURE_EXTENT}"
            ));
        }
    }
    for size in update.size {
        if i32::from(size) > MAX_STRUCTURE_EXTENT {
            return Err(format!(
                "structure size {size} exceeds {MAX_STRUCTURE_EXTENT}"
            ));
        }
    }
    let mut p = Vec::with_capacity(64 + update.name.len() + update.metadata.len());
    p.extend_from_slice(&pack_position(update.pos).to_be_bytes());
    write_varint(&mut p, update.action);
    write_varint(&mut p, update.mode);
    write_string(&mut p, &update.name);
    p.extend_from_slice(&update.offset.map(|b| b as u8));
    p.extend_from_slice(&update.size);
    write_varint(&mut p, update.mirror);
    write_varint(&mut p, update.rotation);
    write_string(&mut p, &update.metadata);
    p.extend_from_slice(&update.integrity.to_be_bytes());
    write_varlong(&mut p, update.seed);
    let mut flags = 0u8;
    if update.ignore_entities {
        flags |= 0x01;
    }
    if update.show_air {
        flags |= 0x02;
    }
    if update.show_bounding_box {
        flags |= 0x04;
    }
    p.push(flags);
    Ok(("set_structure_block", p))
}

/// `sign_update` — the sign editor's commit: the block position, which side the
/// text belongs to, and the four lines (each capped at 384 characters).
pub fn encode_sign_update(
    pos: [i32; 3],
    is_front_text: bool,
    lines: [&str; 4],
) -> Result<(&'static str, Vec<u8>), String> {
    let mut p = Vec::with_capacity(32);
    p.extend_from_slice(&pack_position(pos).to_be_bytes());
    p.push(u8::from(is_front_text));
    for line in lines {
        if line.chars().count() > MAX_SIGN_LINE_CHARS {
            return Err(format!(
                "sign line is longer than {MAX_SIGN_LINE_CHARS} characters"
            ));
        }
        write_string(&mut p, line);
    }
    Ok(("sign_update", p))
}

// ---------------------------------------------------------------------------
// TCP Protocol 767 Client
// ---------------------------------------------------------------------------

pub struct HandshakeReport {
    pub login_ok: bool,
    pub config_ok: bool,
    pub compression_threshold: Option<usize>,
    pub uuid: [u8; 16],
    pub server_username: String,
    pub biome_count: usize,
}

pub struct ProtocolClient {
    stream: TcpStream,
    compression: Option<usize>,
    read_buf: Vec<u8>,
    /// Version-selected packet table (`ProtocolVersion::V1_21_1` or
    /// `ProtocolVersion::V26_3`) — every packet id below resolves through it
    /// by phase/direction/name instead of a hardcoded hex literal.
    codec: Arc<dyn ProtocolCodec>,
    dimension_types_by_id: HashMap<i32, (i32, i32, bool)>,
    dimension_types_by_name: HashMap<String, (i32, i32, bool)>,
    /// Upper bound on global block-state ids for `level_chunk_with_light`
    /// decoding (`megu_kernel::STATE_COUNT` with the pinned assets);
    /// `sim` reseeds it from `WorldState::state_count` so `--version-dir`
    /// packs bound the global palette correctly.
    pub block_state_count: usize,
    pub dimension: DimensionMeta,
    /// Server-authoritative game mode from the latest spawn or mode change.
    pub game_mode: Option<u8>,
    /// Whether Vanilla would display a death screen for this player.
    pub show_death_screen: bool,
    /// `login`/`respawn` `is_flat` — `true` when the server spawned the
    /// client into a flat-worldgen dimension. Carried on the client (not
    /// on `DimensionMeta`/`PlayEvent`, whose struct literals are pinned
    /// across the workspace): consumers read this after JoinGame/Respawn.
    pub is_flat: bool,
    pub biome_count: usize,
    /// The protocol version this client offered in its handshake
    /// (`V1_21_1`/`767` by default, `V26_3`/`777` via `--mc-version`).
    pub protocol_version: megu_proto::ProtocolVersion,
    pub packets_rx: u64,
    pub packets_tx: u64,
    /// Decoded `sound_effect`/`sound_entity` payloads, retained bounded for
    /// non-audio consumers (drained by the audio runtime when present).
    pub sound_events: VecDeque<WireSoundEvent>,
    /// Decoded `stop_sound` payloads, same retention policy.
    pub stop_sound_events: VecDeque<WireStopSound>,
    /// Decoded `system_chat` NBT payloads, retained bounded for consumers
    /// needing the raw component (see [`WireChatEvent`]).
    pub chat_events: VecDeque<WireChatEvent>,
    /// Plain text from incoming system/player/disguised chat, retained for a
    /// future chat surface. The client currently has no in-game chat UI.
    pub chat_log: VecDeque<ChatLogEntry>,
    pub tick_rate: f32,
    pub is_frozen: bool,
    pub ticking_steps: u64,
    pub requested_view_distance: Option<i32>,
    pub simulation_distance: Option<i32>,
    pub default_spawn_position: Option<([i32; 3], f32)>,
    pub border_warning_delay: Option<i32>,
    pub border_warning_distance: Option<i32>,
    pub move_vehicle_pose: Option<([f64; 3], [f32; 2])>,
    pub command_completions: Vec<String>,
    pub latest_command_suggestions: Option<PlayEvent>,
    /// Bounded events for UI surfaces that are not implemented yet.
    pub pending_ui_events: VecDeque<PlayEvent>,
    pub cookies: HashMap<String, Vec<u8>>,
    pub difficulty: Option<(u8, bool)>,
    pub player_abilities: Option<(u8, f32, f32)>,
    pub selected_hotbar_slot: Option<i16>,
    pub item_cooldowns: HashMap<i32, i32>,
    /// The latest `commands` (`0x11`) graph — every literal path, argument parser
    /// and executable node the server published for this player. Replaced
    /// wholesale by each `commands` frame, the way vanilla rebuilds its
    /// dispatcher.
    pub command_graph: Option<WireCommandGraph>,
    /// Header list of the latest `update_recipes` (`0x77`) frame: recipe id plus
    /// `minecraft:recipe_serializer` id, in wire order.
    pub recipe_entries: Vec<WireRecipeEntry>,
    /// `feature_flags` (`0x0c`) — the feature set the server enabled.
    pub enabled_features: Vec<String>,
    /// `server_links` (`0x10`/`0x7b`) — the server's report/bug links.
    pub server_links: Vec<WireServerLink>,
    /// `custom_report_details` (`0x0f`/`0x7a`) — the free-form report pairs.
    pub report_details: Vec<(String, String)>,
    /// `update_tags` (`0x0d` / `0x78`) registry count; the full tag sets are
    /// forwarded to `WorldState` via `PlayEvent::UpdateTags`.
    pub tag_registry_count: usize,
    /// Whether the client is currently inside an open `bundle_delimiter`
    /// (`0x00`) atomic packet bundle.
    pub in_packet_bundle: bool,
    /// Completed atomic packet bundles (paired `bundle_delimiter` frames).
    pub completed_bundles: u64,
    /// Completed server-initiated Play -> Configuration -> Play transitions.
    pub reconfiguration_count: u64,
    /// The server's advertised `minecraft:brand` from a configuration-phase
    /// `custom_payload` (`0x01`).
    pub server_brand: Option<String>,
    /// The last validated `transfer` (`0x0b`/`0x73`) target; the session dials it
    /// on the next reconnect.
    pub transfer_target: Option<TransferTarget>,
    /// Live audio output pipeline — installed from the session audio
    /// config when one is configured (see
    /// [`crate::audio_out::install_session_audio_config`]); `None` when
    /// audio is off or unconfigured.
    pub audio: Option<crate::audio_out::AudioRuntime>,
    /// Online-mode login inputs (`--accessToken`, session-join hook, CSPRNG
    /// override); consumed only if the server sends an Encryption Request.
    online_auth: OnlineAuthOptions,
    /// AES-128-CFB8 encryptor armed on every outbound byte once the
    /// Encryption Response has been sent (online-mode login).
    cipher_tx: Option<Aes128Cfb8>,
    /// AES-128-CFB8 decryptor armed on every inbound byte once the
    /// Encryption Response has been sent.
    cipher_rx: Option<Aes128Cfb8>,
    /// Accounting for clientbound play frames that did not become a modeled
    /// [`PlayEvent`] — the drop counter audit P1-1/P1-2 asked for.
    s2c_ledger: S2cLedger,
    /// Whether the one-time 26.x play-fallback warning has been emitted.
    warned_wire_26x_play: bool,
}

/// Shared `login`/`respawn` tail decoder, split from
/// [`ProtocolClient::parse_spawn_info`] so tests can pin the wire shape
/// without a live connection. Returns
/// `(dim_type_id, dim_name, game_mode, is_flat)`.
fn decode_spawn_info_tail(
    r: &mut WireReader<'_>,
    wire_26x: bool,
    relative_movement_flags: bool,
) -> Result<(i32, String, u8, bool), String> {
    let dim_type_id = r.read_varint()?;
    let dim_name = r.read_string(256)?;
    let _hashed_seed = r.read_i64()?;
    let game_mode = if wire_26x {
        let game_mode = u8::try_from(r.read_varint()?).map_err(|_| "invalid game mode")?;
        let _prev_game_mode = r.read_varint()?; // 0 = undefined, else id+1
        game_mode
    } else {
        let game_mode = r.read_u8()?;
        let _prev_game_mode = r.read_u8()?;
        game_mode
    };
    let _is_debug = r.read_bool()?;
    let is_flat = r.read_bool()?;
    if r.read_bool()? {
        let _death_dim = r.read_string(256)?;
        let _death_pos = r.read_i64()?;
    }
    let _portal_cooldown = r.read_varint()?;
    if relative_movement_flags {
        let _sea_level = r.read_varint()?;
    }
    Ok((dim_type_id, dim_name, game_mode, is_flat))
}

impl ProtocolClient {
    /// Wrap an already-connected stream at `protocol_version`: the shared
    /// constructor behind `connect_resolved` (Login path, `auth` carries the
    /// online-mode credentials) and `ping_server_resolved` (Status path,
    /// always offline).
    fn on_stream(
        stream: TcpStream,
        codec: Arc<dyn ProtocolCodec>,
        protocol_version: megu_proto::ProtocolVersion,
        auth: OnlineAuthOptions,
    ) -> Self {
        Self {
            stream,
            compression: None,
            read_buf: Vec::new(),
            codec,
            dimension_types_by_id: HashMap::new(),
            dimension_types_by_name: HashMap::new(),
            block_state_count: megu_kernel::STATE_COUNT as usize,
            dimension: DimensionMeta::default(),
            game_mode: None,
            show_death_screen: true,
            is_flat: false,
            biome_count: 64,
            protocol_version,
            packets_rx: 0,
            packets_tx: 0,
            sound_events: VecDeque::new(),
            stop_sound_events: VecDeque::new(),
            chat_events: VecDeque::new(),
            chat_log: VecDeque::new(),
            tick_rate: 20.0,
            is_frozen: false,
            ticking_steps: 0,
            requested_view_distance: None,
            simulation_distance: None,
            default_spawn_position: None,
            border_warning_delay: None,
            border_warning_distance: None,
            move_vehicle_pose: None,
            command_completions: Vec::new(),
            latest_command_suggestions: None,
            pending_ui_events: VecDeque::new(),
            cookies: HashMap::new(),
            difficulty: None,
            player_abilities: None,
            selected_hotbar_slot: None,
            item_cooldowns: HashMap::new(),
            command_graph: None,
            recipe_entries: Vec::new(),
            enabled_features: Vec::new(),
            server_links: Vec::new(),
            report_details: Vec::new(),
            tag_registry_count: 0,
            in_packet_bundle: false,
            completed_bundles: 0,
            reconfiguration_count: 0,
            server_brand: None,
            transfer_target: None,
            audio: crate::audio_out::session_audio_config()
                .filter(crate::audio_out::AudioRuntime::enabled)
                .map(|cfg| crate::audio_out::AudioRuntime::new(&cfg)),
            online_auth: auth,
            cipher_tx: None,
            cipher_rx: None,
            s2c_ledger: S2cLedger::default(),
            warned_wire_26x_play: false,
        }
    }

    /// A `ProtocolClient` with codec pinned to `version` and no live peer —
    /// the transport is a loopback pair nothing ever writes to. Packet-table
    /// queries and [`Self::decode_play_event_by_name`] run the production
    /// decode path, so tests and replay tooling can exercise real wire shapes
    /// without a server.
    pub fn decode_client(version: megu_proto::ProtocolVersion) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")
            .expect("loopback listener for decode-only client");
        let addr = listener.local_addr().expect("loopback address");
        let stream = TcpStream::connect(addr).expect("loopback connect");
        let _accepted = listener.accept().expect("loopback accept");
        let codec = megu_proto::VersionRouter::with_v767_and_v777()
            .select(version.number())
            .expect("codec for decode-only client");
        Self::on_stream(stream, codec, version, OnlineAuthOptions::default())
    }

    /// True when the selected table carries the 26.x wire profile
    /// (`RecipeBookDisplays` is the proto's 26.x-generation marker): the
    /// post-1.21.5 login/play shapes — Game-Profile login success with a
    /// session id, VarInt game modes + `online_mode` in spawn info, echoed
    /// `accept_teleportation`, Int teleport flags with velocity fields, the
    /// heightmap record array, and the `player_input` flags byte.
    fn wire_26x(&self) -> bool {
        matches!(
            self.codec.capabilities().recipe_sync_mode,
            RecipeSyncMode::RecipeBookDisplays
        )
    }

    /// Resolve an inbound `pid` to its protocol-table name for the active
    /// version — packet ids differ between 767 and 777 (e.g. play
    /// `keep_alive` is `0x26` vs `0x2d`), so dispatch goes through names.
    fn s2c_name(&self, phase: PacketPhase, pid: i32) -> Option<String> {
        let id = u32::try_from(pid).ok()?;
        self.codec
            .table()
            .packet_name(phase, PacketDir::Clientbound, id)
            .map(str::to_string)
    }

    /// Resolve an outbound packet name to its id for the active version.
    fn c2s_id(&self, phase: PacketPhase, name: &'static str) -> Result<i32, String> {
        self.codec
            .table()
            .packet_id(phase, PacketDir::Serverbound, name)
            .map(|id| id as i32)
            .ok_or_else(|| {
                format!(
                    "protocol table for {:?} lacks c2s {phase:?}/{name}",
                    self.protocol_version
                )
            })
    }

    fn send_named(
        &mut self,
        phase: PacketPhase,
        name: &'static str,
        payload: &[u8],
    ) -> Result<(), String> {
        let pid = self.c2s_id(phase, name)?;
        if phase == PacketPhase::Handshake && name == "legacy_server_list_ping" {
            let pid_byte = u8::try_from(pid).map_err(|_| {
                format!("legacy server list ping id out of u8 range: {pid}")
            })?;
            let mut raw = Vec::with_capacity(1 + payload.len());
            raw.push(pid_byte);
            raw.extend_from_slice(payload);
            self.stream
                .write_all(&raw)
                .map_err(|e| format!("failed to write legacy server list ping: {e}"))?;
            self.packets_tx += 1;
            return Ok(());
        }
        self.send_raw(pid, payload)
    }

    /// Connect, handshake, and ride through Login + Configuration to Play.
    ///
    /// Returns `(Self, HandshakeReport)` with the negotiated profile on
    /// success, or a descriptive error on any wire/parse failure.
    pub fn connect(
        host: &str,
        port: u16,
        username: &str,
        uuid: [u8; 16],
        view_distance: i8,
        timeout: Duration,
    ) -> Result<(Self, HandshakeReport), String> {
        Self::connect_for_version(
            host,
            port,
            username,
            uuid,
            view_distance,
            timeout,
            megu_proto::ProtocolVersion::V1_21_1,
        )
    }

    /// `connect` at an explicit `ProtocolVersion`: the live `_minecraft._tcp`
    /// SRV lookup resolves the socket address while the Handshake still
    /// carries the original `host`/`port` — the vanilla
    /// `ServerNameResolver` rule.
    pub fn connect_for_version(
        host: &str,
        port: u16,
        username: &str,
        uuid: [u8; 16],
        view_distance: i8,
        timeout: Duration,
        protocol_version: megu_proto::ProtocolVersion,
    ) -> Result<(Self, HandshakeReport), String> {
        Self::connect_resolved(
            host,
            port,
            username,
            uuid,
            view_distance,
            timeout,
            protocol_version,
            |h, p| megu_proto::resolve_server_address(h, p).map_err(|e| e.to_string()),
            OnlineAuthOptions::default(),
        )
    }

    /// `connect_for_version` with explicit online-mode credentials/hooks: the
    /// launcher's access token plus (for tests) an injected session-join client
    /// and deterministic CSPRNG.
    #[allow(clippy::too_many_arguments)]
    pub fn connect_for_version_with_auth(
        host: &str,
        port: u16,
        username: &str,
        uuid: [u8; 16],
        view_distance: i8,
        timeout: Duration,
        protocol_version: megu_proto::ProtocolVersion,
        auth: OnlineAuthOptions,
    ) -> Result<(Self, HandshakeReport), String> {
        Self::connect_resolved(
            host,
            port,
            username,
            uuid,
            view_distance,
            timeout,
            protocol_version,
            |h, p| megu_proto::resolve_server_address(h, p).map_err(|e| e.to_string()),
            auth,
        )
    }

    /// `connect_for_version_with_auth` carrying the UI's
    /// [`ClientInformationOptions`] into the configuration-phase
    /// `client_information` packet — the same fields vanilla's options
    /// screens own, announced on the first packet like vanilla's
    /// login-finished handler.
    #[allow(clippy::too_many_arguments)]
    pub fn connect_for_version_with_auth_and_info(
        host: &str,
        port: u16,
        username: &str,
        uuid: [u8; 16],
        view_distance: i8,
        timeout: Duration,
        protocol_version: megu_proto::ProtocolVersion,
        auth: OnlineAuthOptions,
        info: ClientInformationOptions,
    ) -> Result<(Self, HandshakeReport), String> {
        Self::connect_resolved_with_info(
            host,
            port,
            username,
            uuid,
            view_distance,
            timeout,
            protocol_version,
            |h, p| megu_proto::resolve_server_address(h, p).map_err(|e| e.to_string()),
            auth,
            info,
        )
    }

    /// `connect_for_version` with the `_minecraft._tcp` SRV / address lookup
    /// injected, so loopback tests can prove both the SRV redirect and the
    /// original-host-preservation rule without live DNS.
    #[allow(clippy::too_many_arguments)]
    pub fn connect_resolved(
        host: &str,
        port: u16,
        username: &str,
        uuid: [u8; 16],
        view_distance: i8,
        timeout: Duration,
        protocol_version: megu_proto::ProtocolVersion,
        resolve: impl FnOnce(&str, u16) -> Result<Vec<SocketAddr>, String>,
        auth: OnlineAuthOptions,
    ) -> Result<(Self, HandshakeReport), String> {
        Self::connect_resolved_with_info(
            host,
            port,
            username,
            uuid,
            view_distance,
            timeout,
            protocol_version,
            resolve,
            auth,
            ClientInformationOptions::default(),
        )
    }

    /// `connect_resolved` carrying the UI's `client_information` options:
    /// the configuration-phase packet announces them exactly like
    /// vanilla's login-finished handler does (`fgs.ax()` →
    /// `ServerboundClientInformationPacket` sent the moment configuration
    /// begins), so the server never sees a defaults-only first announce.
    #[allow(clippy::too_many_arguments)]
    pub fn connect_resolved_with_info(
        host: &str,
        port: u16,
        username: &str,
        uuid: [u8; 16],
        view_distance: i8,
        timeout: Duration,
        protocol_version: megu_proto::ProtocolVersion,
        resolve: impl FnOnce(&str, u16) -> Result<Vec<SocketAddr>, String>,
        auth: OnlineAuthOptions,
        info: ClientInformationOptions,
    ) -> Result<(Self, HandshakeReport), String> {
        let codec = megu_proto::VersionRouter::with_v767_and_v777()
            .select(protocol_version.number())
            .map_err(|e| e.to_string())?;
        let addrs = resolve(host, port)?;
        if addrs.is_empty() {
            return Err(format!(
                "resolve_server_address({host}:{port}) yielded no addresses"
            ));
        }
        let addr = format!("{host}:{port}");
        let stream = TcpStream::connect(addrs.as_slice())
            .map_err(|e| format!("failed to connect to {addr}: {e}"))?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));

        let mut client = Self::on_stream(stream, codec, protocol_version, auth);

        // 1. Handshake — original host/port even when the SRV lookup
        //    redirected the TCP target (vanilla ServerNameResolver rule).
        let mut hs = Vec::new();
        write_varint(&mut hs, client.protocol_version.number());
        write_string(&mut hs, host);
        hs.extend_from_slice(&port.to_be_bytes());
        write_varint(&mut hs, 2);
        client.send_named(PacketPhase::Handshake, "handshake", &hs)?;

        // 2. Login Start
        let mut login = Vec::new();
        write_string(&mut login, username);
        login.extend_from_slice(&uuid);
        client.send_named(PacketPhase::Login, "login_start", &login)?;

        // 3. Login loop -> Set Compression / Login Success
        let deadline = Instant::now() + timeout;
        let (server_uuid, server_username) = loop {
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .ok_or_else(|| "login timed out".to_string())?;
            let Some((pid, body)) = client.recv_raw(remaining)? else {
                return Err("login timed out waiting for server".to_string());
            };
            match client.s2c_name(PacketPhase::Login, pid).as_deref() {
                Some("disconnect") | Some("login_disconnect") => {
                    let msg = WireReader::new(&body)
                        .read_string(32_767)
                        .unwrap_or_else(|_| "login disconnect".to_string());
                    return Err(format!("disconnected during login: {msg}"));
                }
                Some("encryption_request") => {
                    client.respond_to_encryption_request(&body)?;
                }
                Some("set_compression") | Some("login_compression") => {
                    let threshold = WireReader::new(&body).read_varint()?;
                    client.compression = usize::try_from(threshold).ok();
                }
                Some("login_plugin_request") => {
                    // The body is validated even though no login plugin channel
                    // is implemented: vanilla's own client answers every request
                    // with the absent `Optional` ("not understood"), which leaves
                    // the server's login flow to continue or disconnect.
                    let (message_id, _channel, _payload) = decode_login_plugin_request(&body)?;
                    client.send_login_plugin_response(message_id, None)?;
                }
                Some("cookie_request") => {
                    // Login `cookie_request` asks for one cookie the client may
                    // have stored in an earlier session; the stored payload (or
                    // the absent `Optional`) is echoed on `cookie_response`.
                    let key = WireReader::new(&body).read_string(MAX_RESOURCE_LOCATION_LEN)?;
                    client.send_login_cookie_response(&key)?;
                }
                Some("login_success") | Some("login_finished") => {
                    let mut r = WireReader::new(&body);
                    let got_uuid = r.read_uuid()?;
                    let got_name = r.read_string(64)?;
                    if client.wire_26x() {
                        // 26.x Game Profile properties (name, value, optional
                        // signature) then a Session ID UUID.
                        let props = usize::try_from(r.read_varint()?)
                            .map_err(|_| "negative profile property count".to_string())?;
                        for _ in 0..props {
                            let _pname = r.read_string(1024)?;
                            let _pvalue = r.read_string(32_767)?;
                            if r.read_bool()? {
                                let _sig = r.read_string(1024)?;
                            }
                        }
                        let _session_id = r.read_uuid()?;
                    }
                    client.send_named(PacketPhase::Login, "login_acknowledged", &[])?;
                    break (got_uuid, got_name);
                }
                _ => {}
            }
        };

        // 4. Configuration loop. Vanilla's login-finished handler sends
        //    `client_information` the moment configuration begins — ahead
        //    of every clientbound config packet — built from the live
        //    `Options` (`fgs.ax()`), so the first announce already carries
        //    the player's locale/chat/model-part/main-hand choices.
        let client_info_payload =
            build_client_information(view_distance, client.codec.capabilities(), &info);
        client.send_named(
            PacketPhase::Configuration,
            "client_information",
            &client_info_payload,
        )?;
        // Vanilla's configuration phase opens with the client's own
        // `minecraft:brand` announce on the configuration `custom_payload`.
        client.send_configuration_brand()?;
        client.run_configuration_loop(timeout)?;

        let report = HandshakeReport {
            login_ok: true,
            config_ok: true,
            compression_threshold: client.compression,
            uuid: server_uuid,
            server_username,
            biome_count: client.biome_count,
        };
        Ok((client, report))
    }

    /// Drive the Configuration-phase receive loop until the server sends
    /// `finish_configuration`, replying with Configuration C2S
    /// `finish_configuration` to enter/re-enter the Play phase.
    fn run_configuration_loop(&mut self, timeout: Duration) -> Result<(), String> {
        let config_deadline = Instant::now() + timeout;
        loop {
            let remaining = config_deadline
                .checked_duration_since(Instant::now())
                .ok_or_else(|| "configuration timed out".to_string())?;
            let Some((pid, body)) = self.recv_raw(remaining)? else {
                return Err("configuration timed out waiting for server".to_string());
            };
            match self.s2c_name(PacketPhase::Configuration, pid).as_deref() {
                Some("reset_chat") => {
                    self.chat_log.clear();
                }
                Some("custom_payload") => {
                    // The configuration channel set is the server's own brand
                    // announce; every other channel is validated and dropped
                    // because no configuration channel is implemented.
                    let frame = decode_play_custom_payload(&body)?;
                    if let Some(brand) = frame.brand {
                        self.server_brand = Some(brand);
                    }
                }
                Some("store_cookie") => {
                    let (key, payload) = decode_store_cookie(&body)?;
                    self.cookies.insert(key, payload);
                }
                Some("remove_resource_pack") => {
                    // No pack download runs in this phase, so the pop only has to
                    // validate: `None` clears every pushed pack, `Some` that one.
                    let _uuid = decode_remove_resource_pack(&body)?;
                }
                Some("transfer") => {
                    let mut r = WireReader::new(&body);
                    let host = r.read_string(255)?;
                    let port = r.read_varint()?;
                    expect_consumed(&r, "transfer")?;
                    self.transfer_target = Some(handle_transfer_packet(&host, port)?);
                }
                Some("feature_flags") => {
                    self.enabled_features = decode_feature_flags(&body)?;
                }
                Some("update_tags") => {
                    self.tag_registry_count = decode_update_tags(&body)?.len();
                }
                Some("custom_report_details") => {
                    self.report_details = decode_custom_report_details(&body)?;
                }
                Some("server_links") => {
                    self.server_links = decode_server_links(&body)?;
                }
                // Cookie Request — or the legacy 8-byte keepalive fallback on
                // pid 0x00 in the 767 table.
                Some("cookie_request") => {
                    let mut r = WireReader::new(&body);
                    if let Ok(key) = r.read_string(MAX_RESOURCE_LOCATION_LEN) {
                        if r.remaining() == 0 {
                            self.send_configuration_cookie_response(&key)?;
                            continue;
                        }
                    }
                    if body.len() == 8 {
                        self.send_named(PacketPhase::Configuration, "keep_alive", &body)?;
                    }
                }
                Some("keep_alive") => {
                    self.send_named(PacketPhase::Configuration, "keep_alive", &body)?;
                }
                Some("ping") => {
                    // Configuration-phase latency probe: echo the i32 id
                    // back on `pong` (same payload, different table entry).
                    self.send_named(PacketPhase::Configuration, "pong", &body)?;
                }
                Some("resource_pack_push") => {
                    // Decode the full offer and gate the answer on the
                    // URL/hash contract: malformed offers get the honest
                    // failure status instead of the previous unconditional
                    // ACCEPTED+SUCCESSFULLY_LOADED. Well-formed offers are
                    // still ACKed without a fetch — this phase has no
                    // download path; the play-phase `ResourcePackPush`
                    // event carries the same fields for the session layer
                    // (which owns download → `resource_pack_bytes_match_hash`
                    // → `resource_pack_terminal_status`).
                    if let Ok(offer) = decode_resource_pack_push(&body) {
                        match resource_pack_offer_rejection(&offer) {
                            Some(status) => {
                                self.send_configuration_resource_pack(offer.uuid, status)?;
                            }
                            None => {
                                self.send_configuration_resource_pack(
                                    offer.uuid,
                                    RESOURCE_PACK_ACCEPTED,
                                )?;
                                self.send_configuration_resource_pack(
                                    offer.uuid,
                                    RESOURCE_PACK_SUCCESSFULLY_LOADED,
                                )?;
                            }
                        }
                    }
                }
                Some("disconnect") => {
                    let msg = WireReader::new(&body)
                        .read_nbt()
                        .map(|v| v.extract_text())
                        .unwrap_or_else(|_| "configuration disconnect".to_string());
                    return Err(format!("disconnected during configuration: {msg}"));
                }
                Some("registry_data") => {
                    self.parse_registry_data(&body)?;
                }
                Some("select_known_packs") => {
                    let mut packs = Vec::new();
                    write_varint(&mut packs, 0);
                    self.send_named(PacketPhase::Configuration, "select_known_packs", &packs)?;
                }
                Some("finish_configuration") => {
                    self.send_named(PacketPhase::Configuration, "finish_configuration", &[])?;
                    break;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Complete a server-initiated Play -> Configuration -> Play transition
    /// after receiving `start_configuration` (`0x69`): send Play C2S
    /// `configuration_acknowledged`, drive the Configuration phase until
    /// `finish_configuration`, and return to Play.
    pub fn acknowledge_and_reconfigure(&mut self, timeout: Duration) -> Result<(), String> {
        self.in_packet_bundle = false;
        self.send_configuration_acknowledged()?;
        self.run_configuration_loop(timeout)?;
        self.reconfiguration_count = self.reconfiguration_count.saturating_add(1);
        Ok(())
    }

    fn parse_registry_data(&mut self, body: &[u8]) -> Result<(), String> {
        let mut r = WireReader::new(body);
        let registry_name = r.read_string(256)?;
        let count = usize::try_from(r.read_varint()?)
            .map_err(|_| "negative registry entry count".to_string())?;
        if count > 65_536 {
            return Err("registry entry count exceeds bound".to_string());
        }
        if registry_name == "minecraft:worldgen/biome" {
            self.biome_count = count.max(1);
        }
        if registry_name == "minecraft:dimension_type" {
            self.dimension_types_by_id.clear();
            self.dimension_types_by_name.clear();
        }
        let capture_sounds = registry_name == "minecraft:sound_event";
        let mut sound_names = capture_sounds.then(|| Vec::with_capacity(count));
        // `minecraft:entity_type` names index the play-phase `add_entity`
        // `entity_type` VarInt exactly like `sound_event` names index the
        // audio registry — wire order is the registry id. Captured so
        // out-of-table (modded) ids resolve a real name for rig
        // classification instead of `modded:unresolved`.
        let capture_entity_types = registry_name == "minecraft:entity_type";
        // `Vec::new`, not `with_capacity(count)`: the count is wire data, so
        // a lying packet must fail on the first short entry, not on a
        // multi-GiB pre-allocation.
        let mut entity_type_names = capture_entity_types.then(Vec::new);
        for idx in 0..count {
            let entry_name = r.read_string(256)?;
            let has_nbt = r.read_bool()?;
            let entry_nbt = if has_nbt { Some(r.read_nbt()?) } else { None };
            if let Some(names) = &mut sound_names {
                // Wire order is the registry id (id = index); Mod
                // namespaces ride along verbatim — the audio library's
                // layered map keys them as `modid:event`.
                names.push(entry_name.clone());
            }
            if let Some(names) = &mut entity_type_names {
                names.push(entry_name.clone());
            }
            if registry_name == "minecraft:dimension_type" {
                let meta = entry_nbt
                    .as_ref()
                    .and_then(|v| match v {
                        NbtValue::Compound(map) => {
                            let min_y = map.get("min_y")?.as_i32()?;
                            let height = map.get("height")?.as_i32()?;
                            let has_skylight = map.get("has_skylight")?.as_bool()?;
                            Some((min_y, height, has_skylight))
                        }
                        _ => None,
                    })
                    .or_else(|| DimensionMeta::builtin(&entry_name));
                if let Some(m) = meta {
                    self.dimension_types_by_id.insert(idx as i32, m);
                    self.dimension_types_by_name.insert(entry_name, m);
                }
            }
        }
        if let Some(names) = sound_names {
            if let Some(rt) = &mut self.audio {
                rt.set_sound_event_registry(crate::sound_assets::SoundEventRegistry::from_names(
                    names,
                ));
            }
        }
        if let Some(names) = entity_type_names {
            crate::world::install_entity_type_registry_names(names);
        }
        Ok(())
    }

    /// Shared `login`/`respawn` tail: dimension + seed + game modes + flags
    /// + death location + portal cooldown (+ `sea_level` from 1.21.2). The
    ///   26.x profile switches the two game modes to VarInt enums.
    fn parse_spawn_info(&self, r: &mut WireReader<'_>) -> Result<(i32, String, u8, bool), String> {
        decode_spawn_info_tail(
            r,
            self.wire_26x(),
            self.codec.capabilities().relative_movement_flags,
        )
    }

    fn resolve_dimension(&self, dim_type_id: i32, dim_name: String) -> DimensionMeta {
        let (min_y, height, has_skylight) = self
            .dimension_types_by_id
            .get(&dim_type_id)
            .copied()
            .or_else(|| self.dimension_types_by_name.get(&dim_name).copied())
            .or_else(|| DimensionMeta::builtin(&dim_name))
            .unwrap_or((-64, 384, true));
        DimensionMeta {
            name: dim_name,
            min_y,
            height,
            has_skylight,
        }
    }

    /// Answer a clientbound Login `0x01 Encryption Request`: negotiate the
    /// shared secret + Mojang session join through
    /// [`online_auth::plan_encryption_response`], send `0x01 Encryption
    /// Response` still in plaintext, then arm AES-128-CFB8 on both directions
    /// — every following frame (`set_compression`, `login_success`,
    /// configuration, play) rides the cipher exactly like vanilla.
    fn respond_to_encryption_request(&mut self, body: &[u8]) -> Result<(), String> {
        if self.cipher_tx.is_some() || self.cipher_rx.is_some() {
            return Err("duplicate encryption request".to_string());
        }
        let fields = online_auth::decode_encryption_request_body(body)?;
        let mut rng_slot = self.online_auth.rng.take();
        let mut rng = |buf: &mut [u8]| match &mut rng_slot {
            Some(f) => f(buf),
            None => online_auth::fill_os_random(buf),
        };
        let join: Arc<dyn SessionJoinClient> = self
            .online_auth
            .session_join
            .clone()
            .unwrap_or_else(|| Arc::new(online_auth::MojangSessionJoinClient::new()));
        let plan = online_auth::plan_encryption_response(
            &fields,
            self.online_auth.access_token.as_deref(),
            self.online_auth.profile_uuid,
            join.as_ref(),
            &mut rng,
        )?;
        self.send_named(
            PacketPhase::Login,
            "encryption_response",
            &plan.response_body,
        )?;
        self.cipher_tx = Some(Aes128Cfb8::new(&plan.shared_secret, &plan.shared_secret));
        self.cipher_rx = Some(Aes128Cfb8::new(&plan.shared_secret, &plan.shared_secret));
        Ok(())
    }

    pub fn send_raw(&mut self, pid: i32, payload: &[u8]) -> Result<(), String> {
        let mut frame = encode_packet(pid, payload, self.compression);
        if let Some(tx) = &mut self.cipher_tx {
            tx.encrypt(&mut frame);
        }
        self.stream
            .write_all(&frame)
            .map_err(|e| format!("TCP write failed: {e}"))?;
        self.packets_tx += 1;
        Ok(())
    }

    /// Bare `accept_teleportation` (teleport id only) — the 767 wire form.
    /// 26.x requires the echoed resulting pose, so version-aware callers use
    /// `send_accept_teleportation` instead.
    pub fn send_confirm_teleport(&mut self, teleport_id: i32) -> Result<(), String> {
        let (name, body) = encode_confirm_teleport(teleport_id);
        self.send_named(PacketPhase::Play, name, &body)
    }

    /// Confirm a teleport in the active version's wire shape: 767 sends the
    /// bare teleport id; 26.x echoes the resulting pose and, like vanilla,
    /// immediately follows with `move_player_pos_rot`.
    pub fn send_accept_teleportation(
        &mut self,
        teleport_id: i32,
        pos: [f64; 3],
        yaw: f32,
        pitch: f32,
        on_ground: bool,
    ) -> Result<(), String> {
        let (_, body) = encode_confirm_teleport(teleport_id);
        let mut p = body;
        self.audio_listener(pos[0], pos[1], pos[2], Some(yaw), Some(pitch));
        if !self.wire_26x() {
            return self.send_named(PacketPhase::Play, "accept_teleportation", &p);
        }
        p.extend_from_slice(&pos[0].to_be_bytes());
        p.extend_from_slice(&pos[1].to_be_bytes());
        p.extend_from_slice(&pos[2].to_be_bytes());
        p.extend_from_slice(&yaw.to_be_bytes());
        p.extend_from_slice(&pitch.to_be_bytes());
        self.send_named(PacketPhase::Play, "accept_teleportation", &p)?;
        self.send_player_position_rotation(pos[0], pos[1], pos[2], yaw, pitch, on_ground)
    }

    pub fn send_chunk_batch_received(&mut self, chunks_per_tick: f32) -> Result<(), String> {
        let (name, body) = encode_chunk_batch_received(chunks_per_tick);
        self.send_named(PacketPhase::Play, name, &body)
    }

    pub fn send_keep_alive(&mut self, id: i64) -> Result<(), String> {
        let (name, body) = encode_keep_alive(id);
        self.send_named(PacketPhase::Play, name, &body)
    }

    /// Reply to a `cookie_request` in `phase` with the stored value when present
    /// (`None` — the absent `Optional` — otherwise, which is what vanilla answers
    /// for a cookie it never stored).
    /// Reply to a Play `cookie_request` (`0x16`) with the stored value when
    /// present.
    pub fn send_cookie_response(&mut self, key: &str) -> Result<(), String> {
        let body = encode_cookie_response(key, self.cookies.get(key).map(Vec::as_slice))?;
        self.send_named(PacketPhase::Play, "cookie_response", &body)
    }

    /// Reply to a Login `cookie_request` (`0x05`) with the stored value when
    /// present — the login phase's own `cookie_response` (`0x04`).
    pub fn send_login_cookie_response(&mut self, key: &str) -> Result<(), String> {
        let body = encode_cookie_response(key, self.cookies.get(key).map(Vec::as_slice))?;
        self.send_named(PacketPhase::Login, "cookie_response", &body)
    }

    /// Reply to a Configuration `cookie_request` (`0x00`) with the stored value
    /// when present — the configuration phase's own `cookie_response` (`0x01`).
    pub fn send_configuration_cookie_response(&mut self, key: &str) -> Result<(), String> {
        let body = encode_cookie_response(key, self.cookies.get(key).map(Vec::as_slice))?;
        self.send_named(PacketPhase::Configuration, "cookie_response", &body)
    }

    /// Answer a Login `login_plugin_request` (`0x04`).
    ///
    /// No login plugin channel is implemented, so this is vanilla's own
    /// unconditional "not understood" answer: `payload: None` serializes the
    /// absent `Optional`, and the server continues its login flow (or disconnects
    /// with its own reason) exactly as it would for the vanilla client.
    pub fn send_login_plugin_response(
        &mut self,
        message_id: i32,
        payload: Option<&[u8]>,
    ) -> Result<(), String> {
        let body = encode_login_plugin_response(message_id, payload)?;
        self.send_named(PacketPhase::Login, "login_plugin_response", &body)
    }

    /// Send a play-phase `custom_payload` (`0x12`) on `channel`.
    pub fn send_play_custom_payload(
        &mut self,
        channel: &str,
        payload: &[u8],
    ) -> Result<(), String> {
        let (_, body) = encode_custom_payload(channel, payload)?;
        self.send_named(PacketPhase::Play, "custom_payload", &body)
    }

    /// Send a configuration-phase `custom_payload` (`0x02`) on `channel`.
    pub fn send_configuration_custom_payload(
        &mut self,
        channel: &str,
        payload: &[u8],
    ) -> Result<(), String> {
        let (_, body) = encode_custom_payload(channel, payload)?;
        self.send_named(PacketPhase::Configuration, "custom_payload", &body)
    }

    /// The configuration-phase `minecraft:brand` announce: the client's own
    /// identification, sent once the phase opens. The body is the `BrandPayload`
    /// shape — one UTF-8 string — under the `minecraft:brand` channel.
    pub fn send_configuration_brand(&mut self) -> Result<(), String> {
        self.send_configuration_custom_payload("minecraft:brand", &brand_payload())
    }

    /// Answer a configuration-phase `resource_pack_push`/`remove_resource_pack`
    /// with its status. 767 names the reply `resource_pack_response`; the 26.x
    /// tables kept the play-phase `resource_pack` name in both phases, so the
    /// active table decides.
    pub fn send_configuration_resource_pack(
        &mut self,
        uuid: [u8; 16],
        status: i32,
    ) -> Result<(), String> {
        let (_, payload) = encode_resource_pack(uuid, status);
        if self
            .codec
            .table()
            .packet_id(
                PacketPhase::Configuration,
                PacketDir::Serverbound,
                "resource_pack_response",
            )
            .is_some()
        {
            return self.send_named(
                PacketPhase::Configuration,
                "resource_pack_response",
                &payload,
            );
        }
        self.send_named(PacketPhase::Configuration, "resource_pack", &payload)
    }

    /// Send the unframed `legacy_server_list_ping` (`0xfe`) probe.
    ///
    /// The legacy ping is two bare bytes (`[0xFE, 0x01]`) with no `VarInt`
    /// length prefix; [`Self::send_named`] resolves `0xfe` from the active
    /// protocol table and writes the unframed bytes straight to the socket,
    /// which is also why it must be the *first* thing a legacy connection sends.
    pub fn send_legacy_server_list_ping(&mut self) -> Result<(), String> {
        self.send_named(
            PacketPhase::Handshake,
            "legacy_server_list_ping",
            &legacy_server_list_ping_bytes()[1..],
        )
    }

    /// `player_input` in the active version's shape: 767's float impulse +
    /// jump/unmount flag byte; 26.x's single `Input` flag byte
    /// (`caps.player_input_flags`). Flag bits match vanilla `Input`.
    pub fn send_player_input(
        &mut self,
        sideways: f32,
        forward: f32,
        jump: bool,
        unmount: bool,
    ) -> Result<(), String> {
        let (name, body) = encode_player_input(
            sideways,
            forward,
            jump,
            unmount,
            self.codec.capabilities().player_input_flags,
        );
        self.send_named(PacketPhase::Play, name, &body)
    }

    pub fn send_player_position(
        &mut self,
        x: f64,
        y: f64,
        z: f64,
        on_ground: bool,
    ) -> Result<(), String> {
        self.audio_listener(x, y, z, None, None);
        let (name, body) = encode_move_player_pos(x, y, z, on_ground);
        self.send_named(PacketPhase::Play, name, &body)
    }

    pub fn send_player_position_rotation(
        &mut self,
        x: f64,
        y: f64,
        z: f64,
        yaw: f32,
        pitch: f32,
        on_ground: bool,
    ) -> Result<(), String> {
        self.audio_listener(x, y, z, Some(yaw), Some(pitch));
        let (name, body) = encode_move_player_pos_rot(x, y, z, yaw, pitch, on_ground);
        self.send_named(PacketPhase::Play, name, &body)
    }

    /// `move_player_rot` — rotation only, the packet vanilla's
    /// `LocalPlayer.tick` sends while `isPassenger()`: a seated player's
    /// position belongs to `Entity.positionRider`, so the client reports just
    /// its look and on-ground flag.
    pub fn send_player_rotation(
        &mut self,
        yaw: f32,
        pitch: f32,
        on_ground: bool,
    ) -> Result<(), String> {
        let (name, body) = encode_move_player_rot(yaw, pitch, on_ground);
        self.send_named(PacketPhase::Play, name, &body)
    }

    /// `chat`/`chat_command`: vanilla splits slash-commands onto the
    /// unsigned `chat_command` packet (no leading `/`); plain text rides
    /// `chat` (`ClientboundPlayerChatPacket`'s serverbound pair).
    pub fn send_chat_message(&mut self, message: &str) -> Result<(), String> {
        let (name, payload) = if let Some(command) = message.strip_prefix('/') {
            encode_chat_command(command)
        } else {
            encode_chat_message(message)
        };
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `command_suggestion` — request server-driven tab completion for
    /// `text` (the full chat-bar buffer, leading `/` included for
    /// commands). The reply arrives as [`PlayEvent::CommandSuggestions`]
    /// carrying the same `transaction_id`; callers bump a session counter
    /// per request so stale replies are detectable.
    pub fn send_command_suggestion(
        &mut self,
        transaction_id: i32,
        text: &str,
    ) -> Result<(), String> {
        let (name, payload) = encode_command_suggestion(transaction_id, text);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `use_item` — use the item in `hand` while looking at `yaw`/`pitch`;
    /// `sequence` tracks held-item slot changes like vanilla's
    /// `ServerboundUseItemPacket`.
    pub fn send_use_item(
        &mut self,
        hand: i32,
        sequence: i32,
        yaw: f32,
        pitch: f32,
    ) -> Result<(), String> {
        let (name, payload) = encode_use_item(hand, sequence, yaw, pitch);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `player_action` — vanilla `ServerboundPlayerActionPacket` statuses:
    /// 0 start-dig, 1 abort-dig, 2 finish-dig, 3 drop-item-stack,
    /// 4 drop-item, 5 release-use-item, 6 swap-item-hands.
    pub fn send_player_action(
        &mut self,
        status: i32,
        pos: [i32; 3],
        face: i8,
        sequence: i32,
    ) -> Result<(), String> {
        let (name, payload) = encode_player_action(status, pos, face, sequence);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// Release a charged/used item using the vanilla `player_action` status 5.
    pub fn send_release_use_item(&mut self) -> Result<(), String> {
        let (name, payload) = encode_release_use_item();
        self.send_named(PacketPhase::Play, name, &payload)
    }

    pub fn send_move_vehicle(
        &mut self,
        x: f64,
        y: f64,
        z: f64,
        yaw: f32,
        pitch: f32,
    ) -> Result<(), String> {
        let (name, payload) = encode_move_vehicle(x, y, z, yaw, pitch);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    pub fn send_paddle_boat(&mut self, left: bool, right: bool) -> Result<(), String> {
        let (name, payload) = encode_paddle_boat(left, right);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    pub fn send_pick_item(&mut self, slot: i32) -> Result<(), String> {
        let (name, payload) = encode_pick_item(slot);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    pub fn send_set_creative_mode_slot(
        &mut self,
        slot: i16,
        item_id: i32,
        count: i32,
    ) -> Result<(), String> {
        let (name, payload) = encode_set_creative_mode_slot(slot, item_id, count);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `container_click` — one slot-mode/button/drag transaction against
    /// the open window (`encode_container_click` carries the slot blobs;
    /// build simple stacks with [`encode_slot_stack`]).
    #[allow(clippy::too_many_arguments)]
    pub fn send_container_click(
        &mut self,
        window_id: u8,
        state_id: i32,
        slot: i16,
        button: i8,
        mode: i32,
        changed: &[(i16, &[u8])],
        carried: &[u8],
    ) -> Result<(), String> {
        if changed.len() > MAX_CLICK_CHANGED_SLOTS {
            return Err("container_click exceeds 128 changed slots".to_string());
        }
        let (name, payload) =
            encode_container_click(window_id, state_id, slot, button, mode, changed, carried);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `container_close` — client-initiated close of `window_id`.
    pub fn send_container_close(&mut self, window_id: u8) -> Result<(), String> {
        let (name, payload) = encode_container_close(window_id);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `container_button_click` — enchant/enchantment-style window button.
    /// `container_id` is the menu's `int` id, sent as a VarInt.
    pub fn send_container_button_click(
        &mut self,
        container_id: i32,
        button_id: i32,
    ) -> Result<(), String> {
        let (name, payload) = encode_container_button_click(container_id, button_id);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `swing` — arm-swing animation for `hand` (0 main, 1 off).
    pub fn send_swing(&mut self, hand: i32) -> Result<(), String> {
        let (name, payload) = encode_swing(hand);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `use_item_on` — right-click on block `pos`/`face`.
    pub fn send_use_item_on(
        &mut self,
        hand: i32,
        pos: [i32; 3],
        face: i32,
        hit: [f32; 3],
        inside: bool,
        sequence: i32,
    ) -> Result<(), String> {
        let (name, payload) = encode_use_item_on(hand, pos, face, hit, inside, sequence);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `interact` — entity interaction dispatcher: `action` 1 = attack
    /// (left-click), 0 = interact, 2 = interact-at (`at` = absolute hit
    /// position). `hand` rides the 0/2 actions; `sneaking` is the
    /// secondary-action flag on every variant.
    pub fn send_interact(
        &mut self,
        target: i32,
        action: i32,
        at: Option<[f32; 3]>,
        hand: i32,
        sneaking: bool,
    ) -> Result<(), String> {
        let (name, payload) = encode_interact(target, action, at, hand, sneaking);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `set_carried_item` — held hotbar slot (0..=8) sync after the local
    /// selection changes (`ServerboundSetCarriedItemPacket` short).
    pub fn send_set_carried_item(&mut self, slot: i32) -> Result<(), String> {
        let (name, payload) = encode_set_carried_item(slot);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `player_command` — sneak/sprint/elytra/vehicle entity action for
    /// `entity_id` (`ServerboundPlayerCommandPacket`; `jump_boost` only
    /// rides the horse-jump actions, `0` elsewhere).
    pub fn send_player_command(
        &mut self,
        entity_id: i32,
        action: i32,
        jump_boost: i32,
    ) -> Result<(), String> {
        let (name, payload) = encode_player_command(entity_id, action, jump_boost);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `ping_request` — play-phase latency probe (`pong_response` echoes it).
    pub fn send_ping_request(&mut self, id: i64) -> Result<(), String> {
        let (name, payload) = encode_ping_request(id);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `pong` — answer a clientbound play `ping` (S2C 0x35).
    pub fn send_pong(&mut self, id: i32) -> Result<(), String> {
        let (name, payload) = encode_pong(id);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `resource_pack` — play-phase status answer for a
    /// `resource_pack_push`/`resource_pack_pop` (see
    /// [`encode_resource_pack`] for the action codes and wire shape).
    pub fn send_resource_pack(&mut self, uuid: [u8; 16], status: i32) -> Result<(), String> {
        self.send_resource_pack_in(PacketPhase::Play, uuid, status)
    }

    /// [`send_resource_pack`](Self::send_resource_pack) in an explicit
    /// phase: the configuration loop answers pushed packs with the same
    /// payload, resolved under `resource_pack` on 777 and
    /// `resource_pack_response` on 767.
    pub fn send_resource_pack_in(
        &mut self,
        phase: PacketPhase,
        uuid: [u8; 16],
        status: i32,
    ) -> Result<(), String> {
        let (_, payload) = encode_resource_pack(uuid, status);
        let name = if self
            .codec
            .table()
            .packet_id(phase, PacketDir::Serverbound, "resource_pack")
            .is_some()
        {
            "resource_pack"
        } else {
            "resource_pack_response"
        };
        self.send_named(phase, name, &payload)
    }

    /// `client_information` — play-phase re-announce (render distance,
    /// locale, ...) after the configuration-phase copy; vanilla emits
    /// this whenever a broadcast-visible setting like view distance
    /// changes so the server re-centers the client's chunk view.
    pub fn send_client_information(
        &mut self,
        view_distance: i8,
        options: &ClientInformationOptions,
    ) -> Result<(), String> {
        let payload = build_client_information(view_distance, self.codec.capabilities(), options);
        self.send_named(PacketPhase::Play, "client_information", &payload)
    }

    /// `player_abilities` — flags byte; only bit 0x02 (flying) is honoured
    /// server-side while `mayfly` is set.
    pub fn send_player_abilities(&mut self, flags: u8) -> Result<(), String> {
        let (name, payload) = encode_player_abilities(flags);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `client_command` — play-phase command varint (`0` = perform
    /// respawn, `1` = request stats); resolves to C2S `0x09` on 767 and
    /// `0x0c` on 777 via the packet table.
    pub fn send_client_command(&mut self, action: i32) -> Result<(), String> {
        let (name, payload) = encode_client_command(action);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// Death-screen `Respawn` button: `client_command` with the
    /// `PERFORM_RESPAWN` action (`0`).
    pub fn send_perform_respawn(&mut self) -> Result<(), String> {
        self.send_client_command(0)
    }

    /// `edit_book` — writable-book edits on the stack in `slot`.
    pub fn send_edit_book(
        &mut self,
        slot: i32,
        pages: &[&str],
        title: Option<&str>,
    ) -> Result<(), String> {
        let (name, payload) = encode_edit_book(slot, pages, title)?;
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `set_command_block` — command-block editor update (gamemaster only).
    pub fn send_set_command_block(
        &mut self,
        pos: [i32; 3],
        command: &str,
        mode: i32,
        track_output: bool,
        conditional: bool,
        automatic: bool,
    ) -> Result<(), String> {
        let (name, payload) =
            encode_set_command_block(pos, command, mode, track_output, conditional, automatic);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `set_command_minecart` — command-minecart update (gamemaster only).
    pub fn send_set_command_minecart(
        &mut self,
        entity_id: i32,
        command: &str,
        track_output: bool,
    ) -> Result<(), String> {
        let (name, payload) = encode_set_command_minecart(entity_id, command, track_output);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `set_beacon` — beacon primary/secondary effect selection.
    pub fn send_set_beacon(
        &mut self,
        primary: Option<i32>,
        secondary: Option<i32>,
    ) -> Result<(), String> {
        let (name, payload) = encode_set_beacon(primary, secondary);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `select_trade` — pick villager trade `index` in the open menu.
    pub fn send_select_trade(&mut self, index: i32) -> Result<(), String> {
        let (name, payload) = encode_select_trade(index);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `place_recipe` — recipe-book place-recipe request.
    pub fn send_place_recipe(
        &mut self,
        window_id: u8,
        recipe: &str,
        make_all: bool,
    ) -> Result<(), String> {
        let (name, payload) = encode_place_recipe(window_id, recipe, make_all);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `recipe_book_change_settings` — book type/open/filter flags.
    pub fn send_recipe_book_change_settings(
        &mut self,
        book_type: i32,
        book_open: bool,
        filter_active: bool,
    ) -> Result<(), String> {
        let (name, payload) =
            encode_recipe_book_change_settings(book_type, book_open, filter_active);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `recipe_book_seen_recipe` — mark `recipe` as seen.
    pub fn send_recipe_book_seen_recipe(&mut self, recipe: &str) -> Result<(), String> {
        let (name, payload) = encode_recipe_book_seen_recipe(recipe);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `rename_item` — anvil rename text.
    pub fn send_rename_item(&mut self, name: &str) -> Result<(), String> {
        let (name, payload) = encode_rename_item(name);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `container_slot_state_changed` — crafter-grid slot toggle.
    pub fn send_container_slot_state_changed(
        &mut self,
        slot_id: i32,
        window_id: i32,
        enabled: bool,
    ) -> Result<(), String> {
        let (name, payload) = encode_container_slot_state_changed(slot_id, window_id, enabled);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `seen_advancements` — open the advancements tab (`Some`) or close the
    /// screen (`None`).
    pub fn send_seen_advancements(&mut self, tab: Option<&str>) -> Result<(), String> {
        let (name, payload) = encode_seen_advancements(tab);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `teleport_to_entity` — spectate-target request by entity UUID.
    pub fn send_teleport_to_entity(&mut self, uuid: [u8; 16]) -> Result<(), String> {
        let (name, payload) = encode_teleport_to_entity(uuid);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `lock_difficulty` — difficulty-lock flag (server enforces OP>=2).
    pub fn send_lock_difficulty(&mut self, locked: bool) -> Result<(), String> {
        let (name, payload) = encode_lock_difficulty(locked);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `block_entity_tag_query` — `/data get block ...` NBT query.
    pub fn send_block_entity_tag_query(
        &mut self,
        transaction_id: i32,
        pos: [i32; 3],
    ) -> Result<(), String> {
        let (name, payload) = encode_block_entity_tag_query(transaction_id, pos);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `entity_tag_query` — `/data get entity ...` NBT query.
    pub fn send_entity_tag_query(
        &mut self,
        transaction_id: i32,
        entity_id: i32,
    ) -> Result<(), String> {
        let (name, payload) = encode_entity_tag_query(transaction_id, entity_id);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `change_difficulty` — OP-level difficulty change.
    pub fn send_change_difficulty(&mut self, difficulty: u8) -> Result<(), String> {
        let (name, payload) = encode_change_difficulty(difficulty);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `chat_ack` — acknowledge `count` displayed chat messages.
    pub fn send_chat_ack(&mut self, count: i32) -> Result<(), String> {
        let (name, payload) = encode_chat_ack(count);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `chat_command_signed` — a chat-signed `/command`.
    pub fn send_chat_command_signed(
        &mut self,
        command: &str,
        timestamp_millis: i64,
        salt: i64,
        signatures: &[(String, [u8; MESSAGE_SIGNATURE_BYTES])],
        last_seen: (i32, [u8; LAST_SEEN_BITSET_BYTES]),
    ) -> Result<(), String> {
        let (name, payload) =
            encode_chat_command_signed(command, timestamp_millis, salt, signatures, last_seen)?;
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `chat_session_update` — publish the player's profile public key.
    pub fn send_chat_session_update(
        &mut self,
        session_id: [u8; 16],
        expires_at_millis: i64,
        public_key: &[u8],
        signature: &[u8],
    ) -> Result<(), String> {
        let (name, payload) =
            encode_chat_session_update(session_id, expires_at_millis, public_key, signature)?;
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `configuration_acknowledged` — accept a play `start_configuration`.
    pub fn send_configuration_acknowledged(&mut self) -> Result<(), String> {
        let (name, payload) = encode_configuration_acknowledged();
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `debug_sample_subscription` — subscribe to a remote debug sample stream.
    pub fn send_debug_sample_subscription(&mut self, sample_type: i32) -> Result<(), String> {
        let (name, payload) = encode_debug_sample_subscription(sample_type);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `jigsaw_generate` — regenerate a jigsaw block's structure.
    pub fn send_jigsaw_generate(
        &mut self,
        pos: [i32; 3],
        levels: i32,
        keep_jigsaws: bool,
    ) -> Result<(), String> {
        let (name, payload) = encode_jigsaw_generate(pos, levels, keep_jigsaws);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `move_player_status_only` — the on-ground bit without a position delta.
    pub fn send_move_player_status_only(&mut self, on_ground: bool) -> Result<(), String> {
        let (name, payload) = encode_move_player_status_only(on_ground);
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `set_jigsaw_block` — save the jigsaw editor's placement.
    pub fn send_set_jigsaw_block(&mut self, placement: &JigsawPlacement) -> Result<(), String> {
        let (name, payload) = encode_set_jigsaw_block(placement)?;
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `set_structure_block` — save the structure block screen's action.
    pub fn send_set_structure_block(
        &mut self,
        update: &StructureBlockUpdate,
    ) -> Result<(), String> {
        let (name, payload) = encode_set_structure_block(update)?;
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// `sign_update` — commit the sign editor's four lines.
    pub fn send_sign_update(
        &mut self,
        pos: [i32; 3],
        is_front_text: bool,
        lines: [&str; 4],
    ) -> Result<(), String> {
        let (name, payload) = encode_sign_update(pos, is_front_text, lines)?;
        self.send_named(PacketPhase::Play, name, &payload)
    }

    /// One-line account of clientbound play frames that did not become a
    /// modeled [`PlayEvent`]; `None` when every frame was modeled. The counter
    /// itself stays private so a session can report it without mutating it.
    pub fn unmodeled_s2c_summary(&self) -> Option<String> {
        self.s2c_ledger.summary()
    }

    /// Number of clientbound play frames accounted without a client model.
    pub fn unmodeled_s2c_frames(&self) -> u64 {
        self.s2c_ledger.frames()
    }

    pub fn recv_play(&mut self, timeout: Duration) -> Result<Option<PlayEvent>, String> {
        let Some((pid, body)) = self.recv_raw(timeout)? else {
            self.pump_audio();
            return Ok(None);
        };
        self.pump_audio();
        let event = self
            .decode_play_event(pid, &body)
            .map_err(|err| format!("play packet 0x{pid:02x}: {err}"))?;
        self.record_play_state(&event);
        Ok(Some(event))
    }

    /// Opt-in receiver for custom channels alongside ordinary play packets.
    /// The established `recv_play` API retains its original event behavior.
    pub fn recv_play_with_custom_channels(
        &mut self,
        timeout: Duration,
    ) -> Result<Option<ClientPlayEvent>, String> {
        let Some((pid, body)) = self.recv_raw(timeout)? else {
            self.pump_audio();
            return Ok(None);
        };
        self.pump_audio();
        if self.s2c_name(PacketPhase::Play, pid).as_deref() == Some("custom_payload") {
            return decode_custom_payload_packet(&body)
                .map(ClientPlayEvent::CustomChannel)
                .map(Some);
        }
        let event = self
            .decode_play_event(pid, &body)
            .map_err(|err| format!("play packet 0x{pid:02x}: {err}"))?;
        self.record_play_state(&event);
        Ok(Some(ClientPlayEvent::Play(event)))
    }

    fn record_play_state(&mut self, event: &PlayEvent) {
        match event {
            PlayEvent::GameEvent { event: 3, value } if matches!(*value, 0.0 | 1.0 | 2.0 | 3.0) => {
                self.game_mode = Some(*value as u8);
            }
            PlayEvent::GameEvent { event: 11, value } => {
                self.show_death_screen = *value == 0.0;
            }
            PlayEvent::SystemChat { text, .. } | PlayEvent::DisguisedChat { text, .. } => {
                if self.chat_log.len() >= 256 {
                    self.chat_log.pop_front();
                }
                self.chat_log.push_back(ChatLogEntry {
                    index: None,
                    signature: None,
                    text: text.clone(),
                });
            }
            PlayEvent::PlayerChat {
                index,
                signature,
                text,
                ..
            } => {
                if self.chat_log.len() >= 256 {
                    self.chat_log.pop_front();
                }
                self.chat_log.push_back(ChatLogEntry {
                    index: Some(*index),
                    signature: *signature,
                    text: text.clone(),
                });
            }
            PlayEvent::TickingState { tick_rate, frozen } => {
                self.tick_rate = *tick_rate;
                self.is_frozen = *frozen;
            }
            PlayEvent::TickingStep { steps } => {
                self.ticking_steps = self.ticking_steps.saturating_add(*steps as u64);
            }
            PlayEvent::SetChunkCacheRadius(radius) => self.requested_view_distance = Some(*radius),
            PlayEvent::SetSimulationDistance(distance) => {
                self.simulation_distance = Some(*distance)
            }
            PlayEvent::SetDefaultSpawnPosition { pos, angle } => {
                self.default_spawn_position = Some((*pos, *angle));
            }
            PlayEvent::SetBorderWarningDelay { warning_time } => {
                self.border_warning_delay = Some(*warning_time);
            }
            PlayEvent::SetBorderWarningDistance { warning_blocks } => {
                self.border_warning_distance = Some(*warning_blocks);
            }
            PlayEvent::MoveVehicle {
                x,
                y,
                z,
                yaw,
                pitch,
            } => {
                self.move_vehicle_pose = Some(([*x, *y, *z], [*yaw, *pitch]));
            }
            PlayEvent::ChatCompletions { action, entries } => match action {
                0 => {
                    for entry in entries {
                        if self.command_completions.len() >= 1024 {
                            break;
                        }
                        if !self.command_completions.contains(entry) {
                            self.command_completions.push(entry.clone());
                        }
                    }
                }
                1 => self
                    .command_completions
                    .retain(|entry| !entries.contains(entry)),
                2 => self.command_completions.clone_from(entries),
                _ => {}
            },
            PlayEvent::CommandSuggestions { .. } => {
                self.latest_command_suggestions = Some(event.clone());
            }
            PlayEvent::StoreCookie { key, payload } => {
                if payload.len() <= 5120
                    && (self.cookies.contains_key(key) || self.cookies.len() < 256)
                {
                    self.cookies.insert(key.clone(), payload.clone());
                }
            }
            PlayEvent::ChangeDifficulty { difficulty, locked } => {
                self.difficulty = Some((*difficulty, *locked));
            }
            PlayEvent::PlayerAbilities {
                flags,
                flying_speed,
                walking_speed,
            } => {
                self.player_abilities = Some((*flags, *flying_speed, *walking_speed));
            }
            PlayEvent::SetCarriedItem(slot) => self.selected_hotbar_slot = Some(*slot),
            PlayEvent::Cooldown { item, ticks } => {
                if self.item_cooldowns.contains_key(item) || self.item_cooldowns.len() < 512 {
                    self.item_cooldowns.insert(*item, *ticks);
                }
            }
            PlayEvent::ResetChat => self.chat_log.clear(),
            PlayEvent::DeleteChat {
                message_index,
                signature,
            } => {
                if let Some(index) = message_index {
                    self.chat_log.retain(|entry| entry.index != Some(*index));
                } else if let Some(signature) = signature {
                    self.chat_log
                        .retain(|entry| entry.signature.as_ref() != Some(signature));
                }
            }
            PlayEvent::SetCamera { .. }
            | PlayEvent::OpenBook { .. }
            | PlayEvent::OpenSignEditor { .. }
            | PlayEvent::TabList { .. }
            | PlayEvent::PlaceGhostRecipe { .. }
            | PlayEvent::TagQuery { .. }
            | PlayEvent::SetProjectilePower { .. }
            | PlayEvent::CustomReportDetails(_)
            | PlayEvent::ServerLinks(_)
            | PlayEvent::BlockChangedAck(_)
            | PlayEvent::ClearTitles
            | PlayEvent::PlayerCombatEnd { .. }
            | PlayEvent::PlayerCombatEnter
            | PlayEvent::PlayerCombatKill { .. }
            | PlayEvent::ResourcePackPop { .. }
            | PlayEvent::ResourcePackPush { .. }
            | PlayEvent::PlayerInfoRemove { .. }
            | PlayEvent::PlayerLookAt { .. } => {
                if self.pending_ui_events.len() == 128 {
                    self.pending_ui_events.pop_front();
                }
                self.pending_ui_events.push_back(event.clone());
            }
            _ => {}
        }
    }

    /// Retain one decoded sound event bounded for non-audio consumers and
    /// feed the live audio runtime when one is installed.
    fn ingest_sound_event(&mut self, ev: WireSoundEvent) {
        if self.sound_events.len() >= crate::audio_out::pending_wire_event_bound() {
            self.sound_events.pop_front();
        }
        if let Some(rt) = &mut self.audio {
            rt.ingest(&ev);
        }
        self.sound_events.push_back(ev);
    }

    fn ingest_stop_sound(&mut self, s: WireStopSound) {
        if self.stop_sound_events.len() >= crate::audio_out::pending_wire_event_bound() {
            self.stop_sound_events.pop_front();
        }
        if let Some(rt) = &mut self.audio {
            rt.ingest_stop(&s);
        }
        self.stop_sound_events.push_back(s);
    }

    /// Retain one decoded `system_chat` NBT payload bounded for consumers
    /// needing the raw component.
    fn ingest_chat_event(&mut self, ev: WireChatEvent) {
        if self.chat_events.len() >= crate::audio_out::pending_wire_event_bound() {
            self.chat_events.pop_front();
        }
        self.chat_events.push_back(ev);
    }

    /// Render whatever audio is due; cheap when nothing is installed or
    /// no wall-clock time has passed.
    fn pump_audio(&mut self) {
        if let Some(rt) = &mut self.audio {
            rt.pump();
        }
    }

    /// Listener pose update from the position packets the session runner
    /// already sends every tick — feet position; `None` look angles keep
    /// the last seen values (position-only packets carry none).
    fn audio_listener(&mut self, x: f64, y: f64, z: f64, yaw: Option<f32>, pitch: Option<f32>) {
        if let Some(rt) = &mut self.audio {
            rt.update_listener([x, y, z], yaw, pitch);
        }
    }

    fn decode_play_event(&mut self, pid: i32, body: &[u8]) -> Result<PlayEvent, String> {
        match self.s2c_name(PacketPhase::Play, pid).as_deref() {
            Some("login") => {
                let mut r = WireReader::new(body);
                let entity_id = r.read_i32()?;
                let is_hardcore = r.read_bool()?;
                let dim_count = usize::try_from(r.read_varint()?)
                    .map_err(|_| "negative dimension count".to_string())?;
                for _ in 0..dim_count {
                    let _ = r.read_string(256)?;
                }
                let _max_players = r.read_varint()?;
                let _view_distance = r.read_varint()?;
                let _sim_distance = r.read_varint()?;
                let _reduced_debug = r.read_bool()?;
                let show_death_screen = r.read_bool()?;
                let _limited_crafting = r.read_bool()?;
                let (dim_type_id, dim_name, game_mode, is_flat) = self.parse_spawn_info(&mut r)?;
                self.is_flat = is_flat;
                if self.wire_26x() {
                    let _online_mode = r.read_bool()?;
                }
                let _enforces_secure_chat = r.read_bool()?;
                let dimension = self.resolve_dimension(dim_type_id, dim_name);
                self.dimension = dimension.clone();
                self.game_mode = Some(game_mode);
                self.show_death_screen = show_death_screen;
                Ok(PlayEvent::JoinGame {
                    entity_id,
                    dimension,
                    hardcore: is_hardcore,
                })
            }
            Some("respawn") => {
                let mut r = WireReader::new(body);
                let (dim_type_id, dim_name, game_mode, is_flat) = self.parse_spawn_info(&mut r)?;
                self.is_flat = is_flat;
                let _data_kept = r.read_u8()?;
                let dimension = self.resolve_dimension(dim_type_id, dim_name);
                self.dimension = dimension.clone();
                self.game_mode = Some(game_mode);
                Ok(PlayEvent::Respawn { dimension })
            }
            Some("keep_alive") => {
                let id = WireReader::new(body).read_i64()?;
                Ok(PlayEvent::KeepAlive(id))
            }
            Some("player_position") => {
                let mut r = WireReader::new(body);
                let (teleport_id, x, y, z, yaw, pitch, flags) = if self.wire_26x() {
                    // 26.x: teleport id first, then position/velocity doubles,
                    // yaw/pitch and an Int relative-flag bitmask.
                    let teleport_id = r.read_varint()?;
                    let x = r.read_f64()?;
                    let y = r.read_f64()?;
                    let z = r.read_f64()?;
                    let _vx = r.read_f64()?;
                    let _vy = r.read_f64()?;
                    let _vz = r.read_f64()?;
                    let yaw = r.read_f32()?;
                    let pitch = r.read_f32()?;
                    let flags = r.read_i32()?;
                    (teleport_id, x, y, z, yaw, pitch, flags)
                } else {
                    let x = r.read_f64()?;
                    let y = r.read_f64()?;
                    let z = r.read_f64()?;
                    let yaw = r.read_f32()?;
                    let pitch = r.read_f32()?;
                    let flags = i32::from(r.read_u8()?);
                    let teleport_id = r.read_varint()?;
                    (teleport_id, x, y, z, yaw, pitch, flags)
                };
                Ok(PlayEvent::Teleport(TeleportSync {
                    x,
                    y,
                    z,
                    yaw,
                    pitch,
                    flags,
                    teleport_id,
                }))
            }
            Some("chunk_batch_start") => Ok(PlayEvent::ChunkBatchStart),
            Some("level_chunk_with_light") => {
                let chunk = decode_chunk_packet_profiled(
                    body,
                    self.dimension.section_count(),
                    self.biome_count,
                    ChunkDecodeProfile {
                        state_count: self.block_state_count,
                        heightmaps_are_records: self.wire_26x(),
                        byte_array_light_masks: self.wire_26x(),
                    },
                )?;
                Ok(PlayEvent::ChunkData(Box::new(chunk)))
            }
            Some("chunk_batch_finished") => {
                let batch_size = WireReader::new(body).read_varint()?;
                Ok(PlayEvent::ChunkBatchFinished(batch_size))
            }
            Some("light_update") => {
                let (cx, cz, light) = decode_update_light_packet(
                    body,
                    self.dimension.section_count(),
                    self.wire_26x(),
                )?;
                Ok(PlayEvent::UpdateLight { cx, cz, light })
            }
            Some("block_update") => {
                let mut r = WireReader::new(body);
                let pos = r.read_position()?;
                let state_id = u32::try_from(r.read_varint()?)
                    .map_err(|_| "negative block state id".to_string())?;
                Ok(PlayEvent::BlockUpdate { pos, state_id })
            }
            Some("section_blocks_update") => {
                let updates = decode_section_blocks_update(body)?;
                Ok(PlayEvent::SectionBlocksUpdate(updates))
            }
            Some("forget_level_chunk") => {
                let mut r = WireReader::new(body);
                // ChunkPos is a big-endian i64: cz in high 32 bits, cx in low 32 bits.
                let cz = r.read_i32()?;
                let cx = r.read_i32()?;
                Ok(PlayEvent::UnloadChunk { cx, cz })
            }
            Some("set_chunk_cache_center") => {
                let mut r = WireReader::new(body);
                let cx = r.read_varint()?;
                let cz = r.read_varint()?;
                Ok(PlayEvent::SetCenterChunk { cx, cz })
            }
            Some("set_health") => {
                let mut r = WireReader::new(body);
                let health = r.read_f32()?;
                let food = r.read_varint()?;
                let saturation = r.read_f32()?;
                Ok(PlayEvent::SetHealth {
                    health,
                    food,
                    saturation,
                })
            }
            Some("system_chat") => {
                let mut r = WireReader::new(body);
                // Retain the raw anonymous-NBT component for consumers that
                // need styled/translatable content; the PlayEvent keeps the
                // extracted plain text (frozen downstream shape).
                let nbt_bytes = match read_nbt_raw(&mut r) {
                    Ok(bytes) => bytes.to_vec(),
                    Err(err) => {
                        // audit lane-unbiased-audit-1 P1-3: this used to become
                        // an empty chat line with no diagnostic anywhere. The
                        // event shape stays (empty text), the failure does not
                        // vanish.
                        self.note_s2c(
                            pid,
                            S2cUnmodeled::InvalidBody,
                            Some("system_chat"),
                            Some(&err),
                        );
                        Vec::new()
                    }
                };
                let overlay = r.read_bool()?;
                let text = if nbt_bytes.is_empty() {
                    String::new()
                } else {
                    match WireReader::new(&nbt_bytes).read_nbt() {
                        Ok(value) => value.extract_text(),
                        Err(err) => {
                            self.note_s2c(
                                pid,
                                S2cUnmodeled::InvalidBody,
                                Some("system_chat"),
                                Some(&format!("component text: {err}")),
                            );
                            String::new()
                        }
                    }
                };
                if !nbt_bytes.is_empty() {
                    self.ingest_chat_event(WireChatEvent { nbt_bytes, overlay });
                }
                Ok(PlayEvent::SystemChat { text, overlay })
            }
            Some("disconnect") => {
                let msg = match WireReader::new(body).read_nbt().map(|v| v.extract_text()) {
                    Ok(text) => text,
                    Err(err) => {
                        // A generic "disconnected by server" hid the reason and
                        // the decode failure behind the same string.
                        self.note_s2c(
                            pid,
                            S2cUnmodeled::InvalidBody,
                            Some("disconnect"),
                            Some(&err),
                        );
                        "disconnected by server".to_string()
                    }
                };
                Ok(PlayEvent::Disconnect(msg))
            }
            Some("sound_effect") | Some("sound_entity") => {
                // 767 layout only: on the 26.x wire these packets carry a
                // different shape, so they stay undecoded `Other`s rather
                // than mis-parsed audio.
                let name = self.s2c_name(PacketPhase::Play, pid);
                if !self.wire_26x() {
                    let entity_bound = name.as_deref() == Some("sound_entity");
                    match decode_play_sound_body(body, entity_bound) {
                        Ok(ev) => self.ingest_sound_event(ev),
                        // audit P1-3: a failed sound decode used to be dropped
                        // twice (no ingest, then `Other`), unobservably.
                        Err(err) => self.note_s2c(
                            pid,
                            S2cUnmodeled::InvalidBody,
                            name.as_deref(),
                            Some(&err),
                        ),
                    }
                } else {
                    self.note_wire_26x_play_fallback(pid, name.as_deref());
                }
                Ok(PlayEvent::Other(pid))
            }
            Some("stop_sound") => {
                let name = self.s2c_name(PacketPhase::Play, pid);
                if !self.wire_26x() {
                    match decode_stop_sound_body(body) {
                        Ok(s) => self.ingest_stop_sound(s),
                        Err(err) => self.note_s2c(
                            pid,
                            S2cUnmodeled::InvalidBody,
                            name.as_deref(),
                            Some(&err),
                        ),
                    }
                } else {
                    self.note_wire_26x_play_fallback(pid, name.as_deref());
                }
                Ok(PlayEvent::Other(pid))
            }
            // --- audit lane-unbiased-audit-1 P1-2: the nine undecoded families.
            //
            // Seven carry a shape that the vanilla `StreamCodec` alone fully
            // determines, so they are validated and then accounted for (no
            // consumer owns them yet, and `PlayEvent` cannot be extended from
            // this lane — see [`S2cLedger`]).
            Some("add_experience_orb") if !self.wire_26x() => {
                let orb = decode_add_experience_orb(body)?;
                Ok(PlayEvent::AddExperienceOrb {
                    eid: orb.entity_id,
                    x: orb.x,
                    y: orb.y,
                    z: orb.z,
                    amount: orb.amount,
                })
            }
            Some("bundle_delimiter") if !self.wire_26x() => {
                decode_bundle_delimiter(body)?;
                if self.in_packet_bundle {
                    self.in_packet_bundle = false;
                    self.completed_bundles = self.completed_bundles.saturating_add(1);
                } else {
                    self.in_packet_bundle = true;
                }
                Ok(PlayEvent::BundleDelimiter)
            }
            Some("custom_payload") if !self.wire_26x() => {
                // `recv_play_with_custom_channels` still surfaces the typed
                // channel event; this arm makes the default `recv_play` path
                // validate the frame instead of ignoring it.
                let frame = decode_play_custom_payload(body);
                self.note_decoded_summary(
                    pid,
                    "custom_payload",
                    frame.map(|frame| {
                        let bytes = frame.payload.len();
                        match frame.brand {
                            Some(brand) => format!(
                                "channel {} (brand {brand:?}), {bytes} bytes",
                                frame.channel
                            ),
                            None => format!("channel {}, {bytes} bytes", frame.channel),
                        }
                    }),
                );
                Ok(PlayEvent::Other(pid))
            }
            Some("debug_sample") if !self.wire_26x() => {
                let sample = decode_debug_sample(body);
                self.note_decoded_summary(
                    pid,
                    "debug_sample",
                    sample.map(|sample| {
                        format!(
                            "type {} with {} samples",
                            sample.sample_type, sample.samples
                        )
                    }),
                );
                Ok(PlayEvent::Other(pid))
            }
            Some("recipe") if !self.wire_26x() => {
                // `ClientPacketListener.handleUpdateRecipes` applies the
                // settings to `ClientRecipeBook` and then switches on the
                // `State` enum (`aee.a`): `INIT` replaces the unlocked and
                // highlighted sets, `ADD` inserts, `REMOVE` deletes. The
                // decoded envelope is therefore a real consumer event, not an
                // accounted `Other`.
                let update = decode_recipe_book_update(body);
                match update {
                    Ok(update) => Ok(PlayEvent::RecipeBookUpdate(Box::new(update))),
                    Err(err) => {
                        self.note_s2c(pid, S2cUnmodeled::InvalidBody, Some("recipe"), Some(&err));
                        Ok(PlayEvent::Other(pid))
                    }
                }
            }
            Some("start_configuration") if !self.wire_26x() => {
                decode_start_configuration(body)?;
                Ok(PlayEvent::StartConfiguration)
            }
            Some("update_tags") if !self.wire_26x() => {
                let registries = decode_update_tags(body)?;
                self.tag_registry_count = registries.len();
                Ok(PlayEvent::UpdateTags { registries })
            }
            // `commands` and `update_recipes` decode into the client's packet
            // state rather than a `PlayEvent`: no consumer owns a command
            // dispatcher or a recipe table yet, and both are whole-graph bodies
            // a `PlayEvent` would have to clone on every join.
            Some("commands") if !self.wire_26x() => {
                let graph = decode_commands(body);
                let summary = graph
                    .as_ref()
                    .map(|graph| {
                        format!(
                            "{} nodes, root {}, {} executable, {} top-level",
                            graph.nodes.len(),
                            graph.root,
                            graph.executable_count(),
                            graph.top_level_literals().len()
                        )
                    })
                    .map_err(Clone::clone);
                if let Ok(graph) = graph {
                    self.command_graph = Some(graph);
                }
                self.note_decoded_summary(pid, "commands", summary);
                Ok(PlayEvent::Other(pid))
            }
            Some("update_recipes") if !self.wire_26x() => {
                let entries = decode_update_recipes(body);
                let summary = entries
                    .as_ref()
                    .map(|entries| {
                        let serializers = entries
                            .iter()
                            .map(|entry| entry.serializer)
                            .collect::<BTreeSet<_>>()
                            .len();
                        format!("{} recipes across {serializers} serializers", entries.len())
                    })
                    .map_err(Clone::clone);
                if let Ok(entries) = entries {
                    self.recipe_entries = entries;
                }
                self.note_decoded_summary(pid, "update_recipes", summary);
                Ok(PlayEvent::Other(pid))
            }
            // Extended 767 play families (entities, world, containers, HUD).
            // On the 26.x wire these packets carry different shapes, so they
            // stay undecoded `Other`s rather than mis-parsed.
            Some(name) if !self.wire_26x() => match decode_extended_play_event(name, body)? {
                Some(event) => Ok(event),
                // Every 767 play family now has a shape owner; a `None` here is
                // a table entry the extended decoder does not read yet.
                None => {
                    self.note_s2c(pid, S2cUnmodeled::NoShapeOwner, Some(name), None);
                    Ok(PlayEvent::Other(pid))
                }
            },
            _ => {
                // 26.x wire (every family decoder is 767-shaped) or an id the
                // table does not name. Either way the drop is counted and the
                // first frame of each family is reported once per session.
                let name = self.s2c_name(PacketPhase::Play, pid);
                if self.wire_26x() {
                    self.note_wire_26x_play_fallback(pid, name.as_deref());
                } else {
                    let cause = if name.is_some() {
                        S2cUnmodeled::NoShapeOwner
                    } else {
                        S2cUnmodeled::UnknownPacketId
                    };
                    self.note_s2c(pid, cause, name.as_deref(), None);
                }
                Ok(PlayEvent::Other(pid))
            }
        }
    }

    /// Decode one clientbound play body by protocol-table `name` — resolves
    /// the name through the active version's table and runs the same dispatch
    /// the receive loop uses, including the extended-family fallback. Returns
    /// `Err` when the name is not in the play clientbound table or the body
    /// fails its shape owner; packets the active wire profile does not model
    /// surface as `PlayEvent::Other(pid)`.
    pub fn decode_play_event_by_name(
        &mut self,
        name: &str,
        body: &[u8],
    ) -> Result<PlayEvent, String> {
        let pid = self
            .codec
            .table()
            .packet_id(PacketPhase::Play, PacketDir::Clientbound, name)
            .ok_or_else(|| format!("no play clientbound packet named {name}"))?;
        self.decode_play_event(i32::try_from(pid).map_err(|_| "packet id overflow")?, body)
    }

    /// Record one accounted-but-unmodeled clientbound play frame and print the
    /// once-per-session diagnostic for its `(packet, cause)` pair.
    fn note_s2c(
        &mut self,
        pid: i32,
        cause: S2cUnmodeled,
        name: Option<&str>,
        detail: Option<&str>,
    ) {
        let Some(message) = self.s2c_ledger.note(pid, cause, name) else {
            return;
        };
        match detail {
            Some(detail) => eprintln!("megu-client: {message}: {detail}"),
            None => eprintln!("megu-client: {message}"),
        }
    }

    /// [`Self::note_s2c`] for a family that *was* decoded: a validation failure
    /// is reported as such, a success is accounted as "decoded, no consumer".
    fn note_decoded_summary(&mut self, pid: i32, name: &str, result: Result<String, String>) {
        match result {
            Ok(summary) => self.note_s2c(
                pid,
                S2cUnmodeled::DecodedNoConsumer,
                Some(name),
                Some(&summary),
            ),
            Err(err) => {
                self.note_s2c(pid, S2cUnmodeled::InvalidBody, Some(name), Some(&err));
            }
        }
    }

    /// audit lane-unbiased-audit-1 P1-1: `--mc-version 26.x` disables every
    /// 767-shaped family decoder, so most play packets fall through to
    /// [`PlayEvent::Other`]. That consequence used to be invisible; it now
    /// produces one session-level warning (never one per packet) plus the
    /// per-family tally, and [`Self::unmodeled_s2c_summary`] exposes the total.
    fn note_wire_26x_play_fallback(&mut self, pid: i32, name: Option<&str>) {
        if !self.warned_wire_26x_play {
            self.warned_wire_26x_play = true;
            eprintln!(
                "megu-client: 26.x play wire: the protocol-767 family decoders do not apply, so \
                 entity/container/HUD/effect packets are not modeled; each family is counted and \
                 reported once (see ProtocolClient::unmodeled_s2c_summary)"
            );
        }
        self.note_s2c(pid, S2cUnmodeled::OtherVersionWire, name, None);
    }

    fn recv_raw(&mut self, timeout: Duration) -> Result<Option<(i32, Vec<u8>)>, String> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(frame) = self.try_extract_frame()? {
                self.packets_rx += 1;
                return decode_packet_body(&frame, self.compression).map(Some);
            }
            let remaining = match deadline.checked_duration_since(Instant::now()) {
                Some(rem) if !rem.is_zero() => rem,
                _ => return Ok(None),
            };
            let _ = self.stream.set_read_timeout(Some(remaining));
            let mut tmp = [0u8; 8192];
            match self.stream.read(&mut tmp) {
                Ok(0) => return Err("connection closed by peer".to_string()),
                Ok(n) => {
                    if let Some(rx) = &mut self.cipher_rx {
                        rx.decrypt(&mut tmp[..n]);
                    }
                    self.read_buf.extend_from_slice(&tmp[..n]);
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    return Ok(None);
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(format!("TCP read error: {e}")),
            }
        }
    }

    fn try_extract_frame(&mut self) -> Result<Option<Vec<u8>>, String> {
        if self.read_buf.is_empty() {
            return Ok(None);
        }
        let mut value = 0u32;
        for (i, &byte) in self.read_buf.iter().take(5).enumerate() {
            if i == 4 && byte > 0x0f {
                return Err("packet length varint overflow".to_string());
            }
            value |= u32::from(byte & 0x7f) << (7 * i);
            let header_len = i + 1;
            if byte & 0x80 == 0 {
                let packet_len = value as usize;
                if packet_len > MAX_PACKET_SIZE {
                    return Err(format!("packet length {packet_len} exceeds limit"));
                }
                let total = header_len + packet_len;
                if self.read_buf.len() < total {
                    return Ok(None);
                }
                let frame = self.read_buf[header_len..total].to_vec();
                self.read_buf.drain(..total);
                return Ok(Some(frame));
            }
        }
        if self.read_buf.len() >= 5 {
            return Err("packet length varint exceeds 5 bytes".to_string());
        }
        Ok(None)
    }
}

/// The `client_information` fields beyond view distance that the vanilla
/// options sub-screens own: locale, chat visibility/colors, the
/// `cmy` model-part bitmask, `btg` main hand, and the server-listing
/// flag. `enable_text_filtering` stays `false` — vanilla gates it on the
/// server's secure-chat enforcement, which Megu does not implement.
#[derive(Clone, Debug, PartialEq)]
pub struct ClientInformationOptions {
    /// Locale tag sent as the packet's first string (`en_us`, `ja_jp`).
    pub language: String,
    /// `cmv` chat visibility: `0` shown, `1` commands only, `2` hidden.
    pub chat_visibility: i32,
    /// `options.chat.color`.
    pub chat_colors: bool,
    /// `Options.ax()` model-part bitmask (`cmy` `1 << ordinal`).
    pub skin_parts: u8,
    /// `btg` main hand: `0` left, `1` right.
    pub main_hand: i32,
    /// `options.allowServerListing`.
    pub allow_server_listings: bool,
}

impl Default for ClientInformationOptions {
    /// The values vanilla ships and older builds always announced.
    fn default() -> Self {
        Self {
            language: "en_us".to_string(),
            chat_visibility: 0,
            chat_colors: true,
            skin_parts: 0x7f,
            main_hand: 1,
            allow_server_listings: true,
        }
    }
}

/// The `client_information` body builder, shared by the configuration-phase
/// announce and the play-phase `client_information` packet. `caps` selects the
/// version's tail fields (`split_particle_status` appends the 1.21.2+ particle
/// status VarInt).
pub fn build_client_information(
    view_distance: i8,
    caps: &megu_proto::VersionCapabilities,
    options: &ClientInformationOptions,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(24);
    write_string(&mut out, &options.language);
    out.push(view_distance as u8);
    write_varint(&mut out, options.chat_visibility);
    out.push(u8::from(options.chat_colors));
    out.push(options.skin_parts);
    write_varint(&mut out, options.main_hand);
    out.push(0); // enable_text_filtering: vanilla gates on secure chat
    out.push(u8::from(options.allow_server_listings));
    if caps.split_particle_status {
        write_varint(&mut out, 0); // particle_status: all (1.21.2+)
    }
    out
}

// ---------------------------------------------------------------------------
// Server-list status ping (Handshake -> Status Request/Response -> Ping/Pong)
// ---------------------------------------------------------------------------

/// Bound on the status-response JSON document: vanilla favicons are a few
/// KiB of base64, so this leaves generous headroom without trusting the peer.
const MAX_STATUS_JSON_BYTES: usize = 1024 * 1024;
const MAX_STATUS_JSON_DEPTH: usize = 64;
const MAX_STATUS_JSON_NODES: usize = 16_384;

/// A completed `next_state = 1` server-list status exchange: the fields a
/// player or operator actually reads off a Multiplayer row, plus the
/// Ping/Pong round trip measured with a monotonic clock.
#[derive(Clone, Debug, PartialEq)]
pub struct ServerStatusPing {
    /// The `host` the Handshake carried (the original name even when a
    /// `_minecraft._tcp` SRV record moved the socket).
    pub host: String,
    /// The `port` the Handshake carried.
    pub port: u16,
    /// The socket address actually dialed after SRV/address resolution.
    pub resolved_addr: SocketAddr,
    /// The protocol version offered in the Handshake.
    pub requested_protocol: i32,
    /// `version.name` the server reported.
    pub version_name: String,
    /// `version.protocol` the server reported.
    pub protocol: i64,
    /// `true` when the reported protocol equals `requested_protocol`.
    pub protocol_match: bool,
    /// `players.online` / `players.max` the server reported.
    pub players_online: i64,
    pub players_max: i64,
    /// Display names from `players.sample` (the hover list), in order.
    pub player_sample: Vec<String>,
    /// Plain-text `description` (the MOTD).
    pub motd: String,
    /// Whether the server advertised a non-empty `favicon`.
    pub has_favicon: bool,
    /// Ping/Pong round trip in milliseconds (`Instant`-measured).
    pub rtt_ms: f64,
}

impl ServerStatusPing {
    /// Machine-readable single-line JSON, shaped like `SessionSummary`'s.
    pub fn to_json(&self) -> String {
        let sample = self
            .player_sample
            .iter()
            .map(|name| format!("\"{}\"", escape_json_string(name)))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            concat!(
                "{{",
                "\"status\":\"ok\",",
                "\"host\":\"{}\",",
                "\"port\":{},",
                "\"resolved_address\":\"{}\",",
                "\"requested_protocol\":{},",
                "\"version_name\":\"{}\",",
                "\"protocol\":{},",
                "\"protocol_match\":{},",
                "\"players_online\":{},",
                "\"players_max\":{},",
                "\"player_sample\":[{}],",
                "\"motd\":\"{}\",",
                "\"has_favicon\":{},",
                "\"rtt_ms\":{:.3}",
                "}}"
            ),
            escape_json_string(&self.host),
            self.port,
            self.resolved_addr,
            self.requested_protocol,
            escape_json_string(&self.version_name),
            self.protocol,
            self.protocol_match,
            self.players_online,
            self.players_max,
            sample,
            escape_json_string(&self.motd),
            self.has_favicon,
            self.rtt_ms,
        )
    }

    /// Plain-language operator output: version, players, MOTD, latency, icon.
    pub fn to_human(&self) -> String {
        let version = if self.protocol_match {
            format!("{} (protocol {})", self.version_name, self.protocol)
        } else {
            format!(
                "{} (protocol {}; you asked for {})",
                self.version_name, self.protocol, self.requested_protocol
            )
        };
        let players = if self.player_sample.is_empty() {
            format!("{} / {}", self.players_online, self.players_max)
        } else {
            format!(
                "{} / {} — {}",
                self.players_online,
                self.players_max,
                self.player_sample.join(", ")
            )
        };
        let motd = strip_format_codes(&self.motd);
        let motd = motd.replace(['\n', '\r'], " ");
        format!(
            "Server status for {}:{}\n  connected to: {}\n  version:      {}\n  players:      {}\n  motd:         {}\n  latency:      {:.1} ms\n  icon:         {}",
            self.host,
            self.port,
            self.resolved_addr,
            version,
            players,
            motd.trim(),
            self.rtt_ms,
            if self.has_favicon { "present" } else { "none" },
        )
    }
}

/// Remove `§`-prefixed formatting codes from a MOTD for terminal display.
fn strip_format_codes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\u{00a7}' {
            chars.next();
        } else {
            out.push(c);
        }
    }
    out
}

fn escape_json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// Monotonic ping nonce: nanoseconds since a process-fixed `Instant` epoch,
/// so the value is clock-independent and strictly monotonic for later calls
/// after a clock tick elapses — never `SystemTime`.
fn status_ping_nonce() -> i64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    let epoch = EPOCH.get_or_init(Instant::now);
    Instant::now().saturating_duration_since(*epoch).as_nanos() as i64
}

/// Run a server-list status ping against `host:port` speaking `version`'s
/// protocol: Handshake (`next_state = 1`), Status Request, Status Response
/// JSON, then a Ping/Pong round trip for the latency figure. The
/// `_minecraft._tcp` SRV lookup is the live one; see
/// [`ping_server_resolved`] for the injectable seam.
pub fn ping_server(
    host: &str,
    port: u16,
    version: megu_proto::ProtocolVersion,
    timeout: Duration,
) -> Result<ServerStatusPing, String> {
    ping_server_resolved(host, port, version, timeout, |h, p| {
        megu_proto::resolve_server_address(h, p).map_err(|e| e.to_string())
    })
}

/// [`ping_server`] with the `_minecraft._tcp` SRV / address lookup injected,
/// so tests can prove the SRV redirect and the original-host-preservation
/// rule without live DNS. Works identically for `1.21.1` (767) and `26.3`
/// (777): the status packet ids resolve through the version's table.
pub fn ping_server_resolved(
    host: &str,
    port: u16,
    version: megu_proto::ProtocolVersion,
    timeout: Duration,
    resolve: impl FnOnce(&str, u16) -> Result<Vec<SocketAddr>, String>,
) -> Result<ServerStatusPing, String> {
    let codec = megu_proto::VersionRouter::with_v767_and_v777()
        .select(version.number())
        .map_err(|e| e.to_string())?;
    let addrs = resolve(host, port)?;
    if addrs.is_empty() {
        return Err(format!(
            "resolve_server_address({host}:{port}) yielded no addresses"
        ));
    }
    let addr = format!("{host}:{port}");
    let stream = TcpStream::connect(addrs.as_slice())
        .map_err(|e| format!("failed to connect to {addr}: {e}"))?;
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let resolved_addr = stream.peer_addr().unwrap_or(addrs[0]);
    let mut client =
        ProtocolClient::on_stream(stream, codec, version, OnlineAuthOptions::default());

    let deadline = Instant::now() + timeout;

    // Handshake — original host/port even when the SRV lookup redirected the
    // TCP target (vanilla ServerNameResolver rule); next_state 1 = Status.
    let mut hs = Vec::new();
    write_varint(&mut hs, version.number());
    write_string(&mut hs, host);
    hs.extend_from_slice(&port.to_be_bytes());
    write_varint(&mut hs, 1);
    client.send_named(PacketPhase::Handshake, "handshake", &hs)?;

    // Status Request (no payload) -> Status Response carries the JSON.
    client.send_named(PacketPhase::Status, "status_request", &[])?;
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .ok_or_else(|| "status ping timed out".to_string())?;
    let Some((pid, body)) = client.recv_raw(remaining)? else {
        return Err("timed out waiting for status response".to_string());
    };
    if client.s2c_name(PacketPhase::Status, pid).as_deref() != Some("status_response") {
        return Err(format!(
            "expected status_response, received packet id {pid:#04x}"
        ));
    }
    let json_text = WireReader::new(&body).read_string(MAX_STATUS_JSON_BYTES)?;
    let mut status = parse_status_response(&json_text)?;

    // Ping Request -> Pong: the echoed payload must match exactly.
    let nonce = status_ping_nonce();
    let ping_start = Instant::now();
    client.send_named(PacketPhase::Status, "ping_request", &nonce.to_be_bytes())?;
    let rtt = loop {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(|| "status ping timed out".to_string())?;
        let Some((pid, body)) = client.recv_raw(remaining)? else {
            return Err("timed out waiting for pong".to_string());
        };
        if client.s2c_name(PacketPhase::Status, pid).as_deref() == Some("pong_response") {
            let echoed = WireReader::new(&body).read_i64()?;
            if echoed != nonce {
                return Err(format!(
                    "pong payload mismatch: sent {nonce}, server echoed {echoed}"
                ));
            }
            break ping_start.elapsed();
        }
    };

    status.host = host.to_string();
    status.port = port;
    status.resolved_addr = resolved_addr;
    status.requested_protocol = version.number();
    status.protocol_match = status.protocol == i64::from(version.number());
    status.rtt_ms = rtt.as_secs_f64() * 1000.0;
    Ok(status)
}

/// Parse the status-response JSON into a [`ServerStatusPing`]; the caller
/// fills the transport fields (`host`, `port`, `resolved_addr`,
/// `requested_protocol`, `protocol_match`, `rtt_ms`) afterwards.
fn parse_status_response(text: &str) -> Result<ServerStatusPing, String> {
    let root = parse_status_json(text)?;
    let version_name = root
        .get("version")
        .and_then(|v| v.get("name"))
        .and_then(JsonValue::as_str)
        .unwrap_or("unknown")
        .to_string();
    let protocol = root
        .get("version")
        .and_then(|v| v.get("protocol"))
        .and_then(JsonValue::as_i64)
        .ok_or_else(|| "status response missing numeric version.protocol".to_string())?;
    let players = root.get("players");
    let players_online = players
        .and_then(|p| p.get("online"))
        .and_then(JsonValue::as_i64)
        .unwrap_or(0);
    let players_max = players
        .and_then(|p| p.get("max"))
        .and_then(JsonValue::as_i64)
        .unwrap_or(0);
    let player_sample = players
        .and_then(|p| p.get("sample"))
        .map(|s| match s {
            JsonValue::Arr(items) => items
                .iter()
                .filter_map(|e| {
                    e.get("name")
                        .and_then(JsonValue::as_str)
                        .map(str::to_string)
                })
                .collect(),
            _ => Vec::new(),
        })
        .unwrap_or_default();
    let motd = root
        .get("description")
        .map(JsonValue::plain_text)
        .unwrap_or_default();
    let has_favicon = matches!(root.get("favicon"), Some(JsonValue::Str(s)) if !s.is_empty());
    Ok(ServerStatusPing {
        host: String::new(),
        port: 0,
        resolved_addr: SocketAddr::from(([0, 0, 0, 0], 0)),
        requested_protocol: 0,
        version_name,
        protocol,
        protocol_match: false,
        players_online,
        players_max,
        player_sample,
        motd,
        has_favicon,
        rtt_ms: 0.0,
    })
}

// ---------------------------------------------------------------------------
// Minimal bounded JSON parser for the status response (pure std)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum JsonValue {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<JsonValue>),
    Obj(Vec<(String, JsonValue)>),
}

impl JsonValue {
    pub(crate) fn get(&self, key: &str) -> Option<&JsonValue> {
        match self {
            Self::Obj(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub(crate) fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s),
            _ => None,
        }
    }

    pub(crate) fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Num(n) if n.fract() == 0.0 && n.abs() <= i64::MAX as f64 => Some(*n as i64),
            _ => None,
        }
    }

    /// Numeric value as `f64` (fractional values included).
    pub(crate) fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Num(n) => Some(*n),
            _ => None,
        }
    }

    /// Flatten a chat-component-shaped value into plain text: a bare string,
    /// an array of components, or `{text|translate, extra: [...]}`.
    fn plain_text(&self) -> String {
        match self {
            Self::Str(s) => s.clone(),
            Self::Arr(items) => items.iter().map(Self::plain_text).collect(),
            Self::Obj(_) => {
                let mut out = String::new();
                if let Some(t) = self.get("text").and_then(JsonValue::as_str) {
                    out.push_str(t);
                } else if let Some(t) = self.get("translate").and_then(JsonValue::as_str) {
                    out.push_str(t);
                }
                if let Some(extra) = self.get("extra") {
                    out.push_str(&extra.plain_text());
                }
                out
            }
            _ => String::new(),
        }
    }
}

fn parse_status_json(text: &str) -> Result<JsonValue, String> {
    decode_json_document(text, MAX_STATUS_JSON_NODES)
}

/// Crate-shared minimal JSON parser (status ping, asset indexes,
/// `sounds.json`). `max_nodes` bounds parser work on hostile input; parsing
/// itself is delegated to the canonical `megu_core::json` reader and lowered
/// into this module's [`JsonValue`] so callers keep their shape.
pub(crate) fn decode_json_document(text: &str, max_nodes: usize) -> Result<JsonValue, String> {
    let limits = megu_core::json::JsonLimits {
        max_depth: MAX_STATUS_JSON_DEPTH,
        max_nodes,
        max_bytes: usize::MAX,
    };
    megu_core::json::parse_json_with_limits(text, limits, false)
        .map(json_value_from_core)
        .map_err(|e| e.to_string())
}

// Keep the crate-shared parser API used by sound asset loading.
pub(crate) use decode_json_document as parse_json;

fn json_value_from_core(value: megu_core::json::JsonValue) -> JsonValue {
    match value {
        megu_core::json::JsonValue::Null => JsonValue::Null,
        megu_core::json::JsonValue::Bool(b) => JsonValue::Bool(b),
        megu_core::json::JsonValue::Number(n) => JsonValue::Num(n),
        megu_core::json::JsonValue::String(s) => JsonValue::Str(s),
        megu_core::json::JsonValue::Array(items) => {
            JsonValue::Arr(items.into_iter().map(json_value_from_core).collect())
        }
        megu_core::json::JsonValue::Object(entries) => JsonValue::Obj(
            entries
                .into_iter()
                .map(|(key, value)| (key, json_value_from_core(value)))
                .collect(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncated_fixed_width_read_preserves_cursor() {
        let mut reader = WireReader::new(&[0xff, 0x12, 0x34]);
        assert_eq!(reader.read_u8().unwrap(), 0xff);
        assert_eq!(
            reader.read_uuid().unwrap_err(),
            "truncated wire field: needed 16 bytes, 2 remaining"
        );
        assert_eq!(reader.read_u16().unwrap(), 0x1234);
        assert_eq!(reader.remaining(), 0);
    }

    /// `0x75` / `ClientboundUpdateAttributesPacket` in Protocol 767 encodes
    /// `AttributeModifier` as `(ResourceLocation id, Double amount, VarInt
    /// operation)` — `buu.<clinit>` composes `akr.b, yv.j, buu$a.e` and
    /// `aga$a.a` is that same triple — so a modifier-carrying row must decode
    /// from an id string. This fails on the retired decoder, which read a
    /// 16-byte UUID (the 1.20.4 form): the first 16 bytes of the id were eaten
    /// as an id and the row failed closed, dropping the packet a vanilla
    /// server always sends.
    #[test]
    fn update_attributes_modifier_ids_are_protocol_767_resource_locations() {
        let mut body = Vec::new();
        write_varint(&mut body, 42); // entity id
        write_varint(&mut body, 1); // one attribute snapshot
        write_varint(&mut body, 5); // generic.max_health
        body.extend_from_slice(&0.3f64.to_be_bytes());
        write_varint(&mut body, 1); // one modifier
        write_string(&mut body, "minecraft:enchantment.swift_sneak");
        body.extend_from_slice(&0.45f64.to_be_bytes());
        write_varint(&mut body, 0); // add_value

        let event = decode_extended_play_event("update_attributes", &body)
            .expect("the modifier row decodes")
            .expect("update_attributes is in the extended set");
        let PlayEvent::UpdateAttributes { eid, attributes } = event else {
            panic!("update_attributes decoded to the wrong event variant");
        };
        assert_eq!(eid, 42);
        assert_eq!(attributes.len(), 1);
        assert_eq!(attributes[0].attribute, 5);
        assert_eq!(attributes[0].base, 0.3);
        assert_eq!(attributes[0].modifiers.len(), 1);
        let modifier = &attributes[0].modifiers[0];
        assert_eq!(
            modifier.id, "minecraft:enchantment.swift_sneak",
            "the modifier id is the wire ResourceLocation",
        );
        assert_eq!(modifier.amount, 0.45);
        assert_eq!(modifier.operation, 0);

        // The codec validates like `ResourceLocation.read`, and an id with no
        // namespace canonicalises to the vanilla default instead of staying
        // bare.
        let mut canonical = Vec::new();
        write_varint(&mut canonical, 7);
        write_varint(&mut canonical, 1);
        write_varint(&mut canonical, 2);
        canonical.extend_from_slice(&1.0f64.to_be_bytes());
        write_varint(&mut canonical, 1);
        write_string(&mut canonical, "generic.test_modifier");
        canonical.extend_from_slice(&1.0f64.to_be_bytes());
        write_varint(&mut canonical, 2);
        let event = decode_extended_play_event("update_attributes", &canonical)
            .unwrap()
            .unwrap();
        let PlayEvent::UpdateAttributes { attributes, .. } = event else {
            panic!("update_attributes decoded to the wrong event variant");
        };
        assert_eq!(
            attributes[0].modifiers[0].id,
            "minecraft:generic.test_modifier"
        );
        assert_eq!(attributes[0].modifiers[0].operation, 2);

        // Fail-closed controls: an id vanilla's own reader rejects, and an id
        // the body cannot hold.
        for bad_id in [
            "Minecraft:Enchantment.SwiftSneak",
            "minecraft:",
            "minecraft:a:b",
        ] {
            let mut bad = Vec::new();
            write_varint(&mut bad, 42);
            write_varint(&mut bad, 1);
            write_varint(&mut bad, 5);
            bad.extend_from_slice(&0.3f64.to_be_bytes());
            write_varint(&mut bad, 1);
            write_string(&mut bad, bad_id);
            bad.extend_from_slice(&0.45f64.to_be_bytes());
            write_varint(&mut bad, 0);
            assert!(
                decode_extended_play_event("update_attributes", &bad).is_err(),
                "accepted the modifier id {bad_id:?}",
            );
        }
        let mut truncated = Vec::new();
        write_varint(&mut truncated, 42);
        write_varint(&mut truncated, 1);
        write_varint(&mut truncated, 5);
        truncated.extend_from_slice(&0.3f64.to_be_bytes());
        write_varint(&mut truncated, 1);
        write_string(&mut truncated, "minecraft:enchantment.swift_sneak");
        assert!(
            decode_extended_play_event("update_attributes", &truncated).is_err(),
            "a modifier without its amount fails closed",
        );
    }

    fn ssn1_frame(sub_season_idx: u8, flags: u8) -> Vec<u8> {
        let mut frame = Vec::with_capacity(SSN1_FRAME_LEN);
        frame.extend_from_slice(SSN1_MAGIC);
        frame.push(SSN1_VERSION);
        frame.push(sub_season_idx);
        frame.extend_from_slice(&16_383u16.to_be_bytes()); // progress q16 (~0.25)
        frame.extend_from_slice(&17u16.to_be_bytes()); // day_of_season
        frame.extend_from_slice(&32_767u16.to_be_bytes()); // daylight q16 (~0.5)
        frame.extend_from_slice(&[200, 210, 220]); // foliage_rgb
        frame.extend_from_slice(&[100, 150, 90]); // grass_rgb
        frame.push(flags);
        frame
    }

    fn framed(channel: &str, payload: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        assert!(channel.len() < 128);
        body.push(channel.len() as u8);
        body.extend_from_slice(channel.as_bytes());
        body.extend_from_slice(payload);
        body
    }

    #[test]
    fn ssn1_frame_decodes_all_wire_fields() {
        let frame = ssn1_frame(5, 0b101);
        let sync = decode_season_sync_payload(&frame).unwrap();
        assert_eq!(sync.sub_season_idx, 5);
        assert!((sync.progress_in_sub_season - 16_383.0 / 65_535.0).abs() < 1e-6);
        assert_eq!(sync.day_of_season, 17);
        assert!((sync.daylight_fraction - 32_767.0 / 65_535.0).abs() < 1e-6);
        assert_eq!(sync.foliage_rgb, [200, 210, 220]);
        assert_eq!(sync.grass_rgb, [100, 150, 90]);
        assert!(sync.tropical_dim);
        assert!(!sync.frozen_season);
        assert!(sync.snow_enabled);

        for channel in [CHANNEL_SEASON_V1, CHANNEL_MEGU_SEASON] {
            let event = decode_custom_channel_event(channel, &frame).unwrap();
            assert_eq!(event, ClientCustomChannelEvent::Season(sync.clone()));
            assert_eq!(
                decode_custom_payload_packet(&framed(channel, &frame)).unwrap(),
                ClientCustomChannelEvent::Season(sync.clone())
            );
            assert_eq!(
                decode_megu_custom_payload(channel, &frame),
                Some(MeguCustomPayload::Season(sync.clone()))
            );
        }
    }

    #[test]
    fn ssn1_fails_closed_on_corrupt_frames() {
        let valid = ssn1_frame(0, 0);
        let mut bad_magic = valid.clone();
        bad_magic[0] = b'X';
        let mut bad_version = valid.clone();
        bad_version[4] = 2;
        let mut trailing = valid.clone();
        trailing.push(0);
        let corrupt: Vec<Vec<u8>> = vec![
            bad_magic,
            bad_version,
            valid[..SSN1_FRAME_LEN - 1].to_vec(),
            trailing,
            ssn1_frame(12, 0),
            ssn1_frame(255, 0),
            ssn1_frame(3, 0b1000),
            Vec::new(),
        ];
        for frame in &corrupt {
            assert!(
                decode_season_sync_payload(frame).is_err(),
                "accepted corrupt SSN1 frame {frame:?}"
            );
            assert_eq!(decode_megu_custom_payload(CHANNEL_SEASON_V1, frame), None);
            assert!(
                decode_custom_channel_event(CHANNEL_SEASON_V1, frame).is_err(),
                "router accepted corrupt SSN1 frame"
            );
        }
    }

    #[test]
    fn megu_router_fails_closed_on_unknown_channels() {
        assert_eq!(
            decode_megu_custom_payload("example:unrecognized", b"\x01\x02"),
            None
        );
        assert_eq!(decode_megu_custom_payload(CHANNEL_MAGIC_V1, b"BAD!"), None);
    }

    /// `explode`: centre + strength + byte-offset records + knockback +
    /// block-interaction + two payload-free `ParticleOptions` ids + the
    /// `Holder<SoundEvent>` trailer all decode; a count the body cannot
    /// hold fails closed instead of driving an allocation.
    #[test]
    fn explode_decodes_records_knockback_and_sound_holder() {
        let mut body = Vec::new();
        body.extend_from_slice(&8.5f64.to_be_bytes());
        body.extend_from_slice(&65.0f64.to_be_bytes());
        body.extend_from_slice(&(-3.25f64).to_be_bytes());
        body.extend_from_slice(&4.0f32.to_be_bytes());
        write_varint(&mut body, 2); // record count
        body.extend_from_slice(&[0u8, 1, (-1i8) as u8]);
        body.extend_from_slice(&[2, (-3i8) as u8, 4]);
        for v in [0.5f32, 1.0, -0.25] {
            body.extend_from_slice(&v.to_be_bytes());
        }
        write_varint(&mut body, 1); // block_interaction: destroy
        write_varint(&mut body, 33); // small ParticleOptions id
        write_varint(&mut body, 37); // large ParticleOptions id
                                     // Inline sound holder (id 0) + name + no fixed range.
        write_varint(&mut body, 0);
        write_varint(&mut body, "minecraft:entity.generic.explode".len() as i32);
        body.extend_from_slice(b"minecraft:entity.generic.explode");
        body.push(0);

        let event = decode_extended_play_event("explode", &body)
            .unwrap()
            .expect("explode decodes");
        let PlayEvent::Explosion {
            x,
            y,
            z,
            power,
            records,
            knockback,
            block_interaction,
            small_particle_id,
            large_particle_id,
            sound_name,
            sound_id,
        } = event
        else {
            panic!("expected Explosion, got {event:?}");
        };
        assert_eq!((x, y, z), (8.5, 65.0, -3.25));
        assert_eq!(power, 4.0);
        assert_eq!(records, vec![[0, 1, -1], [2, -3, 4]]);
        assert_eq!(knockback, [0.5, 1.0, -0.25]);
        assert_eq!(block_interaction, 1);
        assert_eq!(small_particle_id, 33);
        assert_eq!(large_particle_id, 37);
        assert_eq!(
            sound_name.as_deref(),
            Some("minecraft:entity.generic.explode")
        );
        assert_eq!(sound_id, None);

        // Registry-id holder (>0) surfaces as `sound_id` minus one.
        let mut reg = body.clone();
        // Drop the holder trailer: flag + 32 name bytes + name-len +
        // holder varints = 35 bytes.
        reg.truncate(reg.len() - 35);
        write_varint(&mut reg, 42); // registry id 42 -> sound_id 41
        let event = decode_extended_play_event("explode", &reg)
            .unwrap()
            .expect("registry holder decodes");
        let PlayEvent::Explosion {
            sound_name,
            sound_id,
            ..
        } = event
        else {
            panic!("expected Explosion, got {event:?}");
        };
        assert_eq!(sound_name, None);
        assert_eq!(sound_id, Some(41));

        // A record count beyond the body's bytes fails closed.
        let mut bad = Vec::new();
        bad.extend_from_slice(&[0u8; 28]); // x,y,z + power
        write_varint(&mut bad, 1000);
        assert!(decode_extended_play_event("explode", &bad).is_err());
    }

    /// Vanilla 1.21.1 `ServerboundContainerButtonClickPacket` composites two
    /// `ByteBufCodecs.VAR_INT` fields, so both the container id and the
    /// button id are VarInts — a u8 container id silently truncated ids
    /// above 127.
    #[test]
    fn container_button_click_encodes_both_fields_as_varint() {
        assert_eq!(
            encode_container_button_click(1, 2),
            ("container_button_click", vec![1, 2])
        );
        // 127 is still one byte, 128 needs the continuation bit.
        assert_eq!(encode_container_button_click(127, 0).1, vec![127, 0]);
        assert_eq!(encode_container_button_click(128, 0).1, vec![0x80, 0x01, 0]);
        assert_eq!(
            encode_container_button_click(200, 3).1,
            vec![0xc8, 0x01, 3],
            "container id 200 is a two-byte VarInt, not a truncated u8"
        );
    }

    #[test]
    fn generic_custom_payload_channels_are_queued_not_dropped() {
        let mut inbox = CustomPayloadInbox::default();
        assert_eq!(
            inbox.accept("mymod:sync", &[0x01, 0x02, 0x03]),
            CustomPayloadDisposition::Queued
        );
        assert_eq!(
            inbox.accept("c:version", b"1.0"),
            CustomPayloadDisposition::Queued
        );
        assert_eq!(
            inbox.accept("minecraft:brand", b"megu"),
            CustomPayloadDisposition::Queued
        );
        let channels: Vec<&str> = inbox.entries().iter().map(|e| e.channel.as_str()).collect();
        assert_eq!(channels, vec!["mymod:sync", "c:version", "minecraft:brand"]);
        assert_eq!(inbox.entries()[0].payload, vec![0x01, 0x02, 0x03]);
        assert_eq!(inbox.stats().queued, 3);
        assert_eq!(inbox.stats().rejected_malformed_channel, 0);
        // Untracked channels are surfaced but never auto-registered.
        assert!(!inbox.is_registered("mymod:sync"));
    }

    #[test]
    fn register_and_unregister_payloads_track_channels() {
        let mut inbox = CustomPayloadInbox::default();
        // Lenient decoding accepts the trailing NUL and namespace-less names
        // Fabric/Vanilla peers send.
        assert_eq!(
            inbox.accept("minecraft:register", b"c:version\0mymod:sync\0"),
            CustomPayloadDisposition::ChannelNegotiation {
                added: 2,
                removed: 0
            }
        );
        assert!(inbox.is_registered("c:version"));
        assert!(inbox.is_registered("mymod:sync"));
        assert_eq!(inbox.stats().registered, 2);
        assert_eq!(
            inbox.accept("minecraft:unregister", b"mymod:sync\0"),
            CustomPayloadDisposition::ChannelNegotiation {
                added: 0,
                removed: 1
            }
        );
        assert!(!inbox.is_registered("mymod:sync"));
        assert_eq!(inbox.stats().unregistered, 1);
        // An empty register payload is a valid empty list.
        assert_eq!(
            inbox.accept("minecraft:register", b""),
            CustomPayloadDisposition::ChannelNegotiation {
                added: 0,
                removed: 0
            }
        );
    }

    #[test]
    fn malformed_custom_payload_channels_are_rejected_with_a_counter() {
        let mut inbox = CustomPayloadInbox::default();
        for channel in ["", "mymod", "mymod:", ":sync", "MyMod:sync", "mymod:../x"] {
            assert_eq!(
                inbox.accept(channel, &[0]),
                CustomPayloadDisposition::RejectedMalformedChannel,
                "{channel:?}"
            );
        }
        assert_eq!(inbox.stats().rejected_malformed_channel, 6);
        assert!(inbox.entries().is_empty());
    }

    #[test]
    fn oversized_custom_payload_is_rejected_not_truncated() {
        let mut inbox = CustomPayloadInbox::default();
        let oversized = vec![0u8; MAX_BULK_PAYLOAD_BYTES + 1];
        assert_eq!(
            inbox.accept("mymod:big", &oversized),
            CustomPayloadDisposition::RejectedOversized
        );
        assert!(inbox.entries().is_empty());
        assert_eq!(inbox.stats().rejected_oversized, 1);
    }

    #[test]
    fn custom_payload_inbox_evicts_oldest_at_the_entry_cap() {
        let mut inbox = CustomPayloadInbox::default();
        for index in 0..(MAX_CUSTOM_PAYLOAD_INBOX_ENTRIES + 3) {
            let channel = format!("mymod:sync_{index}");
            assert_eq!(
                inbox.accept(&channel, &[index as u8]),
                CustomPayloadDisposition::Queued
            );
        }
        assert_eq!(inbox.queued_len(), MAX_CUSTOM_PAYLOAD_INBOX_ENTRIES);
        assert_eq!(inbox.stats().evicted, 3);
        assert_eq!(
            inbox.entries().front().map(|e| e.channel.as_str()),
            Some("mymod:sync_3")
        );
        assert!(inbox.queued_bytes() <= MAX_CUSTOM_PAYLOAD_INBOX_BYTES);
    }

    /// Serialise one `set_entity_data` particle entry (`index 3`, serializer
    /// `17`) followed by a trailing pose entry and the `0xff` terminator, so a
    /// test proves the decoder consumed exactly the right number of bytes
    /// instead of merely surviving the last field.
    fn particle_metadata_with_trailing_pose(particle_id: i32, payload: &[u8]) -> Vec<u8> {
        let mut raw = vec![3u8, 17];
        write_varint(&mut raw, particle_id);
        raw.extend_from_slice(payload);
        raw.extend_from_slice(&[6, 21]);
        write_varint(&mut raw, 5);
        raw.push(0xff);
        raw
    }

    fn level_particles_body(particle_id: i32, tail: &[u8]) -> Vec<u8> {
        let mut body = vec![1u8]; // long_distance
        for value in [0.5f64, 64.0, -2.0] {
            body.extend_from_slice(&value.to_be_bytes());
        }
        for value in [0.1f32, 0.2, 0.3, 0.05] {
            body.extend_from_slice(&value.to_be_bytes());
        }
        body.extend_from_slice(&15i32.to_be_bytes()); // count
        write_varint(&mut body, particle_id);
        body.extend_from_slice(tail);
        body
    }

    /// One `set_entity_data` body from `(index, serializer, payload)` triples,
    /// terminated like the wire form.
    fn metadata_body(entries: &[(u8, i32, Vec<u8>)]) -> Vec<u8> {
        let mut raw = Vec::new();
        for (index, serializer, payload) in entries {
            raw.push(*index);
            write_varint(&mut raw, *serializer);
            raw.extend_from_slice(payload);
        }
        raw.push(0xff);
        raw
    }

    fn floats(values: &[f32]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_be_bytes())
            .collect()
    }

    /// The 1.21.1 (protocol 767) `EntityDataSerializers` registration order,
    /// read out of `EntityDataSerializers.<clinit>`: `ajy.a`..`ajy.E` are
    /// registered in the order `BYTE, INT, LONG, FLOAT, STRING, COMPONENT,
    /// OPTIONAL_COMPONENT, ITEM_STACK, BOOLEAN, ROTATIONS, BLOCK_POS,
    /// OPTIONAL_BLOCK_POS, DIRECTION, OPTIONAL_UUID, BLOCK_STATE,
    /// OPTIONAL_BLOCK_STATE, COMPOUND_TAG, PARTICLE, PARTICLES, VILLAGER_DATA,
    /// OPTIONAL_UNSIGNED_INT, POSE, CAT_VARIANT, WOLF_VARIANT, FROG_VARIANT,
    /// OPTIONAL_GLOBAL_POS, PAINTING_VARIANT, SNIFFER_STATE, ARMADILLO_STATE,
    /// VECTOR3, QUATERNION`, so `SNIFFER_STATE` is 27 and `ARMADILLO_STATE` is
    /// 28 — not the other way round.
    ///
    /// Every id sits at its own index of a single body, with a payload whose
    /// width the encoder must match exactly: a wrong width on entry *n* shifts
    /// every later entry and the whole vector fails, not just one field.
    #[test]
    fn every_serializer_id_decodes_its_bytecode_verified_payload() {
        use DecodedEntityMetadataValue as Value;

        let packed = pack_position([3, 64, -2]);
        let uuid = [0x11u8; 16];
        let name_nbt = vec![0x08, 0x00, 0x02, b'h', b'i'];
        let mut long_bytes = Vec::new();
        write_varlong(&mut long_bytes, 300);
        let mut optional_pos = vec![0x01];
        optional_pos.extend_from_slice(&packed.to_be_bytes());
        let mut optional_uuid = vec![0x01];
        optional_uuid.extend_from_slice(&uuid);
        let mut global_pos = vec![0x01];
        write_string(&mut global_pos, "minecraft:overworld");
        global_pos.extend_from_slice(&packed.to_be_bytes());

        let entries: Vec<(u8, i32, Vec<u8>)> = vec![
            (0, 0, vec![0x2a]),
            (1, 1, vec![0xac, 0x02]),
            (2, 2, long_bytes.clone()),
            (3, 3, 1.5f32.to_be_bytes().to_vec()),
            (4, 4, vec![0x02, b'h', b'i']),
            (5, 5, name_nbt.clone()),
            (6, 6, vec![0x00]),
            (7, 7, vec![0x00]),
            (8, 8, vec![0x01]),
            (9, 9, floats(&[1.0, -1.0, 0.5])),
            (10, 10, packed.to_be_bytes().to_vec()),
            (11, 11, optional_pos),
            (12, 12, vec![0x03]),
            (13, 13, optional_uuid),
            (14, 14, vec![0x09]),
            (15, 15, vec![0x09]),
            (16, 16, vec![0x0a, 0x00]),
            (17, 17, vec![0x00]),
            (18, 18, vec![0x00]),
            (19, 19, vec![0x00, 0x02, 0x01]),
            (20, 20, vec![0x2a]),
            (21, 21, vec![0x05]),
            (22, 22, vec![0x04]),
            (23, 23, vec![0x03]),
            (24, 24, vec![0x01]),
            (25, 25, global_pos),
            (26, 26, vec![0x02]),
            (27, 27, vec![0x02]),
            (28, 28, vec![0x01]),
            (29, 29, floats(&[0.0, 0.5, 1.0])),
            (30, 30, floats(&[0.0, 0.0, 0.0, 1.0])),
        ];
        let decoded = decode_entity_metadata(&metadata_body(&entries)).expect("vanilla table");

        let expected = vec![
            Value::Byte(0x2a),
            Value::VarInt(300),
            Value::Raw(300i64.to_be_bytes().to_vec()),
            Value::Float(1.5),
            Value::String("hi".to_string()),
            Value::Component(name_nbt.clone()),
            Value::OptionalComponent(None),
            Value::ItemStack(vec![0x00]),
            Value::Bool(true),
            Value::Rotations([1.0, -1.0, 0.5]),
            Value::Position([3, 64, -2]),
            Value::OptionalPosition(Some([3, 64, -2])),
            Value::Direction(3),
            Value::OptionalUuid(Some(uuid)),
            Value::BlockState(9),
            Value::OptionalBlockState(Some(9)),
            Value::Nbt(vec![0x0a, 0x00]),
            Value::Particle(DecodedParticle {
                id: 0,
                options: DecodedParticleOptions::Empty,
            }),
            Value::Particles(Vec::new()),
            Value::VillagerData {
                kind: 0,
                profession: 2,
                level: 1,
            },
            Value::OptionalVarInt(Some(41)),
            Value::Pose(5),
            Value::CatVariant(4),
            // Wire 3 and wire 2: the two `ByteBufCodecs.holder` serializers are
            // the only ones that arrive offset by one.
            Value::WolfVariant(2),
            Value::FrogVariant(1),
            Value::OptionalGlobalPosition(Some(("minecraft:overworld".to_string(), [3, 64, -2]))),
            Value::PaintingVariant(1),
            Value::SnifferState(2),
            Value::ArmadilloState(1),
            Value::Vector3([0.0, 0.5, 1.0]),
            Value::Quaternion([0.0, 0.0, 0.0, 1.0]),
        ];

        assert_eq!(decoded.len(), expected.len());
        for (offset, (entry, value)) in decoded.iter().zip(expected.iter()).enumerate() {
            assert_eq!(entry.index, offset as u8, "entry {offset} index");
            assert_eq!(&entry.value, value, "entry {offset} value");
        }
    }

    /// A body carrying the advanced 1.21.1 payloads (`Slot`, rotations,
    /// global position, particle list, holder variants, armadillo/vector3/
    /// quaternion) followed by a living entity's `Health` float and an entity's
    /// `CustomName` component. A decoder that under- or over-reads any advanced
    /// value lands on a shifted byte for the trailing fields instead of the
    /// values vanilla encoded.
    #[test]
    fn advanced_metadata_entries_keep_the_trailing_health_and_custom_name() {
        use DecodedEntityMetadataValue as Value;

        let packed = pack_position([0, 65, 7]);
        let mut global_pos = vec![0x01];
        write_string(&mut global_pos, "minecraft:overworld");
        global_pos.extend_from_slice(&packed.to_be_bytes());
        let name_nbt = vec![0x08, 0x00, 0x04, b'W', b'o', b'l', b'f'];

        let entries: Vec<(u8, i32, Vec<u8>)> = vec![
            (16, 7, vec![0x01, 0x05, 0x00, 0x00]),
            (17, 9, floats(&[0.0, 0.0, 0.0])),
            (18, 25, global_pos),
            (19, 18, vec![0x02, 0x00, 0x00]),
            (20, 23, vec![0x03]),
            (21, 26, vec![0x02]),
            (22, 28, vec![0x01]),
            (23, 29, floats(&[0.0, 0.5, 1.0])),
            (24, 30, floats(&[0.0, 0.0, 0.0, 1.0])),
            (9, 3, 20.0f32.to_be_bytes().to_vec()),
            (2, 6, {
                let mut payload = vec![0x01];
                payload.extend_from_slice(&name_nbt);
                payload
            }),
        ];
        let raw = metadata_body(&entries);
        let decoded = decode_entity_metadata(&raw).expect("advanced entries decode");

        assert_eq!(decoded.len(), entries.len());
        assert_eq!(decoded[8].value, Value::Quaternion([0.0, 0.0, 0.0, 1.0]));
        // The two trailing scalars vanilla writes after the advanced payloads.
        assert_eq!(decoded[9].index, 9);
        assert_eq!(decoded[9].value, Value::Float(20.0));
        assert_eq!(decoded[10].index, 2);
        assert_eq!(
            decoded[10].value,
            Value::OptionalComponent(Some(name_nbt.clone()))
        );

        // The scalar projection keeps both trailing fields too.
        let scalars = parse_entity_metadata(&raw);
        assert_eq!(
            scalars[scalars.len() - 2],
            (9, 3, EntityMetaValue::Float(20.0))
        );
        assert_eq!(
            scalars[scalars.len() - 1],
            (
                2,
                6,
                EntityMetaValue::OptionalText(Some("Wolf".to_string()))
            )
        );
    }

    /// `ByteBufCodecs.holder` (used by `wolf_variant` 23 and `painting_variant`
    /// 26) reserves wire zero for an inline direct payload; `holderRegistry`
    /// (used by `cat_variant` 22 and `frog_variant` 24) does not, so zero is a
    /// real registry id there. A direct payload has no width this decoder can
    /// trust, so it fails closed rather than leaving its value in the stream
    /// and shifting every later entry of the packet.
    #[test]
    fn holder_variants_fail_closed_on_an_inline_direct_payload() {
        use DecodedEntityMetadataValue as Value;

        for (serializer, field) in [(23, "wolf variant"), (26, "painting variant")] {
            let raw = metadata_body(&[(20, serializer, vec![0x00]), (6, 21, vec![0x05])]);
            let error = decode_entity_metadata(&raw).expect_err("direct payload fails closed");
            assert!(error.contains(field), "{error}");
            assert!(error.contains("direct-holder"), "{error}");
            // `parse_entity_metadata` stops at the failing entry instead of
            // inventing a shifted pose entry after it.
            assert!(parse_entity_metadata(&raw).is_empty());
        }

        // Registry id zero is a reference for the `holderRegistry` serializers,
        // so the entry and the one after it both survive.
        let decoded = decode_entity_metadata(&metadata_body(&[
            (19, 22, vec![0x00]),
            (17, 24, vec![0x00]),
            (6, 21, vec![0x05]),
        ]))
        .expect("holderRegistry zero is a registry id");
        assert_eq!(decoded[0].value, Value::CatVariant(0));
        assert_eq!(decoded[1].value, Value::FrogVariant(0));
        assert_eq!(decoded[2].value, Value::Pose(5));
    }

    /// The custom-codec registry is process-global, so tests that mutate it run
    /// one at a time and always leave it cleared.
    static CUSTOM_PARTICLE_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn custom_particle_test_lock() -> std::sync::MutexGuard<'static, ()> {
        CUSTOM_PARTICLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[test]
    fn modded_particle_requires_a_registered_codec_mid_frame() {
        let _guard = custom_particle_test_lock();
        clear_custom_particle_codecs();

        // `level_particles` is frame-delimited, so an unregistered Mod
        // particle's tail bytes are preserved verbatim (vanilla stops at 108).
        assert_eq!(
            decode_particle_options(150, &[]).unwrap(),
            DecodedParticleOptions::Empty
        );
        assert_eq!(
            decode_particle_options(150, &[1, 2, 3]).unwrap(),
            DecodedParticleOptions::Unknown(vec![1, 2, 3])
        );

        // Entity metadata continues after the particle, so the same id with an
        // unknown payload width fails closed instead of consuming 0 bytes and
        // misreading every later entry.
        let raw = particle_metadata_with_trailing_pose(150, &[]);
        let error = decode_entity_metadata(&raw).unwrap_err();
        assert!(
            error.contains("unregistered modded particle 150"),
            "{error}"
        );

        // Truncated vanilla payloads still fail.
        assert!(decode_particle_options(13, &[0, 0]).is_err());
    }

    #[test]
    fn unregistered_modded_particle_in_entity_metadata_never_reads_trailing_fields() {
        let _guard = custom_particle_test_lock();
        clear_custom_particle_codecs();
        // A masquerading payload that mirrors the trailing pose entry: a
        // zero-width guess would decode `6, 21, 5` as metadata and lose the
        // real entry, so fail-closed is the only lossless answer.
        let raw = particle_metadata_with_trailing_pose(120, &[6, 21, 5, 0xff]);
        let error = decode_entity_metadata(&raw).unwrap_err();
        assert!(
            error.contains("unregistered modded particle 120"),
            "{error}"
        );
        // `parse_entity_metadata` skips entries that fail to decode, but it
        // must stop at the particle instead of inventing a later entry.
        assert!(parse_entity_metadata(&raw).is_empty());
    }

    #[test]
    fn registered_empty_custom_particle_keeps_trailing_metadata_intact() {
        let _guard = custom_particle_test_lock();
        clear_custom_particle_codecs();
        assert!(register_custom_particle_codec(
            120,
            CustomParticleWireCodec::Empty
        ));
        assert_eq!(
            custom_particle_codec(120),
            Some(CustomParticleWireCodec::Empty)
        );

        let entries =
            decode_entity_metadata(&particle_metadata_with_trailing_pose(120, &[])).unwrap();
        assert_eq!(
            entries,
            vec![
                DecodedEntityMetadataEntry {
                    index: 3,
                    value: DecodedEntityMetadataValue::Particle(DecodedParticle {
                        id: 120,
                        options: DecodedParticleOptions::Empty,
                    }),
                },
                DecodedEntityMetadataEntry {
                    index: 6,
                    value: DecodedEntityMetadataValue::Pose(5),
                },
            ]
        );

        clear_custom_particle_codecs();
        assert_eq!(custom_particle_codec(120), None);
    }

    #[test]
    fn registered_custom_particle_codecs_consume_their_exact_payload() {
        let _guard = custom_particle_test_lock();
        clear_custom_particle_codecs();
        assert!(register_custom_particle_codec(
            121,
            CustomParticleWireCodec::FixedBytes(8)
        ));
        assert!(register_custom_particle_codec(
            122,
            CustomParticleWireCodec::VarInt
        ));

        // `FixedBytes(8)`: eight opaque bytes, no more and no less.
        let fixed = [0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7, 0xA8];
        let entries =
            decode_entity_metadata(&particle_metadata_with_trailing_pose(121, &fixed)).unwrap();
        assert_eq!(
            entries[0].value,
            DecodedEntityMetadataValue::Particle(DecodedParticle {
                id: 121,
                options: DecodedParticleOptions::Unknown(fixed.to_vec()),
            })
        );
        assert_eq!(entries[1].value, DecodedEntityMetadataValue::Pose(5));

        // A multi-byte varint is one field, so the trailing pose survives.
        let mut varint = Vec::new();
        write_varint(&mut varint, 300);
        assert_eq!(varint, vec![0xAC, 0x02]);
        let entries =
            decode_entity_metadata(&particle_metadata_with_trailing_pose(122, &varint)).unwrap();
        assert_eq!(
            entries[0].value,
            DecodedEntityMetadataValue::Particle(DecodedParticle {
                id: 122,
                options: DecodedParticleOptions::Unknown(varint.clone()),
            })
        );
        assert_eq!(entries[1].value, DecodedEntityMetadataValue::Pose(5));

        // The remaining shapes decode frame-delimited and keep their bytes.
        assert!(register_custom_particle_codec(
            123,
            CustomParticleWireCodec::BlockState
        ));
        let mut block_state = Vec::new();
        write_varint(&mut block_state, 31);
        assert_eq!(
            decode_particle_options(123, &block_state).unwrap(),
            DecodedParticleOptions::Unknown(block_state.clone())
        );
        assert!(register_custom_particle_codec(
            124,
            CustomParticleWireCodec::ColorArgba
        ));
        let argb = 0x7f12_3456i32.to_be_bytes();
        assert_eq!(
            decode_particle_options(124, &argb).unwrap(),
            DecodedParticleOptions::Unknown(argb.to_vec())
        );
        assert!(register_custom_particle_codec(
            125,
            CustomParticleWireCodec::ItemStack
        ));
        assert_eq!(
            decode_particle_options(125, &[0]).unwrap(),
            DecodedParticleOptions::Unknown(vec![0])
        );

        // A registered codec's declared width is exact: extra bytes fail.
        assert!(decode_particle_options(121, &[0; 9]).is_err());
        clear_custom_particle_codecs();
    }

    #[test]
    fn truncated_custom_particle_payloads_fail_closed() {
        let _guard = custom_particle_test_lock();
        clear_custom_particle_codecs();
        assert!(register_custom_particle_codec(
            121,
            CustomParticleWireCodec::FixedBytes(8)
        ));
        assert!(register_custom_particle_codec(
            122,
            CustomParticleWireCodec::VarInt
        ));

        // Mid-frame: the entry claims 8 bytes but the metadata stream ends.
        let mut raw = vec![3u8, 17];
        write_varint(&mut raw, 121);
        raw.extend_from_slice(&[1, 2, 3, 4]);
        let error = decode_entity_metadata(&raw).unwrap_err();
        assert!(error.contains("truncated"), "{error}");

        // Frame-delimited: same refusal for a short payload.
        assert!(decode_particle_options(121, &[0; 7]).is_err());
        // A continuation byte with no successor is a truncated varint.
        assert!(decode_particle_options(122, &[0x80]).is_err());

        clear_custom_particle_codecs();
    }

    #[test]
    fn custom_particle_codec_registry_is_bounded() {
        let _guard = custom_particle_test_lock();
        clear_custom_particle_codecs();
        for index in 0..MAX_CUSTOM_PARTICLE_CODECS {
            assert!(register_custom_particle_codec(
                FIRST_CUSTOM_PARTICLE_ID + index as i32,
                CustomParticleWireCodec::Empty
            ));
        }
        // The cap refuses a new id but still accepts a replacement.
        assert!(!register_custom_particle_codec(
            FIRST_CUSTOM_PARTICLE_ID + MAX_CUSTOM_PARTICLE_CODECS as i32,
            CustomParticleWireCodec::Empty
        ));
        assert!(register_custom_particle_codec(
            FIRST_CUSTOM_PARTICLE_ID,
            CustomParticleWireCodec::VarInt
        ));
        // Vanilla ids keep their fixed layout and oversized widths are refused.
        assert!(!register_custom_particle_codec(
            FIRST_CUSTOM_PARTICLE_ID - 1,
            CustomParticleWireCodec::Empty
        ));
        assert!(!register_custom_particle_codec(
            FIRST_CUSTOM_PARTICLE_ID + 1,
            CustomParticleWireCodec::FixedBytes(MAX_CUSTOM_PARTICLE_FIXED_BYTES + 1)
        ));
        clear_custom_particle_codecs();
        assert_eq!(custom_particle_codec(FIRST_CUSTOM_PARTICLE_ID), None);
    }

    #[test]
    fn negative_particle_ids_fail_closed() {
        let _guard = custom_particle_test_lock();
        clear_custom_particle_codecs();
        assert!(decode_particle_options(-1, &[]).is_err());

        let mut raw = vec![3u8, 17];
        write_varint(&mut raw, -1);
        raw.push(0xff);
        assert!(decode_entity_metadata(&raw).is_err());

        let error = decode_extended_play_event("level_particles", &level_particles_body(-1, &[]))
            .unwrap_err();
        assert!(error.contains("negative"), "{error}");
    }

    #[test]
    fn level_particles_preserves_unregistered_modded_particle_tail() {
        let _guard = custom_particle_test_lock();
        clear_custom_particle_codecs();
        let tail = vec![0xDE, 0xAD, 0xBE, 0xEF];
        let event =
            decode_extended_play_event("level_particles", &level_particles_body(150, &tail))
                .unwrap()
                .unwrap();
        match event {
            PlayEvent::LevelParticles {
                particle_id,
                particle_data,
                ..
            } => {
                assert_eq!(particle_id, 150);
                assert_eq!(particle_data, tail);
            }
            other => panic!("expected LevelParticles, got {other:?}"),
        }

        // The tail is bounded: an oversized suffix is refused, not truncated.
        let oversized = vec![0u8; MAX_LEVEL_PARTICLE_TAIL_BYTES + 1];
        let error =
            decode_extended_play_event("level_particles", &level_particles_body(151, &oversized))
                .unwrap_err();
        assert!(error.contains("over the"), "{error}");
    }

    // -- W4-GFX: resource-pack offer contract -------------------------------

    fn pack_offer_body(uuid: [u8; 16], url: &str, hash: &str, forced: bool) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&uuid);
        write_string(&mut body, url);
        write_string(&mut body, hash);
        body.push(u8::from(forced));
        body.push(0); // prompt_nbt absent
        body
    }

    #[test]
    fn resource_pack_push_decodes_full_offer() {
        let uuid = [0xAB; 16];
        let hash = megu_core::crypto::sha1_hex(b"pack");
        let body = pack_offer_body(uuid, "https://example.com/p.zip", &hash, true);
        let offer = decode_resource_pack_push(&body).unwrap();
        assert_eq!(offer.uuid, uuid);
        assert_eq!(offer.url, "https://example.com/p.zip");
        assert_eq!(offer.hash, hash);
        assert!(offer.forced);
        assert_eq!(offer.prompt_nbt, None);
        // Truncated bodies fail closed.
        assert!(decode_resource_pack_push(&body[..body.len() - 1]).is_err());
    }

    #[test]
    fn resource_pack_url_guard_is_fail_closed() {
        for ok in [
            "http://cdn.example.com/pack.zip",
            "https://example.com:8443/a/b/c.zip?x=1#frag",
            "HTTPS://EXAMPLE.COM/P.ZIP",
        ] {
            assert!(resource_pack_url_allowed(ok), "rejected {ok}");
        }
        for bad in [
            "file:///etc/passwd",
            "ftp://example.com/p.zip",
            "javascript:alert(1)",
            "https://example.com/../escape.zip",
            "https://example.com/a/../../b.zip",
            "https://example.com/pack.zip\nSet-Cookie: x",
            " https://example.com/x ",
            "",
            "https://",
            "https:///path-only.zip",
            "http://127.0.0.1/pack.zip",
            "http://127.0.0.1:8080/pack.zip",
            "https://localhost/pack.zip",
            "https://sub.localhost./pack.zip",
            "http://[::1]/pack.zip",
            "http://[::ffff:127.0.0.1]/pack.zip",
            "http://10.0.0.1/pack.zip",
            "http://172.16.0.1/pack.zip",
            "http://192.168.1.1/pack.zip",
            "http://169.254.169.254/latest/meta-data/",
            "http://metadata.google.internal/computeMetadata/v1/",
            "http://[fe80::1]/pack.zip",
            "http://[fc00::1]/pack.zip",
            "http://[fd12:3456::1]/pack.zip",
            "http://0.0.0.0/pack.zip",
            "http://2130706433/pack.zip",
            "http://0x7f000001/pack.zip",
            "https://example.com@127.0.0.1/pack.zip",
        ] {
            assert!(!resource_pack_url_allowed(bad), "accepted {bad:?}");
        }
    }

    #[test]
    fn resource_pack_offer_rejection_and_terminal_status() {
        let uuid = [7u8; 16];
        let good_hash = megu_core::crypto::sha1_hex(b"payload");
        let good = ResourcePackOffer {
            uuid,
            url: "https://example.com/p.zip".into(),
            hash: good_hash.clone(),
            forced: true,
            prompt_nbt: None,
        };
        assert_eq!(resource_pack_offer_rejection(&good), None);

        let bad_url = ResourcePackOffer {
            url: "file:///tmp/p.zip".into(),
            ..good.clone()
        };
        assert_eq!(
            resource_pack_offer_rejection(&bad_url),
            Some(RESOURCE_PACK_INVALID_URL)
        );

        let bad_hash = ResourcePackOffer {
            hash: "not-a-sha1".into(),
            ..good.clone()
        };
        assert_eq!(
            resource_pack_offer_rejection(&bad_hash),
            Some(RESOURCE_PACK_FAILED_DOWNLOAD)
        );

        // Terminal contract: fetch failure, hash mismatch, and verified
        // bytes map to the honest statuses.
        assert_eq!(
            resource_pack_terminal_status(&good, Err(())),
            RESOURCE_PACK_FAILED_DOWNLOAD
        );
        assert_eq!(
            resource_pack_terminal_status(&good, Ok(&b"tampered"[..])),
            RESOURCE_PACK_FAILED_DOWNLOAD
        );
        assert_eq!(
            resource_pack_terminal_status(&good, Ok(&b"payload"[..])),
            RESOURCE_PACK_SUCCESSFULLY_LOADED
        );
        // Empty advertised hash = vanilla "no check".
        let no_hash = ResourcePackOffer {
            hash: String::new(),
            ..good
        };
        assert_eq!(
            resource_pack_terminal_status(&no_hash, Ok(&b"anything"[..])),
            RESOURCE_PACK_SUCCESSFULLY_LOADED
        );
    }

    /// `login`/`respawn` spawn-info tail: `is_flat` must survive decoding —
    /// previously read and discarded at the `_is_flat` binding.
    #[test]
    fn spawn_info_tail_preserves_is_flat() {
        fn body(flat: bool) -> Vec<u8> {
            let mut b = Vec::new();
            write_varint(&mut b, 0); // dim_type_id
            write_string(&mut b, "minecraft:flat"); // wait: write_string writes varint len + bytes
            b.extend_from_slice(&42i64.to_be_bytes()); // hashed seed
            b.push(1); // game mode (767 u8)
            b.push(255); // prev game mode (767 u8)
            b.push(0); // is_debug
            b.push(u8::from(flat)); // is_flat
            b.push(0); // has_death_location
            write_varint(&mut b, 0); // portal cooldown
                                     // relative_movement_flags = false → no sea_level
            b
        }
        for flat in [true, false] {
            let raw = body(flat);
            let mut r = WireReader::new(&raw);
            let (dim_type, dim_name, game_mode, is_flat) =
                decode_spawn_info_tail(&mut r, false, false).unwrap();
            assert_eq!(dim_type, 0);
            assert_eq!(dim_name, "minecraft:flat");
            assert_eq!(game_mode, 1);
            assert_eq!(is_flat, flat, "is_flat lost for flat={flat}");
        }
    }
    // -- one component-wire owner, three callers -------------------------
    //
    // The same vanilla payloads `proto/src/codec.rs` pins, in registry order.
    // Component values carry no length prefix, so a table that disagrees with
    // vanilla does not "fail to read a field" — it hands the next component's
    // bytes to the wrong type. Pinning the identical byte set here and in the
    // server keeps all three owners honest.
    const VANILLA_COMPONENT_PAYLOADS: [&str; 57] = [
        "0a00", // 0 custom_data
        "40", // 1 max_stack_size
        "64", // 2 max_damage
        "07", // 3 damage
        "01", // 4 unbreakable
        "08000178", // 5 custom_name
        "08000179", // 6 item_name
        "020800016108000162", // 7 lore
        "02", // 8 rarity
        "01010101", // 9 enchantments
        "010000010a0000", // 10 can_place_on
        "01010201010106666163696e670001056e6f727468000000", // 11 can_break
        "0000", // 12 attribute_modifiers
        "05", // 13 custom_model_data
        "", // 14 hide_additional_tooltip
        "", // 15 hide_tooltip
        "03", // 16 repair_cost
        "", // 17 creative_slot_lock
        "01", // 18 enchantment_glint_override
        "0a00", // 19 intangible_projectile
        "143f19999a013fcccccd010101000001010064000101003f800000", // 20 food
        "", // 21 fire_resistant
        "01020100003f80000001", // 22 tool
        "01010101", // 23 stored_enchantments
        "004080c001", // 24 dyed_color
        "00112233", // 25 map_color
        "01", // 26 map_id
        "0a00", // 27 map_decorations
        "01", // 28 map_post_processing
        "0101010000", // 29 charged_projectiles
        "0101010000", // 30 bundle_contents
        "0105010000ff000101006400010100", // 31 potion_contents
        "010264", // 32 suspicious_stew_effects
        "01047061676500", // 33 writable_book_content
        "01740001610001080001700000", // 34 written_book_content
        "00106d696e6563726166743a71756172747a013f000000000800017100106d696e6563726166743a73656e74727901080001700000", // 35 trim
        "0a00", // 36 debug_stick_state
        "0a00", // 37 entity_data
        "0a00", // 38 bucket_entity_data
        "0a00", // 39 block_entity_data
        "0001013f800000", // 40 instrument
        "02", // 41 ominous_bottle_amplifier
        "000d6d696e6563726166743a63617400", // 42 jukebox_playable
        "090000000000", // 43 recipes
        "0001", // 44 lodestone_tracker
        "0001000000ff000001", // 45 firework_explosion
        "01010001000000ff000001", // 46 fireworks
        "010553746576650000", // 47 profile
        "0e6d696e6563726166743a62656c6c", // 48 note_block_sound
        "010201", // 49 banner_patterns
        "03", // 50 base_color
        "0401020304", // 51 pot_decorations
        "020001010000", // 52 container
        "0106666163696e67056e6f727468", // 53 block_state
        "010a000102", // 54 bees
        "0800046c6f636b", // 55 lock
        "0a08000a6c6f6f745f7461626c65001f6d696e6563726166743a6368657374732f73696d706c655f64756e67656f6e00", // 56 container_loot
    ];

    fn hex_payload(hex: &str) -> Vec<u8> {
        let digits: Vec<u8> = hex.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
        assert_eq!(digits.len() % 2, 0, "odd hex length in {hex:?}");
        digits
            .chunks(2)
            .map(|pair| {
                u8::from_str_radix(std::str::from_utf8(pair).expect("ascii hex"), 16)
                    .expect("hex digit")
            })
            .collect()
    }

    /// `Slot` framing around one added component: count, item, one added, none
    /// removed, then the type id and its payload.
    fn slot_with_component(type_id: u32, payload: &[u8]) -> Vec<u8> {
        let mut wire = vec![1u8, 1u8, 1u8, 0u8];
        write_varint(&mut wire, type_id as i32);
        wire.extend_from_slice(payload);
        wire
    }

    #[test]
    fn the_client_walker_frames_exactly_what_the_proto_owner_frames() {
        assert_eq!(
            VANILLA_COMPONENT_PAYLOADS.len(),
            SLOT_COMPONENT_TYPE_COUNT as usize
        );
        for (id, hex) in VANILLA_COMPONENT_PAYLOADS.iter().enumerate() {
            let payload = hex_payload(hex);
            let type_id = id as u32;
            let owner = megu_proto::codec::component_extent(&payload, 0, type_id)
                .unwrap_or_else(|e| panic!("proto owner rejected component {id}: {e}"));
            assert_eq!(owner, payload.len(), "proto extent for component {id}");
            let mut pos = 0;
            slot_component(&payload, &mut pos, id as i64)
                .unwrap_or_else(|| panic!("client walker rejected component {id}"));
            assert_eq!(
                pos,
                payload.len(),
                "client walker framed {pos} of {} bytes for component {id}",
                payload.len()
            );
            // The retained patch bytes are the peer's own payload, verbatim.
            let wire = slot_with_component(type_id, &payload);
            let (stack, consumed) =
                decode_item_stack_components(&wire).expect("slot decodes through the owner");
            assert_eq!(consumed, wire.len(), "slot extent for component {id}");
            assert_eq!(stack.added.len(), 1);
            assert_eq!(stack.added[0].type_id, id as i32);
            assert_eq!(stack.added[0].data, payload, "component {id} bytes changed");
            // One byte short is a truncated component, never a shorter one.
            if let Some(last) = payload.len().checked_sub(1) {
                let mut short = payload.clone();
                short.truncate(last);
                let mut pos = 0;
                assert!(
                    slot_component(&short, &mut pos, id as i64).is_none(),
                    "client walker accepted a truncated component {id}"
                );
            }
        }
    }

    #[test]
    fn the_client_walker_fails_closed_outside_the_registry() {
        let mut pos = 0;
        assert!(slot_component(&[0x01], &mut pos, SLOT_COMPONENT_TYPE_COUNT).is_none());
        let mut pos = 0;
        assert!(slot_component(&[0x01], &mut pos, -1).is_none());
        // A negative count is not an empty slot.
        assert!(decode_item_stack_components(&[0xff, 0xff, 0xff, 0xff, 0xff]).is_err());
    }

    #[test]
    fn the_client_keeps_the_vanilla_hard_shapes() {
        // trim (35): the inline `TrimMaterial` spends four bytes on
        // `itemModelIndex` between the ingredient and the overrides map.
        let trim = hex_payload(VANILLA_COMPONENT_PAYLOADS[35]);
        let expected_trim_len = 53;
        assert_eq!(
            trim.len(),
            expected_trim_len,
            "inline trim material must carry the itemModelIndex FLOAT"
        );
        match megu_proto::codec::decode_component(35, &trim).expect("trim") {
            megu_proto::item_components::VerifiedComponent::Trim(trim) => match trim.material {
                megu_proto::item_components::Holder::Inline(material) => {
                    assert_eq!(material.item_model_index, 0.5);
                }
                other => panic!("trim material decoded as {other:?}"),
            },
            other => panic!("trim decoded as {other:?}"),
        }

        // food (20): a converting food (honey bottle, stew, ominous bottle) must
        // keep the presence bool in front of the conversion stack.
        let food = hex_payload(VANILLA_COMPONENT_PAYLOADS[20]);
        match megu_proto::codec::decode_component(20, &food).expect("food") {
            megu_proto::item_components::VerifiedComponent::Food(food) => {
                assert!(food.converts_to.is_some(), "usingConvertsTo was dropped");
                assert_eq!(food.effects.len(), 1);
            }
            other => panic!("food decoded as {other:?}"),
        }

        // potion_contents (31) is the three-field record; a fourth field is
        // trailing data.
        let potion = hex_payload(VANILLA_COMPONENT_PAYLOADS[31]);
        assert!(megu_proto::codec::decode_component(31, &potion).is_ok());
        let mut trailing = potion.clone();
        trailing.push(0);
        assert!(megu_proto::codec::decode_component(31, &trailing).is_err());

        // instrument (40) inline is sound holder + useDuration + float range.
        assert!(megu_proto::codec::decode_component(
            40,
            &hex_payload(VANILLA_COMPONENT_PAYLOADS[40])
        )
        .is_ok());

        // recipes (43) is a TAG_List root, not a compound.
        let recipes = hex_payload(VANILLA_COMPONENT_PAYLOADS[43]);
        assert_eq!(recipes.first(), Some(&9));
        assert!(decode_item_stack_components(&slot_with_component(43, &recipes)).is_ok());

        // lore (7) and container (52) reach vanilla's 256-entry caps through the
        // client as well as through the owner.
        let mut lore = vec![0x80, 0x02];
        for _ in 0..256 {
            lore.extend_from_slice(&[0x08, 0x00, 0x01, 0x61]);
        }
        let (stack, consumed) =
            decode_item_stack_components(&slot_with_component(7, &lore)).expect("256 lore lines");
        assert_eq!(consumed, 4 + 1 + lore.len());
        assert_eq!(stack.added[0].data, lore);
        let mut container = vec![0x80, 0x02];
        container.resize(container.len() + 256, 0);
        let (stack, _) = decode_item_stack_components(&slot_with_component(52, &container))
            .expect("256 container slots");
        assert_eq!(stack.added[0].data, container);
    }

    // --- audit lane-unbiased-audit-1 P1-1/P1-2: the nine undecoded families ---

    fn orb_body(entity_id: i32, amount: i16) -> Vec<u8> {
        let mut body = Vec::new();
        write_varint(&mut body, entity_id);
        body.extend_from_slice(&12.5f64.to_be_bytes());
        body.extend_from_slice(&64.0f64.to_be_bytes());
        body.extend_from_slice(&(-2.25f64).to_be_bytes());
        body.extend_from_slice(&amount.to_be_bytes());
        body
    }

    fn debug_sample_body(sample_type: i32, samples: &[i64]) -> Vec<u8> {
        let mut body = Vec::new();
        write_varint(&mut body, samples.len() as i32);
        for sample in samples {
            body.extend_from_slice(&sample.to_be_bytes());
        }
        write_varint(&mut body, sample_type);
        body
    }

    fn play_custom_payload_body(channel: &str, payload: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        write_string(&mut body, channel);
        body.extend_from_slice(payload);
        body
    }

    fn recipe_book_body(state: i32, recipes: &[&str], highlights: &[&str]) -> Vec<u8> {
        let mut body = Vec::new();
        write_varint(&mut body, state);
        // `avt.a(vw)`: four `RecipeBookType` books, `open` then `filtering`.
        for book in 0..RECIPE_BOOK_TYPE_COUNT {
            body.push(u8::from(book % 2 == 0));
            body.push(u8::from(book == 1));
        }
        write_varint(&mut body, recipes.len() as i32);
        for recipe in recipes {
            write_string(&mut body, recipe);
        }
        if state == 0 {
            write_varint(&mut body, highlights.len() as i32);
            for highlight in highlights {
                write_string(&mut body, highlight);
            }
        }
        body
    }

    fn update_tags_body(registry: &str, tags: &[(&str, &[i32])]) -> Vec<u8> {
        let mut body = Vec::new();
        write_varint(&mut body, 1);
        write_string(&mut body, registry);
        write_varint(&mut body, tags.len() as i32);
        for (name, ids) in tags {
            write_string(&mut body, name);
            write_varint(&mut body, ids.len() as i32);
            for id in *ids {
                write_varint(&mut body, *id);
            }
        }
        body
    }

    /// Bind a loopback pair only to satisfy the transport field: nothing below
    /// performs I/O, every call is table/decoder work.
    fn table_client(version: megu_proto::ProtocolVersion) -> ProtocolClient {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("loopback listener");
        let addr = listener.local_addr().expect("loopback address");
        let stream = TcpStream::connect(addr).expect("loopback connect");
        let _accepted = listener.accept().expect("loopback accept");
        let codec = megu_proto::VersionRouter::with_v767_and_v777()
            .select(version.number())
            .expect("codec for version");
        ProtocolClient::on_stream(stream, codec, version, OnlineAuthOptions::default())
    }

    fn play_id(client: &ProtocolClient, name: &str) -> i32 {
        client
            .codec
            .table()
            .packet_id(PacketPhase::Play, PacketDir::Clientbound, name)
            .unwrap_or_else(|| panic!("{name} is in the play clientbound table")) as i32
    }

    #[test]
    fn add_experience_orb_reads_the_short_amount() {
        // `abw.<init>` reads the amount with `readShort`; a VarInt reader would
        // consume one byte and desync every following packet.
        let orb = decode_add_experience_orb(&orb_body(300, 250)).expect("vanilla orb");
        assert_eq!(orb.entity_id, 300);
        assert_eq!(orb.x, 12.5);
        assert_eq!(orb.y, 64.0);
        assert_eq!(orb.z, -2.25);
        assert_eq!(orb.amount, 250);
        // Truncated and over-long bodies fail closed.
        assert!(decode_add_experience_orb(&orb_body(1, 1)[..8]).is_err());
        let mut trailing = orb_body(1, 1);
        trailing.push(0);
        assert!(decode_add_experience_orb(&trailing).is_err());
    }

    #[test]
    fn bundle_delimiter_and_start_configuration_have_empty_bodies() {
        assert!(decode_bundle_delimiter(&[]).is_ok());
        assert!(decode_start_configuration(&[]).is_ok());
        assert!(decode_bundle_delimiter(&[0]).is_err());
        assert!(decode_start_configuration(&[1, 2]).is_err());
    }

    #[test]
    fn debug_sample_reads_the_long_array_and_the_sample_type() {
        let sample = decode_debug_sample(&debug_sample_body(0, &[7, 9])).expect("tick_time");
        assert_eq!(sample.sample_type, 0);
        assert_eq!(sample.samples, 2);
        // `bls` has one constant, so any other ordinal is not vanilla data.
        assert!(decode_debug_sample(&debug_sample_body(1, &[7])).is_err());
        // A count larger than the body can hold is rejected structurally.
        assert!(decode_debug_sample(&[0x7f, 0x00]).is_err());
    }

    #[test]
    fn play_custom_payload_decodes_the_brand_and_bounds_other_channels() {
        let brand_body = play_custom_payload_body("minecraft:brand", b"\x07vanilla");
        let brand = decode_play_custom_payload(&brand_body).expect("brand payload");
        assert_eq!(brand.channel, "minecraft:brand");
        assert_eq!(brand.brand.as_deref(), Some("vanilla"));

        let modded_body = play_custom_payload_body("mymod:sync", &[1, 2, 3]);
        let modded = decode_play_custom_payload(&modded_body).expect("generic channel");
        assert_eq!(modded.payload, &[1, 2, 3]);
        assert_eq!(modded.brand, None);

        // A channel that is not a resource location is rejected, and so is a
        // brand body with trailing bytes.
        assert!(decode_play_custom_payload(&play_custom_payload_body("nodomain", &[])).is_err());
        assert!(decode_play_custom_payload(&play_custom_payload_body(
            "minecraft:brand",
            &[0x00, 0x01]
        ))
        .is_err());
    }

    #[test]
    fn recipe_book_update_reads_settings_and_state_dependent_lists() {
        let init = decode_recipe_book_update(&recipe_book_body(
            0,
            &["minecraft:stick", "minecraft:torch"],
            &["minecraft:torch"],
        ))
        .expect("init state");
        assert_eq!(init.state, 0);
        assert_eq!(init.settings.len(), RECIPE_BOOK_TYPE_COUNT);
        assert!(init.settings[0].open);
        assert!(!init.settings[0].filtering);
        assert!(init.settings[1].filtering);
        assert_eq!(init.recipes.len(), 2);
        assert_eq!(init.highlights, vec!["minecraft:torch".to_string()]);

        // Only the `init` state carries the highlight list.
        let add = decode_recipe_book_update(&recipe_book_body(1, &["minecraft:torch"], &[]))
            .expect("add state");
        assert_eq!(add.state, 1);
        assert!(add.highlights.is_empty());
        assert_eq!(
            add.recipes,
            vec!["minecraft:torch".to_string()],
            "nothing after the recipe list is consumed for the add state"
        );

        // `aee.a` has three constants.
        assert!(decode_recipe_book_update(&recipe_book_body(3, &[], &[])).is_err());
    }

    /// The `recipe` family is a consumed event now, not an accounted
    /// `Other`: every `aee.a` state reaches the session as
    /// [`PlayEvent::RecipeBookUpdate`], and a malformed body is tolerated as
    /// `Other` while being charged to the ledger as an invalid body.
    #[test]
    fn recipe_book_update_reaches_the_session_as_a_typed_event() {
        let mut client = table_client(megu_proto::ProtocolVersion::V1_21_1);
        let pid = play_id(&client, "recipe");

        for (state, body_recipes, body_highlights) in [
            (0, &["minecraft:stick", "minecraft:torch"][..], &["minecraft:torch"][..]),
            (1, &["minecraft:torch"][..], &[][..]),
            (2, &["minecraft:stick"][..], &[][..]),
        ] {
            let body = recipe_book_body(state, body_recipes, body_highlights);
            let event = client
                .decode_play_event_by_name("recipe", &body)
                .unwrap_or_else(|err| panic!("state {state} decodes: {err}"));
            let PlayEvent::RecipeBookUpdate(update) = event else {
                panic!("state {state} must be a typed recipe-book event");
            };
            assert_eq!(update.state, state);
            assert_eq!(update.settings.len(), RECIPE_BOOK_TYPE_COUNT);
            assert_eq!(update.recipes.len(), body_recipes.len());
            assert_eq!(update.highlights.len(), body_highlights.len());
        }
        // Consumed families are not counted as unmodeled frames.
        assert!(client.s2c_ledger.tally(pid).is_none());

        // A body past the state enum is tolerated, and charged.
        let event = client
            .decode_play_event(pid, &recipe_book_body(3, &[], &[]))
            .expect("a malformed recipe body never aborts the session");
        assert!(matches!(event, PlayEvent::Other(pid_seen) if pid_seen == pid));
        assert_eq!(
            client.s2c_ledger.tally(pid).map(|tally| tally.cause),
            Some(S2cUnmodeled::InvalidBody)
        );
    }

    /// The three serverbound recipe-book packets keep their Protocol 767
    /// field order: `recipe_book_change_settings` = VarInt book + two bools,
    /// `recipe_book_seen_recipe` = one identifier, `place_recipe` = window id
    /// byte, identifier, `make_all` bool.
    #[test]
    fn serverbound_recipe_book_packets_encode_vanilla_field_order() {
        let (name, payload) = encode_recipe_book_change_settings(2, true, false);
        assert_eq!(name, "recipe_book_change_settings");
        let mut r = WireReader::new(&payload);
        assert_eq!(r.read_varint().unwrap(), 2);
        assert!(r.read_bool().unwrap());
        assert!(!r.read_bool().unwrap());
        assert_eq!(r.remaining(), 0);

        let (name, payload) = encode_recipe_book_seen_recipe("minecraft:torch");
        assert_eq!(name, "recipe_book_seen_recipe");
        let mut r = WireReader::new(&payload);
        assert_eq!(r.read_string(32767).unwrap(), "minecraft:torch");
        assert_eq!(r.remaining(), 0);

        let (name, payload) = encode_place_recipe(7, "minecraft:torch", true);
        assert_eq!(name, "place_recipe");
        let mut r = WireReader::new(&payload);
        assert_eq!(r.read_u8().unwrap(), 7);
        assert_eq!(r.read_string(32767).unwrap(), "minecraft:torch");
        assert!(r.read_bool().unwrap());
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn update_tags_walks_registries_tags_and_ids() {
        let registries = decode_update_tags(&update_tags_body(
            "minecraft:item",
            &[("minecraft:planks", &[5, 6, 7]), ("minecraft:logs", &[])],
        ))
        .expect("vanilla tag payload");
        assert_eq!(registries.len(), 1);
        assert_eq!(registries[0].registry, "minecraft:item");
        assert_eq!(registries[0].tags.len(), 2);
        assert_eq!(registries[0].tags[0].0, "minecraft:planks");
        assert_eq!(registries[0].tags[0].1, vec![5, 6, 7]);
        assert!(registries[0].tags[1].1.is_empty());

        // A tag-entry count larger than the remaining bytes is rejected.
        let mut lying = Vec::new();
        write_varint(&mut lying, 1);
        write_string(&mut lying, "minecraft:item");
        write_varint(&mut lying, 1);
        write_string(&mut lying, "minecraft:planks");
        write_varint(&mut lying, 9);
        assert!(decode_update_tags(&lying).is_err());
    }

    #[test]
    fn s2c_ledger_reports_each_family_once_and_counts_every_frame() {
        let mut ledger = S2cLedger::default();
        assert_eq!(ledger.summary(), None);

        let first = ledger.note(0x78, S2cUnmodeled::DecodedNoConsumer, Some("update_tags"));
        let message = first.expect("the first frame of a family is reported");
        assert!(message.contains("update_tags"), "{message}");
        assert!(
            message.contains("decoded, but no client model"),
            "{message}"
        );

        for _ in 0..4 {
            assert_eq!(
                ledger.note(0x78, S2cUnmodeled::DecodedNoConsumer, Some("update_tags")),
                None,
                "repeat frames only advance the counter"
            );
        }
        assert_eq!(ledger.tally(0x78).expect("tally").frames, 5);
        assert_eq!(ledger.frames(), 5);
        assert_eq!(ledger.families(), 1);
        assert_eq!(ledger.tally(0x41), None);

        // A different cause for the same id is its own diagnostic.
        assert!(ledger
            .note(0x78, S2cUnmodeled::InvalidBody, Some("update_tags"))
            .is_some());
        assert_eq!(ledger.frames(), 6);
        assert!(ledger.summary().expect("summary").contains("6"));
    }

    #[test]
    fn remaining_unmodeled_play_families_are_decoded_and_accounted() {
        let mut client = table_client(megu_proto::ProtocolVersion::V1_21_1);
        let expect = [
            (
                "custom_payload",
                play_custom_payload_body("minecraft:brand", b"\x04megu"),
                S2cUnmodeled::DecodedNoConsumer,
            ),
            (
                "debug_sample",
                debug_sample_body(0, &[1, 2, 3]),
                S2cUnmodeled::DecodedNoConsumer,
            ),
            // The two content-table families: `commands` now walks the
            // `ArgumentTypeInfos` parser payloads and `update_recipes` the
            // `minecraft:recipe_serializer` payloads, so both decode instead of
            // being counted as "no shape owner".
            (
                "commands",
                // one bodyless root node, then root index 0
                vec![0x01, 0x00, 0x00, 0x00],
                S2cUnmodeled::DecodedNoConsumer,
            ),
            (
                "update_recipes",
                // an empty recipe table
                vec![0x00],
                S2cUnmodeled::DecodedNoConsumer,
            ),
        ];
        for (name, body, cause) in expect {
            let pid = play_id(&client, name);
            let event = client
                .decode_play_event(pid, &body)
                .unwrap_or_else(|err| panic!("{name} is tolerated, got {err}"));
            assert!(
                matches!(event, PlayEvent::Other(_)),
                "{name} stays an Other envelope"
            );
            let tally = client
                .s2c_ledger
                .tally(pid)
                .unwrap_or_else(|| panic!("{name} is accounted"));
            assert_eq!(tally.frames, 1, "{name}");
            assert_eq!(tally.cause, cause, "{name}");
        }
        assert_eq!(client.s2c_ledger.families(), 4);
        assert_eq!(client.unmodeled_s2c_frames(), 4);
        let summary = client.unmodeled_s2c_summary().expect("summary");
        assert!(summary.contains('4'), "{summary}");
    }

    #[test]
    fn modeled_play_events_decode_experience_orb_bundle_reconfig_and_tags() {
        let mut client = table_client(megu_proto::ProtocolVersion::V1_21_1);

        let orb_pid = play_id(&client, "add_experience_orb");
        let orb_ev = client
            .decode_play_event(orb_pid, &orb_body(7, 3))
            .expect("add_experience_orb decodes");
        assert!(matches!(
            orb_ev,
            PlayEvent::AddExperienceOrb {
                eid: 7,
                amount: 3,
                ..
            }
        ));

        let bundle_pid = play_id(&client, "bundle_delimiter");
        assert!(!client.in_packet_bundle);
        assert_eq!(client.completed_bundles, 0);
        let open = client
            .decode_play_event(bundle_pid, &[])
            .expect("bundle open");
        assert!(matches!(open, PlayEvent::BundleDelimiter));
        assert!(client.in_packet_bundle);
        assert_eq!(client.completed_bundles, 0);
        let close = client
            .decode_play_event(bundle_pid, &[])
            .expect("bundle close");
        assert!(matches!(close, PlayEvent::BundleDelimiter));
        assert!(!client.in_packet_bundle);
        assert_eq!(client.completed_bundles, 1);

        let start_cfg_pid = play_id(&client, "start_configuration");
        let cfg_ev = client
            .decode_play_event(start_cfg_pid, &[])
            .expect("start_configuration decodes");
        assert!(matches!(cfg_ev, PlayEvent::StartConfiguration));

        let tags_pid = play_id(&client, "update_tags");
        let tags_ev = client
            .decode_play_event(
                tags_pid,
                &update_tags_body("minecraft:block", &[("minecraft:logs", &[1, 2])]),
            )
            .expect("update_tags decodes");
        let PlayEvent::UpdateTags { registries } = tags_ev else {
            panic!("expected PlayEvent::UpdateTags");
        };
        assert_eq!(registries.len(), 1);
        assert_eq!(registries[0].registry, "minecraft:block");
        assert_eq!(client.tag_registry_count, 1);
        assert_eq!(client.unmodeled_s2c_frames(), 0);
    }

    #[test]
    fn acknowledge_and_reconfigure_completes_play_to_config_roundtrip() {
        let listener =
            std::net::TcpListener::bind("127.0.0.1:0").expect("loopback listener");
        let addr = listener.local_addr().expect("loopback addr");
        let codec = megu_proto::VersionRouter::with_v767_and_v777()
            .select(PROTOCOL_767)
            .expect("v767 codec");
        let ack_id = codec
            .table()
            .packet_id(
                PacketPhase::Play,
                PacketDir::Serverbound,
                "configuration_acknowledged",
            )
            .expect("ack id") as i32;
        let cfg_tags_id = codec
            .table()
            .packet_id(
                PacketPhase::Configuration,
                PacketDir::Clientbound,
                "update_tags",
            )
            .expect("cfg tags id") as i32;
        let cfg_ping_id = codec
            .table()
            .packet_id(PacketPhase::Configuration, PacketDir::Clientbound, "ping")
            .expect("cfg ping id") as i32;
        let cfg_pong_id = codec
            .table()
            .packet_id(PacketPhase::Configuration, PacketDir::Serverbound, "pong")
            .expect("cfg pong id") as i32;
        let cfg_finish_s2c = codec
            .table()
            .packet_id(
                PacketPhase::Configuration,
                PacketDir::Clientbound,
                "finish_configuration",
            )
            .expect("cfg finish s2c") as i32;
        let cfg_finish_c2s = codec
            .table()
            .packet_id(
                PacketPhase::Configuration,
                PacketDir::Serverbound,
                "finish_configuration",
            )
            .expect("cfg finish c2s") as i32;

        let server = std::thread::spawn(move || {
            let (mut peer, _) = listener.accept().expect("accept");
            peer.set_read_timeout(Some(Duration::from_secs(2)))
                .expect("read timeout");
            peer.set_write_timeout(Some(Duration::from_secs(2)))
                .expect("write timeout");

            let read_frame = |s: &mut TcpStream| -> (i32, Vec<u8>) {
                let mut len_buf = Vec::new();
                loop {
                    let mut b = [0u8; 1];
                    s.read_exact(&mut b).expect("read len byte");
                    len_buf.push(b[0]);
                    if b[0] & 0x80 == 0 {
                        break;
                    }
                }
                let len = WireReader::new(&len_buf).read_varint().expect("frame len") as usize;
                let mut frame = vec![0u8; len];
                s.read_exact(&mut frame).expect("read frame body");
                let mut r = WireReader::new(&frame);
                let pid = r.read_varint().expect("packet id");
                (pid, r.rest().to_vec())
            };
            let write_frame = |s: &mut TcpStream, pid: i32, payload: &[u8]| {
                let mut inner = Vec::new();
                write_varint(&mut inner, pid);
                inner.extend_from_slice(payload);
                let mut outer = Vec::new();
                write_varint(&mut outer, inner.len() as i32);
                outer.extend_from_slice(&inner);
                s.write_all(&outer).expect("write frame");
            };

            let (got_ack, got_ack_body) = read_frame(&mut peer);
            assert_eq!(got_ack, ack_id);
            assert!(got_ack_body.is_empty());

            let tags_payload =
                update_tags_body("minecraft:block", &[("minecraft:logs", &[10, 11])]);
            write_frame(&mut peer, cfg_tags_id, &tags_payload);
            write_frame(&mut peer, cfg_ping_id, &42i32.to_be_bytes());
            let (got_pong, got_pong_body) = read_frame(&mut peer);
            assert_eq!(got_pong, cfg_pong_id);
            assert_eq!(got_pong_body, 42i32.to_be_bytes());

            write_frame(&mut peer, cfg_finish_s2c, &[]);
            let (got_finish, got_finish_body) = read_frame(&mut peer);
            assert_eq!(got_finish, cfg_finish_c2s);
            assert!(got_finish_body.is_empty());
        });

        let stream = TcpStream::connect(addr).expect("connect");
        let mut client = ProtocolClient::on_stream(
            stream,
            codec,
            megu_proto::ProtocolVersion::V1_21_1,
            OnlineAuthOptions::default(),
        );
        client
            .acknowledge_and_reconfigure(Duration::from_secs(2))
            .expect("reconfigure succeeds");
        server.join().expect("server thread");
        assert_eq!(client.reconfiguration_count, 1);
        assert_eq!(client.tag_registry_count, 1);
    }

    #[test]
    fn tolerated_decode_failures_are_counted_instead_of_silent() {
        let mut client = table_client(megu_proto::ProtocolVersion::V1_21_1);

        // `sound_effect` with no body: the audio path cannot decode it, and the
        // failure is now visible instead of being dropped twice.
        let sound = play_id(&client, "sound_effect");
        assert!(matches!(
            client.decode_play_event(sound, &[]).expect("tolerated"),
            PlayEvent::Other(_)
        ));
        assert_eq!(
            client.s2c_ledger.tally(sound).expect("sound tally").cause,
            S2cUnmodeled::InvalidBody
        );

        // `system_chat` whose component NBT is not parseable still yields the
        // frozen event shape (empty text) but reports the failure.
        let chat = play_id(&client, "system_chat");
        let event = client
            .decode_play_event(chat, &[0xff, 0x00])
            .expect("the event shape survives");
        let PlayEvent::SystemChat { text, overlay } = event else {
            panic!("system_chat decoded to the wrong variant");
        };
        assert!(text.is_empty());
        assert!(!overlay);
        assert_eq!(
            client.s2c_ledger.tally(chat).expect("chat tally").cause,
            S2cUnmodeled::InvalidBody
        );

        // `disconnect` keeps its fallback text, and the decode failure is
        // recorded rather than hidden behind it.
        let disconnect = play_id(&client, "disconnect");
        let event = client
            .decode_play_event(disconnect, &[0xff])
            .expect("disconnect is tolerated");
        let PlayEvent::Disconnect(reason) = event else {
            panic!("disconnect decoded to the wrong variant");
        };
        assert_eq!(reason, "disconnected by server");
        assert_eq!(
            client
                .s2c_ledger
                .tally(disconnect)
                .expect("disconnect tally")
                .cause,
            S2cUnmodeled::InvalidBody
        );
    }

    #[test]
    fn wire_26x_play_fallback_warns_once_and_counts_every_family() {
        let mut client = table_client(megu_proto::ProtocolVersion::V26_3);
        assert!(!client.warned_wire_26x_play);

        let add_entity = play_id(&client, "add_entity");
        assert!(matches!(
            client
                .decode_play_event(add_entity, &[])
                .expect("tolerated"),
            PlayEvent::Other(_)
        ));
        assert!(
            client.warned_wire_26x_play,
            "the 26.x fallback warns once per session"
        );
        assert_eq!(
            client
                .s2c_ledger
                .tally(add_entity)
                .expect("26.x tally")
                .cause,
            S2cUnmodeled::OtherVersionWire
        );

        let remove = play_id(&client, "remove_entities");
        client
            .decode_play_event(remove, &[])
            .expect("26.x is tolerated");
        assert_eq!(client.s2c_ledger.families(), 2);
        assert!(client.unmodeled_s2c_frames() >= 2);
    }

    /// `registry_data` for `minecraft:entity_type` installs the server-sent
    /// names positionally: play-phase `add_entity` ids index the same
    /// registry, so an out-of-table (modded) id resolves its real name for
    /// rig classification instead of `modded:unresolved`. Ids past the sent
    /// registry fall back to the pinned builtin table, and clearing the
    /// install restores it.
    #[test]
    fn registry_data_entity_type_names_index_the_play_entity_type_id() {
        use crate::world::{entity_type_registry_name, install_entity_type_registry_names};
        let mut client = table_client(megu_proto::ProtocolVersion::V1_21_1);
        let mut body = Vec::new();
        write_string(&mut body, "minecraft:entity_type");
        write_varint(&mut body, 3);
        for name in ["minecraft:zombie", "minecraft:cow", "mymod:drake"] {
            write_string(&mut body, name);
            body.push(0); // no entry NBT
        }
        client
            .parse_registry_data(&body)
            .expect("entity_type registry parses");
        assert_eq!(
            entity_type_registry_name(0),
            Some("minecraft:zombie"),
            "wire id 0 is the first sent entry"
        );
        assert_eq!(entity_type_registry_name(2), Some("mymod:drake"));
        // Past the sent registry the pinned builtin table answers.
        assert_eq!(
            entity_type_registry_name(124),
            Some("minecraft:zombie"),
            "builtin fallback for ids the server registry does not reach"
        );
        install_entity_type_registry_names(Vec::new());
        assert_eq!(
            entity_type_registry_name(0),
            Some("minecraft:allay"),
            "clearing restores the builtin table"
        );
    }

    #[test]
    fn send_legacy_server_list_ping_writes_unframed_fe_01_via_send_named() {
        let listener =
            std::net::TcpListener::bind("127.0.0.1:0").expect("loopback listener");
        let addr = listener.local_addr().expect("loopback addr");
        let stream = TcpStream::connect(addr).expect("loopback connect");
        let (mut peer, _) = listener.accept().expect("loopback accept");
        peer.set_read_timeout(Some(Duration::from_secs(2)))
            .expect("read timeout");

        let codec = megu_proto::VersionRouter::with_v767_and_v777()
            .select(PROTOCOL_767)
            .expect("v767 codec");
        let mut client = ProtocolClient::on_stream(
            stream,
            codec,
            megu_proto::ProtocolVersion::V1_21_1,
            OnlineAuthOptions::default(),
        );
        client
            .send_legacy_server_list_ping()
            .expect("legacy ping writes");
        assert_eq!(client.packets_tx, 1);

        let mut received = [0u8; 2];
        peer.read_exact(&mut received)
            .expect("unframed 2-byte legacy ping");
        assert_eq!(received, [0xFE, 0x01]);
    }

    // ---------------------------------------------------------------------
    // Chat component interactive spans
    // ---------------------------------------------------------------------

    /// One named child tag of an anonymous-NBT compound (`tag`, `name`, then the
    /// tag's payload).
    fn nbt_child(tag: u8, name: &str, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        out.extend_from_slice(&(name.len() as u16).to_be_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(payload);
        out
    }

    /// A stand-alone compound value: `TAG_Compound`, the children, `TAG_End` —
    /// exactly what `WireReader::read_nbt` reads at the root.
    fn nbt_root(children: &[Vec<u8>]) -> Vec<u8> {
        let mut out = vec![10];
        out.extend_from_slice(&nbt_body(children));
        out
    }

    /// The payload of a compound after its tag and name: the children plus
    /// `TAG_End`.
    fn nbt_body(children: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        for child in children {
            out.extend_from_slice(child);
        }
        out.push(0);
        out
    }

    /// A list payload: element tag, element count, then each element's payload.
    fn nbt_list(elem_tag: u8, items: &[Vec<u8>]) -> Vec<u8> {
        let mut out = vec![elem_tag];
        out.extend_from_slice(&(items.len() as i32).to_be_bytes());
        for item in items {
            out.extend_from_slice(item);
        }
        out
    }

    fn nbt_text(value: &str) -> Vec<u8> {
        let mut payload = (value.len() as u16).to_be_bytes().to_vec();
        payload.extend_from_slice(value.as_bytes());
        payload
    }

    fn nbt_bool(value: bool) -> Vec<u8> {
        vec![u8::from(value)]
    }

    fn nbt_int(value: i32) -> Vec<u8> {
        value.to_be_bytes().to_vec()
    }

    /// `{action, value}` — the 1.21.1 `clickEvent` shape.
    fn nbt_click(action: &str, value: &str) -> Vec<u8> {
        nbt_body(&[
            nbt_child(8, "action", &nbt_text(action)),
            nbt_child(8, "value", &nbt_text(value)),
        ])
    }

    /// `{action, contents}` — the 1.21.1 `hoverEvent` shape.
    fn nbt_hover(action: &str, contents: &[Vec<u8>]) -> Vec<u8> {
        nbt_body(&[
            nbt_child(8, "action", &nbt_text(action)),
            nbt_child(10, "contents", &nbt_body(contents)),
        ])
    }

    #[test]
    fn nbt_chat_spans_inherit_parent_style_and_click_event_into_extra() {
        let extra = nbt_list(
            10,
            &[
                // First child overrides the colour, keeps the inherited click event.
                nbt_body(&[
                    nbt_child(8, "text", &nbt_text(" click")),
                    nbt_child(8, "color", &nbt_text("#ff5555")),
                    nbt_child(1, "underlined", &nbt_bool(true)),
                ]),
                // Second child adds its own insertion + hover, keeping parent colour.
                nbt_body(&[
                    nbt_child(8, "text", &nbt_text(" me")),
                    nbt_child(8, "insertion", &nbt_text("Steve")),
                    nbt_child(
                        10,
                        "hoverEvent",
                        &nbt_hover("show_text", &[nbt_child(8, "text", &nbt_text("hello"))]),
                    ),
                ]),
            ],
        );
        let component = nbt_root(&[
            nbt_child(8, "text", &nbt_text("Server")),
            nbt_child(8, "color", &nbt_text("gold")),
            nbt_child(10, "clickEvent", &nbt_click("run_command", "/spawn")),
            nbt_child(9, "extra", &extra),
        ]);

        let spans = decode_chat_spans_nbt(&component).expect("component decodes");
        assert_eq!(
            spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
            ["Server", " click", " me"],
            "the parent literal and both extra children flatten in order",
        );

        let parent = &spans[0];
        assert_eq!(parent.style.color, Some(0xffaa00), "named colour resolves");
        assert_eq!(
            parent.style.click,
            Some(WireClickEvent::RunCommand("/spawn".into())),
        );

        // `Style.applyTo`: the child's own colour/decoration win, the parent's
        // click event still applies to it.
        let overridden = &spans[1];
        assert_eq!(overridden.style.color, Some(0xff5555), "hex colour resolves");
        assert!(overridden.style.underlined);
        assert_eq!(
            overridden.style.click,
            Some(WireClickEvent::RunCommand("/spawn".into())),
            "extra children inherit the parent click event",
        );

        let hovered = &spans[2];
        assert_eq!(hovered.style.color, Some(0xffaa00), "inherited parent colour");
        assert_eq!(hovered.style.insertion.as_deref(), Some("Steve"));
        assert_eq!(
            hovered.style.hover,
            Some(WireHoverEvent::ShowText(vec!["hello".into()])),
        );
    }

    #[test]
    fn nbt_chat_spans_decode_show_item_and_show_entity_hover_payloads() {
        let show_item = nbt_hover(
            "show_item",
            &[
                nbt_child(8, "id", &nbt_text("minecraft:diamond")),
                nbt_child(3, "count", &nbt_int(3)),
            ],
        );
        let entity = nbt_hover(
            "show_entity",
            &[
                nbt_child(8, "type", &nbt_text("minecraft:pig")),
                nbt_child(
                    8,
                    "id",
                    &nbt_text("a1b2c3d4-0000-0000-0000-00000000abcd"),
                ),
                nbt_child(10, "name", &nbt_body(&[nbt_child(8, "text", &nbt_text("Piggy"))])),
            ],
        );

        let item_component = nbt_root(&[
            nbt_child(8, "text", &nbt_text("item")),
            nbt_child(10, "hoverEvent", &show_item),
        ]);
        let spans = decode_chat_spans_nbt(&item_component).expect("show_item decodes");
        assert_eq!(
            spans[0].style.hover,
            Some(WireHoverEvent::ShowItem {
                id: "minecraft:diamond".into(),
                count: 3,
            }),
        );

        let entity_component = nbt_root(&[
            nbt_child(8, "text", &nbt_text("pig")),
            nbt_child(10, "hoverEvent", &entity),
        ]);
        let spans = decode_chat_spans_nbt(&entity_component).expect("show_entity decodes");
        assert_eq!(
            spans[0].style.hover,
            Some(WireHoverEvent::ShowEntity {
                name: "Piggy".into(),
                entity_type: "minecraft:pig".into(),
                uuid: Some("a1b2c3d4-0000-0000-0000-00000000abcd".into()),
            }),
        );
    }

    #[test]
    fn json_chat_spans_decode_click_url_and_nested_style() {
        let json = r##"{
            "text": "Join",
            "color": "red",
            "clickEvent": {"action": "open_url", "value": "https://example.invalid/rules"},
            "extra": [
                {"text": " now", "bold": true, "insertion": "go"},
                {"text": "", "extra": [{"text": "!", "color": "#00aa00"}]},
                " plain"
            ]
        }"##;
        let spans = decode_chat_spans_json(json).expect("json component decodes");
        assert_eq!(
            spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
            ["Join", " now", "!", " plain"],
        );
        assert_eq!(spans[0].style.color, Some(0xff5555));
        assert_eq!(
            spans[0].style.click,
            Some(WireClickEvent::OpenUrl(
                "https://example.invalid/rules".into()
            )),
        );
        assert!(spans[1].style.bold);
        assert_eq!(spans[1].style.insertion.as_deref(), Some("go"));
        assert_eq!(
            spans[1].style.click,
            Some(WireClickEvent::OpenUrl(
                "https://example.invalid/rules".into()
            )),
            "nested children inherit the parent click event",
        );
        assert_eq!(spans[2].style.color, Some(0x00aa00));
        assert!(!spans[2].style.bold, "a grandchild overrides nothing by default");

        // A malformed document fails closed instead of producing a partial line.
        assert!(decode_chat_spans_json("{\"text\": ").is_err());
        // Unknown click actions (open_file) never become a live chat action.
        let spans = decode_chat_spans_json(
            r#"{"text":"x","clickEvent":{"action":"open_file","value":"/etc/passwd"}}"#,
        )
        .expect("component decodes");
        assert_eq!(spans[0].style.click, None);
    }
}
