// SPDX-License-Identifier: LGPL-3.0-or-later
//! Chunk/section bookkeeping, LOD columns, prefetch, world border and dimension resets.

use super::*;

pub(in crate::live_session) const PREFETCH_VIEW_DISTANCE: u32 = 8;

pub(in crate::live_session) const PREFETCH_MAX_CHUNKS: usize = 16;

/// Horizontal displacement in one movement update that is treated as a
/// teleport/jump rather than a velocity sample for the forward cone.
pub(in crate::live_session) const PREFETCH_TELEPORT_JUMP_BLOCKS: f64 = 32.0;

pub(in crate::live_session) const PREFETCH_MIN_VIEW_DISTANCE: u32 = 2;

pub(in crate::live_session) const PREFETCH_MIN_CHUNKS: usize = 4;

/// Smoothly scale the speculative cone with horizontal speed while never
/// exceeding the memory/DMA caps baked into `PREFETCH_VIEW_DISTANCE` and
/// `PREFETCH_MAX_CHUNKS`. `last_motion_delta` is blocks per client update;
/// at 60 Hz roughly 0.07 is walking, 0.1 sprinting, 0.5+ ice-boat/elytra,
/// and 1.0 is treated as full lookahead.
pub(in crate::live_session) fn velocity_scaled_prefetch_budget(vel_xz: [f64; 2]) -> (u32, usize) {
    let speed = vel_xz[0].hypot(vel_xz[1]);
    if !speed.is_finite() || speed <= 0.0 {
        return (PREFETCH_MIN_VIEW_DISTANCE, PREFETCH_MIN_CHUNKS);
    }
    let scale = (speed / 1.0).clamp(0.0, 1.0).sqrt();
    let view_span = PREFETCH_VIEW_DISTANCE - PREFETCH_MIN_VIEW_DISTANCE;
    let chunk_span = PREFETCH_MAX_CHUNKS - PREFETCH_MIN_CHUNKS;
    let view_distance = PREFETCH_MIN_VIEW_DISTANCE + (view_span as f64 * scale).round() as u32;
    let max_chunks = PREFETCH_MIN_CHUNKS + (chunk_span as f64 * scale).round() as usize;
    (
        view_distance.min(PREFETCH_VIEW_DISTANCE),
        max_chunks.min(PREFETCH_MAX_CHUNKS),
    )
}

pub(in crate::live_session) fn horizontal_teleport_jump(delta: [f64; 2]) -> bool {
    delta[0].is_finite()
        && delta[1].is_finite()
        && delta[0].hypot(delta[1]) > PREFETCH_TELEPORT_JUMP_BLOCKS
}

pub(in crate::live_session) fn transform_position_jump(
    prev: SubWorldTransform,
    curr: SubWorldTransform,
) -> bool {
    prev.position
        .iter()
        .zip(curr.position.iter())
        .map(|(a, b)| f64::from(b - a))
        .map(|d| d * d)
        .sum::<f64>()
        .sqrt()
        > PREFETCH_TELEPORT_JUMP_BLOCKS
}

/// Camera-distance subtraction (in blocks) applied per prefetcher
/// priority rank when the off-thread dirty-section drain orders
/// candidates: the best forward-cone bet (rank 0) reads `4 * 16 = 64`
/// blocks closer, the weakest a quarter-block further per rank, so the
/// speculative heading can reorder the queue but can never starve a
/// frustum hit behind it. Bounded — the boost cannot exceed
/// `PREFETCH_MAX_CHUNKS * PREFETCH_BOOST_BLOCKS_PER_RANK`.
pub(in crate::live_session) const PREFETCH_BOOST_BLOCKS_PER_RANK: f32 = 4.0;

/// Per-coord `external_sections` changes pending renderer delivery —
/// the delta queue that lets `window.rs` mirror the map without
/// cloning it every frame. Apply order is `cleared` first (a wholesale
/// reset, e.g. dimension change), then `removals`, then `shaped_released`,
/// then `upserts` re-read from the live map so the mirror always lands the
/// freshest payload regardless of how many times a coord churned between
/// drains.
#[derive(Default)]
pub struct ExternalSectionsDelta {
    /// The map was cleared since the last drain — wipe the mirror first.
    pub cleared: bool,
    /// Coords inserted or replaced since the last drain.
    pub upserts: BTreeSet<SectionCoord>,
    /// Coords removed since the last drain.
    pub removals: BTreeSet<SectionCoord>,
    /// Coords whose worker-shaped CPU sidecars were released after their GPU
    /// upload — the renderer drops only its `external_baked_sections` /
    /// `external_unpacked_sections` entries, keeping the resident
    /// `external_sections` entry whose `cpu_released` flag marks the VRAM copy
    /// authoritative.
    pub shaped_released: BTreeSet<SectionCoord>,
}

impl ExternalSectionsDelta {
    /// `true` when the drain carries no change — the renderer skips it.
    pub fn is_empty(&self) -> bool {
        !self.cleared
            && self.upserts.is_empty()
            && self.removals.is_empty()
            && self.shaped_released.is_empty()
    }
}

/// Bound on decoded `megu:lod_v1` columns retained for the LOD ingest seam:
/// the full square inside the server's shared Chebyshev request radius, so a
/// fully streamed horizon never gets silently truncated at a small cap.
pub const MAX_LOD_SERVER_COLUMNS: usize =
    (2 * megu_proto::lod_v1::LOD_V1_MAX_RANGE_CHUNKS as usize + 1).pow(2);

/// Block-edit-touched LOD columns one [`LiveSession::sync_lod_columns`] pass
/// re-summarizes; the rest stay queued in the session's dirty set so a burst
/// of edits (or a whole-column rewrite) spreads across frames instead of
/// stalling one.
pub const MAX_LOD_DIRTY_COLUMNS_PER_SYNC: usize = 256;

/// Chebyshev chunk distance from `anchor` to `coord`.
pub(crate) fn lod_chebyshev(coord: (i32, i32), anchor: (i32, i32)) -> i64 {
    (i64::from(coord.0) - i64::from(anchor.0))
        .abs()
        .max((i64::from(coord.1) - i64::from(anchor.1)).abs())
}

/// Insert one decoded `LOD1` frame, evicting the resident column farthest
/// from `anchor` when the ingest cap is full instead of dropping a closer
/// incoming column. Returns `false` only when the incoming column is no
/// closer than every retained column (outside the retained horizon).
pub(crate) fn insert_lod_server_column(
    columns: &mut HashMap<(i32, i32), megu_client::lod::LodFrame>,
    anchor: (i32, i32),
    cap: usize,
    key: (i32, i32),
    frame: megu_client::lod::LodFrame,
) -> bool {
    if columns.len() >= cap && !columns.contains_key(&key) {
        let incoming_dist = lod_chebyshev(key, anchor);
        let Some(farthest) = columns
            .keys()
            .copied()
            .max_by_key(|&coord| (lod_chebyshev(coord, anchor), coord))
        else {
            return false;
        };
        if lod_chebyshev(farthest, anchor) <= incoming_dist {
            return false;
        }
        columns.remove(&farthest);
    }
    columns.insert(key, frame);
    true
}

/// Fixed stack encoder for replay event bodies. Large collections are reduced
/// to bounded counts or prefixes before their data enters the 4 MiB ring.
pub(in crate::live_session) struct ReplayEventEncoder {
    pub(in crate::live_session) bytes: [u8; 512],
    pub(in crate::live_session) len: usize,
}

impl ReplayEventEncoder {
    pub(in crate::live_session) fn new() -> Self {
        Self {
            bytes: [0; 512],
            len: 0,
        }
    }
    pub(in crate::live_session) fn put(&mut self, value: &[u8]) {
        let take = value.len().min(self.bytes.len().saturating_sub(self.len));
        self.bytes[self.len..self.len + take].copy_from_slice(&value[..take]);
        self.len += take;
    }
    pub(in crate::live_session) fn i32(&mut self, value: i32) {
        self.put(&value.to_le_bytes());
    }
    pub(in crate::live_session) fn u32(&mut self, value: u32) {
        self.put(&value.to_le_bytes());
    }
    pub(in crate::live_session) fn i64(&mut self, value: i64) {
        self.put(&value.to_le_bytes());
    }
    pub(in crate::live_session) fn f32(&mut self, value: f32) {
        self.put(&value.to_le_bytes());
    }
    pub(in crate::live_session) fn f64(&mut self, value: f64) {
        self.put(&value.to_le_bytes());
    }
    pub(in crate::live_session) fn flag(&mut self, value: bool) {
        self.put(&[u8::from(value)]);
    }
    pub(in crate::live_session) fn bytes(&mut self, value: &[u8]) {
        let len = value
            .len()
            .min(u16::MAX as usize)
            .min(self.bytes.len().saturating_sub(self.len + 2));
        self.put(&(len as u16).to_le_bytes());
        self.put(&value[..len]);
    }
    pub(in crate::live_session) fn text(&mut self, value: &str) {
        self.bytes(value.as_bytes());
    }
    pub(in crate::live_session) fn finish(self, tag: u16) -> (i32, [u8; 512], usize) {
        (0x4d52_0000 | i32::from(tag), self.bytes, self.len)
    }
}

