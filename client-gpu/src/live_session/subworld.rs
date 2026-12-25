// SPDX-License-Identifier: LGPL-3.0-or-later
//! Portal/sub-world mirror and contraption transforms.

use super::*;

pub(in crate::live_session) type PortalSubworldKey = (u64, Option<u32>);

pub(in crate::live_session) type PortalMirrorKey = (u64, u32);

/// SW6D hull facts the render bank itself does not retain: the wire pose is a
/// center-of-mass rigid body, while the bank transform is the pivot-adjusted
/// model origin. Portal evaluation needs the former, so the session carries it
/// beside the render entries instead of re-deriving mass data from pixels or
/// mesh heuristics.
#[derive(Clone, Copy, Debug, Default)]
pub(in crate::live_session) struct SubWorldPortalBodyFacts {
    /// Center-of-mass pivot in the hull's original voxel coordinates.
    pub(in crate::live_session) pivot: [f64; 3],
    /// Body-frame half extents measured from the hull voxels exactly like the
    /// server bridge does. `None` means the wire has not carried a hull yet.
    pub(in crate::live_session) half_extents: Option<[f64; 3]>,
    pub(in crate::live_session) vel: [f64; 3],
    pub(in crate::live_session) omega: [f64; 3],
}

/// Render-thread rigid-body snapshot for one sub-world. `center_local` is the
/// model-space point that must land on the rigid body's center of mass: the
/// SW6D pivot for network hulls, or the mesh-bounds centre for client-local
/// geometry that has no wire pivot.
#[derive(Clone, Copy, Debug)]
pub(in crate::live_session) struct PortalBodySnapshot {
    pub(in crate::live_session) key: PortalSubworldKey,
    pub(in crate::live_session) id: u64,
    pub(in crate::live_session) dim: i32,
    pub(in crate::live_session) revision: u64,
    pub(in crate::live_session) transform: SubWorldTransform,
    pub(in crate::live_session) center_local: [f64; 3],
    pub(in crate::live_session) half_extents: [f64; 3],
    pub(in crate::live_session) vel: [f64; 3],
    pub(in crate::live_session) omega: [f64; 3],
}

impl PortalBodySnapshot {
    pub(in crate::live_session) fn render_scale(&self) -> f64 {
        if self.transform.scale.is_finite() && self.transform.scale > 0.0 {
            f64::from(self.transform.scale)
        } else {
            1.0
        }
    }

    pub(in crate::live_session) fn rigid_pose(&self) -> Option<RigidBodyPose> {
        let scale = self.render_scale();
        let quat = self.transform.normalized_quaternion().map(f64::from);
        let scaled_center = self.center_local.map(|component| component * scale);
        let rotated = portal_quaternion_apply(quat, scaled_center)?;
        let pos =
            std::array::from_fn(|axis| f64::from(self.transform.position[axis]) + rotated[axis]);
        if !pos.iter().all(|component| component.is_finite()) {
            return None;
        }
        Some(RigidBodyPose {
            dim: self.dim,
            pos,
            vel: self.vel,
            omega: self.omega,
            quat,
            half_extents: self.half_extents.map(|component| component * scale),
        })
    }

