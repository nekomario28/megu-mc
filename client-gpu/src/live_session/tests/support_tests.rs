// SPDX-License-Identifier: LGPL-3.0-or-later
//! Shared `live_session` test fixtures and helpers.

#![allow(unused_imports)]

use super::super::*;
use super::survival_wiring_tests::{flat_chunk, flat_dimension};
use super::*;

pub(super) use crate::renderer::{
    probe_adapters, request_gpu_device, section_geometry, FluidSurface, GpuRenderer, RendererError,
    OFFSCREEN_FORMAT,
};

pub(super) use crate::Camera;

#[cfg(megu_vanilla_data)]
pub(super) use megu_client::protocol::EquipmentEntry;

pub(super) use megu_client::protocol::{
    decode_chunk_packet, decode_custom_payload_packet, decode_packet_body, encode_packet,
    write_varint, DecodedMotionPhase, WireReader, CHANNEL_ANIM_V1, CHANNEL_MAGIC_V1,
    CHANNEL_MOTION_V1, CHANNEL_SEASON_V1, CHANNEL_VFX_V1, SSN1_MAGIC, SSN1_VERSION,
};

pub(super) use megu_client_mesh::tactile_effects::{
    FluidEntryBody, TactileParticleKind, TactilePreset,
};

pub(super) use megu_client_mesh::vanilla_plus_nature::{ActiveSeasonKind, NatureParticleKind};

pub(super) use megu_client_mesh::vfx_engine::{DynamicColoredLight, Vfx1Packet, VfxCommand};

pub(super) use megu_client_mesh::RenderBackendPreference;

pub(super) use megu_kernel::skeletal_anim::{encode_animation_trigger, AnimationTrigger, LoopMode};

pub(super) use std::io::{Read, Write};

pub(super) use std::net::{TcpListener, TcpStream};

/// First vanilla client JAR the live session's own local-first scan finds,
/// or `None` on a machine with no Minecraft install — the jar-backed
/// checks skip there instead of failing.
pub(super) fn probe_vanilla_jar() -> Option<std::path::PathBuf> {
    crate::vanilla_bootstrap::local_vanilla_jar_candidates(&SessionPaths::default())
        .into_iter()
        .find(|jar| crate::vanilla_bootstrap::is_valid_jar_candidate(jar))
}

pub(super) fn session() -> (LiveSession, SyncSender<WorkerMessage>) {
    let (tx, incoming) = mpsc::sync_channel(8);
    let (outgoing, _rx) = mpsc::sync_channel(8);
    (LiveSession::with_channels(incoming, outgoing), tx)
}

/// SW6D v1 builder for `(subworld_id, x, flags)` pose rows — the same
/// layout `subworld_custom_payload_channels_dispatch_inbound_and_outbound`
/// writes inline.
pub(super) fn sw6d_test_frame(poses: &[(u64, f64, u8)]) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"SW6D");
    bytes.push(1);
    bytes.extend_from_slice(&(poses.len() as u16).to_be_bytes());
    for &(id, x, flags) in poses {
        bytes.extend_from_slice(&id.to_be_bytes());
        for value in [x, 5.0, 6.0] {
            bytes.extend_from_slice(&value.to_be_bytes());
        }
        for value in [0.0f32, 0.0, 0.0, 1.0] {
            bytes.extend_from_slice(&value.to_be_bytes());
        }
        for _ in 0..6 {
            bytes.extend_from_slice(&0.0f32.to_be_bytes());
        }
        bytes.push(flags);
    }
    bytes
}

pub(super) fn portal_test_link_table() -> PortalLinkTable {
    use mod_offload::portal_link::{PortalGateLink, PortalPlaneFrame};

    let frame = |origin| {
        PortalPlaneFrame::new(origin, [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], 2.0, 3.0)
            .expect("valid portal test frame")
    };
    let gate = PortalGateLink::new(7, 0, 1, frame([0.5, 0.5, 0.0]), frame([0.5, 0.5, 100.0]))
        .expect("valid portal test gate");
    let mut table = PortalLinkTable::new();
    table.upsert_gate(gate).expect("valid portal test link");
    table
}

