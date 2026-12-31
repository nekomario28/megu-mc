// SPDX-License-Identifier: LGPL-3.0-or-later
//! Particle, ambience and map staging: billboards, acoustic probes, season sites and held-map frames.

use super::*;
use super::super::*;

/// A precipitation hold with eased evaporation after rain stops. Server rain
/// is authoritative while active; the short dry-off ramp avoids instant
/// visual drying when the weather packet changes to clear.
#[derive(Clone, Copy, Debug, Default)]
pub(in crate::window) struct RainWetnessRamp {
    wetness: f32,
    dry_start: f32,
    elapsed: f32,
    was_raining: bool,
}

impl RainWetnessRamp {
    pub(in crate::window) fn update(&mut self, rain_level: f32, dt: f32) -> f32 {
        let rain = if rain_level.is_finite() {
            rain_level.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if rain > 0.0 {
            self.wetness = rain;
            self.dry_start = rain;
            self.elapsed = 0.0;
            self.was_raining = true;
        } else {
            if self.was_raining {
                self.dry_start = self.wetness;
                self.elapsed = 0.0;
                self.was_raining = false;
            }
            self.elapsed = (self.elapsed
                + if dt.is_finite() {
                    dt.clamp(0.0, 1.0)
                } else {
                    0.0
                })
            .min(20.0);
            let t = self.elapsed / 20.0;
            let eased = t * t * (3.0 - 2.0 * t);
            self.wetness = self.dry_start * (1.0 - eased);
        }
        self.wetness
    }
}

/// Helm frame for `subworld_id` built from the shared FPS move input:
/// W/S throttle, A/D yaw rate, Space/Shift altitude delta; a paused app
/// emits a fully released frame.
pub(in crate::window) fn subworld_helm_cmd(subworld_id: u64, input: MoveInput, paused: bool) -> SubWorldHelmCmd {
    let input = if paused { MoveInput::default() } else { input };
    SubWorldHelmCmd {
        subworld_id,
        throttle: input.forward,
        yaw_rate: input.strafe,
        pitch_rate: 0.0,
        altitude_delta: input.vertical,
        flags: 0,
    }
}

/// Push the current helm frame to the session's worker on change only:
/// an unchanged command is not re-sent (a released stick is one zeroed
/// frame, not a stream of zeroes), and losing the binding sends a single
/// control release to the last helm target so a parked craft does not
/// keep thrusting under a stale input.
pub(in crate::window) fn dispatch_subworld_helm(
    live: &LiveSession,
    next: Option<SubWorldHelmCmd>,
    last: &mut Option<SubWorldHelmCmd>,
) {
    if next == *last {
        return;
    }
    if let Some(cmd) = next.or_else(|| {
        last.filter(subworld_helm_cmd_active)
            .map(|prev| SubWorldHelmCmd {
                subworld_id: prev.subworld_id,
                ..SubWorldHelmCmd::default()
            })
    }) {
        live.send_subworld_helm(&cmd);
    }
    *last = next;
}

/// `true` while any helm control is off neutral — a release frame only
/// matters when the last dispatched command actually moved something.
pub(in crate::window) fn subworld_helm_cmd_active(cmd: &SubWorldHelmCmd) -> bool {
    cmd.throttle != 0.0
        || cmd.yaw_rate != 0.0
        || cmd.pitch_rate != 0.0
        || cmd.altitude_delta != 0.0
        || cmd.flags != 0
}

/// Biome palette id at a world position, read straight from the resident
/// chunk column's quart biome cells — the same storage
/// `WorldState::biome_at_quart` samples for tint rings, addressed here at
/// block precision for the camera `SpecialEffects` lookup.
pub(in crate::window) fn biome_id_at_position(world: &megu_client::world::WorldState, position: [f64; 3]) -> Option<u32> {
    let (bx, by, bz) = (
        position[0].floor() as i32,
        position[1].floor() as i32,
        position[2].floor() as i32,
    );
    let column = world.columns.get(&(bx.div_euclid(16), bz.div_euclid(16)))?;
    let section_index =
        usize::try_from(by.div_euclid(16) - world.dimension.min_section_y()).ok()?;
    let section = column.sections.get(section_index)?;
    // Quart cells are 4 per block; `StoredSection::biomes` lays them out
    // `(quart_y * 16) + (quart_z * 4) + quart_x`.
    let (qx, qy, qz) = (
        usize::try_from(bx.rem_euclid(16) / 4).ok()?,
        usize::try_from(by.rem_euclid(16) / 4).ok()?,
        usize::try_from(bz.rem_euclid(16) / 4).ok()?,
    );
    section.biomes.get(qy * 16 + qz * 4 + qx).copied()
}

/// `ClientLevel.getSkyColor`/`FogRenderer.setupColor` biome `SpecialEffects`
/// triple for the camera position: `[sky, fog, water_fog]` as the sRGB
/// `0.0..=1.0` floats `GpuRenderer::set_biome_sky_fog_colors` expects,
/// sourced from `biome_visuals` in `assets/vanilla_world_facts_1211.json`.
pub(in crate::window) fn live_biome_atmosphere(
    live: &LiveSession,
    position: [f64; 3],
) -> Option<([f32; 3], [f32; 3], [f32; 3])> {
    let biome_id = biome_id_at_position(&live.world, position)?;
    let colors = world_facts::active()?.biome_sky_fog(biome_id)?;
    let rgb = |color: u32| {
        [
            ((color >> 16) & 0xff) as f32 / 255.0,
            ((color >> 8) & 0xff) as f32 / 255.0,
            (color & 0xff) as f32 / 255.0,
        ]
    };
    Some((rgb(colors.sky), rgb(colors.fog), rgb(colors.water_fog)))
}

/// Cold-biome `0..=1` aurora gate for the opt-in stellar sky: the camera
/// biome's vanilla climate temperature mapped onto the `StellarSkyFrame`
/// `cold_biome` lane. Vanilla snow starts below temperature `0.15`
/// (`Biome.climateSettings.temperature` drives `coldEnoughToSnow`), and
/// `-0.7` (frozen/jagged peaks) saturates the gate at `1.0`. Unknown
/// biomes and missing chunk columns fail closed to `0` — warm, no
/// aurora.
pub(in crate::window) fn live_cold_biome_amount(live: &LiveSession, position: Option<[f64; 3]>) -> f32 {
    const SNOW_TEMPERATURE: f32 = 0.15;
    const COLDEST_TEMPERATURE: f32 = -0.7;
    let Some(position) = position else {
        return 0.0;
    };
    let Some(biome_id) = biome_id_at_position(&live.world, position) else {
        return 0.0;
    };
    let Some(entry) = megu_client::world::VANILLA_BIOME_CLIMATES_1_21_1
        .iter()
        .find(|entry| entry.biome_id == biome_id)
    else {
        return 0.0;
    };
    ((SNOW_TEMPERATURE - entry.temperature) / (SNOW_TEMPERATURE - COLDEST_TEMPERATURE))
        .clamp(0.0, 1.0)
}

/// The two block-atlas cells vanilla's `renderFlame` alternates between,
/// resolved through the graphics facts artifact (which materials) and the
/// uploaded atlas (which sprite cell each one is).
///
/// Both halves are data: `ModelBakery.FIRE_0`/`FIRE_1` come from the jar's own
/// bytecode via `model_materials`, and the cell comes from the atlas the frame
/// is actually sampling — nothing here restates a sprite path.
pub(in crate::window) fn entity_flame_sprite_cells(
    renderer: &GpuRenderer,
) -> Result<[megu_client_mesh::entity_aux_visuals::SpriteCell; 2], String> {
    use megu_client_mesh::entity_aux_visuals::ENTITY_FLAME_MATERIALS;
    let facts = visual_facts::active()
        .ok_or_else(|| "graphics facts artifact is not installed".to_owned())?;
    let mut cells = [[0.0f32; 4]; 2];
    for (index, key) in ENTITY_FLAME_MATERIALS.iter().enumerate() {
        let material = facts
            .model_material(key)
            .ok_or_else(|| format!("graphics facts carry no model material {key}"))?;
        cells[index] = renderer
            .block_atlas_sprite_rect(&material.sprite)
            .ok_or_else(|| format!("block atlas has no sprite {}", material.sprite))?;
    }
    Ok(cells)
}

/// Stage vanilla's burning-entity flame billboards (`FIR-1`) for this frame.
///
/// Vanilla's gate is `Entity.displayFireAnimation()` = `isOnFire() &&
/// !isFireImmune()`; the immunity half is the *server's* fact (a fire-immune mob
/// never carries the on-fire flag — `mob_fire_immune` gates the flag on the
/// authoritative side), so the client's one packet bit is the whole condition
/// here and no local immunity table is owed.
///
/// Re-run every frame, unlike the 20 Hz pose refresh: the sheets face the
/// camera, so a stale basis would visibly lag a turning view.
pub(in crate::window) fn stage_live_entity_flames(
    live: &LiveSession,
    cache: &mut LiveEntityRenderCache,
    renderer: &mut GpuRenderer,
    camera: &Camera,
    eye: [f64; 3],
    planes: &[[f32; 4]],
    detached: bool,
) {
    use megu_client_mesh::entity_aux_visuals::FlameBillboard;
    let billboard = FlameBillboard {
        right: camera.right_vector(),
        up: camera.up_vector(),
        forward: camera.forward_vector(),
    };
    cache.flame_meshes.clear();
    let burning = live_has_burning_entities(live, eye, planes, detached);
    if !burning {
        renderer.set_entity_flame_quads(&[]);
        return;
    }
    let cells = match entity_flame_sprite_cells(renderer) {
        Ok(cells) => cells,
        Err(reason) => {
            if !cache.flame_failure_reported {
                cache.flame_failure_reported = true;
                eprintln!(
                    "[{}] burning entities render without flames: {reason}",
                    crate::CLIENT_GPU_NAME
                );
            }
            renderer.set_entity_flame_quads(&[]);
            return;
        }
    };
    live_entity_flame_meshes(
        live,
        cells,
        billboard,
        eye,
        planes,
        detached,
        &mut cache.flame_meshes,
    );
    let meshes: Vec<&ExtrudedMesh> = cache.flame_meshes.iter().collect();
    renderer.set_entity_flame_quads(&meshes);
}

/// `true` while any staged entity carries vanilla's on-fire flag, i.e. while the
/// flame pass has anything to draw at all.
pub(in crate::window) fn live_has_burning_entities(
    live: &LiveSession,
    eye: [f64; 3],
    planes: &[[f32; 4]],
    detached: bool,
) -> bool {
    live.entity_render_entries()
        .filter(|(eid, _, _, _)| entity_passes_camera_gate(live, *eid, detached))
        .filter(|(eid, _, _, _)| live_entity_on_fire(live, *eid))
        .any(|(_, spec, pos, _)| {
            entity_passes_render_gate(eye, pos, spec.width, spec.height, planes)
        })
}

/// The production selector and geometry for this frame's flame sheets: every
/// burning entity the render gate kept, `EntityRenderDispatcher.renderFlame`'s
/// billboard stack for each, in world space.
pub(in crate::window) fn live_entity_flame_meshes(
    live: &LiveSession,
    cells: [megu_client_mesh::entity_aux_visuals::SpriteCell; 2],
    billboard: megu_client_mesh::entity_aux_visuals::FlameBillboard,
    eye: [f64; 3],
    planes: &[[f32; 4]],
    detached: bool,
    out: &mut Vec<ExtrudedMesh>,
) {
    out.clear();
    for (eid, spec, pos, _) in live.entity_render_entries() {
        if !entity_passes_camera_gate(live, eid, detached) || !live_entity_on_fire(live, eid) {
            continue;
        }
        if !entity_passes_render_gate(eye, pos, spec.width, spec.height, planes) {
            continue;
        }
        out.push(megu_client_mesh::entity_aux_visuals::entity_flame_quads(
            spec.width,
            spec.height,
            [pos[0] as f32, pos[1] as f32, pos[2] as f32],
            billboard,
            cells,
        ));
    }
}

/// Push one quad — center + two half-edge vectors — in the corner order
/// and unit-square UV basis [`VanillaParticleWorld::billboard_quads`]
/// emits, so instanced packing (`pack_particle_billboard`) accepts it.
/// `axis_u`/`axis_v` may be any parallelogram edges: camera billboards,
/// flat ground rings, or velocity-stretched streaks.
pub(in crate::window) fn push_particle_quad(
    quads: &mut Vec<VanillaParticleQuad>,
    pos: [f32; 3],
    axis_u: [f32; 3],
    axis_v: [f32; 3],
    color: [f32; 4],
) {
    if !pos.iter().all(|v| v.is_finite()) || !color.iter().all(|v| v.is_finite()) {
        return;
    }
    let positions = [
        [
            pos[0] - axis_u[0] - axis_v[0],
            pos[1] - axis_u[1] - axis_v[1],
            pos[2] - axis_u[2] - axis_v[2],
        ],
        [
            pos[0] + axis_u[0] - axis_v[0],
            pos[1] + axis_u[1] - axis_v[1],
            pos[2] + axis_u[2] - axis_v[2],
        ],
        [
            pos[0] + axis_u[0] + axis_v[0],
            pos[1] + axis_u[1] + axis_v[1],
            pos[2] + axis_u[2] + axis_v[2],
        ],
        [
            pos[0] - axis_u[0] + axis_v[0],
            pos[1] - axis_u[1] + axis_v[1],
            pos[2] - axis_u[2] + axis_v[2],
        ],
    ];
    if positions.iter().flatten().all(|v| v.is_finite()) {
        quads.push(VanillaParticleQuad {
            kind: megu_client_mesh::ber_instancing::VanillaParticleKind::PotionSwirl,
            positions,
            uv: [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]],
            color,
        });
    }
}

