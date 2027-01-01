// SPDX-License-Identifier: LGPL-3.0-or-later
//! Kinetic (Create-style) template registry and live part sync.

use super::*;

/// One registered Create-style kinetic part (shaft / cog / belt) resolved
/// to a [`InstancedPartRecord`] each [`LiveSession::sync_kinetic_network_rpm`].
/// The rotation phase advances analytically — `theta = phase0 + omega * t`
/// with `omega = network_rpm * ratio * TAU/60` — so the shared template
/// mesh is never rebuilt on the CPU; only the 48-byte instance record
/// changes.
#[derive(Clone, Debug, PartialEq)]
pub struct KineticPartSpec {
    /// Shared mesh template id the part's [`InstancedPartBatch`] batches
    /// under (see [`LiveSession::register_kinetic_template`]).
    pub mesh_kind: u32,
    /// Instance origin in the batch's model space (blocks).
    pub position: [f32; 3],
    /// Unit rotation axis in model space (`x`/`y`/`z` cardinals for
    /// shafts; arbitrary axes decompose through the same math).
    pub axis: [f32; 3],
    /// Speed ratio against the shared network RPM — gear reductions and
    /// sign flips (counter-rotating cog pairs) live here.
    pub ratio: f32,
    /// Phase offset in radians at network time `t = 0`.
    pub phase0: f32,
    /// Uniform model-space scale.
    pub scale: f32,
    /// Packed block|sky light nibbles for the instance record.
    pub packed_light: u32,
    /// RGBA instance tint, one byte per channel (R in bits 0..8).
    pub tint_rgba: u32,
    /// Sub-world slot the instance draws into; `0` is the static world.
    pub subworld_id: u32,
}

impl KineticPartSpec {
    /// A unit-ratio shaft spinning about `axis` at `position`.
    pub fn shaft(mesh_kind: u32, position: [f32; 3], axis: [f32; 3]) -> Self {
        Self {
            mesh_kind,
            position,
            axis,
            ratio: 1.0,
            phase0: 0.0,
            scale: 1.0,
            packed_light: 0xf0,
            tint_rgba: 0xffff_ffff,
            subworld_id: 0,
        }
    }
}

/// Create kinetic block families that get their own procedural 3D
/// template instead of the generic rotor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::live_session) enum KineticMeshFamily {
    /// `create:shaft` — narrow 4×16×4 axle rod.
    Shaft,
    /// `create:cogwheel` — axle plus toothed gear rim and spokes.
    Cogwheel,
    /// `create:large_cogwheel` — wider 24-unit toothed ring and spokes.
    LargeCogwheel,
    /// `create:water_wheel` — hub plus eight radial wooden paddles.
    WaterWheel,
    /// `create:large_water_wheel` — same paddled build at a wider reach.
    LargeWaterWheel,
    /// `create:mechanical_press` — axle, piston shaft and head plate.
    MechanicalPress,
    /// Unknown Create addon kinetic blocks — clean shaft+hub rotor.
    GenericRotor,
}

impl KineticMeshFamily {
    /// Map a block name (`create:shaft`, optionally `[state]`-suffixed)
    /// to its template family; unknown names fall back to the rotor.
    pub(in crate::live_session) fn from_block_name(name: &str) -> Self {
        let tail = name.rsplit(':').next().unwrap_or(name);
        let base = tail.split('[').next().unwrap_or(tail);
        match base {
            "shaft" => Self::Shaft,
            "cogwheel" => Self::Cogwheel,
            "large_cogwheel" => Self::LargeCogwheel,
            "water_wheel" => Self::WaterWheel,
            "large_water_wheel" => Self::LargeWaterWheel,
            "mechanical_press" => Self::MechanicalPress,
            _ => Self::GenericRotor,
        }
    }

    /// Stable family index folded into the template `mesh_kind`.
    pub(in crate::live_session) fn index(self) -> u32 {
        match self {
            Self::Shaft => 0,
            Self::Cogwheel => 1,
            Self::LargeCogwheel => 2,
            Self::WaterWheel => 3,
            Self::LargeWaterWheel => 4,
            Self::MechanicalPress => 5,
            Self::GenericRotor => 6,
        }
    }

    /// Stable label for the observable fallback log line.
    pub(in crate::live_session) fn label(self) -> &'static str {
        match self {
            Self::Shaft => "shaft",
            Self::Cogwheel => "cogwheel",
            Self::LargeCogwheel => "large_cogwheel",
            Self::WaterWheel => "water_wheel",
            Self::LargeWaterWheel => "large_water_wheel",
            Self::MechanicalPress => "mechanical_press",
            Self::GenericRotor => "generic_rotor",
        }
    }
}

/// First `mesh_kind` handed to a JAR-baked kinetic template.
///
/// The procedural families own `family.index() * 4 + axis slot`, i.e.
/// `0..=26`, so the allocator starts above that whole range: a JAR template and
/// a fallback family template can never share a resident batch.
pub(in crate::live_session) const KINETIC_FIRST_JAR_MESH_KIND: u32 = 32;

/// Dominant cardinal the part spins around — the axis the template is
/// reoriented onto after being authored along +Y.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::live_session) enum KineticAxis {
    X,
    Y,
    Z,
}

