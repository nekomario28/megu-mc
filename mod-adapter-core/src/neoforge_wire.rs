// SPDX-License-Identifier: LGPL-3.0-or-later

//! Universal Protocol 767 VarInt/string codecs and NeoForge 1.21.1
//! Configuration `frozen_registry*` synchronization frames for ANY mod's
//! [`crate::blockstates::BlockRegistry`].

pub const CHANNEL_FROZEN_REGISTRY_SYNC_START: &str = "neoforge:frozen_registry_sync_start";
pub const CHANNEL_FROZEN_REGISTRY: &str = "neoforge:frozen_registry";
pub const CHANNEL_FROZEN_REGISTRY_SYNC_COMPLETED: &str = "neoforge:frozen_registry_sync_completed";

/// Protocol 767 Configuration clientbound `0x07` Registry Data packet ID.
pub const CONFIG_REGISTRY_DATA_PACKET_ID: u8 = 0x07;

/// Maximum UTF-8 length accepted by the vanilla string codec for registry and
/// entry names (`FriendlyByteBuf` default cap).
pub const MAX_REGISTRY_DATA_NAME_LEN: usize = 32_767;

/// Protocol 767 VarInt encoder.
pub fn write_varint(out: &mut Vec<u8>, value: u32) {
    megu_core::varint::write_varint_i32(value as i32, out);
}

/// Protocol 767 VarInt decoder with strict 5-byte bound.
pub fn read_varint(bytes: &[u8], cursor: &mut usize) -> Option<u32> {
    let tail = bytes.get(*cursor..)?;
    let (value, consumed) = megu_core::varint::read_varint_i32(tail).ok()?;
    *cursor = cursor.checked_add(consumed)?;
    Some(value as u32)
}

/// Protocol 767 UTF-8 string encoder (`VarInt(len) + utf8 bytes`).
pub fn write_mc_string(out: &mut Vec<u8>, text: &str) {
    write_varint(out, text.len() as u32);
    out.extend_from_slice(text.as_bytes());
}

pub fn read_mc_string(bytes: &[u8], cursor: &mut usize, max_len: usize) -> Option<String> {
    let len = read_varint(bytes, cursor)? as usize;
    if len > max_len {
        return None;
    }
    let slice = bytes.get(*cursor..*cursor + len)?;
    *cursor += len;
    std::str::from_utf8(slice).ok().map(str::to_string)
}

/// Exact NeoForge 21.1.x `FrozenRegistryPayload` body: the
/// `ResourceLocation(registry_id)` of `FrozenRegistryPayload.STREAM_CODEC`
/// immediately followed by the raw bytes of `RegistrySnapshot.STREAM_CODEC`.
///
/// `RegistrySnapshot`'s codec caches its two `FriendlyByteBuf.writeMap` maps
/// into one byte array and hands it to `buf.writeBytes(byte[])` — the Netty
/// raw-byte overload — so there is **no** `VarInt` length prefix between the
/// registry name and the maps; the packet body's own framing delimits them.
/// The maps, in order:
///
/// 1. registry-entry runtime id (`VarInt`) -> entry `ResourceLocation`
/// 2. alias `ResourceLocation` -> canonical entry `ResourceLocation`
///
/// `writeMap` itself is `VarInt(size)` followed by each key/value pair.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FrozenRegistryPayload {
    pub registry_id: String,
    /// Registry-entry runtime id -> entry `ResourceLocation` of *that* registry
    /// (for `minecraft:block`, the block id). This is `registry.getId(key)` ->
    /// `key` on the NeoForge side, never a blockstate id or a canonical
    /// `"ns:block[k=v]"` descriptor. `BTreeMap` keeps encoding deterministic in
    /// ascending runtime-id order.
    pub ids: std::collections::BTreeMap<u32, String>,
    /// Alias entry id -> canonical entry id.
    pub aliases: std::collections::BTreeMap<String, String>,
}

/// Alias used by NeoForge's implementation-facing terminology.
pub type RegistrySnapshot = FrozenRegistryPayload;

impl FrozenRegistryPayload {
    /// Encode this snapshot in NeoForge 21.1.x wire order.
    pub fn encode(&self) -> Result<Vec<u8>, &'static str> {
        encode_frozen_registry_payload(self)
    }

    /// Decode a complete payload body, failing closed on trailing bytes or
    /// malformed nested maps.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        decode_frozen_registry_payload(bytes)
    }
}

