// SPDX-License-Identifier: LGPL-3.0-or-later
//! Local player physics, mining, item use, movement, view bob and hurt animation.

use super::*;

/// One 20 Hz physics tick in seconds — the clock every interpolation and the
/// window's camera tick descend from.
pub(in crate::live_session) const PHYSICS_TICK_SECS: f32 = 0.05;

/// `Entity.walkDist`'s scale: `+0.6 × horizontal distance` per tick.
const WALK_DIST_SCALE: f32 = 0.6;

/// `LivingEntity.bob`'s chase rate toward its target speed, per tick.
const STRIDE_CHASE_RATE: f32 = 0.4;

/// `LivingEntity.aiStep`'s cap on the bob's target speed.
const STRIDE_TARGET_MAX: f32 = 0.1;

/// Offset below which a bob accumulator is a `f32` crumb of the chase rather
/// than motion: snapping it to zero returns the camera and the hand to a
/// bit-exact rest instead of leaving a residual sway that alternates with the
/// partial tick.
const BOB_REST_EPSILON: f32 = 1.0e-4;

/// `Attributes.ATTACK_SPEED` as protocol 767 / the vanilla registry names it.
const ATTACK_SPEED_ATTRIBUTE: &str = "minecraft:generic.attack_speed";

/// `Player.createAttributes`' bare-handed `generic.attack_speed`: vanilla's
/// registry default (attacks per second) when no synced instance arrived.
const BARE_HAND_ATTACK_SPEED: f32 = 4.0;

/// `Player.attackStrengthTicker`'s ceiling: `LivingEntity.tick` stops counting
/// at 100 (`if (this.attackStrengthTicker < 100) ++`).
const ATTACK_STRENGTH_MAX_TICKER: f32 = 100.0;

/// Result of one local-player physics frame, including camera and locomotion animation inputs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocalPhysicsOutput {
    pub pose: PlayerPose,
    pub eye_height: f32,
    pub walk_bob: (f32, f32),
    pub on_ground: bool,
    pub submerged: bool,
    /// Ticks this call advanced the 20 Hz clock. `0` means the frame stepped
    /// no tick — a paused level, a menu-only frame, a dead or spectator pose —
    /// which is what freezes every tick-driven camera smoother.
    pub ticks_advanced: u32,
}

#[derive(Clone, Copy, Debug, Default)]
pub(in crate::live_session) struct MiningState {
    pub(in crate::live_session) target: Option<([i32; 3], i8)>,
    pub(in crate::live_session) progress: f32,
    pub(in crate::live_session) duration: f32,
    pub(in crate::live_session) cooldown: f32,
    pub(in crate::live_session) swing_timer: f32,
    /// `STOP_DESTROY_BLOCK` has been sent; keep the same attempt alive until
    /// the authoritative block update, retarget, or explicit release.
    pub(in crate::live_session) complete: bool,
    /// Block state id the attempt started against; any authoritative mutation
    /// closes that attempt even when the coordinates stay the same.
    pub(in crate::live_session) state_id: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default)]
pub(in crate::live_session) struct ItemUseState {
    pub(in crate::live_session) active: bool,
    pub(in crate::live_session) on_block: bool,
    pub(in crate::live_session) elapsed: f32,
    pub(in crate::live_session) place_timer: f32,
    pub(in crate::live_session) kind: FirstPersonUseKind,
    /// `InteractionHand` this use was started on, so `is_scoping` can read the
    /// stack the player is actually using.
    pub(in crate::live_session) hand: i32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayerPose {
    /// Feet position in Minecraft world coordinates.
    pub feet: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
}

impl PlayerPose {
    pub fn from_teleport(teleport: &TeleportSync, current: Option<Self>) -> Self {
        let previous = current.unwrap_or(Self {
            feet: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
        });
        let mut feet = [teleport.x, teleport.y, teleport.z];
        for (index, component) in feet.iter_mut().enumerate() {
            if teleport.flags & (1 << index) != 0 {
                *component += previous.feet[index];
            }
        }
        Self {
            feet,
            yaw: teleport.yaw
                + if teleport.flags & 8 != 0 {
                    previous.yaw
                } else {
                    0.0
                },
            pitch: teleport.pitch
                + if teleport.flags & 16 != 0 {
                    previous.pitch
                } else {
                    0.0
                },
        }
    }
}

/// The one eye/look pose a rendered frame draws and picks with: the
/// interpolated feet position, the interpolated pose eye height, and the
/// frame's look basis. The window computes it once after this frame's
/// physics/look update and installs it through
/// [`LiveSession::set_render_pose`], so the camera, both crosshair raycasts,
/// the mining target, and the block outline can never disagree about where
/// the eye is or what it is looking at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderFramePose {
    /// Interpolated feet position (vanilla `Entity.getPosition(partialTick)`).
    pub feet: [f64; 3],
    /// Interpolated pose eye height: `1.62` standing, `1.27` sneaking,
    /// `0.4` swimming/elytra (`Player.getEyeHeight(Pose)`).
    pub eye_height: f32,
    /// Eye origin `feet + eye_height` — the camera and raycast origin.
    pub eye: [f64; 3],
    /// Vanilla body yaw in degrees (`0` south, `90` west).
    pub yaw: f32,
    /// Vanilla pitch in degrees (`-90` straight up).
    pub pitch: f32,
    /// Unit look vector derived from `yaw`/`pitch`.
    pub look: [f64; 3],
}

impl RenderFramePose {
    /// Build one frame pose, deriving the eye origin and look vector so
    /// every consumer reads the same numbers.
    pub fn new(feet: [f64; 3], eye_height: f32, yaw: f32, pitch: f32) -> Self {
        Self {
            feet,
            eye_height,
            eye: [feet[0], feet[1] + f64::from(eye_height), feet[2]],
            yaw,
            pitch,
            look: Self::look_vector(yaw, pitch),
        }
    }

    /// Vanilla `Entity.getViewVector(1.0)`: yaw `0` faces `+Z`, `90` west
    /// (`-X`), and positive pitch looks down.
    pub fn look_vector(yaw: f32, pitch: f32) -> [f64; 3] {
        let (sin_yaw, cos_yaw) = f64::from(yaw).to_radians().sin_cos();
        let (sin_pitch, cos_pitch) = f64::from(pitch).to_radians().sin_cos();
        [-sin_yaw * cos_pitch, -sin_pitch, cos_yaw * cos_pitch]
    }
}

#[derive(Clone, Copy, Debug)]
pub struct PlayerMovement {
    pub pose: PlayerPose,
    /// Window lateral input, positive to the right.
    pub strafe: f32,
    pub forward: f32,
    pub jump: bool,
    /// Sneak key state — rides `player_input`'s shift bit (which doubles
    /// as the dismount flag while riding) and `interact`'s
    /// secondary-action flag.
    pub sneak: bool,
}

/// One frame of local survival locomotion input for
/// [`LiveSession::step_live_survival_movement`]. `forward`/`strafe` use the
/// vanilla sign convention (positive forward and positive left).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SurvivalMovementInput {
    pub forward: f32,
    pub strafe: f32,
    pub jump: bool,
    pub sneak: bool,
    pub sprint: bool,
    pub yaw: f32,
    pub pitch: f32,
}

/// Vanilla `GameRenderer.bobView` camera-space offsets for one frame.
///
/// The vanilla formula is a pure function of the interpolated walk distance
/// (`Entity.walkDist`, `+0.6 × horizontal distance` per tick) and the smoothed
/// stride distance (`LivingEntity.strideDistance`, `min(0.1, speed)` chased at
/// `0.4` per tick); both axes of the camera bob and the hand bob read it, so
/// the arithmetic lives in one place instead of being re-derived per consumer.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewBobOffsets {
    /// Camera-space horizontal sway (blocks) — vanilla's pose translate X.
    pub sway_x: f32,
    /// Camera-space vertical bounce (blocks) — vanilla's pose translate Y
    /// (`-|cos|`, so the camera dips below the eye on every stride).
    pub bounce_y: f32,
    /// View-axis roll (degrees) — vanilla's `ZP` rotation.
    pub roll_deg: f32,
    /// Pitch tilt (degrees) — vanilla's `XP` rotation.
    pub pitch_deg: f32,
}

impl ViewBobOffsets {
    /// Whether the frame's bob is identically zero (still or airborne).
    pub fn is_rest(&self) -> bool {
        *self == Self::default()
    }
}

/// `GameRenderer.bobView`: the offsets `(walk_distance, stride_distance)` map
/// to.
pub fn bob_view_offsets(walk_distance: f32, stride_distance: f32) -> ViewBobOffsets {
    let stride = if stride_distance.is_finite() {
        stride_distance.clamp(0.0, 0.1)
    } else {
        0.0
    };
    let phase = if walk_distance.is_finite() {
        -walk_distance
    } else {
        0.0
    };
    let (sin, cos) = (phase * std::f32::consts::PI).sin_cos();
    ViewBobOffsets {
        sway_x: sin * stride * 0.5,
        bounce_y: -(cos * stride).abs(),
        roll_deg: sin * stride * 3.0,
        pitch_deg: ((phase * std::f32::consts::PI - 0.2).cos() * stride).abs() * 5.0,
    }
}

/// This frame's walk-bob facts: the pair the first-person hand inherits from
/// `GameRenderer.bobView` and the camera offsets that pose stack carries.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewBob {
    /// `GameRenderer.bobView`'s pose-stack *translate* — `(sway_x,
    /// bounce_y)` in blocks of view space. Vanilla draws the hand inside that
    /// translated pose stack, so this is the hand's own bob pair; the first
    /// person pass applies it in viewmodel space (the roll and pitch of the
    /// same stack belong to the camera, which applies all four).
    pub hand: (f32, f32),
    /// `GameRenderer.bobView`'s camera offsets.
    pub camera: ViewBobOffsets,
}

/// Local player's live `hurt_animation` pose: vanilla
/// `LivingEntity.animateHurt` sets `hurtTime = hurtDuration = 10` ticks and
/// stores the attack direction, which the window's `GameRenderer.bobHurt`
/// camera tilt consumes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocalHurtAnimation {
    /// Attack direction, the play event's vanilla (server) yaw in degrees.
    pub yaw_deg: f32,
    /// Seconds since the hit landed.
    pub elapsed_secs: f32,
}

impl LocalHurtAnimation {
    /// Vanilla `hurtDuration` — 10 ticks at 20 Hz.
    pub const DURATION_SECS: f32 = 0.5;

    /// Vanilla `hurtTime / hurtDuration`, clamped to `0..=1` where `1.0` is
    /// the instant of the hit.
    pub fn progress(&self) -> f32 {
        if !self.elapsed_secs.is_finite() {
            return 0.0;
        }
        (1.0 - self.elapsed_secs / Self::DURATION_SECS).clamp(0.0, 1.0)
    }
}

/// `GameType.SPECTATOR`'s wire id — the value `change_game_mode` and the login
/// packet carry, and the one [`LiveSession::game_mode`] stores.
pub const GAME_MODE_SPECTATOR: i32 = 3;

/// `GameType.CREATIVE`'s wire id — the mode whose pick block creates stacks and
/// whose `hasInfiniteMaterials` unlocks the creative container paths.
pub const GAME_MODE_CREATIVE: i32 = 1;

/// `GameType.ADVENTURE`'s wire id. Adventure may attack entities and may start
/// breaking a block; the server owns `Player.blockActionRestricted`, so the
/// client only has to stop treating it like spectator.
pub const GAME_MODE_ADVENTURE: i32 = 2;

/// `Item.getUseAnimation` → the first-person pose it drives. `SPYGLASS`,
/// `TOOT_HORN` and `BRUSH` have no hand pose in this client yet, so the scoping
/// early return (not this kind) is what hides the hand for a spyglass.
pub(in crate::live_session) fn use_kind_from_anim(
    anim: visual_facts::UseAnim,
) -> FirstPersonUseKind {
    use visual_facts::UseAnim;
    match anim {
        UseAnim::Eat => FirstPersonUseKind::Eat,
        UseAnim::Drink => FirstPersonUseKind::Drink,
        UseAnim::Bow => FirstPersonUseKind::BowDraw,
        UseAnim::Crossbow => FirstPersonUseKind::CrossbowCharge,
        UseAnim::Block => FirstPersonUseKind::ShieldBlock,
        UseAnim::Spear => FirstPersonUseKind::TridentThrow,
        UseAnim::None | UseAnim::Spyglass | UseAnim::TootHorn | UseAnim::Brush => {
            FirstPersonUseKind::None
        }
    }
}