impl KineticAxis {
    pub(in crate::live_session) fn dominant(axis: [f32; 3]) -> Self {
        if axis[0].abs() > axis[1].abs() && axis[0].abs() > axis[2].abs() {
            Self::X
        } else if axis[2].abs() > axis[1].abs() {
            Self::Z
        } else {
            Self::Y
        }
    }

    /// Axis slot folded into the `mesh_kind` (`family * 4 + slot`) so a
    /// shaft along X and the same shaft along Z keep separate templates.
    pub(in crate::live_session) fn slot(self) -> u32 {
        match self {
            Self::X => 0,
            Self::Y => 1,
            Self::Z => 2,
        }
    }
}

/// One pixel of Create's 16px-per-block model space, in blocks.
pub(in crate::live_session) const KPX: f32 = 1.0 / 16.0;

/// Andesite-alloy metal tone used by shafts, cogs and press parts.
pub(in crate::live_session) const KINETIC_METAL: [f32; 3] = [0.55, 0.52, 0.48];

/// Darker steel tone for piston shafts and press heads.
pub(in crate::live_session) const KINETIC_DARK_METAL: [f32; 3] = [0.38, 0.36, 0.40];

/// Spruce-plank wood tone for water-wheel paddles and hubs.
pub(in crate::live_session) const KINETIC_WOOD: [f32; 3] = [0.56, 0.40, 0.22];

/// Append an axis-aligned box (pixel units, pivot-centered) rotated
/// `yaw` radians about +Y to a template under construction.
pub(in crate::live_session) fn kinetic_push_box(
    vertices: &mut Vec<TerrainVertex>,
    indices: &mut Vec<u32>,
    min: [f32; 3],
    max: [f32; 3],
    yaw: f32,
    albedo: [f32; 3],
) {
    let (mut part_vertices, part_indices) = box_mesh(
        [min[0] * KPX, min[1] * KPX, min[2] * KPX],
        [max[0] * KPX, max[1] * KPX, max[2] * KPX],
        albedo,
    );
    if yaw != 0.0 {
        let (sin, cos) = yaw.sin_cos();
        for vertex in &mut part_vertices {
            let [x, y, z] = vertex.position;
            vertex.position = [x * cos + z * sin, y, z * cos - x * sin];
            let [nx, ny, nz] = vertex.normal();
            vertex.set_normal([nx * cos + nz * sin, ny, nz * cos - nx * sin]);
        }
    }
    let base = vertices.len() as u32;
    vertices.extend(part_vertices);
    indices.extend(part_indices.into_iter().map(|index| index + base));
}

/// Reorient a canonical (+Y-axis) template so its spin axis lands on
/// `axis`: +Y maps onto +X or +Z while the pivot stays at the origin.
pub(in crate::live_session) fn kinetic_orient_to_axis(
    vertices: &mut [TerrainVertex],
    axis: KineticAxis,
) {
    let orient: fn([f32; 3]) -> [f32; 3] = match axis {
        KineticAxis::Y => return,
        // Rotation -90° about Z sends +Y to +X.
        KineticAxis::X => |[x, y, z]| [y, -x, z],
        // Rotation +90° about X sends +Y to +Z.
        KineticAxis::Z => |[x, y, z]| [x, -z, y],
    };
    for vertex in vertices {
        vertex.position = orient(vertex.position);
        vertex.set_normal(orient(vertex.normal()));
    }
}

