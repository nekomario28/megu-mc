// SPDX-License-Identifier: LGPL-3.0-or-later
//! Per-frame render data: entity entries, shadows, lights, clouds and effects.

use super::*;

/// `FireworkRocketEntity`'s explode broadcast status
/// (`level.broadcastEntityEvent(this, (byte) 17)` in `cnk.v()`).
pub const FIREWORK_EXPLODE_STATUS: i8 = 17;

/// `FireworkParticles.Starter.isFarAwayFromCamera` (`gbx$e.c()Z`):
/// `camera.distanceToSqr(x, y, z) >= 256.0`, i.e. 16 blocks.
pub(in crate::live_session) fn firework_is_far(camera: Option<[f64; 3]>, pos: [f64; 3]) -> bool {
    let Some(camera) = camera else {
        return false;
    };
    let squared: f64 = (0..3)
        .map(|axis| pos[axis] - camera[axis])
        .map(|delta| delta * delta)
        .sum();
    squared >= FAR_BLAST_DISTANCE_SQUARED
}

/// One level-event float: the literal the case pushed, or the term it computed.
///
/// `None` means the fact is not this call's to invent — a row whose floats
/// belong to another owner, or a term that needs a scalar this call did not
/// have.
pub(in crate::live_session) fn level_event_scalar(
    literal: Option<f32>,
    term: Option<&megu_client::level_event_sounds::FloatTerm>,
    draw: &mut dyn FnMut() -> f32,
    group: Option<(f32, f32)>,
) -> Option<f32> {
    match (literal, term) {
        (Some(value), _) => Some(value),
        (None, Some(term)) => term.eval(draw, group),
        (None, None) => None,
    }
}

/// The sound one `SoundType` member names, `None` for a member the group has no
/// event for.
pub(in crate::live_session) fn block_group_sound<'a>(
    group: &'a crate::block_sound_facts::BlockSoundGroup,
    member: &str,
) -> Option<&'a str> {
    match member {
        "break" => Some(group.break_sound.as_str()),
        "place" => Some(group.place_sound.as_str()),
        "step" => Some(group.step_sound.as_str()),
        "hit" => Some(group.hit_sound.as_str()),
        "fall" => Some(group.fall_sound.as_str()),
        _ => None,
    }
}

/// Pitch the `explode` packet's sound plays at. Vanilla draws
/// `(1.0F + (rand.nextFloat() - rand.nextFloat()) * 0.2F) * 0.7F`, so two
/// identical blasts differ and every pitch lands in `0.56..=0.84`.
pub(in crate::live_session) fn explosion_sound_pitch(seed: u64) -> f32 {
    let up = vanilla_particle_unit(seed);
    let down = vanilla_particle_unit(seed ^ 0x9e37_79b9_7f4a_7c15);
    (1.0 + (up - down) * 0.2) * 0.7
}

/// The `NoteBlockInstrument` state-property value a note block's own
/// `block_event` plays, read from the block state's canonical name.
///
/// Vanilla owner: `NoteBlock.triggerEvent(BlockState, Level, BlockPos, int,
/// int)` under `LevelEvent.SOUND_NOTE_BLOCK_PLAY`, which asks its
/// `NoteBlockInstrument` state property. Megu owner: this projection of the
/// state's canonical string (`blocks_1211.json` makes every state name
/// property-complete), so the instrument is a fact of the block, never a
/// per-block or per-instrument table.
pub(in crate::live_session) fn note_block_instrument(
    world: &WorldState,
    state: u32,
) -> Option<String> {
    let name = world.blocks.state_name(state)?;
    let (_, block, properties) = parse_block_state_name(name).ok()?;
    if block != "note_block" {
        return None;
    }
    properties
        .iter()
        .find_map(|(key, value)| (key == "instrument").then(|| value.clone()))
}

/// `NoteBlockInstrument`'s own sound-event family: every instrument that owns a
/// client-side note answers an event under this prefix, so a row outside it
/// (`custom_head`'s stored placeholder) is a per-position resolution this lane
/// does not own.
pub(in crate::live_session) const NOTE_BLOCK_SOUND_FAMILY: &str = "block.note_block.";

/// Vanilla `NoteBlockEntity.getPitchFromNote` / `NoteBlock.triggerEvent`'s
/// `(float)Math.pow(2.0, (note - 12) / 12.0)` — the wire `parameter` is the
/// note index `0..=24`.
pub(in crate::live_session) fn note_block_pitch(note: u8) -> f32 {
    2.0_f32.powf((f32::from(note.min(24)) - 12.0) / 12.0)
}

/// The sound-group row `name` resolves to in
/// `assets/block_sound_facts_1211.json`, `None` for names outside the
/// vanilla table (modded blocks) or an unavailable artifact.
pub(in crate::live_session) fn block_sound_group_fact(
    name: &str,
) -> Option<&'static crate::block_sound_facts::BlockSoundGroup> {
    let short = block_state_base_name(name);
    let bare = short.rsplit(':').next().unwrap_or(short);
    crate::block_sound_facts::active()?.group_of(bare)
}

