// SPDX-License-Identifier: LGPL-3.0-or-later
//! Client-side 20 Hz physics prediction (`client-kernel`), scripted movement loop,
//! and headless Protocol 767 session runner.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use megu_core::pose_ray::PlayerPoseDimensions;
use megu_kernel::player_physics::{
    step_player_physics, PlayerInputState, PlayerPhysicsState, SurfaceKind,
};
use megu_kernel::raycast::{raycast_blocks, RayBlockShapes};
use megu_kernel::{Aabb, FluidClipMode, RayHit};

use crate::cli::{CliConfig, ScriptMode};
use crate::lod::LodManager;
use crate::protocol::{
    offline_uuid, parse_uuid, DimensionMeta, PlayEvent, ProtocolClient, TeleportSync,
};
use crate::world::{BlockTable, WorldState};

/// `GameType.SPECTATOR`'s id in the `login`/`update_game_mode` payloads
/// (`0` survival, `1` creative, `2` adventure, `3` spectator).
pub const SPECTATOR_GAME_MODE: u8 = 3;
/// `ClientboundPlayerAbilitiesPacket` flags bit `0x02` is `Abilities.flying`.
pub const ABILITIES_FLYING_FLAG: u8 = 0x02;
pub const PLAYER_MAX_UP_STEP: f32 = 0.6;
pub const GRAVITY: f64 = 0.08;
pub const AIR_DRAG_Y: f64 = 0.98;
pub const WATER_VERTICAL_DRAG: f64 = 0.800000011920929;
pub const JUMP_VELOCITY: f64 = 0.42;

#[derive(Clone, Copy, Debug, Default)]
pub struct TickInput {
    pub forward: f64,
    pub strafe: f64,
    pub jump: bool,
    pub yaw_delta: f32,
    pub pitch_delta: f32,
    pub sneak: bool,
    pub sprint: bool,
    /// Vanilla elytra deploy: the caller sets this on a jump press while
    /// airborne with an elytra equipped (the kernel has no inventory, so
    /// the equipment gate stays with the input producer).
    pub start_elytra: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct StepOutcome {
    pub pos: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub on_ground: bool,
    pub in_fluid: bool,
    pub horizontal_collision: bool,
    pub stepped_up: bool,
}

#[derive(Clone, Debug)]
pub struct PlayerPhysics {
    pub pos: [f64; 3],
    pub vel: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub on_ground: bool,
    pub in_water: bool,
    pub in_lava: bool,
    /// `Player.abilities.flying` from `ClientboundPlayerAbilitiesPacket`: the
    /// authority for creative/spectator flight, and the input that keeps the
    /// shift key from resolving to `Crouching` while airborne in flight.
    abilities_flying: bool,
    /// `Player.abilities.flyingSpeed` from `ClientboundPlayerAbilitiesPacket`.
    flying_speed: f32,
    kernel_state: PlayerPhysicsState,
}

fn surface_kind(world: &WorldState, pos: [i32; 3]) -> SurfaceKind {
    let Some(state_id) = world.get_block_state(pos[0], pos[1], pos[2]) else {
        return SurfaceKind::Normal;
    };
    let name = world
        .registry
        .as_ref()
        .and_then(|registry| registry.state_name(state_id).ok());
    match name {
        Some(name) => {
            // Vanilla exact names whose physics is per-block rather than a
            // name family (`minecraft:ice` is not `*_ice`; `minecraft:powder_snow`
            // has no modded naming convention). Everything else — the whole
            // `#minecraft:climbable` tag and its modded analogues — resolves
            // through one namespace-agnostic family rule.
            let exact = match name {
                "minecraft:ice" => SurfaceKind::Ice,
                "minecraft:packed_ice" => SurfaceKind::PackedIce,
                "minecraft:blue_ice" => SurfaceKind::BlueIce,
                "minecraft:slime_block" => SurfaceKind::Slime,
                "minecraft:honey_block" => SurfaceKind::Honey,
                "minecraft:soul_sand" => SurfaceKind::SoulSand,
                "minecraft:powder_snow" => SurfaceKind::PowderSnow,
                _ => SurfaceKind::Normal,
            };
            if exact != SurfaceKind::Normal {
                exact
            } else {
                let family = family_surface_kind(name);
                if family != SurfaceKind::Normal {
                    family
                } else {
                    surface_kind_by_state_id(state_id)
                }
            }
        }
        None => surface_kind_by_state_id(state_id),
    }
}

/// Pre-registry fallback: the vanilla 1.21.1 state-id ranges of the surface
/// families, used by `BlockTable::builtin()` when no version-pack registry is
/// open and therefore no name exists to classify.
fn surface_kind_by_state_id(state_id: u32) -> SurfaceKind {
    match state_id {
        5780 => SurfaceKind::Ice,
        10746 => SurfaceKind::PackedIce,
        12941 => SurfaceKind::BlueIce,
        10364 => SurfaceKind::Slime,
        19445 => SurfaceKind::Honey,
        5850 => SurfaceKind::SoulSand,
        2004 => SurfaceKind::Cobweb,
        4654..=4661 => SurfaceKind::Ladder,
        6837..=6868 => SurfaceKind::Vine,
        // weeping_vines(18611..=18636) + plant(18637),
        // twisting_vines(18638..=18663) + plant(18664).
        18611..=18664 => SurfaceKind::Vine,
        // cave_vines(24769..=24820) + plant(24821..=24822).
        24769..=24822 => SurfaceKind::Vine,
        18372..=18403 => SurfaceKind::Scaffolding,
        22318 => SurfaceKind::PowderSnow,
        _ => SurfaceKind::Normal,
    }
}

/// Namespace-agnostic surface classification for a registry name.
///
/// Vanilla owner: the `#minecraft:climbable` tag (ladder, scaffolding and the
/// vine family: `vine`, `weeping_vines`, `weeping_vines_plant`,
/// `twisting_vines`, `twisting_vines_plant`, `cave_vines`,
/// `cave_vines_plant`) plus the per-block classes `SurfaceKind` already models
/// (ice family, slime, honey, soul sand, cobweb, powder snow). Megu owner: this
/// classifier — one path-segment rule per physical family, applied to *any*
/// namespace, so `create:andesite_ladder`, `foo:brass_ladder` and
/// `bar:rope_ladder_top` climb identically and no mod id is spelled in code.
///
/// Tag-omission note: the client has no `update_tags` ingestion yet (`proto`
/// knows the packet id; nothing feeds block tags into `WorldState`), so
/// membership is derived from the path segments the vanilla tag enumerates.
/// When tag data reaches the client this is the single place to consult it,
/// with the segment rule kept as the modded fallback.
fn family_surface_kind(name: &str) -> SurfaceKind {
    let path = name.rsplit(':').next().unwrap_or(name);
    if path.ends_with("blue_ice") {
        SurfaceKind::BlueIce
    } else if path.ends_with("packed_ice") {
        SurfaceKind::PackedIce
    } else if path.ends_with("_ice") {
        SurfaceKind::Ice
    } else if path.ends_with("slime_block") {
        SurfaceKind::Slime
    } else if path.ends_with("honey_block") {
        SurfaceKind::Honey
    } else if path.ends_with("soul_sand") {
        SurfaceKind::SoulSand
    } else if any_segment_starts_with(path, "ladder") {
        SurfaceKind::Ladder
    } else if any_segment_starts_with(path, "scaffold") {
        SurfaceKind::Scaffolding
    } else if has_vine_segment(path) {
        // Every vanilla `#minecraft:climbable` vine family member climbs the
        // same way; whole-segment matching keeps `divine`-style names out.
        SurfaceKind::Vine
    } else if any_segment_starts_with(path, "cobweb")
        || path.ends_with("_web")
        || path.ends_with("-web")
    {
        SurfaceKind::Cobweb
    } else if path.ends_with("sweet_berry_bush") {
        SurfaceKind::SweetBerryBush
    } else {
        SurfaceKind::Normal
    }
}

/// Block-name path split the way mods spell families: `rope_ladder_top` and
/// `rope-ladder-top` are the same three segments.
fn any_segment_starts_with(path: &str, prefix: &str) -> bool {
    path.split(['_', '-'])
        .any(|segment| segment.starts_with(prefix))
}

/// A whole `vine`/`vines` segment, so `divine` and `vined_wood` stay Normal.
fn has_vine_segment(path: &str) -> bool {
    path.split(['_', '-'])
        .any(|segment| segment == "vine" || segment == "vines")
}

/// Evaluate the local player's synced `generic.movement_speed` without the
/// `minecraft:sprinting` modifier, since `step_player_physics` applies the
/// vanilla `1.3` sprint factor directly from `PlayerInputState::sprint`.
fn local_player_base_movement_speed(world: &WorldState) -> Option<f64> {
    let eid = world.local_player_entity_id?;
    let attr_id = WorldState::vanilla_attribute_id("minecraft:generic.movement_speed")?;
    let attr = world
        .entity_attributes
        .get(&eid)?
        .iter()
        .find(|attr| attr.attribute == attr_id)?;
    let mut add = 0.0_f64;
    let mut mult_base = 0.0_f64;
    let mut mult_total = 1.0_f64;
    for modifier in &attr.modifiers {
        if !modifier.amount.is_finite()
            || matches!(modifier.id.as_str(), "minecraft:sprinting" | "sprinting")
        {
            continue;
        }
        match modifier.operation {
            0 => add += modifier.amount,
            1 => mult_base += modifier.amount,
            2 => mult_total *= 1.0 + modifier.amount,
            _ => {}
        }
    }
    let value = (attr.base + add) * (1.0 + mult_base) * mult_total;
    Some(if value.is_finite() { value } else { attr.base })
}

impl PlayerPhysics {
    pub fn new(pos: [f64; 3], yaw: f32, pitch: f32) -> Self {
        Self {
            pos,
            vel: [0.0; 3],
            yaw,
            pitch,
            on_ground: false,
            in_water: false,
            in_lava: false,
            abilities_flying: false,
            flying_speed: PlayerPhysicsState::default().flying_speed,
            kernel_state: PlayerPhysicsState {
                pos,
                ..PlayerPhysicsState::default()
            },
        }
    }