/// Procedural 3D template for one Create kinetic family, authored
/// pivot-centered (block center = origin) along the +Y spin axis and
/// then reoriented onto `axis`. Sizes follow Create's 16px-per-block
/// model space: a `4×16×4` shaft is a ¼-block rod spanning the block.
pub(in crate::live_session) fn kinetic_template(
    family: KineticMeshFamily,
    axis: KineticAxis,
) -> (Vec<TerrainVertex>, Vec<u32>) {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    // The narrow 4×16×4 axle rod every family shares.
    kinetic_push_box(
        &mut vertices,
        &mut indices,
        [-2.0, -8.0, -2.0],
        [2.0, 8.0, 2.0],
        0.0,
        KINETIC_METAL,
    );
    match family {
        KineticMeshFamily::Shaft => {}
        KineticMeshFamily::Cogwheel | KineticMeshFamily::LargeCogwheel => {
            let (steps, rim, tooth) = if family == KineticMeshFamily::Cogwheel {
                (8_u32, 5.5_f32, 8.0_f32)
            } else {
                (12_u32, 9.5_f32, 12.0_f32)
            };
            for step in 0..steps {
                let yaw = step as f32 * std::f32::consts::TAU / steps as f32;
                // Rim segment hugging the wheel's circumference.
                kinetic_push_box(
                    &mut vertices,
                    &mut indices,
                    [rim - 1.5, -1.0, -2.0],
                    [rim + 1.5, 1.0, 2.0],
                    yaw,
                    KINETIC_METAL,
                );
                // Tooth protruding past the rim face.
                kinetic_push_box(
                    &mut vertices,
                    &mut indices,
                    [tooth - 1.5, -1.5, -1.0],
                    [tooth + 1.5, 1.5, 1.0],
                    yaw,
                    KINETIC_METAL,
                );
            }
            // Four spokes tying the axle to the rim.
            for step in 0..4 {
                let yaw = step as f32 * std::f32::consts::FRAC_PI_2;
                kinetic_push_box(
                    &mut vertices,
                    &mut indices,
                    [1.0, -0.75, -0.75],
                    [rim - 0.5, 0.75, 0.75],
                    yaw,
                    KINETIC_METAL,
                );
            }
        }
        KineticMeshFamily::WaterWheel | KineticMeshFamily::LargeWaterWheel => {
            let (reach, half_width) = if family == KineticMeshFamily::WaterWheel {
                (7.5_f32, 2.0_f32)
            } else {
                (13.5, 3.0)
            };
            // Squared hub the paddles bolt onto.
            kinetic_push_box(
                &mut vertices,
                &mut indices,
                [-3.0, -2.0, -3.0],
                [3.0, 2.0, 3.0],
                0.0,
                KINETIC_WOOD,
            );
            for step in 0..8 {
                let yaw = step as f32 * std::f32::consts::FRAC_PI_4;
                kinetic_push_box(
                    &mut vertices,
                    &mut indices,
                    [2.5, -0.75, -half_width],
                    [reach, 0.75, half_width],
                    yaw,
                    KINETIC_WOOD,
                );
            }
        }
        KineticMeshFamily::MechanicalPress => {
            // Vertical piston shaft below the spinning axle.
            kinetic_push_box(
                &mut vertices,
                &mut indices,
                [-1.5, -6.0, -1.5],
                [1.5, -2.0, 1.5],
                0.0,
                KINETIC_DARK_METAL,
            );
            // Press head plate at the block's bottom face.
            kinetic_push_box(
                &mut vertices,
                &mut indices,
                [-5.0, -8.0, -5.0],
                [5.0, -6.0, 5.0],
                0.0,
                KINETIC_DARK_METAL,
            );
        }
        KineticMeshFamily::GenericRotor => {
            // Squared hub plus a single marker blade so rotation reads.
            kinetic_push_box(
                &mut vertices,
                &mut indices,
                [-3.0, -2.0, -3.0],
                [3.0, 2.0, 3.0],
                0.0,
                KINETIC_METAL,
            );
            kinetic_push_box(
                &mut vertices,
                &mut indices,
                [2.0, -0.75, -0.5],
                [6.0, 0.75, 0.5],
                0.0,
                KINETIC_METAL,
            );
        }
    }
    kinetic_orient_to_axis(&mut vertices, axis);
    (vertices, indices)
}

/// One packed-atlas sprite index for `name`, numbered exactly like
/// `GpuRenderer::upload_block_atlas`: the sprite's position in the packed
/// placements map. The lookup table is built from that same map
/// ([`LiveSession::attach_block_model_catalog`]), and the name fallbacks mirror
/// [`sprite_placement`] so a `namespace:path` id and a bare path resolve to the
/// same rect.
pub(in crate::live_session) fn kinetic_sprite_index(
    lookup: &BTreeMap<String, u32>,
    name: &str,
) -> Option<u32> {
    if let Some(index) = lookup.get(name) {
        return Some(*index);
    }
    if let Some((_, path)) = name.split_once(':') {
        if let Some(index) = lookup.get(path) {
            return Some(*index);
        }
    }
    lookup.get(&format!("minecraft:{name}")).copied()
}