fn write_resource_location_map(
    out: &mut Vec<u8>,
    map: &std::collections::BTreeMap<String, String>,
) -> Result<(), &'static str> {
    if map.len() > i32::MAX as usize {
        return Err("too many FrozenRegistryPayload aliases");
    }
    write_varint(out, map.len() as u32);
    for (alias, canonical) in map {
        if alias.len() > MAX_REGISTRY_DATA_NAME_LEN || canonical.len() > MAX_REGISTRY_DATA_NAME_LEN {
            return Err("oversized FrozenRegistryPayload alias name");
        }
        write_mc_string(out, alias);
        write_mc_string(out, canonical);
    }
    Ok(())
}

fn write_id_map(
    out: &mut Vec<u8>,
    map: &std::collections::BTreeMap<u32, String>,
) -> Result<(), &'static str> {
    if map.len() > i32::MAX as usize {
        return Err("too many FrozenRegistryPayload ids");
    }
    write_varint(out, map.len() as u32);
    for (runtime_id, name) in map {
        if name.len() > MAX_REGISTRY_DATA_NAME_LEN {
            return Err("oversized FrozenRegistryPayload entry name");
        }
        write_varint(out, *runtime_id);
        write_mc_string(out, name);
    }
    Ok(())
}

/// Encode a NeoForge `FrozenRegistryPayload` exactly as its
/// `STREAM_CODEC`/`RegistrySnapshot.STREAM_CODEC` pair does: the registry id,
/// then the `ids` and `aliases` maps back to back with no length prefix.
pub fn encode_frozen_registry_payload(
    payload: &FrozenRegistryPayload,
) -> Result<Vec<u8>, &'static str> {
    if payload.registry_id.len() > MAX_REGISTRY_DATA_NAME_LEN {
        return Err("oversized FrozenRegistryPayload registry name");
    }
    let mut out = Vec::new();
    write_mc_string(&mut out, &payload.registry_id);
    write_id_map(&mut out, &payload.ids)?;
    write_resource_location_map(&mut out, &payload.aliases)?;
    Ok(out)
}

fn read_id_map(
    bytes: &[u8],
    cursor: &mut usize,
) -> Option<std::collections::BTreeMap<u32, String>> {
    let count = read_varint(bytes, cursor)? as usize;
    // One entry is at least one VarInt key byte plus one string-length byte.
    if count > bytes.len().saturating_sub(*cursor) / 2 {
        return None;
    }
    let mut out = std::collections::BTreeMap::new();
    for _ in 0..count {
        let runtime_id = read_varint(bytes, cursor)?;
        let name = read_mc_string(bytes, cursor, MAX_REGISTRY_DATA_NAME_LEN)?;
        if out.insert(runtime_id, name).is_some() {
            return None;
        }
    }
    Some(out)
}

fn read_resource_location_map(
    bytes: &[u8],
    cursor: &mut usize,
) -> Option<std::collections::BTreeMap<String, String>> {
    let count = read_varint(bytes, cursor)? as usize;
    // One entry is at least two string-length bytes.
    if count > bytes.len().saturating_sub(*cursor) / 2 {
        return None;
    }
    let mut out = std::collections::BTreeMap::new();
    for _ in 0..count {
        let alias = read_mc_string(bytes, cursor, MAX_REGISTRY_DATA_NAME_LEN)?;
        let canonical = read_mc_string(bytes, cursor, MAX_REGISTRY_DATA_NAME_LEN)?;
        if out.insert(alias, canonical).is_some() {
            return None;
        }
    }
    Some(out)
}

/// Decode the exact NeoForge `FrozenRegistryPayload` body layout: registry id,
/// then the two maps with nothing between them. The body must end exactly after
/// the alias map, so a length prefix — or any other extra byte — fails closed,
/// as do duplicate keys.
pub fn decode_frozen_registry_payload(bytes: &[u8]) -> Option<FrozenRegistryPayload> {
    let mut cursor = 0usize;
    let registry_id = read_mc_string(bytes, &mut cursor, MAX_REGISTRY_DATA_NAME_LEN)?;
    let ids = read_id_map(bytes, &mut cursor)?;
    let aliases = read_resource_location_map(bytes, &mut cursor)?;
    (cursor == bytes.len()).then_some(FrozenRegistryPayload {
        registry_id,
        ids,
        aliases,
    })
}