/// Expand the session's packet particles into camera-facing quads carrying
/// each particle's own sprite rect from `atlas` — vanilla's
/// `SingleQuadParticle` reads `getU0..getV1` from the sprite it picked at
/// spawn, so one quad is one sprite and never the whole sheet. A variant with
/// a `.mcmeta` table has its rect narrowed to the frame `anim_tick` selects.
pub(in crate::window) fn stage_vanilla_particle_billboards(
    atlas: Option<&crate::vanilla_jar::VanillaParticleTextureAtlas>,
    world: &VanillaParticleWorld,
    camera_right: [f32; 3],
    camera_up: [f32; 3],
    anim_tick: u64,
    quads: &mut Vec<VanillaParticleQuad>,
) {
    world.append_billboard_quads_with_uvs(
        camera_right,
        camera_up,
        |protocol_id, normalized_age| {
            crate::renderer::particle_uv_rect(atlas, protocol_id, normalized_age, anim_tick)
        },
        quads,
    );
}

/// Camera-facing quad for a point particle of half-size `half`.
pub(in crate::window) fn push_billboard(
    quads: &mut Vec<VanillaParticleQuad>,
    pos: [f32; 3],
    right: [f32; 3],
    up: [f32; 3],
    half: f32,
    color: [f32; 4],
) {
    if !half.is_finite() || half <= 0.0 {
        return;
    }
    push_particle_quad(
        quads,
        pos,
        right.map(|r| r * half),
        up.map(|u| u * half),
        color,
    );
}