    /// The render transform of the mirrored half. `RigidBodyPose::transfer`
    /// scales the body half extents by the gate ratio; comparing them with the
    /// source pose recovers that scalar without a second copy of the gate
    /// table, and the mesh-space pivot is scaled with the model matrix.
    pub(in crate::live_session) fn mirror_transform(
        &self,
        source_pose: &RigidBodyPose,
        mirror_pose: &RigidBodyPose,
    ) -> Option<SubWorldTransform> {
        let mut ratio_sum = 0.0;
        let mut ratio_count = 0.0;
        for axis in 0..3 {
            let source = source_pose.half_extents[axis];
            let mirror = mirror_pose.half_extents[axis];
            if source.is_finite() && source > 0.0 && mirror.is_finite() && mirror > 0.0 {
                ratio_sum += mirror / source;
                ratio_count += 1.0;
            }
        }
        if ratio_count == 0.0 {
            return None;
        }
        let scale = (ratio_sum / ratio_count) * self.render_scale();
        if !scale.is_finite() || scale <= 0.0 || !(scale as f32).is_finite() {
            return None;
        }
        let rotated = portal_quaternion_apply(
            mirror_pose.quat,
            self.center_local.map(|component| component * scale),
        )?;
        let position64 = std::array::from_fn(|axis| mirror_pose.pos[axis] - rotated[axis]);
        if !position64
            .iter()
            .all(|component| component.is_finite() && (*component as f32).is_finite())
        {
            return None;
        }
        Some(SubWorldTransform {
            position: position64.map(|component| component as f32),
            quaternion: mirror_pose.quat.map(|component| component as f32),
            scale: scale as f32,
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub(in crate::live_session) struct PortalMirrorSpec {
    pub(in crate::live_session) source_key: PortalSubworldKey,
    pub(in crate::live_session) transform: SubWorldTransform,
    pub(in crate::live_session) clip_keep: [f32; 4],
    pub(in crate::live_session) revision: u64,
}

pub(in crate::live_session) fn portal_clip_keep(
    clip: mod_offload::portal_link::HalfSpaceClip,
) -> [f32; 4] {
    portal_half_space_clip_plane(
        clip.plane_point.map(|component| component as f32),
        clip.keep_normal.map(|component| component as f32),
    )
}

/// Half extents of a voxel hull measured from its center-of-mass pivot. Each
/// cell spans `[cell, cell + 1]`; this is the same body contract the server's
/// Aeronautics bridge evaluates, so client clipping classifies the hull it
/// actually received rather than a render-only approximation.
pub(in crate::live_session) fn sw6d_portal_half_extents(
    voxels: &[([i16; 3], u32)],
    pivot: [f64; 3],
) -> [f64; 3] {
    let mut half = [0.5f64; 3];
    for (cell, _) in voxels {
        for axis in 0..3 {
            let low = f64::from(cell[axis]) - pivot[axis];
            half[axis] = half[axis].max(low.abs()).max((low + 1.0).abs());
        }
    }
    half
}

pub(in crate::live_session) fn mesh_bounds_center_and_half(
    vertices: &[TerrainVertex],
) -> Option<([f64; 3], [f64; 3])> {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    let mut any = false;
    for vertex in vertices {
        if !vertex
            .position
            .iter()
            .all(|component| component.is_finite())
        {
            continue;
        }
        any = true;
        for axis in 0..3 {
            let value = f64::from(vertex.position[axis]);
            min[axis] = min[axis].min(value);
            max[axis] = max[axis].max(value);
        }
    }
    if !any {
        return None;
    }
    let center = std::array::from_fn(|axis| (min[axis] + max[axis]) * 0.5);
    // A flat render mesh still belongs to an infinitesimally thin visual
    // surface. Keep the fallback strictly positive because the portal kernel
    // fail-closes zero extents; the small value only admits client-local flat
    // geometry, while network hulls use their authoritative voxel facts.
    let half = std::array::from_fn(|axis| ((max[axis] - min[axis]) * 0.5).max(1.0e-3));
    Some((center, half))
}

pub(in crate::live_session) fn subworld_key_for_entry(
    entry: &SubWorldRenderEntry,
) -> PortalSubworldKey {
    match entry.owner {
        SubworldOwner::Local => (entry.id, None),
        SubworldOwner::Network { dim_id, .. } => (entry.id, Some(dim_id)),
    }
}

pub(in crate::live_session) fn subworld_entry_for_key(
    bank: &SubWorldRenderBank,
    wanted: PortalSubworldKey,
) -> Option<&SubWorldRenderEntry> {
    bank.entries()
        .find(|entry| subworld_key_for_entry(entry) == wanted)
}

/// Mirror of `SubWorldRenderBank::find_key`'s removal preference. The scoped
/// removal below needs to know which same-id entry the bank's legacy unscoped
/// `remove` will drop so it can preserve non-target dimensions.
pub(in crate::live_session) fn subworld_remove_candidate_key(
    bank: &SubWorldRenderBank,
    id: u64,
) -> Option<PortalSubworldKey> {
    if bank
        .entries()
        .any(|entry| subworld_key_for_entry(entry) == (id, None))
    {
        return Some((id, None));
    }
    if bank
        .entries()
        .any(|entry| subworld_key_for_entry(entry) == (id, Some(0)))
    {
        return Some((id, Some(0)));
    }
    bank.entries()
        .filter_map(|entry| {
            let key = subworld_key_for_entry(entry);
            (key.0 == id).then_some(key)
        })
        .min()
}

impl LiveSession {
    /// The sub-world the latest SW6D snapshot flags as player-controlled,
    /// while its render entry is still live — the helm target
    /// [`Self::send_subworld_helm`] commands should address.
    pub fn player_subworld(&self) -> Option<u64> {
        self.player_subworld_id
            .filter(|id| self.subworlds.get(*id).is_some())
    }

    /// Queue one 6-DOF subworld helm command for the connection worker.
    /// Returns false when the bounded worker queue cannot accept it.
    pub fn send_subworld_helm(&self, cmd: &SubWorldHelmCmd) -> bool {
        self.send_cmd(WorkerCommand::SendCustomPayload {
            channel: SUBWORLD_HELM_CHANNEL.to_owned(),
            payload: encode_helm_cmd(cmd),
        })
    }

    /// Decode and install one `PLK1` portal-link table. The decode is
    /// fail-closed and atomic: malformed bytes leave the previously accepted
    /// table untouched, while a valid empty table explicitly clears every
    /// portal effect. Returns the number of live gates.
    pub fn apply_portal_links_payload(&mut self, bytes: &[u8]) -> Result<usize, PortalLinkError> {
        let table = PortalLinkTable::decode(bytes)?;
        let len = table.len();
        self.portal_links = table;
        self.refresh_portal_straddling_entries();
        Ok(len)
    }

    /// The currently accepted portal gate table. Empty is both the vanilla
    /// default and the state after a valid empty `PLK1` frame.
    pub fn portal_link_table(&self) -> &PortalLinkTable {
        &self.portal_links
    }

    /// Carry the rigid-body facts one SW6D frame transports beside the render
    /// bank. Baselines/spawns carry hull voxels and therefore own the extents;
    /// pose deltas refresh motion and pivot without inventing a hull.
    pub(in crate::live_session) fn note_subworld_portal_body_facts(
        &mut self,
        frame: &megu_proto::subworld_wire::SubworldSyncFrame,
    ) {
        for record in &frame.records {
            let key = (record.subworld_id, record.dimension_id);
            if frame.mode == megu_proto::subworld_wire::SubworldFrameMode::Despawn {
                self.subworld_portal_bodies.remove(&key);
                continue;
            }
            let existing = self.subworlds.get_network(key.0, key.1);
            let existing_revision = existing.and_then(|entry| match entry.owner {
                SubworldOwner::Network { revision, .. } => Some(revision),
                SubworldOwner::Local => None,
            });
            if existing_revision.is_some_and(|revision| revision > record.revision)
                || (frame.mode == megu_proto::subworld_wire::SubworldFrameMode::Pose
                    && existing.is_none())
            {
                // Mirror the bank's revision/pose-only admission rules: a
                // rejected packet must not move the portal body facts forward.
                continue;
            }
            let mut facts = self
                .subworld_portal_bodies
                .get(&key)
                .copied()
                .unwrap_or_default();
            facts.pivot = record.pivot.map(f64::from);
            facts.vel = record.vel.map(f64::from);
            facts.omega = record.ang_vel.map(f64::from);
            if !record.voxels.is_empty() {
                facts.half_extents = Some(sw6d_portal_half_extents(&record.voxels, facts.pivot));
            }
            self.subworld_portal_bodies.insert(key, facts);
        }
    }

    /// Drop rigid-body facts whose network entry disappeared through baseline
    /// reconciliation or a despawn. Facts are keyed exactly like network-owned
    /// render entries, so same-id hulls in two dimensions stay independent.
    pub(in crate::live_session) fn prune_subworld_portal_body_facts(&mut self) {
        let subworlds = &self.subworlds;
        self.subworld_portal_bodies
            .retain(|&(id, dim), _| subworlds.get_network(id, dim).is_some());
    }

    /// The raw `DimId` slot the viewer currently renders, in the same
    /// numeric space SW6D records and PLK1 gate dimensions use. Vanilla
    /// dimension names map to slots 0/1/2 directly; custom dimensions take
    /// theirs from the accepted record stream because `legacy_dimension_id`
    /// parks them in the `0x8000_0000` hash namespace — a different
    /// numbering that never matches a gate or record dimension.
    pub(in crate::live_session) fn subworld_view_dim_raw(&self) -> Option<u32> {
        let legacy = legacy_dimension_id(&self.world.dimension.name);
        if legacy <= 2 {
            Some(legacy)
        } else {
            self.last_sw6d_record_dim
        }
    }

    /// Snapshot the currently renderable sub-worlds in rigid-body form.
    /// Network hulls use their SW6D center-of-mass pivot and voxel-derived
    /// extents; client-local entries fall back to mesh bounds, and that use is
    /// counted instead of being silent.
    pub(in crate::live_session) fn portal_body_snapshots(
        &self,
    ) -> (Vec<PortalBodySnapshot>, usize) {
        let viewer_dim = self
            .subworld_view_dim_raw()
            .and_then(|dim| i32::try_from(dim).ok());
        let mut fallback_count = 0usize;
        let mut snapshots = Vec::new();
        for entry in self.subworlds.entries() {
            if entry.vertices.is_empty() || entry.indices.is_empty() {
                continue;
            }
            let key = subworld_key_for_entry(entry);
            if key
                .1
                .is_some_and(|dim| self.portal_mirror_keys.contains(&(key.0, dim)))
            {
                // A mirrored half is render evidence derived from its source
                // body, not independent authority. Evaluating it again would
                // mirror the mirror back across the same gate every frame.
                continue;
            }
            let (dim, network_dim, revision) = match entry.owner {
                SubworldOwner::Local => {
                    let Some(dim) = viewer_dim else {
                        continue;
                    };
                    (dim, None, 0)
                }
                SubworldOwner::Network { dim_id, revision } => {
                    let Ok(dim) = i32::try_from(dim_id) else {
                        continue;
                    };
                    (dim, Some(dim_id), revision)
                }
            };
            let facts =
                network_dim.and_then(|dim_id| self.subworld_portal_bodies.get(&(entry.id, dim_id)));
            let mesh_fallback = mesh_bounds_center_and_half(&entry.vertices);
            let (center_local, half_extents, vel, omega, used_fallback) = match facts {
                Some(facts) => {
                    let pivot_mesh = std::array::from_fn(|axis| {
                        facts.pivot[axis] - f64::from(entry.voxel_origin[axis])
                    });
                    if let Some(half_extents) = facts.half_extents {
                        (pivot_mesh, half_extents, facts.vel, facts.omega, false)
                    } else if let Some((center, half)) = mesh_fallback {
                        (center, half, facts.vel, facts.omega, true)
                    } else {
                        continue;
                    }
                }
                None => {
                    if let Some((center, half)) = mesh_fallback {
                        (center, half, [0.0; 3], [0.0; 3], true)
                    } else {
                        continue;
                    }
                }
            };
            if used_fallback {
                fallback_count = fallback_count.saturating_add(1);
            }
            snapshots.push(PortalBodySnapshot {
                key,
                id: entry.id,
                dim,
                revision,
                transform: entry.transform,
                center_local,
                half_extents,
                vel,
                omega,
            });
        }
        (snapshots, fallback_count)
    }

    /// Remove precisely the network entry `(id, dim)` despite the bank's
    /// legacy id-only removal API. Same-id entries in front of the target in
    /// that API's lookup order are detached and reinserted unchanged inside
    /// the same call, so no frame can observe the intermediate state.
    pub(in crate::live_session) fn remove_network_subworld_scoped(
        &mut self,
        id: u64,
        dim: u32,
    ) -> bool {
        let target = (id, Some(dim));
        if subworld_entry_for_key(&self.subworlds, target).is_none() {
            return false;
        }
        let mut preserved = Vec::new();
        let mut removed = false;
        while let Some(candidate) = subworld_remove_candidate_key(&self.subworlds, id) {
            let Some(entry) = subworld_entry_for_key(&self.subworlds, candidate).cloned() else {
                break;
            };
            if !self.subworlds.remove(id) {
                break;
            }
            if candidate == target {
                removed = true;
                break;
            }
            preserved.push(entry);
        }
        for entry in preserved {
            self.subworlds.upsert(entry);
        }
        removed
    }

    /// Re-resolve portal straddles for the current render poses. The session
    /// only receives authoritative SW6D hulls for the viewer's dimension, so
    /// the other half of a straddling hull must exist as a synthesized,
    /// dimension-scoped mirror entry for portal destination rendering. The
    /// mirror is updated in place while the straddle persists and removed
    /// precisely when it ends; a real network entry at the same key always
    /// wins over synthesis.
    pub(in crate::live_session) fn refresh_portal_straddling_entries(&mut self) {
        if self.portal_links.is_empty()
            && self.portal_mirror_keys.is_empty()
            && self.portal_clipped_keys.is_empty()
        {
            self.portal_body_geometry_fallbacks = 0;
            return;
        }

        let previous_clips = std::mem::take(&mut self.portal_clipped_keys);
        if !previous_clips.is_empty() {
            for (key, entry) in self.subworlds.keyed_entries_mut() {
                if previous_clips.contains(&key) {
                    entry.clip_keep = PORTAL_CLIP_DISABLED;
                }
            }
        }

        let mut clip_assignments: BTreeMap<PortalSubworldKey, [f32; 4]> = BTreeMap::new();
        let mut mirror_specs: BTreeMap<PortalMirrorKey, PortalMirrorSpec> = BTreeMap::new();
        self.portal_body_geometry_fallbacks = 0;
        if !self.portal_links.is_empty() {
            let (snapshots, fallbacks) = self.portal_body_snapshots();
            self.portal_body_geometry_fallbacks = fallbacks;
            for snapshot in snapshots {
                let Some(pose) = snapshot.rigid_pose() else {
                    continue;
                };
                if let BodyCrossingOutcome::Straddling {
                    primary_clip,
                    mirror_dim,
                    mirror_pose,
                    mirror_clip,
                    ..
                } = self
                    .portal_links
                    .evaluate_body_crossing(&pose, DEFAULT_CROSSING_HYSTERESIS)
                {
                    clip_assignments.insert(snapshot.key, portal_clip_keep(primary_clip));
                    if let Ok(mirror_dim_u32) = u32::try_from(mirror_dim) {
                        if let Some(transform) = snapshot.mirror_transform(&pose, &mirror_pose) {
                            let mirror_key = (snapshot.id, mirror_dim_u32);
                            mirror_specs.insert(
                                mirror_key,
                                PortalMirrorSpec {
                                    source_key: snapshot.key,
                                    transform,
                                    clip_keep: portal_clip_keep(mirror_clip),
                                    revision: snapshot.revision,
                                },
                            );
                            // The mirror clip is deliberately NOT written to
                            // `clip_assignments`: that map applies to every
                            // entry at the key, and an authoritative network
                            // hull may already occupy `(id, mirror_dim)`. A
                            // non-straddling hull there would be clipped out
                            // of existence. Synthetic mirrors receive the same
                            // clip through `spec.clip_keep` on both the update
                            // and creation paths below; an authoritative hull
                            // straddling the arrival gate produces its own
                            // identical primary clip through its own snapshot.
                        }
                    }
                }
            }
        }

        // Mirrors absent from the new classification are stale. Removal is
        // scoped: the source-side same-id hull must never be sacrificed to
        // the bank's legacy unscoped `remove` API.
        let stale: Vec<PortalMirrorKey> = self
            .portal_mirror_keys
            .iter()
            .copied()
            .filter(|key| !mirror_specs.contains_key(key))
            .collect();
        for (id, dim) in stale {
            self.remove_network_subworld_scoped(id, dim);
        }

        // Apply clips and refresh already-resident synthetic mirrors. An
        // entry that exists but is not tracked as synthetic is authoritative
        // network state: it keeps its own pose and its own clip evaluation
        // and is never touched by a mirror spec.
        let mut next_mirror_keys = BTreeSet::new();
        let mut next_clipped_keys = BTreeSet::new();
        for (key, entry) in self.subworlds.keyed_entries_mut() {
            if let Some(clip_keep) = clip_assignments.get(&key) {
                entry.clip_keep = *clip_keep;
                next_clipped_keys.insert(key);
            }
            if let Some(dim) = key.1 {
                let mirror_key = (key.0, dim);
                if self.portal_mirror_keys.contains(&mirror_key) {
                    if let Some(spec) = mirror_specs.get(&mirror_key) {
                        entry.owner = SubworldOwner::Network {
                            dim_id: dim,
                            revision: spec.revision,
                        };
                        entry.transform = spec.transform;
                        entry.prev_transform = spec.transform;
                        entry.clip_keep = spec.clip_keep;
                        next_mirror_keys.insert(mirror_key);
                        next_clipped_keys.insert(key);
                    }
                }
            }
        }
        self.portal_clipped_keys = next_clipped_keys;

        // Newly straddling hulls clone their source geometry once. Geometry
        // remains shared by value in the CPU bank but is not re-uploaded as
        // dirty merely because the pose changes; the GPU cache keys the copy
        // by `(id, mirror_dim)` like any other dimension-scoped entry.
        for (&mirror_key, spec) in &mirror_specs {
            let key = (mirror_key.0, Some(mirror_key.1));
            if subworld_entry_for_key(&self.subworlds, key).is_some() {
                continue;
            }
            let Some(mut mirror) =
                subworld_entry_for_key(&self.subworlds, spec.source_key).cloned()
            else {
                continue;
            };
            mirror.owner = SubworldOwner::Network {
                dim_id: mirror_key.1,
                revision: spec.revision,
            };
            mirror.transform = spec.transform;
            mirror.prev_transform = spec.transform;
            mirror.clip_keep = spec.clip_keep;
            self.subworlds.upsert(mirror);
            self.portal_clipped_keys.insert(key);
            next_mirror_keys.insert(mirror_key);
        }
        self.portal_mirror_keys = next_mirror_keys;
    }

    /// Register or replace a live 6-DOF contraption / airship sub-world.
    /// The mesh uploads once on the next `sync_subworlds`; re-upserting
    /// identical geometry refreshes the transform only, so an existing
    /// entry's GPU buffers stay resident.
    pub fn upsert_live_contraption_subworld(
        &mut self,
        contraption_id: u64,
        transform: SubWorldTransform,
        vertices: Vec<TerrainVertex>,
        indices: Vec<u32>,
    ) {
        match self.subworlds.get(contraption_id) {
            Some(existing) if existing.vertices == vertices && existing.indices == indices => {
                self.set_live_contraption_transform(contraption_id, transform);
            }
            Some(_) => {
                self.subworlds
                    .set_geometry(contraption_id, vertices, indices);
                self.set_live_contraption_transform(contraption_id, transform);
            }
            None => self.subworlds.upsert(SubWorldRenderEntry::new(
                contraption_id,
                transform,
                vertices,
                indices,
            )),
        }
    }

    /// Pose-only contraption update with tick-endpoint tracking. Ordinary
    /// motion preserves `prev_transform` for high-Hz interpolation; jumps
    /// over 32 blocks snap both endpoints so teleports never smear across
    /// the world. `false` for an unknown `contraption_id`.
    pub fn set_live_contraption_transform(
        &mut self,
        contraption_id: u64,
        transform: SubWorldTransform,
    ) -> bool {
        let teleport = self
            .subworlds
            .get(contraption_id)
            .map(|entry| transform_position_jump(entry.transform, transform))
            .unwrap_or(false);
        if teleport {
            self.subworlds.snap_transform(contraption_id, transform)
        } else {
            self.subworlds.set_transform(contraption_id, transform)
        }
    }

    /// Pose-only contraption update: writes the new 64-byte model
    /// transform for the next composed frame without touching geometry.
    /// `false` for an unknown `contraption_id`.
    pub fn update_contraption_pose(
        &mut self,
        contraption_id: u64,
        transform: SubWorldTransform,
    ) -> bool {
        self.set_live_contraption_transform(contraption_id, transform)
    }

    /// High-display-rate transform for a live contraption, interpolated
    /// between the tick endpoints retained by `set_live_contraption_transform`.
    pub fn live_contraption_interpolated_transform(
        &self,
        contraption_id: u64,
        alpha: f32,
    ) -> Option<SubWorldTransform> {
        self.subworlds.interpolated_transform(contraption_id, alpha)
    }

    /// Drain queued `megu:portal_seamless_v1` (`MSP1`) channel payloads in
    /// arrival order; the window forwards each raw frame into the
    /// seamless dimension-transfer state machine.
    pub fn drain_seamless_portal_frames(&mut self) -> Vec<Vec<u8>> {
        self.seamless_portal_frames.drain(..).collect()
    }
}