/// Stable compact event tags (0x4d52_0000 | tag) and little-endian bodies.
/// This records decoded gameplay events without changing the packet decoder
/// or retaining its potentially large temporary packet allocations.
pub(in crate::live_session) fn compact_replay_event(
    event: &PlayEvent,
) -> Option<(i32, [u8; 512], usize)> {
    use PlayEvent as E;
    let mut out = ReplayEventEncoder::new();
    let tag = match event {
        E::JoinGame {
            entity_id,
            dimension,
            hardcore,
            game_mode,
        } => {
            out.i32(*entity_id);
            out.text(&dimension.name);
            out.i32(dimension.min_y);
            out.i32(dimension.height);
            out.flag(dimension.has_skylight);
            out.flag(*hardcore);
            out.put(&[*game_mode]);
            1
        }
        E::Respawn {
            dimension,
            game_mode,
        } => {
            out.text(&dimension.name);
            out.i32(dimension.min_y);
            out.i32(dimension.height);
            out.flag(dimension.has_skylight);
            out.put(&[*game_mode]);
            2
        }
        E::KeepAlive(id) => {
            out.i64(*id);
            3
        }
        E::Teleport(t) => {
            out.f64(t.x);
            out.f64(t.y);
            out.f64(t.z);
            out.f32(t.yaw);
            out.f32(t.pitch);
            out.i32(t.flags);
            out.i32(t.teleport_id);
            4
        }
        E::ChunkBatchStart => 5,
        E::ChunkData(chunk) => {
            out.i32(chunk.cx);
            out.i32(chunk.cz);
            out.u32(chunk.sections.len().min(u32::MAX as usize) as u32);
            let mut digest = 0xcbf2_9ce4_8422_2325u64;
            for section in &chunk.sections {
                out.i32(i32::from(section.non_air));
                for state in section.states.iter() {
                    digest ^= u64::from(*state);
                    digest = digest.wrapping_mul(0x100_0000_01b3);
                }
            }
            out.put(&digest.to_le_bytes());
            6
        }
        E::ChunkBatchFinished(count) => {
            out.i32(*count);
            7
        }
        E::UpdateLight { cx, cz, light } => {
            out.i32(*cx);
            out.i32(*cz);
            out.u32(light.sky_arrays.len() as u32);
            out.u32(light.block_arrays.len() as u32);
            8
        }
        E::BlockUpdate { pos, state_id } => {
            for v in pos {
                out.i32(*v);
            }
            out.u32(*state_id);
            9
        }
        E::SectionBlocksUpdate(entries) => {
            let n = entries.len().min(24);
            out.put(&[n as u8]);
            for (pos, state) in entries.iter().take(n) {
                for v in pos {
                    out.i32(*v);
                }
                out.u32(*state);
            }
            10
        }
        E::UnloadChunk { cx, cz } => {
            out.i32(*cx);
            out.i32(*cz);
            11
        }
        E::SetCenterChunk { cx, cz } => {
            out.i32(*cx);
            out.i32(*cz);
            12
        }
        E::SetHealth {
            health,
            food,
            saturation,
        } => {
            out.f32(*health);
            out.i32(*food);
            out.f32(*saturation);
            13
        }
        E::SystemChat { text, overlay } => {
            out.text(text);
            out.flag(*overlay);
            14
        }
        E::AddEntity {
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
        } => {
            out.i32(*eid);
            out.put(uuid);
            out.i32(*entity_type);
            out.f64(*x);
            out.f64(*y);
            out.f64(*z);
            out.f32(*pitch);
            out.f32(*yaw);
            out.f32(*head_yaw);
            out.i32(*data);
            out.f64(*vx);
            out.f64(*vy);
            out.f64(*vz);
            15
        }
        E::RemoveEntities { eids } => {
            let n = eids.len().min(80);
            out.put(&[n as u8]);
            for eid in eids.iter().take(n) {
                out.i32(*eid);
            }
            16
        }
        E::MoveEntityPos {
            eid,
            dx,
            dy,
            dz,
            on_ground,
        } => {
            out.i32(*eid);
            out.f64(*dx);
            out.f64(*dy);
            out.f64(*dz);
            out.flag(*on_ground);
            17
        }
        E::MoveEntityPosRot {
            eid,
            dx,
            dy,
            dz,
            yaw,
            pitch,
            on_ground,
        } => {
            out.i32(*eid);
            out.f64(*dx);
            out.f64(*dy);
            out.f64(*dz);
            out.f32(*yaw);
            out.f32(*pitch);
            out.flag(*on_ground);
            18
        }
        E::MoveEntityRot {
            eid,
            yaw,
            pitch,
            on_ground,
        } => {
            out.i32(*eid);
            out.f32(*yaw);
            out.f32(*pitch);
            out.flag(*on_ground);
            19
        }
        E::TeleportEntity {
            eid,
            x,
            y,
            z,
            yaw,
            pitch,
            on_ground,
        } => {
            out.i32(*eid);
            out.f64(*x);
            out.f64(*y);
            out.f64(*z);
            out.f32(*yaw);
            out.f32(*pitch);
            out.flag(*on_ground);
            20
        }
        E::RotateHead { eid, head_yaw } => {
            out.i32(*eid);
            out.f32(*head_yaw);
            21
        }
        E::SetEntityMotion { eid, vx, vy, vz } => {
            out.i32(*eid);
            out.f64(*vx);
            out.f64(*vy);
            out.f64(*vz);
            22
        }
        E::EntityEvent { eid, status } => {
            out.i32(*eid);
            out.put(&[*status as u8]);
            23
        }
        E::HurtAnimation { eid, yaw } => {
            out.i32(*eid);
            out.f32(*yaw);
            24
        }
        E::SetEntityData { eid, raw_entries } => {
            out.i32(*eid);
            out.bytes(raw_entries);
            25
        }
        E::SetTime {
            world_age,
            time_of_day,
        } => {
            out.i64(*world_age);
            out.i64(*time_of_day);
            26
        }
        E::GameEvent { event, value } => {
            out.put(&[*event]);
            out.f32(*value);
            27
        }
        E::LevelEvent {
            event,
            pos,
            data,
            disable_relative_volume,
        } => {
            out.i32(*event);
            for v in pos {
                out.i32(*v);
            }
            out.i32(*data);
            out.flag(*disable_relative_volume);
            28
        }
        E::BlockDestruction {
            breaker_eid,
            pos,
            stage,
        } => {
            out.i32(*breaker_eid);
            for v in pos {
                out.i32(*v);
            }
            out.put(&[*stage as u8]);
            29
        }
        E::Explosion {
            x,
            y,
            z,
            power,
            records,
            knockback,
            block_interaction,
            small_particle_id,
            large_particle_id,
            ..
        } => {
            out.f64(*x);
            out.f64(*y);
            out.f64(*z);
            out.f32(*power);
            out.u32(records.len().min(u32::MAX as usize) as u32);
            for v in knockback {
                out.f32(*v);
            }
            out.i32(*block_interaction);
            out.i32(*small_particle_id);
            out.i32(*large_particle_id);
            30
        }
        E::BlockEntityData {
            pos,
            kind,
            nbt_bytes,
        } => {
            for v in pos {
                out.i32(*v);
            }
            out.i32(*kind);
            out.bytes(nbt_bytes);
            31
        }
        E::ContainerSetContent {
            window_id,
            state_id,
            slot_count,
            raw_payload,
        } => {
            out.put(&[*window_id]);
            out.i32(*state_id);
            out.i32(*slot_count);
            out.bytes(raw_payload);
            32
        }
        E::ContainerSetSlot {
            window_id,
            state_id,
            slot,
            raw_item,
        } => {
            out.put(&[*window_id]);
            out.i32(*state_id);
            out.put(&slot.to_le_bytes());
            out.bytes(raw_item);
            33
        }
        E::SetExperience { bar, level, total } => {
            out.f32(*bar);
            out.i32(*level);
            out.i32(*total);
            34
        }
        E::UpdateMobEffect {
            eid,
            effect_id,
            amplifier,
            duration,
            flags,
        } => {
            out.i32(*eid);
            out.i32(*effect_id);
            out.i32(*amplifier);
            out.i32(*duration);
            out.put(&[*flags]);
            35
        }
        E::RemoveMobEffect { eid, effect_id } => {
            out.i32(*eid);
            out.i32(*effect_id);
            36
        }
        E::SetActionBarText { nbt_bytes } => {
            out.bytes(nbt_bytes);
            37
        }
        E::SetTitleText { nbt_bytes } => {
            out.bytes(nbt_bytes);
            38
        }
        E::SetSubtitleText { nbt_bytes } => {
            out.bytes(nbt_bytes);
            39
        }
        E::BossEvent {
            uuid,
            action,
            raw_payload,
        } => {
            out.put(uuid);
            out.i32(*action);
            out.bytes(raw_payload);
            40
        }
        E::SetPassengers {
            vehicle,
            passengers,
        } => {
            out.i32(*vehicle);
            let n = passengers.len().min(80);
            out.put(&[n as u8]);
            for id in passengers.iter().take(n) {
                out.i32(*id);
            }
            41
        }
        E::TakeItemEntity {
            item_entity,
            player,
            amount,
        } => {
            out.i32(*item_entity);
            out.i32(*player);
            out.i32(*amount);
            42
        }
        E::SetCamera { eid } => {
            out.i32(*eid);
            43
        }
        E::PlayerChat {
            sender,
            index,
            text,
            nbt_bytes,
            ..
        } => {
            out.put(sender);
            out.i32(*index);
            out.text(text);
            out.bytes(nbt_bytes);
            44
        }
        E::DisguisedChat { text, nbt_bytes } => {
            out.text(text);
            out.bytes(nbt_bytes);
            45
        }
        E::Ping(id) => {
            out.i32(*id);
            46
        }
        E::BlockChangedAck(id) => {
            out.i32(*id);
            47
        }
        E::PlayerAbilities {
            flags,
            flying_speed,
            walking_speed,
        } => {
            out.put(&[*flags]);
            out.f32(*flying_speed);
            out.f32(*walking_speed);
            48
        }
        E::PlayerCombatKill {
            player_id,
            message_nbt,
        } => {
            out.i32(*player_id);
            out.bytes(message_nbt);
            49
        }
        E::Disconnect(reason) => {
            out.text(reason);
            50
        }
        E::Other(packet_id) => {
            out.i32(*packet_id);
            51
        }
        _ => return None,
    };
    Some(out.finish(tag))
}

/// Priority order for off-thread `SectionMesh` submissions — mirrors
/// `MeshCache::rebuild_dirty_ordered`'s queue key: in-frustum sections
/// first, then nearest section-box distance (bit pattern, `Ord`-safe).
pub(in crate::live_session) fn offthread_queue_key(
    coord: SectionCoord,
    camera: [f32; 3],
    planes: &[[f32; 4]],
) -> (bool, u64) {
    const EDGE: f32 = 16.0;
    let min = [
        coord.0 as f32 * EDGE,
        coord.1 as f32 * EDGE,
        coord.2 as f32 * EDGE,
    ];
    let mut dist2 = 0.0f32;
    for (axis, &p) in camera.iter().enumerate() {
        let lo = min[axis];
        let hi = lo + EDGE;
        let gap = if p < lo {
            lo - p
        } else if p > hi {
            p - hi
        } else {
            0.0
        };
        dist2 += gap * gap;
    }
    (
        !box_in_frustum(min, planes),
        dist2.max(0.0).to_bits() as u64,
    )
}

/// Vanilla `WorldBorder.BorderStatus`, as the 3-D wall lane tints it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorldBorderStatus {
    /// Diameter holds: blue.
    Stationary,
    /// Diameter is shrinking toward its target: red.
    Shrinking,
    /// Diameter is growing toward its target: green.
    Growing,
}