/// Horizontal quad lying on the XZ plane (water ripples, dust rings,
/// ground decals).
pub(in crate::window) fn push_flat_ring(quads: &mut Vec<VanillaParticleQuad>, pos: [f32; 3], half: f32, color: [f32; 4]) {
    if !half.is_finite() || half <= 0.0 {
        return;
    }
    push_particle_quad(quads, pos, [half, 0.0, 0.0], [0.0, 0.0, half], color);
}

/// Tactile sim particle → quad. `size` is the sim's radius; ring kinds
/// lie flat on XZ (they expand on water/ground surfaces), everything
/// else is a camera billboard.
pub(in crate::window) fn push_tactile_particle(
    quads: &mut Vec<VanillaParticleQuad>,
    particle: &TactileParticle,
    right: [f32; 3],
    up: [f32; 3],
) {
    let half = particle.size.max(0.005);
    let flat = matches!(
        particle.kind,
        TactileParticleKind::WaterRippleRing { .. }
            | TactileParticleKind::BubblePopRing { .. }
            | TactileParticleKind::LandingDustRing { .. }
            | TactileParticleKind::DripLandingRing { .. }
            | TactileParticleKind::ShockRing { .. }
    );
    if flat {
        push_flat_ring(quads, particle.pos, half, particle.rgba);
    } else {
        push_billboard(quads, particle.pos, right, up, half, particle.rgba);
    }
}

