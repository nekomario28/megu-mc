// SPDX-License-Identifier: LGPL-3.0-or-later
//! `megu-proto`: the canonical, version-aware Minecraft Java protocol core.
//!
//! This crate is a standalone, zero-dependency library so the same protocol
//! knowledge can be shared by the megu server (`src/play_protocol.rs`), the
//! megu client (`client-app/src/protocol.rs`) and any future tooling, and so
//! new Minecraft versions slot in as *data* (a version pack) rather than as a
//! second copy of the codec.
//!
//! Layers, bottom to top:
//!
//! * [`wire`] — byte-level primitives: `VarInt`/`VarLong`, big-endian scalars,
//!   bounded strings, UUIDs, packed block positions, multi-word bit sets and
//!   packet frames (`VarInt(len) + VarInt(id) + payload`). Everything fails
//!   closed through [`wire::ProtoError`]; nothing in the crate panics on
//!   malformed, truncated or adversarial input.
//! * [`version`] — [`version::ProtocolVersion`] and the structured
//!   [`version::VersionCapabilities`] downstream code switches on instead of
//!   scattering version-string `if`s.
//! * [`table`] — [`table::ProtocolTable`], the data-driven bidirectional
//!   `resource_name <-> protocol_id` map for packet ids (per
//!   [`table::PacketPhase`]/[`table::PacketDir`]) and the core registries
//!   (`minecraft:block`, `minecraft:item`, `minecraft:entity_type`,
//!   `minecraft:menu`, `minecraft:data_component_type`), plus
//!   [`table::IdRemapper`] for O(1) id translation between two versions of one
//!   registry. [`table::ProtocolTable::v767_builtin`] ships the verified 1.21.1
//!   tables, [`table::ProtocolTable::v777_builtin`] the 26.3 packet tables;
//!   [`table::ProtocolTable::from_version_pack_json`] loads the same shape
//!   from normalized DataGenerator reports at runtime.
//! * [`codec`] — the canonical packet IR ([`codec::S2CPacket`],
//!   [`codec::C2SPacket`]), the [`codec::ProtocolCodec`] trait and
//!   [`codec::CodecV767`], the protocol-767 implementation.
//! * [`entity_metadata`] — the canonical 1.21.1 `set_entity_data` body: the
//!   `0..=30` [`entity_metadata::MetaSerializer`] table in vanilla's
//!   registration order, a typed [`entity_metadata::MetaValue`] per serializer
//!   (so the wire id is derived from the payload instead of written beside
//!   it), the JAR-verified [`entity_metadata::meta_index`] constants per entity
//!   class, the framed encoder whose packet id comes from [`table`], and
//!   [`entity_metadata::validate_entry`], the `(kind, index, serializer)`
//!   schema guard.
//! * [`router`] — the multi-version glue: [`router::TableDrivenCodec`] (a
//!   codec over any `VersionCapabilities` + `ProtocolTable` pair, e.g. a
//!   loaded 1.21.4 pack), [`router::SessionRemapper`] (per-connection
//!   registry-id translation) and [`router::VersionRouter`] (codec selection
//!   by handshake protocol number).
//! * [`resolver`] — vanilla's `_minecraft._tcp.<host>.` SRV redirect lookup
//!   and address resolution, pure `std` DNS (RFC 1035/2782).
//! * [`voice_relay`] — the clean-room `VCR1` UDP proximity voice relay: a
//!   compact datagram codec ([`voice_relay::VoicePacket`]), a sans-IO router
//!   ([`voice_relay::VoiceRelayState`]) with distance/dimension culling,
//!   whisper radius, group channels and mute/deafen/block, and the live
//!   non-blocking [`voice_relay::UdpVoiceRelay`] over `std::net::UdpSocket`.
//! * [`friend_relay`] — the port-forwarding-free friend-invite relay
//!   (`FRL2`): Crockford Base32 invite codes ([`friend_relay::InviteCode`])
//!   rendered `MEGU-XXXX-XXXX`, a compact length-prefixed stream-multiplexing
//!   wire protocol ([`friend_relay::FriendPacket`]), the sans-IO
//!   [`friend_relay::FriendRelayRouter`] enforcing `max_guests`, `Instant`-TTL
//!   invite expiry, constant-time secret comparison and per-host stream
//!   isolation, and the live non-blocking [`friend_relay::TcpFriendRelay`]
//!   bridging one host tunnel to many guest TCP connections.
//! * [`seamless_portal`] — Phase 1 Seamless Dimension Transfer
//!   (`megu:portal_seamless_v1`, `MSP1`): the fail-closed packet codec
//!   ([`seamless_portal::SeamlessPortalPacket`]), the generic portal
//!   coordinate mapper ([`seamless_portal::resolve_portal_destination`]),
//!   the nearest-first chunk prefetch planner
//!   ([`seamless_portal::enumerate_prefetch_chunks`]), the server-side
//!   hysteresis tracker ([`seamless_portal::PortalProximityTracker`]) and
//!   the client-side zero-loading-screen crossfade machine
//!   ([`seamless_portal::SeamlessDimTransitionState`]).
//! * [`frl_e2ee`] — the `FRL3` zero-trust end-to-end encryption layer that
//!   runs inside `friend_relay`'s `StreamData`: pure-Rust RFC 7748 X25519,
//!   RFC 8439 ChaCha20-Poly1305 AEAD and HKDF-SHA256, an invite-PSK ephemeral
//!   handshake plus a Noise-IK-style mutual static-identity handshake with
//!   a [`frl_e2ee::FriendAllowlist`], and the directional
//!   [`frl_e2ee::Frl3Cipher`] record layer — after which the relay sees only
//!   ciphertext.
//! * [`friend_session`] — the one-click friend-multiplayer transport kit:
//!   `MEGU-XXXX-XXXX-XXXX` invite codes ([`friend_session::InviteCode`]),
//!   pure-`std` NAT-PMP/PCP/UPnP-IGD port-mapping wire formats with the
//!   always-unmapping [`friend_session::PortLeaseGuard`], a clean-room
//!   STUN binding codec plus the [`friend_session::HolePunchMachine`]
//!   coordinator, and the self-hostable `MGR1` relay framing with its
//!   per-session token-bucket rate limiter — all behind the
//!   EULA-preserving [`friend_session::FriendPublishPolicy`] and explicit
//!   [`friend_session::PublishConsent`] gating.
//! * [`region_merkle_sync`] — Alpha 6 hierarchical region sync and relay
//!   identity routing: the 32x32-chunk quadtree [`region_merkle_sync::RegionMerkleTree`]
//!   with logarithmic `RMK1` diff packets, plus the zero-trust `ZTR1`
//!   public-key blind-relay frame and sans-IO [`region_merkle_sync::BlindRelayRouter`].
//! * [`subworld_wire`] — canonical clean-room 6-DOF sub-world wire codecs
//!   (`SW6D` v2 pose/voxel baselines and `SHLM` v2 helm input frames).
//! * [`claims_wire`] — the clean-room bidirectional `megu:claims_v1` claim
//!   codec both the server and the client GUI speak: tag 1 chunk
//!   delta/snapshot batches ([`claims_wire::ClaimsWireBatch`], byte-identical
//!   to the format the server already emits), tag 2 GUI metadata
//!   ([`claims_wire::ClaimsUiMetadata`]: quota, cost preview, known-player
//!   roster and its 6-bit permission mask) and tag 3 client gestures
//!   ([`claims_wire::ClaimsClientAction`]), plus the custom-payload framing.