impl WorldBorderStatus {
    /// `LevelRenderer.renderWorldBorder`'s wall tint for this status.
    pub fn tint(self) -> [f32; 3] {
        match self {
            Self::Growing => crate::renderer::WORLD_BORDER_GROWING_RGB,
            Self::Shrinking => crate::renderer::WORLD_BORDER_SHRINKING_RGB,
            Self::Stationary => crate::renderer::WORLD_BORDER_STATIONARY_RGB,
        }
    }
}

impl LiveSession {
    /// Sample cached chunk light at a world-space position. Y is clamped to
    /// the active dimension's section range before indexing; unavailable
    /// positions use the sky-lit fallback.
    pub fn sample_block_and_sky_light(&self, wx: f32, wy: f32, wz: f32) -> (u8, u8) {
        fn floor_i32(value: f32) -> Option<i32> {
            if !value.is_finite() {
                return None;
            }
            let value = f64::from(value).floor();
            (value >= f64::from(i32::MIN) && value <= f64::from(i32::MAX)).then_some(value as i32)
        }

        let (Some(x), Some(y), Some(z)) = (floor_i32(wx), floor_i32(wy), floor_i32(wz)) else {
            return (0, 15);
        };
        let min_section_y = self.world.dimension.min_section_y();
        let Ok(section_count) = i32::try_from(self.world.dimension.section_count()) else {
            return (0, 15);
        };
        if section_count <= 0 {
            return (0, 15);
        }
        let min_y = min_section_y.saturating_mul(16);
        let max_y = min_y
            .saturating_add(section_count.saturating_mul(16))
            .saturating_sub(1);
        let y = y.clamp(min_y, max_y);
        let Some(column) = self
            .world
            .columns
            .get(&(x.div_euclid(16), z.div_euclid(16)))
        else {
            return (0, 15);
        };
        let section_index = y.div_euclid(16).saturating_sub(min_section_y) as usize;
        let Some(section) = column.sections.get(section_index) else {
            return (0, 15);
        };
        let index = megu_client_mesh::section_index(
            x.rem_euclid(16) as usize,
            y.rem_euclid(16) as usize,
            z.rem_euclid(16) as usize,
        );
        (
            section.block_light.nibble(index),
            section.sky_light.nibble(index),
        )
    }

    /// Evaluate opt-in block enhancements with the session's active pack
    /// configuration and modded-nature registry.
    pub fn evaluate_block_visuals(&self, input: &BlockVisualInput) -> BlockVisualEnhancementResult {
        megu_client_mesh::mesher::evaluate_block_visual_pipeline(
            input,
            &self.vanilla_plus_cfg,
            &self.nature_mod_registry,
        )
    }

    /// Drain the sections whose meshes finished VRAM upload and release
    /// their CPU copies — keeps `WorldState::packed_mesh_count()` at the
    /// working-set bound (V2) instead of growing with residency. The same
    /// drain drops session-side `ExternalSectionMesh` payloads and
    /// records released world coords so a renderer recreation can
    /// requeue them for re-meshing.
    pub fn release_uploaded_cpu_copies(&mut self, renderer: &mut GpuRenderer) {
        let mut released_shaped = false;
        for coord in renderer.take_uploaded_section_coords() {
            self.world.release_uploaded_section_cpu_copies(coord);
            if self.world.released_mesh_meta(coord).is_some() {
                self.cpu_released_world_coords.insert(coord);
            } else {
                self.cpu_released_world_coords.remove(&coord);
            }
            if let Some(external) = self.external_sections.get_mut(&coord) {
                external.release_cpu_payload();
            }
            if self.baked_sections.remove(&coord).is_some()
                | self.unpacked_sections.remove(&coord).is_some()
            {
                self.shaped_terrain_revision = self.shaped_terrain_revision.wrapping_add(1);
                self.mark_shaped_cpu_released(coord);
                released_shaped = true;
            }
        }
        if released_shaped {
            if self.baked_sections.len() * 4 < self.baked_sections.capacity()
                && self.baked_sections.capacity() > 64
            {
                self.baked_sections.shrink_to_fit();
            }
            if self.unpacked_sections.len() * 4 < self.unpacked_sections.capacity()
                && self.unpacked_sections.capacity() > 64
            {
                self.unpacked_sections.shrink_to_fit();
            }
        }
    }

    /// A fresh `GpuRenderer` (device loss / surface re-create) holds none
    /// of the VRAM copies: every section whose CPU payload was released
    /// post-upload must be re-meshed from chunk data. Re-dirty the
    /// world-side released coords through `MeshCache` (which makes
    /// `mesh()` report `None` again, so the mesh lanes treat the section
    /// as unmeshed) and drop released `ExternalSectionMesh` payloads so
    /// the lane rebuilds them instead of mirroring empty buffers.
    /// Returns the number of sections requeued.
    pub fn requeue_cpu_released_sections(&mut self) -> usize {
        let mut requeued = 0usize;
        for coord in std::mem::take(&mut self.cpu_released_world_coords) {
            if self.world.mesh_cache.mark_dirty(coord) {
                self.mark_offthread_coord(coord);
                requeued += 1;
            }
        }
        let released_external: Vec<SectionCoord> = self
            .external_sections
            .iter()
            .filter(|(_, external)| external.cpu_released)
            .map(|(coord, _)| *coord)
            .collect();
        for coord in released_external {
            self.external_sections.remove(&coord);
            if self.baked_sections.remove(&coord).is_some()
                | self.unpacked_sections.remove(&coord).is_some()
            {
                self.shaped_terrain_revision = self.shaped_terrain_revision.wrapping_add(1);
            }
            self.mark_external_removed(coord);
            if self.world.mesh_cache.mark_dirty(coord) {
                self.mark_offthread_coord(coord);
                requeued += 1;
            }
        }
        if requeued > 0 {
            self.terrain_dirty = true;
        }
        requeued
    }

    /// Rebuild currently loaded section meshes after the vertex-AO policy
    /// changes. The renderer consumes the same setting while staging the
    /// replacement buffers, so old GPU vertices cannot retain stale AO.
    pub fn rebuild_loaded_sections_for_lighting(
        &mut self,
        camera_position: [f32; 3],
        view_distance_chunks: u8,
    ) -> usize {
        let center_x = (camera_position[0] / 16.0).floor() as i32;
        let center_z = (camera_position[2] / 16.0).floor() as i32;
        let radius = i32::from(view_distance_chunks.clamp(6, 32));
        let min_y = self.world.dimension.min_section_y();
        let end_y = min_y + self.world.dimension.section_count() as i32;
        let mut dirtied = 0;
        for cx in center_x - radius..=center_x + radius {
            for cz in center_z - radius..=center_z + radius {
                for sy in min_y..end_y {
                    let coord = SectionCoord(cx, sy, cz);
                    if self.world.mesh_cache.section(coord).is_some()
                        && self.world.mesh_cache.mark_dirty(coord)
                    {
                        self.mark_offthread_coord(coord);
                        dirtied += 1;
                    }
                }
            }
        }
        if dirtied > 0 {
            self.terrain_dirty = true;
        }
        dirtied
    }

    /// `ClientLevelData.is_flat` from the latest login/respawn spawn
    /// info — `true` on flat worlds. The window forwards this to
    /// `GpuRenderer::set_world_is_flat` each frame.
    pub fn world_is_flat(&self) -> bool {
        self.world_is_flat
    }

    /// Note that the set of columns backed by full-detail geometry moved.
    /// Every [`Self::lod_full_detail_epoch`] reader compares the counter
    /// against its own copy, so a producer never has to reason about which
    /// column it just published.
    pub(in crate::live_session) fn bump_lod_full_detail_epoch(&mut self) {
        self.lod_full_detail_epoch = self.lod_full_detail_epoch.wrapping_add(1);
    }

    /// Record an `external_sections` insert/replace for the renderer
    /// delta stream and bump the revision the sync gates on.
    pub(in crate::live_session) fn mark_external_upsert(&mut self, coord: SectionCoord) {
        self.external_sections_rev = self.external_sections_rev.wrapping_add(1);
        self.external_section_delta.removals.remove(&coord);
        self.external_section_delta.shaped_released.remove(&coord);
        self.external_section_delta.upserts.insert(coord);
        // A lane-built section is full-detail geometry the world cache never
        // sees, so an LOD summary over its column must be retired.
        self.bump_lod_full_detail_epoch();
    }

    /// Record an `external_sections` removal — latest write wins, so a
    /// previously-queued upsert for the same coord is superseded.
    pub(in crate::live_session) fn mark_external_removed(&mut self, coord: SectionCoord) {
        self.external_sections_rev = self.external_sections_rev.wrapping_add(1);
        self.external_section_delta.upserts.remove(&coord);
        self.external_section_delta.shaped_released.remove(&coord);
        self.external_section_delta.removals.insert(coord);
        self.bump_lod_full_detail_epoch();
    }

    /// Record that a section's worker-shaped CPU sidecars were released after
    /// their GPU upload. Bumps the revision the renderer sync gates on and
    /// queues a shaped-only delta: the renderer drops its `Arc` clones of the
    /// baked/unpacked sidecars while keeping the resident `external_sections`
    /// entry (whose `cpu_released` flag says the VRAM geometry is authoritative).
    pub(in crate::live_session) fn mark_shaped_cpu_released(&mut self, coord: SectionCoord) {
        self.external_sections_rev = self.external_sections_rev.wrapping_add(1);
        self.external_section_delta.shaped_released.insert(coord);
    }

    /// Record a wholesale `external_sections` clear — supersedes every
    /// queued per-coord change before it.
    pub(in crate::live_session) fn mark_external_cleared(&mut self) {
        self.external_sections_rev = self.external_sections_rev.wrapping_add(1);
        self.external_section_delta.upserts.clear();
        self.external_section_delta.removals.clear();
        self.external_section_delta.shaped_released.clear();
        self.external_section_delta.cleared = true;
        self.bump_lod_full_detail_epoch();
    }

    /// Insert or replace an external section payload, recording the
    /// renderer-bound delta in the same step — the single write path
    /// every producer (worker drain, priority-0 lane, tests) takes.
    pub fn insert_external_section(
        &mut self,
        coord: SectionCoord,
        mesh: ExternalSectionMesh,
    ) -> Option<ExternalSectionMesh> {
        self.mark_external_upsert(coord);
        self.external_sections.insert(coord, mesh)
    }