/// Decoded `level_particles` options → the payload the bounded particle
/// store renders. Unknown Mod options degrade to
/// [`VanillaParticlePayload::None`]; a vibration anchors at the spawn
/// position and travels to its block source (entity sources fall back to
/// the spawn point, since the client only has the packet's coordinates).
pub(in crate::live_session) fn vanilla_particle_payload(
    options: &DecodedParticleOptions,
    pos: [f64; 3],
) -> VanillaParticlePayload {
    let origin = pos.map(|value| value as f32);
    match options {
        DecodedParticleOptions::Empty | DecodedParticleOptions::Unknown(_) => {
            VanillaParticlePayload::None
        }
        DecodedParticleOptions::BlockState(state) => {
            VanillaParticlePayload::BlockState((*state).max(0) as u32)
        }
        DecodedParticleOptions::Dust {
            red,
            green,
            blue,
            scale,
        } => VanillaParticlePayload::Dust {
            rgb: [*red, *green, *blue],
            scale: *scale,
        },
        DecodedParticleOptions::DustColorTransition { from, scale, to } => {
            VanillaParticlePayload::DustColorTransition {
                from_rgb: *from,
                to_rgb: *to,
                scale: *scale,
            }
        }
        DecodedParticleOptions::SculkCharge { roll } => {
            VanillaParticlePayload::SculkCharge { roll: *roll }
        }
        DecodedParticleOptions::Item { slot_wire } => {
            let mut reader = WireReader::new(slot_wire);
            if !reader.read_bool().unwrap_or(false) {
                VanillaParticlePayload::None
            } else {
                let item_id = reader.read_varint().unwrap_or_default().max(0) as u32;
                VanillaParticlePayload::ItemStack(item_id)
            }
        }
        DecodedParticleOptions::Vibration {
            source,
            arrival_ticks,
        } => {
            let destination = match source {
                VibrationSource::Block(block) => [
                    block[0] as f32 + 0.5,
                    block[1] as f32 + 0.5,
                    block[2] as f32 + 0.5,
                ],
                VibrationSource::Entity { .. } => origin,
            };
            VanillaParticlePayload::Vibration {
                origin,
                destination,
                travel_ticks: (*arrival_ticks).clamp(1, i32::from(u16::MAX)) as u16,
            }
        }
        DecodedParticleOptions::Shriek { delay } => VanillaParticlePayload::Shriek {
            delay_ticks: (*delay).max(0) as u32,
        },
        DecodedParticleOptions::EntityEffect { argb } => VanillaParticlePayload::EntityEffect {
            rgba: [
                ((argb >> 16) & 0xff) as f32 / 255.0,
                ((argb >> 8) & 0xff) as f32 / 255.0,
                (argb & 0xff) as f32 / 255.0,
                ((argb >> 24) & 0xff) as f32 / 255.0,
            ],
        },
    }
}

pub(in crate::live_session) type FaceSprites = [Option<String>; 6];

/// Vanilla `LiquidBlockRenderer.setupSprites` / `tesselate`: `sprites[0]` is
/// the still sprite for the up **and** down quad and `sprites[1]` is the flow
/// sprite for every side quad. `water_overlay` (FLD-9) stays unassigned: the
/// lookup table is per state and per direction, so a rule that selects the
/// sprite from the *neighbour* block cannot be expressed here.
pub(in crate::live_session) fn fluid_face_sprites(
    namespace: &str,
    block: &str,
    has_sprite: &impl Fn(&str) -> bool,
) -> Option<FaceSprites> {
    if namespace != "minecraft" {
        return None;
    }
    let (still, flow) = match block {
        "water" => ("block/water_still", "block/water_flow"),
        "lava" => ("block/lava_still", "block/lava_flow"),
        _ => return None,
    };
    if !has_sprite(still) || !has_sprite(flow) {
        return None;
    }
    let mut faces = FaceSprites::default();
    for (direction, face) in faces.iter_mut().enumerate() {
        *face = Some(
            match Direction::ALL[direction] {
                Direction::Down | Direction::Up => still,
                _ => flow,
            }
            .to_string(),
        );
    }
    Some(faces)
}

/// Resolve `name` against the packed atlas placements the way
/// `GpuRenderer::atlas_sprite_index` does: exact sprite name first, then the
/// path part of a `namespace:path` id, then a `minecraft:`-prefixed guess.
pub(in crate::live_session) fn sprite_placement<'a>(
    placements: &'a BTreeMap<String, SpritePlacement>,
    name: &str,
) -> Option<&'a SpritePlacement> {
    if let Some(found) = placements.get(name) {
        return Some(found);
    }
    if let Some((_, path)) = name.split_once(':') {
        if let Some(found) = placements.get(path) {
            return Some(found);
        }
    }
    placements.get(&format!("minecraft:{name}"))
}

/// Normalized `[u0, v0, u1, v1]` rect of one packed block sprite.
pub(in crate::live_session) fn sprite_uv_rect(
    meta: &CompiledAssetMeta,
    name: &str,
) -> Option<[f32; 4]> {
    let placement = sprite_placement(&meta.placements, name)?;
    let width = meta.atlas_width as f32;
    let height = meta.atlas_height as f32;
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let x = placement.x as f32;
    let y = placement.y as f32;
    Some([
        x / width,
        y / height,
        (x + placement.width as f32) / width,
        (y + placement.height as f32) / height,
    ])
}