    /// Feed the server's authoritative `Abilities.flying` (`cmu.b`) in.
    pub fn set_abilities_flying(&mut self, flying: bool) {
        self.abilities_flying = flying;
    }

    /// Feed the server's authoritative `Abilities.flyingSpeed` in.
    pub fn set_flying_speed(&mut self, speed: f32) {
        if speed.is_finite() && speed >= 0.0 {
            self.flying_speed = speed;
        }
    }

    /// `Player.getDimensions(pose)` for the pose the physics step resolved:
    /// the one owner of box size and eye offset, so the sim cannot disagree
    /// with the kernel.
    pub fn pose_dimensions(&self) -> PlayerPoseDimensions {
        self.kernel_state.pose.dimensions()
    }

    pub fn aabb(&self) -> Aabb {
        let (min, max) = self.pose_dimensions().bounds(self.pos);
        Aabb { min, max }
    }

    pub fn camera(&self) -> [f32; 3] {
        [
            self.pos[0] as f32,
            (self.pos[1] + f64::from(self.pose_dimensions().eye_height)) as f32,
            self.pos[2] as f32,
        ]
    }

    pub fn apply_teleport(&mut self, tp: &TeleportSync) -> f64 {
        let prev = self.pos;
        if tp.flags & 0x01 != 0 {
            self.pos[0] += tp.x;
        } else {
            self.pos[0] = tp.x;
        }
        if tp.flags & 0x02 != 0 {
            self.pos[1] += tp.y;
        } else {
            self.pos[1] = tp.y;
        }
        if tp.flags & 0x04 != 0 {
            self.pos[2] += tp.z;
        } else {
            self.pos[2] = tp.z;
        }
        if tp.flags & 0x08 != 0 {
            self.yaw += tp.yaw;
        } else {
            self.yaw = tp.yaw;
        }
        if tp.flags & 0x10 != 0 {
            self.pitch += tp.pitch;
        } else {
            self.pitch = tp.pitch;
        }
        self.vel = [0.0; 3];
        self.in_water = false;
        self.in_lava = false;
        self.kernel_state = PlayerPhysicsState {
            pos: self.pos,
            on_ground: self.on_ground,
            // A teleport must not clear the ability the server granted: a
            // flying player keeps descending in the standing box.
            is_creative_flying: self.abilities_flying,
            flying_speed: self.flying_speed,
            ..PlayerPhysicsState::default()
        };
        let dx = self.pos[0] - prev[0];
        let dy = self.pos[1] - prev[1];
        let dz = self.pos[2] - prev[2];
        (dx * dx + dy * dy + dz * dz).sqrt()
    }

    pub fn step(&mut self, world: &WorldState, input: TickInput) -> Result<StepOutcome, String> {
        self.yaw = (self.yaw + input.yaw_delta) % 360.0;
        self.pitch = (self.pitch + input.pitch_delta).clamp(-90.0, 90.0);

        let bx = self.pos[0].floor() as i32;
        let bz = self.pos[2].floor() as i32;
        if !world
            .columns
            .contains_key(&(bx.div_euclid(16), bz.div_euclid(16)))
        {
            return Ok(StepOutcome {
                pos: self.pos,
                yaw: self.yaw,
                pitch: self.pitch,
                on_ground: self.on_ground,
                in_fluid: false,
                horizontal_collision: false,
                stepped_up: false,
            });
        }

        // Include the entire velocity sweep, jump impulse, step-up clearance,
        // and the support probes used by the kernel's sneak edge protection.
        let bounds = self.aabb();
        let margin = self.vel.map(|velocity| velocity.abs() + 1.0);
        let sweep = Aabb {
            min: std::array::from_fn(|axis| bounds.min[axis] - margin[axis]),
            max: std::array::from_fn(|axis| bounds.max[axis] + margin[axis]),
        };
        // `Player.tick` sets `noPhysics = isSpectator()` and `Entity.move`
        // skips collision entirely while it is set, so a spectator passes
        // through solid blocks instead of being resolved against them.
        let spectator = world.game_mode == Some(SPECTATOR_GAME_MODE);
        let shapes = if spectator {
            Vec::new()
        } else {
            world.collect_collision_aabbs(sweep)
        };

        let feet = self.pos.map(|v| v.floor() as i32);
        let inside = surface_kind(world, feet);
        let surface = if matches!(
            inside,
            SurfaceKind::Ladder
                | SurfaceKind::Vine
                | SurfaceKind::Scaffolding
                | SurfaceKind::Cobweb
                | SurfaceKind::PowderSnow
                | SurfaceKind::SweetBerryBush
        ) {
            inside
        } else {
            surface_kind(
                world,
                [feet[0], (self.pos[1] - 0.500_000_1).floor() as i32, feet[2]],
            )
        };

        let defaults = PlayerPhysicsState::default();
        let movement_speed = local_player_base_movement_speed(world)
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map_or(defaults.movement_speed, |v| v.clamp(0.0, 1024.0));
        let gravity = world
            .local_player_attribute("minecraft:generic.gravity")
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map_or(defaults.gravity, |v| v.clamp(0.0, 1.0));
        let jump_strength = world
            .local_player_attribute("minecraft:generic.jump_strength")
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map_or(defaults.jump_strength, |v| v.clamp(0.0, 32.0));
        let step_height = world
            .local_player_attribute("minecraft:generic.step_height")
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map_or(defaults.step_height, |v| v.clamp(0.0, 10.0));
        let water_movement_efficiency = world
            .local_player_attribute("minecraft:generic.water_movement_efficiency")
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map_or(defaults.water_movement_efficiency, |v| {
                (v as f32).clamp(0.0, 1.0)
            });
        let sneaking_speed = world
            .local_player_attribute("minecraft:player.sneaking_speed")
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map_or(defaults.sneaking_speed, |v| (v as f32).clamp(0.0, 1.0));

        let state = PlayerPhysicsState {
            pos: self.pos,
            vel: self.vel,
            on_ground: self.on_ground,
            ultra_warm: world.dimension.name == "minecraft:the_nether",
            is_creative_flying: self.abilities_flying,
            flying_speed: self.flying_speed,
            water_movement_efficiency,
            movement_speed,
            gravity,
            jump_strength,
            step_height,
            sneaking_speed,
            ..self.kernel_state
        };
        let result = step_player_physics(
            state,
            PlayerInputState {
                // TickInput historically expressed movement in blocks/tick.
                // Convert that scale to the kernel's normalized controls.
                forward: (input.forward * 5.0) as f32,
                strafe: (input.strafe * 5.0) as f32,
                jump: input.jump,
                sneak: input.sneak,
                sprint: input.sprint,
                start_elytra: input.start_elytra,
                yaw_deg: self.yaw,
                pitch_deg: self.pitch,
            },
            surface,
            &shapes,
            |x, y, z| Ok(world.fluid_cell_at(x, y, z)),
        )
        .map_err(|e| format!("step_player_physics failed: {e:?}"))?;

        self.kernel_state = result.state;
        self.pos = result.state.pos;
        self.vel = result.state.vel;
        self.on_ground = result.state.on_ground;
        self.in_water = result.state.in_water;
        self.in_lava = result.state.in_lava;

        Ok(StepOutcome {
            pos: self.pos,
            yaw: self.yaw,
            pitch: self.pitch,
            on_ground: self.on_ground,
            in_fluid: self.in_water || self.in_lava,
            horizontal_collision: result.collided_horizontal,
            stepped_up: result.stepped_up,
        })
    }

