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
/// elytra body-pitch ramp input), `Entity.swimAmount` (the `0..=1` swim
/// blend behind `getSwimAmount`), the `WalkAnimationState` walk clock, and
/// `Player.xCloak`/`yCloak`/`zCloak` plus `LivingEntity.yBodyRot`.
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
    /// Vanilla `WalkAnimationState` (`bup`): `updateWalkAnimation` sets the
    /// target once per 20 Hz tick and `position` accumulates it forever.
    pub(in crate::live_session) walk: WalkAnimationState,
    /// The position the walk clock last measured from — vanilla's
    /// `Entity.xo`/`yo`/`zo`, reconstructed per entity.
    pub(in crate::live_session) walk_prev_pos: Option<[f64; 3]>,
    /// `Player.xCloak`/`yCloak`/`zCloak`, the render-only cloak anchor
    /// `Player.moveCloak` springs toward the body.
    pub(in crate::live_session) cloak_pos: [f64; 3],
    /// `Player.xCloakO`/`yCloakO`/`zCloakO`.
    pub(in crate::live_session) prev_cloak_pos: [f64; 3],
    /// `false` until the anchor is seeded on the spawn/teleport pose.
    pub(in crate::live_session) cloak_seeded: bool,
    /// `LivingEntity.yBodyRotO` for the local player, snapshotted each 20 Hz
    /// tick so `CapeLayer` and the third-person body interpolate across it.
    pub(in crate::live_session) body_yaw_old: Option<f32>,
}

/// Vanilla `WalkAnimationState` (`bup`) — the unbounded walk clock every
/// `HumanoidModel.setupAnim` limb cycle is a function of.
///
/// `LivingEntity.aiStep` -> `calculateEntityAnimation` -> `updateWalkAnimation`
/// sets the target speed once per 20 Hz tick and `position` accumulates it
/// forever: vanilla never wraps it, which is why the rendered limb phase wraps
/// after the `0.6662F` multiply instead of before it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WalkAnimationState {
    /// `speedOld` (`bup.a`): the previous tick's amplitude.
    pub speed_old: f32,
    /// `speed` (`bup.b`): the `0..=1` amplitude.
    pub speed: f32,
    /// `position` (`bup.c`): the phase, unbounded.
    pub position: f32,
}

impl WalkAnimationState {
    /// `WalkAnimationState.update(float, float)` (`bup.a(FF)`): snapshot the
    /// old speed, chase the target at `factor`, then advance the phase by the
    /// speed the chase just produced.
    pub fn update(&mut self, target_speed: f32, factor: f32) {
        self.speed_old = self.speed;
        self.speed += (target_speed - self.speed) * factor;
        self.position += self.speed;
    }

    /// `WalkAnimationState.speed(float)` (`bup.b(F)`). `LivingEntityRenderer`
    /// (`glk` 413-421) caps it at `1.0F`; the `0.0` floor is unreachable
    /// because `updateWalkAnimation` only feeds `min(4d, 1)` from zero.
    pub fn speed_at(&self, partial: f32) -> f32 {
        (self.speed_old + (self.speed - self.speed_old) * partial).clamp(0.0, 1.0)
    }

    /// `WalkAnimationState.position(float)` (`bup.c(F)`): vanilla extrapolates
    /// the phase off the current tick by one tick's speed.
    pub fn position_at(&self, partial: f32) -> f32 {
        self.position - self.speed * (1.0 - partial)
    }
}

/// `Mth.rotLerp(float, float, float)` (`ayo.j(FFF)`): the shortest-arc lerp
/// `CapeLayer` reads `yBodyRotO`/`yBodyRot` through.
pub fn rot_lerp(partial: f32, start: f32, end: f32) -> f32 {
    start + partial * Mth::wrap_degrees_f32(end - start)
}

/// Vanilla `CapeLayer.doRender` (`gnv`) inputs for the local player at one
/// partial tick: the `moveCloak` lag, the interpolated `yBodyRot`, and the
/// `walkDist`/`bob` stride flap.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LocalCapeInputs {
    /// `lerp(pt, xCloakO, xCloak) - lerp(pt, xo, x)`, per axis.
    pub delta: [f32; 3],
    /// `Mth.rotLerp(pt, yBodyRotO, yBodyRot)`.
    pub body_yaw_deg: f32,
    /// `sin(lerp(pt, walkDistO, walkDist) * 6) * 32 * lerp(pt, oBob, bob)`.
    pub walk_bob: f32,
}