pub(super) fn sw6d_portal_ship_frame(mode_spawn: bool, center_z: f64, revision: u64) -> Vec<u8> {
    use megu_proto::subworld_wire::{
        encode_sw6d_frame, SubworldFrameMode, SubworldPoseRecord,
        SubworldSyncFrame as WireSubworldSyncFrame,
    };

    let record = SubworldPoseRecord {
        subworld_id: 77,
        dimension_id: 0,
        revision,
        pos: [0.5, 0.5, center_z],
        quat: [0.0, 0.0, 0.0, 1.0],
        vel: [0.0, 0.0, -0.1],
        ang_vel: [0.0; 3],
        pivot: [0.5, 0.5, 0.5],
        flags: 0,
        voxels: if mode_spawn {
            vec![([0, 0, 0], 1)]
        } else {
            Vec::new()
        },
    };
    encode_sw6d_frame(&WireSubworldSyncFrame {
        mode: if mode_spawn {
            SubworldFrameMode::Spawn
        } else {
            SubworldFrameMode::Pose
        },
        records: vec![record],
    })
    .expect("portal SW6D test frame encodes")
}

/// Inputs for one generalized SW6D spawn record. Grouping them keeps the
/// wire helper at the owning record boundary instead of growing an
/// positional argument list every time the portal contract gains a field.
pub(super) struct Sw6dPortalRecordSpec {
    pub(super) subworld_id: u64,
    pub(super) dimension_id: u32,
    pub(super) pos: [f64; 3],
    pub(super) quat: [f32; 4],
    pub(super) vel: [f32; 3],
    pub(super) pivot: [f32; 3],
    pub(super) voxels: Vec<([i16; 3], u32)>,
    pub(super) revision: u64,
}

/// SW6D spawn frame carrying an arbitrary pose, pivot and voxel hull in
/// an arbitrary dimension — the generalized form of
/// `sw6d_portal_ship_frame` for rotated, scaled and offset-origin cases.
pub(super) fn sw6d_portal_record_frame(spec: Sw6dPortalRecordSpec) -> Vec<u8> {
    use megu_proto::subworld_wire::{
        encode_sw6d_frame, SubworldFrameMode, SubworldPoseRecord,
        SubworldSyncFrame as WireSubworldSyncFrame,
    };

    encode_sw6d_frame(&WireSubworldSyncFrame {
        mode: SubworldFrameMode::Spawn,
        records: vec![SubworldPoseRecord {
            subworld_id: spec.subworld_id,
            dimension_id: spec.dimension_id,
            revision: spec.revision,
            pos: spec.pos,
            quat: spec.quat,
            vel: spec.vel,
            ang_vel: [0.0; 3],
            pivot: spec.pivot,
            flags: 0,
            voxels: spec.voxels,
        }],
    })
    .expect("portal SW6D record frame encodes")
}

pub(super) fn varint(out: &mut Vec<u8>, mut value: u32) {
    loop {
        let part = (value & 0x7f) as u8;
        value >>= 7;
        out.push(part | if value == 0 { 0 } else { 0x80 });
        if value == 0 {
            break;
        }
    }
}

pub(super) fn wire_string(out: &mut Vec<u8>, value: &str) {
    varint(out, value.len() as u32);
    out.extend_from_slice(value.as_bytes());
}

pub(super) fn decoded_frame(packet_id: i32, payload: &[u8]) -> Vec<u8> {
    // Exercise the same VarInt length/pid framing as the TCP receiver.
    let frame = encode_packet(packet_id, payload, None);
    let mut reader = WireReader::new(&frame);
    let length = usize::try_from(reader.read_varint().unwrap()).unwrap();
    assert_eq!(reader.remaining(), length);
    let (decoded_id, body) = decode_packet_body(reader.rest(), None).unwrap();
    assert_eq!(decoded_id, packet_id);
    body
}

pub(super) fn read_loopback_frame(socket: &mut TcpStream) -> (i32, Vec<u8>) {
    let mut length = 0u32;
    for shift in (0..35).step_by(7) {
        let mut byte = [0];
        socket.read_exact(&mut byte).unwrap();
        length |= u32::from(byte[0] & 0x7f) << shift;
        if byte[0] & 0x80 == 0 {
            break;
        }
    }
    assert!(length < 8 * 1024 * 1024);
    let mut packet = vec![0; length as usize];
    socket.read_exact(&mut packet).unwrap();
    decode_packet_body(&packet, None).unwrap()
}