/// The item class a *name* can still name, for a stack neither the `item_use`
/// artifact nor its own component patch describes.
///
/// The pose itself is data: `item_use.entries[*].use_anim` carries every shipped
/// item class, and `Item.getUseAnimation`'s `EAT` branch is the stack's
/// `minecraft:food` component (see [`item_stack_food_component`]), so this list
/// deliberately answers neither. What is left is the class-family suffix an
/// artifact-less session has no other source for: a bow, crossbow, shield or
/// trident is its exact id here, exactly as the vanilla classes that override
/// `getUseAnimation` are, and the drink ids are the subclasses that do the same.
///
/// The hand-written vanilla food list this used to carry was the last
/// `vanilla_registry_tables` entry in the crate; the component replaced it.
pub(in crate::live_session) fn use_kind_from_name(name: &str) -> FirstPersonUseKind {
    if name.contains("potion")
        || name.contains("milk")
        || name.contains("honey_bottle")
        || name.contains("ominous_bottle")
    {
        FirstPersonUseKind::Drink
    } else if name.ends_with(":bow") {
        FirstPersonUseKind::BowDraw
    } else if name.ends_with(":crossbow") {
        FirstPersonUseKind::CrossbowCharge
    } else if name.ends_with(":shield") {
        FirstPersonUseKind::ShieldBlock
    } else if name.ends_with(":trident") {
        FirstPersonUseKind::TridentThrow
    } else {
        FirstPersonUseKind::None
    }
}

/// `ItemStack.has(DataComponents.FOOD)` from a decoded 767 component patch, or
/// `None` when the patch says nothing and the item prototype decides.
///
/// Vanilla's predicate is `patch adds it || prototype has it`, vetoed by a
/// removal in the patch. The prototype half belongs to the item, so it is the
/// `item_use` artifact's `EAT` row for a vanilla item and a mod's own component
/// defaults for anything else; only the patch half is a per-stack wire fact.
///
/// This is the structural route vanilla uses in `Item.getUseAnimation`'s base
/// implementation (`has(FOOD) ? EAT : NONE`), so it answers for a modded food
/// item and for `/give minecraft:stick[minecraft:food={…}]` without naming
/// either — no item names, no food list.
pub(in crate::live_session) fn item_stack_food_component(
    stack: &ItemStackComponents,
) -> Option<bool> {
    if stack.removed.contains(&COMP_FOOD) {
        return Some(false);
    }
    stack
        .added
        .iter()
        .any(|patch| patch.type_id == COMP_FOOD)
        .then_some(true)
}

impl LiveSession {
    pub fn send_movement(&mut self, movement: PlayerMovement) {
        if !matches!(self.status, SessionStatus::Playing)
            || self.pose.is_none()
            || self.death.is_dead()
            // `LocalPlayer.tick` sends a position packet only in the `else` of
            // `isPassenger()`: a seated player's position belongs to the mount
            // (`Entity.positionRider`), so the client must never claim one.
            || self.riding_vehicle.is_some()
        {
            return;
        }
        self.apply_local_movement(movement);
        self.prev_pose = self.pose;
        self.queue_movement(movement);
    }

    pub(in crate::live_session) fn apply_local_movement(&mut self, movement: PlayerMovement) {
        if let Some(previous) = self.pose {
            self.last_motion_delta = [
                movement.pose.feet[0] - previous.feet[0],
                movement.pose.feet[2] - previous.feet[2],
            ];
        }
        self.sneaking = movement.sneak;
        self.pose = Some(movement.pose);
        self.update_audio_listener();
        self.refresh_prefetcher();
    }

    pub(in crate::live_session) fn queue_movement(&mut self, movement: PlayerMovement) {
        self.drain_offline_commands();
        let on_ground = self.physics_state.on_ground;
        if self.send_lossy(WorkerCommand::Movement {
            movement,
            on_ground,
        }) {
            self.last_movement_on_ground = Some(on_ground);
        }
    }

    /// Advance one frame of server-authoritative survival movement with the
    /// canonical 20 Hz physics step. This is the stable API the window/input
    /// lane drives; creative flight rides the same step through
    /// [`Self::player_abilities`], and offline camera motion stays available
    /// through [`Self::send_movement`].
    pub fn step_live_survival_movement(
        &mut self,
        dt_secs: f32,
        input: SurvivalMovementInput,
    ) -> Option<LocalPhysicsOutput> {
        self.step_local_player_physics(
            dt_secs,
            input.forward,
            -input.strafe,
            input.jump,
            input.sneak,
            input.sprint,
            input.yaw,
            input.pitch,
        )
    }

    /// Advance local walking or creative flight at a capped 20 Hz simulation rate.
    /// The window's lateral input is positive to the right.
    #[allow(clippy::too_many_arguments)]
    pub fn step_local_player_physics(
        &mut self,
        dt_secs: f32,
        forward: f32,
        strafe: f32,
        jump: bool,
        sneak: bool,
        sprint: bool,
        yaw: f32,
        pitch: f32,
    ) -> Option<LocalPhysicsOutput> {
        if !dt_secs.is_finite()
            || dt_secs <= 0.0
            || !matches!(self.status, SessionStatus::Playing)
            || self.death.is_dead()
        {
            return None;
        }
        // Minecraft physics uses positive values for left.
        let minecraft_strafe = -strafe;
        const STEP: f32 = PHYSICS_TICK_SECS;
        // `Player.getFlyingSpeed()` is `Abilities.getFlyingSpeed` (0.05,
        // doubled while sprinting), and the kernel's creative-fly branch adds
        // exactly that as the horizontal acceleration while dragging by 0.91; it
        // also owns the vertical `flyingSpeed * 3.0` impulse (`LocalPlayer.aiStep`
        // adds it before travel) and the 0.6 pre-tick retention, so a held jump
        // climbs 0.15, 0.24, ... and settles at 0.375 blocks/tick (0.225 carried).
        // The input therefore crosses unchanged and the ability speed is the one
        // thing this lane has to hand the kernel.
        let dt = dt_secs.min(4.0 * STEP);
        let base = self.pose?;
        self.physics_accumulator = (self.physics_accumulator + dt).min(4.0 * STEP);
        // One 20 Hz clock: the entity-motion accumulator is this same value, so
        // `tick_partial()` (entities, the beacon beam, the walk animation) and
        // `tick_phase()` (the pose, the camera, the FOV) can never be sampled
        // from two accumulators that disagree by a tick.
        self.entity_motion_accumulator = self.physics_accumulator;
        // `Player.travel` runs its flying branch on `abilities.flying` while
        // `!this.isPassenger()`: a ridden player is moved by the vehicle, so
        // riding never turns the local player into a flyer.
        let creative_flying = self.player_abilities.flying() && self.riding_vehicle.is_none();
        self.physics_state.is_creative_flying = creative_flying;
        self.physics_state.flying_speed = self.player_abilities.flying_speed;
        self.sneaking = sneak;
        // `Player.tick` branches on `isPassenger`: a seated player's input
        // steers the vehicle and `Entity.rideTick`/`Entity.positionRider` move
        // the passenger, so the walk kernel never runs for it. The seat below
        // is then the tick's only pose writer.
        if self.riding_vehicle.is_some() {
            let ticks = self.step_ridden_passenger(yaw, pitch, sneak);
            return self.interpolated_physics_output(yaw, pitch, ticks);
        }
        let mut ticks_advanced = 0u32;
        while self.physics_accumulator >= STEP {
            self.physics_accumulator -= STEP;
            ticks_advanced += 1;
            self.advance_attack_strength(1);
            self.snapshot_physics_pose();
            let was_ground = self.was_on_ground;
            let was_wet = self.was_submerged;
            let previous_fall_velocity_y = self.physics_state.vel[1] as f32;
            let old = self.pose.unwrap_or(base);
            if let Some(pose) =
                self.predict_movement(minecraft_strafe, forward, jump, sneak, sprint, yaw, pitch)
            {
                let dx = pose.feet[0] - old.feet[0];
                let dz = pose.feet[2] - old.feet[2];
                let distance = (dx * dx + dz * dz).sqrt() as f32;
                self.advance_walk_bob_facts(distance);
                self.fall_velocity_y = previous_fall_velocity_y;
                let wet = self.physics_state.in_water || self.physics_state.in_lava;
                if !was_wet && wet {
                    let seed_tick = self.next_tactile_event_tick();
                    self.on_fluid_entry(FluidEntryEvent {
                        pos: pose.feet.map(|v| v as f32),
                        impact_speed: (-self.physics_state.vel[1] as f32).max(0.0),
                        body: megu_client_mesh::tactile_effects::FluidEntryBody::PlayerOrMediumMob,
                        is_lava: self.physics_state.in_lava,
                        seed_tick,
                    });
                }
                self.was_submerged = wet;
                // `Player.travel` calls `resetFallDistance()` on every flying
                // tick, so touching down mid-flight is not a landing: vanilla
                // never reaches `checkFallDamage` with a non-zero distance
                // there, and the footing/landing effects stay silent.
                if !was_ground && self.physics_state.on_ground && !creative_flying {
                    let speed = (-self.fall_velocity_y).max(0.0);
                    let under = [
                        pose.feet[0].floor() as i32,
                        (pose.feet[1] - 0.05).floor() as i32,
                        pose.feet[2].floor() as i32,
                    ];
                    let kind = ground_surface_for_name(&self.block_name_at(under));
                    self.on_footstep_or_landing(pose.feet.map(|v| v as f32), kind, speed);
                } else if distance > 0.0 && self.physics_state.on_ground {
                    self.next_step_dist += distance;
                    if self.next_step_dist >= 0.7 {
                        self.next_step_dist = 0.0;
                        let under = [
                            pose.feet[0].floor() as i32,
                            (pose.feet[1] - 0.05).floor() as i32,
                            pose.feet[2].floor() as i32,
                        ];
                        self.on_footstep_or_landing(
                            pose.feet.map(|v| v as f32),
                            ground_surface_for_name(&self.block_name_at(under)),
                            0.0,
                        );
                    }
                }
                self.was_on_ground = self.physics_state.on_ground;
                let target_eye_height = if creative_flying {
                    // `Player.updatePlayerPose` skips CROUCHING while
                    // `abilities.flying`, so shift is a pure descent input and
                    // the eye keeps the standing height.
                    1.62
                } else if self.physics_state.swimming || self.physics_state.elytra_flying {
                    0.4
                } else if sneak {
                    1.27
                } else {
                    1.62
                };
                // Vanilla `Camera.tick()`: `eyeHeight += (target - eyeHeight) * 0.5F`.
                self.eye_height += (target_eye_height - self.eye_height) * 0.5;
                let movement = PlayerMovement {
                    pose,
                    strafe,
                    forward,
                    jump,
                    sneak,
                };
                self.apply_local_movement(movement);
                self.queue_movement(movement);
                // `LivingEntity.aiStep` owns both of these on the 20 Hz game
                // tick, never on the frame clock: the torso chase, its
                // `yBodyRotO` snapshot, and `Player.moveCloak`'s spring. A
                // per-frame caller would make them frame-rate dependent and
                // resample them at the frame's partial tick.
                self.tick_local_body_rotation(pose.yaw, dx, dz);
                self.tick_local_move_cloak(pose.feet);
            }
        }
        self.interpolated_physics_output(yaw, pitch, ticks_advanced)
    }

    /// The frame's interpolated pose — vanilla's partial tick between the
    /// previous 20 Hz tick and this one (alpha from the physics accumulator).
    /// Every pose owner ends here, so whichever writer owned the tick is
    /// interpolated exactly once; nothing else may re-interpolate its result.
    pub(in crate::live_session) fn interpolated_physics_output(
        &mut self,
        yaw: f32,
        pitch: f32,
        ticks_advanced: u32,
    ) -> Option<LocalPhysicsOutput> {
        let mut pose = self.pose?;
        pose.yaw = yaw;
        pose.pitch = pitch;
        // The authoritative pose keeps this frame's look; only the returned
        // copy is interpolated, so the next tick snapshots the real position.
        self.pose = Some(pose);
        let alpha = self.tick_phase();
        let previous = self.prev_pose.unwrap_or(pose);
        for (feet, before) in pose.feet.iter_mut().zip(previous.feet) {
            *feet = before + (*feet - before) * f64::from(alpha);
        }
        let eye_height = self.prev_eye_height + (self.eye_height - self.prev_eye_height) * alpha;
        let bob = self.view_bob_at(alpha);
        Some(LocalPhysicsOutput {
            pose,
            eye_height,
            walk_bob: bob.hand,
            on_ground: self.physics_state.on_ground,
            submerged: self.physics_state.in_water || self.physics_state.in_lava,
            ticks_advanced,
        })
    }

    /// Fraction of the current 20 Hz tick already simulated — vanilla's
    /// `partialTick`, read from the one accumulator that owns the clock
    /// ([`Self::physics_accumulator`]).
    ///
    /// Every interpolated fact the window derives — the pose, the pose eye
    /// height, the walk-bob phase, the camera's FOV lerp — evaluates at this
    /// value, so no consumer can invent a clock of its own and drift from the
    /// simulation.
    pub fn tick_phase(&self) -> f32 {
        (self.physics_accumulator / PHYSICS_TICK_SECS).clamp(0.0, 1.0)
    }

