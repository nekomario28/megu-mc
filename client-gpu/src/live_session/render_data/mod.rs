// SPDX-License-Identifier: LGPL-3.0-or-later
//! Per-frame render data: entity entries, shadows, lights, clouds and effects.

use super::*;

/// Vanilla's `LevelRenderer` crack cull: `if (d² > 1024.0) continue`.
pub(in crate::live_session) const CRACK_TARGET_CULL_SQUARED: f64 = 1024.0;

/// Hard cap on crack targets drawn in one frame. Vanilla iterates every
/// `BlockDestructionProgress` in range; the nearest sixteen are kept so the
/// per-frame staging buffer stays bounded.
pub(in crate::live_session) const MAX_CRACK_TARGETS: usize = 16;

/// Bound on the per-session crack decal geometry cache. Targeted states change
/// slowly, so a full cache is dropped rather than evicted piecemeal.
pub(in crate::live_session) const MAX_CRACK_DECALS: usize = 64;

pub(in crate::live_session) fn crack_target_distance_sq(pos: [i32; 3], camera: [f64; 3]) -> f64 {
    let dx = pos[0] as f64 - camera[0];
    let dy = pos[1] as f64 - camera[1];
    let dz = pos[2] as f64 - camera[2];
    dx * dx + dy * dy + dz * dz
}

pub(in crate::live_session) fn crack_target_in_range(pos: [i32; 3], camera: [f64; 3]) -> bool {
    crack_target_distance_sq(pos, camera) <= CRACK_TARGET_CULL_SQUARED
}

/// Unit-cube decal for sessions without a block-model catalog. Vanilla always
/// has models, so this only keeps break feedback visible in fallback-asset runs.
pub(in crate::live_session) fn fallback_crack_cube() -> Arc<[CrackQuad]> {
    static CUBE: OnceLock<Arc<[CrackQuad]>> = OnceLock::new();
    Arc::clone(CUBE.get_or_init(|| Arc::from(crack_fallback_cube())))
}

/// Crack decal geometry cached per targeted block, keyed by `(state id, world
/// position)` because multipart selectors are salt-selected by position.
pub(in crate::live_session) type CrackDecalCache =
    BTreeMap<(u32, [i32; 3]), Option<Arc<[CrackQuad]>>>;

/// Per-entity motion facts vanilla derives locally on the game-tick
/// accumulator instead of networking: `LivingEntity.fallFlyTicks` (the
/// elytra body-pitch ramp input) and `Entity.swimAmount` (the `0..=1`
/// swim blend behind `getSwimAmount`).
#[derive(Clone, Copy, Debug, Default)]
pub(in crate::live_session) struct EntityMotionFacts {
    /// Ticks spent under the fall-flying flag/pose; `0` while not gliding.
    pub(in crate::live_session) fall_fly_ticks: f32,
    /// `Entity.swimAmount` — chases `1.0` while visually swimming.
    pub(in crate::live_session) swim_amount: f32,
    /// `Guardian.ci` — attack clock in ticks; advances while the synced
    /// target id is nonzero and resets when that id changes
    /// (`cjz.a(ajw)` -> `onSyncedDataUpdated`).
    pub(in crate::live_session) guardian_attack_clock: i32,
    /// Target id the clock last advanced for; `0` before the first sync —
    /// a synced target of `0` means "no attack" and never advances anyway.
    pub(in crate::live_session) guardian_attack_clock_target: i32,
}

impl LiveSession {
    /// Decoded stack worn in vanilla wire equipment slot `slot` — `0`
    /// mainhand, `1` offhand, `2` feet, `3` legs, `4` chest, `5` head, the
    /// order `ClientboundSetEquipmentPacket` writes.
    ///
    /// This is the transport the armor appearance pass consumes: the decoded
    /// components never leave the session otherwise, which is why
    /// `HumanoidArmorLayer`'s equipment layers had no production caller.
    pub fn entity_equipment_stack(&self, eid: i32, slot: u8) -> Option<&ItemStackComponents> {
        self.entity_equipment.get(&(eid, slot))
    }

    /// `LivingEntity.fallFlyTicks` reconstruction for the elytra body-pitch
    /// ramp (`PlayerRenderer.setupRotations`): counts 20 Hz game ticks while
    /// the shared fall-flying flag/pose is set and resets when it clears.
    /// Vanilla never networks this counter — it is derived locally from the
    /// same flags the server sends.
    pub fn entity_fall_fly_ticks(&self, eid: i32) -> f32 {
        self.entity_motion
            .get(&eid)
            .map_or(0.0, |facts| facts.fall_fly_ticks)
    }