pub mod codec;
pub mod entity_metadata;
pub mod item_components;
pub mod mod_wire;
pub mod neoforge_negotiation;
pub mod channel_router;
pub mod chunk_hash_sync;
pub mod claims_wire;
mod data_v767;
mod data_v777;
pub mod friend_relay;
pub mod friend_session;
pub mod frl_auth;
pub mod frl_e2ee;
pub mod lod_v1;
pub mod mgp2_negotiation;
pub mod region_merkle_sync;
pub mod resolver;
pub mod router;
pub mod seamless_portal;
pub mod subworld_wire;
pub mod session;
pub mod table;
pub mod version;
pub mod voice_relay;
pub mod wire;

pub use codec::{
    C2SPacket, CodecV767, EquipmentSlot, ItemStack, LoginProperty, MenuKind,
    ProtocolCodec, RawComponent, RegistryDataEntry, S2CPacket, TeamInfo, TeamOperation,
    MAX_COOKIE_PAYLOAD_BYTES,
};
pub use data_v767::{
    component_id_by_name, component_ids, component_name_by_id, item_id_by_name, item_name_by_id,
    V767_COMPONENT_COUNT,
};
pub use channel_router::{
    classify_channel, decode_register_payload, decode_register_payload_lenient,
    decode_register_payload_lenient_bounded, encode_register_payload, validate_channel_name,
    ChannelDirection, ChannelFirewall, ChannelFirewallConfig, ChannelFirewallMetrics,
    ChannelHandlerKind, ChannelNameError, DropReason, FirewallDisconnectReason, FirewallVerdict,
    LenientRegisterPayload, OperatorRuleError, RegisterPayloadError, ThrottleReason,
    MAX_BULK_PAYLOAD_BYTES, MAX_CHANNEL_NAME_BYTES, MAX_REGISTERED_CHANNELS_PER_PEER,
    MAX_REGISTER_PAYLOAD_BYTES,
};
pub use neoforge_negotiation::{
    is_loader_protocol_channel, negotiate_neoforge_connection, split_packet_payload,
    validate_resource_location, CommonRegisterPayload, CommonVersionPayload, ConfigFilePayload,
    ConnectionProtocol, DirectRegistryReassembler, FabricDirectRegistryPayload,
    FabricOpenScreenPayload, FabricRegistry, FabricRegistryBulk, FabricRegistryIdNamespace,
    FabricRegistryNamespace, FrozenRegistryPayload, LoaderCodecError, LocalPayloadRegistration,
    ModdedNetworkFailure, ModdedNetworkPayload, ModdedNetworkQueryComponent,
    ModdedNetworkQueryGroup, ModdedNetworkQueryPayload, ModdedNetworkSetupFailedPayload,
    ModdedNetworkSetupGroup, NeoForgeNegotiation, NeoForgeNegotiationResult, NetworkChannelEntry,
    PacketFlow, RegistrySnapshot, SplitPacketReassembler, COMMON_REGISTER_CHANNEL,
    COMMON_REGISTER_PAYLOAD_VERSION, COMMON_VERSION_CHANNEL, FABRIC_API_VERSION,
    FABRIC_OPEN_SCREEN_CHANNEL, FABRIC_REGISTER_CHANNEL, FABRIC_REGISTRY_SYNC_CHUNK_BYTES,
    FABRIC_REGISTRY_SYNC_COMPLETE_CHANNEL, FABRIC_REGISTRY_SYNC_DIRECT_CHANNEL,
    FABRIC_UNREGISTER_CHANNEL, LOADER_PROTOCOL_CHANNELS, MAX_COMMON_VERSION_ENTRIES,
    MAX_CONFIG_FILE_BYTES, MAX_CONFIG_FILE_NAME_CHARS, MAX_FABRIC_REGISTRY_BULK_ENTRIES,
    MAX_FABRIC_REGISTRY_GROUPS, MAX_FABRIC_REGISTRY_SYNC_BYTES, MAX_FAILURE_REASON_NBT_BYTES,
    MAX_FROZEN_REGISTRY_BYTES, MAX_NEGOTIATION_FAILURES, MAX_NEGOTIATION_GROUPS,
    MAX_OPEN_SCREEN_EXTRA_DATA_BYTES, MAX_OPEN_SCREEN_TITLE_NBT_BYTES,
    MAX_REGISTRY_SNAPSHOT_ENTRIES, MAX_RESOURCE_LOCATION_BYTES, NEOFORGE_CONFIG_FILE_CHANNEL,
    NEOFORGE_FROZEN_REGISTRY_CHANNEL, NEOFORGE_FROZEN_REGISTRY_SYNC_COMPLETED_CHANNEL,
    NEOFORGE_FROZEN_REGISTRY_SYNC_START_CHANNEL, NEOFORGE_NETWORK_CHANNEL,
    NEOFORGE_REGISTER_CHANNEL, NEOFORGE_SETUP_FAILED_CHANNEL, NEOFORGE_SPLIT_CHANNEL,
    NEOFORGE_VERSION, SPLIT_COMPRESSED_PACKET_LIMIT, SPLIT_STATE_FIRST, SPLIT_STATE_LAST,
    SPLIT_STATE_MIDDLE, SPLIT_UNCOMPRESSED_PACKET_LIMIT, SUPPORTED_COMMON_NETWORKING_VERSIONS,
};
pub use chunk_hash_sync::{
    apply_verified_chunk_delta, chunk_merkle_hash, decode_ckh1, encode_ckh1, plan_chunk_sync,
    section_state_hash, ChunkBlockDelta, ChunkDeltaProvider, ChunkHashEntry,
    ChunkHashSyncPacket, Ckh1Error, FullSyncReason, ServerChunk, CHUNK_HASH_SYNC_CHANNEL,
    CKH1_MAGIC, CKH1_SCHEMA_VERSION, MAX_CKH1_FRAME_BYTES, MAX_CHUNKS_PER_HASH_FRAME,
    MAX_DELTA_EDITS_PER_CHUNK, MAX_EPOCH_LEN,
};
pub use claims_wire::{
    decode_claims_batch, decode_claims_c2s, decode_claims_metadata, decode_claims_s2c,
    decode_custom_payload_frame, encode_claims_batch, encode_claims_c2s, encode_claims_metadata,
    encode_claims_s2c, encode_custom_payload_frame, ClaimsClientAction, ClaimsS2cMessage,
    ClaimsUiMetadata, ClaimsWireBatch, ClaimsWireCell, ClaimsWireEntry, ClaimsWireError,
    WireClaimPermBits, WireCostPreview, WireOwnerKind, WireRosterEntry, CHANNEL_MEGU_CLAIMS_V1,
    CLAIM_PERM_BUILD, CLAIM_PERM_CONTAINERS, CLAIM_PERM_COUNT, CLAIM_PERM_DOORS_AND_SWITCHES,
    CLAIM_PERM_ENTITY_INTERACT, CLAIM_PERM_EXPLOSIONS, CLAIM_PERM_KNOWN_MASK, CLAIM_PERM_REDSTONE,
    MAX_WIRE_CLAIMS_PER_BATCH, MAX_WIRE_ROSTER_ENTRIES, MAX_WIRE_STRING_BYTES,
    WIRE_TAG_CHUNK_BATCH, WIRE_TAG_CLIENT_ACTION, WIRE_TAG_UI_METADATA,
};
pub use friend_relay::{
    ExpiredHost, FriendPacket, FriendRelayConfig, FriendRelayMetrics, FriendRelayRouter,
    Frl3Stream, Frl3StreamError, GuestStream, HostSession, InviteCode, RevokeError,
    TcpFriendRelay, FRIEND_MAGIC, MAX_FRL2_FRAME_BYTES, MAX_STREAM_PAYLOAD_BYTES,
};
pub use frl_e2ee::{
    aead_open, aead_seal, format_friend_id, friend_host_accept,
    friend_host_accept_with_secret, hkdf_expand, hkdf_extract, host_accept,
    host_accept_with_secret, parse_friend_id, random_32_bytes, sas_code, x25519,
    x25519_public, E2eeError, FriendAllowlist, Frl3Ack, Frl3Cipher, Frl3FriendAck,
    Frl3FriendGuestHandshake, Frl3FriendHello, Frl3GuestHandshake, Frl3GuestToken, Frl3Hello,
    Frl3Identity, Frl3Message, MAX_E2EE_RECORD_BYTES,
};
pub use region_merkle_sync::{
    decode_blind_relay_frame, decode_region_merkle_packet, encode_blind_relay_frame,
    encode_region_merkle_packet, negotiate_region_diff, BlindRelayDelivery, BlindRelayError,
    BlindRelayFrame, BlindRelayMetrics, BlindRelayPolicy, BlindRelayRouter, Digest32, NodeId,
    RegionDiffNegotiation, RegionMerkleError, RegionMerklePacket, RegionMerkleTree,
    RelayEndpoint, BLIND_RELAY_FRAME_OVERHEAD_BYTES, BLIND_RELAY_MAGIC,
    BLIND_RELAY_SCHEMA_VERSION, MAX_BLIND_FRAME_BYTES, MAX_BLIND_PAYLOAD_BYTES,
    MAX_RMK1_EPOCH_BYTES, MAX_RMK1_PACKET_BYTES, MAX_RMK1_REGION_ROOTS,
    MAX_RMK1_SUBTREE_NODES, REGION_CHUNK_COUNT, REGION_LEAF_LEVEL, REGION_MERKLE_MAGIC,
    REGION_MERKLE_SCHEMA_VERSION, REGION_ROOT_LEVEL, REGION_TREE_DEPTH, REGION_TREE_LEVELS,
    REGION_WIDTH, RMK1_MAGIC, ZTR1_MAGIC,
};
pub use resolver::{resolve as resolve_server_address, ResolveError};
pub use router::{
    ServerSessionRouter, ServerSessionRouterConfig, SessionRemapSummary, SessionRemapper,
    TableDrivenCodec, VersionRouter,
};
pub use session::{
    text_component, ServerSession, ServerSessionConfig, SessionEvent, SessionOutput, SessionPhase,
};
pub use data_v767::{V767_ENTITY_TYPES, V767_ITEMS};
pub use table::{IdRemapper, PacketDir, PacketPhase, ProtocolTable, Registry, RemapReport};
pub use version::{
    BlockStateJsonFormat, NoTargetVersion, ProtocolVersion, RecipeSyncMode,
    VersionCapabilities,
};
pub use voice_relay::{
    decode_voice_config, encode_voice_config, RouteReject, UdpVoiceRelay, VoiceConfigNotice,
    VoiceDelivery, VoiceGroupKind, VoicePacket, VoicePlayerState, VoiceRelayConfig,
    VoiceRelayMetrics, VoiceRelayState, MAX_OPUS_PAYLOAD_BYTES, MAX_VOICE_DATAGRAM_BYTES,
    VOICE_CONFIG_CHANNEL, VOICE_CONFIG_MAGIC, VOICE_CONFIG_SCHEMA_VERSION, VOICE_CONFIG_WIRE_BYTES,
    VOICE_MAGIC, VOICE_RATE_WINDOW,
};
pub use wire::{
    BitSet, BlockPos, ProtoError, WireReader, WireWriter, MAX_FRAME_LENGTH,
    PROTOCOL_767_MAX_FRAME_BYTES, VANILLA_FRAME_BYTES, MAX_STRING_BYTES,
};