    /// `ItemInHandRenderer`'s walk-bob pair, in blocks of view space.
    ///
    /// Vanilla applies `GameRenderer.bobView`'s `translate(sway, bounce)` to
    /// the pose stack `renderHandsWithItems` inherits, so the hand's pair *is*
    /// that translate — the same phase and the same `strideDistance`
    /// amplitude the camera reads. The retired pair was a private
    /// second-order sine (`sin(phase · 7) · 0.035, cos(phase · 14) · 0.025`)
    /// running at 3.7× the walk frequency with amplitudes that ignored the
    /// stride, which is why the held item swung while the camera barely moved.
    fn hand_bob_at(&self, bob_phase: f32, stride_distance: f32) -> (f32, f32) {
        let offsets = bob_view_offsets(bob_phase, stride_distance);
        (offsets.sway_x, offsets.bounce_y)
    }

    /// This frame's walk-bob facts at one partial tick.
    ///
    /// `GameRenderer.bobView` reads `Entity.walkDist` as a *forward
    /// extrapolation* off the current tick
    /// (`walkDist + (walkDist - walkDistO) · partial`) while
    /// `LivingEntity.bob` — the `strideDistance` amplitude — is the plain lerp
    /// vanilla's `LivingEntity.aiStep` interpolates. The hand lane keeps its
    /// own latch of that same phase (`walk_bob_phase`, written beside
    /// `walk_distance` every tick), so the two consumers cannot end up a tick
    /// apart.
    fn view_bob_at(&self, alpha: f32) -> ViewBob {
        let alpha = if alpha.is_finite() {
            alpha.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let stride =
            self.prev_stride_distance + (self.stride_distance - self.prev_stride_distance) * alpha;
        let phase = self.walk_distance + (self.walk_distance - self.prev_walk_distance) * alpha;
        let hand_phase =
            self.walk_bob_phase + (self.walk_bob_phase - self.prev_walk_bob_phase) * alpha;
        ViewBob {
            hand: self.hand_bob_at(hand_phase, stride),
            camera: bob_view_offsets(phase, stride),
        }
    }

    /// This frame's walk-bob facts — the hand pair `ItemInHandRenderer`
    /// inherits and the `GameRenderer.bobView` camera offsets — interpolated
    /// across the 20 Hz tick exactly once, from the same partial tick
    /// [`Self::interpolated_physics_output`] uses.
    ///
    /// The window gates both consumers on `Options.bobView`
    /// (`settings.vanilla.view_bobbing`); this accessor never applies the
    /// option itself, so the camera and the hand cannot disagree about it.
    pub fn view_bob(&self) -> ViewBob {
        self.view_bob_at(self.tick_phase())
    }

    /// `Entity.rideTick` + `Entity.positionRider` for the local player: the
    /// mount is the only writer of a passenger's absolute position, so this is
    /// the whole per-tick movement a seated player gets.
    ///
    /// `rideTick` zeroes the passenger's delta movement before the tick, which
    /// is why a carried player accumulates neither velocity nor fall distance
    /// no matter how long the mount falls; `positionRider` then places the
    /// passenger at the mount's own riding position minus the passenger's
    /// vehicle attachment point. The attachment offset is the server's
    /// (`VehicleKind::seat_offset`); the client only holds one when a
    /// player-position packet named it, and otherwise anchors on the mount's
    /// own transform rather than inventing a table.
    pub(in crate::live_session) fn step_ridden_passenger(
        &mut self,
        yaw: f32,
        pitch: f32,
        sneak: bool,
    ) -> u32 {
        const STEP: f32 = PHYSICS_TICK_SECS;
        self.physics_state.vel = [0.0; 3];
        self.physics_state.fall_distance = 0.0;
        self.fall_velocity_y = 0.0;
        let mut stepped = false;
        let mut ticks_advanced = 0u32;
        while self.physics_accumulator >= STEP {
            self.physics_accumulator -= STEP;
            ticks_advanced += 1;
            self.advance_attack_strength(1);
            let Some(mount) = self.riding_vehicle_position() else {
                // Untracked mount: no seat fact to write this tick. The pose
                // keeps its last value instead of falling back to a walk.
                continue;
            };
            let previous = self.pose;
            self.snapshot_physics_pose();
            let seat = [
                mount[0] + self.ride_seat_offset[0],
                mount[1] + self.ride_seat_offset[1],
                mount[2] + self.ride_seat_offset[2],
            ];
            // `Entity.calculateEntityAnimation` advances the carried player's
            // walk animation from its own position delta, which a passenger's
            // delta is — the mount's.
            if let Some(previous) = previous {
                let dx = seat[0] - previous.feet[0];
                let dz = seat[2] - previous.feet[2];
                self.last_motion_delta = [dx, dz];
                let distance = (dx * dx + dz * dz).sqrt() as f32;
                self.advance_walk_bob_facts(distance);
            }
            self.pose = Some(PlayerPose {
                feet: seat,
                yaw,
                pitch,
            });
            self.physics_state.pos = seat;
            // `Player.getDesiredPose`: riding never changes the player's own
            // pose, so the eye stays standing height unless shift is held.
            self.eye_height = if sneak { 1.27 } else { 1.62 };
            stepped = true;
        }
        if stepped {
            // The seat is a pose write like any other: the audio listener and
            // the speculative prefetcher follow the camera, not the walk.
            self.update_audio_listener();
            self.refresh_prefetcher();
        }
        ticks_advanced
    }

    pub(in crate::live_session) fn snapshot_physics_pose(&mut self) {
        self.prev_pose = self.pose;
        self.prev_eye_height = self.eye_height;
        self.prev_walk_bob_phase = self.walk_bob_phase;
        self.prev_walk_distance = self.walk_distance;
        self.prev_stride_distance = self.stride_distance;
    }

    /// One tick of the two facts `GameRenderer.bobView` interpolates:
    /// `Entity.walkDist` (`+= 0.6 × horizontal distance`) and
    /// `LivingEntity.bob` (`+= (min(0.1, speed) - bob) × 0.4`).
    ///
    /// `LivingEntity.aiStep` gates the bob's target speed:
    /// `f = (onGround && !isDeadOrDying && !isSwimming) ? min(0.1, speed) : 0`,
    /// so a jumping, swimming or creative-flying tick chases `0` and the
    /// camera bob decays out smoothly instead of swinging through the arc.
    /// The two flying states are listed explicitly because a flyer hugging the
    /// ground still reads `onGround` — the pose, not the contact, is what
    /// vanilla un-bobs. `walkDist` itself is the entity's distance
    /// accumulator: it feeds the limb swing, keeps advancing whatever the
    /// state, and therefore stays ungated.
    ///
    /// `speed` is `Entity.getDeltaMovement().horizontalDistance()` — the tick's
    /// resolved velocity, which is what `aiStep` hands the chase — not the
    /// displacement this tick happened to cover. Vanilla's `Entity.move`
    /// collapses the delta onto the collision result, so the two agree on the
    /// normal walking path; a kernel that reports no horizontal delta for a
    /// tick whose distance still advanced (a fixture driving the accumulators
    /// directly, or a passenger whose own delta `Entity.rideTick` zeroed) has
    /// the travelled distance stand in rather than banking a phantom
    /// slow-down.
    pub(in crate::live_session) fn advance_walk_bob_facts(&mut self, horizontal_distance: f32) {
        if !horizontal_distance.is_finite() || horizontal_distance < 0.0 {
            return;
        }
        // `LivingEntity.calculateEntityAnimation` -> `updateWalkAnimation`:
        // `walkAnimation.update(min(distance * 4, 1), 0.4)`, once per 20 Hz
        // tick. This is the local player's whole `limbSwing`/`limbSwingAmount`
        // source; the render reads it through `position_at`/`speed_at`.
        if let Some(walk) = self.local_walk_animation_mut() {
            walk.update((horizontal_distance * 4.0).min(1.0), STRIDE_CHASE_RATE);
        }
        self.walk_dist += horizontal_distance;
        // `walkDist` is one accumulator and the phase is derived from it, so
        // the camera's copy and the hand lane's latch (`walk_bob_phase`)
        // cannot drift apart between ticks.
        self.walk_distance = self.walk_dist * WALK_DIST_SCALE;
        self.walk_bob_phase = self.walk_distance;
        let striding = self.physics_state.on_ground
            && !self.physics_state.swimming
            && !self.physics_state.is_creative_flying
            && !self.physics_state.elytra_flying;
        let velocity = {
            let vel = self.physics_state.vel;
            (vel[0] * vel[0] + vel[2] * vel[2]).sqrt() as f32
        };
        let speed = if velocity > 0.0 {
            velocity
        } else {
            horizontal_distance
        };
        let target = if striding {
            speed.min(STRIDE_TARGET_MAX)
        } else {
            0.0
        };
        self.stride_distance += (target - self.stride_distance) * STRIDE_CHASE_RATE;
        if self.stride_distance.abs() < BOB_REST_EPSILON {
            // A whole-tick rest is bit-exact: the chase's `f32` tail would
            // otherwise keep `bob_view_offsets` a hair off zero and let the
            // partial tick alternate the rendered sway and roll.
            self.stride_distance = 0.0;
            if self.prev_stride_distance.abs() < BOB_REST_EPSILON {
                self.prev_stride_distance = 0.0;
            }
        }
    }

    /// The local player's `WalkAnimationState` (`bup`), stored on the session's
    /// per-entity motion facts so a dimension change or a respawn reuses the
    /// same retention rule as `fallFlyTicks`/`swimAmount`.
    fn local_walk_animation_mut(&mut self) -> Option<&mut WalkAnimationState> {
        let eid = self.player_entity_id?;
        Some(&mut self.entity_motion.entry(eid).or_default().walk)
    }

    /// One 20 Hz `LivingEntity.aiStep` head-turn step for the local player.
    ///
    /// Vanilla derives the body-rotation target from the tick's *position*
    /// delta (`d0 = getX() - xo`, `d1 = getZ() - zo`) and flips it by 180° when
    /// the heading sits in the `95..265` degree dead zone behind the head, so
    /// `dx`/`dz` are `pose.feet - previous.feet` and not the velocity.
    /// `yBodyRotO` is snapshotted here, once per tick, which is what the cape
    /// and the third-person body interpolate across.
    pub(in crate::live_session) fn tick_local_body_rotation(
        &mut self,
        head_yaw: f32,
        dx: f64,
        dz: f64,
    ) {
        let Some(eid) = self.player_entity_id else {
            self.local_body_yaw_deg = None;
            return;
        };
        let previous = self.local_body_yaw_deg;
        let body_yaw = Self::tick_local_body_yaw(previous, head_yaw, dx, dz);
        let facts = self.entity_motion.entry(eid).or_default();
        facts.body_yaw_old = Some(previous.unwrap_or(body_yaw));
        self.local_body_yaw_deg = Some(body_yaw);
    }

    /// One 20 Hz `Player.moveCloak` (`cmx.x`) step: the render-only cloak
    /// anchor chases the body by a quarter of the gap, and a gap wider than ten
    /// blocks is a teleport — both copies snap so the cape never smears across
    /// the world. The first tick (or the tick after a `snap_pose_interpolation`)
    /// seeds the anchor on the pose, which is what "initialized on spawn and
    /// teleport" means for a purely client-side render fact.
    pub(in crate::live_session) fn tick_local_move_cloak(&mut self, feet: [f64; 3]) {
        let Some(eid) = self.player_entity_id else {
            return;
        };
        let facts = self.entity_motion.entry(eid).or_default();
        if !facts.cloak_seeded {
            facts.cloak_pos = feet;
            facts.prev_cloak_pos = feet;
            facts.cloak_seeded = true;
            return;
        }
        for axis in 0..3 {
            let delta = feet[axis] - facts.cloak_pos[axis];
            if delta.abs() > 10.0 {
                facts.cloak_pos[axis] = feet[axis];
                facts.prev_cloak_pos[axis] = feet[axis];
            } else {
                facts.prev_cloak_pos[axis] = facts.cloak_pos[axis];
                facts.cloak_pos[axis] += delta * 0.25;
            }
        }
    }

    /// This frame's eye height: the pose value [`Self::local_eye_height`]
    /// interpolated across the 20 Hz tick with the physics accumulator, so a
    /// sneak/swim/crawl transition moves the eye at the rate the pose does and
    /// a mid-tick frame never reads a stale tick boundary.
    pub fn eye_height(&self) -> f32 {
        if self.is_sleeping() {
            return PlayerPoseKind::Sleeping.dimensions().eye_height;
        }
        let alpha = self.tick_phase();
        self.prev_eye_height + (self.eye_height - self.prev_eye_height) * alpha
    }

    /// Snap the frame interpolation onto `pose` — the `0x40` player-position
    /// sync (`ClientPacketListener.handleMovePlayer` → `Entity.absMoveTo`),
    /// which rewrites the previous tick's position and rotation so the next
    /// frame draws the authoritative pose exactly instead of sweeping toward
    /// it from where the server last saw the player.
    ///
    /// Only the pose pair moves, plus the render-only cloak anchor. Vanilla
    /// leaves `walkDist`, `strideDistance` and the pose eye height untouched on
    /// a position packet, so a server correction must not wipe the walk-bob
    /// facts the way [`Self::reset_physics_interpolation`] does for a fresh
    /// `LocalPlayer` or a dimension change.
    pub(in crate::live_session) fn snap_pose_interpolation(
        &mut self,
        feet: [f64; 3],
        yaw: f32,
        pitch: f32,
    ) {
        let pose = PlayerPose { feet, yaw, pitch };
        self.pose = Some(pose);
        self.prev_pose = Some(pose);
        // `Entity.absMoveTo` moved the body: `moveCloak`'s anchor has to land
        // on it rather than drag the cape across the correction.
        if let Some(eid) = self.player_entity_id {
            if let Some(facts) = self.entity_motion.get_mut(&eid) {
                facts.cloak_seeded = false;
            }
        }
    }

    pub(in crate::live_session) fn reset_physics_interpolation(&mut self) {
        self.physics_accumulator = 0.0;
        self.eye_height = 1.62;
        self.walk_bob_phase = 0.0;
        self.walk_dist = 0.0;
        self.walk_distance = 0.0;
        self.prev_walk_distance = 0.0;
        self.stride_distance = 0.0;
        self.prev_stride_distance = 0.0;
        self.next_step_dist = 0.0;
        self.reset_local_render_clocks();
        self.snapshot_physics_pose();
    }

    /// Re-seed the local player's 20 Hz render clocks: the `moveCloak` anchor
    /// snaps back onto the pose (vanilla seeds `xCloak` at spawn, and a
    /// dimension change or respawn is a new `LocalPlayer`), and the torso
    /// chase restarts from the head so no stale `yBodyRotO` survives.
    pub(in crate::live_session) fn reset_local_render_clocks(&mut self) {
        let Some(eid) = self.player_entity_id else {
            return;
        };
        let Some(facts) = self.entity_motion.get_mut(&eid) else {
            return;
        };
        facts.cloak_seeded = false;
        facts.body_yaw_old = None;
        facts.walk = WalkAnimationState::default();
    }

    /// Vanilla `InteractionHand` ordinals, as they ride the wire.
    pub const MAIN_HAND: i32 = 0;

    pub const OFF_HAND: i32 = 1;

    /// The hand walk order vanilla `Minecraft.startUseItem` uses: the main
    /// hand first, then the off hand.
    pub const INTERACTION_HANDS: [i32; 2] = [Self::MAIN_HAND, Self::OFF_HAND];

    /// The stack carried in `hand`, or `None` for an empty slot (vanilla
    /// `LocalPlayer.getItemInHand(hand).isEmpty()`).
    pub(in crate::live_session) fn item_in_hand(&self, hand: i32) -> Option<&str> {
        let name = if hand == Self::OFF_HAND {
            self.hud.offhand.as_deref()
        } else {
            self.hud
                .hotbar
                .get(self.hud.selected_slot)
                .and_then(|slot| slot.as_deref())
        }?;
        (!name.is_empty()).then_some(name)
    }

    /// Vanilla `LocalPlayer.isHandsEmpty()`.
    pub fn hands_empty(&self) -> bool {
        Self::INTERACTION_HANDS
            .iter()
            .all(|hand| self.item_in_hand(*hand).is_none())
    }

    /// `MultiPlayerGameMode.performUseItemOn`'s `skip_block_use`:
    /// `player.isSecondaryUseActive() && !player.isHandsEmpty()`. Sneaking
    /// with a stack in either hand keeps the block's own
    /// `useItemOn`/`useWithoutItem` from running, so the click is the held
    /// item's `useOn` (sneak-place instead of chest/door use). Spectator's
    /// container peek is decided before this rule, in
    /// [`Self::block_use_suppressed`].
    pub fn skips_block_use(&self) -> bool {
        self.sneaking && !self.hands_empty()
    }

    /// The hand `startUseItem` resolves for this click: the `[0, 1]`
    /// fallback — the main hand, or the off hand when only the off hand
    /// carries a stack (vanilla picks the off hand for an empty main hand).
    pub fn use_hand(&self) -> i32 {
        let main = self.item_in_hand(Self::MAIN_HAND);
        let off = self.item_in_hand(Self::OFF_HAND);
        match (main, off) {
            (None, Some(_)) => Self::OFF_HAND,
            _ => Self::MAIN_HAND,
        }
    }

    /// `true` when the block's own interaction is suppressed for this
    /// click. Spectator container peeks happen before `skip_block_use` in
    /// `performUseItemOn`, so a spectator's right-click still reaches the
    /// server, which opens container menus for it.
    pub fn block_use_suppressed(&self) -> bool {
        self.game_mode != 3 && self.skips_block_use()
    }

    /// `use_item` — right-click in air with `hand` (0 main, 1 off), using
    /// the frame's look angles and the next interaction sequence.
    pub fn use_item(&mut self, hand: i32) {
        let Some(pose) = self.render_frame_pose() else {
            return;
        };
        self.use_item_sequence = self.use_item_sequence.wrapping_add(1);
        let _ = self.send_cmd(WorkerCommand::UseItem {
            hand,
            sequence: self.use_item_sequence,
            yaw: pose.yaw,
            pitch: pose.pitch,
        });
    }

    /// `use_item_on` — right-click on block `pos`/`face`; `cursor` is the
    /// in-block hit position (each 0..=1), `inside` the inside-block flag.
    pub fn use_item_on(
        &mut self,
        hand: i32,
        pos: [i32; 3],
        face: i32,
        cursor: [f32; 3],
        inside: bool,
    ) {
        self.use_item_sequence = self.use_item_sequence.wrapping_add(1);
        let queued = self.send_cmd(WorkerCommand::UseItemOn {
            hand,
            pos,
            face,
            cursor,
            inside,
            sequence: self.use_item_sequence,
        });
        // Vanilla `MultiPlayerGameMode.performUseItemOn` predicts the
        // clicked cell only while the block's own `useItemOn` runs; with
        // `skip_block_use` the click is the held item's `useOn`, which can
        // only change the face-adjacent cell (sneak-place). A refused
        // queue send never reaches the server, so it earns no ack slot.
        let predicted: &[[i32; 3]] = if self.block_use_suppressed() {
            &[adjacent_block_pos(pos, face)]
        } else {
            &[pos, adjacent_block_pos(pos, face)]
        };
        let sequence = self.use_item_sequence;
        if queued {
            self.track_pending_interaction(sequence, predicted);
        }
    }

    /// `player_action` drop: `Q` drops one item, `Ctrl+Q` the whole stack
    /// (vanilla statuses `drop_item` = 4 / `drop_item_stack` = 3 at
    /// `BlockPos.ZERO` facing down).
    pub fn drop_item(&mut self, entire_stack: bool) {
        self.use_item_sequence = self.use_item_sequence.wrapping_add(1);
        let _ = self.send_cmd(WorkerCommand::PlayerAction {
            status: if entire_stack { 3 } else { 4 },
            pos: [0; 3],
            face: 0,
            sequence: self.use_item_sequence,
        });
    }

    /// `player_action` swap-hands: vanilla `F` keybind (status 6).
    pub fn swap_offhand(&mut self) {
        self.use_item_sequence = self.use_item_sequence.wrapping_add(1);
        let _ = self.send_cmd(WorkerCommand::PlayerAction {
            status: 6,
            pos: [0; 3],
            face: 0,
            sequence: self.use_item_sequence,
        });
    }

    /// `swing` — arm-swing animation for `hand`.
    pub fn swing(&mut self, hand: i32) {
        let _ = self.send_cmd(WorkerCommand::Swing { hand });
    }

    /// `interact` attack — left-click hit on `entity_id` (vanilla action
    /// 1); pairs with [`Self::swing`] exactly like vanilla's
    /// `attack()` dispatch.
    pub fn attack_entity(&mut self, entity_id: i32) {
        // `MultiPlayerGameMode.attack` → `Player.attack`, whose tail is
        // `this.resetAttackStrengthTicker()`: a landed hit is the one event
        // that restarts the charge.
        self.reset_attack_strength_ticker();
        let _ = self.send_cmd(WorkerCommand::Interact {
            target: entity_id,
            action: 1,
            at: None,
            hand: 0,
            sneaking: self.sneaking,
        });
    }

    /// `interact` use — right-click on `entity_id`; `at` is the absolute
    /// crosshair hit position (vanilla `interact_at`, action 2 — falls
    /// back to plain `interact` without a hit point). `hand` is the hand
    /// `startUseItem` resolved for this click.
    pub fn interact_entity(&mut self, entity_id: i32, at: Option<[f32; 3]>, hand: i32) {
        let _ = self.send_cmd(WorkerCommand::Interact {
            target: entity_id,
            action: if at.is_some() { 2 } else { 0 },
            at,
            hand,
            sneaking: self.sneaking,
        });
    }

    /// `player_action` dig statuses at `pos`/`face` — 0 start, 1 abort,
    /// 2 finish (the `face` id is the raycast `BlockHitFace` ordinal,
    /// matching vanilla `Direction` 0..=5).
    pub(in crate::live_session) fn player_action(&mut self, status: i32, pos: [i32; 3], face: i8) {
        self.use_item_sequence = self.use_item_sequence.wrapping_add(1);
        let queued = self.send_cmd(WorkerCommand::PlayerAction {
            status,
            pos,
            face,
            sequence: self.use_item_sequence,
        });
        // Dig statuses (0 start, 1 abort, 2 finish) predict the target
        // block may change; drop/swap statuses carry `pos = [0; 3]` and
        // touch no blocks, so they stay untracked. A refused queue send
        // never reaches the server, so it earns no ack slot.
        if queued && (0..=2).contains(&status) {
            self.track_pending_interaction(self.use_item_sequence, &[pos]);
        }
    }

    /// `START_DESTROY_BLOCK` — left-click on a diggable block.
    pub fn dig_start(&mut self, pos: [i32; 3], face: i8) {
        self.player_action(0, pos, face);
    }

    /// `ABORT_DESTROY_BLOCK` — release/retarget mid-dig.
    pub fn dig_abort(&mut self, pos: [i32; 3], face: i8) {
        self.player_action(1, pos, face);
    }

    /// `STOP_DESTROY_BLOCK` — the dig completed (server broke the block).
    pub fn dig_finish(&mut self, pos: [i32; 3], face: i8) {
        self.player_action(2, pos, face);
    }

    pub fn begin_mining(&mut self, pos: [i32; 3], face: i8) {
        if self.mining.target == Some((pos, face)) && !self.mining.complete {
            return;
        }
        self.cancel_mining();
        self.dig_start(pos, face);
        if self.hud.game_mode == 1 {
            self.dig_finish(pos, face);
            self.mining.cooldown = 0.25;
            self.trigger_arm_swing();
            return;
        }
        let name = self.block_name_at(pos);
        let mining_meta = vanilla_block_mining_meta(&name);
        let hardness = mining_meta.hardness;
        if hardness == 0.0 && mining_meta.diggable {
            // Instantly fragile blocks (torches, flowers, grass) are broken by
            // the server on START; vanilla does not emit a redundant STOP.
            self.mining = MiningState {
                target: Some((pos, face)),
                progress: 1.0,
                duration: 0.0,
                cooldown: 0.0,
                swing_timer: 0.0,
                complete: true,
                state_id: self.world.get_block_state(pos[0], pos[1], pos[2]),
            };
            self.trigger_arm_swing();
            return;
        }
        if hardness < 0.0 || !hardness.is_finite() || !mining_meta.diggable {
            self.mining = MiningState {
                target: Some((pos, face)),
                duration: f32::INFINITY,
                state_id: self.world.get_block_state(pos[0], pos[1], pos[2]),
                ..MiningState::default()
            };
            return;
        }
        let hotbar_slot = 36 + self.hud.selected_slot as i32;
        let stack = self.player_inventory.get(&hotbar_slot);
        let tool = stack
            .map(|s| crate::recipe_ingest::item_name_for_id(s.item_id as u32))
            .unwrap_or_default();
        let (tool_kind, tier_speed) = mining_tool_facts(&tool);
        let required_tool = mining_meta.preferred_tool;
        // `mineable/<tool>` controls only the speed multiplier; the progress
        // divisor uses `hasCorrectToolForDrops`. Vanilla blocks without a
        // harvestTools set are correct bare-handed; otherwise the exact item
        // bitset generated from the pinned registry decides.
        let held_bit = stack
            .map(|stack| vanilla_tool_harvest_bit(stack.item_id))
            .unwrap_or(0);
        let correct_tool =
            mining_meta.harvest_mask == 0 || mining_meta.harvest_mask & held_bit != 0;
        let effective_tool = required_tool.is_some_and(|required| tool_kind == Some(required));
        let can_harvest = correct_tool;
        let mut speed = mining_item_destroy_speed(
            &tool,
            &mining_meta,
            canonical_block_path(&name),
            tool_kind,
            tier_speed,
            effective_tool,
        );
        if speed > 1.0 {
            let efficiency = stack
                .map(|stack| item_enchantment_level(stack, EFFICIENCY_ENCHANTMENT_ID))
                .unwrap_or(0);
            if efficiency > 0 {
                speed += (efficiency * efficiency + 1) as f32;
            }
        }
        let mut effect_multiplier = 1.0f32;
        if let Some(eid) = self.player_entity_id {
            if let Some(effects) = self.mob_effects.get(&eid) {
                let haste = effects.get(&2).map(|effect| effect.amplifier).unwrap_or(-1);
                let conduit = effects
                    .get(&28)
                    .map(|effect| effect.amplifier)
                    .unwrap_or(-1);
                let best_haste = haste.max(conduit);
                if best_haste >= 0 {
                    effect_multiplier *= 1.0 + 0.2 * (best_haste + 1) as f32;
                }
                if let Some(fatigue) = effects.get(&3) {
                    effect_multiplier *= [0.3, 0.09, 0.0027, 0.00081]
                        .get(usize::try_from(fatigue.amplifier).unwrap_or(3).min(3))
                        .copied()
                        .unwrap_or(0.00081);
                }
            }
        }
        speed *= effect_multiplier;
        if self.physics_state.eye_in_water {
            let helmet = self.player_inventory.get(&5);
            let aqua = helmet
                .map(|stack| item_enchantment_level(stack, AQUA_AFFINITY_ENCHANTMENT_ID))
                .unwrap_or(0);
            if aqua == 0 {
                speed *= 0.2;
            }
        }
        if !self.physics_state.on_ground {
            speed *= 0.2;
        }
        // Vanilla accumulates progress in whole 20 Hz ticks and therefore
        // rounds fractional break times up (`ceil` in `ticks_to_break`).
        // Obsidian with a diamond pickaxe is 188 ticks / 9.4 seconds, not
        // the continuous 187.5-tick ratio.
        let ticks = megu_core::break_progress::ticks_to_break(hardness, can_harvest, speed);
        let duration = if ticks == u32::MAX {
            f32::INFINITY
        } else {
            ticks as f32 / 20.0
        };
        self.mining = MiningState {
            target: Some((pos, face)),
            progress: 0.0,
            duration,
            cooldown: 0.0,
            swing_timer: 0.0,
            complete: false,
            state_id: self.world.get_block_state(pos[0], pos[1], pos[2]),
        };
        // Vanilla instant-break blocks complete inside the first tick and do
        // not produce a client STOP packet; the server accepts START as the
        // break action itself.
        if megu_core::break_progress::instant_break(speed, hardness, can_harvest) {
            self.mining.progress = 1.0;
            self.mining.complete = true;
        }
    }

    pub fn tick_mining(&mut self, dt_secs: f32, current_target: Option<([i32; 3], i8)>) -> bool {
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return false;
        }
        self.mining.cooldown = (self.mining.cooldown - dt_secs).max(0.0);
        if self.mining.cooldown > 0.0 {
            return false;
        }
        if let Some(target) = self.mining.target {
            if current_target != Some(target) {
                if !self.mining.complete {
                    self.dig_abort(target.0, target.1);
                }
                self.mining = MiningState::default();
                if let Some((pos, face)) = current_target {
                    self.begin_mining(pos, face);
                }
                return false;
            }
            // Any authoritative block mutation closes this exact attempt, even
            // when the coordinates stay constant. In particular a completed
            // dig waits for that mutation instead of restarting early.
            let state = self
                .world
                .get_block_state(target.0[0], target.0[1], target.0[2]);
            if state != self.mining.state_id || state.is_none() || state == Some(0) {
                let cooldown = self.mining.cooldown;
                self.mining = MiningState {
                    cooldown,
                    ..MiningState::default()
                };
                return false;
            }
        } else if let Some((pos, face)) = current_target {
            self.begin_mining(pos, face);
            return false;
        }
        if self.mining.target.is_none() || self.mining.complete || !self.mining.duration.is_finite()
        {
            return false;
        }
        self.mining.progress += dt_secs / self.mining.duration.max(0.05);
        self.mining.swing_timer += dt_secs;
        if self.mining.swing_timer >= 0.2 {
            self.mining.swing_timer %= 0.2;
            self.trigger_arm_swing();
            if let Some((pos, _)) = self.mining.target {
                self.play_block_hit_sound(pos);
            }
        }
        if self.mining.progress >= 1.0 {
            let Some((pos, face)) = self.mining.target else {
                return false;
            };
            self.dig_finish(pos, face);
            self.mining.progress = 1.0;
            self.mining.complete = true;
            // Vanilla `MultiPlayerGameMode.continueDestroyBlock`: 5-tick
            // `destroyDelay` (0.25 s at 20 Hz) before starting the next block.
            self.mining.cooldown = 0.25;
            return true;
        }
        false
    }