    /// `Entity.getSwimAmount(partial)` reconstruction — the `0..=1` swim
    /// blend `PlayerRenderer.setupRotations` lerps the body pitch with.
    pub fn entity_swim_amount(&self, eid: i32) -> f32 {
        self.entity_motion
            .get(&eid)
            .map_or(0.0, |facts| facts.swim_amount)
    }

    /// Advance the client-ticked motion facts once per 20 Hz game tick.
    ///
    /// `LivingEntity.fallFlyTicks` increments while `isFallFlying()` holds
    /// (shared flag `0x80` or pose `STANDING`→fall-fly id 1); `Entity`'s
    /// `swimAmount`/`swimAmountO` pair chases the visually-swimming target
    /// (`flags 0x10` or pose 3) at vanilla's `0.2`-per-tick lerp.
    pub(in crate::live_session) fn tick_entity_motion_facts(&mut self, ticks: u32) {
        let mut motion = std::mem::take(&mut self.entity_motion);
        motion.retain(|eid, _| {
            self.entity_metadata.contains_key(eid) || Some(*eid) == self.player_entity_id
        });
        for (eid, meta) in &self.entity_metadata {
            let fall_flying =
                meta.pose == Some(1) || meta.flags.is_some_and(|flags| flags & 0x80 != 0);
            let swimming =
                meta.pose == Some(3) || meta.flags.is_some_and(|flags| flags & 0x10 != 0);
            let facts = motion.entry(*eid).or_default();
            facts.fall_fly_ticks = if fall_flying {
                (facts.fall_fly_ticks + ticks as f32).min(10_000.0)
            } else {
                0.0
            };
            let target = if swimming { 1.0 } else { 0.0 };
            for _ in 0..ticks {
                facts.swim_amount += (target - facts.swim_amount) * 0.2;
            }
            // `cjz.m_()`: `ci` only ticks while `gm()` (target id != 0) and
            // caps at `t() = 80`; `a(ajw)` zeroes it whenever the synced
            // target accessor changes value.
            let attack_target = meta.guardian_attack_target.unwrap_or(0);
            if facts.guardian_attack_clock_target != attack_target {
                facts.guardian_attack_clock = 0;
                facts.guardian_attack_clock_target = attack_target;
            }
            if attack_target != 0 {
                facts.guardian_attack_clock = (facts.guardian_attack_clock + ticks as i32)
                    .min(megu_client_mesh::entity_aux_visuals::GUARDIAN_BEAM_DURATION as i32);
            }
        }
        // `LocalPlayer`'s motion facts are client-ticked from the predicted
        // physics pose — vanilla derives `fallFlyTicks`/`swimAmount` locally
        // for the same reason. Skipped when the server does mirror self
        // metadata: the loop above already owns that eid.
        if let Some(player) = self.player_entity_id {
            if !self.entity_metadata.contains_key(&player) {
                let fall_flying = self.physics_state.elytra_flying
                    || self.physics_state.pose == PlayerPoseKind::FallFlying;
                let swimming = self.physics_state.swimming
                    || self.physics_state.pose == PlayerPoseKind::Swimming;
                let facts = motion.entry(player).or_default();
                facts.fall_fly_ticks = if fall_flying {
                    (facts.fall_fly_ticks + ticks as f32).min(10_000.0)
                } else {
                    0.0
                };
                let target = if swimming { 1.0 } else { 0.0 };
                for _ in 0..ticks {
                    facts.swim_amount += (target - facts.swim_amount) * 0.2;
                }
            }
        }
        self.entity_motion = motion;
    }

    /// `Guardian.ci` attack clock plus the synced target id for the
    /// `entity_cutout_no_cull` beam (`gkx`/`cjz`), when the entity is a
    /// tracked guardian.
    pub fn entity_guardian_attack_state(&self, eid: i32) -> Option<(i32, i32)> {
        let target = self.entity_metadata.get(&eid)?.guardian_attack_target?;
        let clock = self
            .entity_motion
            .get(&eid)
            .map_or(0, |facts| facts.guardian_attack_clock);
        Some((clock, target))
    }