/// `BlockState.getParticleIcon`: the block model's `particle` material, which
/// `block/cube_all`-style models bind to `#all`. A model without an explicit
/// `particle` key falls back to the face textures, exactly what the model
/// baker would draw. `None` leaves the particle on its own atlas sprite.
pub(in crate::live_session) fn block_particle_sprite(
    meta: &CompiledAssetMeta,
    state_name: &str,
    has_sprite: impl Fn(&str) -> bool,
) -> Option<String> {
    let (namespace, block, properties) = parse_block_state_name(state_name).ok()?;
    let def = meta.blockstates.get(&format!("{namespace}:{block}"))?;
    let mut props = blockstate::representative_props(def);
    props.extend(properties);
    let resolution = blockstate::resolve_blockstate(def, &props, [0, 0, 0]).ok()?;
    let specs = match resolution {
        BlockStateResolution::Variant(variant) => vec![variant],
        BlockStateResolution::Multipart(variants) => variants,
    };
    let mut fallback = None;
    for spec in &specs {
        let Ok(textures) = meta.model_stack.resolved_textures(&spec.model) else {
            continue;
        };
        if let Some(texture) = textures.get("particle").filter(|t| has_sprite(t)) {
            return Some(texture.clone());
        }
        if fallback.is_none() {
            fallback = ["all", "texture", "cross", "side", "up"]
                .iter()
                .find_map(|key| {
                    textures
                        .get(*key)
                        .filter(|texture| has_sprite(texture.as_str()))
                        .cloned()
                });
        }
    }
    fallback
}

/// Packed cubes use the first model layer facing each direction. The
/// baked-geometry path draws additional layers such as the grass fringe.
pub(crate) fn block_face_sprites(
    meta: &CompiledAssetMeta,
    state_name: &str,
    has_sprite: impl Fn(&str) -> bool,
) -> Option<FaceSprites> {
    let (namespace, block, properties) = parse_block_state_name(state_name).ok()?;
    // Real fluids have no `elements`, so the model path below would resolve
    // every face from the block model's `particle` texture — all six faces
    // `*_still`. Vanilla never does that: the sides animate with `*_flow`.
    if let Some(faces) = fluid_face_sprites(&namespace, &block, &has_sprite) {
        return Some(faces);
    }
    let def = meta.blockstates.get(&format!("{namespace}:{block}"))?;
    let mut props = blockstate::representative_props(def);
    // Prefer the default upright and snow-free models for registries that
    // only supply block names. Real properties always take precedence.
    props.extend(properties);
    let preferred = if namespace == "minecraft" && state_name == block_state_base_name(state_name) {
        let mut preferred = props.clone();
        for (key, value) in [("axis", "y"), ("snowy", "false")] {
            if let Some(prop) = preferred.get_mut(key) {
                *prop = value.into();
            }
        }
        blockstate::resolve_blockstate(def, &preferred, [0, 0, 0]).ok()
    } else {
        None
    };
    let resolution =
        preferred.or_else(|| blockstate::resolve_blockstate(def, &props, [0, 0, 0]).ok())?;
    let specs = match resolution {
        BlockStateResolution::Variant(variant) => vec![variant],
        BlockStateResolution::Multipart(variants) => variants,
    };
    let mut faces = FaceSprites::default();
    let mut texture_maps = Vec::new();
    for spec in &specs {
        if let Ok(model) = bake_model(&meta.model_stack, &spec.model, spec.x_deg, spec.y_deg) {
            for quad in model.quads {
                let direction = quad.cullface.or_else(|| {
                    let normals = [
                        [0.0, -1.0, 0.0],
                        [0.0, 1.0, 0.0],
                        [0.0, 0.0, -1.0],
                        [0.0, 0.0, 1.0],
                        [-1.0, 0.0, 0.0],
                        [1.0, 0.0, 0.0],
                    ];
                    normals
                        .iter()
                        .position(|normal| *normal == quad.normal)
                        .map(|index| Direction::ALL[index])
                });
                if let Some(direction) = direction {
                    let face = &mut faces[direction as usize];
                    if face.is_none() && has_sprite(&quad.texture) {
                        *face = Some(quad.texture.to_string());
                    }
                }
            }
        }
        if faces.iter().all(Option::is_some) {
            return Some(faces);
        }
        if let Ok(textures) = meta.model_stack.resolved_textures(&spec.model) {
            texture_maps.push(textures);
        }
    }
    let face_keys: [&[&str]; 6] = [
        &["down", "bottom", "end", "side"],
        &["up", "top", "end", "side"],
        &["north", "front", "side"],
        &["south", "back", "side"],
        &["west", "side"],
        &["east", "side"],
    ];
    for (face, keys) in faces.iter_mut().zip(face_keys) {
        if face.is_some() {
            continue;
        }
        let texture = keys
            .iter()
            .copied()
            .chain(["all", "texture", "cross"])
            .find_map(|key| {
                texture_maps
                    .iter()
                    .filter_map(|textures| textures.get(key))
                    .find(|texture| has_sprite(texture))
            })
            .or_else(|| {
                texture_maps
                    .iter()
                    .flat_map(|textures| textures.iter())
                    .find(|(key, texture)| key.as_str() != "particle" && has_sprite(texture))
                    .map(|(_, texture)| texture)
            })
            .or_else(|| {
                texture_maps
                    .iter()
                    .filter_map(|textures| textures.get("particle"))
                    .find(|texture| has_sprite(texture))
            });
        *face = texture.cloned();
    }
    faces.iter().any(Option::is_some).then_some(faces)
}