    /// Remove an external section payload, recording the renderer-bound
    /// removal only when an entry actually existed.
    pub fn remove_external_section(&mut self, coord: SectionCoord) -> Option<ExternalSectionMesh> {
        let removed = self.external_sections.remove(&coord);
        if self.baked_sections.remove(&coord).is_some()
            | self.unpacked_sections.remove(&coord).is_some()
        {
            self.shaped_terrain_revision = self.shaped_terrain_revision.wrapping_add(1);
        }
        if removed.is_some() {
            self.mark_external_removed(coord);
        }
        removed
    }

    /// Detach the background section-mesh worker pool so teardown can join it
    /// off the UI thread.
    pub fn take_section_mesh_workers(&mut self) -> Option<MeshJobPool> {
        self.section_mesh_workers.take()
    }

    /// Clear every external section payload and mark the delta stream
    /// cleared — dimension resets route here so the renderer mirror
    /// wipes in the same order the map did.
    pub fn clear_external_sections(&mut self) {
        self.external_sections.clear();
        if !self.baked_sections.is_empty() || !self.unpacked_sections.is_empty() {
            self.baked_sections.clear();
            self.unpacked_sections.clear();
            self.shaped_terrain_revision = self.shaped_terrain_revision.wrapping_add(1);
        }
        self.mark_external_cleared();
    }

    /// Drain the accumulated renderer-bound delta — `None` when nothing
    /// changed since the last drain (the steady-frame case the renderer
    /// short-circuits on: no clone, no walk, no alloc).
    pub fn take_external_sections_delta(&mut self) -> Option<ExternalSectionsDelta> {
        if self.external_section_delta.is_empty() {
            return None;
        }
        Some(std::mem::take(&mut self.external_section_delta))
    }

    /// Drop the pending delta stream — the caller mirrored the full map
    /// instead (fresh renderer attach), so replaying stale per-coord
    /// changes afterwards would be a no-op anyway.
    pub fn discard_external_sections_delta(&mut self) {
        self.external_section_delta = ExternalSectionsDelta::default();
    }

    /// Prune [`Self::external_sections`]: an entry stays authoritative
    /// only while its section is still loaded, no newer dirty mark
    /// landed since the payload was produced (`content_epoch`), and the
    /// world has not derived its own artifacts since (`world_revision`).
    /// Dropped entries hand residency back to the world payload — the
    /// byte-identical priority-0 payloads dedup through
    /// `PendingSectionUpload::matches` without a re-upload.
    pub(in crate::live_session) fn prune_external_sections(&mut self) {
        let world = &self.world;
        let lane = &self.section_mesh_lane;
        let mut pruned = Vec::new();
        self.external_sections.retain(|coord, external| {
            let keep = world.mesh_cache.section(*coord).is_some()
                && lane.epoch_of(*coord) == external.content_epoch
                && world.section_mesh_revision(*coord).unwrap_or(0) == external.world_revision;
            if !keep {
                pruned.push(*coord);
            }
            keep
        });
        for coord in pruned {
            // `retain` already dropped the entry — record the removal.
            if self.baked_sections.remove(&coord).is_some()
                | self.unpacked_sections.remove(&coord).is_some()
            {
                self.shaped_terrain_revision = self.shaped_terrain_revision.wrapping_add(1);
            }
            self.mark_external_removed(coord);
        }
    }

    /// Drain `MeshJob::SectionMesh` completions without blocking: each
    /// accepted result (still the in-flight submission, content epoch
    /// current, world payload not yet published) becomes an
    /// [`ExternalSectionMesh`] the next renderer reconcile uploads.
    /// Anything else — re-dirtied sections, superseded submissions,
    /// raced inline rebuilds, unloads — is dropped as stale.
    pub(in crate::live_session) fn drain_offthread_sections(&mut self, camera_position: [f32; 3]) {
        self.prune_external_sections();
        let mut results = Vec::new();
        if let Some(workers) = &self.section_mesh_workers {
            workers.drain(|result| results.push(result));
        }
        for result in results {
            let MeshResult::SectionMesh { built, baked } = result else {
                continue;
            };
            if !self.section_mesh_lane.accept(&built) {
                self.offthread_mesh_stale += 1;
                continue;
            }
            // Installed or not, this snapshot is consumed: only a later
            // dirty mark makes the coord a submission candidate again.
            self.offthread_candidates.remove(&built.coord);
            // An inline rebuild or an unload raced the worker — the
            // authoritative paths already covered the coord.
            if self.world.packed_mesh(built.coord).is_some()
                || self.world.mesh_cache.section(built.coord).is_none()
            {
                continue;
            }
            self.offthread_mesh_completed += 1;
            let (baked_faces, unpacked) = match baked.filter(|sidecar| {
                sidecar.coord == built.coord && sidecar.revision == built.revision
            }) {
                Some(sidecar) => (Some(sidecar.faces), Some(sidecar.unpacked)),
                None => (None, None),
            };
            self.install_built_external(built, camera_position, baked_faces, unpacked);
        }
    }

    /// Refresh the lazy-cave-meshing wanted set (Megu Settings → Video →
    /// Lazy Cave Meshing). Recomputes when the toggle flips, the camera
    /// crosses a section boundary, a visibility-graph edit lands, or a
    /// mesh install may have extended the renderer's reachable set via
    /// newly measured protrusion metadata (rate-limited to 4 Hz so a
    /// streaming burst does not flood the BFS). While the toggle is off
    /// the cache's wanted filter stays `None` — the mesh-everything
    /// default — so behaviour is byte-identical to before.
    pub(in crate::live_session) fn update_mesh_wanted(&mut self, camera_position: [f32; 3]) {
        if !self.lazy_cave_meshing {
            if self.mesh_wanted.is_some() {
                self.mesh_wanted = None;
                self.mesh_wanted_camera = None;
                self.world.mesh_cache.set_wanted_sections(None);
            }
            self.mesh_wanted_rebuild_pending = false;
            self.lazy_deferred_sections = 0;
            return;
        }
        let camera_section = SectionCoord(
            (camera_position[0] / 16.0).floor() as i32,
            (camera_position[1] / 16.0).floor() as i32,
            (camera_position[2] / 16.0).floor() as i32,
        );
        let graph_rev = self.world.visibility_revision();
        let structural = self.mesh_wanted.is_none()
            || self.mesh_wanted_camera != Some(camera_section)
            || self.mesh_wanted_graph_rev != graph_rev;
        let pending_ok = self.mesh_wanted_rebuild_pending
            && self.mesh_wanted_at.elapsed() >= Duration::from_millis(250);
        if !structural && !pending_ok {
            return;
        }
        let wanted = self.world.mesh_wanted_sections(camera_position);
        self.world.mesh_cache.set_wanted_sections(wanted.clone());
        self.mesh_wanted = wanted;
        self.mesh_wanted_camera = Some(camera_section);
        self.mesh_wanted_graph_rev = graph_rev;
        self.mesh_wanted_at = Instant::now();
        self.mesh_wanted_rebuild_pending = false;
    }

    /// Snapshot still-dirty candidate sections beyond this poll's inline
    /// reach and submit bounded `MeshJob::SectionMesh` work. Ordering
    /// mirrors `MeshCache::rebuild_dirty_ordered` (in-frustum first, then
    /// nearest) so the most valuable tail lands earliest; `try_send`
    /// backpressure leaves saturated leftovers to the inline lane.
    pub(in crate::live_session) fn submit_offthread_sections(
        &mut self,
        camera_position: [f32; 3],
        frustum_planes: &[[f32; 4]],
    ) {
        if self.offthread_candidates.is_empty() {
            return;
        }
        // Drop coords already meshed inline (priority-0 or the budgeted
        // drain) or unloaded; what remains mirrors the cache's dirty set.
        let world = &self.world;
        self.offthread_candidates.retain(|coord| {
            world.mesh_cache.section(*coord).is_some() && world.mesh_cache.mesh(*coord).is_none()
        });
        if self.offthread_candidates.is_empty() {
            return;
        }
        let threads = self.compute_strategy.workers.background_threads;
        let mut order = std::mem::take(&mut self.offthread_order);
        order.clear();
        order.extend(self.offthread_candidates.iter().copied());
        // Speculative prefetcher consumption: pending forward-cone bets
        // subtract a bounded, rank-scaled distance from the queue key so
        // sections along the predicted heading drain earlier. Stale
        // (`CanceledStale`) generations and out-of-cone sections get
        // nothing — the sort stays `(in-frustum, distance)` otherwise.
        // Immediate 3-chunk neighborhood (`48` blocks -> `dist2 <= 2304.0`)
        // ALWAYS meshes before distant frustum sections, ordered by pure
        // distance so chunks around the player never wait behind far trees.
        const NEAR_PRIORITY_DIST2: f32 = 48.0 * 48.0;
        let prefetch_boosts = self.prefetch_boost_map();
        order.sort_by_key(|&coord| {
            let (outside, dist2_bits) = offthread_queue_key(coord, camera_position, frustum_planes);
            let dist2 = f32::from_bits(dist2_bits as u32);
            if dist2 <= NEAR_PRIORITY_DIST2 {
                return (0u8, false, dist2.to_bits() as u64);
            }
            let boost = prefetch_boosts
                .get(&(coord.0, coord.2))
                .copied()
                .unwrap_or(0.0);
            let boosted = (dist2.sqrt() - boost).max(0.0);
            let tier = self.chunk_update_priority_tier(dist2);
            (tier.max(1), outside, (boosted * boosted).to_bits() as u64)
        });
        // The D-UCB bandit's selected drain profile bounds this poll's
        // submissions: conservative through burst, all bounded by
        // `ducb_submit_cap` and `prioritize_chunk_updates` so a saturated
        // queue still leaves the tail to the inline lane next poll.
        let submit_cap = self.chunk_update_submit_cap(ducb_submit_cap(self.ducb_arm_selected));
        let mut submitted = 0usize;
        for &coord in &order {
            if submitted >= submit_cap {
                break;
            }
            // Lazy cave meshing: unreachable coords stay in the candidate
            // set (they may become wanted later without a re-dirty) but
            // must not burn worker time on meshes the draw list cannot
            // reach this frame.
            if !self.world.mesh_cache.wanted_admits(coord) {
                continue;
            }
            if !self.section_mesh_lane.can_submit(coord) {
                continue;
            }
            let revision = self.section_mesh_lane.pending_revision(coord);
            let Some(input) = self
                .world
                .mesh_cache
                .snapshot_section_input(coord, revision)
            else {
                continue;
            };
            if self.section_mesh_workers.is_none() {
                let mut pool = MeshJobPool::new(threads);
                if let (Some(catalog), Some(sprite_lookup)) = (
                    self.block_model_catalog.clone(),
                    self.block_model_sprite_lookup.clone(),
                ) {
                    pool.set_block_model_catalog_with_sprite_lookup(
                        Some(catalog),
                        Arc::from(self.world.blocks.state_names().to_vec()),
                        Some(sprite_lookup_closure(sprite_lookup)),
                    );
                }
                self.section_mesh_workers = Some(pool);
            }
            let workers = self
                .section_mesh_workers
                .as_mut()
                .expect("worker pool initialized above");
            if workers.try_submit(MeshJob::SectionMesh { input }) {
                let recorded = self.section_mesh_lane.note_submitted(coord);
                debug_assert_eq!(recorded, revision);
                // The snapshot now owns this content epoch: lift the coord
                // out of the inline rebuild queue so the next poll's
                // budgeted drain cannot publish the same content first and
                // doom the worker result to the already-published guard.
                self.world.mesh_cache.unmark_dirty(coord);
                self.offthread_mesh_submitted += 1;
                submitted += 1;
            }
        }
        self.offthread_order = order;
    }