    /// Update a known entity location for entity-bound sound packets.
    /// Also feeds the audio entity trackers so `sound_entity` voices
    /// follow the mob instead of freezing at the ingest snapshot.
    pub fn set_entity_position(&mut self, entity_id: i32, position: [f64; 3]) {
        self.entity_positions.insert(entity_id, position);
        self.audio.update_entity_position(entity_id, position);
    }

    pub fn remove_entity_position(&mut self, entity_id: i32) {
        self.entity_positions.remove(&entity_id);
        self.audio.remove_entity_position(entity_id);
        // An orb that despawned (collected or merged) must not leave its XP
        // value behind for a later entity that reuses the id.
        self.experience_orb_values.remove(&entity_id);
    }

    /// Decoded `ExperienceOrb` value for one live entity.
    ///
    /// Vanilla owner: `ClientboundAddExperienceOrbPacket.count` — the field
    /// `ExperienceOrb.getIcon()` (`btc.s()`) walks its ladder with, and the
    /// `value` [`EntityRigPose::experience_value`] needs to pick its sprite
    /// frame. Megu owner: the protocol 767 `add_experience_orb` body still has
    /// no client decoder (`evidence/client-packets-status.md` records it as
    /// deferred, and `src/play_protocol.rs` only *encodes* it), so this is the
    /// store the eventual decoder writes through; the entity arrives here as an
    /// ordinary `add_entity` type 38 with no value.
    ///
    /// [`EntityRigPose::experience_value`]: megu_client_mesh::entity_rig::EntityRigPose::experience_value
    pub fn set_experience_orb_value(&mut self, entity_id: i32, value: i32) {
        if entity_id < 0 {
            return;
        }
        // `ExperienceOrb.setValue` clamps to `0..=32767` on the wire (`short`);
        // anything else is a decode bug, not an orb.
        if !(0..=i32::from(i16::MAX)).contains(&value) {
            return;
        }
        self.experience_orb_values.insert(entity_id, value);
    }

    /// `ExperienceOrb`'s XP value for one entity id, or `None` for anything
    /// that is not a decoded orb.
    pub fn experience_orb_value(&self, entity_id: i32) -> Option<i32> {
        self.experience_orb_values.get(&entity_id).copied()
    }

    /// Jitter-stream seed for one packet-spawned particle. The position bits
    /// keep a replay stable; advancing [`Self::level_particle_sequence`] keeps
    /// two identical packets apart, like vanilla's shared client
    /// `RandomSource`.
    pub(in crate::live_session) fn next_particle_seed(&mut self, pos: [f64; 3]) -> u64 {
        self.level_particle_sequence = self.level_particle_sequence.wrapping_add(1);
        pos[0].to_bits().rotate_left(7)
            ^ pos[1].to_bits().rotate_left(29)
            ^ pos[2].to_bits().rotate_left(43)
            ^ self
                .level_particle_sequence
                .wrapping_mul(0x9e37_79b9_7f4a_7c15)
    }

    /// Vanilla `LevelRenderer` crack targets: every `BlockDestructionProgress`
    /// within 32 blocks of `camera`, collapsed to the highest stage per
    /// position (`SortedSet.last()`), with the local player's predicted
    /// progress merged in. Bounded to [`MAX_CRACK_TARGETS`] nearest entries.
    pub fn block_break_stage_targets(&self, camera: [f64; 3]) -> Vec<([i32; 3], u8)> {
        let local_target = self
            .mining
            .target
            .filter(|_| !self.mining.complete && self.mining.progress > 0.0)
            .map(|(pos, _)| {
                // `MultiPlayerGameMode.getDestroyStage`:
                // `(int)(destroyProgress * 10.0F)`, cleared to -1 at zero.
                let stage = (self.mining.progress.clamp(0.0, 0.999) * 10.0) as u8;
                (pos, stage)
            });
        if self.world.block_destructions.is_empty() {
            return match local_target {
                Some((pos, stage))
                    if stage <= CRACK_STAGE_MAX && crack_target_in_range(pos, camera) =>
                {
                    vec![(pos, stage)]
                }
                _ => Vec::new(),
            };
        }
        let mut stages: BTreeMap<[i32; 3], u8> = BTreeMap::new();
        let mut consider = |pos: [i32; 3], stage: u8| {
            if stage > CRACK_STAGE_MAX || !crack_target_in_range(pos, camera) {
                return;
            }
            let entry = stages.entry(pos).or_insert(stage);
            *entry = (*entry).max(stage);
        };
        for progress in self.world.block_destructions.values() {
            consider(progress.pos, progress.stage);
        }
        if let Some((pos, stage)) = local_target {
            consider(pos, stage);
        }
        if stages.is_empty() {
            return Vec::new();
        }
        let mut ordered: Vec<([i32; 3], u8)> = stages.into_iter().collect();
        if ordered.len() > MAX_CRACK_TARGETS {
            ordered.sort_by(|left, right| {
                crack_target_distance_sq(left.0, camera)
                    .total_cmp(&crack_target_distance_sq(right.0, camera))
                    .then_with(|| left.0.cmp(&right.0))
            });
            ordered.truncate(MAX_CRACK_TARGETS);
        }
        ordered
    }