    pub fn cancel_mining(&mut self) {
        if let Some((pos, face)) = self.mining.target {
            if !self.mining.complete {
                self.dig_abort(pos, face);
            }
        }
        self.mining = MiningState::default();
    }

    /// Whether the local player is actively holding a continuous-use item
    /// (food, drink, bow/crossbow/trident charge, shield block, or spyglass).
    ///
    /// Vanilla `Minecraft.handleKeybinds` skips `startUseItem` while
    /// `player.isUsingItem()` is true so held right-click does not resend
    /// `use_item` every four ticks and reset the server's item-use timer.
    pub fn is_using_continuous_item(&self) -> bool {
        self.item_use.active
            && (self.item_use.kind != FirstPersonUseKind::None || self.is_scoping())
    }

    pub fn begin_item_use(&mut self, hand: i32, on_block: bool) {
        let name = self.item_in_hand(hand).unwrap_or_default().to_owned();
        let kind = self.first_person_use_kind(hand);
        // Vanilla `LivingEntity.startUsingItem` only arms the use clock when no
        // use is running, so a held right-click that re-runs `startUseItem`
        // every four ticks keeps charging instead of restarting at tick 0.
        let continuing = self.item_use.active
            && self.item_use.hand == hand
            && self.item_use.kind == kind
            && self.item_use.on_block == on_block;
        let continuous = kind != FirstPersonUseKind::None || name == "minecraft:spyglass";
        self.item_use = ItemUseState {
            active: true,
            on_block,
            elapsed: if continuing {
                self.item_use.elapsed
            } else {
                0.0
            },
            place_timer: 0.0,
            kind,
            hand,
        };
        if on_block {
            self.trigger_arm_swing_for(hand);
        } else if !(continuing && continuous) {
            self.use_item(hand);
        }
    }