pub(super) fn send_loopback_frame(socket: &mut TcpStream, packet_id: i32, data: &[u8]) {
    socket
        .write_all(&encode_packet(packet_id, data, None))
        .unwrap();
}

pub(super) fn framed(channel: &str, payload: &[u8]) -> ClientPlayEvent {
    let mut wire = Vec::new();
    wire_string(&mut wire, channel);
    wire.extend_from_slice(payload);
    let body = decoded_frame(0x19, &wire);
    ClientPlayEvent::CustomChannel(
        decode_custom_payload_packet(&body).expect("framed custom packet"),
    )
}

pub(super) fn stone_chunk() -> Vec<u8> {
    // Protocol 767 level_chunk_with_light body, dimension -64..320.
    // A single 16x16x16 solid stone section is surrounded by air.
    let mut sections = Vec::new();
    for section in 0..24 {
        sections.extend_from_slice(&(if section == 4 { 4096i16 } else { 0 }).to_be_bytes());
        sections.push(0); // single-valued block palette
        varint(&mut sections, if section == 4 { 1 } else { 0 });
        varint(&mut sections, 0); // no block data array
        sections.push(0); // single-valued biome palette
        varint(&mut sections, 0);
        varint(&mut sections, 0);
    }
    let mut body = Vec::new();
    body.extend_from_slice(&0i32.to_be_bytes()); // chunk X
    body.extend_from_slice(&0i32.to_be_bytes()); // chunk Z
    body.extend_from_slice(&[10, 0]); // empty unnamed compound heightmap
    varint(&mut body, sections.len() as u32);
    body.extend_from_slice(&sections);
    for _ in 0..5 {
        varint(&mut body, 0);
    } // block entities and four light masks
    varint(&mut body, 0); // sky arrays
    varint(&mut body, 0); // block arrays
    body
}

pub(super) fn assert_live_gpu_frame(world: &WorldState) -> Option<GpuRenderer> {
    let reports = probe_adapters(RenderBackendPreference::Auto);
    if reports.is_empty() {
        crate::renderer::skip_without_gpu("live GPU render: probe_adapters found 0 adapters");
        return None;
    }
    let ctx = match request_gpu_device(RenderBackendPreference::Auto, None, None) {
        Ok(ctx) => ctx,
        Err(RendererError::NoAdapter(error)) => {
            panic!("probe found adapters but request failed: {error}")
        }
        Err(error) => panic!("live GPU setup failed: {error}"),
    };
    eprintln!(
        "live GPU test adapter: {:?} {}",
        ctx.report.backend, ctx.report.name
    );
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    let camera = Camera {
        position: [8.0, 20.0, 30.0],
        yaw_deg: 0.0,
        pitch_deg: -25.0,
        ..Camera::default()
    };
    let blank = renderer
        .render_offscreen_rgba(128, 128, &camera, None)
        .unwrap();
    assert_eq!(renderer.update_live_terrain(world), 1);
    // Uploads are budget-deferred: the section becomes GPU-resident on
    // the next rendered frame's drain, not inside `update_live_terrain`.
    assert_eq!(renderer.pending_upload_count(), 1);
    assert_eq!(renderer.live_section_count(), 0);
    let rendered = renderer
        .render_offscreen_rgba(128, 128, &camera, None)
        .unwrap();
    assert_eq!(renderer.live_section_count(), 1);
    assert!(
        rendered
            .iter()
            .zip(&blank)
            .any(|(pixel, baseline)| pixel != baseline),
        "decoded live chunk must change GPU pixels from an empty world"
    );
    eprintln!(
        "live chunk changed offscreen GPU frame ({} bytes)",
        rendered.len()
    );
    Some(renderer)
}

// The server starts Create's dynamic block states at the pinned vanilla count.
pub(super) const MRS1_WATER_WHEEL_STATE_ID: u32 = megu_kernel::STATE_COUNT;