    /// Crack targets with their block-model decal geometry, ready for the
    /// render pass. States without a baked model (block-entity-rendered blocks,
    /// modded dynamic states, or a session without the Vanilla JAR) draw no
    /// overlay — the same outcome as Vanilla's `RenderShape` early-out.
    pub fn block_break_targets(&mut self, camera: [f64; 3]) -> Vec<CrackTarget> {
        let stages = self.block_break_stage_targets(camera);
        let mut targets = Vec::with_capacity(stages.len());
        for (pos, stage) in stages {
            if let Some(quads) = self.crack_decals_at(pos) {
                targets.push(CrackTarget { pos, stage, quads });
            }
        }
        targets
    }

    /// Baked crack decal geometry for the block state at `pos`.
    pub(in crate::live_session) fn crack_decals_at(
        &mut self,
        pos: [i32; 3],
    ) -> Option<Arc<[CrackQuad]>> {
        let state_id = self.world.get_block_state(pos[0], pos[1], pos[2])?;
        // Global state 0 is air: Vanilla's loop skips it through the model's
        // empty quad list, and the state-name table has no model for it.
        if state_id == 0 {
            return None;
        }
        let key = (state_id, pos);
        if let Some(cached) = self.crack_decals.get(&key) {
            return cached.clone();
        }
        let baked = match self.block_model_catalog.as_ref() {
            None => Some(fallback_crack_cube()),
            Some(catalog) => {
                let name = self
                    .world
                    .blocks
                    .state_names()
                    .get(usize::try_from(state_id).ok()?)?;
                let baked_quads = catalog.bake_state_quads_at(name, pos)?;
                let quads: Arc<[CrackQuad]> = Arc::from(crack_quads(&baked_quads));
                (!quads.is_empty()).then_some(quads)
            }
        };
        if self.crack_decals.len() >= MAX_CRACK_DECALS {
            self.crack_decals.clear();
        }
        self.crack_decals.insert(key, baked.clone());
        baked
    }

    /// The classified rig for a tracked entity (set on `add_entity`).
    pub fn entity_rig(&self, entity_id: i32) -> Option<&EntityRigSpec> {
        self.entity_rigs.get(&entity_id)
    }

    /// Record an `add_entity` whose type id `classify_entity_rig` rejected.
    /// The draw path resolves it through `classify_entity_rig_or_fallback` —
    /// a named modded archetype when the configuration-phase
    /// `minecraft:entity_type` registry supplied one, else the
    /// `modded:unresolved` `GenericProxy` — so the fallback is counted per
    /// wire id and reported once per id on stderr, never silently.
    pub(in crate::live_session) fn note_unclassified_entity_spawn(
        &mut self,
        eid: i32,
        entity_type: i32,
    ) {
        /// Distinct wire ids worth an stderr line each; the counters record
        /// every spawn regardless.
        const REPORTED_TYPE_LIMIT: usize = 16;
        self.unclassified_entity_spawns = self.unclassified_entity_spawns.saturating_add(1);
        let key = u32::try_from(entity_type).unwrap_or(u32::MAX);
        let count = self.unclassified_entity_types.entry(key).or_insert(0);
        *count = count.saturating_add(1);
        if *count == 1 && self.unclassified_entity_types.len() <= REPORTED_TYPE_LIMIT {
            eprintln!(
                "megu-client-gpu: entity {eid} spawned with unclassified entity_type \
                 {entity_type}; rig resolves through the GenericProxy fallback"
            );
        }
    }

    /// Main-hand item id a tracked entity holds (equipment slot 0) —
    /// `Some` lets rigged holders (the fox's mouth slot) rebuild their
    /// mesh on pick-up/drop without a pose change.
    pub fn entity_mainhand_item_id(&self, eid: i32) -> Option<i32> {
        self.entity_equipment
            .get(&(eid, 0))
            .map(|stack| stack.item_id)
    }