    /// Publish a worker-built mesh as an [`ExternalSectionMesh`]: the
    /// opaque packed head plus the translucent tail re-packed and sorted
    /// back-to-front — the same stream `section_geometry` consumes from
    /// the world path, with opaque-only direction buckets recovered from
    /// the worker's vertex ranges.
    pub(in crate::live_session) fn install_built_external(
        &mut self,
        built: BuiltSectionMesh,
        camera_position: [f32; 3],
        baked_faces: Option<Vec<BakedTerrainFace>>,
        unpacked: Option<Vec<Quad>>,
    ) {
        let coord = built.coord;
        let opaque_quads = built.opaque_packed.len() as u32 / 4;
        let mut packed = built.opaque_packed;
        if let Ok(tail) = pack_vertices(&built.translucent_quads) {
            packed.extend_from_slice(&tail);
        }
        let local_cam = [
            camera_position[0] - (coord.0 * 16) as f32,
            camera_position[1] - (coord.1 * 16) as f32,
            camera_position[2] - (coord.2 * 16) as f32,
        ];
        // The sort returns indices into the translucent tail; offset by
        // the opaque quad count so they index the combined `packed`.
        let order = sort_translucent(&built.translucent_quads, local_cam)
            .map(|sorted| {
                sorted
                    .into_iter()
                    .map(|index| index + opaque_quads)
                    .collect::<Vec<u32>>()
            })
            .unwrap_or_default();
        // `opaque_bucket_ranges` are four-vertex spans over the opaque
        // head — divide by the vertex stride to recover the quad buckets
        // `DirectionBuckets` consumers index with.
        let mut offset = [0u32; DIRECTION_BUCKETS];
        let mut count = [0u32; DIRECTION_BUCKETS];
        for (bucket, range) in built.opaque_bucket_ranges.iter().enumerate() {
            offset[bucket] = range.0 / 4;
            count[bucket] = range.1 / 4;
        }
        let buckets = DirectionBuckets { offset, count };
        let content_epoch = self.section_mesh_lane.epoch_of(coord);
        let digest = external_packed_digest(&packed);
        let order_digest = translucent_order_digest(&order);
        let baked_faces: Arc<[BakedTerrainFace]> =
            baked_faces.map(Arc::from).unwrap_or_else(|| Arc::from([]));
        let unpacked_quads: Arc<[Quad]> = unpacked.map(Arc::from).unwrap_or_else(|| Arc::from([]));
        if !baked_faces.is_empty() || !unpacked_quads.is_empty() {
            if baked_faces.is_empty() {
                self.baked_sections.remove(&coord);
            } else {
                self.baked_sections.insert(coord, Arc::clone(&baked_faces));
            }
            if unpacked_quads.is_empty() {
                self.unpacked_sections.remove(&coord);
            } else {
                self.unpacked_sections
                    .insert(coord, Arc::clone(&unpacked_quads));
            }
            self.shaped_terrain_revision = self.shaped_terrain_revision.wrapping_add(1);
        } else if self.baked_sections.remove(&coord).is_some()
            | self.unpacked_sections.remove(&coord).is_some()
        {
            self.shaped_terrain_revision = self.shaped_terrain_revision.wrapping_add(1);
        }
        self.insert_external_section(
            coord,
            ExternalSectionMesh {
                packed_quads: packed.len() as u32 / 4,
                order_digest,
                order_len: order.len() as u32,
                cpu_released: false,
                packed: packed.into(),
                order: order.into(),
                buckets: Some(buckets),
                digest,
                content_epoch,
                world_revision: self.world.section_mesh_revision(coord).unwrap_or(0),
            },
        );
        self.dirty_terrain_coords.insert(coord);
        self.terrain_dirty = true;
    }

    /// Vanilla `Options.simulationDistance` (`5..=32` chunks) gate: returns
    /// `true` when `(x, z)` lies within `simulation_distance` chunks
    /// (Chebyshev distance) of the local player pose (or before a pose exists).
    pub fn within_simulation_distance(&self, x: f64, z: f64) -> bool {
        let Some(pose) = self.pose else {
            return true;
        };
        let pcx = (pose.feet[0].floor() as i64).div_euclid(16);
        let pcz = (pose.feet[2].floor() as i64).div_euclid(16);
        let cx = (x.floor() as i64).div_euclid(16);
        let cz = (z.floor() as i64).div_euclid(16);
        let local_radius = self.simulation_distance.clamp(5, 32);
        let effective = self
            .world
            .server_simulation_distance
            .map_or(local_radius, |srv| local_radius.min(srv.clamp(2, 32)));
        let radius = i64::from(effective);
        (cx - pcx).abs().max((cz - pcz).abs()) <= radius
    }

    /// Priority tier (`0` = high priority, `1` = normal) for off-thread
    /// section mesh scheduling under `prioritize_chunk_updates`:
    /// `0 = None`, `1 = Nearby` (<= 2 chunks), `2 = Player-Affected / Threaded`
    /// (<= 1 chunk).
    pub(in crate::live_session) fn chunk_update_priority_tier(&self, dist2: f32) -> u8 {
        // `dist2` is squared block distance from the camera to the section box.
        match self.prioritize_chunk_updates {
            1 if dist2 <= 48.0 * 48.0 => 0,
            2 if dist2 <= 32.0 * 32.0 => 0,
            _ => 1,
        }
    }

    /// Adjust per-poll off-thread section mesh submission cap for
    /// `prioritize_chunk_updates`.
    pub(in crate::live_session) fn chunk_update_submit_cap(&self, base_cap: usize) -> usize {
        match self.prioritize_chunk_updates {
            1 => base_cap.saturating_add(2),
            2 => base_cap.saturating_mul(2).max(base_cap.saturating_add(2)),
            _ => base_cap,
        }
    }