pub(super) const MRS1_SHAFT_STATE_ID: u32 = MRS1_WATER_WHEEL_STATE_ID + 1;

pub(super) fn mrs1_frame() -> Vec<u8> {
    mrs1_frame_rows(&[
        (MRS1_WATER_WHEEL_STATE_ID, "create:water_wheel", "x"),
        (MRS1_SHAFT_STATE_ID, "create:shaft", "y"),
    ])
}

/// `MRS1` registry frame with a caller-chosen dynamic block-state table, so
/// a test can register an arbitrary modded namespace's block without a
/// compiled-in mod list.
pub(super) fn mrs1_frame_rows(rows: &[(u32, &str, &str)]) -> Vec<u8> {
    let base_state = rows.first().map_or(MRS1_WATER_WHEEL_STATE_ID, |row| row.0);
    let mut frame = b"MRS1".to_vec();
    frame.extend_from_slice(&1u16.to_be_bytes());
    frame.extend_from_slice(&base_state.to_be_bytes()); // base_block_state_id
    frame.extend_from_slice(&9_000u32.to_be_bytes()); // base_item_id
    frame.extend_from_slice(&(rows.len() as u32).to_be_bytes()); // block state count
    for (id, name, axis) in rows {
        frame.extend_from_slice(&id.to_be_bytes());
        frame.extend_from_slice(&(name.len() as u16).to_be_bytes());
        frame.extend_from_slice(name.as_bytes());
        frame.extend_from_slice(&1u16.to_be_bytes());
        for s in ["axis", axis] {
            frame.extend_from_slice(&(s.len() as u16).to_be_bytes());
            frame.extend_from_slice(s.as_bytes());
        }
    }
    frame.extend_from_slice(&1u32.to_be_bytes()); // item count
    frame.extend_from_slice(&9_000u32.to_be_bytes());
    let item = "create:wrench";
    frame.extend_from_slice(&(item.len() as u16).to_be_bytes());
    frame.extend_from_slice(item.as_bytes());
    let crc = megu_core::hash::crc32_ieee(&frame);
    frame.extend_from_slice(&crc.to_be_bytes());
    frame
}

pub(super) fn load_mrs1_fixture(live: &mut LiveSession) {
    load_mrs1_fixture_rows(
        live,
        &[
            (MRS1_WATER_WHEEL_STATE_ID, "create:water_wheel", "x"),
            (MRS1_SHAFT_STATE_ID, "create:shaft", "y"),
        ],
    );
}

pub(super) fn load_mrs1_fixture_rows(live: &mut LiveSession, rows: &[(u32, &str, &str)]) {
    // Reserve the dynamic ids in the test world's palettes before chunk ingest.
    let highest = rows
        .iter()
        .map(|row| row.0)
        .max()
        .unwrap_or(MRS1_SHAFT_STATE_ID);
    assert!(live.world.state_count <= MRS1_WATER_WHEEL_STATE_ID as usize);
    live.world.state_count = (highest + 1) as usize;
    let body = decoded_frame(0x27, &stone_chunk());
    let chunk = decode_chunk_packet(&body, 24, 64).unwrap();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::ChunkData(Box::new(chunk))))
        .unwrap();
    live.apply_event(framed(CHANNEL_MOD_REGISTRY_SYNC, &mrs1_frame_rows(rows)))
        .unwrap();
}

pub(super) fn template_bounds(vertices: &[TerrainVertex]) -> ([f32; 3], [f32; 3]) {
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for vertex in vertices {
        for axis in 0..3 {
            min[axis] = min[axis].min(vertex.position[axis]);
            max[axis] = max[axis].max(vertex.position[axis]);
        }
    }
    (min, max)
}