/// One `LivingEntity.calculateEntityAnimation` -> `updateWalkAnimation` batch
/// for a remote entity: `setSpeed(min(distance * 4, 1))` chased at `0.4` per
/// tick. The measured distance is spread over the ticks this batch covers, so
/// a stalled frame that folds three ticks does not triple-charge the clock.
fn advance_remote_walk(facts: &mut EntityMotionFacts, position: Option<[f64; 3]>, ticks: u32) {
    /// `WalkAnimationState.update`'s `0.4F` chase factor, vanilla's literal.
    const WALK_SPEED_CHASE: f32 = 0.4;
    let Some(position) = position else {
        return;
    };
    let previous = facts.walk_prev_pos.unwrap_or(position);
    facts.walk_prev_pos = Some(position);
    let dx = position[0] - previous[0];
    let dz = position[2] - previous[2];
    let distance = (dx * dx + dz * dz).sqrt() as f32;
    let target = (distance / ticks.max(1) as f32 * 4.0).min(1.0);
    for _ in 0..ticks {
        facts.walk.update(target, WALK_SPEED_CHASE);
    }
}

/// Vanilla `Mth.lerp(partial, previous, current)` sample of the local player's
/// own render pose — the feet, `yBodyRot`, head yaw and pitch the camera is
/// describing this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LocalRenderPose {
    pub feet: [f64; 3],
    pub body_yaw_deg: f32,
    pub head_yaw_deg: f32,
    pub pitch_deg: f32,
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

    /// The position the 20 Hz tick facts measure an entity's displacement from:
    /// the `entity_positions` mirror the audio listener uses, then the
    /// tracker's own accumulated `pos`.
    fn entity_tick_position(&self, eid: i32) -> Option<[f64; 3]> {
        self.entity_positions
            .get(&eid)
            .copied()
            .or_else(|| self.world.entities.get(&eid).map(|tracked| tracked.pos))
    }

    /// `(limbSwing, limbSwingAmount)` for `eid` at the frame's partial tick —
    /// `(walkAnimation.position(partial), walkAnimation.speed(partial))`,
    /// exactly what `LivingEntityRenderer.render` (`glk` 379-397) hands
    /// `setupAnim`. `None` while the entity has no walk clock yet, so a caller
    /// falls back to its own sample instead of pinning the limbs at rest.
    pub fn entity_walk_animation(&self, eid: i32) -> Option<(f32, f32)> {
        let partial = self.tick_partial();
        self.entity_motion.get(&eid).map(|facts| {
            (
                facts.walk.position_at(partial),
                facts.walk.speed_at(partial),
            )
        })
    }

    /// The local player's render pose at this frame's partial tick — the same
    /// `Mth.lerp(partial, xo, x)` / `Mth.rotLerp(partial, yBodyRotO, yBodyRot)`
    /// sample `Camera` and `CapeLayer` read, taken at *render* time so the
    /// third-person body cannot sit a frame behind its own eyes.
    pub fn local_player_render_pose(&self) -> Option<LocalRenderPose> {
        let eid = self.player_entity_id?;
        let pose = self.pose?;
        let previous = self.prev_pose.unwrap_or(pose);
        let partial = self.tick_phase();
        let lerp = |from: f64, to: f64| from + (to - from) * f64::from(partial);
        let body_yaw = self
            .entity_motion
            .get(&eid)
            .and_then(|facts| facts.body_yaw_old)
            .or(self.local_body_yaw_deg)
            .unwrap_or(pose.yaw);
        Some(LocalRenderPose {
            feet: std::array::from_fn(|axis| lerp(previous.feet[axis], pose.feet[axis])),
            body_yaw_deg: rot_lerp(
                partial,
                body_yaw,
                self.local_body_yaw_deg.unwrap_or(pose.yaw),
            ),
            head_yaw_deg: rot_lerp(partial, previous.yaw, pose.yaw),
            pitch_deg: previous.pitch + (pose.pitch - previous.pitch) * partial,
        })
    }

    /// Vanilla `CapeLayer.doRender` (`gnv` 70-346) inputs for the local player,
    /// interpolated at this frame's partial tick.
    ///
    /// `delta` is `lerp(pt, cloak, cloakO) - lerp(pt, posO, pos)` per axis, i.e.
    /// the cloak's own lag; `body_yaw_deg` is `Mth.rotLerp(pt, yBodyRotO,
    /// yBodyRot)`; `walk_bob` is `sin(lerp(pt, walkDistO, walkDist) * 6) * 32 *
    /// lerp(pt, oBob, bob)`. All three live on the 20 Hz tick, so this is the
    /// single place their partial-tick samples are taken.
    pub fn local_cape_inputs(&self) -> Option<LocalCapeInputs> {
        let eid = self.player_entity_id?;
        let facts = self.entity_motion.get(&eid)?;
        if !facts.cloak_seeded {
            return None;
        }
        let render = self.local_player_render_pose()?;
        let partial = self.tick_phase();
        let lerp = |from: f64, to: f64| from + (to - from) * f64::from(partial);
        // The body term is the render pose's own `yBodyRot` sample, so the cape
        // and the third-person torso can never disagree about the heading.
        let delta = std::array::from_fn(|axis| {
            (lerp(facts.prev_cloak_pos[axis], facts.cloak_pos[axis]) - render.feet[axis]) as f32
        });
        let walk_distance = lerp(
            f64::from(self.prev_walk_distance),
            f64::from(self.walk_distance),
        ) as f32;
        let stride_distance = lerp(
            f64::from(self.prev_stride_distance),
            f64::from(self.stride_distance),
        ) as f32;
        Some(LocalCapeInputs {
            delta,
            body_yaw_deg: render.body_yaw_deg,
            walk_bob: (walk_distance * 6.0).sin() * 32.0 * stride_distance,
        })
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
            self.entity_metadata.contains_key(eid)
                || self.entity_rigs.contains_key(eid)
                || Some(*eid) == self.player_entity_id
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
            // `LivingEntity.calculateEntityAnimation` -> `updateWalkAnimation`:
            // the remote walk clock steps on this same 20 Hz accumulator, from
            // the entity's own tick displacement. The local player's clock is
            // advanced by the physics lane instead (`step_local_player_physics`
            // owns the exact per-tick delta), so skip its id here.
            if Some(*eid) != self.player_entity_id {
                advance_remote_walk(facts, self.entity_tick_position(*eid), ticks);
            }
        }
        // A rig that has no `set_entity_data` yet still animates: `add_entity`
        // alone gives the tracker a position, which is all the walk clock needs.
        for eid in self.entity_rigs.keys() {
            if Some(*eid) == self.player_entity_id || self.entity_metadata.contains_key(eid) {
                continue;
            }
            let position = self.entity_tick_position(*eid);
            let facts = motion.entry(*eid).or_default();
            advance_remote_walk(facts, position, ticks);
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

    /// Partial tick inside the current 20 Hz step — the `partialTick` vanilla
    /// feeds every per-frame clock (the beacon beam's `beacon_beam_yaw`, the
    /// `WalkAnimationState` samples, the cape lag).
    ///
    /// This is [`Self::tick_phase`]: one clock, so an entity's animation can
    /// never be sampled a tick away from the pose it is drawn on. The
    /// entity-motion accumulator mirrors the physics accumulator instead of
    /// running a second clock of its own.
    pub fn tick_partial(&self) -> f32 {
        self.tick_phase()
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

    /// The local player's own entity id — `LocalPlayer.getId()` — whether or
    /// not it also reached the render mirror. Staging compares every wire
    /// entity against it to pick the local-player pose/clock path.
    pub fn local_player_eid(&self) -> Option<i32> {
        self.player_entity_id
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
        // The interpolated feet, not `tracked.pos`: this entry is built at
        // render time, so the body lands on the camera's own `Mth.lerp(partial,
        // xo, x)` sample instead of the pose the last mirror sync saw.
        let render = self.local_player_render_pose()?;
        Some((eid, spec, render.feet, Some(tracked)))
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
        // `yBodyRot` is advanced once per 20 Hz tick by
        // [`Self::tick_local_body_rotation`], never on the frame clock: a
        // per-frame chase ran 12x too fast at 240 Hz and could not be
        // interpolated because no tick had a `yBodyRotO` sample.
        let body_yaw = self.local_body_yaw_deg.unwrap_or(pose.yaw);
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