pub(in crate::live_session) fn state_sprite_assignments(
    world: &WorldState,
    mod_registry: Option<&ClientModRegistry>,
    meta: &CompiledAssetMeta,
    renderer: &GpuRenderer,
) -> Vec<(u32, FaceSprites, u8)> {
    let mut per_state_name: HashMap<&str, Option<FaceSprites>> = HashMap::new();
    let mut uses_properties = HashMap::new();
    let named_states = world.blocks.state_names().len();
    let dense_count = world.registry.as_ref().map_or(named_states, |registry| {
        named_states.max(registry.state_count())
    });
    let vanilla = (0..dense_count as u32).filter_map(|state| {
        world
            .blocks
            .state_name(state)
            .or_else(|| world.registry.as_ref()?.state_name(state).ok())
            .map(|name| (state, name))
    });
    let dynamic = mod_registry.into_iter().flat_map(|registry| {
        registry
            .block_states()
            .map(|(state, entry)| (state, entry.name.as_str()))
    });
    vanilla
        .chain(dynamic)
        .filter_map(|(state, name)| {
            let base = block_state_base_name(name);
            let grass = matches!(base, "grass_block" | "minecraft:grass_block");
            // Vanilla keys the cutout alpha threshold off the block class, not
            // the sprite: only `LeavesBlock` renders with `cutoutMipped`.
            let mut flags = 0;
            if grass {
                flags |= FACE_TINT_GRASS_TOP;
            }
            if is_cutout_mipped_block(base) {
                flags |= FACE_CUTOUT_MIPPED;
            }
            // Properties unused by the model (such as leaf distance) share
            // the baked result. Blocks with state-dependent models retain theirs.
            let uses_properties = *uses_properties.entry(base).or_insert_with(|| {
                meta.blockstates
                    .get(base)
                    .or_else(|| meta.blockstates.get(&format!("minecraft:{base}")))
                    .is_some_and(|def| !blockstate::representative_props(def).is_empty())
            });
            let model_name = if uses_properties { name } else { base };
            let faces = per_state_name.entry(model_name).or_insert_with(|| {
                block_face_sprites(meta, model_name, |texture| {
                    renderer.atlas_sprite_index(texture).is_some()
                })
            });
            if grass || faces.is_some() {
                Some((state, faces.clone().unwrap_or_default(), flags))
            } else {
                None
            }
        })
        .collect()
}

impl LiveSession {
    /// `FireworkRocketEntity.handleEntityEvent((byte) 17)` on the client:
    /// `level.createFireworks(x, y, z, xd, yd, zd, getExplosions())`.
    ///
    /// The rocket's explosion list lives in the `minecraft:fireworks` component
    /// of its item (`FireworkRocketEntity.getItem()`, tracked at metadata index
    /// 8); an empty list is vanilla's cloud branch — `random.nextInt(3) + 2`
    /// zero-velocity `CLOUD` puffs instead of a starter.
    pub(in crate::live_session) fn spawn_firework_explosion(&mut self, eid: i32) {
        let Some(entity) = self.world.entities.get(&eid).cloned() else {
            return;
        };
        if protocol_767_entity_name(entity.entity_type) != Some("minecraft:firework_rocket") {
            return;
        }
        let pos = entity.pos;
        let vel = entity.vel;
        let explosions = self.firework_explosions(eid);
        let seed = self.next_particle_seed(pos);
        if explosions.is_empty() {
            let mut rng = FireworkRng::new(seed);
            for index in 0..(2 + rng.next_int(2)) {
                let velocity = [
                    rng.next_gaussian() * 0.05,
                    0.005,
                    rng.next_gaussian() * 0.05,
                ];
                self.vanilla_particles.spawn_protocol(
                    VanillaParticleKind::Cloud.protocol_id(),
                    pos.map(|value| value as f32),
                    velocity.map(|value| value as f32),
                    seed ^ (u64::from(index) << 47),
                    VanillaParticlePayload::None,
                );
            }
            return;
        }
        self.vanilla_particles
            .spawn_firework_starter(pos, vel, explosions, seed);
    }