    /// `Player.isScoping()`: `isUsingItem() && getUseItem().is(SPYGLASS)`.
    ///
    /// This is the predicate `ItemInHandRenderer.renderArmWithItem` returns on
    /// before any item branch, so it suppresses the hand and the held item
    /// alike. `window` reads the same value for the scope overlay, so the two
    /// cannot disagree.
    pub fn is_scoping(&self) -> bool {
        self.item_use.active
            && self
                .item_in_hand(self.item_use.hand)
                .is_some_and(|name| name == "minecraft:spyglass")
    }

    pub fn tick_item_use(&mut self, dt_secs: f32) -> bool {
        if !self.item_use.active || !dt_secs.is_finite() || dt_secs <= 0.0 {
            return false;
        }
        let prev_elapsed = self.item_use.elapsed;
        self.item_use.elapsed += dt_secs;
        self.item_use.place_timer += dt_secs;
        if matches!(self.item_use.kind, FirstPersonUseKind::Eat | FirstPersonUseKind::Drink) {
            // Vanilla `LivingEntity.shouldTriggerItemUseEffects`: after 7 ticks, every 4 ticks.
            if self.item_use.elapsed >= 0.35 {
                let prev_step = ((prev_elapsed - 0.35).max(0.0) / 0.2).floor() as i32;
                let cur_step = ((self.item_use.elapsed - 0.35) / 0.2).floor() as i32;
                if prev_elapsed < 0.35 || cur_step > prev_step {
                    self.play_item_use_effect_sound(self.item_use.kind == FirstPersonUseKind::Drink);
                }
            }
            let duration = self.item_use_duration_ticks();
            let required_ticks = if duration > 0.0 { duration } else { 32.0 };
            if self.item_use_ticks() >= required_ticks + 1.0 {
                self.release_item_use();
                return false;
            }
        }
        if self.item_use.on_block && self.item_use.place_timer >= 0.2 {
            self.item_use.place_timer %= 0.2;
            return true;
        }
        false
    }

    pub fn release_item_use(&mut self) {
        if !self.item_use.active {
            return;
        }
        let _ = self.send_cmd(WorkerCommand::ReleaseUseItem);
        self.item_use.active = false;
        self.item_use.kind = FirstPersonUseKind::None;
    }

    /// `Player.currentItemAttackStrengthDelay()` in ticks:
    /// `1.0 / getAttributeValue(ATTACK_SPEED) * 20.0`, floored at one tick so
    /// a pathological attribute can never divide the bar by zero.
    pub fn attack_strength_delay_ticks(&self) -> f32 {
        if !self.attack_speed.is_finite() || self.attack_speed <= 0.0 {
            return 20.0 / BARE_HAND_ATTACK_SPEED;
        }
        (20.0 / self.attack_speed).max(1.0)
    }

    /// `Player.getAttackStrengthScale(partialTick)`: the fraction of a full
    /// charge, `(attackStrengthTicker + partialTick) / delay` clamped to
    /// `0..=1`. This is the number the HUD's attack indicator draws.
    pub fn attack_strength_scale(&self, partial_tick: f32) -> f32 {
        let phase = if partial_tick.is_finite() {
            partial_tick.clamp(0.0, 1.0)
        } else {
            0.0
        };
        (self.attack_cooldown + phase / self.attack_strength_delay_ticks()).clamp(0.0, 1.0)
    }

    /// `Player.getAttributeValue(Attributes.ATTACK_SPEED)` — the attacks per
    /// second a full charge is scaled by.
    ///
    /// Vanilla resolves it from the player's own attribute instance: the
    /// `Player.createAttributes` base plus every modifier the server applied,
    /// including the held item's `minecraft:attribute_modifiers` delta (a
    /// diamond sword's `-2.4` gives the vanilla `1.6`). The server owns that
    /// instance and publishes it as `ClientboundUpdateAttributesPacket`, which
    /// [`WorldState`] keeps per entity, so this reads the synced row instead
    /// of restating per-item speeds on the client — the item rows live in
    /// `assets/item_facts_1211.json` (`item_attack_speed`) on the server side
    /// and have no client mirror.
    ///
    /// A session the server never sent a row for (offline fixtures, a
    /// non-player entity id) answers the bare-handed registry default, and
    /// says so once, so a missing data path is visible instead of a silently
    /// mispaced charge.
    fn synced_attack_speed(&self) -> f32 {
        match self.world.local_player_attribute(ATTACK_SPEED_ATTRIBUTE) {
            Some(speed) if speed.is_finite() && speed > 0.0 => speed as f32,
            _ => {
                note_attack_speed_fallback();
                BARE_HAND_ATTACK_SPEED
            }
        }
    }

    /// One 20 Hz tick of `Player.attackStrengthTicker`: the counter that fills
    /// the attack indicator and gates a full-strength hit.
    ///
    /// Vanilla keeps an integer ticker and answers
    /// `(ticker + partialTick) / delay`; `attack_cooldown` mirrors that as the
    /// already-quantized fraction. The integer is recovered from the fraction
    /// before every step, so a charge is a whole number of ticks and cannot
    /// drift the way an incrementally added `f32` step would — which is what
    /// left the retired bar creeping between ticks and stuck below full.
    ///
    /// Only a real attack resets it (see
    /// [`Self::reset_attack_strength_ticker`]); `LivingEntity.swing` — the arm
    /// animation every click and every block use starts — never touches it.
    pub(in crate::live_session) fn advance_attack_strength(&mut self, ticks: u32) {
        if ticks == 0 {
            return;
        }
        self.attack_speed = self.synced_attack_speed();
        let delay = self.attack_strength_delay_ticks();
        let ticker = (self.attack_cooldown * delay)
            .round()
            .clamp(0.0, ATTACK_STRENGTH_MAX_TICKER);
        let advanced = (ticker + ticks as f32).min(ATTACK_STRENGTH_MAX_TICKER);
        self.attack_cooldown = if advanced >= delay {
            1.0
        } else {
            advanced / delay
        };
    }

    /// `Player.attack`'s tail: `this.resetAttackStrengthTicker()` — the attack
    /// landed (or the click was a missed swing), so the next one has to charge
    /// again. This is the *only* reset.
    pub fn reset_attack_strength_ticker(&mut self) {
        self.attack_cooldown = 0.0;
    }

    pub fn trigger_arm_swing(&mut self) {
        self.trigger_arm_swing_for(Self::MAIN_HAND);
    }