/// Build the `minecraft:block` frozen-registry snapshot for an ordered entry
/// list: registry-entry id (index in `entry_names`) -> block
/// `ResourceLocation`.
///
/// The index order is the same order [`build_config_registry_data_0x07`] writes,
/// so the two frames agree on which runtime id names which block. Aliases stay
/// empty: [`crate::blockstates::BlockRegistry`] does not expose its alias table.
pub fn frozen_registry_snapshot_from_entries(
    registry_id: &str,
    entry_names: &[String],
) -> Result<FrozenRegistryPayload, &'static str> {
    if registry_id.len() > MAX_REGISTRY_DATA_NAME_LEN {
        return Err("oversized FrozenRegistryPayload registry name");
    }
    let mut ids = std::collections::BTreeMap::new();
    for (index, name) in entry_names.iter().enumerate() {
        if name.len() > MAX_REGISTRY_DATA_NAME_LEN {
            return Err("oversized FrozenRegistryPayload entry name");
        }
        let runtime_id = u32::try_from(index).map_err(|_| "too many FrozenRegistryPayload ids")?;
        ids.insert(runtime_id, name.clone());
    }
    Ok(FrozenRegistryPayload {
        registry_id: registry_id.to_string(),
        ids,
        aliases: std::collections::BTreeMap::new(),
    })
}

/// Build the ordered NeoForge 1.21.1 Configuration `0x01` Custom Payload
/// `(channel, payload)` frames for one complete frozen-registry sync:
/// a single `frozen_registry_sync_start` naming every registry, then one
/// `neoforge:frozen_registry` body per snapshot, then a single
/// `frozen_registry_sync_completed`.
///
/// NeoForge's `SyncRegistries.run` emits exactly that shape — `start(all
/// registry names)`, `generateRegistryPackets().forEach(send)`,
/// `completed()` — so a start/completed pair per registry would re-arm the
/// client's sync state in the middle of the stream.
pub fn build_neoforge_frozen_registry_sync_frames(
    snapshots: &[FrozenRegistryPayload],
) -> Result<Vec<(String, Vec<u8>)>, &'static str> {
    if snapshots.len() > i32::MAX as usize {
        return Err("too many frozen registries");
    }
    let mut start_body = Vec::new();
    write_varint(&mut start_body, snapshots.len() as u32);
    for snapshot in snapshots {
        if snapshot.registry_id.len() > MAX_REGISTRY_DATA_NAME_LEN {
            return Err("oversized FrozenRegistryPayload registry name");
        }
        write_mc_string(&mut start_body, &snapshot.registry_id);
    }

    let mut frames = Vec::with_capacity(snapshots.len() + 2);
    frames.push((CHANNEL_FROZEN_REGISTRY_SYNC_START.to_string(), start_body));
    for snapshot in snapshots {
        frames.push((CHANNEL_FROZEN_REGISTRY.to_string(), snapshot.encode()?));
    }
    frames.push((
        CHANNEL_FROZEN_REGISTRY_SYNC_COMPLETED.to_string(),
        Vec::new(),
    ));
    Ok(frames)
}

/// Build a Protocol 767 Configuration `0x07` Registry Data body — packet ID
/// included, transport length/compression framing excluded — synchronizing one
/// custom block/item registry. `entry_names` must list entry resource
/// locations in ascending runtime-ID order; each encodes with an absent
/// optional NBT payload, the static-registry form used for block/item data.
pub fn build_config_registry_data_0x07(
    registry_id: &str,
    entry_names: &[String],
) -> Result<Vec<u8>, &'static str> {
    if registry_id.len() > MAX_REGISTRY_DATA_NAME_LEN {
        return Err("oversized Configuration Registry Data registry name");
    }
    if entry_names.len() > i32::MAX as usize {
        return Err("too many Configuration Registry Data entries");
    }
    for name in entry_names {
        if name.len() > MAX_REGISTRY_DATA_NAME_LEN {
            return Err("oversized Configuration Registry Data entry name");
        }
    }
    let mut body = Vec::with_capacity(8 + entry_names.len() * 24);
    body.push(CONFIG_REGISTRY_DATA_PACKET_ID);
    write_mc_string(&mut body, registry_id);
    write_varint(&mut body, entry_names.len() as u32);
    for name in entry_names {
        write_mc_string(&mut body, name);
        body.push(0);
    }
    Ok(body)
}