/// Vanilla `EntityRenderer` auxiliary quads — `LightningBoltRenderer`'s
/// seeded bolt sheets, `EndCrystalRenderer`'s beam and `GuardianRenderer`'s
/// attack beam. The bolt's `RenderType.lightning()` quads collect into
/// `fx_out` for the untextured additive lane; both beams ride the lit
/// textured lanes of `entity_fx_pass` — `entity_smooth_cutout` for the
/// crystal beam (`gke.a`/`gkd`, texture
/// `textures/entity/end_crystal/end_crystal_beam.png`) and
/// `entity_cutout_no_cull` for the guardian beam (`gkx`, texture
/// `textures/entity/guardian_beam.png`), the two vanilla render types the
/// [`EntityFxLitLane::Cutout`] pipeline state covers. When the appearance
/// atlas cannot resolve a beam's texture window the quads keep the old
/// camera-billboard path — an observable degradation, never a substitute
/// texture.
#[allow(clippy::too_many_arguments)]
pub(in crate::window) fn stage_live_entity_aux_quads(
    live: &LiveSession,
    eye: [f64; 3],
    planes: &[[f32; 4]],
    partial_tick: f32,
    out: &mut Vec<VanillaParticleQuad>,
    fx_out: &mut Vec<EntityAuxQuad>,
    lit_out: &mut EntityFxLitGeometry,
    appearance: Option<&RuntimeEntityAppearanceAtlas>,
    detached: bool,
) {
    out.clear();
    fx_out.clear();
    lit_out.clear();
    for (eid, spec, pos, _) in live.entity_render_entries() {
        if !entity_passes_camera_gate(live, eid, detached)
            || !entity_passes_render_gate(eye, pos, spec.width, spec.height, planes)
        {
            continue;
        }
        let origin = [pos[0] as f32, pos[1] as f32, pos[2] as f32];
        match spec.entity_type_id {
            LIGHTNING_BOLT_ENTITY_TYPE_ID => {
                // `LightningBoltRenderer.render` seeds `java.util.Random`
                // from the entity id — the wire never sends the seed, so the
                // entity id stands in (stable per bolt, different per bolt).
                // The quads ride the `RenderType.lightning()` lane
                // (`entity_fx_pass`): untextured `POSITION_COLOR`,
                // `SRC_ALPHA, ONE`, depth-writing — not the billboard stream.
                lightning_bolt_quads_into(eid as u64, origin, fx_out);
            }
            END_CRYSTAL_ENTITY_TYPE_ID => {
                // `EndCrystalRenderer.renderCrystalBeams`: the beam runs from
                // the crystal to the top face of the first collision block
                // below it — the obsidian/bedrock it is anchored to.
                let Some(target) = crystal_beam_target_below(live, origin) else {
                    continue;
                };
                let (block_light, sky_light) =
                    entity_packed_light(live, eid, origin, live_entity_on_fire(live, eid));
                // Vanilla phases the beam on `entity.tickCount + partialTick`;
                // the session's anim clock is the closest monotonic stand-in
                // (the wire carries no per-entity tick count).
                let age_ticks = live.atlas_anim_tick() as i32;
                // `getY(age, partial)` dips the beam's world-space start below
                // the crystal centre before it runs to the target.
                let vector = [
                    target[0] - origin[0],
                    target[1] - origin[1] + end_crystal_beam_height(age_ticks, partial_tick),
                    target[2] - origin[2],
                ];
                let packed = pack_vanilla_particle_light(block_light, sky_light);
                let quads = end_crystal_beam_quads(origin, vector, age_ticks, partial_tick, packed);
                // `gfh.k`/`gkd`: `entity_smooth_cutout` over
                // `end_crystal_beam.png` — lit, `a < 0.1` discard, depth
                // written, no cull.
                match appearance
                    .and_then(|atlas| atlas.texture_uv("end_crystal/end_crystal_beam.png"))
                {
                    Some(uv) => lit_out.build_aux(EntityFxLitLane::Cutout, &quads, uv),
                    None => {
                        for quad in &quads {
                            push_entity_aux_particle_quad(out, quad);
                        }
                    }
                }
            }
            GUARDIAN_ENTITY_TYPE_ID | ELDER_GUARDIAN_ENTITY_TYPE_ID => {
                // `gkx.a`: the beam exists only while `cjz.gm()` — the synced
                // attack-target id (`DATA_ID_ATTACK_TARGET`, metadata index
                // 17) is nonzero and resolves to a live entity.
                let Some((clock, target_eid)) = live.entity_guardian_attack_state(eid) else {
                    continue;
                };
                if target_eid == 0 {
                    continue;
                }
                let Some(target) = live.world.entities.get(&target_eid) else {
                    continue;
                };
                // `a(btn, dk() * 0.5, partial)`: the target's interpolated
                // position lifted by half its bounding width. The tracked
                // `pos` is the latest sample (the wire's interpolation
                // mirror is per-rig, not per-target); `entity_rig_size`
                // answers the collision width vanilla `dk()` reads.
                let target_lift = u16::try_from(target.entity_type)
                    .ok()
                    .and_then(megu_client_mesh::entity_rig::entity_rig_size)
                    .map_or(0.0, |(width, _)| width * 0.5);
                let target_anchor = [
                    target.pos[0] as f32,
                    target.pos[1] as f32 + target_lift,
                    target.pos[2] as f32,
                ];
                let eye_height = live
                    .world
                    .entity_eye_height(eid)
                    .unwrap_or(spec.height * 0.5);
                // `go() + partial` — the attack clock plus this frame's
                // sub-tick; `J(partial) = clock / t()` is the colour ramp.
                let clock_ticks = clock as f32 + partial_tick;
                let attack_progress = clock_ticks / GUARDIAN_BEAM_DURATION;
                // `tickCount % 2` flips the inner cap's V half; the session
                // anim clock is the same 20 Hz stand-in the crystal beam
                // age uses.
                let tick_count_even = live.atlas_anim_tick().is_multiple_of(2);
                let quads = guardian_beam_quads(
                    origin,
                    eye_height,
                    target_anchor,
                    clock_ticks,
                    attack_progress,
                    tick_count_even,
                );
                // `gfh.e`/`gkx.j`: `entity_cutout_no_cull` over
                // `guardian_beam.png` — same lit cutout pipeline as the
                // crystal beam (both emit `NO_OVERLAY`), fullbright packed
                // light baked into the vertices.
                match appearance.and_then(|atlas| atlas.texture_uv("guardian_beam.png")) {
                    Some(uv) => lit_out.build_aux(EntityFxLitLane::Cutout, &quads, uv),
                    None => {
                        for quad in &quads {
                            push_entity_aux_particle_quad(out, quad);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// One [`EntityAuxQuad`] → one camera-facing [`VanillaParticleQuad`]. The
/// particle lane carries a single RGBA per quad, so the first vertex's
/// colour stands in for the quad (bolt quads are uniformly tinted; beam
/// quads fade along their length — the head vertex keeps the fade start).
pub(in crate::window) fn push_entity_aux_particle_quad(out: &mut Vec<VanillaParticleQuad>, quad: &EntityAuxQuad) {
    let color = quad.vertices[0].color;
    let positions = quad.vertices.map(|vertex| vertex.position);
    if !positions.iter().flatten().all(|v| v.is_finite()) || !color.iter().all(|v| v.is_finite()) {
        return;
    }
    out.push(VanillaParticleQuad {
        kind: megu_client_mesh::ber_instancing::VanillaParticleKind::PotionSwirl,
        positions,
        uv: [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]],
        color,
    });
}

/// `EndCrystalRenderer` beam target: the top face of the highest collision
/// box in the column under the crystal — the block it is anchored to.
/// `None` when nothing solid sits below (unloaded column or floating crystal).
pub(in crate::window) fn crystal_beam_target_below(live: &LiveSession, origin: [f32; 3]) -> Option<[f32; 3]> {
    let sweep = Aabb {
        min: [
            f64::from(origin[0]) - 0.2,
            f64::from(origin[1]) - 48.0,
            f64::from(origin[2]) - 0.2,
        ],
        max: [
            f64::from(origin[0]) + 0.2,
            f64::from(origin[1]),
            f64::from(origin[2]) + 0.2,
        ],
    };
    live.world
        .collect_collision_aabbs(sweep)
        .into_iter()
        .map(|aabb| aabb.max[1])
        .filter(|y| y.is_finite())
        .reduce(f64::max)
        .map(|top| [origin[0], top as f32, origin[2]])
}

// ---------------------------------------------------------------------------
// W10 cross-system coupling: Season × Weather × local terrain → ambient VFX,
// spatial acoustics and the volumetric cave gate
// ---------------------------------------------------------------------------

/// World ticks between terrain-echo probe marches (~2 s at the 20 Hz
/// world clock) — ridge scans are the only per-frame-costly part of the
/// acoustic environment and never run every frame.
pub(in crate::window) const ACOUSTIC_PROBE_TICKS: u64 = 40;

/// March cap for ridge probes — the far edge of the 60..=350 block band
/// `compute_valley_echo_taps` consumes.
pub(in crate::window) const ACOUSTIC_PROBE_MAX_BLOCKS: i32 = 350;

/// Horizontal rays marched per probe pass, 45° apart starting at +Z.
pub(in crate::window) const ACOUSTIC_PROBE_AZIMUTHS: usize = 8;

/// Canopy sites fed to `emit_falling_leaf` per world tick (the site scan
/// retains up to `MAX_ENV_SITES`; the emit gate keeps the trickle gentle).
pub(in crate::window) const AMBIENT_LEAF_SITES: usize = 16;

/// Sky-light probe offsets `(dx, dz)` in blocks around the camera for
/// sunbeam-mote emission — eye cell plus a two-block ring.
pub(in crate::window) const SUNBEAM_PROBE_OFFSETS: [[f32; 2]; 5] =
    [[0.0, 0.0], [2.0, 0.0], [-2.0, 0.0], [0.0, 2.0], [0.0, -2.0]];

/// Sky-light probe ring for the cave-enclosure fraction (same offsets).
pub(in crate::window) const CAVE_PROBE_OFFSETS: [[f32; 2]; 5] = SUNBEAM_PROBE_OFFSETS;

/// Map the live `SSN1`-driven [`SeasonAmbienceInput`] onto the compact
/// [`AmbientSeasonSignal`] `AmbientVfxDirector` consumes: sub-season
/// index + progress become the year phase (`0..=1` across the four broad
/// seasons), the server snow/freeze override becomes the signal's
/// cold-snap `temp_offset` (`<= -4.0` forces `snow_override` downstream),
/// and the seasonal foliage tint carries over. Seasonless input returns
/// the neutral mid-summer identity — identical to running no season mod.
pub(in crate::window) fn ambient_season_signal(ambience: &SeasonAmbienceInput) -> AmbientSeasonSignal {
    let s = ambience.sanitized();
    if s.is_seasonless {
        return AmbientSeasonSignal::default();
    }
    AmbientSeasonSignal {
        season_phase: ((f32::from(s.sub_season_index) + s.sub_season_progress) / 12.0)
            .clamp(0.0, 1.0),
        temp_offset: if s.snow_override { -5.0 } else { 0.0 },
        foliage_tint_mul: s.foliage_tint,
        precip_override: None,
    }
}

/// Live [`AcousticEnvironment`] snapshot for one frame: rain humidity
/// (`0.35 + 0.55 * rain_level`), seasonal snow absorption read from the
/// same `SSN1` ambience the VFX director consumes, and the ridge probes
/// marched on the throttled cadence. `AudioCmd::SetEnvironment` is only
/// submitted when the snapshot actually differs from the last send, so a
/// steady clear-summer frame costs one compare.
pub(in crate::window) fn sync_acoustic_environment_frame(
    live: &LiveSession,
    eye: [f32; 3],
    probes: &mut Vec<TerrainEchoProbe>,
    probe_epoch: &mut u64,
    env_sent: &mut Option<AcousticEnvironment>,
) {
    let world_tick = live.world_time_ticks();
    let epoch = world_tick / ACOUSTIC_PROBE_TICKS;
    if epoch != *probe_epoch {
        *probe_epoch = epoch;
        *probes = terrain_echo_probes(live, eye);
    }
    let env = acoustic_environment_snapshot(live.world.rain_level, &live.season_ambience, probes);
    if env_sent.as_ref() != Some(&env) {
        let _ = live.submit_audio_cmd_nonblocking(AudioCmd::SetEnvironment {
            environment: env.clone(),
        });
        *env_sent = Some(env);
    }
}

/// Pure [`AcousticEnvironment`] builder: live rain strength becomes
/// humidity (`0.35 + 0.55 * rain_level`, the damp-air curve the spatial
/// engine's absorption model expects), the `SSN1` ambience's snow amount
/// becomes snow acoustic absorption, and the marched ridge probes ride
/// along unchanged. Non-finite rain fails closed to the dry reference.
pub(in crate::window) fn acoustic_environment_snapshot(
    rain_level: f32,
    season: &SeasonAmbienceInput,
    probes: &[TerrainEchoProbe],
) -> AcousticEnvironment {
    let rain = if rain_level.is_finite() {
        rain_level.clamp(0.0, 1.0)
    } else {
        0.0
    };
    AcousticEnvironment {
        humidity: (0.35 + 0.55 * rain).clamp(0.0, 1.0),
        snow_acoustic_absorption: season.snow_amount().clamp(0.0, 1.0),
        terrain_probes: probes.to_vec(),
    }
}

/// March horizontal rays at chest height through the loaded chunk columns
/// around `eye` and report the first enclosing ridge/cliff per azimuth as
/// a [`TerrainEchoProbe`] — the reflector candidates
/// `compute_valley_echo_taps` turns into valley slapback taps. Only hits
/// inside its useful `60..=350` block band are kept (at most two, strongest
/// first is the engine's job); open flat terrain and sealed caves yield an
/// empty list, which is the honest "no reflector" answer.
pub(in crate::window) fn terrain_echo_probes(live: &LiveSession, eye: [f32; 3]) -> Vec<TerrainEchoProbe> {
    let mut probes = Vec::with_capacity(2);
    if !eye.iter().all(|v| v.is_finite()) {
        return probes;
    }
    let eye_i = [
        eye[0].floor() as i32,
        (eye[1] + 1.0).floor() as i32,
        eye[2].floor() as i32,
    ];
    let mut cached = None;
    'azimuths: for k in 0..ACOUSTIC_PROBE_AZIMUTHS {
        let azimuth_deg = k as f32 * 45.0;
        let (sin_az, cos_az) = azimuth_deg.to_radians().sin_cos();
        for step in 1..=ACOUSTIC_PROBE_MAX_BLOCKS {
            let x = eye_i[0] + (sin_az * step as f32).round() as i32;
            let z = eye_i[2] + (cos_az * step as f32).round() as i32;
            let solid = live
                .world
                .get_block_state_column_cached(x, eye_i[1], z, &mut cached)
                .is_some_and(|state| !live.world.blocks.is_air(state));
            if solid {
                let distance = step as f32;
                if (60.0..=350.0).contains(&distance) {
                    probes.push(TerrainEchoProbe {
                        distance_blocks: distance,
                        azimuth_deg,
                    });
                }
                continue 'azimuths;
            }
        }
    }
    probes.truncate(2);
    probes
}

/// Live precipitation kind for the ambient emit gates — thunder only when
/// the storm level is actually up, matching `WeatherKind`'s three lanes.
pub(in crate::window) fn ambient_weather_kind(live: &LiveSession) -> WeatherKind {
    let rain = live.world.rain_level;
    let thunder = live.world.thunder_level;
    if rain.is_finite() && rain > 0.0 {
        if thunder.is_finite() && thunder > 0.0 {
            WeatherKind::Thunder
        } else {
            WeatherKind::Rain
        }
    } else {
        WeatherKind::Clear
    }
}

/// Build the [`LeafCanopySite`] for one canopy centre the nature-ambience
/// scan retained: the spawn cell is the air block directly below the
/// foliage, `ground_y` is the first solid block scanning down (capped),
/// and `below_is_air` fails closed on unloaded columns. `texture_rgb` and
/// `foliage_tint_rgb` stay neutral — the season signal's foliage tint and
/// autumn ramp carry the colour for these opt-in ambient particles.
pub(in crate::window) fn leaf_canopy_site(live: &LiveSession, canopy_center: [f32; 3]) -> LeafCanopySite {
    let px = canopy_center[0].floor() as i32;
    let py = (canopy_center[1] - 1.0).floor() as i32;
    let pz = canopy_center[2].floor() as i32;
    let pos = [px as f32 + 0.5, py as f32 + 0.5, pz as f32 + 0.5];
    let below_is_air = live
        .world
        .get_block_state(px, py, pz)
        .is_some_and(|state| live.world.blocks.is_air(state));
    let mut ground_y = pos[1];
    let mut cached = None;
    for dy in 0..=24 {
        let sy = py - dy;
        match live
            .world
            .get_block_state_column_cached(px, sy, pz, &mut cached)
        {
            Some(state) if !live.world.blocks.is_air(state) => {
                ground_y = sy as f32 + 1.0;
                break;
            }
            Some(_) => {}
            None => break,
        }
    }
    LeafCanopySite {
        pos,
        texture_rgb: [1.0; 3],
        foliage_tint_rgb: [1.0; 3],
        ground_y,
        below_is_air,
    }
}

/// One seasonal emit pass on the 20 Hz world clock: falling leaves under
/// the canopy sites the nature-ambience scan already retains, and sunbeam
/// dust motes on a small sky-light probe ring at chest height. The emit
/// functions gate internally on the [`AmbientSeasonSignal`] — autumn
/// raises `leaf_rate_scale`, spring raises `dust_mote_scale`, winter's
/// `snow_amount` drives the director's free-roam motes in `tick` — so the
/// season coupling lands here for free. Only called while
/// `AmbientVfxPreset` is active.
pub(in crate::window) fn emit_ambient_season_sites(
    ambient: &mut AmbientVfxDirector,
    live: &LiveSession,
    signal: &AmbientSeasonSignal,
    camera: &Camera,
) {
    let tick = live.world_time_ticks();
    let weather = ambient_weather_kind(live);
    for canopy in live.nature_env.leaf_blocks.iter().take(AMBIENT_LEAF_SITES) {
        let site = leaf_canopy_site(live, *canopy);
        ambient.emit_falling_leaf(&site, signal, weather, tick);
    }
    let eye = camera.position;
    if !eye.iter().all(|v| v.is_finite()) {
        return;
    }
    let daylight = 1.0
        - crate::lightmap::vanilla_sky_darken(
            live.world_time_ticks(),
            live.world.rain_level,
            live.world.thunder_level,
        );
    let is_day = daylight > 0.35;
    for [ox, oz] in SUNBEAM_PROBE_OFFSETS {
        let px = (eye[0] + ox).floor() as i32;
        let py = (eye[1] + 1.2).floor() as i32;
        let pz = (eye[2] + oz).floor() as i32;
        let cell = [px as f32 + 0.5, py as f32 + 0.5, pz as f32 + 0.5];
        let (_, sky_light) = live.sample_block_and_sky_light(cell[0], cell[1], cell[2]);
        let mut adjacent_min = u8::MAX;
        for (nx, nz) in [(1.0f32, 0.0f32), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
            let (_, neighbour_sky) =
                live.sample_block_and_sky_light(cell[0] + nx, cell[1], cell[2] + nz);
            adjacent_min = adjacent_min.min(neighbour_sky);
        }
        ambient.emit_sunbeam_mote(
            &SunbeamCell {
                pos: cell,
                sky_light,
                adjacent_min_sky_light: adjacent_min,
                is_day,
            },
            signal,
            tick,
        );
    }
}

/// Local sky-light enclosure `0..=1` around the camera: `1` deep inside a
/// sealed cave, `0` under open sky, partial at cave mouths and skylight
/// shafts. Five samples (eye cell plus a two-block ring) keep one lit
/// cell from reading fully enclosed; the result feeds
/// [`VolumetricFrame::cave_amount`](crate::atmosphere::VolumetricFrame)
/// through `GpuRenderer::set_world_env_cave_amount`.
pub(in crate::window) fn cave_amount_probe(live: &LiveSession, eye: [f32; 3]) -> f32 {
    if !eye.iter().all(|v| v.is_finite()) {
        return 0.0;
    }
    let mut sky_sum = 0.0f32;
    for [ox, oz] in CAVE_PROBE_OFFSETS {
        let (_, sky_light) = live.sample_block_and_sky_light(eye[0] + ox, eye[1], eye[2] + oz);
        sky_sum += f32::from(sky_light.min(15)) / 15.0;
    }
    (1.0 - sky_sum / CAVE_PROBE_OFFSETS.len() as f32).clamp(0.0, 1.0)
}

/// One [`AmbientParticle`] → one camera-facing [`VanillaParticleQuad`] on
/// the shared particle sprite. The director's kinds carry their own rgb /
/// alpha payloads; sizes follow the same gentle-fade convention as
/// [`push_nature_particle`] so expiring particles do not pop.
pub(in crate::window) fn push_ambient_vfx_particle(
    quads: &mut Vec<VanillaParticleQuad>,
    particle: &AmbientParticle,
    right: [f32; 3],
    up: [f32; 3],
) {
    let life = (particle.age_sec / particle.ttl_sec.max(1e-3)).clamp(0.0, 1.0);
    let fade = 1.0 - life * life;
    let (mut color, half, flat) = match particle.kind {
        AmbientParticleKind::FallingLeaf { rgb, .. } => {
            ([rgb[0], rgb[1], rgb[2], particle.base_alpha], 0.05, false)
        }
        AmbientParticleKind::SunbeamMote { rgb, .. } => {
            ([rgb[0], rgb[1], rgb[2], particle.base_alpha], 0.04, false)
        }
        AmbientParticleKind::WaterfallMist { mist_alpha } => (
            [0.9, 0.93, 1.0, mist_alpha.clamp(0.0, 1.0) * 0.6],
            0.15,
            false,
        ),
        AmbientParticleKind::CaveDrip { rgb } => {
            ([rgb[0], rgb[1], rgb[2], particle.base_alpha], 0.03, false)
        }
        AmbientParticleKind::ValleyMist { rgb, .. } => (
            [rgb[0], rgb[1], rgb[2], particle.base_alpha * 0.5],
            0.4,
            true,
        ),
        AmbientParticleKind::SnowMote { .. } => {
            ([0.92, 0.95, 1.0, particle.base_alpha], 0.03, false)
        }
    };
    color[3] *= fade;
    if !color.iter().all(|v| v.is_finite()) {
        return;
    }
    if flat {
        push_flat_ring(quads, particle.pos, half, color);
    } else {
        push_billboard(quads, particle.pos, right, up, half, color);
    }
}

/// Vanilla `TerrainParticle.getLightColor`: block debris dims under the
/// world's own light instead of rendering fullbright. The sample is
/// read-only — `TerrainParticle.getLightColor` asks the level at the
/// particle's own `(floor(x), floor(y), floor(z))` and does no integration,
/// so this reads that pair directly instead of staging a scratch particle
/// step through a zero-tick `step_particle_20hz_with_collision` pass just to
/// read the packed word back out. Each emitted quad's colour is scaled by
/// [`crate::renderer::vanilla_light_brightness`]. Quads are matched to
/// particles by replaying `append_billboard_quads_with_uvs`' skip predicate
/// in order, so `base` must be the scratch length before the vanilla
/// billboards staged.
pub(in crate::window) fn tint_terrain_particle_quads_with_world_light(
    live: &LiveSession,
    world: &VanillaParticleWorld,
    quads: &mut [VanillaParticleQuad],
    base: usize,
) {
    let daylight = 1.0
        - crate::lightmap::vanilla_sky_darken(
            live.world_time_ticks(),
            live.world.rain_level,
            live.world.thunder_level,
        );
    let mut emitted = 0usize;
    for particle in world.particles() {
        let size = particle.billboard_half_size();
        // Same skip predicate `append_billboard_quads_with_uvs` applies:
        // non-positive/non-finite size or non-finite positions emit nothing.
        let emits = size.is_finite() && size > 0.0 && particle.pos.iter().all(|v| v.is_finite());
        if !emits {
            continue;
        }
        if let Some(terrain) = particle.terrain.as_ref() {
            let [x, y, z] = terrain.ticks.pos;
            // Floor in `f64` first, then hand the sample the same `i32` the
            // probe's sampler used: `sample_block_and_sky_light` floors its
            // `f32` input again, and skipping the `i32` round trip would let
            // `f64 -> f32` rounding at extreme coordinates move the sample a
            // block off the integer cell vanilla asks for.
            let (block_light, sky_light) = live.sample_block_and_sky_light(
                (x.floor() as i32) as f32,
                (y.floor() as i32) as f32,
                (z.floor() as i32) as f32,
            );
            let brightness =
                crate::renderer::vanilla_light_brightness(block_light, sky_light, daylight);
            if let Some(quad) = quads.get_mut(base + emitted) {
                for channel in &mut quad.color[..3] {
                    *channel = (*channel * brightness).clamp(0.0, 4.0);
                }
            }
        }
        emitted += 1;
    }
}

/// `Arc<HudMap>` for one world map id — the same projection
/// `LiveSession::sync_hud_map` applies to the held map (icon `display.name`
/// NBT through `nbt_text`), cached on
/// [`LiveEntityRenderCache::map_snapshots`] and reused while the underlying
/// `TrackedMap` fields are unchanged so the renderer's `Arc`-identity
/// texture cache stays warm.
pub(in crate::window) fn live_map_snapshot(
    cache: &mut LiveEntityRenderCache,
    live: &LiveSession,
    id: i32,
) -> Option<Arc<megu_ui::state::HudMap>> {
    let map = live.world.maps.get(&id)?;
    let icons = map
        .icons
        .iter()
        .map(|icon| megu_ui::state::HudMapIcon {
            kind: icon.kind,
            x: icon.x,
            z: icon.z,
            direction: icon.direction,
            label: icon
                .name_nbt
                .as_deref()
                .and_then(crate::live_session::nbt_text),
        })
        .collect::<Vec<_>>();
    if let Some(old) = cache.map_snapshots.get(&id) {
        if old.scale == map.scale
            && old.locked == map.locked
            && Arc::ptr_eq(&old.pixels, &map.pixels)
            && old.icons == icons
        {
            return Some(old.clone());
        }
    }
    let snapshot = Arc::new(megu_ui::state::HudMap {
        id,
        scale: map.scale,
        locked: map.locked,
        pixels: map.pixels.clone(),
        icons,
    });
    cache.map_snapshots.insert(id, snapshot.clone());
    Some(snapshot)
}

/// One live map surface a frame draws: the map's `Arc` snapshot (the
/// renderer's texture cache keys on that identity), the pose op chain relative
/// to `parent`, the pass space it belongs to and its baked light colour.
///
/// The records are owned because [`crate::renderer::LiveMapStageRequest`]
/// borrows its `HudMap`/pose ops: the map set has to be fully collected before
/// any request references it (a growing `Vec` would invalidate earlier
/// borrows).
pub(in crate::window) struct OwnedMapStage {
    pub(in crate::window) map: Arc<megu_ui::state::HudMap>,
    pub(in crate::window) pose_ops: Vec<MapPoseOp>,
    parent: crate::Mat4,
    pub(in crate::window) viewmodel_space: bool,
    pub(in crate::window) kind: LiveMapSurfaceKind,
    light_rgb: [f32; 3],
}

/// `ItemInHandRenderer.renderMap` / `ItemFrameRenderer.render` map branch as a
/// pure projection: the first-person held map and every tracked item frame
/// whose `DATA_ITEM` stack carries a `minecraft:map_id` component, resolved
/// into [`OwnedMapStage`] records.
///
/// No device and no renderer: the GPU half is
/// [`GpuRenderer::stage_live_maps`], which uploads a texture only for a map
/// `Arc` it has never seen. Staging this set once per rendered frame is what
/// keeps a held or framed map on screen — the renderer drains its staged
/// batches every frame, so a scene that stops re-staging loses the surface.
pub(in crate::window) fn live_map_stages(
    ui: &UiState,
    live: Option<&LiveSession>,
    entity_cache: &mut LiveEntityRenderCache,
    viewmodel: &FirstPersonViewmodel,
    camera_pos: [f32; 3],
) -> Vec<OwnedMapStage> {
    let daylight = live.map_or(0.0, |live| {
        1.0 - crate::lightmap::vanilla_sky_darken(
            live.world_time_ticks(),
            live.world.rain_level,
            live.world.thunder_level,
        )
    });

    let mut staged: Vec<OwnedMapStage> = Vec::new();

    if let (Some(map), Some(live)) = (ui.hud.held_map.clone(), live) {
        let vm = viewmodel.clone();
        let transform = viewmodel_transform_chain_with(&vm, ArmModel::Wide, false, None).compose();
        let parent = hand_transform_mat4(&transform);
        let offhand_snap = live.live_offhand_snapshot();
        let offhand_empty = offhand_snap.is_none();
        let offhand_map = offhand_snap
            .as_ref()
            .is_some_and(|stack| stack.item_name.contains("map"));
        let main_hand_map = live
            .hud
            .hotbar
            .get(live.hud.selected_slot)
            .and_then(|s| s.as_deref())
            .is_some_and(|name| name.contains("map"));
        let main_hand_left = live.client_information_options().main_hand == 0;
        // Vanilla `ItemInHandRenderer.renderArmWithItem`: a main-hand map with
        // an empty off-hand renders two-handed; otherwise it renders one-handed
        // on whichever arm actually holds the map.
        let two_handed = main_hand_map && offhand_empty;
        let map_on_right_arm = if main_hand_map || !offhand_map {
            !main_hand_left
        } else {
            main_hand_left
        };
        // `MapItemRenderer` lights the held surface with the block/sky
        // light at the camera — the same probe `sample_live_entity_light`
        // uses.
        let (block_light, sky_light) =
            live.sample_block_and_sky_light(camera_pos[0], camera_pos[1] + 1.62, camera_pos[2]);
        let brightness =
            crate::renderer::vanilla_light_brightness(block_light, sky_light, daylight);
        staged.push(OwnedMapStage {
            map,
            pose_ops: if two_handed {
                two_handed_map_pose(vm.use_ticks, 1.0 - vm.equip_progress, vm.swing_progress)
            } else {
                one_handed_map_pose(
                    map_on_right_arm,
                    1.0 - vm.equip_progress,
                    vm.swing_progress,
                )
            },
            parent,
            viewmodel_space: true,
            kind: LiveMapSurfaceKind::FirstPerson,
            light_rgb: [brightness, brightness, brightness],
        });
    }

    if let Some(live) = live {
        let mut used_map_ids: Vec<i32> = Vec::new();
        for (&eid, tracked) in &live.world.entities {
            let entity_name = protocol_767_entity_name(tracked.entity_type);
            let glow = entity_name == Some("minecraft:glow_item_frame");
            if !glow && entity_name != Some("minecraft:item_frame") {
                continue;
            }
            let Some(visual) = live.world.entity_visual_state(eid) else {
                continue;
            };
            // Invisible entities are not rendered at all unless the glowing
            // flag forces the outline pass — the frame's map goes with it.
            if visual.invisible && !visual.glowing {
                continue;
            }
            let Some(frame) = visual.item_frame else {
                continue;
            };
            let Some(map_id) = frame.map_id else {
                continue;
            };
            let (Some(map), Some(normal)) = (
                live_map_snapshot(entity_cache, live, map_id),
                item_frame_direction_normal(tracked.spawn_data),
            ) else {
                continue;
            };
            let sample = entity_cache.entity_interpolation.get(&eid);
            let position = sample.map_or(tracked.pos, |sample| sample.position);
            let origin = [position[0] as f32, position[1] as f32, position[2] as f32];
            let yaw = sample.map_or(tracked.yaw_deg, |sample| sample.body_yaw);
            let pitch = sample.map_or(tracked.pitch_deg, |sample| sample.pitch);
            // `glg`'s entity-level ops: the anchor translate
            // ([`item_frame_anchor`] — negated `getRenderOffset` composed
            // with `T(dir*0.46875)`), then `XP(xRot)` and `YP(180 - yRot)` —
            // the parent [`item_frame_map_pose`] hangs its ops under.
            let mut parent_chain = HandTransformChain::new();
            parent_chain.push(HandTransformOp::Translate(item_frame_anchor(
                normal, origin,
            )));
            parent_chain.push(HandTransformOp::RotateX(pitch.to_radians()));
            parent_chain.push(HandTransformOp::RotateY((180.0 - yaw).to_radians()));
            // `item_frame_map_light`: glow frames force `15728850`; every
            // other frame keeps the entity's packed light, decoded through
            // the same brightness ramp the held map uses.
            let (block_light, sky_light) =
                entity_packed_light(live, eid, origin, live_entity_on_fire(live, eid));
            let packed =
                item_frame_map_light(glow, i32::from(block_light) | (i32::from(sky_light) << 4));
            let frame_brightness = if packed == ITEM_FRAME_GLOW_MAP_LIGHT {
                1.0
            } else {
                crate::renderer::vanilla_light_brightness(block_light, sky_light, daylight)
            };
            used_map_ids.push(map_id);
            staged.push(OwnedMapStage {
                map,
                pose_ops: item_frame_map_pose(visual.invisible, frame.rotation, true),
                parent: hand_transform_mat4(&parent_chain.compose()),
                viewmodel_space: false,
                kind: LiveMapSurfaceKind::ItemFrame,
                light_rgb: [frame_brightness, frame_brightness, frame_brightness],
            });
        }
        // Snapshots for ids no frame references any more are dead weight —
        // the cache must not grow with session history.
        entity_cache
            .map_snapshots
            .retain(|id, _| used_map_ids.contains(id));
    }

    staged
}

/// [`live_map_stages`] plus the renderer hand-off: hand every projected map
/// surface to [`GpuRenderer::stage_live_maps`], which owns the composed
/// 128×128 texture upload (cached by `Arc` identity) and the batch rings the
/// world/viewmodel passes draw. The screen-space quad
/// (`set_held_map_overlay`) stays the fallback for a renderer-less frame.
pub(in crate::window) fn stage_live_held_map(
    ui: &UiState,
    live: Option<&LiveSession>,
    entity_cache: &mut LiveEntityRenderCache,
    assets: Option<&crate::vanilla_assets_bridge::VanillaRuntimeAssets>,
    camera_pos: [f32; 3],
    renderer: &mut GpuRenderer,
) {
    let atlas = assets
        .map(|a| &a.atlas_extras)
        .filter(|atlas| atlas.from_jar_count() > 0);
    // The pose chain reads the hand animation the frame will draw with, and
    // the renderer is borrowed mutably for the staging below.
    let viewmodel = renderer.first_person_viewmodel().clone();
    let staged = live_map_stages(ui, live, entity_cache, &viewmodel, camera_pos);
    let requests: Vec<LiveMapStageRequest<'_>> = staged
        .iter()
        .map(|stage| LiveMapStageRequest {
            map: &stage.map,
            assets: atlas,
            pose_ops: &stage.pose_ops,
            parent: stage.parent,
            viewmodel_space: stage.viewmodel_space,
            kind: stage.kind,
            light_rgb: stage.light_rgb,
        })
        .collect();
    renderer.stage_live_maps(&requests);
}

pub(in crate::window) fn push_nature_particle(
    quads: &mut Vec<VanillaParticleQuad>,
    particle: &NatureParticle,
    right: [f32; 3],
    up: [f32; 3],
) {
    // Gentle tail fade so expiring particles do not pop; the sim owns
    // TTL expiry either way.
    let life = (particle.age_sec / particle.ttl_sec.max(1e-3)).clamp(0.0, 1.0);
    let fade = 1.0 - life * life;
    let (mut color, half, flat) = match particle.kind {
        NatureParticleKind::FallingLeaf { rgb, .. } => {
            ([rgb[0], rgb[1], rgb[2], 0.85], 0.05, false)
        }
        NatureParticleKind::SakuraPetal { rgb, .. } => {
            ([rgb[0], rgb[1], rgb[2], 0.85], 0.045, false)
        }
        NatureParticleKind::Firefly { glow_rgb, .. } => {
            ([glow_rgb[0], glow_rgb[1], glow_rgb[2], 0.9], 0.03, false)
        }
        NatureParticleKind::RainRipple { radius, max_radius } => {
            let alpha = 0.45 * (1.0 - radius / max_radius.max(1e-3)).clamp(0.0, 1.0);
            ([0.70, 0.82, 0.95, alpha], radius.max(0.01), true)
        }
        NatureParticleKind::WaterfallMist { alpha } => {
            ([0.9, 0.93, 1.0, alpha.clamp(0.0, 1.0) * 0.6], 0.15, false)
        }
        NatureParticleKind::SnowMote { .. } => ([0.92, 0.95, 1.0, 0.8], 0.03, false),
    };
    color[3] *= fade;
    if flat {
        push_flat_ring(quads, particle.pos, half, color);
    } else {
        push_billboard(quads, particle.pos, right, up, half, color);
    }
}

/// VFX1 `ParticleDraw` → quad honoring the recorded orientation:
/// camera billboards apply the in-plane `rotation`, velocity-stretched
/// particles become streaks along their motion, and flat decals lie on
/// XZ. `AxisAligned` has no fixed axis stored on the draw, so it shares
/// the camera billboard path.
pub(in crate::window) fn push_vfx_particle(
    quads: &mut Vec<VanillaParticleQuad>,
    particle: &ParticleDraw,
    right: [f32; 3],
    up: [f32; 3],
    forward: [f32; 3],
) {
    let half = particle.size.max(0.005);
    match particle.orientation {
        ParticleOrientation::FlatGroundDecal => {
            push_flat_ring(quads, particle.pos, half, particle.rgba);
        }
        ParticleOrientation::VelocityStretched => {
            let speed = (particle.velocity[0] * particle.velocity[0]
                + particle.velocity[1] * particle.velocity[1]
                + particle.velocity[2] * particle.velocity[2])
                .sqrt();
            if speed > 1e-4 {
                // Streak axis along the velocity (longer when faster);
                // the cross axis stays as camera-perpendicular as the
                // motion allows.
                let axis_u = particle.velocity.map(|v| v / speed * (half + speed * 0.5));
                let cx = axis_u[1] * forward[2] - axis_u[2] * forward[1];
                let cy = axis_u[2] * forward[0] - axis_u[0] * forward[2];
                let cz = axis_u[0] * forward[1] - axis_u[1] * forward[0];
                let len = (cx * cx + cy * cy + cz * cz).sqrt();
                let axis_v = if len > 1e-6 {
                    [cx / len * half, cy / len * half, cz / len * half]
                } else {
                    up.map(|u| u * half)
                };
                push_particle_quad(quads, particle.pos, axis_u, axis_v, particle.rgba);
            } else {
                push_billboard(quads, particle.pos, right, up, half, particle.rgba);
            }
        }
        _ => {
            // CameraBillboard + AxisAligned: rotate the billboard axes
            // in-plane by `rotation`.
            let (sin, cos) = particle.rotation.sin_cos();
            let r2 = [
                right[0] * cos + up[0] * sin,
                right[1] * cos + up[1] * sin,
                right[2] * cos + up[2] * sin,
            ];
            let u2 = [
                up[0] * cos - right[0] * sin,
                up[1] * cos - right[1] * sin,
                up[2] * cos - right[2] * sin,
            ];
            push_particle_quad(
                quads,
                particle.pos,
                r2.map(|v| v * half),
                u2.map(|v| v * half),
                particle.rgba,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use megu_client::world::{ChunkColumn, StoredSection};
    use megu_client_mesh::ber_instancing::VanillaParticleKind;
    use megu_client_mesh::firework_particles::{
        step_particle_20hz_with_collision, VanillaParticleLight, VanillaParticleStep,
    };

    /// Air column at `(0, 0)` whose every section carries the supplied
    /// `(block, sky)` light pair — the terrain-particle probe reads nothing
    /// else from the world.
    fn session_with_light(block_light: u8, sky_light: u8) -> LiveSession {
        let mut live = LiveSession::offline_with_null_audio();
        let state_count = live.world.state_count;
        let sections = (0..live.world.dimension.section_count())
            .map(|_| StoredSection {
                palette: megu_kernel::PalettedSection::new_single_bounded(0, state_count)
                    .expect("the air state must fit the palette bound"),
                block_light: megu_client_mesh::CompactLight::Uniform(block_light),
                sky_light: megu_client_mesh::CompactLight::Uniform(sky_light),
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
        live
    }

    /// `TerrainParticle.getLightColor` parity: the direct
    /// `sample_block_and_sky_light` read the staging path now uses must match
    /// the packed light word the zero-tick
    /// `step_particle_20hz_with_collision` probe produced — same layers, same
    /// `vanilla_light_brightness`, same tinted quads.
    #[test]
    fn terrain_particle_light_matches_the_zero_tick_step_probe() {
        let live = session_with_light(11, 5);
        // A `TerrainParticle` at a fixed spot inside the loaded column.
        let mut world = VanillaParticleWorld::new();
        assert!(world.spawn_block_particle(
            VanillaParticleKind::Block.protocol_id(),
            [0.5, 0.5, 0.5],
            [0.0, 0.0, 0.0],
            1,
            None,
            0xA11CE,
        ));
        let mut quads: Vec<VanillaParticleQuad> = Vec::new();
        world.append_billboard_quads_with_uvs(
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            |_, _| [0.0; 4],
            &mut quads,
        );
        assert_eq!(quads.len(), 1, "one block particle stages one quad");
        let untinted = quads[0].color;

        // The probe this replaced: a zero-tick `step_particle_20hz_with_collision`
        // pass whose only effect was `world_light`, unpacked to its two layers.
        let terrain = world.particles()[0]
            .terrain
            .as_ref()
            .expect("a block spawn carries `VanillaTerrainParticle` state");
        let mut step = VanillaParticleStep {
            ticks: terrain.ticks,
            fullbright: false,
            world_light: 0,
        };
        step_particle_20hz_with_collision(&mut step, 0, &mut |_| Vec::new(), &mut |x, y, z| {
            let (block_light, sky_light) =
                live.sample_block_and_sky_light(x as f32, y as f32, z as f32);
            Some(VanillaParticleLight {
                block_light,
                sky_light,
            })
        });
        let word = step.world_light;
        let block_light = ((word >> 4) & 0xF) as u8;
        let sky_light = ((word >> 20) & 0xF) as u8;
        assert_eq!(
            (block_light, sky_light),
            (11, 5),
            "the probe must read the loaded column's own light nibbles"
        );
        let daylight = 1.0
            - crate::lightmap::vanilla_sky_darken(
                live.world_time_ticks(),
                live.world.rain_level,
                live.world.thunder_level,
            );
        let expected = crate::renderer::vanilla_light_brightness(block_light, sky_light, daylight);

        tint_terrain_particle_quads_with_world_light(&live, &world, &mut quads, 0);
        for (channel, &base) in untinted.iter().enumerate().take(3) {
            let want = (base * expected).clamp(0.0, 4.0);
            assert!(
                (quads[0].color[channel] - want).abs() < 1e-6,
                "channel {channel}: {} != {want}",
                quads[0].color[channel]
            );
        }
        assert_eq!(quads[0].color[3], untinted[3], "alpha must not move");
    }
}