    /// Registry name for the block state at `pos` (e.g. `minecraft:oak_log`),
    /// falling back to the raw state id when the pack registry is absent.
    /// Dynamic mod state ids resolve their real `namespace:block` through
    /// the synced `MRS1` registry.
    pub(crate) fn block_name_at(&self, pos: [i32; 3]) -> String {
        self.world
            .get_block_state(pos[0], pos[1], pos[2])
            .map(|state| {
                state_block_name(&self.world, self.mod_registry.as_ref(), state)
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("minecraft:state_{state}"))
            })
            .unwrap_or_else(|| "minecraft:air".to_string())
    }

    pub(in crate::live_session) fn refresh_prefetcher(&mut self) {
        let Some(pose) = self.pose else {
            return;
        };
        // `set_center_chunk` wins over the pose: the server's view
        // center is the authoritative anchor while it differs from the
        // local position (vehicle seats, forced spectate, teleport lag).
        let (anchor_x, anchor_z) = self
            .view_center_chunk
            .map(|(cx, cz)| (f64::from(cx) * 16.0 + 8.0, f64::from(cz) * 16.0 + 8.0))
            .unwrap_or((pose.feet[0], pose.feet[2]));
        self.prefetch_arrival_ring.clear();
        let delta = self.last_motion_delta;
        let jump = horizontal_teleport_jump(delta);
        let fresh_jump = jump && self.prefetch_last_jump_delta != Some(delta);
        if fresh_jump {
            // A teleport invalidates every forward-cone bet in one step. Emit
            // a full 360-degree arrival ring for this refresh only; subsequent
            // refreshes resume the speed-scaled directional lookahead below.
            self.prefetcher = SpeculativeChunkPrefetcher::new();
            self.prefetch_last_jump_delta = Some(delta);
            let base_cx = (anchor_x / 16.0)
                .floor()
                .clamp(i32::MIN as f64, i32::MAX as f64) as i32;
            let base_cz = (anchor_z / 16.0)
                .floor()
                .clamp(i32::MIN as f64, i32::MAX as f64) as i32;
            let boost = PREFETCH_MAX_CHUNKS as f32 * PREFETCH_BOOST_BLOCKS_PER_RANK;
            let columns = &self.world.columns;
            for dz in -1..=1 {
                for dx in -1..=1 {
                    if dx == 0 && dz == 0 {
                        continue;
                    }
                    let cx = base_cx.saturating_add(dx);
                    let cz = base_cz.saturating_add(dz);
                    if !columns.contains_key(&(cx, cz)) {
                        self.prefetch_arrival_ring.insert((cx, cz), boost);
                    }
                }
            }
            return;
        }
        if !jump {
            self.prefetch_last_jump_delta = None;
        }
        let (view_distance, max_chunks) = velocity_scaled_prefetch_budget(delta);
        let view_distance = self
            .world
            .server_chunk_cache_radius
            .map_or(view_distance, |srv| view_distance.min(u32::from(srv)));
        let columns = &self.world.columns;
        self.prefetcher.update(
            anchor_x,
            anchor_z,
            delta[0],
            delta[1],
            view_distance,
            max_chunks,
            |cx, cz| columns.contains_key(&(cx, cz)),
        );
    }

    /// The `MeshJob::SectionMesh` submission cap the selected drain
    /// profile applies this poll — the runtime knob `select_arm`
    /// actually steers.
    pub fn offthread_submit_cap(&self) -> usize {
        ducb_submit_cap(self.ducb_arm_selected)
    }

    /// Record a terrain-dirty mark for `coord` in the reconcile set, the
    /// off-thread lane's content epoch (invalidating any in-flight
    /// `SectionMesh` snapshot) and the submission candidate set.
    ///
    /// The section's chunk column also joins the LOD dirty set: every path
    /// that moves a section's mesh (block edit, chunk data, light update,
    /// ack reconciliation) funnels through here, so a column summary can
    /// never go stale behind a block edit.
    pub(in crate::live_session) fn mark_offthread_coord(&mut self, coord: SectionCoord) {
        self.dirty_terrain_coords.insert(coord);
        self.lod_dirty_columns
            .insert((coord.0.div_euclid(16), coord.2.div_euclid(16)));
        self.section_mesh_lane.mark_dirty(coord);
        self.offthread_candidates.insert(coord);
    }

    /// Mark every section of chunk column `(cx, cz)` — plus the non-empty
    /// sections that actually exist in the four lateral neighbor columns —
    /// for renderer re-evaluation. `MeshCache` only invalidates a neighbor
    /// when a shared boundary actually changed; over-marking is harmless
    /// because the renderer compares mesh contents per coord, but marking
    /// unloaded neighbors or air-only neighbor sections wastes the bounded
    /// per-frame dirty budget.
    pub(in crate::live_session) fn mark_chunk_column_dirty(&mut self, cx: i32, cz: i32) {
        self.mark_chunk_column_dirty_inner(cx, cz, false);
    }

    /// Unload variant: the world column is already gone, so its own sections
    /// must still be marked (the renderer retires resident geometry for all
    /// of them), while neighbors follow the same loaded/non-empty rule.
    pub(in crate::live_session) fn mark_unloaded_chunk_column_dirty(&mut self, cx: i32, cz: i32) {
        self.mark_chunk_column_dirty_inner(cx, cz, true);
    }

    fn mark_chunk_column_dirty_inner(&mut self, cx: i32, cz: i32, own_unloaded: bool) {
        let min_sy = self.world.dimension.min_section_y();
        let section_count = self.world.dimension.section_count() as i32;
        let mut coords: Vec<SectionCoord> = Vec::new();
        if let Some(column) = self.world.columns.get(&(cx, cz)) {
            // The received column's sections all exist; mark every one so a
            // section that became air still retires its old resident mesh.
            for idx in 0..column.sections.len() {
                coords.push(SectionCoord(cx, min_sy + idx as i32, cz));
            }
        } else if own_unloaded {
            for sy in min_sy..min_sy + section_count {
                coords.push(SectionCoord(cx, sy, cz));
            }
        }
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            let Some(column) = self.world.columns.get(&(cx + dx, cz + dz)) else {
                continue;
            };
            for (idx, section) in column.sections.iter().enumerate() {
                if section.has_non_air {
                    coords.push(SectionCoord(cx + dx, min_sy + idx as i32, cz + dz));
                }
            }
        }
        for coord in coords {
            self.mark_offthread_coord(coord);
        }
    }

    /// Mark the section containing block `pos` plus its six face-adjacent
    /// sections — `MeshCache::set_cell` can dirty any of them when the
    /// edit touches a shared boundary.
    pub(in crate::live_session) fn mark_block_dirty(&mut self, pos: [i32; 3]) {
        let section = SectionCoord(
            pos[0].div_euclid(16),
            pos[1].div_euclid(16),
            pos[2].div_euclid(16),
        );
        self.mark_offthread_coord(section);
        for (dx, dy, dz) in [
            (1, 0, 0),
            (-1, 0, 0),
            (0, 1, 0),
            (0, -1, 0),
            (0, 0, 1),
            (0, 0, -1),
        ] {
            self.mark_offthread_coord(SectionCoord(section.0 + dx, section.1 + dy, section.2 + dz));
        }
    }

    /// `block_changed_ack`: the server confirmed every interaction
    /// sequence at or below `sequence` is processed — the blocks those
    /// interactions touched now match the authoritative world. Drain
    /// the recorded positions and re-dirty their sections so the mesh
    /// picks up any reconciled state (ghost blocks under latency or
    /// protected regions disappear instead of lingering forever).
    pub(in crate::live_session) fn apply_block_changed_ack(&mut self, sequence: i32) {
        // Acks ride the ordered play stream, but a retransmitted or stale
        // frame must never drag the high-water mark backwards.
        if sequence.wrapping_sub(self.highest_acknowledged_sequence) > 0 {
            self.highest_acknowledged_sequence = sequence;
        }
        // Wrapping subtraction keeps `k <= sequence` true across the
        // i32 wrap point for any sane in-flight window (< 2^31 deep).
        let drained: Vec<i32> = self
            .pending_interaction_seqs
            .keys()
            .filter(|seq_key| sequence.wrapping_sub(**seq_key) >= 0)
            .copied()
            .collect();
        for key in drained {
            if let Some(positions) = self.pending_interaction_seqs.remove(&key) {
                for pos in positions {
                    self.mark_block_dirty(pos);
                }
                self.terrain_dirty = true;
            }
        }
    }

    /// Re-anchor the speculative prefetch cone on the server-issued view
    /// center (`set_center_chunk`) when one is active, else on the pose.
    pub(in crate::live_session) fn apply_set_center_chunk(&mut self, cx: i32, cz: i32) {
        self.view_center_chunk = Some((cx, cz));
        self.refresh_prefetcher();
    }

    /// Vanilla `WorldBorder` bounds for this frame's 3-D wall lane.
    ///
    /// The geometry is `WorldBorder.getMinX()/getMaxX()/getMinZ()/getMaxZ()`
    /// (centre ± half the *current* diameter, which the lerp already advanced)
    /// over the dimension's build height, in doubles, so a 60M-block border does
    /// not lose its wall plane to `f32` rounding before the renderer narrows the
    /// camera-relative corners.
    pub fn world_border_bounds(&self) -> crate::renderer::WorldBorderBounds {
        let border = self.world.world_border;
        let dimension = &self.world.dimension;
        crate::renderer::WorldBorderBounds {
            center_x: border.center_x,
            center_z: border.center_z,
            half_extent: (border.current_diameter * 0.5).max(0.0),
            min_y: f64::from(dimension.min_y),
            max_y: f64::from(dimension.min_y.saturating_add(dimension.height)),
        }
    }

    /// `WorldBorder.getStatus()` — the lane's tint selector.
    ///
    /// Vanilla decides the status when the size is set (`newSize` compared with
    /// the old size) and keeps it for the whole lerp; deriving it from
    /// `current_diameter` against `target_diameter` gives the same answer at
    /// every point of that lerp and needs no extra wire field.
    pub fn world_border_status(&self) -> WorldBorderStatus {
        let border = self.world.world_border;
        if border.current_diameter < border.target_diameter {
            WorldBorderStatus::Growing
        } else if border.current_diameter > border.target_diameter {
            WorldBorderStatus::Shrinking
        } else {
            WorldBorderStatus::Stationary
        }
    }

    /// Renderer dimension kind for the live world (`0` Overworld, `1`
    /// Nether, `2` End) — the mapping the sky/fog producers consume.
    pub fn dimension_kind(&self) -> u8 {
        match self.world.dimension.name.as_str() {
            "minecraft:the_nether" => 1,
            "minecraft:the_end" => 2,
            _ => 0,
        }
    }

    /// Whether the block state at `pos` resolves to `expected`, without
    /// allocating the full registry name (`block_name_at` is the reporting
    /// form; this is the per-tick probe).
    pub(in crate::live_session) fn block_is_named(&self, pos: [i32; 3], expected: &str) -> bool {
        self.world
            .get_block_state(pos[0], pos[1], pos[2])
            .and_then(|state| state_block_name(&self.world, self.mod_registry.as_ref(), state))
            .is_some_and(|name| name == expected)
    }

    /// `megu:lod_v1` column summaries decoded so far, newest per chunk, in
    /// chunk order. The map is the frame-ingest seam [`MAX_LOD_SERVER_COLUMNS`]
    /// bounds; [`Self::sync_lod_columns`] forwards decoded entries into
    /// [`megu_client::lod::LodManager::insert_frame`].
    pub fn lod_server_columns(&self) -> &HashMap<(i32, i32), megu_client::lod::LodFrame> {
        &self.lod_server_columns
    }

    /// Chunk anchor for LoD ingest eviction: the local player's pose when
    /// known, else the server's `set_center_chunk` view anchor.
    pub(in crate::live_session) fn lod_anchor_chunk(&self) -> (i32, i32) {
        self.pose
            .map(|pose| {
                (
                    (pose.feet[0].floor() as i32).div_euclid(16),
                    (pose.feet[2].floor() as i32).div_euclid(16),
                )
            })
            .or(self.view_center_chunk)
            .unwrap_or((0, 0))
    }

    /// Send a 13-byte `REQ1` distant-horizon summary request on `megu:lod_v1`
    /// (`b"REQ1"`, `resolution` 16 or 4, `cx`/`cz` little-endian) when the
    /// server supports `megu:lod_v1`.
    pub fn request_lod_column(&self, cx: i32, cz: i32, resolution: u8) -> bool {
        if !self.server_megu_channels().iter().any(|c| c == "megu:lod_v1") {
            return false;
        }
        let mut payload = Vec::with_capacity(13);
        payload.extend_from_slice(b"REQ1");
        payload.push(resolution);
        payload.extend_from_slice(&cx.to_le_bytes());
        payload.extend_from_slice(&cz.to_le_bytes());
        self.send_cmd(WorkerCommand::SendCustomPayload {
            channel: "megu:lod_v1".to_owned(),
            payload,
        })
    }

    /// Feed the GPU distant-LOD store from the live world: summarize every
    /// loaded column whose mesh moved since the previous call into `lod`.
    ///
    /// Returns whether any LOD input changed, so a caller can skip the whole
    /// distant-LOD draw pass on a steady frame. Steady state is *zero* work:
    /// a structural world epoch (`lod_world_epoch`) and the dirty-column set
    /// (`lod_dirty_columns`) gate the sweep, and inside a sweep a column is
    /// only re-summarized when its own mesh revision moved (tracked per
    /// column in `lod_column_revisions`).
    ///
    /// `megu:lod_v1` frames the server sent are already decoded into
    /// [`Self::lod_server_columns`] by the receive arm;
    /// Feed loaded full-detail world columns and decoded `megu:lod_v1` server
    /// frames into `lod`, returning `true` only when at least one column
    /// entered or changed. Steady frames compare one world epoch + one frame
    /// counter and return `false` in O(1).
    pub fn sync_lod_columns(&mut self, lod: &mut megu_client::lod::LodManager) -> bool {
        let accepted = self.lod_frames_accepted;
        let mut changed = false;
        if accepted != self.lod_frames_synced {
            self.lod_frames_synced = accepted;
            let mut server_coords: Vec<(i32, i32)> =
                self.lod_server_columns.keys().copied().collect();
            server_coords.sort_unstable();
            for coord in server_coords {
                if self.world.columns.contains_key(&coord) {
                    continue;
                }
                if let Some(frame) = self.lod_server_columns.get(&coord) {
                    if lod.insert_frame(frame) {
                        changed = true;
                        // The frame is this column's content now: a world
                        // revision left over from a previous load would make a
                        // renderer mistake new frame pixels for cached ones.
                        self.lod_column_revisions.remove(&coord);
                        self.lod_frame_column_revisions.insert(coord, accepted);
                    }
                }
            }
        }
        let epoch = self.lod_world_epoch();
        let structural = self.lod_sync_epoch != Some(epoch);
        if !structural && self.lod_dirty_columns.is_empty() {
            return changed;
        }
        self.lod_sync_epoch = Some(epoch);
        let min_section = self.world.dimension.min_section_y();
        // Column arrivals/unloads move the epoch, so that pass sweeps every
        // loaded column; a block edit only marks the columns it touched, so
        // its pass sweeps exactly those. Either way the batch is bounded, so
        // one busy tick can never stall a frame on the whole column set.
        let coords: Vec<(i32, i32)> = if structural {
            self.lod_dirty_columns.clear();
            let mut coords: Vec<(i32, i32)> = self.world.columns.keys().copied().collect();
            // Deterministic budget order: the manager evicts
            // farthest-then-oldest, so a stable insert order keeps two
            // identical sessions identical.
            coords.sort_unstable();
            coords
        } else {
            let dirty = std::mem::take(&mut self.lod_dirty_columns);
            let mut coords: Vec<(i32, i32)> = dirty.into_iter().collect();
            if coords.len() > MAX_LOD_DIRTY_COLUMNS_PER_SYNC {
                // Keep the remainder queued for the next frame instead of
                // dropping it; a dropped mark would strand a stale summary.
                for coord in coords.split_off(MAX_LOD_DIRTY_COLUMNS_PER_SYNC) {
                    self.lod_dirty_columns.insert(coord);
                }
            }
            coords.retain(|coord| self.world.columns.contains_key(coord));
            coords
        };
        for (cx, cz) in coords {
            let revision = self.column_mesh_revision(cx, cz, min_section);
            if self.lod_column_revisions.get(&(cx, cz)) == Some(&revision) {
                continue;
            }
            let Some(sections) = self.world.column_sections(cx, cz) else {
                continue;
            };
            let views: Vec<megu_client_mesh::SectionView<'_>> =
                sections.iter().map(|section| section.view()).collect();
            if lod.insert_rich_column(cx, cz, &views) {
                self.lod_column_revisions.insert((cx, cz), revision);
                // Full-detail data now backs this column, so the frame
                // revision no longer describes its content.
                self.lod_frame_column_revisions.remove(&(cx, cz));
                changed = true;
            }
        }
        changed
    }

    /// Content identity of one summarized LOD column — two map lookups, no
    /// section access — so a renderer can re-use cached column geometry until
    /// the summary behind it actually moves. `0` means the store holds no
    /// column there.
    pub fn lod_column_content_revision(&self, cx: i32, cz: i32) -> u64 {
        match self.lod_column_revisions.get(&(cx, cz)) {
            Some(revision) => *revision,
            None => self
                .lod_frame_column_revisions
                .get(&(cx, cz))
                .copied()
                .unwrap_or(0),
        }
    }

    /// The world mutation epoch LOD summaries are keyed against: chunk
    /// decodes, unloads and the loaded-column count are the only structural
    /// movers.
    ///
    /// `block_updates` is deliberately *not* folded in — a single grass or
    /// water update used to invalidate the epoch, so the next frame swept
    /// every loaded column (~26k section lookups). Block edits instead mark
    /// the columns they touched ([`Self::lod_dirty_columns`]), which the sync
    /// drains on its own.
    pub(in crate::live_session) fn lod_world_epoch(&self) -> u64 {
        self.world
            .chunks_decoded
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ self
                .world
                .chunks_unloaded
                .wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
            ^ u64::try_from(self.world.columns.len()).unwrap_or(u64::MAX)
    }

    /// One column's LOD identity: the fold of its sections' mesh revisions
    /// and off-thread content epochs.
    ///
    /// The world revision only moves when `MeshCache` rebuilds a section
    /// itself; a section meshed on the `SectionMesh` lane publishes into
    /// [`Self::external_sections`] and leaves it untouched, so the lane's
    /// content epoch has to ride the same fold or a lane-meshed column would
    /// keep reporting its pre-mesh identity.
    pub(in crate::live_session) fn column_mesh_revision(
        &self,
        cx: i32,
        cz: i32,
        min_section: i32,
    ) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for index in 0..self.world.dimension.section_count() {
            let sy = min_section.saturating_add(i32::try_from(index).unwrap_or(i32::MAX));
            let coord = SectionCoord(cx, sy, cz);
            let revision = self.world.section_mesh_revision(coord).unwrap_or(0);
            hash = (hash ^ revision).wrapping_mul(0x0000_0100_0000_01b3);
            let epoch = self.section_mesh_lane.epoch_of(coord);
            hash = (hash ^ epoch).wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash
    }

    /// Whether one section already carries full-detail geometry, whatever
    /// producer built it.
    ///
    /// Two lanes publish a section mesh, and each owns exactly one fact:
    ///
    /// * the synchronous `MeshCache` rebuild registers
    ///   `WorldState::section_render_meta` when it writes the mesh, and the
    ///   descriptor survives both the post-upload CPU release and a later
    ///   dirty mark (only a full unload drops it);
    /// * the off-thread `SectionMesh` lane publishes into
    ///   [`Self::external_sections`] without ever touching the world cache.
    ///
    /// Reading only the world call every lane-meshed column unmeshed and let
    /// its flat LOD summary draw over the real mesh.
    pub(in crate::live_session) fn section_has_full_detail_geometry(
        &self,
        coord: SectionCoord,
    ) -> bool {
        self.world.section_render_meta(coord).is_some()
            || self.external_sections.contains_key(&coord)
    }

    /// Moves every time the set of columns backed by full-detail geometry
    /// changes: an off-thread lane mesh published, a synchronous rebuild
    /// landed, a section or column unloaded, or the dimension reset. A renderer
    /// that caches [`Self::active_full_detail_columns`] compares this counter
    /// instead of re-deriving the per-column set on a steady frame.
    pub fn lod_full_detail_epoch(&self) -> u64 {
        self.lod_full_detail_epoch
    }

    /// Chunk columns fully covered by full-detail section meshes (`loaded_full`
    /// for `LodManager`): requires at least one meshed section AND zero
    /// unmeshed `has_non_air` sections so partially-meshed columns stay covered
    /// by LOD instead of opening surface black holes.
    pub fn active_full_detail_columns(&self) -> HashSet<(i32, i32)> {
        let min_section = self.world.dimension.min_section_y();
        let mut columns = HashSet::with_capacity(self.world.columns.len());
        for (&(cx, cz), column) in self.world.columns.iter() {
            let (mut any_meshed, mut missing_non_air) = (false, false);
            for (index, sec) in column.sections.iter().enumerate() {
                let sy = min_section.saturating_add(i32::try_from(index).unwrap_or(i32::MAX));
                if self.section_has_full_detail_geometry(SectionCoord(cx, sy, cz)) {
                    any_meshed = true;
                } else if sec.has_non_air {
                    missing_non_air = true;
                    break;
                }
            }
            if any_meshed && !missing_non_air { columns.insert((cx, cz)); }
        }
        columns
    }

    /// The surface colour a [`megu_client::lod::LodCell`] draws with.
    ///
    /// `state_id` is the cell's top block state and `tint` the
    /// `BlockColors`-resolved value `summarize_column` already stored for a
    /// `TINTED`/`FLUID_TINTED` top (grass, foliage, water — a per-biome fact,
    /// never a block table). Resolution order:
    ///
    /// 1. air / state `0` → transparent (the cell has no surface);
    /// 2. a non-zero `tint` → that colour, the biome-resolved one;
    /// 3. the block's own registry-constant tint (`Block::tint` /
    ///    `Block::fluid_tint` from [`BlockTable::mesh_block`] — birch leaves,
    ///    redstone wire, …);
    /// 4. the state's pinned Vanilla 1.21.1 `BlockState.getMapColor` sRGB
    ///    (`megu_client::world::state_map_color_rgb`, read from
    ///    `assets/map_colors_1211.json` — stone, sand, snow, terracotta,
    ///    netherrack, end stone, …);
    /// 5. otherwise transparent (clean-room checkout without map-color data
    ///    or `MapColor.NONE` states like barriers).
    pub fn lod_block_color(&self, state_id: u32, tint: u32) -> [f32; 4] {
        let transparent = [0.0; 4];
        if state_id == 0 || self.world.blocks.is_air(state_id) {
            return transparent;
        }
        let block = self.world.blocks.mesh_block(state_id);
        for color in [tint, block.tint, block.fluid_tint] {
            if color != 0 {
                return srgb_normalized(color);
            }
        }
        if let Some([r, g, b]) = megu_client::world::state_map_color_rgb(state_id) {
            return [r, g, b, 1.0];
        }
        transparent
    }

    /// Epoch bumped whenever the data-driven atlas LOD palette rebuilds.
    pub fn lod_palette_epoch(&self) -> u64 {
        self.lod_palette_epoch
    }

    /// Data-driven top and side sRGB colors for one LOD block state, sampled
    /// directly from the loaded block atlas and modulated by Vanilla biome
    /// tint only on tinted faces (e.g. `grass_block` gets tinted top + untinted
    /// earthy side). Falls back cleanly to [`Self::lod_block_color`] when no
    /// texture atlas has uploaded yet.
    pub fn lod_block_face_colors(
        &self,
        state_id: u32,
        tint: u32,
    ) -> megu_client_mesh::lod::LodFaceColors {
        use megu_client_mesh::lod::LodFaceColors;
        if state_id == 0 || self.world.blocks.is_air(state_id) {
            return LodFaceColors::TRANSPARENT;
        }
        let block = self.world.blocks.mesh_block(state_id);
        let active_tint = [tint, block.tint, block.fluid_tint]
            .into_iter()
            .find(|&c| c != 0)
            .map(srgb_normalized);
        if let Some(entry) = self.lod_state_palette.get(&state_id) {
            let to_rgb = |raw: [u8; 3]| {
                [
                    f32::from(raw[0]) / 255.0,
                    f32::from(raw[1]) / 255.0,
                    f32::from(raw[2]) / 255.0,
                    1.0,
                ]
            };
            let mul_tint = |tex: [f32; 4], t: [f32; 4]| {
                [
                    (tex[0] * t[0]).clamp(0.0, 1.0),
                    (tex[1] * t[1]).clamp(0.0, 1.0),
                    (tex[2] * t[2]).clamp(0.0, 1.0),
                    1.0,
                ]
            };
            let top_tex = to_rgb(entry.top_rgb);
            let side_tex = to_rgb(entry.side_rgb);
            let top = match active_tint {
                Some(t) => mul_tint(top_tex, t),
                None => top_tex,
            };
            let side = match active_tint {
                Some(t) if !entry.side_untinted => mul_tint(side_tex, t),
                _ => side_tex,
            };
            return LodFaceColors { top, side };
        }
        LodFaceColors::uniform(self.lod_block_color(state_id, tint))
    }

    /// Vanilla `handleRespawn` for a respawn that stayed in the same
    /// dimension: the level — chunks, light and every GPU-resident section —
    /// survives, so only the local player the session re-creates is reset.
    /// `handleRespawn` closes the screen on every respawn
    /// (`this.minecraft.screen = null`), and the fresh `LocalPlayer` starts
    /// with no vehicle, no item cooldowns and no active effects. Health,
    /// food and equipment stay server-authoritative: the server re-sends
    /// them right after the respawn packet.
    pub(in crate::live_session) fn reset_local_player_for_respawn(&mut self, data_kept: u8) {
        self.sync_hud_combat();
        self.pose = None;
        self.render_frame_pose = None;
        self.reset_physics_interpolation();
        self.last_motion_delta = [0.0; 2];
        self.open_screen = None;
        self.bind_ride(None);
        self.item_cooldowns.clear();
        self.sync_hud_item_cooldowns();
        // Interaction acks are dimension/player scoped: a respawn retires
        // every in-flight prediction sequence, not just on a dimension swap.
        self.pending_interaction_seqs.clear();
        self.reset_local_physics_for_respawn();
        self.sleeping = false;
        if let Some(player) = self.player_entity_id {
            self.mob_effects.remove(&player);
            if data_kept & RESPAWN_KEEP_TRACKED_DATA == 0 {
                self.entity_metadata.remove(&player);
            }
        }
        if data_kept & RESPAWN_KEEP_TRACKED_DATA == 0 {
            self.sneaking = false;
        }
        self.reset_local_ephemeral_effects();
        self.pending_end_credits = false;
        self.bump_hud_revision();
    }

    /// Clear transient local-player visual/input state that must never leak
    /// across a respawn or dimension change (hurt flash, powder-snow freeze
    /// vignette, active item use, and active block digging).
    pub(in crate::live_session) fn reset_local_ephemeral_effects(&mut self) {
        self.hurt_flash_alpha = 0.0;
        self.local_hurt = None;
        self.ticks_frozen = 0;
        self.mining = MiningState::default();
        self.item_use = ItemUseState::default();
    }

    pub(in crate::live_session) fn reset_local_physics_for_respawn(&mut self) {
        self.physics_state.vel = [0.0; 3];
        self.physics_state.fall_distance = 0.0;
        self.physics_state.on_ground = false;
        self.physics_state.in_water = false;
        self.physics_state.in_lava = false;
        self.physics_state.eye_in_water = false;
        self.physics_state.swimming = false;
        self.physics_state.elytra_flying = false;
        // `ClientPacketListener.handleRespawn` replaces the local player, so a
        // glider request latched before death must not survive into the new
        // life.
        self.start_elytra_requested = false;
        self.was_on_ground = false;
        self.was_submerged = false;
        self.fall_velocity_y = 0.0;
    }

    pub(in crate::live_session) fn reset_dimension(&mut self, respawn_data_kept: Option<u8>) {
        self.sync_hud_combat();
        let keep_tracked_data =
            respawn_data_kept.is_some_and(|data_kept| data_kept & RESPAWN_KEEP_TRACKED_DATA != 0);
        let kept_player_metadata = if keep_tracked_data {
            self.player_entity_id
                .and_then(|id| self.entity_metadata.remove(&id))
        } else {
            None
        };
        self.acoustic_world.reset_dimension(&self.world);
        self.audio.mixer.refresh_acoustics();
        self.pending_end_credits = false;
        self.entity_positions.clear();
        self.audio.clear_entity_positions();
        self.entity_metadata.clear();
        if let (Some(player), Some(metadata)) = (self.player_entity_id, kept_player_metadata) {
            self.entity_metadata.insert(player, metadata);
        }
        self.mob_effects.clear();
        self.boss_bars.clear();
        // Entity visual state is dimension-scoped: rigs, equipment, the
        // vehicle anchor and cooldowns all key off entity ids that the new
        // dimension reuses for different mobs, so a stale entry would draw an
        // old model, hang a dead vehicle anchor or leave a hotbar wipe running
        // in the wrong world. The crack overlay follows
        // `WorldState::block_destructions`, which the world's own dimension
        // reset already clears.
        self.entity_rigs.clear();
        self.entity_equipment.clear();
        // The local player's render mirror is dimension-scoped like the
        // rig table — the account uuid survives, the pose mirror rebuilds
        // on the next pose write.
        self.local_player_tracked = None;
        self.local_body_yaw_deg = None;
        self.bind_ride(None);
        self.item_cooldowns.clear();
        self.sync_hud_item_cooldowns();
        // Vanilla builds a fresh `ParticleEngine` per level, so no particle
        // survives a dimension change.
        self.vanilla_particles.clear();
        self.open_screen = None;
        self.terrain_dirty = true;
        // Every resident coordinate may vanish — a full reconcile is the
        // only honest answer before dirty tracking resumes.
        self.terrain_full_sync = true;
        self.dirty_terrain_coords.clear();
        // LOD column marks are dimension-scoped too: the fresh dimension's
        // columns share bare coordinates with the old ones, so a mark (or a
        // frame revision) carried over would summarize the wrong terrain.
        self.lod_dirty_columns.clear();
        self.lod_frame_column_revisions.clear();
        // The off-thread lane's epochs, candidates and published payloads
        // all reference the old dimension's sections — drop them wholesale
        // (in-flight jobs finish and drain as stale/unloaded).
        self.clear_external_sections();
        self.offthread_candidates.clear();
        self.section_mesh_lane.clear();
        // The old dimension's wanted set references coordinates the fresh
        // world may not share — drop it; the next poll recomputes against
        // the new visibility graphs (the fresh `MeshCache` already
        // carries `wanted: None`).
        self.mesh_wanted = None;
        self.mesh_wanted_camera = None;
        self.mesh_wanted_graph_rev = 0;
        self.mesh_wanted_rebuild_pending = false;
        self.lazy_deferred_sections = 0;
        // The dimension's whole block store swapped out under the same
        // section coordinates — the placed-light scan cache cannot
        // survive even if every key field happens to compare equal.
        self.placed_light_scan.get_mut().valid = false;
        self.pose = None;
        self.render_frame_pose = None;
        self.reset_physics_interpolation();
        self.reset_local_physics_for_respawn();
        self.reset_local_ephemeral_effects();
        self.sleeping = false;
        if !keep_tracked_data {
            self.sneaking = false;
        }
        self.last_motion_delta = [0.0; 2];
        self.prefetch_arrival_ring.clear();
        self.prefetch_last_jump_delta = None;
        self.chunk_fades = ChunkFadeTracker::new();
        self.prefetcher = SpeculativeChunkPrefetcher::new();
        // Interaction bookkeeping is dimension-scoped: acks for the old
        // dimension's predicted positions must not re-dirty the new one,
        // and the server re-sends `set_center_chunk` after respawn.
        self.pending_interaction_seqs.clear();
        self.view_center_chunk = None;
        self.command_suggestions = None;
        self.ghost_recipe = None;
        // Kinetic render instances are dimension-scoped too. Keep the
        // `(dimension_id, pos)` telemetry store intact for return trips, but
        // drop every visual id so an old-dimension rotor cannot draw into
        // the new dimension at the same bare coordinates.
        let kinetic_ids: Vec<u32> = self.kinetic_pos_to_id.values().copied().collect();
        for id in kinetic_ids {
            self.kinetic_live_angles.remove(&id);
            self.remove_kinetic_part(id);
        }
        self.kinetic_pos_to_id.clear();
        self.kinetic_telemetry.clear();
        // The record-stream dimension hint belongs to the old dimension —
        // drop it so a custom-dimension viewer does not keep filtering
        // sub-world passes against a stale slot until new records arrive.
        self.last_sw6d_record_dim = None;
        // The resolved template kinds stay resident (the batches live in
        // `subworlds` and are shared across dimensions), so a return trip reuses
        // the same `mesh_kind` instead of re-baking the block model.
        // A dimension change invalidates the previous dimension's
        // season frame: restore the untinted atmosphere base instead
        // of snapping to a possibly season-tinted target, and drop
        // the SSN1 bookkeeping so a stale seasonal grade (or its
        // aurora/snow ambience) cannot leak into the new dimension.
        self.latest_season = None;
        self.season_ambience = SeasonAmbienceInput::default();
        self.nature_env.season = self.season_ambience;
        self.seasoned_atmosphere_target = None;
        self.atmosphere_blender
            .set_target(self.base_atmosphere_target);
        self.atmosphere_blender.snap_to_target();
        // The atmosphere gate on layered voxel clouds flips with the
        // dimension (Nether/End/vacuum lose `has_skylight` and the fog
        // blend restarts at a new density) — drop the cached sheets so
        // the next `refresh_voxel_clouds` evaluates the gate fresh
        // instead of matrix-sliding a stale overworld mesh:
        // `remove_cloud_decks` drops all three deck ids and their
        // per-deck mesh caches.
        self.remove_cloud_decks();
    }

    /// The dimension the local player is in (`minecraft:overworld`,
    /// `minecraft:the_nether`, `minecraft:the_end`, or a modded id) — the key
    /// `ClaimsUiState` scopes its per-dimension cell set by.
    pub fn current_dimension_id(&self) -> String {
        self.world.dimension.name.clone()
    }
}