    /// The rocket item's `minecraft:fireworks` explosion list, decoded through
    /// the verified component table by registry name (no hardcoded component
    /// id). A stack without the component, or a payload the verified decoder
    /// refuses, yields no explosions — the cloud branch.
    pub(in crate::live_session) fn firework_explosions(&self, eid: i32) -> Vec<FireworkExplosion> {
        let Some(stack) = self
            .entity_metadata
            .get(&eid)
            .and_then(|meta| meta.item_stack.as_ref())
        else {
            return Vec::new();
        };
        let Some(VerifiedComponent::Fireworks { explosions, .. }) =
            crate::window::decode_stack_component(stack, "minecraft:fireworks")
        else {
            return Vec::new();
        };
        explosions
            .iter()
            .map(|explosion| FireworkExplosion {
                shape: i32::from(explosion.shape),
                colors: explosion.colors.clone(),
                fade_colors: explosion.fade_colors.clone(),
                trail: explosion.trail,
                flicker: explosion.twinkle,
            })
            .collect()
    }

    /// `FireworkRocketEntity.tick()`'s client branch: one `firework` spark at
    /// every live rocket each tick, handed to the particle store so the level
    /// owns the spawn exactly like `level.addParticle` does in vanilla.
    pub(in crate::live_session) fn queue_firework_rocket_trails(&mut self) {
        let rockets: Vec<([f64; 3], [f64; 3])> = self
            .world
            .entities
            .values()
            .filter(|entity| {
                protocol_767_entity_name(entity.entity_type) == Some("minecraft:firework_rocket")
            })
            .map(|entity| (entity.pos, entity.vel))
            .collect();
        for (pos, vel) in rockets {
            let seed = self.next_particle_seed(pos);
            self.vanilla_particles
                .queue_firework_rocket_trail(pos, vel, seed);
        }
    }

    /// Play this tick's firework sounds.
    ///
    /// The starter produces cues instead of touching audio, so the far/near
    /// variant is resolved here against the local camera — the distance test
    /// vanilla performs inside `FireworkParticles.Starter.isFarAwayFromCamera`.
    pub(in crate::live_session) fn play_firework_cues(&mut self) {
        let cues = self.vanilla_particles.drain_firework_cues();
        if cues.is_empty() {
            return;
        }
        let anchor = self.firework_camera_anchor();
        for cue in cues {
            let (name, volume, pitch, pos) = match cue {
                FireworkCue::Blast { pos, big, pitch } => {
                    let far = firework_is_far(anchor, pos);
                    let name = match (big, far) {
                        // `SoundEvents.FIREWORK_ROCKET_{LARGE_,}{BLAST,}_FAR`
                        // (`avp.iL`..`avp.iO`).
                        (true, true) => "minecraft:entity.firework_rocket.large_blast_far",
                        (true, false) => "minecraft:entity.firework_rocket.large_blast",
                        (false, true) => "minecraft:entity.firework_rocket.blast_far",
                        (false, false) => "minecraft:entity.firework_rocket.blast",
                    };
                    (name, 20.0, pitch, pos)
                }
                FireworkCue::Twinkle { pos, pitch } => {
                    let far = firework_is_far(anchor, pos);
                    // `SoundEvents.FIREWORK_ROCKET_TWINKLE{,_FAR}` (`avp.iR`/`iS`).
                    let name = if far {
                        "minecraft:entity.firework_rocket.twinkle_far"
                    } else {
                        "minecraft:entity.firework_rocket.twinkle"
                    };
                    (name, 20.0, pitch, pos)
                }
            };
            // `SoundSource.AMBIENT` (`avq.i`, ordinal 8).
            self.emit_effect_sound(name, 8, volume, pitch, pos.map(|value| value as f32));
        }
    }

    /// The local camera the firework distance test measures from: the frame's
    /// installed eye origin, or the player pose's eye before the window has
    /// installed one (`None` only in tests, which reads as "near" — the louder
    /// in-range variant).
    pub(in crate::live_session) fn firework_camera_anchor(&self) -> Option<[f64; 3]> {
        if let Some(pose) = self.render_frame_pose {
            return Some(pose.eye);
        }
        self.pose
            .map(|pose| [pose.feet[0], pose.feet[1] + 1.62, pose.feet[2]])
    }

    /// Tick the client-side entities and spawn what their own `tick()`
    /// reaches the level for.
    ///
    /// Vanilla's `PrimedTnt.tick()` decrements its fuse (tracked data index
    /// 8) and, while it stays positive, calls
    /// `level.addParticle(ParticleTypes.SMOKE, x, y + 0.5, z, 0.0, 0.0, 0.0)`
    /// on the client. The entity owns the tick, so the world hands back this
    /// tick's anchors and the level — the particle store — owns the spawn.
    pub(in crate::live_session) fn emit_primed_tnt_fuse_smoke(&mut self) {
        for pos in self.world.tick_entities() {
            let seed = self.next_particle_seed(pos.map(f64::from));
            self.vanilla_particles.spawn_protocol(
                VanillaParticleKind::Smoke.protocol_id(),
                pos,
                [0.0; 3],
                seed,
                VanillaParticlePayload::None,
            );
        }
    }