    pub fn pick_target_block(
        &self,
        world: &WorldState,
        max_distance: f64,
        fluid_mode: FluidClipMode,
    ) -> Option<RayHit> {
        let origin = [
            self.pos[0],
            self.pos[1] + f64::from(self.pose_dimensions().eye_height),
            self.pos[2],
        ];
        let yaw = f64::from(self.yaw).to_radians();
        let pitch = f64::from(self.pitch).to_radians();
        let direction = [
            -yaw.sin() * pitch.cos(),
            -pitch.sin(),
            yaw.cos() * pitch.cos(),
        ];

        raycast_blocks(origin, direction, max_distance, fluid_mode, |x, y, z| {
            let Some(state) = world.get_block_state(x, y, z) else {
                return RayBlockShapes::default();
            };
            let mut boxes = Vec::new();
            world.blocks.push_collision_aabbs(state, x, y, z, &mut boxes);
            for shape in &mut boxes {
                for axis in 0..3 {
                    let offset = f64::from([x, y, z][axis]);
                    shape.min[axis] -= offset;
                    shape.max[axis] -= offset;
                }
            }
            let fluid = world.fluid_cell_at(x, y, z);
            RayBlockShapes {
                boxes,
                is_fluid: fluid.kind.is_some(),
                is_fluid_source: fluid.kind.is_some() && fluid.amount == 8 && !fluid.falling,
            }
        })
    }
}

pub fn script_input(mode: ScriptMode, tick: u32, on_ground: bool) -> TickInput {
    match mode {
        ScriptMode::Idle => TickInput::default(),
        ScriptMode::Walk => TickInput {
            forward: 0.16,
            ..TickInput::default()
        },
        ScriptMode::Sprint => TickInput {
            forward: 0.25,
            sprint: true,
            ..TickInput::default()
        },
        ScriptMode::Jump => TickInput {
            forward: 0.10,
            jump: on_ground && tick.is_multiple_of(12),
            ..TickInput::default()
        },
        ScriptMode::Survey => TickInput {
            forward: if tick.is_multiple_of(4) { 0.08 } else { 0.0 },
            yaw_delta: 9.0,
            pitch_delta: if (tick / 10).is_multiple_of(2) {
                1.5
            } else {
                -1.5
            },
            ..TickInput::default()
        },
    }
}

#[derive(Clone, Debug)]
pub struct SessionSummary {
    pub username: String,
    pub server: String,
    /// Protocol version negotiated for this session (`767` or `777`).
    pub protocol: i32,
    pub login_ok: bool,
    pub config_ok: bool,
    pub play_ok: bool,
    pub compression_threshold: Option<usize>,
    pub dimension: String,
    pub entity_id: i32,
    pub script: ScriptMode,
    pub ticks_executed: u32,
    pub chunks_decoded: u64,
    pub chunks_loaded: usize,
    pub chunks_unloaded: u64,
    pub chunk_batches: u64,
    pub light_updates: u64,
    pub block_updates: u64,
    pub local_light_edits: u64,
    pub sections_rebuilt: u64,
    pub total_quads: usize,
    pub packed_vertices: usize,
    pub translucent_quads: usize,
    pub avg_mesh_us_per_section: f64,
    pub total_mesh_us: u64,
    pub total_pack_us: u64,
    pub total_sort_us: u64,
    pub block_states_from_json: bool,
    pub teleports_0x40: u64,
    pub corrections_0x40: u64,
    pub max_prediction_drift: f64,
    pub final_pos: [f64; 3],
    pub on_ground: bool,
    pub health: f32,
    pub food: i32,
    pub keep_alives: u64,
    pub packets_rx: u64,
    pub packets_tx: u64,
    /// Effective view distance used for the session (explicit flag or the
    /// resolved `ClientSettings` value).
    pub view_distance: i8,
    /// LOD columns stored by the far-terrain `LodManager` (0 when
    /// `distant_horizon` is off).
    pub lod_stored_columns: usize,
    /// Columns drawn at fine LOD in the final frame set.
    pub lod_fine_drawn: usize,
    /// Columns drawn at coarse LOD in the final frame set.
    pub lod_coarse_drawn: usize,
    pub render_ms: f64,
    pub triangles_drawn: u64,
    pub pixels_shaded: u64,
    pub drawn_sections: u64,
    pub culled_sections: u64,
    pub region_draw_calls: u64,
    pub buckets_drawn: u64,
    pub buckets_culled: u64,
}

impl SessionSummary {
    pub fn to_json(&self) -> String {
        let comp = match self.compression_threshold {
            Some(t) => t.to_string(),
            None => "null".to_string(),
        };
        format!(
            concat!(
                "{{",
                "\"status\":\"ok\",",
                "\"protocol\":{},",
                "\"username\":\"{}\",",
                "\"server\":\"{}\",",
                "\"login_ok\":{},",
                "\"config_ok\":{},",
                "\"play_ok\":{},",
                "\"compression_threshold\":{},",
                "\"dimension\":\"{}\",",
                "\"entity_id\":{},",
                "\"script\":\"{}\",",
                "\"ticks_executed\":{},",
                "\"chunks_decoded\":{},",
                "\"chunks_loaded\":{},",
                "\"chunks_unloaded\":{},",
                "\"chunk_batches\":{},",
                "\"light_updates\":{},",
                "\"block_updates\":{},",
                "\"local_light_edits\":{},",
                "\"sections_rebuilt\":{},",
                "\"total_quads\":{},",
                "\"packed_vertices\":{},",
                "\"translucent_quads\":{},",
                "\"avg_mesh_us_per_section\":{:.2},",
                "\"total_mesh_us\":{},",
                "\"total_pack_us\":{},",
                "\"total_sort_us\":{},",
                "\"block_states_from_json\":{},",
                "\"teleports_0x40\":{},",
                "\"corrections_0x40\":{},",
                "\"max_prediction_drift\":{:.6},",
                "\"final_pos\":[{:.4},{:.4},{:.4}],",
                "\"on_ground\":{},",
                "\"health\":{:.2},",
                "\"food\":{},",
                "\"keep_alives\":{},",
                "\"packets_rx\":{},",
                "\"packets_tx\":{},",
                "\"view_distance\":{},",
                "\"lod_stored_columns\":{},",
                "\"lod_fine_drawn\":{},",
                "\"lod_coarse_drawn\":{},",
                "\"render_ms\":{:.3},",
                "\"triangles_drawn\":{},",
                "\"pixels_shaded\":{},",
                "\"drawn_sections\":{},",
                "\"culled_sections\":{},",
                "\"region_draw_calls\":{},",
                "\"buckets_drawn\":{},",
                "\"buckets_culled\":{}",
                "}}"
            ),
            self.protocol,
            escape_json(&self.username),
            escape_json(&self.server),
            self.login_ok,
            self.config_ok,
            self.play_ok,
            comp,
            escape_json(&self.dimension),
            self.entity_id,
            self.script.as_str(),
            self.ticks_executed,
            self.chunks_decoded,
            self.chunks_loaded,
            self.chunks_unloaded,
            self.chunk_batches,
            self.light_updates,
            self.block_updates,
            self.local_light_edits,
            self.sections_rebuilt,
            self.total_quads,
            self.packed_vertices,
            self.translucent_quads,
            self.avg_mesh_us_per_section,
            self.total_mesh_us,
            self.total_pack_us,
            self.total_sort_us,
            self.block_states_from_json,
            self.teleports_0x40,
            self.corrections_0x40,
            self.max_prediction_drift,
            self.final_pos[0],
            self.final_pos[1],
            self.final_pos[2],
            self.on_ground,
            self.health,
            self.food,
            self.keep_alives,
            self.packets_rx,
            self.packets_tx,
            self.view_distance,
            self.lod_stored_columns,
            self.lod_fine_drawn,
            self.lod_coarse_drawn,
            self.render_ms,
            self.triangles_drawn,
            self.pixels_shaded,
            self.drawn_sections,
            self.culled_sections,
            self.region_draw_calls,
            self.buckets_drawn,
            self.buckets_culled,
        )
    }