    /// Arm-swing for the hand that actually acted; both the animation clock
    /// and the `swing` packet must carry the same hand.
    pub fn trigger_arm_swing_for(&mut self, hand: i32) {
        // `LivingEntity.swing` (`a(bqq,boolean)`): a new swing only starts
        // once the in-flight one passes half its duration —
        // `swingTime >= duration / 2` — or while `swingTime < 0`, the
        // one-tick window between `swing()` and the first
        // `updateSwingTime`. A mid-swing click keeps the running clock
        // instead of restarting the pose.
        if !self.swinging
            || self.swing_time >= i32::from(megu_client::world::ARM_SWING_TICKS) / 2
            || self.swing_time < 0
        {
            self.swing_time = -1;
            self.swinging = true;
        }
        // `LivingEntity.swing` starts the *animation* and nothing else: the
        // attack-strength ticker is reset by an actual attack
        // (`Player.attack`), never by the arm animation, so a click that only
        // swings must not restart the charge.
        self.swing(hand);
    }

    /// Ticks per second of the 20 Hz gameplay clock the hand's use curves run
    /// on; vanilla's use duration is a tick count, not a wall-clock second.
    pub(in crate::live_session) const USE_TICKS_PER_SECOND: f32 = 20.0;

    /// Vanilla's use clock for the running item use, in ticks:
    /// `getUseDuration - (getUseItemRemainingTicks() - partial + 1)`.
    pub(in crate::live_session) fn item_use_ticks(&self) -> f32 {
        if !self.item_use.active {
            return 0.0;
        }
        (self.item_use.elapsed * Self::USE_TICKS_PER_SECOND).max(0.0)
    }

    /// `ItemStack.getUseDuration` of the stack being used, in ticks, or `0.0`
    /// when it is unresolved.
    ///
    /// Vanilla answers this from item code: the `minecraft:food` component's
    /// `eat_seconds * 20` for a plain consumable and a per-class override for
    /// every consumable and chargeable tool, so honey bottle is 40 where an
    /// apple is 32 and dried kelp is 16. The generator derives that table from
    /// the pinned client jar and [`visual_facts`] is its only reader; with no
    /// facts installed the duration stays unresolved and the `EAT`/`DRINK`
    /// branch draws no pose instead of a guessed constant (audit HP-4).
    pub(in crate::live_session) fn item_use_duration_ticks(&self) -> f32 {
        if !self.item_use.active {
            return 0.0;
        }
        let Some(facts) = self.item_use_facts else {
            return 0.0;
        };
        self.item_in_hand(self.item_use.hand)
            .and_then(|item| facts.use_duration_ticks(item))
            .unwrap_or(0.0)
    }

    /// Attach per-item use facts for this session.
    ///
    /// The production constructors take the process-wide ones through
    /// [`Self::adopt_installed_item_use_facts`]; this entry point exists so a
    /// fixture can pin the hand's per-item rows without depending on whether the
    /// checkout has generated the artifact.
    pub fn attach_item_use_facts(&mut self, facts: &'static visual_facts::ItemUseFacts) {
        self.item_use_facts = Some(facts);
    }