/// A block-model catalog with one arbitrary modded namespace's block: a
/// kiln-sized 8×4×8 px element (so the baked geometry is distinguishable
/// from every procedural family template) plus the sprite its faces bind.
pub(super) fn rotary_kiln_catalog() -> (Arc<VanillaBlockModelCatalog>, Arc<BTreeMap<String, u32>>) {
    let entries = vec![
            (
                "assets/zzzmod/blockstates/rotary_kiln.json".to_owned(),
                r#"{"variants":{"axis=z":{"model":"zzzmod:block/rotary_kiln"}}}"#.to_owned(),
            ),
            (
                "assets/zzzmod/models/block/rotary_kiln.json".to_owned(),
                r##"{"textures":{"part":"zzzmod:block/kiln_steel"},"elements":[{"from":[4,0,4],"to":[12,4,12],"faces":{"down":{"texture":"#part"},"up":{"texture":"#part"},"north":{"texture":"#part"},"south":{"texture":"#part"},"west":{"texture":"#part"},"east":{"texture":"#part"}}}]}"##.to_owned(),
            ),
        ];
    let catalog = Arc::new(VanillaBlockModelCatalog::new(vec![entries]));
    let sprites = Arc::new(BTreeMap::from([(
        "zzzmod:block/kiln_steel".to_owned(),
        3u32,
    )]));
    (catalog, sprites)
}

/// `true` when `mesh_kind` names a procedural [`KineticMeshFamily`] template
/// rather than a JAR-baked block model.
///
/// Test-only predicate: the production path never needs to re-derive the
/// range boundary, because `next_kinetic_jar_kind` mints every JAR kind
/// from [`KINETIC_FIRST_JAR_MESH_KIND`] upward in one place.
pub(super) fn kinetic_family_mesh_kind(mesh_kind: u32) -> bool {
    mesh_kind < KINETIC_FIRST_JAR_MESH_KIND
}

pub(super) fn write_test_jar(path: &std::path::Path, entries: &[(&str, &[u8])]) {
    use std::io::{Seek, Write};
    let mut file = std::fs::File::create(path).expect("create jar");
    let mut central = Vec::new();
    for (name, data) in entries {
        let offset = file.stream_position().expect("position") as u32;
        let name_bytes = name.as_bytes();
        let crc = megu_core::hash::crc32_ieee(data);
        let mut local = Vec::new();
        local.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        local.extend_from_slice(&20u16.to_le_bytes());
        local.extend_from_slice(&0u16.to_le_bytes());
        local.extend_from_slice(&0u16.to_le_bytes());
        local.extend_from_slice(&[0; 4]);
        local.extend_from_slice(&crc.to_le_bytes());
        local.extend_from_slice(&(data.len() as u32).to_le_bytes());
        local.extend_from_slice(&(data.len() as u32).to_le_bytes());
        local.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        local.extend_from_slice(&0u16.to_le_bytes());
        local.extend_from_slice(name_bytes);
        local.extend_from_slice(data);
        file.write_all(&local).expect("write entry");
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&[0; 4]);
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }
    let cd_offset = file.stream_position().expect("position") as u32;
    file.write_all(&central).expect("write directory");
    let count = entries.len() as u16;
    let mut end = Vec::new();
    end.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    end.extend_from_slice(&0u16.to_le_bytes());
    end.extend_from_slice(&0u16.to_le_bytes());
    end.extend_from_slice(&count.to_le_bytes());
    end.extend_from_slice(&count.to_le_bytes());
    end.extend_from_slice(&(central.len() as u32).to_le_bytes());
    end.extend_from_slice(&cd_offset.to_le_bytes());
    end.extend_from_slice(&0u16.to_le_bytes());
    file.write_all(&end).expect("write end record");
}

pub(super) fn ssn1_frame(
    sub_season_idx: u8,
    progress_q16: u16,
    foliage: [u8; 3],
    grass: [u8; 3],
    flags: u8,
) -> Vec<u8> {
    let mut frame = Vec::with_capacity(19);
    frame.extend_from_slice(SSN1_MAGIC);
    frame.push(SSN1_VERSION);
    frame.push(sub_season_idx);
    frame.extend_from_slice(&progress_q16.to_be_bytes());
    frame.extend_from_slice(&12u16.to_be_bytes()); // day_of_season
    frame.extend_from_slice(&49_151u16.to_be_bytes()); // daylight q16
    frame.extend_from_slice(&foliage);
    frame.extend_from_slice(&grass);
    frame.push(flags);
    frame
}