    /// `level_event` id → spatial sound (+ the tactile spark burst for
    /// the block-break family). The bounded record queue in
    /// [`WorldState::level_events`](megu_client::world::WorldState) keeps
    /// the history; this is the live feedback half.
    ///
    /// The sound itself is not decided here: `WorldState` already projected the
    /// id's row from `assets/level_event_sounds_1211.json` onto this packet, so
    /// this only plays the cue the vanilla `LevelRenderer` case describes.
    pub(in crate::live_session) fn apply_level_event(
        &mut self,
        event: i32,
        pos: [i32; 3],
        data: i32,
    ) {
        let center = [
            pos[0] as f32 + 0.5,
            pos[1] as f32 + 0.5,
            pos[2] as f32 + 0.5,
        ];
        if event == 2001 {
            let state = data.max(0) as u32;
            let mut boxes = Vec::new();
            self.world
                .blocks
                .push_collision_aabbs(state, pos[0], pos[1], pos[2], &mut boxes);
            if !boxes.is_empty() {
                let shapes: Vec<[f64; 6]> = boxes
                    .iter()
                    .map(|aabb| {
                        let origin = [pos[0] as f64, pos[1] as f64, pos[2] as f64];
                        [
                            aabb.min[0] - origin[0],
                            aabb.min[1] - origin[1],
                            aabb.min[2] - origin[2],
                            aabb.max[0] - origin[0],
                            aabb.max[1] - origin[1],
                            aabb.max[2] - origin[2],
                        ]
                    })
                    .collect();
                if self.within_simulation_distance(f64::from(pos[0]), f64::from(pos[2])) {
                    let sprite = self.block_particle_sprite(state);
                    let seed = self.next_particle_seed(center.map(f64::from));
                    self.vanilla_particles
                        .spawn_terrain_destroy(state, pos, &shapes, sprite, seed);
                }
            }
        } else if let Some(fx) = megu_client::vanilla_fx_facts::vanilla_fx_facts()
            .and_then(|facts| facts.level_event(event))
        {
            if let Some(particle) = fx.particle.as_deref() {
                if fx.particle_count > 0
                    && self.within_simulation_distance(f64::from(pos[0]), f64::from(pos[2]))
                {
                    let payload = if fx.color_from_data {
                        let rgb = [
                            ((data >> 16) & 0xff) as f32 / 255.0,
                            ((data >> 8) & 0xff) as f32 / 255.0,
                            (data & 0xff) as f32 / 255.0,
                        ];
                        VanillaParticlePayload::EntityEffect {
                            rgba: [rgb[0], rgb[1], rgb[2], 1.0],
                        }
                    } else if megu_client::vanilla_fx_facts::vanilla_fx_facts()
                        .and_then(|f| f.special_particle_sprite(particle))
                        .is_some_and(|s| s.dynamic_kind == "block_state_particle_icon")
                        || particle == "block"
                    {
                        VanillaParticlePayload::BlockState(data.max(0) as u32)
                    } else {
                        VanillaParticlePayload::None
                    };
                    let direction = fx.direction_from_data.then(|| match data {
                        0 => [0.0, -1.0, 0.0],
                        1 => [0.0, 1.0, 0.0],
                        2 => [0.0, 0.0, -1.0],
                        3 => [0.0, 0.0, 1.0],
                        4 => [-1.0, 0.0, 0.0],
                        _ => [1.0, 0.0, 0.0],
                    });
                    self.spawn_fx_particle_burst(
                        particle,
                        center.map(f64::from),
                        fx.particle_count,
                        fx.spread,
                        payload,
                        direction,
                    );
                }
            }
        }
        if matches!(event, 1505 | 2005) {
            self.on_tree_shake(center, None, (data.max(1) as f32 / 20.0).clamp(0.2, 1.0));
        } else if matches!(event, 2002 | 2007) {
            let tick = self.next_tactile_event_tick();
            self.tactile_sim.emit_fluid_entry(&FluidEntryEvent {
                pos: center,
                impact_speed: 0.0,
                body: megu_client_mesh::tactile_effects::FluidEntryBody::PlayerOrMediumMob,
                is_lava: false,
                seed_tick: tick,
            });
        }
        self.play_level_event_sound_at(event, Some(pos), data);
    }