    /// The per-item use facts this session reads, if any.
    pub fn item_use_facts(&self) -> Option<&'static visual_facts::ItemUseFacts> {
        self.item_use_facts
    }

    /// Take the per-item use facts from the process-wide install.
    ///
    /// [`visual_facts`] parses the artifact once per process and every consumer
    /// shares that value, so a session — or a reconnect — costs a reference
    /// copy, not a second parse. When this session is the first consumer to run,
    /// the install searches the game directory's `assets/` before the checkout
    /// and the executable's ancestors, which is the discovery the session used
    /// to do for itself. A missing or invalid artifact is reported on stderr and
    /// leaves the facts unresolved; it never fails the session.
    pub fn adopt_installed_item_use_facts(&mut self) {
        self.item_use_facts = visual_facts::active().map(visual_facts::VisualFacts::item_use);
        match (self.item_use_facts, visual_facts::active_source()) {
            (Some(facts), Some(source)) => eprintln!(
                "megu-client item use facts: {} ({} items, jar {}...)",
                source.path.display(),
                facts.len(),
                source.jar_sha1.get(..8).unwrap_or(source.jar_sha1.as_str())
            ),
            _ => eprintln!(
                "megu-client item use facts: unavailable ({}); the hand draws no \
                 eat/drink pose",
                visual_facts::unavailable_reason().unwrap_or("no graphics-facts artifact")
            ),
        }
    }

    /// Install the generated `FireworkExplosion$Shape` facts.
    ///
    /// Same adoption contract as [`Self::adopt_installed_item_use_facts`]: the
    /// artifact is parsed once per process and every session shares it. Without
    /// it no explosion can spawn a shape, and the missing-fact path is reported
    /// rather than replaced by an invented table.
    pub fn adopt_installed_firework_facts(&mut self) {
        let Some(facts) = visual_facts::active() else {
            eprintln!(
                "megu-client firework facts: unavailable ({}); firework explosions \
                 spawn no shape",
                visual_facts::unavailable_reason().unwrap_or("no graphics-facts artifact")
            );
            return;
        };
        self.vanilla_particles
            .set_firework_facts(facts.firework().clone());
        eprintln!(
            "megu-client firework facts: {} ({} explosion shapes)",
            facts.source().path.display(),
            facts.firework().len()
        );
    }

    /// `Item.getUseAnimation` for the stack `hand` holds, as the hand pose it
    /// drives.
    ///
    /// Vanilla answers this from the stack alone and in two layers: a subclass
    /// override (`PotionItem` → `DRINK`, `CrossbowItem` → `CROSSBOW`,
    /// `ShieldItem` → `BLOCK`, …) wins, and `Item`'s own implementation returns
    /// `EAT` exactly when `stack.has(DataComponents.FOOD)` holds. Both facts
    /// have an owner here:
    ///
    /// * the subclass override, and each vanilla prototype's `FOOD` presence,
    ///   are the pinned artifact's `item_use.entries[*].use_anim` rows, so an
    ///   `EAT` row means the prototype carries the component;
    /// * a stack whose protocol-767 patch adds or removes `minecraft:food`
    ///   overrides its prototype, so the patch decides where it speaks — that is
    ///   the modded food item and the `/give …[minecraft:food={…}]` case, with
    ///   no name matching in the path.
    ///
    /// A stack neither the artifact nor the patch describes keeps only the item
    /// class a name can still name ([`use_kind_from_name`]); food is not among
    /// them, because `EAT` is a component fact and guessing it from a name was
    /// the second copy this path no longer keeps.
    pub(in crate::live_session) fn first_person_use_kind(&self, hand: i32) -> FirstPersonUseKind {
        let name = self.item_in_hand(hand).unwrap_or_default();
        let anim = self
            .item_use_facts
            .and_then(|facts| facts.get(name))
            .map_or(visual_facts::UseAnim::None, |row| row.use_anim);
        if !matches!(
            anim,
            visual_facts::UseAnim::Eat | visual_facts::UseAnim::None
        ) {
            return use_kind_from_anim(anim);
        }
        // The base implementation: `has(FOOD) ? EAT : NONE`, where an `EAT` row
        // above stands for the prototype's own answer and the patch speaks only
        // when it adds or removes the component.
        match self.hand_food_component(hand) {
            Some(true) => FirstPersonUseKind::Eat,
            Some(false) => FirstPersonUseKind::None,
            None if anim == visual_facts::UseAnim::Eat => FirstPersonUseKind::Eat,
            None => use_kind_from_name(name),
        }
    }

    /// The held stack's `minecraft:food` patch answer (see
    /// [`item_stack_food_component`]): `Some(true)` when the patch adds the
    /// component, `Some(false)` when it removes it, `None` when the prototype
    /// decides or the hand holds nothing the window has mirrored.
    pub(in crate::live_session) fn hand_food_component(&self, hand: i32) -> Option<bool> {
        // Window 0's player layout: hotbar is `36..=44`, offhand `45`.
        let slot = if hand == Self::OFF_HAND {
            45
        } else {
            36 + self.hud.selected_slot.min(8) as i32
        };
        self.player_inventory
            .get(&slot)
            .and_then(item_stack_food_component)
    }

    pub fn first_person_viewmodel(
        &self,
        visible: bool,
        walk_bob: (f32, f32),
    ) -> FirstPersonViewmodel {
        let name = self
            .hud
            .hotbar
            .get(self.hud.selected_slot)
            .cloned()
            .flatten();
        FirstPersonViewmodel {
            visible,
            held_item_name: name.clone(),
            held_color_rgb: [1.0; 3],
            is_block: name.as_deref().is_some_and(|n| {
                ![
                    "sword", "pickaxe", "axe", "shovel", "hoe", "bow", "crossbow", "trident",
                    "shield", "potion", "apple", "bread", "bucket", "elytra",
                ]
                .iter()
                .any(|kind| n.contains(kind))
            }),
            swing_progress: self.local_swing_progress(),
            use_ticks: self.item_use_ticks(),
            use_duration_ticks: self.item_use_duration_ticks(),
            using_kind: self.item_use.kind,
            scoping: self.is_scoping(),
            walk_bob_x: walk_bob.0,
            walk_bob_y: walk_bob.1,
            equip_progress: 1.0,
            main_hand_left: self.client_information_options.main_hand == 0,
            skin_parts: self.client_information_options.skin_parts,
        }
    }

    /// `set_carried_item` — tell the server which hotbar slot (0..=8) is
    /// held after a local selection change.
    pub fn set_carried_item(&mut self, slot: i32) {
        let _ = self.send_cmd(WorkerCommand::SetCarriedItem { slot });
    }

    pub fn send_move_vehicle(&mut self, x: f64, y: f64, z: f64, yaw: f32, pitch: f32) {
        let _ = self.send_lossy(WorkerCommand::MoveVehicle {
            x,
            y,
            z,
            yaw,
            pitch,
        });
    }

    pub fn send_paddle_boat(&mut self, left: bool, right: bool) {
        let _ = self.send_lossy(WorkerCommand::PaddleBoat { left, right });
    }

    /// Vanilla `Minecraft.pickBlock` for one already-resolved item.
    ///
    /// The three arms are `Minecraft.pickBlock`'s:
    ///
    /// * the stack is in the hotbar (`36..=44`) — just select that slot
    ///   (`Inventory.selected`, `set_carried_item`), no packet;
    /// * the stack is in the main inventory (`9..=35`) — survival asks the
    ///   server to swap it in (`pick_item`, `0x20`), while creative performs the
    ///   swap itself with two `set_creative_mode_slot` packets: the stack into
    ///   the selected hotbar slot, then the source slot emptied;
    /// * the player does not own the item — creative creates it in an empty
    ///   hotbar slot, or overwrites the selected slot when all nine are full
    ///   (`handleCreativeModeItemAdd`). Survival does nothing, exactly like
    ///   vanilla.
    ///
    /// Returns `true` when the pick reached the wire or moved the selection.
    pub fn pick_item(&mut self, item_id: i32) -> bool {
        if item_id <= 0 {
            return false;
        }
        let found = self
            .player_inventory
            .iter()
            .filter_map(|(&slot, stack)| {
                (stack.count > 0 && stack.item_id == item_id).then_some(slot)
            })
            .min_by_key(|slot| if (36..=44).contains(slot) { 0 } else { 1 });
        if let Some(slot) = found {
            if (36..=44).contains(&slot) {
                self.set_carried_item(slot - 36);
                return true;
            }
            if self.game_mode == GAME_MODE_CREATIVE {
                let selected = 36 + self.hud.selected_slot as i32;
                let count = self
                    .player_inventory
                    .get(&slot)
                    .map_or(1, |stack| stack.count);
                self.send_creative_mode_slot(selected as i16, item_id, count);
                self.send_creative_mode_slot(slot as i16, 0, 0);
                return true;
            }
            let _ = self.send_cmd(WorkerCommand::PickItem { slot });
            return true;
        }
        if self.game_mode != GAME_MODE_CREATIVE {
            return false;
        }
        // Creative creates the stack: the first empty hotbar slot, else the
        // selected one (vanilla's `if (i == -1) { slot = 36 + selected }`).
        let empty = (36..=44).find(|slot| {
            self.player_inventory
                .get(slot)
                .is_none_or(|stack| stack.count <= 0)
        });
        let target = empty.unwrap_or(36 + self.hud.selected_slot as i32);
        self.send_creative_mode_slot(target as i16, item_id, 1);
        true
    }

    /// Vanilla `MultiPlayerGameMode.handlePickItem` — ask the server to move the
    /// stack at `slot` into the selected hotbar slot (`pick_item`, `0x20`).
    pub fn send_pick_item(&mut self, slot: i32) {
        let _ = self.send_cmd(WorkerCommand::PickItem { slot });
    }

    pub fn send_stop_sleeping(&mut self) {
        self.sleeping = false;
        self.player_command(2);
    }

    pub fn riding_vehicle_id(&self) -> Option<i32> {
        self.riding_vehicle
    }

    pub fn riding_vehicle_position(&self) -> Option<[f64; 3]> {
        self.riding_vehicle.and_then(|id| {
            self.entity_positions
                .get(&id)
                .copied()
                .or_else(|| self.world.entities.get(&id).map(|entity| entity.pos))
        })
    }

    /// Seat the local player on `vehicle` (`None` releases it). The passenger
    /// attachment offset belongs to the seat, so a new — or absent — seat
    /// starts unnamed and the seat anchor is the mount's own transform. The
    /// network half is told on the transition so it swaps between the position
    /// and rotation movement packets exactly like `LocalPlayer.tick`.
    pub(in crate::live_session) fn bind_ride(&mut self, vehicle: Option<i32>) {
        if self.riding_vehicle != vehicle {
            let _ = self.send_cmd(WorkerCommand::RideSeat {
                seated: vehicle.is_some(),
            });
        }
        self.riding_vehicle = vehicle;
        self.ride_seat_offset = [0.0; 3];
    }

    /// Treat a `0x3f` player-position packet as the seat the mount owns when
    /// it is compatible with the mount's own body: the packet then names the
    /// passenger attachment (`Entity.positionRider`), and the seat stays the
    /// only pose writer. The tolerance is the mount's own rig height plus one
    /// block, so it is the entity's size rather than a new constant.
    pub(in crate::live_session) fn ride_setback_offset(&self, feet: [f64; 3]) -> Option<[f64; 3]> {
        let vehicle = self.riding_vehicle?;
        let mount = self.riding_vehicle_position()?;
        let offset = [feet[0] - mount[0], feet[1] - mount[1], feet[2] - mount[2]];
        let reach = self
            .entity_rig(vehicle)
            .map_or(4.0, |spec| f64::from(spec.height) + 1.0);
        offset
            .iter()
            .all(|axis| axis.is_finite() && axis.abs() <= reach)
            .then_some(offset)
    }

    pub fn is_sleeping(&self) -> bool {
        self.sleeping
            || self.physics_state.pose == PlayerPoseKind::Sleeping
            || self
                .player_entity_id
                .and_then(|id| self.entity_metadata.get(&id))
                .and_then(|meta| meta.pose)
                .is_some_and(|pose| pose == 2)
    }

    pub fn set_sleeping(&mut self, sleeping: bool) {
        self.sleeping = sleeping;
    }

    /// `Entity.getEyeHeight` for the local player. `WorldState` has no
    /// tracked row for it — the render mirror is session-side — so
    /// `entity_eye_height` cannot answer and pose-blind readers fell back
    /// to the standing `1.62` while sneaking, swimming or crawling. The
    /// per-tick `eye_height` already resolves `Player.updatePlayerPose`
    /// (creative flight suppresses crouch; swimming/elytra collapse to
    /// `0.4`, sneak to `1.27`); vanilla's cascade puts `SLEEPING` ahead
    /// of every movement pose, so it wins here as well.
    pub fn local_eye_height(&self) -> f32 {
        if self.is_sleeping() {
            PlayerPoseKind::Sleeping.dimensions().eye_height
        } else {
            self.eye_height
        }
    }

    /// `START_FLYING_WITH_ELYTRA` — the vanilla mid-air jump press, gated by
    /// `LocalPlayer.aiStep`'s `!abilities.flying && !isPassenger() &&
    /// !onClimbable()` and `Player.tryToStartFallFlying`'s `!onGround &&
    /// !isFallFlying && !isInWater && !hasEffect(LEVITATION)`, plus the
    /// elytra in the chest armor slot (window-0 container slot 6).
    /// `tryToStartFallFlying` sets the local shared flag before the packet
    /// leaves, so the deployment is predicted here and
    /// [`Self::predict_movement`] consumes the request on the next 20 Hz step
    /// instead of waiting for the server's entity data.
    pub fn try_start_elytra(&mut self) {
        if !matches!(self.status, SessionStatus::Playing) || self.death.is_dead() {
            return;
        }
        // Vanilla `MobEffects.LEVITATION` network id, from the same table the
        // HUD effect row uses.
        const LEVITATION_EFFECT_ID: i32 = 24;
        let levitating = self
            .player_entity_id
            .and_then(|id| self.mob_effects.get(&id))
            .is_some_and(|effects| effects.contains_key(&LEVITATION_EFFECT_ID));
        let on_climbable = match self.pose {
            Some(pose) => matches!(
                surface_kind(
                    &self.world,
                    self.mod_registry.as_ref(),
                    pose.feet.map(|axis| axis.floor() as i32),
                ),
                SurfaceKind::Ladder | SurfaceKind::Vine | SurfaceKind::Scaffolding
            ),
            None => false,
        };
        if self.physics_state.on_ground
            || self.physics_state.in_water
            || self.physics_state.elytra_flying
            || self.player_abilities.flying()
            || self.riding_vehicle.is_some()
            || levitating
            || on_climbable
        {
            return;
        }
        let wearing_elytra = self
            .player_inventory
            .get(&6)
            .filter(|stack| stack.item_id > 0 && stack.count > 0)
            .is_some_and(|stack| {
                crate::recipe_ingest::item_name_for_id(stack.item_id as u32).ends_with("elytra")
            });
        if wearing_elytra {
            self.start_elytra_requested = true;
            self.player_command(8);
        }
    }

    /// `player_abilities` — the vanilla double-jump creative-flight
    /// toggle: flips flag 0x02 only while the server keeps `may_fly`
    /// (0x04) set, mirrors the result into the physics prediction, and
    /// echoes the flags byte to the server. Returns whether the flying
    /// state actually changed (callers skip the normal jump impulse on
    /// a toggle).
    pub fn toggle_flight(&mut self) -> bool {
        if !matches!(self.status, SessionStatus::Playing)
            || !self.player_abilities.may_fly()
            || self.no_physics()
        {
            return false;
        }
        self.player_abilities.flags ^= 0x02;
        let flying = self.player_abilities.flying();
        self.physics_state.is_creative_flying = flying;
        // Vanilla zeroes the downward velocity the tick flight starts so
        // the player stops falling immediately rather than gliding down.
        if flying && self.physics_state.vel[1] < 0.0 {
            self.physics_state.vel[1] = 0.0;
        }
        let _ = self.send_cmd(WorkerCommand::PlayerAbilities {
            flags: self.player_abilities.flags,
        });
        true
    }

    /// Vanilla `LivingEntity.aiStep`'s body-rotation target (`btn` offsets
    /// 174-306) followed by `tickHeadTurn` (`btn.f`): steer `yBodyRot` at the
    /// movement heading, flip it 180° when the heading sits in the `95..265`
    /// degree dead zone behind the head, then clamp the head's offset.
    ///
    /// `dx`/`dz` are the tick's position delta (`d0 = getX() - xo`,
    /// `d1 = getZ() - zo`), not the velocity — vanilla measures how far the
    /// entity actually walked, so a blocked tick leaves the torso alone.
    pub(in crate::live_session) fn tick_local_body_yaw(
        prev_body_yaw: Option<f32>,
        head_yaw: f32,
        dx: f64,
        dz: f64,
    ) -> f32 {
        /// `aiStep`'s `f > 0.0025000002F` gate on the squared tick delta.
        const MOVING_EPSILON_SQUARED: f64 = 0.002_500_000_2;
        /// `95.0F < f5 && f5 < 265.0F`: the behind-the-head dead zone.
        const BACKWARD_FLIP_START_DEG: f32 = 95.0;
        const BACKWARD_FLIP_END_DEG: f32 = 265.0;
        /// Debt: vanilla `LivingEntity.getMaxHeadRotationRelativeToBody()`
        /// (`btn.fk`) is `50.0F` — `15.0F` while blocking, which `Player.fk`
        /// overrides. The `75.0` here is a Megu invention pinned by
        /// `tests/ride_pose_owner_tests.rs`, which owns the correction; this
        /// lane only moved the call onto the 20 Hz tick.
        const MAX_HEAD_ROTATION_RELATIVE_TO_BODY_DEG: f32 = 75.0;
        let mut body_yaw = prev_body_yaw.unwrap_or(head_yaw);
        if dx * dx + dz * dz > MOVING_EPSILON_SQUARED {
            // `(float)Mth.atan2(d1, d0) * 57.295776F - 90.0F`.
            let heading = (dz.atan2(dx) as f32) * 57.295_776 - 90.0;
            // `Mth.abs(Mth.wrapDegrees(getYRot()) - heading)`: the head yaw is
            // wrapped on its own, exactly as the bytecode orders it.
            let behind = (Mth::wrap_degrees_f32(head_yaw) - heading).abs();
            let target = if behind > BACKWARD_FLIP_START_DEG && behind < BACKWARD_FLIP_END_DEG {
                heading - 180.0
            } else {
                heading
            };
            body_yaw += Mth::wrap_degrees_f32(target - body_yaw) * 0.3;
        }
        let relative = Mth::wrap_degrees_f32(head_yaw - body_yaw);
        if relative.abs() > MAX_HEAD_ROTATION_RELATIVE_TO_BODY_DEG {
            // `yBodyRot += f1 - Mth.sign(f1) * maxHeadRotation`.
            body_yaw += relative - MAX_HEAD_ROTATION_RELATIVE_TO_BODY_DEG * relative.signum();
        }
        Mth::wrap_degrees_f32(body_yaw)
    }

    /// `Entity.isCrouching()`/`isShiftKeyDown` for the local player — the
    /// held sneak input OR the `Pose.CROUCHING` the physics step settled
    /// on (sneak-edge protection holds the pose without the key).
    pub fn is_sneaking(&self) -> bool {
        self.sneaking || self.physics_state.pose == PlayerPoseKind::Crouching
    }

    /// `Entity.isVisuallySwimming()` for the local player — the predicted
    /// physics pose owns it; `set_entity_data` does not reliably reach the
    /// player's own entity id.
    pub fn is_visually_swimming(&self) -> bool {
        self.physics_state.pose == PlayerPoseKind::Swimming || self.physics_state.swimming
    }

    /// `LivingEntity.isFallFlying()` for the local player.
    pub fn is_fall_flying(&self) -> bool {
        self.physics_state.pose == PlayerPoseKind::FallFlying || self.physics_state.elytra_flying
    }

    /// `LivingEntity.isUsingItem()` for the local player — the predicted
    /// item-use state, since `animate` packets describe remote swings.
    pub fn is_using_item(&self) -> bool {
        self.item_use.active
    }

    /// `LivingEntity.baseTick`'s `oAttackAnim = attackAnim` copy (`aw`
    /// 260) followed by `aiStep`'s `updateSwingTime` (`eR` 1703-1716),
    /// stepped once per entity tick on the same 20 Hz clock the motion
    /// facts use. `getCurrentSwingDuration` (`C()` 1572) resolves to
    /// `ARM_SWING_TICKS` — the value the remote-entity swing countdown
    /// already decodes; the spyglass/attribute variants stay unmodelled.
    pub(in crate::live_session) fn tick_local_swing(&mut self, ticks: u32) {
        const DURATION: i32 = megu_client::world::ARM_SWING_TICKS as i32;
        for _ in 0..ticks {
            self.o_attack_anim = self.attack_anim;
            if self.swinging {
                self.swing_time += 1;
                if self.swing_time >= DURATION {
                    self.swing_time = 0;
                    self.swinging = false;
                }
            } else {
                self.swing_time = 0;
            }
            self.attack_anim = self.swing_time as f32 / DURATION as f32;
        }
    }

    /// `LivingEntity.getAttackAnim(partialTick)` (`B(float)` 2709-2716)
    /// for the local player: `attack_anim` is the `swing_time / duration`
    /// sawtooth, so a negative delta wraps through `+1` and the
    /// `5/6 → 0` tick reset renders as the final climb to `1.0` — the
    /// ease-back the raw sawtooth alone would snap through. `partial` is
    /// [`Self::tick_partial`], the fraction through the current 20 Hz
    /// entity tick the swing advances on.
    pub fn local_swing_progress(&self) -> f32 {
        let mut delta = self.attack_anim - self.o_attack_anim;
        if delta < 0.0 {
            delta += 1.0;
        }
        self.o_attack_anim + delta * self.tick_partial()
    }

    /// Vanilla `Entity.noPhysics` for the local player.
    ///
    /// `Entity.noPhysics` (`bsr.ag`) is read as the first thing `Entity.move`
    /// does; `Player`/`LocalPlayer` drive it from `isSpectator()`, i.e.
    /// `GameType.SPECTATOR` (the wire id `3` [`Self::game_mode`] carries). A
    /// spectator therefore flies through blocks instead of rubber-banding
    /// against a server that never collides it.
    pub fn no_physics(&self) -> bool {
        self.game_mode == GAME_MODE_SPECTATOR
    }

    /// Vanilla `Player.isSpectator()` (`GameType.SPECTATOR`, wire id `3`).
    pub fn is_spectator(&self) -> bool {
        self.game_mode == GAME_MODE_SPECTATOR
    }

    /// Vanilla `Minecraft.startAttack`'s gate: `!player.isSpectator()`.
    ///
    /// Adventure (`2`) is *not* spectator — it may attack entities and may
    /// begin breaking a block, with `Player.blockActionRestricted` (the held
    /// item's `CanDestroy` predicate) deciding on the server. Only spectator is
    /// barred from both.
    pub fn can_attack(&self) -> bool {
        !self.is_spectator()
    }

    /// Vanilla `LocalPlayer.setSprinting`: the entity flag and the
    /// `player_command` START/STOP_SPRINTING wire packet move together on a
    /// state transition, never on a raw key edge.
    pub(in crate::live_session) fn set_sprinting(&mut self, sprinting: bool) {
        if self.sprinting == sprinting {
            return;
        }
        self.sprinting = sprinting;
        self.player_command(if sprinting { 3 } else { 4 });
    }

    /// Vanilla `LocalPlayer.aiStep`'s sprint decision, run once per 20 Hz
    /// physics step before `travel`. A running sprint ends on the
    /// `shouldStopRunSprinting` gates (no forward impulse, a *non-minor*
    /// horizontal collision, surface swimming, sneak, a ridden vehicle); a
    /// fresh sprint starts on the held sprint key or on a second forward press
    /// inside the `sprintTriggerTime` double-tap window.
    ///
    /// `sprint_key` is the resolved sprint binding state (`Options.keySprint`
    /// down, after `toggleSprint` latching); `forward`/`strafe`/`sneak` are
    /// this step's impulses. The stop gates read the *previous* step's
    /// collision, ground and fluid flags — vanilla decides in `aiStep`
    /// before that tick's `Entity.move` rewrites them.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::live_session) fn update_sprinting(
        &mut self,
        forward: f32,
        strafe: f32,
        sprint_key: bool,
        sneak: bool,
    ) {
        /// `Options.sprintWindow` default: the double-tap window in ticks.
        const SPRINT_WINDOW_TICKS: i32 = 7;
        /// `FoodData.hasEnoughFoodToSprint`: `foodLevel > 6`.
        const MIN_SPRINT_FOOD: i32 = 6;

        if self.sprint_trigger_time > 0 {
            self.sprint_trigger_time -= 1;
        }
        let forward_down = forward > 0.0;
        let forward_edge = forward_down && !self.forward_held;
        self.forward_held = forward_down;

        let underwater = self.physics_state.eye_in_water || self.physics_state.swimming;
        // `isInWater() && !isUnderWater()`: on the surface you cannot
        // run-sprint; submerged you sprint-swim instead.
        let surface_water = self.physics_state.in_water && !underwater;
        let creative_flying = self.physics_state.is_creative_flying;
        // On foot a sprint needs the forward impulse (`hasForwardImpulse`);
        // creative flight's `getFlyingSpeed` sprint is directional-agnostic,
        // so any move vector sustains it (vanilla doubles `flyingSpeed`
        // while `isSprinting`, whatever the heading).
        let moving = if creative_flying {
            forward != 0.0 || strafe != 0.0
        } else {
            forward_down
        };
        let blind = self
            .player_entity_id
            .and_then(|id| self.mob_effects.get(&id))
            .is_some_and(|effects| effects.contains_key(&BLINDNESS_EFFECT_ID));
        // `canStartSprinting` (`geb.J`): enough food, no blindness, no
        // sprint-forbidding item use, no surface swim, no vehicle. There is
        // **no** ground or underwater requirement — vanilla starts a sprint in
        // mid-air off the sprint key or a double-tapped forward, and the old
        // `on_ground || underwater` gate here was an invented restriction.
        let can_start = (self.hud.hunger as i32 > MIN_SPRINT_FOOD
            || self.player_abilities.may_fly())
            && !blind
            && !self.item_use.active
            && !surface_water
            && self.riding_vehicle.is_none();

        // Sneak, an item that forbids sprint and walking backwards all clear
        // the double-tap window outright (vanilla `aiStep`).
        if sneak || self.item_use.active || forward < 0.0 {
            self.sprint_trigger_time = 0;
        }

        // `shouldStopRunSprinting`: the running sprint ends on any of these.
        // The collision gate is `horizontalCollision && !minorHorizontalCollision`
        // (`geb` offsets 580-618): a sweep the player merely brushed — grass,
        // a leaf block, a corner — reports `minorHorizontalCollision`, and
        // stopping there made sprint flicker off at the tick cadence.
        if self.sprinting
            && (!moving
                || (self.last_collided_horizontal
                    && !self.physics_state.minor_horizontal_collision)
                || surface_water
                || sneak
                || self.riding_vehicle.is_some())
        {
            self.set_sprinting(false);
        }
        if self.sprinting || !can_start || !moving {
            return;
        }
        if sprint_key {
            // `Options.keySprint.isDown()` while moving starts sprint — the
            // key path carries no ground requirement, so it also flies.
            self.set_sprinting(true);
        } else if forward_edge {
            // Double-tap forward: the first press arms `sprintTriggerTime`,
            // the second press inside the window consumes it into a sprint.
            // On foot only — vanilla gates this path on ground/underwater.
            if creative_flying {
                return;
            }
            if self.sprint_trigger_time > 0 {
                self.set_sprinting(true);
            } else {
                self.sprint_trigger_time = SPRINT_WINDOW_TICKS;
            }
        }
    }

    /// Local-movement prediction against live world collision: mirrors
    /// `sim.rs`'s shared-physics step so the GPU session gets vanilla
    /// collision, step-up, fluid drag, and sneak edge protection
    /// (`step_player_physics` -> `back_off_from_edge`).
    /// Uses Minecraft's left-positive strafe convention.
    #[allow(clippy::too_many_arguments)]
    pub fn predict_movement(
        &mut self,
        strafe: f32,
        forward: f32,
        jump: bool,
        sneak: bool,
        sprint: bool,
        yaw: f32,
        pitch: f32,
    ) -> Option<PlayerPose> {
        if !matches!(self.status, SessionStatus::Playing) || self.death.is_dead() {
            return None;
        }
        let base = self.pose.unwrap_or(PlayerPose {
            feet: self.physics_state.pos,
            yaw,
            pitch,
        });
        self.physics_state.pos = base.feet;
        let bounds = self.physics_state.aabb();
        let margin = self.physics_state.vel.map(|velocity| velocity.abs() + 1.0);
        let sweep = Aabb {
            min: std::array::from_fn(|axis| bounds.min[axis] - margin[axis]),
            max: std::array::from_fn(|axis| bounds.max[axis] + margin[axis]),
        };
        let shapes = if self.no_physics() {
            // `Entity.move`'s first branch (`bsr.a(bts,exc)` offset 1 reads
            // `Entity.noPhysics`): a no-physics entity adds the movement vector
            // straight to its position and never calls `collide`, so no block
            // AABB can clip it. The kernel's `step_player_physics` takes the
            // collision set as an argument, so the faithful encoding of "no
            // collide call" is an empty set — the travel/fluid/pose arithmetic
            // stays exactly the kernel's.
            //
            // `noPhysics` is true for a spectator: `LocalPlayer` sets it from
            // `Player.isSpectator()`, i.e. `gameMode == GameType.SPECTATOR`.
            //
            // Debt: `PlayerPhysicsState` (`client-kernel/src/player_physics.rs`)
            // has no `no_physics` field yet (lane PSA-P1 owns that transport).
            // Once it lands this branch becomes `state.no_physics = ...` and the
            // empty set is derived by the kernel, not by this caller.
            Vec::new()
        } else {
            self.world.collect_collision_aabbs(sweep)
        };
        let feet = base.feet.map(|v| v.floor() as i32);
        let inside = surface_kind(&self.world, self.mod_registry.as_ref(), feet);
        let surface = if matches!(
            inside,
            SurfaceKind::Ladder
                | SurfaceKind::Vine
                | SurfaceKind::Scaffolding
                | SurfaceKind::Cobweb
                | SurfaceKind::PowderSnow
        ) {
            inside
        } else {
            surface_kind(
                &self.world,
                self.mod_registry.as_ref(),
                [
                    feet[0],
                    (base.feet[1] - 0.500_000_1).floor() as i32,
                    feet[2],
                ],
            )
        };
        // One-shot deployment request from `try_start_elytra`; the kernel
        // re-checks the airborne/not-wet gate, which is vanilla's
        // `isFallFlying` = `!onGround() && shared flag 7`.
        let start_elytra = std::mem::take(&mut self.start_elytra_requested);
        if let Some(wme) = self
            .world
            .local_player_attribute("minecraft:generic.water_movement_efficiency")
        {
            self.physics_state.water_movement_efficiency = (wme as f32).clamp(0.0, 1.0);
        }
        self.physics_state.movement_speed = self
            .world
            .local_player_attribute("minecraft:generic.movement_speed")
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map_or(0.1, |v| v.clamp(0.0, 1024.0));
        self.physics_state.gravity = self
            .world
            .local_player_attribute("minecraft:generic.gravity")
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map_or(0.08, |v| v.clamp(0.0, 1.0));
        self.physics_state.jump_strength = self
            .world
            .local_player_attribute("minecraft:generic.jump_strength")
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map_or(0.42, |v| v.clamp(0.0, 32.0));
        self.physics_state.step_height = self
            .world
            .local_player_attribute("minecraft:generic.step_height")
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map_or(0.6, |v| v.clamp(0.0, 10.0));
        // `LocalPlayer.aiStep` decides sprint before `travel`; `sprint` here
        // is the resolved sprint-key state, and `self.sprinting` — the
        // gated `isSprinting()` — is what the kernel's speed modifier reads.
        self.update_sprinting(forward, strafe, sprint, sneak);
        let state = PlayerPhysicsState {
            pos: base.feet,
            ultra_warm: self.world.dimension.name == "minecraft:the_nether",
            ..self.physics_state
        };
        let auto_jumped = self.try_auto_jump(base.feet, yaw, forward, sneak, jump);
        let world = &self.world;
        let result = step_player_physics(
            state,
            PlayerInputState {
                forward,
                strafe,
                jump: jump || auto_jumped,
                sneak,
                sprint: self.sprinting,
                yaw_deg: yaw,
                pitch_deg: pitch,
                start_elytra,
            },
            surface,
            &shapes,
            |x, y, z| Ok(world.fluid_cell_at(x, y, z)),
        )
        .ok()?;
        self.physics_state = result.state;
        self.last_collided_horizontal = result.collided_horizontal;
        Some(PlayerPose {
            feet: result.state.pos,
            yaw,
            pitch,
        })
    }

    /// Sync gameplay-side `VanillaOptions` (`auto_jump`, `simulation_distance`,
    /// `prioritize_chunk_updates`) from `UiSettings::vanilla`.
    pub fn set_vanilla_gameplay_options(
        &mut self,
        opts: &megu_ui::vanilla_options::VanillaOptions,
    ) {
        self.auto_jump = opts.auto_jump;
        self.simulation_distance = opts.simulation_distance.clamp(5, 32);
        self.prioritize_chunk_updates = opts.prioritize_chunk_updates.min(2);
    }

    /// Vanilla `LocalPlayer.updateAutoJump` heuristic: when `auto_jump` is
    /// enabled and the player is walking forward on dry ground (not sneaking
    /// or already jumping) into a 1-block solid obstacle with 2 blocks of
    /// passable headroom above both the obstacle and the player, return `true`.
    pub(in crate::live_session) fn try_auto_jump(
        &self,
        feet: [f64; 3],
        yaw_deg: f32,
        forward: f32,
        sneak: bool,
        jump: bool,
    ) -> bool {
        if !self.auto_jump
            || jump
            || sneak
            || forward <= 0.0
            || !self.physics_state.on_ground
            || self.physics_state.is_creative_flying
            || self.physics_state.in_water
            || self.physics_state.in_lava
            || self.no_physics()
        {
            return false;
        }
        let probe = relative_input(0.0, 1.0, 0.55, yaw_deg);
        let probe_x = (feet[0] + probe[0]).floor() as i32;
        let probe_z = (feet[2] + probe[2]).floor() as i32;
        let cur_x = feet[0].floor() as i32;
        let cur_z = feet[2].floor() as i32;
        if probe_x == cur_x && probe_z == cur_z {
            return false;
        }
        let foot_y = feet[1].floor() as i32;
        let is_solid = |x: i32, y: i32, z: i32| -> bool {
            let Some(st) = self.world.get_block_state(x, y, z) else {
                return false;
            };
            if st == 0 {
                return false;
            }
            let mut boxes = Vec::new();
            self.world
                .blocks
                .push_collision_aabbs(st, x, y, z, &mut boxes);
            !boxes.is_empty()
        };
        is_solid(probe_x, foot_y, probe_z)
            && !is_solid(probe_x, foot_y + 1, probe_z)
            && !is_solid(probe_x, foot_y + 2, probe_z)
            && !is_solid(cur_x, foot_y + 2, cur_z)
    }
}

/// One line per process when the local player's synced `generic.attack_speed`
/// row is missing: the charge bar then runs on vanilla's bare-handed registry
/// default, which is a missing data path and must not look like a real item
/// speed.
fn note_attack_speed_fallback() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static REPORTED: AtomicBool = AtomicBool::new(false);
    if REPORTED.swap(true, Ordering::Relaxed) {
        return;
    }
    eprintln!(
        "megu-client: the local player has no synced `{ATTACK_SPEED_ATTRIBUTE}` attribute, so the \
         attack indicator charges at the bare-handed {BARE_HAND_ATTACK_SPEED} attacks/second \
         until `update_attributes` arrives"
    );
}