    /// Partial tick inside the current 20 Hz entity-motion step — the
    /// `partialTick` vanilla feeds per-frame clocks like the beacon beam's
    /// `beacon_beam_yaw`.
    pub fn tick_partial(&self) -> f32 {
        (self.entity_motion_accumulator / 0.05).clamp(0.0, 1.0)
    }

    /// Iterate renderable live entities — every tracked entity that has a
    /// rig classification — as `(entity_id, rig spec, world feet position,
    /// tracked packet state)`. Positions prefer the `entity_positions`
    /// mirror the audio listener uses, falling back to the entity
    /// tracker's own accumulated `pos`. `tracked` is `None` only for a
    /// rigged entity the tracker has not mirrored yet (or already
    /// dropped); callers render it with the default pose.
    ///
    /// The local player joins the chain through
    /// [`Self::local_player_render_entry`]: vanilla's `LocalPlayer` is
    /// constructed client-side at login and sits in
    /// `entitiesForRendering` from the first frame, but no `add_entity`
    /// ever names it, so `entity_rigs`/`world.entities` alone would skip
    /// it forever. Its position is the mirror's own `pose.feet` — the
    /// freshest source, ahead of the pose-write cadence
    /// `entity_positions` keeps.
    pub fn entity_render_entries(
        &self,
    ) -> impl Iterator<
        Item = (
            i32,
            EntityRigSpec,
            [f64; 3],
            Option<&megu_client::world::TrackedEntity>,
        ),
    > + '_ {
        self.entity_rigs
            .iter()
            .filter_map(|(eid, spec)| {
                let pos = self
                    .entity_positions
                    .get(eid)
                    .copied()
                    .or_else(|| self.world.entities.get(eid).map(|tracked| tracked.pos))?;
                Some((*eid, *spec, pos, self.world.entities.get(eid)))
            })
            .chain(self.local_player_render_entry())
    }

    /// The entity id [`Self::entity_render_entries`] yields for the local
    /// player, or `None` while the session has no player id, no pose yet,
    /// or a wire `add_entity` already claimed the id (never on a vanilla
    /// server — defensive against modded ones that spawn a second entity
    /// under the player's id, which would otherwise draw twice). Render
    /// caches key per-entity state by this id, so they consult it to keep
    /// the local player's rows alive across refreshes.
    pub fn local_player_render_eid(&self) -> Option<i32> {
        let eid = self.player_entity_id?;
        if self.entity_rigs.contains_key(&eid) || self.world.entities.contains_key(&eid) {
            return None;
        }
        self.local_player_tracked.as_ref().map(|_| eid)
    }

    /// The local player's render entry — see [`Self::local_player_render_eid`]
    /// for when it exists.
    pub(in crate::live_session) fn local_player_render_entry(
        &self,
    ) -> Option<(
        i32,
        EntityRigSpec,
        [f64; 3],
        Option<&megu_client::world::TrackedEntity>,
    )> {
        let eid = self.local_player_render_eid()?;
        let tracked = self.local_player_tracked.as_ref()?;
        let spec = classify_entity_rig(PLAYER_ENTITY_TYPE_ID)?;
        // `tracked.pos` is `pose.feet` from this frame's mirror sync — the
        // freshest source; `entity_positions` only refreshes on pose
        // writes and can also be repurposed by entity-bound sound packets.
        Some((eid, spec, tracked.pos, Some(tracked)))
    }

    /// Rebuild the local player's render mirror — the client-side half of
    /// vanilla's `LocalPlayer` spawn (`ClientPacketListener.handleLogin`
    /// constructs it locally; the server never sends `add_entity` for it).
    /// The row carries the same fields a remote player's `add_entity` +
    /// move packets would: uuid for skin/slim parity, pose-derived
    /// position/yaw/pitch, physics velocity for limb swing, and the
    /// held-item stacks mirrored out of `player_inventory` so the
    /// equipment queries the rig already runs for remotes see the local
    /// player's hands too.
    ///
    /// Called wherever the pose is written (movement, teleports, respawn
    /// resets) and once per frame so the hurt/swing decay the packet path
    /// never sees stays live.
    pub(in crate::live_session) fn sync_local_player_render(&mut self) {
        let (Some(eid), Some(pose)) = (self.player_entity_id, self.pose) else {
            self.local_player_tracked = None;
            return;
        };
        let vel = self.physics_state.vel;
        // Vanilla `LivingEntity.tickHeadTurn`: align torso to movement heading,
        // flipping 180° when walking backward relative to `pose.yaw`, and clamp
        // torso yaw within ±75° of head yaw so backing up never twists the neck.
        let body_yaw = Self::tick_local_body_yaw(self.local_body_yaw_deg, pose.yaw, vel[0], vel[2]);
        self.local_body_yaw_deg = Some(body_yaw);
        let held_stack = |slot: i32| {
            self.player_inventory
                .get(&slot)
                .filter(|stack| stack.item_id > 0 && stack.count > 0)
                .cloned()
        };
        let hotbar_slot = 36 + self.hud.selected_slot.min(8) as i32;
        // `set_equipment` equivalent for the local player: the held stacks
        // and worn armor ride `player_inventory`, so mirror them into the
        // equipment map the appearance/held-item queries already read for
        // remotes. Window-0 container slots: hotbar `36 + selected` main
        // hand, `45` offhand, `5..=8` armor head/chest/legs/feet — the wire
        // equipment ids run main 0, off 1, feet 2, legs 3, chest 4, head 5.
        let equipment_sources = [(hotbar_slot, 0u8), (45, 1), (5, 5), (6, 4), (7, 3), (8, 2)];
        let mut equipment_mask = 0u8;
        for (container_slot, wire_slot) in equipment_sources {
            match held_stack(container_slot) {
                Some(stack) => {
                    equipment_mask |= 1u8 << wire_slot;
                    self.entity_equipment.insert((eid, wire_slot), stack);
                }
                None => {
                    self.entity_equipment.remove(&(eid, wire_slot));
                }
            }
        }
        let local_animation = if self.swinging {
            let duration = i32::from(megu_client::world::ARM_SWING_TICKS);
            let remaining = (duration - self.swing_time.max(0)).clamp(1, duration) as u8;
            self.world.entity_animation_ticks.insert(eid, remaining);
            Some(0u8)
        } else {
            self.world.entity_animation_ticks.remove(&eid);
            None
        };
        self.local_player_tracked = Some(TrackedEntity {
            eid,
            uuid: self.local_player_uuid.unwrap_or([0; 16]),
            entity_type: i32::from(PLAYER_ENTITY_TYPE_ID),
            pos_q: pose.feet.map(quantize_pos_4096),
            pos: pose.feet,
            vel,
            yaw_deg: body_yaw,
            pitch_deg: pose.pitch,
            head_yaw_deg: pose.yaw,
            on_ground: self.physics_state.on_ground,
            // `hurtTime` counts 10 -> 0 across the 0.5 s hurt animation;
            // `LocalHurtAnimation::progress` is its 1 -> 0 complement.
            hurt_ticks: self
                .local_hurt
                .as_ref()
                .map_or(0, |hurt| (hurt.progress() * 10.0).round() as u8),
            last_animation: local_animation,
            equipment_slots: equipment_mask,
            spawn_data: 0,
            projectile_acceleration: 0.0,
        });
    }
}

pub(in crate::live_session) mod clouds;
pub(in crate::live_session) mod entities;
pub(in crate::live_session) mod fx;
pub(in crate::live_session) mod lights;
pub use clouds::{
    cloud_deck_spec, is_cloud_subworld_id, CloudDeckMode, CloudDeckSpec, CLOUD_DECK_IDS,
    CLOUD_SUBWORLD_ID, CLOUD_SUBWORLD_ID_ALTO, CLOUD_SUBWORLD_ID_CIRRUS,
};
pub(in crate::live_session) use clouds::{CloudDeckCache, SUBWORLD_POSE_PLAYER_ABOARD};
pub use entities::{EntityContactShadowQuad, EntityShadowQuad, MAX_CONTACT_SHADOW_QUADS};
pub use fx::FIREWORK_EXPLODE_STATUS;
pub(in crate::live_session) use fx::{
    block_group_sound, block_sound_group_fact, explosion_sound_pitch, level_event_scalar,
    state_sprite_assignments,
};
pub(in crate::live_session) use lights::{
    state_block_name, NatureAmbienceScanCache, PlacedLightScanCache,
};
pub use lights::{item_dynamic_light_spec, DynamicLightSpec, MAX_DYNAMIC_LIGHTS};