/// Anonymous-NBT `{"text":"..."}` — the same component shape the
/// `player_combat_kill` message field carries on the wire.
pub(super) fn death_message_nbt(text: &str) -> Vec<u8> {
    let mut v = vec![10u8]; // TAG_Compound
    v.push(8); // TAG_String
    v.extend_from_slice(&4u16.to_be_bytes());
    v.extend_from_slice(b"text");
    v.extend_from_slice(&(text.len() as u16).to_be_bytes());
    v.extend_from_slice(text.as_bytes());
    v.push(0);
    v
}

/// Fixture keeping the command receiver so serverbound dispatches
/// (`ResourcePackResponse`, `PlayerAbilities`, `ClientInformation`)
/// are observable.
pub(super) fn session_with_commands() -> (
    LiveSession,
    SyncSender<WorkerMessage>,
    Receiver<WorkerCommand>,
) {
    let (tx, incoming) = mpsc::sync_channel(8);
    let (outgoing, rx) = mpsc::sync_channel(8);
    (LiveSession::with_channels(incoming, outgoing), tx, rx)
}

/// One `level_particles` body with no particle options payload.
pub(super) fn level_particles(particle_id: i32, count: i32, pos: [f64; 3]) -> ClientPlayEvent {
    ClientPlayEvent::Play(PlayEvent::LevelParticles {
        particle_id,
        long_distance: false,
        x: pos[0],
        y: pos[1],
        z: pos[2],
        offset_x: 0.0,
        offset_y: 0.0,
        offset_z: 0.0,
        max_speed: 0.0,
        count,
        particle_data: Vec::new(),
    })
}

pub(super) fn item_id(name: &str) -> i32 {
    megu_proto::table::ProtocolTable::v767_builtin()
        .registry_id("minecraft:item", name)
        .unwrap_or_else(|| panic!("builtin item table must know {name}")) as i32
}

pub(super) fn stack(item_id: i32) -> ItemStackComponents {
    ItemStackComponents {
        count: 1,
        item_id,
        added: Vec::new(),
        removed: Vec::new(),
    }
}

#[cfg(megu_vanilla_data)]
pub(super) fn slot_wire(item_id: i32) -> Vec<u8> {
    let mut wire = Vec::new();
    write_varint(&mut wire, 1);
    write_varint(&mut wire, item_id);
    write_varint(&mut wire, 0);
    write_varint(&mut wire, 0);
    wire
}

pub(super) fn add_entity(live: &mut LiveSession, eid: i32, entity_type: i32, pos: [f64; 3]) {
    live.apply_event(ClientPlayEvent::Play(PlayEvent::AddEntity {
        eid,
        uuid: [eid as u8; 16],
        entity_type,
        x: pos[0],
        y: pos[1],
        z: pos[2],
        pitch: 0.0,
        yaw: 0.0,
        head_yaw: 0.0,
        data: 0,
        vx: 0.0,
        vy: 0.0,
        vz: 0.0,
    }))
    .unwrap();
}

/// A pinned generated artifact, or `None` on a checkout that carries no
/// game data: the caller prints the skip and returns, which is the same
/// contract `client-kernel`'s `open_or_skip` uses.
pub(super) fn pinned_asset(relative: &str) -> Option<Vec<u8>> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(relative);
    match std::fs::read(&path) {
        Ok(bytes) => Some(bytes),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("skipped: {} is absent ({err})", path.display());
            None
        }
        Err(err) => panic!("cannot read {}: {err}", path.display()),
    }
}

/// One entry of a vanilla datapack block tag: a member id, or a nested
/// `#tag` name.
pub(super) fn tag_entry_id(entry: &megu_core::json::JsonValue) -> String {
    entry
        .get_str("id")
        .or_else(|| entry.as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| panic!("unexpected tag entry {entry:?}"))
}