/// Decode a body produced by [`build_config_registry_data_0x07`], returning the
/// registry identifier and ordered entry names. Only the absent-NBT static
/// form is supported; any present entry payload fails closed.
pub fn decode_config_registry_data_0x07(body: &[u8]) -> Option<(String, Vec<String>)> {
    if body.first().copied() != Some(CONFIG_REGISTRY_DATA_PACKET_ID) {
        return None;
    }
    let mut cursor = 1usize;
    let registry = read_mc_string(body, &mut cursor, MAX_REGISTRY_DATA_NAME_LEN)?;
    let count = read_varint(body, &mut cursor)? as usize;
    // Each entry needs at least a VarInt length byte plus the absent-NBT byte,
    // so a count beyond half the remaining body is provably malformed.
    if count > (body.len() - cursor) / 2 {
        return None;
    }
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        let name = read_mc_string(body, &mut cursor, MAX_REGISTRY_DATA_NAME_LEN)?;
        match body.get(cursor) {
            Some(0) => cursor += 1,
            _ => return None,
        }
        entries.push(name);
    }
    (cursor == body.len()).then_some((registry, entries))
}

// The Fabric-family counterpart of the `neoforge:frozen_registry*` frames
// above: `fabric:registry/sync/direct` carries the same
// registry→(entry, raw id) snapshot on Fabric API 1.21.1 and reuses this
// module's VarInt/string primitives (the codec itself lives in
// `crate::loader_extensions` next to the other loader-extension codecs).
pub use crate::loader_extensions::{
    decode_fabric_registry_sync_direct, encode_fabric_registry_sync_direct,
    FabricRegistrySyncMap, CHANNEL_FABRIC_REGISTRY_SYNC_DIRECT,
    MAX_FABRIC_REGISTRY_SYNC_BODY_BYTES, MAX_FABRIC_REGISTRY_SYNC_ENTRIES,
    MAX_FABRIC_REGISTRY_SYNC_REGISTRIES,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blockstates::{
        BlockDef, BlockRegistry, PropertyDef, UniversalBlockRole, DEFAULT_BASE_STATE_ID,
    };

    fn test_registry() -> BlockRegistry {
        BlockRegistry::build(
            DEFAULT_BASE_STATE_ID,
            vec![
                BlockDef {
                    id: "mekanism:universal_cable".into(),
                    properties: vec![PropertyDef::new("tier", &["basic", "advanced"])],
                    load_factor: 0.0,
                    capacity_factor: 0.0,
                    role: UniversalBlockRole::NetworkCable,
                },
                BlockDef {
                    id: "ae2:fluix_cable".into(),
                    properties: vec![],
                    load_factor: 0.5,
                    capacity_factor: 0.0,
                    role: UniversalBlockRole::NetworkCable,
                },
                BlockDef {
                    id: "pipez:item_pipe".into(),
                    properties: vec![],
                    load_factor: 0.0,
                    capacity_factor: 0.0,
                    role: UniversalBlockRole::TransportPipe,
                },
            ],
        )
        .unwrap()
    }

    #[test]
    fn registry_data_0x07_round_trips_custom_block_and_item_registries() {
        let reg = test_registry();
        let block_names: Vec<String> = reg.blocks().iter().map(|b| b.id.clone()).collect();
        // Blocks sort canonically by (namespace, path) regardless of input order.
        assert_eq!(
            block_names,
            [
                "ae2:fluix_cable",
                "mekanism:universal_cable",
                "pipez:item_pipe"
            ]
        );

        let body = build_config_registry_data_0x07("minecraft:block", &block_names).unwrap();
        assert_eq!(body[0], CONFIG_REGISTRY_DATA_PACKET_ID);
        let (registry, entries) = decode_config_registry_data_0x07(&body).unwrap();
        assert_eq!(registry, "minecraft:block");
        assert_eq!(entries, block_names);

        let item_names = vec![
            "ae2:certus_quartz_crystal".to_string(),
            "mekanism:bio_fuel".to_string(),
        ];
        let item_body = build_config_registry_data_0x07("minecraft:item", &item_names).unwrap();
        assert_eq!(
            decode_config_registry_data_0x07(&item_body),
            Some(("minecraft:item".to_string(), item_names))
        );
    }

    #[test]
    fn registry_data_0x07_rejects_malformed_bodies_and_oversized_names() {
        let names = vec!["mekanism:universal_cable".to_string()];
        let body = build_config_registry_data_0x07("minecraft:block", &names).unwrap();

        // Wrong packet ID.
        let mut wrong_id = body.clone();
        wrong_id[0] = 0x08;
        assert!(decode_config_registry_data_0x07(&wrong_id).is_none());
        // Truncation and trailing garbage both fail closed.
        assert!(decode_config_registry_data_0x07(&body[..body.len() - 1]).is_none());
        let mut extra = body.clone();
        extra.push(0);
        assert!(decode_config_registry_data_0x07(&extra).is_none());
        // A present entry NBT byte is not the static block/item form.
        let mut present_nbt = body.clone();
        *present_nbt.last_mut().unwrap() = 1;
        assert!(decode_config_registry_data_0x07(&present_nbt).is_none());
        // Inflated entry count beyond what the remaining bytes can hold.
        let mut inflated = Vec::new();
        inflated.push(CONFIG_REGISTRY_DATA_PACKET_ID);
        write_mc_string(&mut inflated, "minecraft:block");
        write_varint(&mut inflated, 1_000_000);
        assert!(decode_config_registry_data_0x07(&inflated).is_none());
        // Oversized entry/registry names fail at build time.
        let oversized = vec!["x".repeat(MAX_REGISTRY_DATA_NAME_LEN + 1)];
        assert_eq!(
            build_config_registry_data_0x07("minecraft:block", &oversized),
            Err("oversized Configuration Registry Data entry name")
        );
        assert_eq!(
            build_config_registry_data_0x07(&"x".repeat(MAX_REGISTRY_DATA_NAME_LEN + 1), &names),
            Err("oversized Configuration Registry Data registry name")
        );
        assert!(decode_config_registry_data_0x07(&[]).is_none());
    }

    /// `FrozenRegistryPayload`'s NeoForge body, written out by hand from the
    /// shipped codecs: `ResourceLocation(registry)` then the raw
    /// `RegistrySnapshot` byte array (`ByteBuf.writeBytes(byte[])`, the Netty
    /// raw overload), so no `VarInt` length separates the two. Spelling the
    /// bytes literally keeps a shared encoder bug from making this pass.
    fn neoforge_frozen_registry_bytes() -> Vec<u8> {
        let mut expected = Vec::new();
        expected.extend_from_slice(b"\x0fminecraft:block");
        // writeMap(ids: VarInt runtime id -> ResourceLocation entry)
        expected.extend_from_slice(b"\x02");
        expected.extend_from_slice(b"\x00");
        expected.extend_from_slice(b"\x0dminecraft:air");
        expected.extend_from_slice(b"\x04");
        expected.extend_from_slice(b"\x0ccreate:shaft");
        // writeMap(aliases: ResourceLocation alias -> ResourceLocation entry)
        expected.extend_from_slice(b"\x01");
        expected.extend_from_slice(b"\x10create:old_shaft");
        expected.extend_from_slice(b"\x0ccreate:shaft");
        expected
    }

    fn neoforge_frozen_registry_payload() -> FrozenRegistryPayload {
        FrozenRegistryPayload {
            registry_id: "minecraft:block".to_string(),
            ids: std::collections::BTreeMap::from([
                (0u32, "minecraft:air".to_string()),
                (4u32, "create:shaft".to_string()),
            ]),
            aliases: std::collections::BTreeMap::from([(
                "create:old_shaft".to_string(),
                "create:shaft".to_string(),
            )]),
        }
    }

    #[test]
    fn frozen_registry_payload_matches_raw_neoforge_snapshot_bytes() {
        let expected = neoforge_frozen_registry_bytes();
        let payload = neoforge_frozen_registry_payload();
        assert_eq!(payload.encode().unwrap(), expected);
        assert_eq!(
            decode_frozen_registry_payload(&expected),
            Some(payload.clone())
        );

        // The byte after the registry name is the ids-map count, not a
        // byte-array length.
        let after_registry = b"\x0fminecraft:block".len();
        assert_eq!(expected[after_registry], 2);

        // The old framing — a VarInt byte-array length between the registry
        // name and the maps — is not NeoForge wire and must be rejected.
        let inner_len = u8::try_from(expected.len() - after_registry).unwrap();
        let mut prefixed = Vec::new();
        prefixed.extend_from_slice(b"\x0fminecraft:block");
        prefixed.push(inner_len);
        prefixed.extend_from_slice(&expected[after_registry..]);
        assert!(decode_frozen_registry_payload(&prefixed).is_none());

        // Truncation and trailing bytes both fail closed.
        assert!(decode_frozen_registry_payload(&expected[..expected.len() - 1]).is_none());
        let mut trailing = expected.clone();
        trailing.push(0);
        assert!(decode_frozen_registry_payload(&trailing).is_none());
        assert!(decode_frozen_registry_payload(&[]).is_none());
    }

    #[test]
    fn frozen_registry_snapshot_ids_are_registry_entries_not_blockstates() {
        let reg = test_registry();
        let block_names: Vec<String> = reg.blocks().iter().map(|b| b.id.clone()).collect();
        let snapshot =
            frozen_registry_snapshot_from_entries("minecraft:block", &block_names).unwrap();

        // Registry-entry runtime id -> the block's own ResourceLocation, in the
        // same order the Configuration `0x07` entry list uses.
        let ids: Vec<(u32, String)> = snapshot.ids.clone().into_iter().collect();
        assert_eq!(
            ids,
            vec![
                (0, "ae2:fluix_cable".to_string()),
                (1, "mekanism:universal_cable".to_string()),
                (2, "pipez:item_pipe".to_string()),
            ]
        );
        for (runtime_id, entry) in &snapshot.ids {
            // A property-bearing block's Save canonical form is
            // `ns:block[k=v]`; a registry entry never carries that suffix.
            assert!(
                !entry.contains('['),
                "{entry} is a blockstate descriptor, not a registry entry"
            );
            assert!(block_names.contains(entry), "{entry} is not a block id");
            // Blockstate ids are offset past the base state id, so none can
            // collide with a dense registry-entry id.
            assert!(
                reg.states()
                    .iter()
                    .all(|state| state.state_id != *runtime_id),
                "{runtime_id} is a blockstate id, not a registry-entry id"
            );
        }
        assert!(snapshot.aliases.is_empty());
        assert_eq!(
            decode_frozen_registry_payload(&snapshot.encode().unwrap()),
            Some(snapshot)
        );
    }

    #[test]
    fn frozen_registry_sync_emits_one_start_all_snapshots_and_one_completion() {
        let block = frozen_registry_snapshot_from_entries(
            "minecraft:block",
            &["ae2:fluix_cable".to_string()],
        )
        .unwrap();
        let item = frozen_registry_snapshot_from_entries(
            "minecraft:item",
            &["ae2:certus_quartz_crystal".to_string()],
        )
        .unwrap();
        let frames =
            build_neoforge_frozen_registry_sync_frames(&[block.clone(), item.clone()]).unwrap();

        assert_eq!(frames.len(), 4);
        assert_eq!(frames[0].0, CHANNEL_FROZEN_REGISTRY_SYNC_START);
        // VarInt(2) then both registry names: the one start payload lists every
        // registry the client should expect.
        assert_eq!(
            frames[0].1,
            b"\x02\x0fminecraft:block\x0eminecraft:item".to_vec()
        );
        assert_eq!(frames[1].0, CHANNEL_FROZEN_REGISTRY);
        assert_eq!(frames[1].1, block.encode().unwrap());
        assert_eq!(frames[2].0, CHANNEL_FROZEN_REGISTRY);
        assert_eq!(frames[2].1, item.encode().unwrap());
        assert_eq!(frames[3].0, CHANNEL_FROZEN_REGISTRY_SYNC_COMPLETED);
        assert!(frames[3].1.is_empty());

        // No registry still yields exactly one start and one completion.
        let empty = build_neoforge_frozen_registry_sync_frames(&[]).unwrap();
        assert_eq!(empty.len(), 2);
        assert_eq!(empty[0].0, CHANNEL_FROZEN_REGISTRY_SYNC_START);
        assert_eq!(empty[0].1, vec![0]);
        assert_eq!(empty[1].0, CHANNEL_FROZEN_REGISTRY_SYNC_COMPLETED);
        assert!(empty[1].1.is_empty());

        // Oversized names fail at build time instead of emitting a stub frame.
        assert_eq!(
            build_neoforge_frozen_registry_sync_frames(&[FrozenRegistryPayload {
                registry_id: "x".repeat(MAX_REGISTRY_DATA_NAME_LEN + 1),
                ..Default::default()
            }]),
            Err("oversized FrozenRegistryPayload registry name")
        );
        assert_eq!(
            frozen_registry_snapshot_from_entries(
                "minecraft:block",
                &["x".repeat(MAX_REGISTRY_DATA_NAME_LEN + 1)],
            ),
            Err("oversized FrozenRegistryPayload entry name")
        );
    }
}