    /// `block_event` → the one client-side sound a block's own
    /// `triggerEvent` still owns.
    ///
    /// Vanilla owner: `Block.triggerEvent(BlockState, Level, BlockPos, int,
    /// int)`. Of the vanilla blocks that implement it, only the note block
    /// plays audio the wire does not otherwise carry (`NoteBlock.triggerEvent`
    /// plays the note from the state's `instrument` property on the `RECORDS`
    /// source); chests, barrels, shulkers, bells and pistons are opened,
    /// closed, rung and extended by the server's authoritative `sound_effect`
    /// packets, so re-synthesizing them here played every one of those sounds
    /// twice (`audit G3` P1). The block event still arrives for those blocks —
    /// it is the redstone/animation signal — it just produces no sound.
    /// `block_type` is the wire's block-state id (the state the server named);
    /// the block placed at `pos` is the fallback for a session that has not
    /// synced the registry.
    pub(in crate::live_session) fn apply_block_event(
        &mut self,
        pos: [i32; 3],
        action: u8,
        parameter: u8,
        block_type: i32,
    ) {
        // `LevelEvent.SOUND_NOTE_BLOCK_PLAY` is the note-block action.
        const SOUND_NOTE_BLOCK_PLAY: u8 = 0;
        if action != SOUND_NOTE_BLOCK_PLAY {
            return;
        }
        let state = u32::try_from(block_type)
            .ok()
            .filter(|state| self.world.blocks.state_name(*state).is_some())
            .or_else(|| self.world.get_block_state(pos[0], pos[1], pos[2]));
        let Some(state) = state else {
            return;
        };
        let Some(instrument) = note_block_instrument(&self.world, state) else {
            return;
        };
        let is_custom_head = instrument == "custom_head";
        let Some(name) = (if is_custom_head {
            self.note_block_custom_head_sound(pos)
        } else {
            self.note_block_sound_for_instrument(&instrument)
        }) else {
            return;
        };
        // `NoteBlock.triggerEvent`: `SoundSource.RECORD`, volume `3.0F`.
        // Only `NoteBlockInstrument.isTunable()` (Type.BASE_BLOCK) scales pitch
        // by `2^((note - 12) / 12)`; mob-head (`imitate.*`) and `custom_head`
        // instruments always play at pitch `1.0F`.
        let is_tunable = !is_custom_head && !name.contains("block.note_block.imitate.");
        let pitch = if is_tunable {
            note_block_pitch(parameter)
        } else {
            1.0
        };
        let center = [
            pos[0] as f32 + 0.5,
            pos[1] as f32 + 0.5,
            pos[2] as f32 + 0.5,
        ];
        self.emit_effect_sound(&name, SOUND_CATEGORY_RECORD, 3.0, pitch, center);
    }

    /// `NoteBlock.getCustomSoundId(level, pos)`: reads `note_block_sound` from
    /// the `SkullBlockEntity` directly above `pos`.
    pub(in crate::live_session) fn note_block_custom_head_sound(
        &self,
        pos: [i32; 3],
    ) -> Option<String> {
        let above = [pos[0], pos[1].checked_add(1)?, pos[2]];
        match self.world.block_entity_visual_snapshot(above)? {
            megu_client::world::BlockEntityVisualSnapshot::Skull {
                note_block_sound: Some(sound),
                ..
            } if !sound.is_empty() => {
                if sound.contains(':') {
                    Some(sound)
                } else {
                    Some(format!("minecraft:{sound}"))
                }
            }
            _ => None,
        }
    }

    /// The `SoundEvents` entry one `NoteBlockInstrument` plays.
    ///
    /// Vanilla owner: `NoteBlockInstrument`'s own `SoundEvents` field — the 23
    /// rows are `block.note_block.{harp,bass,…}` for the playable family plus
    /// `block.note_block.imitate.{zombie,skeleton,creeper,dragon,
    /// wither_skeleton,piglin}` for the mob-head rows. Megu owner: the v2
    /// `assets/block_sound_facts_1211.json` instrument table, read through
    /// [`crate::block_sound_facts::installed_note_block_instrument_sound`], so
    /// every one of those rows resolves from data — the six mob-head
    /// instruments included.
    ///
    /// `custom_head` is the one row that is not a `block.note_block.*` event:
    /// vanilla stores `ui.button.click` there as a placeholder because the
    /// real sound comes from the head block entity at the note's position. A
    /// row outside the family therefore owns no synthesized note (the head lane
    /// is a separate owner), which is why the family prefix — not a name list —
    /// decides. An absent artifact (clean-room checkout) or an unknown
    /// instrument falls back to the historical
    /// `block.note_block.<instrument>` derivation, which the audio library
    /// reports as a missing event rather than a guessed mob-head sound.
    pub(in crate::live_session) fn note_block_sound_for_instrument(
        &self,
        instrument: &str,
    ) -> Option<String> {
        let Some(path) =
            crate::block_sound_facts::installed_note_block_instrument_sound(instrument)
        else {
            return Some(format!("minecraft:block.note_block.{instrument}"));
        };
        path.strip_prefix(NOTE_BLOCK_SOUND_FAMILY)
            .map(|_| format!("minecraft:{path}"))
    }

    /// `BlockState.getParticleIcon` for one state id, as a normalized block
    /// atlas rect. `None` until the block atlas metadata has loaded, or when
    /// the model names no packed sprite — the particle then keeps its own
    /// atlas sprite.
    pub(in crate::live_session) fn block_particle_sprite(&self, state: u32) -> Option<[f32; 4]> {
        let meta = self.atlas_meta.as_ref()?;
        let name = state_block_name(&self.world, self.mod_registry.as_ref(), state)?;
        let sprite = block_particle_sprite(meta, name, |texture| {
            sprite_placement(&meta.placements, texture).is_some()
        })?;
        sprite_uv_rect(meta, &sprite)
    }