/// `datapacks/vanilla/data/minecraft/tags/block/<tag>.json` resolved to
/// bare block paths, following nested tags — the vanilla artifact the
/// production derivation is checked against.
pub(super) fn vanilla_block_tag(tag: &str) -> Option<std::collections::BTreeSet<String>> {
    const PACK: &str = "datapacks/vanilla/data/minecraft";
    fn collect(tag: &str, out: &mut std::collections::BTreeSet<String>) -> Option<()> {
        let relative = format!("{PACK}/tags/block/{tag}.json");
        let bytes = pinned_asset(&relative)?;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let document = megu_core::json::parse_json(&text).expect("tag json");
        let Some(megu_core::json::JsonValue::Array(entries)) = document.get("values") else {
            panic!("a tag file carries a `values` array");
        };
        for entry in entries {
            let id = tag_entry_id(entry);
            match id.strip_prefix('#') {
                Some(nested) => {
                    let nested = nested.rsplit(':').next().unwrap_or(nested);
                    if collect(nested, out).is_none() {
                        eprintln!("skipped: nested tag #{nested} is absent");
                        return None;
                    }
                }
                None => {
                    out.insert(id.rsplit(':').next().unwrap_or(&id).to_owned());
                }
            }
        }
        Some(())
    }
    let mut out = std::collections::BTreeSet::new();
    collect(tag, &mut out)?;
    Some(out)
}

/// A minimal fixture pack proving the held-item light path is
/// registry-driven: one vanilla emitter, one fluid, one modded emitter.
/// Nothing here is a per-item table — the levels are the rows' own.
pub(super) fn light_fixture_registry() -> megu_kernel::Registry {
    const FLUID_EMPTY: u8 = 1 << 7;
    const SOLID_RENDER: u8 = 1 << 4;
    const CAN_OCCLUDE: u8 = 1 << 3;
    const BLOCKS_MOTION: u8 = 1 << 2;
    const SOLID: u8 = SOLID_RENDER | CAN_OCCLUDE | BLOCKS_MOTION | FLUID_EMPTY;
    let blocks: &[u8] = br#"[
            {"name":"air","defaultState":0,"minStateId":0,"maxStateId":0},
            {"name":"stone","defaultState":1,"minStateId":1,"maxStateId":1},
            {"name":"torch","defaultState":2,"minStateId":2,"maxStateId":2},
            {"name":"lava","defaultState":3,"minStateId":3,"maxStateId":3},
            {"name":"water","defaultState":4,"minStateId":4,"maxStateId":4},
            {"name":"mymod:plasma_lamp","defaultState":5,"minStateId":5,"maxStateId":5}
        ]"#;
    // Six-byte fact rows: [flags, luminance<<4|opacity, sturdy, 0,0,0].
    let mut facts = Vec::new();
    let mut row = |flags: u8, lum_opacity: u8, sturdy: u8| {
        facts.extend_from_slice(&[flags, lum_opacity, sturdy, 0, 0, 0]);
    };
    row(FLUID_EMPTY, 0x00, 0x00); // 0 air
    row(SOLID, 0x0f, 0x3f); // 1 stone
    row(FLUID_EMPTY, 0xe0, 0x00); // 2 torch, 14
    row(FLUID_EMPTY, 0xf1, 0x00); // 3 lava, 15
    row(FLUID_EMPTY, 0x01, 0x00); // 4 water
    row(FLUID_EMPTY, 0xc0, 0x00); // 5 modded plasma lamp, 12
    megu_kernel::Registry::from_parts(blocks, None, &facts).expect("synthetic pack must parse")
}