/// The mod JAR's own baked block model, as a pivot-centred rotating template.
///
/// Vanilla owner: the animated block entity draws the *block's* baked
/// `BlockStateModel` (`BlockEntityRenderer` reads
/// `Minecraft.getInstance().getBlockRenderer().getBlockModel(state)`) and applies
/// its animation transform on top — the model is never replaced by a renderer
/// family. Megu owner: this function, which reuses the block-model pipeline the
/// section mesher already loaded (`VanillaBlockModelCatalog`'s blockstate/model
/// stack, i.e. the vanilla JAR, every `mods/*.jar` and the resource packs) and
/// `bake_state_quads_at`'s per-state quad selection.
///
/// Differences from the section-mesh path, both required by the instanced
/// template contract:
///
/// * positions are shifted by the block centre (`-0.5` on every axis) because a
///   [`InstancedPartRecord`] rotates its template about its own origin and the
///   instance origin is `pos + 0.5`;
/// * UVs are normalised out of the model baker's 0..16 texel space into the
///   sprite's own `0..1` window, which the vertex shader maps through the
///   `atlas_index` rect.
///
/// `None` means "this block has no loaded JAR geometry" (no blockstate, no model
/// document, or a texture that never reached the packed atlas) — the only case
/// the procedural [`kinetic_template`] family may serve, and it is counted and
/// logged there. `tintindex` biome tint is not applied: the instance record has
/// no biome lane, which is documented debt rather than a guessed colour.
pub(in crate::live_session) fn jar_kinetic_template(
    catalog: &VanillaBlockModelCatalog,
    sprite_lookup: &BTreeMap<String, u32>,
    state_name: &str,
) -> Option<(Vec<TerrainVertex>, Vec<u32>)> {
    let quads = catalog.bake_state_quads_at(state_name, [0, 0, 0])?;
    if quads.is_empty() {
        return None;
    }
    let mut vertices = Vec::with_capacity(quads.len() * 4);
    let mut indices = Vec::with_capacity(quads.len() * 6);
    for quad in &quads {
        let atlas_index = kinetic_sprite_index(sprite_lookup, &quad.texture)?;
        if !quad
            .positions
            .iter()
            .flatten()
            .chain(quad.normal.iter())
            .chain(quad.uv.iter().flatten())
            .all(|value| value.is_finite())
        {
            continue;
        }
        let base = vertices.len() as u32;
        for (position, uv) in quad.positions.iter().zip(quad.uv) {
            vertices.push(TerrainVertex::new(
                [position[0] - 0.5, position[1] - 0.5, position[2] - 0.5],
                quad.normal,
                // A textured model's own vertex colour is white; the sheet
                // carries the material, and `tintindex` is not tokenised.
                [1.0; 3],
                [uv[0] / 16.0, uv[1] / 16.0],
                atlas_index,
            ));
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    (!vertices.is_empty()).then_some((vertices, indices))
}

/// Axis-angle `(axis, radians)` → XYZ-Euler triplet matching the instanced
/// vertex shader's "applied X then Y then Z" order (`R = Rz·Ry·Rx`).
pub(in crate::live_session) fn axis_angle_to_euler_xyz(axis: [f32; 3], radians: f32) -> [f32; 3] {
    let [x, y, z, w] = quat_from_axis_angle(axis, radians);
    // Column-major rotation matrix from the quaternion (unit or zero).
    let m00 = 1.0 - 2.0 * (y * y + z * z);
    let m10 = 2.0 * (x * y + z * w);
    let m20 = 2.0 * (x * z - y * w);
    let m21 = 2.0 * (y * z + x * w);
    let m22 = 1.0 - 2.0 * (x * x + y * y);
    let beta = (-m20).clamp(-1.0, 1.0).asin();
    let (alpha, gamma) = if beta.cos().abs() > 1e-6 {
        (m21.atan2(m22), m10.atan2(m00))
    } else {
        // Gimbal lock: collapse roll into yaw.
        let m01 = 2.0 * (x * y - z * w);
        let m11 = 1.0 - 2.0 * (x * x + z * z);
        (0.0, (-m01).atan2(m11))
    };
    [alpha, beta, gamma]
}

impl LiveSession {
    /// Upload-key the shared mesh template for a kinetic `mesh_kind`:
    /// creates the [`InstancedPartBatch`] every [`KineticPartSpec`] with
    /// that kind instances against. Re-registering an existing kind is a
    /// no-op — the template geometry stays resident and in-flight
    /// instances are preserved.
    pub fn register_kinetic_template(
        &mut self,
        mesh_kind: u32,
        template_vertices: Vec<TerrainVertex>,
        template_indices: Vec<u32>,
    ) {
        if self
            .subworlds
            .batches()
            .any(|batch| batch.mesh_kind == mesh_kind)
        {
            return;
        }
        self.subworlds.upsert_batch(InstancedPartBatch::new(
            mesh_kind,
            template_vertices,
            template_indices,
        ));
    }

    /// Register one rotating kinetic part; returns the stable part id
    /// [`Self::remove_kinetic_part`] accepts. Records resolve on the next
    /// [`Self::sync_kinetic_network_rpm`].
    pub fn register_kinetic_part(&mut self, spec: KineticPartSpec) -> u32 {
        let id = self.next_kinetic_part_id;
        self.next_kinetic_part_id += 1;
        self.kinetic_parts.insert(id, spec);
        id
    }

    /// Drop a registered kinetic part. `false` for an unknown id.
    pub fn remove_kinetic_part(&mut self, id: u32) -> bool {
        self.kinetic_parts.remove(&id).is_some()
    }

    /// Registered kinetic part count (diagnostics/tests).
    pub fn kinetic_part_count(&self) -> usize {
        self.kinetic_parts.len()
    }

    /// Advance wire-synchronized parts by their individual RPM values.
    /// The shared-network API above retains its historical behavior.
    pub fn sync_kinetic_live_parts(&mut self, dt_secs: f32) {
        let dt = if dt_secs.is_finite() {
            dt_secs.max(0.0)
        } else {
            0.0
        };
        let active_dimension = self.current_kinetic_dimension();
        for ((dimension, pos), id) in &self.kinetic_pos_to_id {
            if *dimension != active_dimension {
                continue;
            }
            let Some(record) = self.kinetic_telemetry.get(pos) else {
                continue;
            };
            let angle = self.kinetic_live_angles.entry(*id).or_insert(0.0);
            *angle += record.speed_rpm * std::f32::consts::TAU / 60.0 * dt;
        }
        for records in self.kinetic_scratch.values_mut() {
            records.clear();
        }
        for (id, spec) in &self.kinetic_parts {
            let theta = self
                .kinetic_live_angles
                .get(id)
                .copied()
                .unwrap_or(spec.phase0);
            let euler = axis_angle_to_euler_xyz(spec.axis, theta);
            self.kinetic_scratch
                .entry(spec.mesh_kind)
                .or_default()
                .push(InstancedPartRecord {
                    pos_scale: [
                        spec.position[0],
                        spec.position[1],
                        spec.position[2],
                        spec.scale,
                    ],
                    rot_uv_frame: [euler[0], euler[1], euler[2], 0.0],
                    packed_light: spec.packed_light,
                    tint_rgba: spec.tint_rgba,
                    mesh_kind: spec.mesh_kind,
                    subworld_id: spec.subworld_id,
                });
        }
        let scratch = &mut self.kinetic_scratch;
        for batch in self.subworlds.batches_mut() {
            match scratch.get_mut(&batch.mesh_kind) {
                Some(records) if batch.instances != *records => {
                    std::mem::swap(&mut batch.instances, records);
                    batch.instances_dirty = true;
                }
                Some(_) => {}
                None if !batch.instances.is_empty() => {
                    batch.instances.clear();
                    batch.instances_dirty = true;
                }
                None => {}
            }
        }
    }

    pub(in crate::live_session) fn current_kinetic_dimension(&self) -> i32 {
        match self.world.dimension.name.as_str() {
            "minecraft:the_nether" => 1,
            "minecraft:the_end" => 2,
            _ => 0,
        }
    }

    /// Read-only dimensioned telemetry accessor for mesh reconciliation,
    /// goggles adapters and integration tests.
    pub fn kinetic_telemetry_at_in_dimension(
        &self,
        dimension_id: i32,
        pos: (i32, i32, i32),
    ) -> Option<&KineticSyncRecord> {
        self.kinetic_telemetry_dimensioned.get(&(dimension_id, pos))
    }

    /// Number of pending dimension/generation snapshot groups in the `KNT1`
    /// reassembler (diagnostics and tests).
    pub fn kinetic_pending_snapshot_groups(&self) -> usize {
        self.kinetic_reassembler.pending_len()
    }

    /// Dimensioned store mirror backing the telemetry map.
    pub fn kinetic_sync_store(&self) -> &KineticSyncStore {
        &self.kinetic_sync_store
    }

    pub(in crate::live_session) fn ingest_kinetic_payload(&mut self, payload: &[u8]) {
        match decode_kinetic_sync_payload(payload) {
            Ok(KineticSyncPayload::LegacyBatch(records)) => {
                self.kinetic_sync_store.apply_batch(records.clone());
                for record in records {
                    self.upsert_kinetic_record(record);
                }
            }
            Ok(KineticSyncPayload::SnapshotChunk(chunk)) => {
                match self.kinetic_reassembler.ingest_chunk(chunk) {
                    Ok(Some(snapshot)) => {
                        self.kinetic_sync_store.apply_snapshot(snapshot.clone());
                        for record in snapshot.records {
                            self.upsert_kinetic_record(record);
                        }
                    }
                    Ok(None) => {}
                    Err(_) => {
                        // Fail closed: malformed chunks never mutate either store.
                    }
                }
            }
            Err(_) => {}
        }
    }

    /// Re-resolve one active-dimension kinetic visual after its chunk/block
    /// state arrived. Telemetry can legitimately precede the chunk; the first
    /// registration then uses the generic rotor and is upgraded here once
    /// MRS1/block-state data names the real part family and axis.
    pub(in crate::live_session) fn reconcile_kinetic_telemetry_at(&mut self, pos: (i32, i32, i32)) {
        let dim = self.current_kinetic_dimension();
        let Some(record) = self.kinetic_telemetry_dimensioned.get(&(dim, pos)).cloned() else {
            return;
        };
        let Some(state) = self.world.get_block_state(pos.0, pos.1, pos.2) else {
            return;
        };
        let Some(name) =
            state_block_name(&self.world, self.mod_registry.as_ref(), state).map(str::to_owned)
        else {
            return;
        };
        let name = name.as_str();
        // A part registered before the chunk/asset facts landed can be
        // carrying the wrong template: no name at all (generic rotor), a
        // name whose family the block-state now resolves more precisely, or a
        // procedural fallback that the block's own JAR model supersedes. Resolve
        // the kind the block has *now* and rebuild whenever it differs — the
        // JAR template is the default, the family template only the fallback.
        let axis = self.kinetic_axis_for(Some(state), Some(name));
        let state_name = self.kinetic_state_name(Some(state), name);
        let expected = match self.kinetic_jar_template_kind(&state_name) {
            Some(kind) => kind,
            None => {
                let family = KineticMeshFamily::from_block_name(name);
                family.index() * 4 + KineticAxis::dominant(axis).slot()
            }
        };
        let stale = self
            .kinetic_pos_to_id
            .get(&(dim, pos))
            .and_then(|id| self.kinetic_parts.get(id))
            .is_some_and(|spec| spec.mesh_kind != expected);
        if stale {
            if let Some(id) = self.kinetic_pos_to_id.remove(&(dim, pos)) {
                self.kinetic_live_angles.remove(&id);
                self.remove_kinetic_part(id);
            }
            self.kinetic_telemetry.remove(&pos);
        }
        if !self.kinetic_pos_to_id.contains_key(&(dim, pos)) {
            self.upsert_kinetic_record(record);
        }
    }

    pub(in crate::live_session) fn reconcile_kinetic_telemetry_chunk(&mut self, cx: i32, cz: i32) {
        let dim = self.current_kinetic_dimension();
        let positions: Vec<_> = self
            .kinetic_telemetry_dimensioned
            .keys()
            .copied()
            .filter(|(record_dim, (x, _, z))| {
                *record_dim == dim && x.div_euclid(16) == cx && z.div_euclid(16) == cz
            })
            .map(|(_, pos)| pos)
            .collect();
        for pos in positions {
            self.reconcile_kinetic_telemetry_at(pos);
        }
    }

    /// Install dynamic `MRS1` states into the world before any subsequent
    /// chunk/block packet can be meshed. Iterate the decoded sparse rows
    /// directly: one frame may mix the Create band (`26_684..`) with generic
    /// mod states (`1_000_000..`), so dense probing from the base id would
    /// silently drop every row outside its bounded window.
    pub(in crate::live_session) fn install_mrs1_dynamic_registry(
        &mut self,
        registry: ClientModRegistry,
    ) {
        let states: Vec<_> = registry
            .block_states()
            .map(|(state_id, block)| (state_id, block.name.clone(), block.facts_byte))
            .collect();
        self.world.install_dynamic_mod_registry_states(&states);
        self.mod_registry = Some(registry);
    }

    pub(in crate::live_session) fn upsert_kinetic_record(&mut self, record: KineticSyncRecord) {
        let pos = record.position();
        let dimension = record.dim;
        self.kinetic_telemetry_dimensioned
            .insert((dimension, pos), record.clone());
        if dimension != self.current_kinetic_dimension() {
            return;
        }
        if self.kinetic_pos_to_id.contains_key(&(dimension, pos)) {
            self.kinetic_telemetry.insert(pos, record);
            return;
        }
        let state = self.world.get_block_state(pos.0, pos.1, pos.2);
        // Owned before any `&mut self` call: `state_block_name` lends the name
        // out of the session's own tables.
        let block_name = state
            .and_then(|state| state_block_name(&self.world, self.mod_registry.as_ref(), state))
            .map(str::to_owned);
        let block_name = block_name.as_deref();
        let axis = self.kinetic_axis_for(state, block_name);
        let state_name =
            block_name.map_or_else(String::new, |name| self.kinetic_state_name(state, name));
        let mesh_kind =
            self.kinetic_template_kind_for(&state_name, block_name.unwrap_or_default(), axis);
        // Pivot-centered templates spin about the block center, so the
        // instance origin is `pos + 0.5`, not the block corner.
        let id = self.register_kinetic_part(KineticPartSpec::shaft(
            mesh_kind,
            [pos.0 as f32 + 0.5, pos.1 as f32 + 0.5, pos.2 as f32 + 0.5],
            axis,
        ));
        self.kinetic_pos_to_id.insert((dimension, pos), id);
        self.kinetic_live_angles.insert(id, 0.0);
        self.kinetic_telemetry.insert(pos, record);
    }

    /// Spin axis for one live kinetic part: the MRS1 `axis` property is
    /// authoritative for dynamic ids, `axis=` in a property-suffixed state name
    /// is the vanilla cue, and a part whose state has neither spins about Y.
    pub(in crate::live_session) fn kinetic_axis_for(
        &self,
        state: Option<u32>,
        block_name: Option<&str>,
    ) -> [f32; 3] {
        state
            .and_then(|state| {
                self.mod_registry
                    .as_ref()
                    .and_then(|registry| registry.block_state(state))
                    .and_then(|block| block.properties.get("axis"))
            })
            .map(|axis| {
                if axis == "x" {
                    [1.0, 0.0, 0.0]
                } else if axis == "z" {
                    [0.0, 0.0, 1.0]
                } else {
                    [0.0, 1.0, 0.0]
                }
            })
            .or_else(|| {
                block_name.map(|name| {
                    if name.contains("axis=x") {
                        [1.0, 0.0, 0.0]
                    } else if name.contains("axis=z") {
                        [0.0, 0.0, 1.0]
                    } else {
                        [0.0, 1.0, 0.0]
                    }
                })
            })
            .unwrap_or([0.0, 1.0, 0.0])
    }

    /// `mesh_kind` of the `mesh_kind`-keyed batch a kinetic block should
    /// instance against, registering its template geometry on first use.
    ///
    /// The block's own JAR-baked model wins for **any** namespace. The
    /// procedural [`KineticMeshFamily`] template serves only a block the loaded
    /// block-model catalog has no geometry for, and that fallback is counted
    /// (`kinetic_fallback_template_parts`) and logged once per block name so it
    /// can never be the silent normal path.
    pub(in crate::live_session) fn kinetic_template_kind_for(
        &mut self,
        state_name: &str,
        block_name: &str,
        axis: [f32; 3],
    ) -> u32 {
        if let Some(kind) = self.kinetic_jar_template_kind(state_name) {
            self.kinetic_jar_template_parts = self.kinetic_jar_template_parts.saturating_add(1);
            return kind;
        }
        let family = KineticMeshFamily::from_block_name(block_name);
        let dominant = KineticAxis::dominant(axis);
        let mesh_kind = family.index() * 4 + dominant.slot();
        let (vertices, indices) = kinetic_template(family, dominant);
        self.register_kinetic_template(mesh_kind, vertices, indices);
        self.kinetic_fallback_template_parts =
            self.kinetic_fallback_template_parts.saturating_add(1);
        if self
            .kinetic_fallback_block_names
            .insert(block_name.to_owned())
        {
            eprintln!(
                "megu-client kinetic: no JAR block model for {block_name:?}; using the procedural {} template",
                family.label()
            );
        }
        mesh_kind
    }

    /// The `namespace:block[prop=value,…]` state name the block-model catalog
    /// resolves for this block.
    ///
    /// A `MRS1` entry carries its property map beside the name, while the
    /// blockstate resolver reads properties out of the state name. Without them a
    /// multi-variant model (`create:shaft`'s `axis`, every cogwheel's
    /// `axis`) resolves to no variant at all and would lose to the procedural
    /// fallback — so the registered properties are appended here, once, instead
    /// of letting each bake site guess.
    pub(in crate::live_session) fn kinetic_state_name(
        &self,
        state: Option<u32>,
        block_name: &str,
    ) -> String {
        if block_name.contains('[') {
            // Already property-suffixed (`BlockTable` / registry state names).
            return block_name.to_owned();
        }
        let properties = state
            .and_then(|state| {
                self.mod_registry
                    .as_ref()
                    .and_then(|registry| registry.block_state(state))
            })
            .map(|block| &block.properties);
        let Some(properties) = properties.filter(|properties| !properties.is_empty()) else {
            return block_name.to_owned();
        };
        let mut out = String::from(block_name);
        out.push('[');
        for (index, (key, value)) in properties.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            out.push_str(key);
            out.push('=');
            out.push_str(value);
        }
        out.push(']');
        out
    }

    /// The block's own JAR-baked model as its rotating template, or `None` when
    /// the loaded block-model catalog carries no geometry for it.
    ///
    /// The resolved kind is cached per block-state name, so re-registering a
    /// shaft on the same model never re-bakes, and the miss set keeps a block
    /// without a JAR model from re-walking the catalog on every telemetry frame.
    /// [`Self::attach_block_model_catalog`] clears the miss set, so a catalog
    /// that arrives after the first telemetry still upgrades the part.
    pub(in crate::live_session) fn kinetic_jar_template_kind(
        &mut self,
        state_name: &str,
    ) -> Option<u32> {
        if let Some(kind) = self.kinetic_jar_template_kinds.get(state_name) {
            return Some(*kind);
        }
        if self.kinetic_jar_template_misses.contains(state_name) {
            return None;
        }
        let (Some(catalog), Some(sprite_lookup)) = (
            self.block_model_catalog.clone(),
            self.block_model_sprite_lookup.clone(),
        ) else {
            return None;
        };
        let Some((vertices, indices)) = jar_kinetic_template(&catalog, &sprite_lookup, state_name)
        else {
            self.kinetic_jar_template_misses
                .insert(state_name.to_owned());
            return None;
        };
        let kind = self.next_kinetic_jar_kind;
        self.next_kinetic_jar_kind = self.next_kinetic_jar_kind.saturating_add(1);
        self.register_kinetic_template(kind, vertices, indices);
        self.kinetic_jar_template_kinds
            .insert(state_name.to_owned(), kind);
        Some(kind)
    }

    /// Kinetic template sources since the session started, as
    /// `(JAR-baked parts, procedural fallback parts)`.
    pub fn kinetic_template_source_counts(&self) -> (u64, u64) {
        (
            self.kinetic_jar_template_parts,
            self.kinetic_fallback_template_parts,
        )
    }

    /// Block names currently served by the procedural fallback template — the
    /// diagnostic companion to [`Self::kinetic_template_source_counts`].
    pub fn kinetic_fallback_block_names(&self) -> impl Iterator<Item = &str> {
        self.kinetic_fallback_block_names.iter().map(String::as_str)
    }

    pub(in crate::live_session) fn evict_kinetic_part(&mut self, pos: (i32, i32, i32)) {
        self.kinetic_telemetry.remove(&pos);
        let dimension = self.current_kinetic_dimension();
        if let Some(id) = self.kinetic_pos_to_id.remove(&(dimension, pos)) {
            self.kinetic_live_angles.remove(&id);
            self.remove_kinetic_part(id);
        }
    }

    pub(in crate::live_session) fn evict_kinetic_chunk(&mut self, cx: i32, cz: i32) {
        let positions: Vec<_> = self
            .kinetic_pos_to_id
            .keys()
            .copied()
            .filter(|(_, (x, _, z))| x.div_euclid(16) == cx && z.div_euclid(16) == cz)
            .map(|(_, pos)| pos)
            .collect();
        for pos in positions {
            self.evict_kinetic_part(pos);
        }
    }

    /// Set the shared network speed and advance it by `dt_secs`, then
    /// re-resolve every part's [`InstancedPartRecord`]. Rotation is
    /// analytic — `theta = phase0 + rpm * ratio * TAU/60 * t` — so the
    /// CPU writes only the 48-byte records (and only when they actually
    /// changed); template geometry is never rebuilt.
    pub fn sync_kinetic_network_rpm(&mut self, rpm: f32, dt_secs: f32) {
        self.kinetic_time_secs += dt_secs.max(0.0);
        self.kinetic_network_rpm = rpm;
        for records in self.kinetic_scratch.values_mut() {
            records.clear();
        }
        let omega_base = rpm * std::f32::consts::TAU / 60.0;
        let t = self.kinetic_time_secs;
        for spec in self.kinetic_parts.values() {
            let theta = spec.phase0 + omega_base * spec.ratio * t;
            let euler = axis_angle_to_euler_xyz(spec.axis, theta);
            self.kinetic_scratch
                .entry(spec.mesh_kind)
                .or_default()
                .push(InstancedPartRecord {
                    pos_scale: [
                        spec.position[0],
                        spec.position[1],
                        spec.position[2],
                        spec.scale,
                    ],
                    rot_uv_frame: [euler[0], euler[1], euler[2], 0.0],
                    packed_light: spec.packed_light,
                    tint_rgba: spec.tint_rgba,
                    mesh_kind: spec.mesh_kind,
                    subworld_id: spec.subworld_id,
                });
        }
        // Swap each batch's stale record list with the fresh scratch copy;
        // the replaced list keeps its capacity for next frame's write.
        let scratch = &mut self.kinetic_scratch;
        for batch in self.subworlds.batches_mut() {
            match scratch.get_mut(&batch.mesh_kind) {
                Some(records) if batch.instances != *records => {
                    std::mem::swap(&mut batch.instances, records);
                    batch.instances_dirty = true;
                }
                Some(_) => {}
                None => {
                    if !batch.instances.is_empty() {
                        batch.instances.clear();
                        batch.instances_dirty = true;
                    }
                }
            }
        }
    }

    /// GPU-driven analytical kinetic sync: encodes `(phase0, omega, axis_bits)`
    /// into resident [`InstancedPartRecord`] entries so `inst_vs` advances
    /// `theta(t) = phase0 + omega * (frame._pad.x + frame._pad.y)` on the GPU.
    ///
    /// On steady frames where `rpm` and part topology did not change, this
    /// returns `false` in `O(1)` without rebuilding or re-uploading any
    /// GPU instance buffer.
    pub fn sync_kinetic_network_analytical(&mut self, rpm: f32) -> bool {
        let same_rpm = (self.kinetic_network_rpm - rpm).abs() <= 1e-6;
        let all_clean = !self.kinetic_parts.is_empty()
            && self
                .subworlds
                .batches()
                .all(|b| !b.instances_dirty && !b.instances.is_empty());
        if same_rpm && all_clean {
            return false;
        }
        self.kinetic_network_rpm = rpm;
        for records in self.kinetic_scratch.values_mut() {
            records.clear();
        }
        let omega_base = rpm * std::f32::consts::TAU / 60.0;
        for spec in self.kinetic_parts.values() {
            let ax = spec.axis[0].abs();
            let ay = spec.axis[1].abs();
            let az = spec.axis[2].abs();
            let (axis_flag, sign, base_euler) = if ax >= ay && ax >= az {
                let s = if spec.axis[0] < 0.0 { -1.0 } else { 1.0 };
                (
                    crate::subworld_render::INSTANCED_KINETIC_AXIS_X,
                    s,
                    [spec.phase0 * s, 0.0, 0.0],
                )
            } else if ay >= az {
                let s = if spec.axis[1] < 0.0 { -1.0 } else { 1.0 };
                (
                    crate::subworld_render::INSTANCED_KINETIC_AXIS_Y,
                    s,
                    [0.0, spec.phase0 * s, 0.0],
                )
            } else {
                let s = if spec.axis[2] < 0.0 { -1.0 } else { 1.0 };
                (
                    crate::subworld_render::INSTANCED_KINETIC_AXIS_Z,
                    s,
                    [0.0, 0.0, spec.phase0 * s],
                )
            };
            let omega = omega_base * spec.ratio * sign;
            self.kinetic_scratch
                .entry(spec.mesh_kind)
                .or_default()
                .push(InstancedPartRecord {
                    pos_scale: [
                        spec.position[0],
                        spec.position[1],
                        spec.position[2],
                        spec.scale,
                    ],
                    rot_uv_frame: [base_euler[0], base_euler[1], base_euler[2], omega],
                    packed_light: spec.packed_light,
                    tint_rgba: spec.tint_rgba,
                    mesh_kind: (spec.mesh_kind & 0x3fff_ffff) | axis_flag,
                    subworld_id: spec.subworld_id,
                });
        }
        let mut any_uploaded = false;
        let scratch = &mut self.kinetic_scratch;
        for batch in self.subworlds.batches_mut() {
            match scratch.get_mut(&batch.mesh_kind) {
                Some(records) if batch.instances != *records => {
                    std::mem::swap(&mut batch.instances, records);
                    batch.instances_dirty = true;
                    any_uploaded = true;
                }
                Some(_) => {}
                None if !batch.instances.is_empty() => {
                    batch.instances.clear();
                    batch.instances_dirty = true;
                    any_uploaded = true;
                }
                None => {}
            }
        }
        any_uploaded
    }
}