    /// Resolve a `special_particle_sprites` texture rect from the terrain/block
    /// atlas (`assets/vanilla_fx_facts_1211.json`), covering fixed item particles
    /// (`item_slime`, `item_cobweb`, `item_snowball`) and block-state particles
    /// (`block_marker`, `dust_pillar`).
    pub(in crate::live_session) fn special_particle_sprite_uv(
        &self,
        kind: VanillaParticleKind,
        payload: VanillaParticlePayload,
    ) -> Option<[f32; 4]> {
        let spec = megu_client::vanilla_fx_facts::vanilla_fx_facts()
            .and_then(|facts| facts.special_particle_sprite(kind.registry_name()));
        match payload {
            VanillaParticlePayload::BlockState(state)
                if kind.canonical() == VanillaParticleKind::Block
                    || spec.is_some_and(|s| s.dynamic_kind == "block_state_particle_icon") =>
            {
                self.block_particle_sprite(state)
            }
            VanillaParticlePayload::ItemStack(item_id) => {
                let meta = self.atlas_meta.as_ref()?;
                let raw = crate::recipe_ingest::item_name_for_id(item_id);
                let bare = raw.strip_prefix("minecraft:").unwrap_or(&raw);
                for candidate in [format!("item/{bare}"), format!("block/{bare}")] {
                    if let Some(uv) = sprite_uv_rect(meta, &candidate) {
                        return Some(uv);
                    }
                }
                None
            }
            _ => {
                let texture = spec?.texture.as_deref()?;
                let meta = self.atlas_meta.as_ref()?;
                sprite_uv_rect(meta, texture)
            }
        }
    }

    /// Spawn a data-driven Vanilla particle burst sourced from
    /// `assets/vanilla_fx_facts_1211.json`.
    pub(in crate::live_session) fn spawn_fx_particle_burst(
        &mut self,
        particle_name: &str,
        pos: [f64; 3],
        count: u16,
        spread: f32,
        payload: VanillaParticlePayload,
        direction: Option<[f32; 3]>,
    ) {
        let Some(kind) = VanillaParticleKind::from_registry_name(particle_name) else {
            return;
        };
        let sprite = self.special_particle_sprite_uv(kind, payload);
        let origin = match direction {
            Some(dir) => [
                pos[0] + f64::from(dir[0]) * 0.55,
                pos[1] + f64::from(dir[1]) * 0.55,
                pos[2] + f64::from(dir[2]) * 0.55,
            ],
            None => pos,
        };
        let max_speed = if direction.is_some() { 0.12 } else { 0.08 };
        let seed = self.next_particle_seed(origin);
        self.vanilla_particles.spawn_level_particle_with_sprite(
            VanillaLevelParticleBurst {
                protocol_id: kind.protocol_id(),
                pos: origin,
                spread: [spread, spread, spread],
                max_speed,
                count: i32::from(count),
                seed,
                payload,
            },
            sprite,
        );
    }

    /// `level_particles` → the bounded billboard particle store, with
    /// vanilla `ClientPacketListener.handleParticleEvent` semantics, plus
    /// the tactile spark burst for the combat/blast families.
    ///
    /// The packet's palette id is resolved through the vanilla 1.21.1
    /// registry table (`PROTOCOL767_PARTICLE_KINDS`, 109 entries, verified
    /// against the pinned jar's `ParticleTypes` registration order); an id
    /// outside it is a Mod particle and stays unrendered. The decoded
    /// options queued by [`WorldState::apply_play_event`] carry the
    /// particle-specific payload (dust colour, block state, item, ...).
    pub(in crate::live_session) fn apply_level_particles(
        &mut self,
        particle_id: i32,
        count: i32,
        pos: [f64; 3],
        spread: [f32; 3],
        max_speed: f32,
    ) {
        // `WorldState` queues the spawn record and its decoded options in
        // lockstep; draining both keeps them aligned for the next packet.
        let queued = self.world.level_particles.pop_front();
        let options = self.world.level_particle_options.pop_front();
        let payload = match (queued, options) {
            (Some(spawn), Some((option_id, options)))
                if spawn.particle_id == particle_id && option_id == particle_id =>
            {
                vanilla_particle_payload(&options, pos)
            }
            _ => VanillaParticlePayload::None,
        };
        let Some(protocol_id) = u8::try_from(particle_id).ok() else {
            return;
        };
        let Some(kind) = VanillaParticleKind::from_protocol_id(protocol_id) else {
            return;
        };
        // Block/item terrain-sheet particles resolve their UVs from the block
        // atlas via `assets/vanilla_fx_facts_1211.json` (`block`,
        // `block_marker`, `dust_pillar`, `item`, `item_slime`, `item_cobweb`,
        // `item_snowball`).
        let block_sprite = self.special_particle_sprite_uv(kind, payload);
        // One advancing stream per packet: vanilla draws from the shared
        // client `RandomSource`, so two identical packets still differ.
        let seed = self.next_particle_seed(pos);
        self.vanilla_particles.spawn_level_particle_with_sprite(
            VanillaLevelParticleBurst {
                protocol_id,
                pos,
                spread,
                max_speed,
                count,
                seed,
                payload,
            },
            block_sprite,
        );
        if count == 0 {
            return;
        }
        let Some(material) = ImpactMaterial::for_vanilla_particle(kind) else {
            return;
        };
        let pos = [pos[0] as f32, pos[1] as f32, pos[2] as f32];
        let tick = self.next_tactile_event_tick();
        self.tactile_sim
            .emit_impact_sparks(pos, [0.0, 1.0, 0.0], material, tick);
    }
}