    pub fn to_human(&self) -> String {
        format!(
            concat!(
                "megu-client session complete (Protocol {})\n",
                "  server:        {} (dimension={}, entity_id={})\n",
                "  handshake:     login={} config={} play={} compression={:?}\n",
                "  world:         chunks_decoded={} loaded={} unloaded={} batches={} light_updates={} block_updates={} local_light={}\n",
                "  meshing:       sections_rebuilt={} quads={} packed_vertices={} translucent={} avg={:.1} us/section (block_json={})\n",
                "  render:        {:.2} ms, {} triangles, {} px shaded\n",
                "  culling:       sections drawn={} culled={} | region_draw_calls={} | buckets drawn={} culled={}\n",
                "  prediction:    script={} ticks={} pos=({:.3}, {:.3}, {:.3}) on_ground={} teleports={} corrections_0x40={} max_drift={:.6}\n",
                "  settings:      view_distance={} lod_stored={} lod_fine={} lod_coarse={}\n",
                "  network:       health={:.1} food={} keep_alives={} rx={} tx={}"
            ),
            self.protocol,
            self.server,
            self.dimension,
            self.entity_id,
            self.login_ok,
            self.config_ok,
            self.play_ok,
            self.compression_threshold,
            self.chunks_decoded,
            self.chunks_loaded,
            self.chunks_unloaded,
            self.chunk_batches,
            self.light_updates,
            self.block_updates,
            self.local_light_edits,
            self.sections_rebuilt,
            self.total_quads,
            self.packed_vertices,
            self.translucent_quads,
            self.avg_mesh_us_per_section,
            self.block_states_from_json,
            self.render_ms,
            self.triangles_drawn,
            self.pixels_shaded,
            self.drawn_sections,
            self.culled_sections,
            self.region_draw_calls,
            self.buckets_drawn,
            self.buckets_culled,
            self.script.as_str(),
            self.ticks_executed,
            self.final_pos[0],
            self.final_pos[1],
            self.final_pos[2],
            self.on_ground,
            self.teleports_0x40,
            self.corrections_0x40,
            self.max_prediction_drift,
            self.view_distance,
            self.lod_stored_columns,
            self.lod_fine_drawn,
            self.lod_coarse_drawn,
            self.health,
            self.food,
            self.keep_alives,
            self.packets_rx,
            self.packets_tx,
        )
    }
}

fn escape_json(s: &str) -> String {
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

/// Apply one `respawn` packet to the headless runner's world.
///
/// Mirrors `client-gpu`'s `LiveSession` (`ClientPacketListener.handleRespawn`):
/// a same-dimension respawn only rebuilds the local player, so every resident
/// column, section and mesh survives; a cross-dimension respawn resets the
/// level and drops the stale acoustic snapshot. Returns `true` when the packet
/// named a different dimension.
fn apply_respawn(
    world: &mut WorldState,
    acoustics: &crate::session::WorldAcousticSnapshot,
    dimension: DimensionMeta,
) -> bool {
    world.respawn(dimension);
    let changed_dimension = world.take_respawn_changed_dimension();
    if changed_dimension {
        acoustics.reset_dimension(world);
    }
    changed_dimension
}

struct SessionRunner {
    client: ProtocolClient,
    world: WorldState,
    /// Shared acoustic cache the audio runtime's mixer traces against —
    /// `sync_chunk`/`sync_block` keep it live as the world changes.
    acoustics: crate::session::WorldAcousticSnapshot,
    player: PlayerPhysics,
    /// Far-terrain LOD store driven by the resolved `ClientSettings`
    /// (`None` when `distant_horizon` is off).
    lod: Option<LodManager>,
    entity_id: i32,
    play_ok: bool,
    initial_spawn_done: bool,
    teleports_0x40: u64,
    corrections_0x40: u64,
    max_prediction_drift: f64,
    chunk_batches: u64,
    keep_alives: u64,
    health: f32,
    food: i32,
    /// Death & respawn loop state — gates the tick loop's movement
    /// packets and drives the headless `PERFORM_RESPAWN` auto-request.
    death: crate::session::DeathLoopState,
    /// Ticks until an unacknowledged respawn request is retried.
    death_retry: u32,
    /// `system_chat` packets seen this session — retained so a live session
    /// can surface chat/decoded-component coverage in diagnostics.
    system_chats: u64,
    /// Number of protocol-owned frozen tick grants already consumed here.
    consumed_ticking_steps: u64,
    last_chunk_at: Option<Instant>,
}

impl SessionRunner {
    fn handle_event(&mut self, event: PlayEvent) -> Result<(), String> {
        // The death tracker sees every play event first: `JoinGame`
        // seeds `hardcore`, `player_combat_kill`/`set_health(<=0)` mark
        // death, and `respawn`/`set_health(>0)` clear it.
        self.death.apply(&event);
        match event {
            PlayEvent::JoinGame {
                entity_id,
                dimension,
                ..
            } => {
                self.entity_id = entity_id;
                self.play_ok = true;
                self.world.reset_dimension(dimension);
                self.world.game_mode = self.client.game_mode;
                self.acoustics.reset_dimension(&self.world);
            }
            PlayEvent::Respawn { dimension, .. } => {
                apply_respawn(&mut self.world, &self.acoustics, dimension);
                self.world.game_mode = self.client.game_mode;
                self.initial_spawn_done = false;
            }
            PlayEvent::KeepAlive(id) => {
                self.client.send_keep_alive(id)?;
                self.keep_alives += 1;
            }
            PlayEvent::Ping(id) => self.client.send_pong(id)?,
            PlayEvent::CookieRequest(key) => self.client.send_cookie_response(&key)?,
            PlayEvent::StartConfiguration => {
                self.world.apply_play_event(&event)?;
                self.client
                    .acknowledge_and_reconfigure(Duration::from_secs(10))?;
            }
            PlayEvent::Teleport(tp) => {
                // Apply first so 26.x can echo the resulting pose back in
                // `accept_teleportation`; on 767 the wire output is identical.
                let drift = self.player.apply_teleport(&tp);
                self.client.send_accept_teleportation(
                    tp.teleport_id,
                    self.player.pos,
                    self.player.yaw,
                    self.player.pitch,
                    self.player.on_ground,
                )?;
                self.teleports_0x40 += 1;
                if self.initial_spawn_done {
                    self.corrections_0x40 += 1;
                    if drift > self.max_prediction_drift {
                        self.max_prediction_drift = drift;
                    }
                } else {
                    self.initial_spawn_done = true;
                }
            }
            PlayEvent::ChunkBatchStart => {}
            PlayEvent::ChunkData(chunk) => {
                let (cx, cz) = (chunk.cx, chunk.cz);
                self.world.apply_chunk(*chunk)?;
                self.last_chunk_at = Some(Instant::now());
                if let Some(lod) = self.lod.as_mut() {
                    if let Some(sections) = self.world.column_sections(cx, cz) {
                        let views: Vec<_> = sections.iter().map(|s| s.view()).collect();
                        lod.insert_column(cx, cz, &views);
                    }
                }
                self.acoustics.sync_chunk(&self.world, cx, cz);
                self.refresh_audio_acoustics();
            }
            PlayEvent::ChunkBatchFinished(_size) => {
                self.client.send_chunk_batch_received(30.0)?;
                self.chunk_batches += 1;
            }
            PlayEvent::UpdateLight { cx, cz, light } => {
                self.world.apply_light_update(cx, cz, &light)?;
            }
            PlayEvent::BlockUpdate { pos, state_id } => {
                self.world.apply_block_update(pos, state_id)?;
                self.acoustics.sync_block(&self.world, pos);
                self.refresh_audio_acoustics();
            }
            PlayEvent::SectionBlocksUpdate(updates) => {
                for (pos, state_id) in updates {
                    self.world.apply_block_update(pos, state_id)?;
                    self.acoustics.sync_block(&self.world, pos);
                }
                self.refresh_audio_acoustics();
            }
            PlayEvent::UnloadChunk { cx, cz } => {
                self.world.unload_chunk(cx, cz);
                if let Some(lod) = self.lod.as_mut() {
                    lod.remove_column(cx, cz);
                }
                self.acoustics.unload_chunk(cx, cz);
                self.refresh_audio_acoustics();
            }
            PlayEvent::RemoveEntities { ref eids } => {
                self.world.apply_play_event(&event)?;
                if let Some(rt) = &mut self.client.audio {
                    for &eid in eids {
                        rt.remove_entity_position(eid);
                    }
                }
            }
            PlayEvent::AddEntity { eid, .. }
            | PlayEvent::MoveEntityPos { eid, .. }
            | PlayEvent::MoveEntityPosRot { eid, .. }
            | PlayEvent::MoveEntityRot { eid, .. }
            | PlayEvent::TeleportEntity { eid, .. }
            | PlayEvent::SetEntityMotion { eid, .. } => {
                self.world.apply_play_event(&event)?;
                if let Some(rt) = &mut self.client.audio {
                    if let Some(ent) = self.world.entities.get(&eid) {
                        rt.update_entity_position(eid, ent.pos);
                    }
                }
            }
            PlayEvent::SetCenterChunk { .. } => {}
            PlayEvent::SetHealth { health, food, .. } => {
                self.health = health;
                self.food = food;
            }
            PlayEvent::SystemChat { .. } => {
                self.system_chats += 1;
            }
            PlayEvent::TickingState { frozen: false, .. } => {
                // Grants left over when the server unfreezes no longer gate
                // ordinary simulation ticks.
                self.consumed_ticking_steps = self.client.ticking_steps;
            }
            PlayEvent::Disconnect(reason) => {
                return Err(format!("server disconnected during play: {reason}"));
            }
            PlayEvent::PlayerAbilities {
                flags,
                flying_speed,
                ..
            } => {
                // `Abilities.flying` is server authority: creative flight is
                // toggled by the server echo, and spectators are always flying.
                self.player
                    .set_abilities_flying(flags & ABILITIES_FLYING_FLAG != 0);
                self.player.set_flying_speed(flying_speed);
            }
            PlayEvent::Other(_) => {}
            // WorldState owns all other decoded world-relevant event families
            // (including animation, attributes, passengers and block events).
            _ => self.world.apply_play_event(&event)?,
        }
        Ok(())
    }

    /// Tell the audio mixer's spatial voices the acoustic scene changed so
    /// occlusion/reverb retraces against fresh chunk data.
    fn refresh_audio_acoustics(&mut self) {
        if let Some(rt) = &mut self.client.audio {
            rt.mixer.refresh_acoustics();
        }
    }

    fn poll_once(&mut self, timeout: Duration) -> Result<bool, String> {
        if let Some(event) = self.client.recv_play(timeout)? {
            self.handle_event(event)?;
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

pub fn run_session(cfg: &CliConfig) -> Result<SessionSummary, String> {
    run_session_inner(cfg, None)
}

/// Run a session that checks `shutdown` at each bounded polling/tick boundary.
pub fn run_session_with_shutdown(
    cfg: &CliConfig,
    shutdown: &crate::shutdown::ShutdownFlag,
) -> Result<SessionSummary, String> {
    run_session_inner(cfg, Some(shutdown))
}

fn run_session_inner(
    cfg: &CliConfig,
    shutdown: Option<&crate::shutdown::ShutdownFlag>,
) -> Result<SessionSummary, String> {
    let Some((host, port)) = cfg.target_endpoint()? else {
        return Err(
            "no server target configured (pass --quickPlayMultiplayer <host[:port]> or --server <host> [--port <port>])"
                .to_string(),
        );
    };
    let uuid = match &cfg.uuid {
        Some(raw) => parse_uuid(raw)?,
        None => offline_uuid(&cfg.username),
    };
    let blocks = BlockTable::load(cfg.assets_json.as_deref());
    let (mut client, handshake) = ProtocolClient::connect_for_version_with_auth(
        &host,
        port,
        &cfg.username,
        uuid,
        cfg.view_distance,
        Duration::from_secs(15),
        cfg.mc_version,
        crate::session::online_auth_options(cfg),
    )?;

    let world = match cfg.version_dir.as_deref() {
        Some(dir) => WorldState::new_from_version_dir(client.dimension.clone(), blocks, dir)?,
        None => WorldState::new(client.dimension.clone(), blocks),
    };
    client.block_state_count = world.state_count;
    // Resolved player settings drive the renderer, the far-terrain LOD
    // radii, and (via `cfg.view_distance`) the requested chunk window.
    let render_config = crate::render::RenderConfig::from_settings(&cfg.client_settings);
    // The mixer traces occlusion/reverb against a shared acoustic snapshot
    // of the live world; `sync_chunk`/`sync_block` calls in `handle_event`
    // keep it current as blocks change.
    let acoustics = crate::session::WorldAcousticSnapshot::new(&world);
    if let Some(rt) = &mut client.audio {
        rt.mixer.set_world(Box::new(acoustics.clone()));
    }
    let mut runner = SessionRunner {
        client,
        world,
        acoustics,
        player: PlayerPhysics::new([0.0, 64.0, 0.0], 0.0, 0.0),
        lod: cfg.client_settings.to_lod_config().map(LodManager::new),
        entity_id: 0,
        play_ok: false,
        initial_spawn_done: false,
        teleports_0x40: 0,
        corrections_0x40: 0,
        max_prediction_drift: 0.0,
        chunk_batches: 0,
        keep_alives: 0,
        health: 20.0,
        food: 20,
        death: crate::session::DeathLoopState::default(),
        death_retry: 0,
        system_chats: 0,
        consumed_ticking_steps: 0,
        last_chunk_at: None,
    };

    // Generous bound: an integrated server may still be generating the spawn
    // chunk window when the session starts. The loop exits as soon as the
    // window is ready, so a healthy server never waits this long.
    let sync_deadline = Instant::now() + Duration::from_secs(120);

    // Frustum planes for dirty-section rebuild prioritization (in-frustum and
    // near-camera sections mesh first). Aspect follows the configured frame.
    let render_aspect = f64::from(cfg.render_width) / f64::from(cfg.render_height.max(1));
    let player_planes = |runner: &SessionRunner| {
        let cam = runner.player.camera();
        (
            cam,
            crate::render::frustum_planes_fov(
                cam,
                runner.player.yaw,
                runner.player.pitch,
                render_aspect,
                render_config.fov_deg,
            ),
        )
    };

    // Phase 1: Receive JoinGame + initial spawn Teleport + initial chunk window.
    while Instant::now() < sync_deadline {
        if shutdown.is_some_and(crate::shutdown::ShutdownFlag::is_requested) {
            return Err("session shutdown requested".into());
        }
        let effective_view = runner
            .client
            .requested_view_distance
            .map_or(i32::from(cfg.view_distance), |r| {
                r.min(i32::from(cfg.view_distance))
            })
            .max(0);
        let effective_window = ((2 * effective_view + 1) as usize).pow(2);
        let ready = runner.play_ok
            && runner.initial_spawn_done
            && (runner.world.loaded_chunks() >= effective_window
                || (runner.world.loaded_chunks() > 0
                    && runner.chunk_batches > 0
                    && runner
                        .last_chunk_at
                        .is_some_and(|t| t.elapsed() >= Duration::from_secs(60))));
        if ready {
            break;
        }
        runner.poll_once(Duration::from_millis(50))?;
        let (cam, planes) = player_planes(&runner);
        runner
            .world
            .rebuild_dirty_bounded_ordered(16, cam, &planes)?;
    }

    if !runner.play_ok || !runner.initial_spawn_done {
        return Err(
            "timed out waiting for JoinGame (0x2B) and initial Teleport (0x40)".to_string(),
        );
    }

    // Phase 2: 20 Hz physics prediction + bounded greedy meshing loop.
    let tick_period = Duration::from_millis(50);
    for tick in 0..cfg.ticks {
        if shutdown.is_some_and(crate::shutdown::ShutdownFlag::is_requested) {
            return Err("session shutdown requested".into());
        }
        let tick_start = Instant::now();

        while runner.poll_once(Duration::from_millis(1))? {}

        // Frozen state and cumulative step grants are recorded by
        // ProtocolClient. Keep receiving packets while paused so keepalive,
        // resume and step messages continue to be handled.
        while runner.client.is_frozen
            && runner.consumed_ticking_steps >= runner.client.ticking_steps
        {
            if shutdown.is_some_and(crate::shutdown::ShutdownFlag::is_requested) {
                return Err("session shutdown requested".into());
            }
            runner.poll_once(Duration::from_millis(10))?;
        }
        if runner.client.is_frozen {
            runner.consumed_ticking_steps = runner.consumed_ticking_steps.saturating_add(1);
        }

        let input = script_input(cfg.script, tick, runner.player.on_ground);
        let outcome = runner.player.step(&runner.world, input)?;

        if runner.death.is_dead() {
            // Vanilla sends no movement while dead. The headless runner
            // stands in for the DeathScreen's Respawn button: issue
            // `client_command(PERFORM_RESPAWN)` once — hardcore deaths
            // never request (vanilla offers no respawn there) — and
            // retry slowly while the server leaves it unacknowledged.
            if runner.death.can_request_respawn()
                || (runner.death.respawn_pending() && runner.death_retry == 0)
            {
                runner.client.send_perform_respawn()?;
                runner.death.note_respawn_sent();
                runner.death_retry = 40;
            }
            runner.death_retry = runner.death_retry.saturating_sub(1);
        } else if cfg.script == ScriptMode::Survey {
            runner.client.send_player_position_rotation(
                outcome.pos[0],
                outcome.pos[1],
                outcome.pos[2],
                outcome.yaw,
                outcome.pitch,
                outcome.on_ground,
            )?;
        } else {
            runner.client.send_player_position(
                outcome.pos[0],
                outcome.pos[1],
                outcome.pos[2],
                outcome.on_ground,
            )?;
        }

        let (cam, planes) = player_planes(&runner);
        runner
            .world
            .rebuild_dirty_bounded_ordered(16, cam, &planes)?;

        while let Some(rem) = tick_period.checked_sub(tick_start.elapsed()) {
            if shutdown.is_some_and(crate::shutdown::ShutdownFlag::is_requested) {
                return Err("session shutdown requested".into());
            }
            if rem.is_zero() {
                break;
            }
            runner.poll_once(rem.min(Duration::from_millis(10)))?;
        }
    }

    // Phase 3: Finish rebuilding any remaining dirty sections and drain trailing replies.
    let drain_deadline = Instant::now() + Duration::from_millis(150);
    while let Some(rem) = drain_deadline.checked_duration_since(Instant::now()) {
        if shutdown.is_some_and(crate::shutdown::ShutdownFlag::is_requested) {
            break;
        }
        if rem.is_zero() {
            break;
        }
        if !runner.poll_once(rem.min(Duration::from_millis(25)))? {
            break;
        }
    }
    while runner.world.pending_mesh_sections() > 0 {
        let (cam, planes) = player_planes(&runner);
        runner
            .world
            .rebuild_dirty_bounded_ordered(64, cam, &planes)?;
    }

    // Optional software-rasterized PNG frame from the final camera pose.
    let mut render_ms = 0.0;
    let mut triangles_drawn = 0u64;
    let mut pixels_shaded = 0u64;
    let mut drawn_sections = 0u64;
    let mut culled_sections = 0u64;
    let mut region_draw_calls = 0u64;
    let mut buckets_drawn = 0u64;
    let mut buckets_culled = 0u64;
    if let Some(ref png_path) = cfg.render_png {
        let cam = runner.player.camera();
        let eye = [f64::from(cam[0]), f64::from(cam[1]), f64::from(cam[2])];
        let frame = crate::render::render_frame_with_config(
            &runner.world,
            eye,
            runner.player.yaw,
            runner.player.pitch,
            cfg.render_width,
            cfg.render_height,
            &render_config,
        )?;
        frame.write_png(png_path)?;
        render_ms = frame.stats.render_ms;
        triangles_drawn = frame.stats.triangles_drawn;
        pixels_shaded = frame.stats.pixels_shaded;
        drawn_sections = frame.stats.drawn_sections;
        culled_sections = frame.stats.culled_sections;
        region_draw_calls = frame.stats.region_draw_calls;
        buckets_drawn = frame.stats.buckets_drawn;
        buckets_culled = frame.stats.buckets_culled;
    }

    // Far-terrain LOD bookkeeping: which stored columns draw this frame,
    // and at which tier, measured from the final player chunk.
    let mut lod_stored_columns = 0usize;
    let mut lod_fine_drawn = 0usize;
    let mut lod_coarse_drawn = 0usize;
    if let Some(lod) = runner.lod.as_mut() {
        let camera_chunk = (
            (runner.player.pos[0] / 16.0).floor() as i32,
            (runner.player.pos[2] / 16.0).floor() as i32,
        );
        let loaded_full: HashSet<(i32, i32)> = runner.world.columns.keys().copied().collect();
        let _ = lod.active_lod_columns(camera_chunk, &loaded_full);
        let stats = lod.stats();
        lod_stored_columns = stats.stored_columns;
        lod_fine_drawn = stats.fine_drawn;
        lod_coarse_drawn = stats.coarse_drawn;
    }

    Ok(SessionSummary {
        username: handshake.server_username,
        server: format!("{host}:{port}"),
        protocol: runner.client.protocol_version.number(),
        login_ok: handshake.login_ok,
        config_ok: handshake.config_ok,
        play_ok: runner.play_ok,
        compression_threshold: handshake.compression_threshold,
        dimension: runner.world.dimension.name.clone(),
        entity_id: runner.entity_id,
        script: cfg.script,
        ticks_executed: cfg.ticks,
        chunks_decoded: runner.world.chunks_decoded,
        chunks_loaded: runner.world.loaded_chunks(),
        chunks_unloaded: runner.world.chunks_unloaded,
        chunk_batches: runner.chunk_batches,
        light_updates: runner.world.light_updates,
        block_updates: runner.world.block_updates,
        local_light_edits: runner.world.local_light_edits,
        sections_rebuilt: runner.world.metrics.sections_rebuilt,
        total_quads: runner.world.metrics.total_quads,
        packed_vertices: runner.world.metrics.packed_vertices,
        translucent_quads: runner.world.metrics.translucent_quads,
        avg_mesh_us_per_section: runner.world.metrics.avg_us_per_section(),
        total_mesh_us: runner.world.metrics.total_mesh_us,
        total_pack_us: runner.world.metrics.total_pack_us,
        total_sort_us: runner.world.metrics.total_sort_us,
        block_states_from_json: runner.world.blocks.loaded_from_json,
        teleports_0x40: runner.teleports_0x40,
        corrections_0x40: runner.corrections_0x40,
        max_prediction_drift: runner.max_prediction_drift,
        final_pos: runner.player.pos,
        on_ground: runner.player.on_ground,
        health: runner.health,
        food: runner.food,
        keep_alives: runner.keep_alives,
        packets_rx: runner.client.packets_rx,
        packets_tx: runner.client.packets_tx,
        view_distance: cfg.view_distance,
        lod_stored_columns,
        lod_fine_drawn,
        lod_coarse_drawn,
        render_ms,
        triangles_drawn,
        pixels_shaded,
        drawn_sections,
        culled_sections,
        region_draw_calls,
        buckets_drawn,
        buckets_culled,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modded_surface_names_classify_like_their_vanilla_counterparts() {
        let cases = [
            ("mymod:frost_ice", SurfaceKind::Ice),
            ("mymod:packed_ice", SurfaceKind::PackedIce),
            ("mymod:blue_ice", SurfaceKind::BlueIce),
            ("quark:frosted_packed_ice", SurfaceKind::PackedIce),
            ("mymod:slime_block", SurfaceKind::Slime),
            ("mymod:sticky_slime_block", SurfaceKind::Slime),
            ("mymod:honey_block", SurfaceKind::Honey),
            ("mymod:soul_sand", SurfaceKind::SoulSand),
            ("mymod:scorched_soul_sand", SurfaceKind::SoulSand),
            ("mymod:rope_ladder_top", SurfaceKind::Ladder),
            ("mymod:bamboo_scaffolding", SurfaceKind::Scaffolding),
            ("mymod:scaffold_bridge", SurfaceKind::Scaffolding),
            ("mymod:spider_web", SurfaceKind::Cobweb),
            ("mymod:cobweb_corner", SurfaceKind::Cobweb),
        ];
        for (name, expected) in cases {
            assert_eq!(family_surface_kind(name), expected, "{name}");
        }
        // Names with no surface suffix stay Normal — including bare `ice`,
        // which the vanilla exact-match arm owns upstream.
        for name in [
            "minecraft:ice",
            "mymod:ice",
            "mymod:stone",
            "mymod:webbed",
            "mymod:lattice",
        ] {
            assert_eq!(family_surface_kind(name), SurfaceKind::Normal, "{name}");
        }
    }

    /// `#minecraft:climbable` membership is resolved by name family, not by a
    /// mod id: every namespace's ladder/scaffolding/vine block climbs, and
    /// Megu spells no mod's block id anywhere in code.
    #[test]
    fn any_namespace_climbable_resolves_without_a_hardcoded_mod_id() {
        for name in [
            "foo:brass_ladder",
            "acme:steel_ladders",
            "other_lib:rope_ladder_top",
            "minecraft:ladder",
        ] {
            assert_eq!(family_surface_kind(name), SurfaceKind::Ladder, "{name}");
        }
        for name in ["foo:bamboo_scaffolding", "bar:scaffolds"] {
            assert_eq!(
                family_surface_kind(name),
                SurfaceKind::Scaffolding,
                "{name}"
            );
        }
        for name in ["foo:climbing_vine", "bar:cave_vines_plant"] {
            assert_eq!(family_surface_kind(name), SurfaceKind::Vine, "{name}");
        }
    }

    #[test]
    fn modded_vine_family_names_classify_as_climbable() {
        for name in [
            "mymod:climbing_vine",
            "mymod:weeping_vines",
            "mymod:twisting_vines_plant",
            "mymod:cave_vines",
            "other:glow_vine",
        ] {
            assert_eq!(family_surface_kind(name), SurfaceKind::Vine, "{name}");
        }
        // Segment matching must not mistake `divine`-style names for vines.
        for name in ["mymod:divine", "mymod:divine_block", "mymod:vined_wood"] {
            assert_eq!(family_surface_kind(name), SurfaceKind::Normal, "{name}");
        }
    }

    use crate::protocol::{DecodedChunk, DecodedLightData, DecodedSection, DimensionMeta};
    use megu_client_mesh::section_index;

    fn physics_test_world(
        blocks: impl IntoIterator<Item = ([i32; 3], u32)>,
    ) -> WorldState {
        let dimension = DimensionMeta {
            min_y: 0,
            height: 16,
            has_skylight: false,
            ..DimensionMeta::default()
        };
        let mut states = Box::new([0u32; 4096]);
        let mut non_air = 0i16;
        for ([x, y, z], state) in blocks {
            let index = section_index(x as usize, y as usize, z as usize);
            if states[index] == 0 && state != 0 {
                non_air += 1;
            }
            states[index] = state;
        }
        let mut world = WorldState::new(dimension, BlockTable::builtin());
        world
            .apply_chunk(DecodedChunk {
                cx: 0,
                cz: 0,
                sections: vec![DecodedSection {
                    non_air,
                    states,
                    biomes: [0; 64],
                }],
                light: DecodedLightData {
                    sky_mask: vec![],
                    block_mask: vec![],
                    empty_sky_mask: vec![],
                    empty_block_mask: vec![],
                    sky_arrays: vec![],
                    block_arrays: vec![],
                },
                block_entities: vec![],
            })
            .unwrap();
        world
    }

    fn stone_floor_world() -> WorldState {
        physics_test_world((0..16).flat_map(|x| (0..16).map(move |z| ([x, 0, z], 1))))
    }

    fn fall_ticks(player: &mut PlayerPhysics, world: &WorldState, ticks: u32) {
        for _ in 0..ticks {
            player.step(world, TickInput::default()).unwrap();
        }
    }

    #[test]
    fn sneak_edge_clamp_holds_player_on_supported_side() {
        // Floor only spans x 0..=5; walking +x with sneak must stop at the
        // edge instead of walking off into the air.
        let world = physics_test_world((0..6).flat_map(|x| (0..16).map(move |z| ([x, 0, z], 1))));
        let mut player = PlayerPhysics::new([5.25, 1.0, 7.5], -90.0, 0.0);
        player.on_ground = true;
        for _ in 0..100 {
            player
                .step(
                    &world,
                    TickInput {
                        forward: 1.0,
                        sneak: true,
                        ..TickInput::default()
                    },
                )
                .unwrap();
            assert!(player.on_ground, "fell off at x={}", player.pos[0]);
            assert!((player.pos[1] - 1.0).abs() < 1e-8);
        }
        assert!(player.pos[0] > 5.25);
        assert!(player.pos[0] <= 6.31, "sneak edge x={}", player.pos[0]);
    }

    #[test]
    fn climbable_vine_families_classify_as_vine_surface() {
        // Canonical 1.21.1 state ids: weeping_vines(+plant), twisting_vines(+plant),
        // cave_vines(+plant), plus ladder/vine controls.
        let cases: [([i32; 3], u32, SurfaceKind); 8] = [
            ([0, 1, 8], 4654, SurfaceKind::Ladder),
            ([1, 1, 8], 6837, SurfaceKind::Vine),
            ([2, 1, 8], 18611, SurfaceKind::Vine), // weeping_vines
            ([3, 1, 8], 18637, SurfaceKind::Vine), // weeping_vines_plant
            ([4, 1, 8], 18638, SurfaceKind::Vine), // twisting_vines
            ([5, 1, 8], 18664, SurfaceKind::Vine), // twisting_vines_plant
            ([6, 1, 8], 24769, SurfaceKind::Vine), // cave_vines
            ([7, 1, 8], 24822, SurfaceKind::Vine), // cave_vines_plant
        ];
        let world = physics_test_world(cases.iter().map(|(pos, id, _)| (*pos, *id)));
        for (pos, _, expected) in cases {
            assert_eq!(surface_kind(&world, pos), expected, "pos={pos:?}");
        }
    }

    #[test]
    fn ladder_surface_sneak_holds_position_and_jump_climbs() {
        // A lone ladder block at (8,1,8); the player stands on its top face so
        // the surface probe below the feet resolves it as climbable.
        let world = physics_test_world(std::iter::once(([8, 1, 8], 4654u32)));
        let mut player = PlayerPhysics::new([8.5, 2.0, 8.5], 0.0, 0.0);
        player.on_ground = true;
        fall_ticks(&mut player, &world, 3);
        let base_y = player.pos[1];

        for _ in 0..10 {
            player
                .step(
                    &world,
                    TickInput {
                        sneak: true,
                        ..TickInput::default()
                    },
                )
                .unwrap();
        }
        assert!(
            (player.pos[1] - base_y).abs() < 0.05,
            "sneak on ladder drifted: y={} base={base_y}",
            player.pos[1]
        );
        assert_eq!(player.kernel_state.fall_distance, 0.0);

        for _ in 0..3 {
            player
                .step(
                    &world,
                    TickInput {
                        jump: true,
                        ..TickInput::default()
                    },
                )
                .unwrap();
            assert_eq!(
                player.kernel_state.fall_distance, 0.0,
                "climbing must reset fall distance"
            );
        }
        assert!(
            player.pos[1] > base_y + 0.25,
            "jump did not climb ladder: y={} base={base_y}",
            player.pos[1]
        );
    }

    #[test]
    fn swimmer_exits_water_onto_one_block_ledge() {
        // Stone floor at y=0, a 1-deep water channel at y=1 for x 4..=10,
        // and a one-block ledge (top y=2) at x=11. Swimming +x with jump
        // held must mount the ledge like vanilla's water-jump exit.
        let mut blocks: Vec<([i32; 3], u32)> =
            (0..16).flat_map(|x| (0..16).map(move |z| ([x, 0, z], 1))).collect();
        for x in 4..=10 {
            for z in 4..=12 {
                blocks.push(([x, 1, z], 80)); // water source
            }
        }
        for z in 4..=12 {
            blocks.push(([11, 1, z], 1));
        }
        let world = physics_test_world(blocks);
        let mut player = PlayerPhysics::new([7.5, 1.2, 8.5], -90.0, 0.0);
        player.on_ground = true;

        let mut exited = false;
        for _ in 0..240 {
            player
                .step(
                    &world,
                    TickInput {
                        forward: 1.0,
                        jump: true,
                        ..TickInput::default()
                    },
                )
                .unwrap();
            if player.pos[0] > 11.3 && player.pos[1] > 1.9 {
                exited = true;
                break;
            }
        }
        assert!(
            exited,
            "never mounted ledge: pos={:?} on_ground={} in_water={}",
            player.pos,
            player.on_ground,
            player.in_water
        );
    }

    #[test]
    fn start_elytra_glides_only_when_airborne() {
        let world = stone_floor_world();
        let mut glider = PlayerPhysics::new([7.5, 10.0, 7.5], 0.0, 0.0);
        let mut control = PlayerPhysics::new([7.5, 10.0, 7.5], 0.0, 0.0);
        for _ in 0..5 {
            glider.step(&world, TickInput::default()).unwrap();
            control.step(&world, TickInput::default()).unwrap();
        }
        assert!(!glider.on_ground && !control.on_ground);

        glider
            .step(
                &world,
                TickInput {
                    start_elytra: true,
                    ..TickInput::default()
                },
            )
            .unwrap();
        control.step(&world, TickInput::default()).unwrap();
        assert!(glider.kernel_state.elytra_flying);
        assert!(
            glider.vel[1] > control.vel[1],
            "elytra should soften the fall: glider={:?} control={:?}",
            glider.vel,
            control.vel
        );

        // Grounded or wet players must not deploy.
        let mut grounded = PlayerPhysics::new([7.5, 1.0, 7.5], 0.0, 0.0);
        grounded.on_ground = true;
        grounded
            .step(
                &world,
                TickInput {
                    start_elytra: true,
                    ..TickInput::default()
                },
            )
            .unwrap();
        assert!(!grounded.kernel_state.elytra_flying);
    }

    #[test]
    fn camera_and_pick_origin_follow_the_resolved_pose() {
        use megu_core::pose_ray::PlayerPoseKind;

        let world = stone_floor_world();

        // Shift without flight is the crouch: 1.5-high box, 1.27 eye.
        let mut crouching = PlayerPhysics::new([7.5, 1.0, 7.5], 0.0, 0.0);
        crouching.on_ground = true;
        crouching
            .step(
                &world,
                TickInput {
                    sneak: true,
                    ..TickInput::default()
                },
            )
            .unwrap();
        assert_eq!(crouching.kernel_state.pose, PlayerPoseKind::Crouching);
        let crouch_eye = f64::from(PlayerPoseKind::Crouching.dimensions().eye_height);
        assert!(
            (f64::from(crouching.camera()[1]) - (crouching.pos[1] + crouch_eye)).abs() < 1e-6,
            "crouched camera must sit at the crouch eye height"
        );
        assert!((crouching.aabb().max[1] - crouching.pos[1] - 1.5).abs() < 1e-9);
        // The pick ray starts at the same eye height, so a 45 degree look at
        // the floor lands one block closer than the standing eye would.
        crouching.pitch = 45.0;
        let crouched_hit = crouching
            .pick_target_block(&world, 4.5, FluidClipMode::None)
            .expect("crouched pick hits the floor");
        // Yaw 0 looks south (+z): 1.27 blocks of drop lands inside block z=8.
        assert_eq!(crouched_hit.block_pos, [7, 0, 8]);

        // The same key with `abilities.flying` descends in the standing box.
        let mut flying = PlayerPhysics::new([7.5, 1.0, 7.5], 0.0, 0.0);
        flying.on_ground = true;
        flying.set_abilities_flying(true);
        flying
            .step(
                &world,
                TickInput {
                    sneak: true,
                    ..TickInput::default()
                },
            )
            .unwrap();
        assert_eq!(flying.kernel_state.pose, PlayerPoseKind::Standing);
        let standing_eye = f64::from(PlayerPoseKind::Standing.dimensions().eye_height);
        assert!(
            (f64::from(flying.camera()[1]) - (flying.pos[1] + standing_eye)).abs() < 1e-6,
            "a flying player descending keeps the standing eye height"
        );
        assert!((flying.aabb().max[1] - flying.pos[1] - f64::from(1.8f32)).abs() < 1e-9);
        // The taller eye drops 1.62 blocks, one block further south.
        flying.pitch = 45.0;
        let standing_hit = flying
            .pick_target_block(&world, 4.5, FluidClipMode::None)
            .expect("standing pick hits the floor");
        assert_eq!(standing_hit.block_pos, [7, 0, 9]);
        assert_ne!(
            standing_hit.block_pos, crouched_hit.block_pos,
            "camera and pick origin must both follow the resolved pose"
        );
        assert!(
            f64::from(flying.camera()[1]) > f64::from(crouching.camera()[1]) + 0.3,
            "the two poses must not share one camera height"
        );
    }

    #[test]
    fn spectator_passes_through_solid_blocks() {
        // A stone floor with a wall at x = 9 spanning the walkable height.
        let mut world = physics_test_world(
            (0..16)
                .flat_map(|x| (0..16).map(move |z| ([x, 0, z], 1)))
                .chain((0..4).flat_map(|y| (0..16).map(move |z| ([9, 1 + y, z], 1)))),
        );
        let walk_into_the_wall = |world: &WorldState| {
            let mut player = PlayerPhysics::new([8.0, 1.0, 7.5], -90.0, 0.0);
            player.on_ground = true;
            player.set_abilities_flying(true);
            for _ in 0..20 {
                player
                    .step(
                        world,
                        TickInput {
                            forward: 1.0,
                            ..TickInput::default()
                        },
                    )
                    .unwrap();
            }
            player.pos[0]
        };

        world.game_mode = Some(0);
        let blocked = walk_into_the_wall(&world);
        assert!(
            blocked < 9.0,
            "a survival player must stop at the wall, got x={blocked}"
        );

        // `Player.tick`: `noPhysics = isSpectator()`, so the same walk crosses.
        world.game_mode = Some(SPECTATOR_GAME_MODE);
        let crossed = walk_into_the_wall(&world);
        assert!(
            crossed > 9.5,
            "a spectator must pass through the wall, got x={crossed}"
        );
    }

    #[test]
    fn session_respawn_preserves_columns_within_one_dimension() {
        use crate::spatial_audio::{AcousticMaterial, MaterialClass, VoxelAcousticWorld};

        let mut world = stone_floor_world();
        let acoustics = crate::session::WorldAcousticSnapshot::new(&world);
        acoustics.sync_chunk(&world, 0, 0);
        assert_eq!(
            acoustics.acoustic_material(8, 0, 8).class,
            MaterialClass::StoneLike
        );
        let dimension = world.dimension.clone();
        let loaded = world.loaded_chunks();
        assert!(loaded > 0);

        // A death respawn in the same dimension only rebuilds the local
        // player: every resident column (and its acoustic cells) survives.
        assert!(
            !apply_respawn(&mut world, &acoustics, dimension.clone()),
            "same-dimension respawn is not a level swap"
        );
        assert_eq!(world.loaded_chunks(), loaded);
        assert!(world.columns.contains_key(&(0, 0)));
        assert_eq!(world.dimension, dimension);
        assert_ne!(
            acoustics.acoustic_material(8, 0, 8),
            AcousticMaterial::AIR,
            "same-dimension respawn keeps the acoustic snapshot"
        );

        // A cross-dimension respawn drops the old level wholesale.
        let nether = DimensionMeta {
            min_y: 0,
            height: 256,
            has_skylight: false,
            ..DimensionMeta::default()
        };
        assert!(apply_respawn(&mut world, &acoustics, nether.clone()));
        assert_eq!(world.dimension, nether);
        assert_eq!(world.loaded_chunks(), 0);
        assert_eq!(
            acoustics.acoustic_material(8, 0, 8),
            AcousticMaterial::AIR,
            "cross-dimension respawn clears stale materials"
        );
    }

    #[test]
    fn player_physics_syncs_server_attributes_and_flying_speed() {
        use crate::protocol::{WireAttribute, WireAttributeModifier};

        let mut world = stone_floor_world();
        world.local_player_entity_id = Some(42);
        let speed_id = WorldState::vanilla_attribute_id("minecraft:generic.movement_speed")
            .expect("movement_speed id");
        let sneak_id = WorldState::vanilla_attribute_id("minecraft:player.sneaking_speed")
            .expect("sneaking_speed id");
        let step_id = WorldState::vanilla_attribute_id("minecraft:generic.step_height")
            .expect("step_height id");
        // Include a `minecraft:sprinting` +30% modifier to prove it is not double-applied.
        world.entity_attributes.insert(
            42,
            vec![
                WireAttribute {
                    attribute: speed_id,
                    base: 0.1,
                    modifiers: vec![WireAttributeModifier {
                        id: "minecraft:sprinting".to_string(),
                        amount: 0.3,
                        operation: 2,
                    }],
                },
                WireAttribute {
                    attribute: sneak_id,
                    base: 0.75,
                    modifiers: Vec::new(),
                },
                WireAttribute {
                    attribute: step_id,
                    base: 1.0,
                    modifiers: Vec::new(),
                },
            ],
        );

        let mut synced = PlayerPhysics::new([8.5, 1.0, 8.5], 0.0, 0.0);
        synced.on_ground = true;
        synced
            .step(
                &world,
                TickInput {
                    forward: 0.2,
                    sprint: true,
                    ..TickInput::default()
                },
            )
            .expect("synced sprint step");

        let mut baseline = PlayerPhysics::new([8.5, 1.0, 8.5], 0.0, 0.0);
        baseline.on_ground = true;
        baseline
            .step(
                &stone_floor_world(),
                TickInput {
                    forward: 0.2,
                    sprint: true,
                    ..TickInput::default()
                },
            )
            .expect("baseline sprint step");
        assert!(
            (synced.vel[2] - baseline.vel[2]).abs() < 1e-12,
            "minecraft:sprinting modifier must not double-apply 1.3x: {} vs {}",
            synced.vel[2],
            baseline.vel[2]
        );

        let mut swift_sneak = PlayerPhysics::new([8.5, 1.0, 8.5], 0.0, 0.0);
        swift_sneak.on_ground = true;
        swift_sneak
            .step(
                &world,
                TickInput {
                    forward: 0.2,
                    sneak: true,
                    ..TickInput::default()
                },
            )
            .expect("swift sneak step");
        let mut normal_sneak = PlayerPhysics::new([8.5, 1.0, 8.5], 0.0, 0.0);
        normal_sneak.on_ground = true;
        normal_sneak
            .step(
                &stone_floor_world(),
                TickInput {
                    forward: 0.2,
                    sneak: true,
                    ..TickInput::default()
                },
            )
            .expect("normal sneak step");
        assert!(
            (swift_sneak.vel[2] / normal_sneak.vel[2] - 2.5).abs() < 1e-5,
            "player.sneaking_speed=0.75 should be 2.5x default 0.3: {} vs {}",
            swift_sneak.vel[2],
            normal_sneak.vel[2]
        );

        let mut fast_fly = PlayerPhysics::new([8.5, 5.0, 8.5], 0.0, 0.0);
        fast_fly.set_abilities_flying(true);
        fast_fly.set_flying_speed(0.1);
        fast_fly
            .step(
                &world,
                TickInput {
                    forward: 0.2,
                    ..TickInput::default()
                },
            )
            .expect("fast fly step");
        assert!(
            (fast_fly.vel[2] - f64::from(0.1f32) * 0.91).abs() < 1e-6,
            "Abilities.flyingSpeed=0.1 must reach step_player_physics, got {}",
            fast_fly.vel[2]
        );
    }
}