/// A seven-state synthetic pack: air, stone, torch, unlit/lit
/// redstone lamp, redstone wire and a modded lantern — enough for
/// the placed-block scan to prove name-driven universal emission.
pub(super) fn luminous_test_registry() -> megu_kernel::Registry {
    const IS_AIR: u8 = 1;
    const BLOCKS_MOTION: u8 = 1 << 2;
    const CAN_OCCLUDE: u8 = 1 << 3;
    const SOLID_RENDER: u8 = 1 << 4;
    const FLUID_EMPTY: u8 = 1 << 7;
    const SOLID: u8 = SOLID_RENDER | CAN_OCCLUDE | BLOCKS_MOTION | FLUID_EMPTY;
    let blocks: &[u8] = br#"[
            {"name":"air","defaultState":0,"minStateId":0,"maxStateId":0},
            {"name":"stone","defaultState":1,"minStateId":1,"maxStateId":1},
            {"name":"torch","defaultState":2,"minStateId":2,"maxStateId":2},
            {"name":"redstone_lamp","defaultState":3,"minStateId":3,"maxStateId":4},
            {"name":"redstone_wire","defaultState":5,"minStateId":5,"maxStateId":5},
            {"name":"mymod:void_lantern","defaultState":6,"minStateId":6,"maxStateId":6}
        ]"#;
    // Six-byte fact rows: [flags, luminance<<4|opacity, sturdy, 0,0,0].
    let mut facts = Vec::new();
    let mut row = |flags: u8, lum_opacity: u8, sturdy: u8| {
        facts.extend_from_slice(&[flags, lum_opacity, sturdy, 0, 0, 0]);
    };
    row(IS_AIR | FLUID_EMPTY, 0x00, 0x00); // 0 air
    row(SOLID, 0x0f, 0x3f); // 1 stone
    row(FLUID_EMPTY, 0xe0, 0x00); // 2 torch, luminance 14
    row(SOLID, 0x0f, 0x3f); // 3 lamp unlit
    row(SOLID, 0xff, 0x3f); // 4 lamp lit, luminance 15
    row(FLUID_EMPTY, 0x00, 0x00); // 5 redstone wire
    row(FLUID_EMPTY, 0xf0, 0x00); // 6 modded lantern, luminance 15
    megu_kernel::Registry::from_parts(blocks, None, &facts).expect("synthetic pack must parse")
}

/// Empty 24-section air column at `(0, 0)` bound to `state_count`
/// so `get_block_state`/`apply_block_update` cover the scan box.
pub(super) fn seed_air_column(live: &mut LiveSession, state_count: usize) {
    use megu_client::world::{ChunkColumn, StoredSection};
    let sections = (0..live.world.dimension.section_count())
        .map(|_| StoredSection {
            palette: megu_kernel::PalettedSection::new_single_bounded(0, state_count)
                .expect("air state must fit the bound"),
            block_light: megu_client_mesh::CompactLight::Uniform(0),
            sky_light: megu_client_mesh::CompactLight::Uniform(15),
            biomes: [0; 64],
            has_non_air: false,
        })
        .collect();
    live.world.columns.insert(
        (0, 0),
        ChunkColumn {
            cx: 0,
            cz: 0,
            sections,
        },
    );
}

/// A torch-floored scan box: air column at `(0, 0)`, torch at
/// `[0, 64, 0]`, lit lamp at `[2, 64, 0]`.
pub(super) fn seed_placed_light_fixture(live: &mut LiveSession) {
    live.vanilla_plus_cfg.nature.enabled = true;
    let registry = luminous_test_registry();
    live.world.state_count = registry.state_count();
    live.world.registry = Some(registry);
    let state_count = live.world.state_count;
    seed_air_column(live, state_count);
    live.world.apply_block_update([0, 64, 0], 2).unwrap();
    live.world.apply_block_update([2, 64, 0], 4).unwrap();
}

/// An `ExternalSectionMesh` with no staged stream: the residency checks
/// only ask whether the coord has a live payload, and the live producers'
/// packed bytes are not what they read.
pub(super) fn external_mesh_stub() -> ExternalSectionMesh {
    ExternalSectionMesh {
        packed: Arc::from(Vec::new()),
        order: Arc::from(Vec::new()),
        buckets: None,
        digest: 0,
        content_epoch: 0,
        world_revision: 0,
        packed_quads: 0,
        order_digest: 0,
        order_len: 0,
        cpu_released: false,
    }
}

pub(crate) fn live_flat_session() -> LiveSession {
    let mut live = LiveSession::offline_with_null_audio();
    live.apply_play(
        PlayEvent::JoinGame {
            entity_id: 11,
            dimension: flat_dimension(),
            hardcore: false,
            game_mode: 0,
        },
        None,
    )
    .unwrap();
    live.apply_play(PlayEvent::ChunkData(Box::new(flat_chunk(0, 0))), None)
        .unwrap();
    assert!(live.world.columns.contains_key(&(0, 0)));
    live
}

impl LiveSession {
    pub(crate) fn with_channels(
        incoming: Receiver<WorkerMessage>,
        outgoing: SyncSender<WorkerCommand>,
    ) -> Self {
        Self::with_channels_and_sink(
            incoming,
            outgoing,
            AudioSinkKind::Null,
            SessionPaths::default(),
        )
    }
}
