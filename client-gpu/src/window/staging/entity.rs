// SPDX-License-Identifier: LGPL-3.0-or-later
//! Entity staging: rigs, equipment, armour trims, overlays, shadows and held/item-frame meshes.

use super::*;
use super::super::*;

use megu_core::coords::CoordMap;

/// Live entity/BER mesh rebuild cadence — the server mutates tracked
/// entity state at 20 Hz, so faster rebuilds re-mesh identical poses.
pub(in crate::window) const LIVE_ENTITY_REFRESH: Duration = Duration::from_millis(50);

pub(in crate::window) fn sample_live_entity_light(live: &LiveSession, x: f32, y: f32, z: f32) -> (u8, u8) {
    live.sample_block_and_sky_light(x, y, z)
}

/// `true` for held items that render as a flat handheld sprite rather
/// than a blocky 3D item — mirrors the classification
/// `LiveSession::first_person_viewmodel` applies to the main hand.
pub(in crate::window) fn viewmodel_held_is_block(name: &str) -> bool {
    ![
        "sword", "pickaxe", "axe", "shovel", "hoe", "bow", "crossbow", "trident", "shield",
        "potion", "apple", "bread", "bucket", "elytra",
    ]
    .iter()
    .any(|kind| name.contains(kind))
}

/// `GameRenderer.renderLevel`'s main-hand gate: first person, not sleeping,
/// game mode not spectator and `!options.hideGui` (F1).
///
/// Vanilla reads the last term off `Minecraft.options.hideGui`, which `F1`
/// flips; Megu's equivalent is `HudState::hud_hidden`, so the HUD and the
/// hand are hidden by the same flag and can never disagree.
pub(in crate::window) fn first_person_hand_visible(
    first_person: bool,
    sleeping: bool,
    game_mode: i32,
    hud_hidden: bool,
) -> bool {
    first_person && !sleeping && game_mode != 3 && !hud_hidden
}

/// Build the left-hand first-person viewmodel snapshot. `main` is this
/// frame's main-hand snapshot; the offhand reuses its timing, bob and
/// equip fields but substitutes the slot-45 (`OFF_HAND`) item and only
/// animates when the session resolved the swing/use to the off hand —
/// `use_hand()`/`begin_item_use` already map an offhand shield to
/// `ShieldBlock`, so no separate blocking heuristic is needed here.
pub(in crate::window) fn offhand_first_person_viewmodel(
    main: &FirstPersonViewmodel,
    offhand_name: Option<String>,
    swing_hand: i32,
    item_use_hand: i32,
) -> FirstPersonViewmodel {
    let offhand_using = item_use_hand == LiveSession::OFF_HAND;
    FirstPersonViewmodel {
        visible: main.visible,
        held_item_name: offhand_name.clone(),
        held_color_rgb: main.held_color_rgb,
        is_block: offhand_name.as_deref().is_some_and(viewmodel_held_is_block),
        swing_progress: if swing_hand == LiveSession::OFF_HAND {
            main.swing_progress
        } else {
            0.0
        },
        use_ticks: if offhand_using { main.use_ticks } else { 0.0 },
        use_duration_ticks: if offhand_using {
            main.use_duration_ticks
        } else {
            0.0
        },
        using_kind: if offhand_using {
            main.using_kind
        } else {
            FirstPersonUseKind::None
        },
        // `Player.isScoping()` is player state, not hand state: it suppresses
        // both hands, so the off hand must inherit it rather than re-derive it
        // from its own (reset) use kind.
        scoping: main.scoping,
        walk_bob_x: main.walk_bob_x,
        walk_bob_y: main.walk_bob_y,
        equip_progress: main.equip_progress,
        main_hand_left: main.main_hand_left,
        skin_parts: main.skin_parts,
    }
}

/// One cached rig mesh, its pose fingerprint, and the worn-armor shell
/// selections the armor overlay lanes paint.
///
/// The shells are selected once per rig rebuild (they follow `armor_visible`,
/// already part of the pose key) instead of being filtered per frame, and they
/// are empty for an entity with no armor overlay.
pub(in crate::window) struct CachedEntityMesh {
    pub(in crate::window) key: u64,
    pub(in crate::window) mesh: ExtrudedMesh,
    /// Every worn shell for the additive `ARMOR_ENTITY_GLINT` lane, plus the
    /// per-model split the **lit** armor layers paint: vanilla's layer-1 sheet
    /// only ever covers the head/chest/feet model and the layer-2 sheet the
    /// leggings model.
    pub(in crate::window) armor_shells: crate::entity_overlay_pass::EntityArmorShells,
    /// The slime's `TRANSLUCENT_SHELL_TINT_INDEX` quads, split out at rig
    /// rebuild — `SlimeOuterLayer` (`gpa`) paints exactly these through
    /// `entity_translucent` while `mesh` keeps the opaque inner model.
    pub(in crate::window) translucent_shell: ExtrudedMesh,
}

/// One `entity_translucent` slime-shell fact: `(eid, origin, tint, packed
/// light, atlas window, overlay)`, staged so the lit pass can re-read the
/// shell mesh and stamp the entity's own `OverlayTexture` colour.
pub(in crate::window) type TranslucentShellRef = (i32, [f32; 3], [f32; 3], u32, [f32; 4], [f32; 4]);

/// Live entity + block-entity render cache: rig meshes keyed by entity
/// id + pose fingerprint, one canonical template per BER family, and the
/// throttle/staging bookkeeping that keeps uploads off the hot path.
pub(in crate::window) struct LiveEntityRenderCache {
    /// Pose-fingerprint-keyed rig meshes; rebuilt only when an entity's
    /// spec or pose actually changes. `CoordMap` mixes the `i32` entity id
    /// with a single multiply instead of SipHash — the per-frame retain and
    /// per-entity probe on these three tables are pure integer-key lookups.
    pub(in crate::window) entity_meshes: CoordMap<i32, CachedEntityMesh>,
    pub(in crate::window) entity_visuals:
        CoordMap<i32, (u64, crate::entity_appearance::EntityVisualLayers)>,
    pub(in crate::window) entity_interpolation: CoordMap<i32, EntityInterpolation>,
    pub(in crate::window) dynamic_ber_meshes:
        std::collections::HashMap<[i32; 3], (VanillaBerExtendedState, u64, ExtrudedMesh)>,
    pub(in crate::window) ber_animation_easing: std::collections::HashMap<[i32; 3], f32>,
    /// Per-block-entity Vanilla client animation state (chest/shulker open
    /// progress, enchanting-table book tick).
    pub(in crate::window) ber_vanilla_animations:
        std::collections::HashMap<[i32; 3], super::ber::BerVanillaAnimationEntry>,
    /// Canonical template per [`VanillaBerExtendedKind`] — the default states
    /// are per-kind constants, so every placed block entity of a family
    /// shares one mesh.
    pub(in crate::window) ber_meshes: [Option<ExtrudedMesh>; BER_KIND_SLOTS],
    /// Per-refresh scratch holding the converted live contact-shadow
    /// quads (`mesh`, folded rgb tint) so their `&ExtrudedMesh` borrows
    /// outlive the staging call — empty on the vanilla visual style.
    pub(in crate::window) contact_shadow_quads: Vec<(ExtrudedMesh, [f32; 3])>,
    /// Per-refresh scratch holding the converted vanilla
    /// `EntityRenderDispatcher.renderShadow` cell quads — same staging
    /// shape as [`Self::contact_shadow_quads`], owned by the Video
    /// `Entity Shadows` toggle instead of the `MeguNatural` style.
    pub(in crate::window) vanilla_shadow_quads: Vec<(ExtrudedMesh, [f32; 3])>,
    /// Entity ids the last refresh staged a rig for. Contact shadows are
    /// filtered to this set so an entity the render gate dropped cannot
    /// ground a shadow (nor consume one of the
    /// [`MAX_CONTACT_SHADOW_QUADS`] budget slots) with no rig above it.
    pub(in crate::window) staged_entity_ids: std::collections::HashSet<i32>,
    /// Entity ids this refresh staged as a foiled item stack
    /// (`item_stack_has_foil`). `ItemEntityRenderer` draws a foiled stack
    /// through `RenderType.entityGlint`, which is an additive, lightmap-free
    /// overlay lane and never an albedo tint — so the fact is carried here and
    /// staged as a glint overlay beside the item's own lit mesh.
    pub(in crate::window) foil_entity_ids: std::collections::HashSet<i32>,
    /// Dropped-item entity ids rendered via `WorldItemStageBuffers` this frame
    /// (so the untextured procedural drop slab is suppressed only when a real
    /// textured 3D block or item card actually staged).
    pub(in crate::window) textured_item_eids: std::collections::HashSet<i32>,
    /// Earliest next rebuild instant (20 Hz — the server tick cadence).
    pub(in crate::window) next_refresh: Option<Instant>,
    /// `true` while the renderer's entity/BER ring holds a non-empty
    /// upload — a fully empty world still clears the ring once.
    pub(in crate::window) staged: bool,
    /// Per-frame scratch holding this frame's flame billboards. The sheets
    /// face the camera, so they are re-baked every frame rather than cached
    /// with the pose-keyed rigs.
    pub(in crate::window) flame_meshes: Vec<ExtrudedMesh>,
    /// Set once the flame pass reported why it produced nothing, so a missing
    /// artifact or atlas sprite is visible in the log without flooding it.
    pub(in crate::window) flame_failure_reported: bool,
    /// Per-frame scratch holding this frame's entity auxiliary quads —
    /// lightning bolt sheets and end-crystal beams expanded into the
    /// particle billboard stream. Re-staged every frame beside the flame
    /// pass because the beam phase advances on the render clock.
    pub(in crate::window) entity_aux_quads: Vec<VanillaParticleQuad>,
    /// Per-frame scratch holding lightning-bolt [`EntityAuxQuad`]s for the
    /// `RenderType.lightning()` lane (`entity_fx_pass`). Same cadence and
    /// clock as `entity_aux_quads` — the bolt geometry is re-emitted per
    /// frame while the beam phase advances on the render clock.
    pub(in crate::window) entity_fx_quads: Vec<EntityAuxQuad>,
    /// Per-refresh scratch holding third-person held-item meshes for
    /// entities carrying `builtin/entity` items (shield, trident, bed,
    /// banner, conduit, decorated pot, shulker, skull), posed by
    /// `third_person_held_item_chain` in `stage_live_entity`.
    pub(in crate::window) held_item_meshes: Vec<(ExtrudedMesh, [f32; 3], (u8, u8))>,
    /// Lazily resolved `display.thirdperson_*` transforms for the items the
    /// held-item lane stages — the same `HeldItemModelIndex` the first-person
    /// viewmodel pass uses, kept here so entity staging resolves models
    /// without borrowing the renderer's pass.
    held_item_models: HeldItemModelIndex,
    /// `Arc<HudMap>` projections for the map ids item frames currently
    /// reference. The renderer's map-texture cache keys on `Arc` identity,
    /// so the snapshot must be reused across frames while the underlying
    /// [`megu_client::world::TrackedMap`] is unchanged — rebuilding it
    /// every frame would re-upload the 128×128 composed texture.
    pub(in crate::window) map_snapshots: std::collections::HashMap<i32, Arc<megu_ui::state::HudMap>>,
    /// Per-refresh facts for the `entity_translucent` slime shell lane:
    /// `(eid, origin, tint, packed light, atlas window, overlay)` for every
    /// staged entity whose rig emitted `TRANSLUCENT_SHELL_TINT_INDEX` quads.
    /// The per-frame lit pass re-reads the shell mesh from `entity_meshes` and
    /// stamps the entity's own `OverlayTexture` colour, because Vanilla forwards
    /// one `getOverlayCoords` word to every layer of one entity (`gpa` included).
    pub(in crate::window) translucent_shell_refs: Vec<TranslucentShellRef>,
    /// Vanilla `Entity.isCurrentlyGlowing()` ids inside [`Self::staged_entity_ids`],
    /// refreshed with the entity pass — the set the `entity_outline` chain is
    /// armed from.
    pub(in crate::window) glowing_entity_ids: Vec<i32>,
    /// Per-frame scratch: the glowing entities' silhouette triangles in
    /// framebuffer pixels. Kept here so a steady frame reuses one buffer.
    pub(in crate::window) outline_triangles: Vec<EntityOutlineTriangle>,
    /// Stained-glass shadow casters for the enhanced shadow-colour pass,
    /// rebuilt on the shadow cadence from the loaded chunk scene. Stays empty
    /// on every preset that does not opt in.
    pub(in crate::window) stained_casters: Vec<StainedCasterVertex>,
    /// Earliest next stained-caster rebuild (20 Hz, the server cadence).
    pub(in crate::window) next_stained_refresh: Option<Instant>,
    /// Registry names already reported as vanilla `NoopRenderer` entities —
    /// the skip is correct behaviour, but it is logged once per name so a
    /// misclassified id is never a silent absence.
    pub(in crate::window) noop_renderer_reported: std::collections::HashSet<&'static str>,
    /// Per-refresh staging scratch: the lit draw refs
    /// `(eid, origin, tint, packed light, overlay)` this refresh assembled.
    /// Taken and cleared by [`Self::refresh_live_entity_and_ber`] and put back
    /// at its end, so a steady world reuses one buffer instead of allocating a
    /// fresh `Vec` every refresh.
    pub(in crate::window) entity_refs: Vec<LiveEntityRef>,
    /// Per-refresh scratch: the static block-entity draw refs.
    pub(in crate::window) ber_refs: Vec<StaticBerRef>,
    /// Per-refresh scratch: the animated block-entity draw refs.
    pub(in crate::window) animated_ber_refs: Vec<AnimatedBerRef>,
    /// Per-refresh scratch: the per-quad `BerMaterialSlot` tables the refs
    /// index into. Owned here — not by the renderer — because the refs borrow
    /// slices of it for the duration of one staging call.
    pub(in crate::window) material_arena: Vec<Vec<crate::renderer::BerMaterialSlot>>,
    /// Cached white texel `(atlas revision, uv)` for untextured block models.
    pub(in crate::window) white_texel_uv: Option<(u64, [f32; 2])>,
}

impl Default for LiveEntityRenderCache {
    fn default() -> Self {
        Self {
            entity_meshes: CoordMap::default(),
            entity_visuals: CoordMap::default(),
            entity_interpolation: CoordMap::default(),
            dynamic_ber_meshes: std::collections::HashMap::new(),
            ber_animation_easing: std::collections::HashMap::new(),
            ber_vanilla_animations: std::collections::HashMap::new(),
            ber_meshes: std::array::from_fn(|_| None),
            contact_shadow_quads: Vec::new(),
            vanilla_shadow_quads: Vec::new(),
            staged_entity_ids: std::collections::HashSet::new(),
            foil_entity_ids: std::collections::HashSet::new(),
            textured_item_eids: std::collections::HashSet::new(),
            next_refresh: None,
            staged: false,
            flame_meshes: Vec::new(),
            flame_failure_reported: false,
            entity_aux_quads: Vec::new(),
            entity_fx_quads: Vec::new(),
            held_item_meshes: Vec::new(),
            held_item_models: HeldItemModelIndex::new(),
            map_snapshots: std::collections::HashMap::new(),
            translucent_shell_refs: Vec::new(),
            glowing_entity_ids: Vec::new(),
            outline_triangles: Vec::new(),
            stained_casters: Vec::new(),
            next_stained_refresh: None,
            noop_renderer_reported: std::collections::HashSet::new(),
            entity_refs: Vec::new(),
            ber_refs: Vec::new(),
            animated_ber_refs: Vec::new(),
            material_arena: Vec::new(),
            white_texel_uv: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(in crate::window) struct EntityInterpolation {
    pub(in crate::window) initialized: bool,
    /// First staging pass for this entity — seeds the dropped-item `age`
    /// (`Entity.tickCount`, which the wire never carries).
    pub(in crate::window) first_seen: Option<Instant>,
    /// First frame the entity reached `health <= 0.0` (Vanilla `LivingEntity.deathTime` clock).
    pub(in crate::window) death_start: Option<Instant>,
    pub(in crate::window) position: [f64; 3],
    pub(in crate::window) target_position: [f64; 3],
    pub(in crate::window) body_yaw: f32,
    pub(in crate::window) head_yaw: f32,
    pub(in crate::window) pitch: f32,
    pub(in crate::window) hurt_ticks: f32,
    pub(in crate::window) limb_swing: f32,
    pub(in crate::window) limb_swing_amount: f32,
    /// Integer `LivingEntity.hurtTime`/`deathTime` overlay clock.
    pub(in crate::window) overlay_ticks: megu_client_mesh::entity_rig_vanilla::EntityOverlayTicks,
    /// Client-simulated creeper `swell`/`oldSwell` pair.
    pub(in crate::window) creeper: megu_client_mesh::entity_rig_vanilla::CreeperSwellState,
    pub(in crate::window) creeper_initialized: bool,
}

/// Remote-entity pose smoothing rate in `1/s`. The previous implementation
/// blended a constant `0.5` per 20 Hz refresh; `ln(2) / 0.05 s` keeps that
/// exact feel while making the easing independent of the refresh cadence
/// and frame rate (`exp_decay_exact`).
pub(in crate::window) const ENTITY_SMOOTH_RATE: f64 = std::f64::consts::LN_2 / 0.05;

/// Smallest per-sample entity jump that can only be a server teleport.
///
/// Vanilla never eases a teleport: `ClientPacketListener.handleTeleportEntity`
/// calls `Entity.absMoveTo`, so the next frame draws the entity at its new
/// position, while an ordinary `ClientboundMoveEntityPacket` rides a three-tick
/// `lerpTo`. The render cache sees only the resolved position, so the delimiter
/// is the wire format itself: a move packet encodes its delta as `short * 4096`,
/// i.e. at most **8 blocks** per refresh — anything past that arrived as a
/// teleport and must snap instead of smearing a 30-block enderman jump across
/// the world over ~72 ms of easing.
pub(in crate::window) const ENTITY_TELEPORT_SNAP_BLOCKS: f64 = 8.0;

/// Fastest entity speed the smear model treats as plausible, in blocks/second.
/// A firework-boosted elytra tops out near 60 blocks/s, so a jump beyond
/// `dt * 64` cannot have been walked — it teleported. Scaling the threshold by
/// the frame step keeps a stalled frame (which legitimately covers a lot of
/// ground) from snapping.
pub(in crate::window) const ENTITY_MAX_PLAUSIBLE_BLOCKS_PER_SEC: f64 = 64.0;

/// `true` when the resolved-position delta since the last sample is a
/// teleport rather than motion the entity could have walked in `step` seconds.
pub(in crate::window) fn entity_jump_is_teleport(jump: f64, step: f64) -> bool {
    if !jump.is_finite() {
        return false;
    }
    let step = if step.is_finite() && step > 0.0 {
        step
    } else {
        0.0
    };
    jump > ENTITY_TELEPORT_SNAP_BLOCKS.max(ENTITY_MAX_PLAUSIBLE_BLOCKS_PER_SEC * step)
}

pub(in crate::window) fn interpolate_entity(
    cache: &mut LiveEntityRenderCache,
    eid: i32,
    target_position: [f64; 3],
    tracked: Option<&TrackedEntity>,
    dt: f32,
) -> EntityInterpolation {
    let sample = cache.entity_interpolation.entry(eid).or_default();
    let target_limb_swing_amount = tracked.map_or(0.0, |entity| {
        let speed = entity.vel[0].hypot(entity.vel[2]);
        if speed.is_finite() {
            (speed as f32 * 4.0).clamp(0.0, 1.0)
        } else {
            0.0
        }
    });
    let target = EntityInterpolation {
        initialized: true,
        first_seen: sample.first_seen,
        death_start: sample.death_start,
        position: target_position,
        target_position,
        body_yaw: tracked.map_or(0.0, |entity| entity.yaw_deg),
        head_yaw: tracked.map_or(0.0, |entity| entity.head_yaw_deg),
        pitch: tracked.map_or(0.0, |entity| entity.pitch_deg),
        hurt_ticks: tracked.map_or(0.0, |entity| f32::from(entity.hurt_ticks)),
        limb_swing: sample.limb_swing,
        limb_swing_amount: target_limb_swing_amount,
        overlay_ticks: sample.overlay_ticks,
        creeper: sample.creeper,
        creeper_initialized: sample.creeper_initialized,
    };
    if !sample.initialized {
        *sample = target;
    } else {
        // dt-independent exponential decay: the same curve for a 20 Hz
        // refresh, a 240 Hz frame, or a stalled frame that samples late.
        let step = if dt.is_finite() && dt > 0.0 {
            f64::from(dt.min(1.0))
        } else {
            0.0
        };
        let dx = target_position[0] - sample.target_position[0];
        let dz = target_position[2] - sample.target_position[2];
        let stride = dx.hypot(dz);
        sample.target_position = target_position;
        // A teleport is not locomotion: it must neither ease in nor advance the
        // walk cycle (`Entity.calculateEntityAnimation` measures a *tick*
        // delta, and `absMoveTo` zeroes the delta behind the jump).
        let jump = {
            let jump = std::array::from_fn::<_, 3, _>(|axis| {
                target.position[axis] - sample.position[axis]
            });
            (jump[0] * jump[0] + jump[1] * jump[1] + jump[2] * jump[2]).sqrt()
        };
        if entity_jump_is_teleport(jump, step) {
            sample.position = target.position;
            sample.body_yaw = target.body_yaw;
            sample.head_yaw = target.head_yaw;
            sample.pitch = target.pitch;
            sample.hurt_ticks = target.hurt_ticks;
            sample.limb_swing_amount = target.limb_swing_amount;
        } else {
            if stride.is_finite() {
                // Unbounded, like Vanilla `WalkAnimationState.position`: the
                // limb phase is `limbSwing * 0.6662F`, so wrapping here at
                // `TAU` folded a `TAU * 0.6662` (~120.5 deg) step into every
                // limb. `humanoid_setup_anim` wraps the multiplied phase.
                sample.limb_swing += stride as f32 * 4.0;
            }
            let amount = exp_decay_exact(0.0, 1.0, ENTITY_SMOOTH_RATE, step) as f32;
            for axis in 0..3 {
                sample.position[axis] = exp_decay_exact(
                    sample.position[axis],
                    target.position[axis],
                    ENTITY_SMOOTH_RATE,
                    step,
                );
            }
            sample.body_yaw = interpolate_angle(sample.body_yaw, target.body_yaw, amount);
            sample.head_yaw = interpolate_angle(sample.head_yaw, target.head_yaw, amount);
            sample.pitch += (target.pitch - sample.pitch) * amount;
            sample.hurt_ticks += (target.hurt_ticks - sample.hurt_ticks) * amount;
            sample.limb_swing_amount +=
                (target.limb_swing_amount - sample.limb_swing_amount) * amount;
        }
    }
    if sample.first_seen.is_none() {
        sample.first_seen = Some(Instant::now());
    }
    *sample
}

/// Clamp vanilla's `Options.entityDistanceScaling` into its legal `0.5..=5.0`
/// range (falling back to `1.0` for non-finite values).
pub(in crate::window) fn clamp_entity_distance_scaling(scaling: f64) -> f64 {
    if scaling.is_finite() {
        scaling.clamp(0.5, 5.0)
    } else {
        1.0
    }
}

/// Vanilla `EntityRenderDispatcher` distance + frustum gate with
/// `Options.entityDistanceScaling` (`0.5..=5.0`) applied to the distance radius
/// while keeping the frustum-plane test against the entity's true world AABB.
pub(in crate::window) fn entity_passes_scaled_render_gate(
    eye: [f64; 3],
    pos: [f64; 3],
    width: f32,
    height: f32,
    planes: &[[f32; 4]],
    distance_scaling: f64,
) -> bool {
    let scale = clamp_entity_distance_scaling(distance_scaling);
    let scaled_eye = [
        pos[0] + (eye[0] - pos[0]) / scale,
        pos[1] + (eye[1] - pos[1]) / scale,
        pos[2] + (eye[2] - pos[2]) / scale,
    ];
    entity_passes_render_gate(scaled_eye, pos, width, height, planes)
}

/// Pose for one live entity: relative head yaw from the tracked packet
/// state, hurt flash while `hurt_ticks` is hot, and the metadata-driven
/// body poses vanilla exposes (`sneak`/`swim`/`elytra`).
pub(in crate::window) fn live_entity_pose(
    live: &LiveSession,
    entity_id: i32,
    tracked: Option<&TrackedEntity>,
) -> EntityPose {
    let mut pose = EntityPose {
        // Vanilla `Mth.wrapDegrees(f2)` folds the head-vs-body delta into
        // `[-180, 180)` before `setupAnim`; without it a body yaw crossing the
        // 0/360 seam snaps the head a full turn.
        head_yaw_deg: tracked.map_or(0.0, |t| Mth::wrap_degrees_f32(t.head_yaw_deg - t.yaw_deg)),
        head_pitch_deg: tracked.map_or(0.0, |t| t.pitch_deg),
        hurt_flash: tracked.is_some_and(|t| t.hurt_ticks > 0),
        // Vanilla `Entity.isPassenger()`, which `LivingEntityRenderer.render`
        // assigns to `EntityModel.riding` before `setupAnim`.
        riding: live.world.entity_is_passenger(entity_id),
        ..EntityPose::default()
    };
    if let Some(meta) = live.entity_metadata.get(&entity_id) {
        // Vanilla pose ids: 1 fall-flying, 3 swimming, 5 sneaking; the
        // shared flags byte keeps the sneak/elytra bits too.
        pose.swimming = meta.pose == Some(3);
        pose.sneaking = meta.pose == Some(5) || meta.flags.is_some_and(|f| f & 0x02 != 0);
        pose.elytra_flying = meta.pose == Some(1) || meta.flags.is_some_and(|f| f & 0x80 != 0);
    }
    if Some(entity_id) == live.world.local_player_entity_id {
        // `LocalPlayer` pose facts the server never networks for its own
        // entity: sneak is the held shift, swim/glide the predicted pose,
        // the mount seat the session's ride binding, and item use the
        // predicted use state — none of it arrives through
        // `set_entity_data`/`set_passengers` for the player's own id.
        pose.sneaking |= live.is_sneaking();
        pose.swimming |= live.is_visually_swimming();
        pose.elytra_flying |= live.is_fall_flying();
        pose.riding |= live.riding_vehicle_id().is_some();
    }
    pose
}

/// World-space displacement one frame of `input` steers a ridden mount.
///
/// `MoveInput::strafe` is the window's right-positive lateral axis while
/// vanilla's `Entity.getInputVector` takes the left-positive `xxa`, so the
/// sign flips once here and the rotation comes from the kernel's single owner
/// — the same function the walking step funnels its input through. Deriving
/// the rotation locally with the unflipped value steered `D` to the left.
pub(in crate::window) fn mount_move_delta(input: MoveInput, yaw_deg: f32, speed: f64) -> [f64; 3] {
    let vector =
        megu_kernel::player_physics::relative_input(-input.strafe, input.forward, 1.0, yaw_deg);
    [vector[0] * speed, 0.0, vector[2] * speed]
}

/// Vanilla fox entity type id — the only rig with a held mouth slot.
pub(in crate::window) const FOX_ENTITY_TYPE_ID: u16 = 42;

/// Vanilla dropped-item entity type id (`minecraft:item`, protocol 767).
pub(in crate::window) const ITEM_ENTITY_TYPE_ID: u16 = 58;

/// Canonical 1.21.1 `EntityType` ids for the entities whose vanilla
/// renderers emit `EntityAuxQuad` geometry (`entity_aux_visuals`).
pub(in crate::window) const END_CRYSTAL_ENTITY_TYPE_ID: u16 = 30;

pub(in crate::window) const LIGHTNING_BOLT_ENTITY_TYPE_ID: u16 = 64;

/// `minecraft:guardian` / `minecraft:elder_guardian` — both render through
/// `gkx` (`GuardianRenderer` / `ElderGuardianRenderer` extends it), so the
/// `entity_cutout_no_cull` beam applies to either.
pub(in crate::window) const GUARDIAN_ENTITY_TYPE_ID: u16 = 50;

pub(in crate::window) const ELDER_GUARDIAN_ENTITY_TYPE_ID: u16 = 29;

/// Vanilla `ItemEntity.<init>`: `random.nextFloat() * 2PI` from the entity's
/// own random source, which the server never sends. The golden-ratio walk
/// stands in for it — stable per entity id, uniform over `[0, 2PI)`, and
/// distinct per dropped stack, so two drops of one item no longer bob in
/// lockstep.
pub(in crate::window) fn dropped_item_bob_off(eid: i32) -> f32 {
    let phase = (f64::from(eid as u32) * 0.618_033_988_749_895).fract() as f32;
    phase * std::f32::consts::TAU
}

/// Vanilla shared-flags bit 0 (`Entity.isOnFire`) from the latest
/// `set_entity_data` for `eid`.
pub(in crate::window) fn live_entity_on_fire(live: &LiveSession, eid: i32) -> bool {
    live.entity_metadata
        .get(&eid)
        .and_then(|meta| meta.flags)
        .is_some_and(|flags| flags & 0x01 != 0)
}

/// Vanilla `EntityRenderer.getPackedLightCoords`: one packed light per entity,
/// sampled at `BlockPos.containing(getLightProbePosition(partial))` —
/// `Entity.getLightProbePosition` is `getEyePosition`, so the probe is the eye
/// and not any quad of the model. `Entity.getBlockLightLevel` short-circuits
/// to `15` while `isOnFire()`, which is why a burning mob stays fully lit
/// inside unlit terrain.
pub(in crate::window) fn entity_packed_light(live: &LiveSession, eid: i32, feet: [f32; 3], on_fire: bool) -> (u8, u8) {
    // `Entity.getLightProbePosition` is `getEyePosition`; for the local
    // player `WorldState::entity_eye_height` has no row (the render
    // mirror is session-side), so the session's pose-dependent eye
    // height owns the probe — sneaking samples at 1.27, not 1.62.
    let eye_height = if Some(eid) == live.world.local_player_entity_id {
        live.local_eye_height()
    } else {
        live.world.entity_eye_height(eid).unwrap_or(1.62)
    };
    let eye = feet[1] + eye_height;
    let (block, sky) = sample_live_entity_light(live, feet[0], eye, feet[2]);
    (if on_fire { 15 } else { block }, sky)
}

/// Fingerprint of `(spec, pose, held mouth item)` so rig meshes rebuild
/// only on real change — floats quantize to 1/64 to keep jitter from
/// thrashing the cache, and the item id joins so the fox's mouth prism
/// follows pick-up/drop without waiting on a pose delta.
pub(in crate::window) fn entity_pose_key(spec: EntityRigSpec, pose: &EntityPose, held_item_id: Option<i32>) -> u64 {
    // Word-wise FNV-1a step (`hash ^= word; hash *= prime`) — not the
    // byte-wise `Fnv1a64` stream, kept bit-identical to the historical
    // digest; only the offset basis and prime come from `megu_core`.
    let mut hash = FNV1A64_OFFSET_BASIS;
    let mut mix = |value: u64| {
        hash ^= value;
        hash = hash.wrapping_mul(FNV1A64_PRIME);
    };
    mix(u64::from(spec.entity_type_id));
    for v in [
        pose.limb_swing,
        pose.limb_swing_amount,
        pose.head_yaw_deg,
        pose.head_pitch_deg,
        pose.swing_progress,
        pose.fall_fly_ticks,
        pose.swim_amount,
    ] {
        mix((f64::from(v) * 64.0).round() as i64 as u64);
    }
    // `age_ticks` advances continuously at 20 Hz; quantize to whole ticks (50 ms)
    // instead of 1/64 tick (0.78 ms) so unchanged entities do not thrash the mesh
    // cache every frame while idle animations still step at Vanilla's 20 Hz cadence.
    mix(f64::from(pose.age_ticks).floor() as i64 as u64);
    mix(u64::from(pose.sneaking)
        | u64::from(pose.swimming) << 1
        | u64::from(pose.elytra_flying) << 2
        | u64::from(pose.hurt_flash) << 3
        | u64::from(pose.baby) << 4
        | u64::from(pose.enable_skin_3d_layers) << 5
        | u64::from(pose.riding) << 6
        | u64::from(pose.slim_arms) << 7);
    mix((held_item_id.map_or(0, |id| i64::from(id) + 1)) as u64);
    hash
}

/// Vanilla `LivingEntity.getAttackAnim(partial)`, reconstructed from the
/// `animate` packet's countdown.
///
/// `updateSwingTime` counts `swingTime` up from `0` over
/// `getCurrentSwingDuration()` ticks and leaves `attackAnim = swingTime /
/// duration` for the renderer. The tracked map stores the *remaining* ticks
/// instead, so the progress is its complement. Only the arm-swing ids (0 main
/// hand, 3 off hand) advance `attackAnim`: a critical-hit or magic animation
/// shares the countdown slot but must not move the arms.
pub(in crate::window) fn entity_swing_progress(tracked: Option<&TrackedEntity>, remaining_ticks: u8) -> f32 {
    let swinging = matches!(
        tracked.and_then(|entity| entity.last_animation),
        Some(0) | Some(3)
    );
    let duration = f32::from(megu_client::world::ARM_SWING_TICKS);
    if !swinging || remaining_ticks == 0 {
        return 0.0;
    }
    let elapsed = duration - f32::from(remaining_ticks.min(megu_client::world::ARM_SWING_TICKS));
    elapsed / duration
}

/// Resolve whether a player UUID uses slim (3 px) arms: prefers the
/// downloaded/selected skin's `slim` flag when present, falling back to
/// vanilla's UUID-parity default.
pub(in crate::window) fn resolve_player_slim_arms(
    uuid: [u8; 16],
    player_skins: Option<&crate::player_skins::PlayerSkinCache>,
) -> bool {
    if let Some(cache) = player_skins {
        match cache.skin_model_override(uuid) {
            crate::player_skins::SkinModelOverride::Wide => return false,
            crate::player_skins::SkinModelOverride::Slim => return true,
            crate::player_skins::SkinModelOverride::Auto => {}
        }
        if let Some(skin) = cache.get_skin(uuid) {
            return skin.slim;
        }
    }
    default_skin_for_uuid(uuid).1
}

pub(in crate::window) fn entity_rig_pose_with_skins(
    live: &LiveSession,
    eid: i32,
    tracked: Option<&TrackedEntity>,
    player_skins: Option<&crate::player_skins::PlayerSkinCache>,
) -> EntityRigPose {
    let mut pose = EntityRigPose::from(live_entity_pose(live, eid, tracked));
    // `HumanoidArmorLayer.setPartVisibility` / `ElytraLayer.render` equipment
    // facts: the four armor wire slots decoded in the session, through the
    // same `EntityEquipmentSlots` projection the appearance query uses.
    let equipment = live_entity_equipment(live, eid);
    pose.armor_slots = equipment.armor_slot_mask();
    pose.elytra_equipped = equipment.chest_slot_has_elytra();
    // `HumanoidArmorLayer.renderTrim` (`gol`): one trim shell per worn piece
    // whose stack carries the `minecraft:trim` component. The decoded component
    // is the whole predicate — the same `armor_trim_for` the appearance query
    // reads — so a rig never grows a shell the resolver has no sprite for, and
    // the pattern/material registry ids resolve downstream.
    let trims = live_entity_armor_trims(live, eid);
    let trim = |trim: Option<ArmorTrim>, slot_bit: u8| u8::from(trim.is_some()) * slot_bit;
    pose.armor_trim_slots = trim(trims.head, ARMOR_SLOT_HEAD)
        | trim(trims.chest, ARMOR_SLOT_CHEST)
        | trim(trims.legs, ARMOR_SLOT_LEGS)
        | trim(trims.feet, ARMOR_SLOT_FEET);
    // `PlayerModel(boolean slim)` arm selection: prefers the resolved skin's
    // `slim` flag when cached, falling back to `default_skin_for_uuid` parity.
    // Only `EntityRigSpec::is_player` rigs consume the flag.
    pose.base.slim_arms =
        tracked.is_some_and(|entity| resolve_player_slim_arms(entity.uuid, player_skins));
    // `PlayerRenderer.setModelProperties` (`gpo` 79-100): for the local
    // player the announced `client_information` options own the
    // `PlayerModelPart` mask and the main hand — the same facts the
    // first-person viewmodel already reads. Remote players keep the
    // all-parts default until their synced entity data is decoded.
    if Some(eid) == live.world.local_player_entity_id {
        let options = live.client_information_options();
        pose.player_parts_mask = options.skin_parts;
        pose.main_hand_left = options.main_hand == 0;
    }
    // `PlayerModel.createMesh` (`fwp` 268-380) builds the six
    // second-layer boxes for every player unconditionally —
    // `PlayerRenderer.setModelProperties` (`gpo` 79-100) hides each one
    // per `PlayerModelPart`, which `player_parts_mask` already carries.
    // `EntityRigSpec::is_player` owns the fact: remote rows resolve
    // through `entity_rigs`, and the local mirror is a player by
    // construction (`local_player_render_entry` classifies
    // `PLAYER_ENTITY_TYPE_ID`). Non-player rigs keep the flag off —
    // their inflated shell is the stylized overlay, not a vanilla layer.
    pose.base.enable_skin_3d_layers = match live.entity_rig(eid) {
        Some(spec) => spec.is_player,
        None => Some(eid) == live.world.local_player_entity_id,
    };
    // `LivingEntity.fallFlyTicks` / `Entity.getSwimAmount` are client-ticked
    // reconstruction in the session's 20 Hz accumulator.
    pose.base.fall_fly_ticks = live.entity_fall_fly_ticks(eid);
    pose.base.swim_amount = live.entity_swim_amount(eid);
    let Some(visual) = live.world.entity_visual_state(eid) else {
        if Some(eid) == live.world.local_player_entity_id {
            local_player_rig_pose_tail(live, tracked, &mut pose);
        }
        return pose;
    };
    if Some(eid) != live.world.local_player_entity_id {
        pose.player_parts_mask = visual.skin_layers_mask;
        pose.main_hand_left = !visual.main_hand_right;
    }
    pose.base.baby = visual.is_baby;
    pose.base.sneaking |= visual.crouching;
    pose.base.swimming |= visual.swimming;
    pose.sitting = visual.pose == Some(10);
    pose.sleeping = visual.pose == Some(2);
    if pose.sleeping {
        pose.base.bed_facing = live_entity_bed_direction(live, eid);
    }
    pose.base.block_state = live.entity_rig(eid)
        .and_then(|spec| live_entity_block_state_id(live, spec.name, tracked, Some(&visual)))
        .and_then(|id| i32::try_from(id).ok());
    pose.primed_partial = live.tick_partial();
    pose.wither_armored = visual.wither_invul_ticks.is_some_and(|ticks| ticks > 0)
        || visual.health.is_some_and(|health| health < 150.0);
    pose.carried_block = visual.enderman_carried_block.is_some_and(|block| block > 0);
    pose.open_amount = visual
        .shulker_peek
        .map_or(0.0, |peek| f32::from(peek) / 100.0);
    pose.swell_amount = visual
        .creeper_state
        .map_or(0.0, |state| (state.max(0) as f32 / 2.0).clamp(0.0, 1.0));
    pose.primed_fuse = visual.tnt_fuse;
    pose.base.swing_progress = entity_swing_progress(tracked, visual.swing_ticks);
    // `LivingEntity.itemInHand`/`offhandItem`: the authoritative fact is the
    // decoded stack `set_equipment` last wrote for the slot, not the
    // `equipment_slots` seen-mask — that mask only ever gains bits, so a
    // dropped or unequipped item would leave a phantom held-item prism.
    pose.main_hand_item = live
        .entity_equipment_stack(eid, EQUIPMENT_SLOT_MAIN_HAND)
        .is_some_and(|stack| stack.item_id > 0 && stack.count > 0);
    pose.offhand_item = live
        .entity_equipment_stack(eid, EQUIPMENT_SLOT_OFF_HAND)
        .is_some_and(|stack| stack.item_id > 0 && stack.count > 0);
    pose.using_item = tracked.is_some_and(|entity| entity.last_animation == Some(0));
    pose
}

/// Serialized `DyeColor` name for one ordinal, from `megu_client::visual_facts`.
/// An absent artifact answers `""`, which no dyed sheet resolves to, so the
/// caller drops the sheet instead of drawing another dye's sheet.
pub(in crate::window) fn vanilla_dye_color_name(color: u8) -> &'static str {
    visual_facts::active()
        .and_then(|facts| facts.dye_name(color.min(15)))
        .unwrap_or("")
}

pub(in crate::window) fn vanilla_villager_biome_name(index: i32) -> Option<&'static str> {
    [
        "desert", "jungle", "plains", "savanna", "snow", "swamp", "taiga",
    ]
    .get(usize::try_from(index).ok()?)
    .copied()
}

pub(in crate::window) fn vanilla_villager_profession_name(index: i32) -> Option<&'static str> {
    [
        "none",
        "armorer",
        "butcher",
        "cartographer",
        "cleric",
        "farmer",
        "fisherman",
        "fletcher",
        "leatherworker",
        "librarian",
        "mason",
        "nitwit",
        "shepherd",
        "toolsmith",
        "weaponsmith",
    ]
    .get(usize::try_from(index).ok()?)
    .copied()
}

// Serialized mob-variant names come from `mob_variants` in
// `assets/vanilla_world_facts_1211.json` — the extractor's registration-order
// tables for the `wolf_variant`/`cat_variant`/`frog_variant` registries and
// the `Boat.Type`/`Fox.Type`/`Axolotl.Variant`/`Parrot.Variant`/
// `Rabbit.Variant`/`Horse.Variant`/`FrogVariant` enums. `chest_boat` shares
// the boat table.
pub(in crate::window) fn vanilla_mob_variant_name(entity: &str, id: i32) -> Option<&'static str> {
    let kind = if entity == "chest_boat" {
        "boat"
    } else {
        entity
    };
    world_facts::active()?.mob_variant_name(kind, id)
}

/// Horse-variant marking name for one horse-variant high byte (`chk.t()`);
/// `NONE` (id 0) has no overlay sheet, so it resolves to `None`.
///
/// `vanilla_world_facts_1211.json` carries no horse-marking table (the
/// markings are a second enum the extractor does not yet cover), so this
/// four-entry ordinal list stays until that extractor slice lands.
pub(in crate::window) fn vanilla_horse_marking_name(id: i32) -> Option<&'static str> {
    ["white", "whitefield", "whitedots", "blackdots"]
        .get(usize::try_from(id).ok()?.checked_sub(1)?)
        .copied()
}

/// Horse-armor material name for a `*_horse_armor` item id, or `None` for
/// any other stack — the armor slot only ever holds the four vanilla
/// materials, so the suffix strip is the whole lookup.
pub(in crate::window) fn horse_armor_material(item_name: &str) -> Option<&'static str> {
    let name = item_name.rsplit(':').next().unwrap_or(item_name);
    match name.strip_suffix("_horse_armor")? {
        "leather" => Some("leather"),
        "iron" => Some("iron"),
        "gold" => Some("gold"),
        "diamond" => Some("diamond"),
        _ => None,
    }
}

/// [`EntityEquipmentSlots`] in the armor pass order `HumanoidArmorLayer` walks.
///
/// The one projection both the rig pose and the appearance query consume, so
/// the shell mask, the armor sheets and the trim overlays can never disagree
/// about which pieces are worn.
pub(in crate::window) fn live_entity_equipment(live: &LiveSession, eid: i32) -> EntityEquipmentSlots {
    let slot = |wire: u8| {
        live.entity_equipment_stack(eid, wire)
            .and_then(equipment_item_for)
    };
    EntityEquipmentSlots {
        head: slot(EQUIPMENT_SLOT_HEAD),
        chest: slot(EQUIPMENT_SLOT_CHEST),
        legs: slot(EQUIPMENT_SLOT_LEGS),
        feet: slot(EQUIPMENT_SLOT_FEET),
    }
}

/// Worn `minecraft:trim` facts per armor slot — `HumanoidArmorLayer.renderTrim`'s
/// own predicate, one per piece.
pub(in crate::window) fn live_entity_armor_trims(live: &LiveSession, eid: i32) -> EntityArmorTrims {
    let trim = |wire: u8| {
        live.entity_equipment_stack(eid, wire)
            .and_then(armor_trim_for)
    };
    EntityArmorTrims {
        head: trim(EQUIPMENT_SLOT_HEAD),
        chest: trim(EQUIPMENT_SLOT_CHEST),
        legs: trim(EQUIPMENT_SLOT_LEGS),
        feet: trim(EQUIPMENT_SLOT_FEET),
    }
}

/// One worn stack as the armor appearance pass reads it.
///
/// The decoded components stay in [`LiveSession`]; this converts the four
/// vanilla armor slots into the facts `HumanoidArmorLayer.render` needs —
/// `ItemStack.hasFoil()` for the glint pass and `minecraft:dyed_color` for the
/// tint — so the renderer never re-parses an item id for them.
pub(in crate::window) fn equipment_item_for(stack: &ItemStackComponents) -> Option<EquipmentItem> {
    if stack.item_id <= 0 || stack.count <= 0 {
        return None;
    }
    Some(EquipmentItem {
        item_name: crate::recipe_ingest::item_name_for_id(stack.item_id as u32),
        tint: crate::live_session::item_stack_dyed_tint(stack),
        glint: crate::live_session::item_stack_has_foil(stack),
    })
}

/// The `minecraft:trim` fact of one equipment stack, or `None` when the stack
/// carries no trim component.
///
/// `HumanoidArmorLayer.renderTrim` is gated on `ArmorTrim.getTrim(...)`, so the
/// component's *presence* is the pass's own predicate — and the two registry
/// ids inside it name the pattern and the material. A prototype-level removal
/// (`removed`) with no re-add leaves the piece untrimmed, exactly like the
/// vanilla patch application.
pub(in crate::window) fn armor_trim_for(stack: &ItemStackComponents) -> Option<ArmorTrim> {
    if stack.removed.contains(&COMPONENT_TRIM) {
        return None;
    }
    let patch = stack
        .added
        .iter()
        .find(|patch| patch.type_id == COMPONENT_TRIM)?;
    decode_armor_trim(&patch.data)
}

/// `ArmorTrim.STREAM_CODEC`'s payload: a `TrimMaterial` holder, a `TrimPattern`
/// holder, then `show_in_tooltip`.
///
/// A holder is `VarInt id + 1` for a synced registry entry
/// (`RegistryFriendlyByteBuf.writeId`), or `VarInt 0` followed by the inline
/// definition. Only the registry form is decoded: an inline `TrimMaterial`
/// carries a `Component` description whose NBT walker this crate does not have,
/// and skipping it wrongly would desync the pattern holder behind it. An inline
/// holder therefore answers `None` — the piece keeps its armor and renders no
/// trim overlay, which is the observable soft skip rather than a guessed
/// sprite. (Vanilla servers send registry ids; the inline form only appears when
/// the two sides' `trim_material`/`trim_pattern` registries disagree, in which
/// case this client has no catalog entry for the value either.)
pub(in crate::window) fn decode_armor_trim(data: &[u8]) -> Option<ArmorTrim> {
    let mut offset = 0usize;
    let material = decode_trim_holder(data, &mut offset)?;
    let pattern = decode_trim_holder(data, &mut offset)?;
    Some(ArmorTrim { material, pattern })
}

pub(in crate::window) fn decode_trim_holder(data: &[u8], offset: &mut usize) -> Option<i32> {
    let (raw, read) = megu_core::varint::read_varint_i32(data.get(*offset..)?).ok()?;
    *offset = offset.checked_add(read)?;
    // `0` is the inline form; a registry id N >= 0 is written as N + 1.
    if raw <= 0 {
        return None;
    }
    Some(raw - 1)
}

/// Vanilla equipment wire slots, in `ClientboundSetEquipmentPacket` order.
pub(in crate::window) const EQUIPMENT_SLOT_MAIN_HAND: u8 = 0;

pub(in crate::window) const EQUIPMENT_SLOT_OFF_HAND: u8 = 1;

pub(in crate::window) const EQUIPMENT_SLOT_HEAD: u8 = 5;

pub(in crate::window) const EQUIPMENT_SLOT_CHEST: u8 = 4;

pub(in crate::window) const EQUIPMENT_SLOT_LEGS: u8 = 3;

pub(in crate::window) const EQUIPMENT_SLOT_FEET: u8 = 2;

/// `EquipmentSlot.BODY` — where `AbstractHorse` keeps its armor stack.
pub(in crate::window) const EQUIPMENT_SLOT_BODY: u8 = 6;

/// `minecraft:painting_variant` registry id from the entity's decoded
/// metadata — scanned by value rather than index, because the painting's
/// synched-data index is entity-class state the session does not otherwise
/// project.
pub(in crate::window) fn live_painting_variant_id(live: &LiveSession, eid: i32) -> Option<i32> {
    live.world
        .entity_metadata
        .get(&eid)?
        .iter()
        .find_map(|entry| match &entry.value {
            megu_client::protocol::DecodedEntityMetadataValue::PaintingVariant(id) => Some(*id),
            _ => None,
        })
}

pub(in crate::window) fn entity_appearance_query<'a>(
    live: &LiveSession,
    eid: i32,
    spec: EntityRigSpec,
    tracked: Option<&TrackedEntity>,
    appearance: Option<&'a RuntimeEntityAppearanceAtlas>,
) -> EntityAppearanceQuery<'a> {
    let visual = live.world.entity_visual_state(eid);
    let villager = visual.as_ref().and_then(|state| state.villager_data);
    let entity_path = spec.name.rsplit(':').next().unwrap_or(spec.name);
    // `Horse.DATA_ID_TYPE_VARIANT` packs coat and markings into one `Int`:
    // low byte `chr` color, bits 8..=15 `chm` marking (`chk.a(chr, chm)`).
    let (variant, marking) = if entity_path == "horse" {
        visual
            .as_ref()
            .and_then(|state| state.horse_variant)
            .map(|packed| {
                (
                    // `chr` coat color: the `Horse.Variant` enum ordinal is
                    // the `mob_variants.horse` registration order.
                    world_facts::active()
                        .and_then(|facts| facts.mob_variant_name("horse", packed & 0xff)),
                    vanilla_horse_marking_name((packed >> 8) & 0xff),
                )
            })
            .unwrap_or((None, None))
    } else {
        (
            visual
                .as_ref()
                .and_then(|state| state.mob_variant)
                .and_then(|id| vanilla_mob_variant_name(entity_path, id)),
            None,
        )
    };
    // `Painting`'s variant metadata is a `minecraft:painting_variant`
    // registry id; the resolver maps it to the variant's `asset_id`, and
    // `variant_base_key` turns that into `textures/painting/<asset>.png`.
    // Without the atlas (or an unknown id) the entity's registered base
    // texture (`painting/kebab.png`) stays.
    let variant: Option<&'a str> = if entity_path == "painting" {
        live_painting_variant_id(live, eid)
            .and_then(|id| appearance.and_then(|atlas| atlas.painting_variant_name(id)))
            .or(variant)
    } else {
        variant
    };
    let horse_armor = if entity_path == "horse" {
        live.entity_equipment_stack(eid, EQUIPMENT_SLOT_BODY)
            .filter(|stack| stack.item_id > 0 && stack.count > 0)
            .and_then(|stack| {
                horse_armor_material(&crate::recipe_ingest::item_name_for_id(
                    stack.item_id as u32,
                ))
            })
    } else {
        None
    };
    EntityAppearanceQuery {
        entity_type_id: Some(spec.entity_type_id),
        entity_name: Some(spec.name),
        uuid: tracked.map(|entity| entity.uuid),
        color: visual
            .as_ref()
            .and_then(|state| state.sheep_color)
            .map(vanilla_dye_color_name),
        sheared: visual
            .as_ref()
            .and_then(|state| state.sheep_sheared)
            .unwrap_or(false),
        powered: visual
            .as_ref()
            .and_then(|state| state.creeper_charged)
            .unwrap_or(false),
        angry: visual
            .as_ref()
            .and_then(|state| state.warden_anger)
            .is_some_and(|anger| anger > 0),
        villager_biome: villager.and_then(|(biome, _, _)| vanilla_villager_biome_name(biome)),
        villager_profession: villager
            .and_then(|(_, profession, _)| vanilla_villager_profession_name(profession)),
        villager_level: villager
            .map(|(_, _, level)| u8::try_from(level.clamp(0, 5)).unwrap_or(0))
            .unwrap_or(0),
        variant,
        // String-serialized variants bypass the `mob_variants` facts table:
        // `MushroomCow.DATA_TYPE` ships the `MushroomType` name on the wire
        // and `variant_base_key` maps it to the renderer's texture pair.
        variant_text: visual
            .as_ref()
            .and_then(|state| state.mob_variant_text.clone()),
        // `TropicalFish.DATA_VARIANT` (`cge.d`, Int slot 17): the packed word
        // `resolve_entity` decodes into base sheet, body dye and pattern
        // layer for `tropical_fish` only.
        tropical_fish_variant: visual
            .as_ref()
            .and_then(|state| state.tropical_fish_variant),
        marking,
        horse_armor,
        collar_color: visual
            .as_ref()
            .and_then(|state| state.collar_color)
            .and_then(|color| u8::try_from(color).ok())
            .map(vanilla_dye_color_name),
        tame: visual
            .as_ref()
            .and_then(|state| state.tame)
            .unwrap_or(false),
        equipment: live_entity_equipment(live, eid),
        // `HumanoidArmorLayer.renderTrim`'s `minecraft:trim` facts, decoded from
        // the same equipment stacks the sheets above come from.
        armor_trims: live_entity_armor_trims(live, eid),
    }
}

pub(in crate::window) fn entity_appearance_cache_key(
    live: &LiveSession,
    eid: i32,
    spec: EntityRigSpec,
    tracked: Option<&TrackedEntity>,
    revision: u64,
) -> u64 {
    let mut hash = FNV1A64_OFFSET_BASIS;
    let mut mix = |value: u64| {
        hash ^= value;
        hash = hash.wrapping_mul(FNV1A64_PRIME);
    };
    mix(revision);
    mix(u64::from(spec.entity_type_id));
    if let Some(uuid) = tracked.map(|entity| entity.uuid) {
        for byte in uuid {
            mix(u64::from(byte));
        }
    }
    if let Some(visual) = live.world.entity_visual_state(eid) {
        mix(u64::from(visual.sheep_color.unwrap_or(255)));
        mix(u64::from(visual.sheep_sheared.unwrap_or(false)));
        mix(u64::from(visual.creeper_charged.unwrap_or(false)));
        if let Some((biome, profession, level)) = visual.villager_data {
            mix((biome as u64) << 32 | (profession as u64) << 8 | level as u64);
        }
        mix(visual.warden_anger.unwrap_or(0).max(0) as u64);
        mix(visual.mob_variant.unwrap_or(-1).max(-1) as u64);
        mix(visual.tropical_fish_variant.unwrap_or(-1).max(-1) as u64);
        mix(visual.horse_variant.unwrap_or(-1).max(-1) as u64);
        mix(live_painting_variant_id(live, eid).unwrap_or(-1).max(-1) as u64);
        mix(visual.collar_color.unwrap_or(-1).max(-1) as u64);
        mix(u64::from(visual.tame.unwrap_or(false)));
        if let Some(text) = visual.mob_variant_text.as_deref() {
            for byte in text.bytes() {
                mix(u64::from(byte));
            }
            mix(0xff);
        }
    }
    if let Some(tracked) = tracked {
        mix(u64::from(tracked.equipment_slots));
    }
    mix(live.entity_mainhand_item_id(eid).unwrap_or(0).max(0) as u64);
    // Worn armor reaches the resolver now, so the cache key has to carry it:
    // a chestplate swap, a dye change or a new foil must re-resolve instead of
    // keeping the previous layer stack.
    for wire in [
        EQUIPMENT_SLOT_HEAD,
        EQUIPMENT_SLOT_CHEST,
        EQUIPMENT_SLOT_LEGS,
        EQUIPMENT_SLOT_FEET,
        EQUIPMENT_SLOT_BODY,
    ] {
        let Some(stack) = live.entity_equipment_stack(eid, wire) else {
            mix(0);
            continue;
        };
        mix(stack.item_id.max(0) as u64);
        mix(stack.count.max(0) as u64);
        for patch in &stack.added {
            mix(patch.type_id.max(0) as u64);
            for byte in &patch.data {
                mix(u64::from(*byte));
            }
        }
        for removed in &stack.removed {
            mix((*removed).max(0) as u64);
        }
    }
    hash
}

pub(in crate::window) fn extended_entity_pose_key(mut key: u64, pose: &EntityRigPose) -> u64 {
    for value in [pose.open_amount, pose.swell_amount] {
        key ^= (f64::from(value) * 64.0).round() as i64 as u64;
        key = key.wrapping_mul(FNV1A64_PRIME);
    }
    // `TntRenderer`'s swell and white pulse are both functions of the fuse, so
    // a fuse change must rebuild the rig even when nothing else moved.
    key ^= pose
        .primed_fuse
        .map_or(0, |fuse| i64::from(fuse) as u64 + 1);
    key = key.wrapping_mul(FNV1A64_PRIME);
    key ^= (f64::from(pose.primed_partial) * 64.0).round() as i64 as u64;
    key = key.wrapping_mul(FNV1A64_PRIME);
    key ^= pose
        .base
        .block_state
        .map_or(0, |state| i64::from(state) as u64 + 1);
    key = key.wrapping_mul(FNV1A64_PRIME);
    key ^= match pose.base.bed_facing {
        Some(megu_client_mesh::entity_rig_vanilla::BedDirection::North) => 1,
        Some(megu_client_mesh::entity_rig_vanilla::BedDirection::South) => 2,
        Some(megu_client_mesh::entity_rig_vanilla::BedDirection::East) => 3,
        Some(megu_client_mesh::entity_rig_vanilla::BedDirection::West) => 4,
        None => 0,
    };
    key = key.wrapping_mul(FNV1A64_PRIME);
    let flags = u64::from(pose.sitting)
        | u64::from(pose.sleeping) << 1
        | u64::from(pose.spellcasting) << 2
        | u64::from(pose.using_item) << 3
        | u64::from(pose.armor_visible) << 4
        | u64::from(pose.main_hand_item) << 5
        | u64::from(pose.offhand_item) << 6
        | u64::from(pose.carried_block) << 7
        | u64::from(pose.wither_armored) << 8
        | u64::from(pose.rolled_up) << 9
        | u64::from(pose.screaming) << 10;
    // `HumanoidArmorLayer.setPartVisibility`'s exact slot mask and
    // `ElytraLayer.render`'s chest-slot predicate change the emitted shell
    // set, so they join the fingerprint like the other rig-level bits.
    let equipment = u64::from(pose.armor_slots) | u64::from(pose.elytra_equipped) << 8;
    // `CapeLayer` bakes the cloak box and its `vanilla_cape_angles` pose into
    // the rig, and `renderTrim`'s per-slot shells ride `armor_trim_slots` —
    // both change emitted geometry, so they fingerprint like the rest.
    let mut cape_trim = u64::from(pose.cape_visible) | u64::from(pose.armor_trim_slots) << 8;
    for angle in [pose.cape_pitch_deg, pose.cape_roll_deg, pose.cape_yaw_deg] {
        cape_trim = cape_trim.wrapping_mul(FNV1A64_PRIME)
            ^ ((f64::from(angle) * 16.0).round() as i64 as u64);
    }
    // `setModelProperties`' part mask and main-hand mirror change which
    // second-layer boxes and which arm the held-item prism ride, so they
    // fingerprint like the other rig-level bits.
    let player_parts = u64::from(pose.player_parts_mask) | u64::from(pose.main_hand_left) << 7;
    (key ^ flags ^ equipment ^ cape_trim ^ player_parts).wrapping_mul(FNV1A64_PRIME)
}

/// Base albedo multiplier for an undyed, unhurt live entity.
///
/// Vanilla's `rendertype_entity_solid.vsh` feeds the model's own vertex
/// `Color` attribute (white) through `minecraft_mix_light`, and
/// `rendertype_entity_solid.fsh` only mixes the overlay texture over it. The
/// sole per-entity colour multipliers are the dyeable-layer `setColor` calls;
/// those reach the draw set as data-derived
/// [`EntityVisualLayers::base_tint`](crate::entity_appearance::EntityVisualLayers::base_tint)
/// and are multiplied in at the composite site below, never derived from the
/// rig's type id.
pub(in crate::window) const NEUTRAL_ENTITY_TINT: [f32; 3] = [1.0, 1.0, 1.0];

/// `Creeper.getWhiteOverlayProgress` / `PrimedTnt.getWhiteOverlayProgress` for
/// an entity that is not swelling. The session carries no fuse clock yet, so
/// every live entity stages the `u = 0` texel of the `OverlayTexture` sheet;
/// the hurt row has no `u` ramp at all (`gqc.<init>` fills rows `v < 8` with a
/// constant red), so this value cannot mask a hurt flash.
pub(in crate::window) const ENTITY_WHITE_OVERLAY_NONE: f32 = 0.0;

/// Vanilla `OverlayTexture` colour for one live entity —
/// `EntityRenderer.getOverlayCoords(entity, whiteOverlayProgress)` resolved
/// through the sheet by [`crate::entity_fx_pass::entity_overlay`].
///
/// Vanilla owner: `LivingEntityRenderer.getOverlayCoords` (`hurtTime > 0 ||
/// deathTime > 0` selects `OverlayTexture.v(true)`, the constant red row) and
/// `OverlayTexture` itself. Megu owner: this function is the single seam that
/// turns the interpolated `hurtTime` sample into the overlay colour, so the
/// staged geometry carries the vanilla `mix` input instead of a hand-written
/// hurt colour. `white_overlay_progress` is the creeper/TNT swell progress.
///
/// The overlay is a *lerp*: `rendertype_entity_solid.fsh` does
/// `color.rgb = mix(overlayColor.rgb, color.rgb, overlayColor.a)`, which is what
/// makes a dark mob flash red. Unhurt entities get
/// [`OVERLAY_NO_OVERLAY`], the `mix` identity.
#[cfg(test)]
pub(in crate::window) fn live_entity_overlay(hurt_ticks: f32, white_overlay_progress: f32) -> [f32; 4] {
    // The interpolated sample decays toward zero after the last hurt packet, so
    // the same `> 0.5` release threshold `pose.base.hurt_flash` uses decides
    // when the overlay goes away; vanilla has no intensity ramp inside the
    // window.
    entity_overlay(u8::from(hurt_ticks > 0.5), white_overlay_progress)
}

/// Integer-clock `OverlayTexture` colour: `v` comes from `hurtTime > 0 ||
/// deathTime > 0`, `u` from the creeper white flash.
pub(in crate::window) fn live_entity_overlay_ticks(
    ticks: megu_client_mesh::entity_rig_vanilla::EntityOverlayTicks,
    white_overlay_progress: f32,
) -> [f32; 4] {
    entity_overlay(u8::from(ticks.hurt_overlay()), white_overlay_progress)
}

/// The albedo tint the opaque entity/BER lane can express for `overlay`.
///
/// Vanilla composites the overlay *in the fragment* (`mix(overlay, color, a)`),
/// but that lane's vertex record has no overlay attribute: `renderer.rs`
/// (`LitTerrainVertex` + `build_entity_ber_geometry_mapped_into`) packs a single
/// albedo colour, and its shader only multiplies it. This projection is
/// therefore the closest that lane can come. For a white texture it is exactly
/// vanilla (`mix([1, 0, 0], [1, 1, 1], 0.698) == [1.0, 0.698, 0.698]`); it only
/// loses the overlay's *additive* red, so a dark mob stays dark where vanilla
/// makes it flash.
///
/// **Debt, and the named owner:** teaching
/// `renderer.rs`'s entity vertex + `composite` shader the `OverlayTexture`
/// attribute (or moving the model onto `EntityFxLitGeometry`, whose
/// `build_mesh_with_overlay` already implements the vanilla `mix`) retires this
/// function. Until then the overlay itself still reaches every lane this file
/// owns (`EntityFxLitVertex::overlay` via [`live_entity_overlay`]), and an
/// unhurt entity keeps [`OVERLAY_NO_OVERLAY`], which projects to exactly white.
pub(in crate::window) fn overlay_tint_projection(overlay: [f32; 4]) -> [f32; 3] {
    overlay_mix(overlay, NEUTRAL_ENTITY_TINT)
}

/// One staged entity draw ref: entity id, world origin, albedo tint, the single
/// packed `(block_light, sky_light)` Vanilla samples per entity — the value
/// [`entity_packed_light`] resolves once and every layer of the entity shares —
/// and the entity's vanilla `OverlayTexture` colour.
///
/// The overlay is `[1.0, 1.0, 1.0, 1.0]` ([`OVERLAY_NO_OVERLAY`], the `mix`
/// identity) unless `hurtTime > 0`; see [`live_entity_overlay`].
pub(in crate::window) type LiveEntityRef = (i32, [f32; 3], [f32; 3], (u8, u8), [f32; 4]);

/// `LivingEntity.getSleepingPos()` metadata slot (`SLEEPING_POS_ID`, index 14)
/// resolved through the bed block state at that position.
pub(in crate::window) fn live_entity_bed_direction(
    live: &LiveSession,
    eid: i32,
) -> Option<megu_client_mesh::entity_rig_vanilla::BedDirection> {
    let entries = live.world.entity_metadata.get(&eid)?;
    let pos = entries.iter().find_map(|entry| match (&entry.value, entry.index) {
        (megu_client::protocol::DecodedEntityMetadataValue::OptionalPosition(Some(pos)), 14) => {
            Some(*pos)
        }
        _ => None,
    })?;
    let state = live.world.get_block_state(pos[0], pos[1], pos[2])?;
    let name = live.world.blocks.state_name(state)?;
    let base = megu_client::world::block_state_base_name(name);
    if !base.ends_with("_bed") {
        return None;
    }
    let facing = name
        .split_once('[')?
        .1
        .trim_end_matches(']')
        .split(',')
        .find_map(|pair| pair.strip_prefix("facing="))?;
    megu_client_mesh::entity_rig_vanilla::BedDirection::from_facing_name(facing)
}

/// Rendered block-state id for a block-state object entity: FallingBlock's
/// spawn `object_data` or PrimedTnt's `DATA_BLOCK_STATE` (default `minecraft:tnt`).
pub(in crate::window) fn live_entity_block_state_id(
    live: &LiveSession,
    entity_name: &str,
    tracked: Option<&TrackedEntity>,
    visual: Option<&megu_client::world::EntityVisualState>,
) -> Option<u32> {
    if entity_name == "minecraft:falling_block" {
        return tracked.and_then(|entity| u32::try_from(entity.spawn_data).ok());
    }
    if entity_name == "minecraft:tnt" {
        if let Some(id) = visual
            .and_then(|state| state.tnt_block_state)
            .and_then(|id| u32::try_from(id).ok())
        {
            return Some(id);
        }
        return live.world.blocks.state_names().iter().position(|name| {
            let base = megu_client::world::block_state_base_name(name);
            base == "minecraft:tnt" || base == "tnt"
        }).map(|index| index as u32);
    }
    None
}

enum BlockStateEntityMesh {
    Baked(ExtrudedMesh),
    Skip,
    Unavailable,
}

fn white_texel_uv(
    appearance: Option<&RuntimeEntityAppearanceAtlas>,
    cache: &mut Option<(u64, [f32; 2])>,
) -> Option<[f32; 2]> {
    let atlas = appearance?;
    let revision = atlas.revision();
    if let Some((cached_revision, uv)) = *cache {
        if cached_revision == revision {
            return Some(uv);
        }
    }
    let image = atlas.atlas();
    let found = megu_client_mesh::entity_rig_vanilla::white_texel_uv(
        image.width, image.height, &image.rgba,
    );
    if let Some(uv) = found {
        *cache = Some((revision, uv));
    }
    found
}

#[allow(clippy::too_many_arguments)]
fn live_block_state_mesh(
    live: &LiveSession,
    appearance: Option<&RuntimeEntityAppearanceAtlas>,
    white_cache: &mut Option<(u64, [f32; 2])>,
    spec: EntityRigSpec,
    state_id: Option<u32>,
    pos: [f64; 3],
    is_tnt: bool,
    fuse: i32,
    partial: f32,
) -> BlockStateEntityMesh {
    let Some(state_id) = state_id else {
        return BlockStateEntityMesh::Unavailable;
    };
    if state_id == 0 || live.world.blocks.is_air(state_id) {
        return BlockStateEntityMesh::Skip;
    }
    let entity_block = [pos[0].floor() as i32, pos[1].floor() as i32, pos[2].floor() as i32];
    if spec.entity_type_id == megu_client_mesh::entity_rig_vanilla::FALLING_BLOCK_ENTITY_TYPE_ID
        && live
            .world
            .get_block_state(entity_block[0], entity_block[1], entity_block[2])
            == Some(state_id)
    {
        return BlockStateEntityMesh::Skip;
    }
    let Some(catalog) = live.world.block_model_catalog() else {
        return BlockStateEntityMesh::Unavailable;
    };
    let Some(state_name) = live.world.blocks.state_name(state_id) else {
        return BlockStateEntityMesh::Unavailable;
    };
    let model_pos = [entity_block[0], (pos[1] + f64::from(spec.height)).floor() as i32, entity_block[2]];
    let Some(quads) = catalog.bake_state_quads_at(state_name, model_pos) else {
        return BlockStateEntityMesh::Skip;
    };
    if !megu_client_mesh::entity_rig_vanilla::block_render_shape_is_model(
        state_name,
        Some(quads.len()),
    ) {
        return BlockStateEntityMesh::Skip;
    }
    let flash = is_tnt
        && megu_client_mesh::entity_rig::vanilla_tnt_flash_overlay(fuse);
    let fallback_texel = white_texel_uv(appearance, white_cache);
    let fallback_rgb = megu_client::world::state_map_color_rgb(state_id)
        .map(|rgb| rgb.map(|channel| (channel.clamp(0.0, 1.0) * 255.0).round() as u8));
    let mut mesh = megu_client_mesh::entity_rig_vanilla::block_state_mesh_from_baked(
        &quads,
        |name| appearance.and_then(|atlas| atlas.texture_uv(name)),
        fallback_texel,
        fallback_rgb,
        flash,
    );
    if mesh.quads.is_empty() {
        return BlockStateEntityMesh::Skip;
    }
    mesh.translate([-0.5, 0.0, -0.5]);
    if is_tnt {
        let swell = megu_client_mesh::entity_rig::vanilla_tnt_swell_scale(fuse, partial);
        if (swell - 1.0).abs() > 1e-6 {
            mesh.affine(
                [[swell, 0.0, 0.0], [0.0, swell, 0.0], [0.0, 0.0, swell]],
                [0.0, 0.5, 0.0],
                [0.0, 0.5, 0.0],
            );
        }
    }
    BlockStateEntityMesh::Baked(mesh)
}

/// One live entity staged into the entity/BER draw set: the rig mesh
/// rebuilds only when the pose fingerprint changes, then
/// `(eid, world origin, tint, packed light, overlay)` joins the draw refs.
///
/// The glint is **not** folded into the entity tint: vanilla draws it over the
/// item quads (`ItemRenderer` foil buffer) or the armor mesh
/// (`ARMOR_ENTITY_GLINT`), and a whole-mesh tint would recolour the mob's skin
/// instead. Worn armor reports it through
/// [`EntityVisualLayers::armor_glint`](crate::entity_appearance::EntityVisualLayers::armor_glint)
/// for the deferred additive armor-glint pass. A foiled dropped stack reports
/// it through [`LiveEntityRenderCache::foil_entity_ids`] instead, and the
/// additive staging pass re-draws the item mesh through
/// [`entity_glint_overlay`](crate::entity_overlay_pass::entity_glint_overlay);
/// the held-item (first-person) foil is a different owner.
#[allow(clippy::too_many_arguments)]
pub(in crate::window) fn stage_live_entity(
    live: &LiveSession,
    cache: &mut LiveEntityRenderCache,
    entity_refs: &mut Vec<LiveEntityRef>,
    appearance: Option<&RuntimeEntityAppearanceAtlas>,
    player_skins: Option<&crate::player_skins::PlayerSkinCache>,
    eid: i32,
    spec: EntityRigSpec,
    pos: [f64; 3],
    tracked: Option<&TrackedEntity>,
    camera_basis: [[f32; 3]; 2],
    dt: f32,
) {
    // `EntityRenderDispatcher` registers `NoopRenderer` for the entities
    // vanilla draws nothing for — `marker`, `interaction`,
    // `area_effect_cloud` — so the rig, shadow, outline and held-item lanes
    // all stay empty for them. The artifact's `entity_default_textures`
    // rows carry the class per id, keeping the skip data-driven; an absent
    // artifact or row keeps the drawable path rather than inventing
    // invisibility. Logged once per name so a wrong row is never silent.
    if vanilla_entity_is_noop_rendered(spec.name) {
        if cache.noop_renderer_reported.insert(spec.name) {
            eprintln!(
                "megu-client-gpu: {} renders through vanilla NoopRenderer; \
                 skipping rig draw",
                spec.name
            );
        }
        return;
    }
    let mut sample = interpolate_entity(cache, eid, pos, tracked, dt);
    // The local player is not a remote: vanilla draws it at the exact
    // `Mth.lerp(partial, xo, x)` pose the camera uses, so the exponential
    // smoother must not trail the body behind its own eye. Its walk clock is
    // the session's `WalkAnimationState` sample (`position(partial)`,
    // `speed(partial)`) instead of this cache's frame-rate-free accumulator.
    let is_local_player = Some(eid) == live.local_player_eid();
    if is_local_player {
        sample.position = pos;
        sample.target_position = pos;
        if let Some(render) = live.local_player_render_pose() {
            // Body, head and pitch come from the same partial-tick sample the
            // camera renders with, so the 3rd-person rig is not a mirror sync
            // behind the view it belongs to.
            sample.body_yaw = render.body_yaw_deg;
            sample.head_yaw = render.head_yaw_deg;
            sample.pitch = render.pitch_deg;
        }
        if let Some((limb_swing, limb_swing_amount)) = live.entity_walk_animation(eid) {
            sample.limb_swing = limb_swing;
            sample.limb_swing_amount = limb_swing_amount;
        }
    } else if let Some((limb_swing, limb_swing_amount)) = live.entity_walk_animation(eid) {
        // Remote entities animate on the same 20 Hz `WalkAnimationState`, so
        // the limb phase advances smoothly at the partial tick instead of
        // stepping a whole stride once every few frames.
        sample.limb_swing = limb_swing;
        sample.limb_swing_amount = limb_swing_amount;
    }
    let partial = live.tick_partial();
    let entity_visual = live.world.entity_visual_state(eid);
    let is_dying_early = entity_visual
        .as_ref()
        .and_then(|v| v.health)
        .is_some_and(|hp| hp <= 0.0);
    let creeper_dir = entity_visual
        .as_ref()
        .and_then(|v| v.creeper_state)
        .unwrap_or(-1);
    let is_creeper = spec.name == "minecraft:creeper";
    if let Some(interp) = cache.entity_interpolation.get_mut(&eid) {
        interp.overlay_ticks.set_hurt(tracked.map_or(0, |t| t.hurt_ticks));
        if is_dying_early {
            interp.overlay_ticks.tick_death();
        } else {
            interp.overlay_ticks.death_time = 0;
        }
        if !interp.creeper_initialized {
            interp.creeper_initialized = true;
            interp.creeper = megu_client_mesh::entity_rig_vanilla::CreeperSwellState::default();
        }
        interp.creeper.tick(creeper_dir);
        sample.overlay_ticks = interp.overlay_ticks;
        sample.creeper = interp.creeper;
    }
    let mut pose = entity_rig_pose_with_skins(live, eid, tracked, player_skins);
    let is_block_state_object = spec.entity_type_id
        == megu_client_mesh::entity_rig_vanilla::FALLING_BLOCK_ENTITY_TYPE_ID
        || spec.entity_type_id == megu_client_mesh::entity_rig_vanilla::PRIMED_TNT_ENTITY_TYPE_ID;
    let is_tnt = spec.entity_type_id == megu_client_mesh::entity_rig_vanilla::PRIMED_TNT_ENTITY_TYPE_ID;
    let block_state_id = live_entity_block_state_id(live, spec.name, tracked, entity_visual.as_ref());
    pose.base.block_state = block_state_id.and_then(|id| i32::try_from(id).ok());
    pose.primed_partial = partial;
    if is_creeper {
        pose.swell_amount = sample.creeper.swelling(partial);
    }
    // `CapeLayer` (`gnv`): the cloak trails the body. Visibility rides the
    // resolved skin's cape texture; the rig itself suppresses the cape under
    // `elytra_equipped`, matching Vanilla's elytra-over-cape rule.
    if spec.is_player
        && tracked.is_some_and(|entity| {
            player_skins
                .and_then(|cache| cache.get_skin(entity.uuid))
                .is_some_and(|skin| skin.cape_rgba.is_some())
        })
    {
        // Vanilla reads `moveCloak`'s own lag, the interpolated `yBodyRot` and
        // the `walkDist`/`bob` stride flap. For the local player those are the
        // session's 20 Hz facts; a remote has no `moveCloak` (the server never
        // networks it), so its interpolation lag stands in for the delta.
        let (delta, body_yaw, walk_bob) = match live.local_cape_inputs() {
            Some(inputs) if is_local_player => (inputs.delta, inputs.body_yaw_deg, inputs.walk_bob),
            _ => (
                [
                    (sample.position[0] - sample.target_position[0]) as f32,
                    (sample.position[1] - sample.target_position[1]) as f32,
                    (sample.position[2] - sample.target_position[2]) as f32,
                ],
                sample.body_yaw,
                (sample.limb_swing * 6.0).sin() * 32.0 * sample.limb_swing_amount,
            ),
        };
        let [pitch, roll, yaw] = vanilla_cape_angles(delta, body_yaw, pose.base.sneaking, walk_bob);
        pose.cape_visible = true;
        pose.cape_pitch_deg = pitch;
        pose.cape_roll_deg = roll;
        pose.cape_yaw_deg = yaw;
    }
    // Vanilla `Mth.wrapDegrees(f2)` runs before `setupAnim`; the raw delta
    // jumps a full turn whenever the body yaw crosses the 0/360 seam.
    pose.base.head_yaw_deg = Mth::wrap_degrees_f32(sample.head_yaw - sample.body_yaw);
    pose.base.head_pitch_deg = sample.pitch;
    pose.base.hurt_flash = sample.overlay_ticks.hurt_overlay();
    pose.base.limb_swing = sample.limb_swing;
    pose.base.limb_swing_amount = sample.limb_swing_amount;
    // Vanilla `Entity.tickCount + partialTick`: the client-side age clock every
    // `setupAnim` receives as `ageInTicks`. The wire never sends it, so the
    // interpolation sample's `first_seen` (the entity's own spawn) is the
    // clock owner — the same one the dropped-item spin and the energy-swirl
    // scroll already read. Without it `age_ticks` stayed `0` and every
    // age-driven rig term froze: XP orbs stuck on the `[255,255,12]` pulse
    // phase, and the idle flap/wave/pulse rows of the wings, tentacles and
    // shell rigs never advanced.
    let age_ticks = sample
        .first_seen
        .map_or(0.0, |first_seen| first_seen.elapsed().as_secs_f32() * 20.0);
    pose.base.age_ticks = age_ticks;
    // The fox (id 42) carries pickups in its mouth slot: the held
    // item id joins the cache key so pick-up/drop rebuilds the
    // mesh immediately, without waiting on a pose change.
    let mouth_item_id = if spec.entity_type_id == FOX_ENTITY_TYPE_ID {
        live.entity_mainhand_item_id(eid).filter(|id| *id != 0)
    } else {
        None
    };
    // Vanilla orientation, and the item-entity spin that replaces it: both are
    // rotations of the finished rig, so neither belongs in the pose payload.
    // The spin *is* geometry once baked, so it joins the fingerprint — 1/4096
    // rad resolution still advances a drop at the 20 Hz refresh, not per frame.
    let item_stack = live
        .entity_metadata
        .get(&eid)
        .and_then(|meta| meta.item_stack.as_ref());
    let item_pose = (spec.entity_type_id == ITEM_ENTITY_TYPE_ID)
        .then(|| dropped_item_pose(age_ticks, partial, dropped_item_bob_off(eid)));
    // `Item.getFoil()`: the enchantment-glint bit the stack already decodes.
    // The item model itself must not be recoloured for it — vanilla draws the
    // *same* model again through `RenderType.entityGlint` — so the fact rides
    // the cache to the additive staging pass.
    if item_pose.is_some() && item_stack.is_some_and(crate::live_session::item_stack_has_foil) {
        cache.foil_entity_ids.insert(eid);
    }
    // `ExperienceOrbRenderer` draws one camera-facing quad
    // (`mulPose(dispatcher.cameraOrientation())`) on an otherwise unrotated
    // pose stack, so an orb rig needs the frame's camera basis in world space
    // and must not take the entity yaw the other rigs take.
    let billboard = (spec.entity_type_id == EXPERIENCE_ORB_ENTITY_TYPE_ID)
        .then_some([camera_basis[0], camera_basis[1]]);
    pose.camera_billboard = billboard;
    let sleeping_orientation = pose.sleeping || pose.base.bed_facing.is_some();
    let orientation = if billboard.is_some() || is_block_state_object || sleeping_orientation {
        rotation_y(0.0)
    } else {
        item_pose.map_or_else(
            || entity_rig_orientation(sample.body_yaw),
            |item| rotation_y(item.spin_rad),
        )
    };
    if let Some(appearance) = appearance {
        let visual_key =
            entity_appearance_cache_key(live, eid, spec, tracked, appearance.revision());
        if cache
            .entity_visuals
            .get(&eid)
            .is_none_or(|(key, _)| *key != visual_key)
        {
            let query = entity_appearance_query(live, eid, spec, tracked, Some(appearance));
            let mut resolved = appearance.resolve_entity(&query);
            if is_block_state_object && block_state_id.is_some() && live.world.block_model_catalog().is_some() {
                resolved.base_uv = Some([0.0, 0.0, 1.0, 1.0]);
            }
            cache.entity_visuals.insert(eid, (visual_key, resolved));
        }
        // Vanilla `HumanoidArmorLayer` only runs with a non-empty armor slot,
        // and the rig only grows the armor shells when it does. The bit comes
        // from the resolved overlay stack, so a piece whose layer texture did
        // not resolve adds no shell either.
        pose.armor_visible = cache.entity_visuals.get(&eid).is_some_and(|(_, layers)| {
            layers.overlays.iter().any(|layer| {
                matches!(
                    layer.kind,
                    EntityOverlayKind::ArmorLayer1 | EntityOverlayKind::ArmorLayer2
                )
            })
        });
    }
    let mut key = extended_entity_pose_key(entity_pose_key(spec, &pose.base, mouth_item_id), &pose);
    key ^= (f64::from(sample.body_yaw) * 64.0).round() as i64 as u64;
    if let Some(item) = item_pose {
        key ^= (f64::from(item.spin_rad) * 4096.0).round() as i64 as u64;
    }
    // A camera-facing quad has no pose of its own: the billboard basis *is* its
    // geometry once baked, so it joins the fingerprint or the cached orb mesh
    // would keep facing the direction the camera had when it was built. 1/256
    // resolution is ~0.2°, well under a texel at the orb's `0.3` scale, and the
    // 20 Hz staging cadence bounds the rebuild rate to one per refresh.
    if let Some([right, up]) = billboard {
        for vector in [right, up] {
            for axis in vector {
                key ^= (f64::from(axis) * 256.0).round() as i64 as u64;
                key = key.wrapping_mul(FNV1A64_PRIME);
            }
        }
    }
    key = key.wrapping_mul(FNV1A64_PRIME);
    let is_dying = live
        .world
        .entity_visual_state(eid)
        .and_then(|v| v.health)
        .is_some_and(|hp| hp <= 0.0);
    // Vanilla `LivingEntityRenderer.setupRotations` (`glk.a` offsets 62-126) +
    // `SpiderRenderer.getFlipDegrees` (`gmq.b` = 180°): smooth 20-tick sqrt curve.
    let death_tilt_rad = if is_dying {
        let start = *cache
            .entity_interpolation
            .entry(eid)
            .or_default()
            .death_start
            .get_or_insert_with(Instant::now);
        let elapsed_ticks = start.elapsed().as_secs_f32() * 20.0;
        let f = (((elapsed_ticks - 1.0).max(0.0) / 20.0) * 1.6).sqrt().min(1.0);
        let flip_deg = if matches!(spec.name, "minecraft:spider" | "minecraft:cave_spider") {
            180.0_f32
        } else {
            90.0_f32
        };
        (f * flip_deg).to_radians()
    } else {
        if let Some(interp) = cache.entity_interpolation.get_mut(&eid) {
            interp.death_start = None;
        }
        0.0
    };
    if death_tilt_rad > 0.001 {
        let q = (death_tilt_rad * 64.0).round() as u64;
        key = (key ^ 0xDEAD_0090u64 ^ q).wrapping_mul(FNV1A64_PRIME);
    }
    if cache
        .entity_meshes
        .get(&eid)
        .is_none_or(|cached| cached.key != key)
    {
        let mut mesh = build_entity_rig_mesh_with_pose(spec, pose);
        if is_block_state_object {
            let fuse = pose
                .primed_fuse
                .unwrap_or(megu_client_mesh::entity_rig::PRIMED_TNT_DEFAULT_FUSE);
            match live_block_state_mesh(
                live,
                appearance,
                &mut cache.white_texel_uv,
                spec,
                block_state_id,
                pos,
                is_tnt,
                fuse,
                partial,
            ) {
                BlockStateEntityMesh::Skip => { cache.entity_meshes.remove(&eid); return; }
                BlockStateEntityMesh::Baked(baked) => mesh = baked,
                BlockStateEntityMesh::Unavailable => {}
            }
        }
        if death_tilt_rad > 0.001 {
            let (s, c) = death_tilt_rad.sin_cos();
            let fall = [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]];
            mesh.affine(fall, [0.0; 3], [0.0; 3]);
        }
        mesh.affine(orientation, [0.0; 3], [0.0; 3]);
        // `HumanoidArmorLayer` re-renders exactly the shell quads — the whole
        // worn set under `ARMOR_ENTITY_GLINT`, and per model under the lit
        // armor layers — so they are split out beside the rig once, here, and
        // never re-filtered per frame. The `renderTrim` shells are its second
        // pass and exist independently of the armor sheets, so a trimmed piece
        // whose sheet did not resolve still splits its trim geometry out.
        // `CapeLayer` owns the cloak quads even when the wearer has no armor:
        // the cape sheet is a layer texture, so the split has to happen for a
        // cloaked player too.
        let cape_visible = spec.is_player && pose.cape_visible && !pose.elytra_equipped;
        let armor_shells = if pose.armor_visible || pose.armor_trim_slots != 0 || cape_visible {
            crate::entity_overlay_pass::EntityArmorShells::from_rig(&mesh)
        } else {
            crate::entity_overlay_pass::EntityArmorShells::default()
        };
        // `renderTrim`'s shells are never part of the base draw: they sit
        // [`ARMOR_TRIM_SHELL_OFFSET`](megu_client_mesh::entity_rig::ARMOR_TRIM_SHELL_OFFSET)
        // *outside* the armor plate, so leaving them on the entity stream
        // painted the wearer's skin across a shell standing proud of the armor
        // — the armor-trim skin bleed. The trim overlays own those quads now.
        let mesh = crate::entity_overlay_pass::without_armor_trim_shells(mesh);
        // The cloak leaves the base stream for the same reason: `PlayerModel`
        // samples it from the cape sheet, never from the skin, so the skin
        // model must not paint the cape box.
        let mesh = crate::entity_overlay_pass::without_cape_shell(mesh);
        // `SlimeOuterLayer` (`gpa`): the rig stamps the outer gel cube with
        // `TRANSLUCENT_SHELL_TINT_INDEX`; those quads belong to the
        // `entity_translucent` lit lane, never the opaque entity stream, so
        // they split out here exactly like the armor shells above.
        let (mesh, translucent_shell) = if spec.translucent_shell {
            let mut inner = ExtrudedMesh::new();
            let mut shell = ExtrudedMesh::new();
            for quad in mesh.quads {
                if translucent_shell_slot(quad.tint_index) {
                    shell.quads.push(quad);
                } else {
                    inner.quads.push(quad);
                }
            }
            (inner, shell)
        } else {
            (mesh, ExtrudedMesh::new())
        };
        cache.entity_meshes.insert(
            eid,
            CachedEntityMesh {
                key,
                mesh,
                armor_shells,
                translucent_shell,
            },
        );
    }
    // `EntityRenderer.getOverlayCoords` — Vanilla `hurtTime > 0 || deathTime > 0`
    // both select the red overlay row.
    let white_overlay = if is_creeper {
        sample.creeper.white_overlay(partial)
    } else if is_tnt
        && megu_client_mesh::entity_rig::vanilla_tnt_flash_overlay(
            pose.primed_fuse
                .unwrap_or(megu_client_mesh::entity_rig::PRIMED_TNT_DEFAULT_FUSE),
        )
    {
        1.0
    } else {
        ENTITY_WHITE_OVERLAY_NONE
    };
    let overlay = live_entity_overlay_ticks(sample.overlay_ticks, white_overlay);
    // The opaque entity/BER lane can only express the overlay as an albedo
    // multiply (see [`overlay_tint_projection`]: debt owned by `renderer.rs`).
    let tint = overlay_tint_projection(overlay);
    let origin = [
        sample.position[0] as f32,
        sample.position[1] as f32,
        sample.position[2] as f32,
    ];
    let light = entity_packed_light(live, eid, origin, live_entity_on_fire(live, eid));
    // `ItemInHandLayer.renderArmWithItem`: a `builtin/entity` item in the
    // entity's main hand draws its BER mesh posed by the third-person
    // display chain, separate from the rig's own body geometry.
    stage_entity_held_item(live, cache, eid, spec, sample.body_yaw, origin, light);
    // `ItemFrameRenderer.render`'s non-map branch: a framed non-map item
    // draws its `builtin/entity` mesh under the `fixed` display transform.
    stage_item_frame_item(
        live,
        cache,
        eid,
        spec,
        sample.body_yaw,
        sample.pitch,
        origin,
        light,
    );
    match item_pose {
        // Unified `world_items` renders textured 3D block cubes / item cards
        // for every dropped stack with a valid item id, replacing the generic
        // untextured placeholder slab. Keep the fallback slab only if the
        // stack carries no item id yet.
        Some(item) => {
            if !cache.textured_item_eids.contains(&eid) {
                let layers = dropped_item_layer_count(item_stack.map_or(1, |stack| stack.count));
                let seed = dropped_item_seed(item_stack.map_or(0, |stack| stack.item_id));
                for offset in dropped_item_layer_offsets(layers, seed) {
                    entity_refs.push((
                        eid,
                        [
                            origin[0] + offset[0],
                            origin[1] + item.lift_y + offset[1],
                            origin[2] + offset[2],
                        ],
                        tint,
                        light,
                        overlay,
                    ));
                }
            }
        }
        None => entity_refs.push((eid, origin, tint, light, overlay)),
    }
}

/// Re-stage the `entity_translucent` shells (`SlimeOuterLayer`, `gpa`) into
/// the lit fx geometry the pass consumes this frame.
///
/// The shell mesh was split from the rig at the 20 Hz refresh; it re-stages
/// every frame with the beams so one [`EntityFxLitGeometry`] feeds the pass.
/// Vanilla forwards one `getOverlayCoords` word to *every* layer of one entity,
/// the outer gel layer included, so the shell rides
/// [`EntityFxLitGeometry::build_mesh_with_overlay`] with the entity's own
/// `OverlayTexture` colour — a hurt slime's gel flashes with its body instead
/// of staying at `NO_OVERLAY`.
pub(in crate::window) fn stage_cached_translucent_shells(
    cache: &LiveEntityRenderCache,
    lit: &mut EntityFxLitGeometry,
) {
    for (eid, origin, tint, packed_light, uv, overlay) in &cache.translucent_shell_refs {
        if let Some(cached) = cache.entity_meshes.get(eid) {
            if cached.translucent_shell.quads.is_empty() {
                continue;
            }
            lit.build_mesh_with_overlay(
                EntityFxLitLane::Translucent,
                &cached.translucent_shell,
                *origin,
                *tint,
                &|index, base| crate::renderer::entity_quad_tint(index, base),
                *uv,
                *packed_light,
                *overlay,
            );
        }
    }
}

/// The geometry one **lit** overlay paints: that layer's own vanilla model.
///
/// `HumanoidArmorLayer` (`gol`) re-renders a slot-filtered humanoid model per
/// worn piece — head/chest/feet under the layer-1 model, legs under the layer-2
/// leggings model — so an armor sheet paints
/// [`EntityArmorShells`](crate::entity_overlay_pass::EntityArmorShells) and
/// never the whole rig. A whole-rig row smeared one sheet across the mob's
/// skin, the unworn slots and the other layer's parts. Every other lit layer
/// (`SheepWoolLayer`, the collars, `VillagerProfessionLayer`,
/// `HorseArmorLayer`, the cape, the tropical-fish pattern) re-renders the whole
/// model, so it keeps the rig.
pub(in crate::window) fn lit_overlay_mesh<'a>(
    cached: &'a CachedEntityMesh,
    layer: &crate::entity_appearance::EntityOverlayLayer,
) -> &'a ExtrudedMesh {
    cached
        .armor_shells
        .for_layer(layer)
        .unwrap_or(&cached.mesh)
}

/// Stage every worn `renderTrim` sprite this refresh needs, then re-pack the
/// appearance atlas at most once.
///
/// `HumanoidArmorLayer.renderTrim` (`gol.a(jm,…)` offsets 0-74) binds a
/// pattern × material sprite per trimmed piece, and this atlas is assembled
/// from a packed archive rather than from vanilla's one stitched
/// `armor_trims` texture — so a sprite only exists after its palette
/// permutation has run. Running it per piece would re-pack the whole atlas per
/// sprite; collecting the refresh's worn set first keeps that at one.
///
/// The set is the one [`stage_live_entity`] will actually draw: the same
/// camera / scaled-distance gates and the same `NoopRenderer` skip. Staging a
/// wearer the refresh culls would let an off-screen crowd spend the atlas's
/// bounded armor-trim sprite budget before a visible piece gets its sprite.
pub(in crate::window) fn stage_refresh_armor_trims(
    live: &LiveSession,
    appearance: &mut RuntimeEntityAppearanceAtlas,
    eye: [f64; 3],
    planes: &[[f32; 4]],
    entity_distance_scaling: f64,
    camera_detached: bool,
) {
    // Shared borrows only: the two entity iterators borrow `live` for the whole
    // function, so the per-entity closure must not hold it exclusively.
    let live: &LiveSession = live;
    let ridden = live.riding_vehicle_id();
    let stage = |appearance: &mut RuntimeEntityAppearanceAtlas, eid: i32, spec: EntityRigSpec| {
        if vanilla_entity_is_noop_rendered(spec.name) {
            return 0usize;
        }
        if !entity_passes_camera_gate(live, eid, camera_detached) {
            return 0usize;
        }
        let trims = live_entity_armor_trims(live, eid);
        if trims.is_empty() {
            return 0usize;
        }
        let equipment = live_entity_equipment(live, eid);
        appearance.stage_worn_armor_trims(&equipment, &trims)
    };
    let mut staged = 0usize;
    for (eid, spec, pos, _) in live.entity_render_entries() {
        if Some(eid) != ridden
            && !entity_passes_scaled_render_gate(
                eye,
                pos,
                spec.width,
                spec.height,
                planes,
                entity_distance_scaling,
            )
        {
            continue;
        }
        staged += stage(appearance, eid, spec);
    }
    for (eid, spec, pos, _) in unrigged_entity_fallbacks(live) {
        if Some(eid) != ridden
            && !entity_passes_scaled_render_gate(
                eye,
                pos,
                spec.width,
                spec.height,
                planes,
                entity_distance_scaling,
            )
        {
            continue;
        }
        staged += stage(appearance, eid, spec);
    }
    if staged > 0 {
        appearance.flush_armor_trims();
    }
}

/// Turn one staged entity's additive facts into overlay draws.
///
/// The two vanilla owners are `HumanoidArmorLayer`'s foil pass
/// (`RenderType.armorEntityGlint` over [`ARMOR_SHELL_TINT_INDEX`] quads only),
/// `EyesLayer` (`RenderType.eyes` over the whole rig), and
/// `EnergySwirlLayer`/`CreeperPowerLayer` (`RenderType.energy_swirl` over the
/// whole creeper model with the `(age * 0.01) % 1` texture scroll).
/// `swirl_scroll` is that scroll for this staging pass. All paint facts the
/// appearance atlas resolved; this function never synthesises an overlay from
/// an entity's identity, so a bare mob stages nothing.
pub(in crate::window) fn stage_additive_overlays<'a>(
    layers: &crate::entity_appearance::EntityVisualLayers,
    cached: &'a CachedEntityMesh,
    origin: [f32; 3],
    glint_enabled: bool,
    swirl_scroll: f32,
    out: &mut Vec<crate::entity_overlay_pass::EntityAdditiveOverlay<'a>>,
) {
    use crate::entity_overlay_pass::{
        armor_glint_requested, emissive_overlays, energy_swirl_overlays, EntityAdditiveOverlay,
        EntityOverlayLane,
    };
    if glint_enabled && armor_glint_requested(layers) && !cached.armor_shells.worn.quads.is_empty()
    {
        out.push(EntityAdditiveOverlay {
            mesh: &cached.armor_shells.worn,
            origin,
            // `TextureMat` transforms the model UV, so the glint sheet is
            // bound standalone and no atlas window applies.
            uv: None,
            // `rendertype_armor_entity_glint.fsh` never reads `vertexColor`.
            tint: [1.0; 3],
            scroll: [0.0; 2],
            lane: EntityOverlayLane::ArmorGlint,
        });
    }
    for overlay in emissive_overlays(layers) {
        out.push(EntityAdditiveOverlay {
            mesh: &cached.mesh,
            origin,
            uv: Some(overlay.uv),
            tint: overlay.tint,
            scroll: [0.0; 2],
            lane: EntityOverlayLane::Emissive,
        });
    }
    for overlay in energy_swirl_overlays(layers) {
        // `gfh.b(tex, u, v)` — `u` and `v` are the same scroll for creeper
        // (`gny.a(x) = x * 0.01` applied to both arguments upstream).
        out.push(EntityAdditiveOverlay {
            mesh: &cached.mesh,
            origin,
            uv: Some(overlay.uv),
            tint: overlay.tint,
            scroll: [swirl_scroll, swirl_scroll],
            lane: EntityOverlayLane::EnergySwirl,
        });
    }
}

/// Whether the artifact's `entity_default_textures` row for `entity` names
/// vanilla's `NoopRenderer` — the renderer `EntityRenderDispatcher` registers
/// for entities it draws nothing for. `false` without the artifact or row:
/// the skip must never invent invisibility for an entity whose facts did not
/// load.
pub(in crate::window) fn vanilla_entity_is_noop_rendered(entity: &str) -> bool {
    const NOOP_RENDERER: &str = "net.minecraft.client.renderer.entity.NoopRenderer";
    world_facts::active().and_then(|facts| facts.entity_renderer_class(entity)) == Some(NOOP_RENDERER)
}

/// Tracked entities the vanilla rig table left unclassified — modded or
/// out-of-range registry ids `add_entity` could not resolve — each paired
/// with the visible `GenericProxy` fallback spec from
/// [`classify_entity_rig_or_fallback`] so nothing modded ever renders
/// invisible.
pub(in crate::window) fn unrigged_entity_fallbacks(
    live: &LiveSession,
) -> impl Iterator<Item = (i32, EntityRigSpec, [f64; 3], &TrackedEntity)> + '_ {
    live.world
        .entities
        .iter()
        .filter(|(eid, _)| live.entity_rig(**eid).is_none())
        .map(|(eid, tracked)| {
            // The configuration-phase `minecraft:entity_type` registry names
            // the id when the server sent one (modded entries); without it
            // every unrigged entity collapses to `modded:unresolved` and the
            // `MODDED_FAMILIES` archetype table never runs in production.
            let name = entity_type_registry_name(tracked.entity_type);
            let spec = classify_entity_rig_or_fallback(
                u32::try_from(tracked.entity_type).unwrap_or(u32::MAX),
                name,
            );
            (*eid, spec, tracked.pos, tracked)
        })
}

/// The live contact shadows to stage this refresh — the session's
/// grounded-mob quads converted for the entity/BER lit list, or empty on the
/// vanilla default path so nothing Megu invented reaches a stock frame.
/// `staged` is the entity set this refresh put on screen: an entity the
/// render gate dropped must not ground a shadow, and must not take one of
/// the [`MAX_CONTACT_SHADOW_QUADS`] slots away from a visible mob.
///
/// Vanilla 1.21.1 does render entity shadows, but not this shape: it walks
/// the block positions under the entity and darkens each solid face by
/// `opacity * 0.5 * lightmap brightness` with a radius/strength supplied by
/// the entity's renderer (entity-aux audit SHD-1..3). Megu's single capped
/// quad takes its alpha from the height above the floor instead, has no
/// distance falloff and a hand-drawn radius source, so it follows the
/// `Megu Natural` visual style — the existing explicit opt-in that owns
/// Megu's invented look — and never the vanilla `Entity Shadows` toggle or
/// the sun/moon shadow map, which are different owners.
pub(in crate::window) fn stage_contact_shadow_quads(
    live: &LiveSession,
    visual: &VisualStyleSettings,
    staged: &std::collections::HashSet<i32>,
    out: &mut Vec<(ExtrudedMesh, [f32; 3])>,
) {
    out.clear();
    if visual.preset != VisualStylePreset::MeguNatural {
        return;
    }
    out.extend(
        live.entity_contact_shadow_quads()
            .into_iter()
            .filter(|quad| staged.contains(&quad.entity_id))
            .map(contact_shadow_quad_mesh),
    );
}

/// Convert one live [`EntityContactShadowQuad`] into entity/BER staging
/// form: a single-quad [`ExtrudedMesh`] (world-space positions, `[0,1,0]`
/// normal, unit-square UVs, untinted tag) plus the shadow's rgba folded
/// to an rgb tint. The lit pipeline has no alpha lane, so alpha lerps
/// the tint from white down to the shadow color — grounded mobs get the
/// full ~30% darkening and the quad fades toward invisible as the entity
/// leaves the floor, mirroring the shadow's alpha ramp.
pub(in crate::window) fn contact_shadow_quad_mesh(quad: EntityContactShadowQuad) -> (ExtrudedMesh, [f32; 3]) {
    let alpha = quad.rgba[3].clamp(0.0, 1.0);
    let tint = [
        alpha.mul_add(quad.rgba[0] - 1.0, 1.0),
        alpha.mul_add(quad.rgba[1] - 1.0, 1.0),
        alpha.mul_add(quad.rgba[2] - 1.0, 1.0),
    ];
    let mesh = ExtrudedMesh {
        quads: vec![ExtrudedQuad {
            positions: quad.positions,
            normal: quad.normal,
            uv: [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
            tint_index: -1,
        }],
    };
    (mesh, tint)
}

/// The live vanilla entity-shadow quads to stage this refresh — the
/// session's `EntityRenderDispatcher.renderShadow` (`gkh`) cell walk,
/// gated on the Video `Entity Shadows` toggle (`Options.entityShadows`)
/// exactly like vanilla's `render()` gate, on every preset but
/// `MeguNatural` (whose invented contact shadows own that style's slot).
/// `staged` is again the entity set this refresh put on screen: an entity
/// the render gate dropped must not leave a shadow floating where its rig
/// was culled.
pub(in crate::window) fn stage_vanilla_entity_shadow_quads(
    live: &LiveSession,
    visual: &VisualStyleSettings,
    entity_shadows: bool,
    staged: &std::collections::HashSet<i32>,
    eye: [f64; 3],
    out: &mut Vec<(ExtrudedMesh, [f32; 3])>,
) {
    out.clear();
    if !entity_shadows || visual.preset == VisualStylePreset::MeguNatural {
        return;
    }
    out.extend(
        live.entity_shadow_quads(eye, staged)
            .into_iter()
            .map(vanilla_shadow_quad_mesh),
    );
}

/// Convert one live [`EntityShadowQuad`] into entity/BER staging form: a
/// single-quad [`ExtrudedMesh`] keeping the world-space positions and the
/// packed-RGB `tint_index` that carries the cell's darkness (the lit
/// stream has no alpha lane, so `entity_quad_tint` decodes the sRGB word
/// into the linear albedo darkening). The mesh-level tint stays white —
/// the per-quad packed value already holds the whole shade.
pub(in crate::window) fn vanilla_shadow_quad_mesh(quad: EntityShadowQuad) -> (ExtrudedMesh, [f32; 3]) {
    (
        ExtrudedMesh {
            quads: vec![quad.quad],
        },
        [1.0; 3],
    )
}

/// `hsv_to_rgb` for `0..=1` float inputs.
pub(in crate::window) fn hsv_to_rgb_f32(h: f32, s: f32, v: f32) -> [f32; 3] {
    let i = (h * 6.0).floor() as i32;
    let f = h * 6.0 - i as f32;
    let p = v * (1.0 - s);
    let q = v * (1.0 - f * s);
    let t = v * (1.0 - (1.0 - f) * s);
    let (r, g, b) = match i.rem_euclid(6) {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    [r, g, b]
}

/// Third-person held items (`ItemInHandLayer.renderArmWithItem`): an entity
/// carrying a `builtin/entity` item gets the item's BER mesh posed by
/// [`third_person_held_item_chain`] — vanilla's `THIRD_PERSON_*_HAND`
/// display tail — oriented by the entity yaw and seated at the hand offset.
/// Sprite items keep the rig's own treatment until an item-atlas lane can
/// resolve their world-space quads; the builtin/entity family has a mesh
/// owner (`builtin_entity_mesh`) whose quads the entity lane already lights.
pub(in crate::window) fn stage_entity_held_item(
    live: &LiveSession,
    cache: &mut LiveEntityRenderCache,
    eid: i32,
    spec: EntityRigSpec,
    body_yaw: f32,
    origin: [f32; 3],
    light: (u8, u8),
) {
    if spec.entity_type_id == ITEM_ENTITY_TYPE_ID
        || spec.entity_type_id == LIGHTNING_BOLT_ENTITY_TYPE_ID
        || spec.entity_type_id == END_CRYSTAL_ENTITY_TYPE_ID
    {
        return;
    }
    let Some(item_id) = live.entity_mainhand_item_id(eid) else {
        return;
    };
    let name = crate::recipe_ingest::item_name_for_id(item_id as u32);
    let Some(quads) = builtin_entity_mesh(&name) else {
        return;
    };
    // `ItemRenderer.render` applies the baked model's
    // `display.thirdperson_*` entry — resolved through the `parent` chain by
    // `HeldItemModelIndex`, exactly like the first-person pass. A block item
    // whose chain never resolved keeps the `block/block` ancestor transform;
    // every other unresolved item keeps the `NO_TRANSFORM` vanilla gives an
    // unset context.
    let (display_right, display_left) = match cache.held_item_models.model_for(&name) {
        Some(model) => (model.thirdperson_right, model.thirdperson_left),
        None => (
            viewmodel_held_is_block(&name).then_some(BLOCK_THIRD_PERSON_RIGHT_HAND),
            None,
        ),
    };
    let chain = third_person_held_item_chain(HandArm::Right, display_right, display_left).compose();
    let mut mesh = extrude_builtin_entity_quads(&quads, &chain);
    // Orient by the entity yaw and seat the chain origin at the right-hand
    // offset — vanilla's `applyItemArmTransform` anchor.
    let orientation = entity_rig_orientation(body_yaw);
    let hand_local = [0.30, spec.height * 0.72, 0.10];
    let hand = [
        origin[0]
            + orientation[0][0] * hand_local[0]
            + orientation[0][1] * hand_local[1]
            + orientation[0][2] * hand_local[2],
        origin[1]
            + orientation[1][0] * hand_local[0]
            + orientation[1][1] * hand_local[1]
            + orientation[1][2] * hand_local[2],
        origin[2]
            + orientation[2][0] * hand_local[0]
            + orientation[2][1] * hand_local[1]
            + orientation[2][2] * hand_local[2],
    ];
    mesh.affine(orientation, [0.0; 3], hand);
    cache.held_item_meshes.push((mesh, [1.0, 1.0, 1.0], light));
}

/// `ItemInHandRenderer.renderStatic`'s shared tail for `builtin/entity`
/// item geometry: centre the quad soup (`-0.5`), run every corner through
/// the composed [`HandTransform`], and emit lit [`ExtrudedQuad`]s. Normals
/// rotate by the same basis without the offset — `HandTransform.basis` is
/// row-major like `transform_point`
/// (`out[i] = offset[i] + Σ_j basis[i][j] * p[j]`).
pub(in crate::window) fn extrude_builtin_entity_quads(
    quads: &[crate::item_visuals_3d::EntityQuad<'_>],
    chain: &HandTransform,
) -> ExtrudedMesh {
    let mut mesh = ExtrudedMesh::new();
    for quad in quads {
        // `ItemInHandRenderer.renderStatic` centres the model box — the same
        // `-0.5` shift the first-person BER path applies.
        let corners = quad.corners.map(|c| [c[0] - 0.5, c[1] - 0.5, c[2] - 0.5]);
        let e1 = [
            corners[1][0] - corners[0][0],
            corners[1][1] - corners[0][1],
            corners[1][2] - corners[0][2],
        ];
        let e2 = [
            corners[2][0] - corners[0][0],
            corners[2][1] - corners[0][1],
            corners[2][2] - corners[0][2],
        ];
        let normal = [
            e1[1] * e2[2] - e1[2] * e2[1],
            e1[2] * e2[0] - e1[0] * e2[2],
            e1[0] * e2[1] - e1[1] * e2[0],
        ];
        let len = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
        let normal = if len > 1e-6 {
            [normal[0] / len, normal[1] / len, normal[2] / len]
        } else {
            [0.0, 1.0, 0.0]
        };
        let mut positions = corners;
        for p in &mut positions {
            *p = chain.transform_point(*p);
        }
        let rotated_normal = [
            chain.basis[0][0] * normal[0]
                + chain.basis[0][1] * normal[1]
                + chain.basis[0][2] * normal[2],
            chain.basis[1][0] * normal[0]
                + chain.basis[1][1] * normal[1]
                + chain.basis[1][2] * normal[2],
            chain.basis[2][0] * normal[0]
                + chain.basis[2][1] * normal[1]
                + chain.basis[2][2] * normal[2],
        ];
        mesh.quads.push(ExtrudedQuad {
            positions,
            normal: rotated_normal,
            uv: quad.uv,
            tint_index: -1,
        });
    }
    mesh
}

/// `Direction.get3DDataValue()` (`ji.d()`) → block-space normal, the
/// `kh` step each `ItemFrame`/`GlowItemFrame` spawn packet carries as
/// `AddEntity.data` (`abv` → `cja.a(abv)` → `ji.a(data)`). Values are the
/// enum's declaration order `down, up, north, south, west, east`.
pub(in crate::window) fn item_frame_direction_normal(spawn_data: i32) -> Option<[f32; 3]> {
    Some(match spawn_data {
        0 => [0.0, -1.0, 0.0],
        1 => [0.0, 1.0, 0.0],
        2 => [0.0, 0.0, -1.0],
        3 => [0.0, 0.0, 1.0],
        4 => [-1.0, 0.0, 0.0],
        5 => [1.0, 0.0, 0.0],
        _ => return None,
    })
}

/// `glg.a`'s entity-space anchor before `XP`/`YP`: the negated
/// `getRenderOffset` (`exc(dir*0.3, -0.25, dir*0.3)` → `T(-dir.xz*0.3,
/// +0.25, -dir.z*0.3)`, where `dir.x`/`dir.z` are the horizontal step
/// components) composed with `T(dir*0.46875)`. The two translates commute,
/// so they net to `dir.xz*0.16875` plus `0.25 + dir.y*0.46875` on y — for
/// the vertical facings the horizontal terms are zero and only the y step
/// survives.
pub(in crate::window) fn item_frame_anchor(normal: [f32; 3], origin: [f32; 3]) -> [f32; 3] {
    [
        origin[0] + normal[0] * 0.16875,
        origin[1] + 0.25 + normal[1] * 0.46875,
        origin[2] + normal[2] * 0.16875,
    ]
}

/// `ItemFrameRenderer.render`'s non-map branch (`glg.a`): a framed item that
/// is not a map draws through `ItemRenderer.renderStatic` with
/// `ItemDisplayContext.FIXED`, inside the frame's own oriented space —
/// `translate(0,0,0.4375|0.5)`, `ZP rotation*45°`, `scale(0.5)`, then the
/// model's `display.fixed` entry and the renderer's `-0.5` centre. Glow item
/// frames force fullbright light (`a(entity, 15728880, packed)`). Only
/// `builtin/entity` items have mesh data today — the same coverage the
/// third-person held-item lane has — so flat/block framed items still stage
/// nothing.
#[allow(clippy::too_many_arguments)]
pub(in crate::window) fn stage_item_frame_item(
    live: &LiveSession,
    cache: &mut LiveEntityRenderCache,
    eid: i32,
    spec: EntityRigSpec,
    body_yaw: f32,
    pitch: f32,
    origin: [f32; 3],
    light: (u8, u8),
) {
    let glow = spec.name == "minecraft:glow_item_frame";
    if !glow && spec.name != "minecraft:item_frame" {
        return;
    }
    let Some(visual) = live.world.entity_visual_state(eid) else {
        return;
    };
    let Some(frame) = visual.item_frame else {
        return;
    };
    // The map branch owns framed maps; empty frames draw nothing.
    if frame.map_id.is_some() || frame.item_id <= 0 {
        return;
    }
    let Some(normal) = live
        .world
        .entities
        .get(&eid)
        .and_then(|tracked| item_frame_direction_normal(tracked.spawn_data))
    else {
        return;
    };
    let item_name = crate::recipe_ingest::item_name_for_id(frame.item_id as u32);
    let Some(quads) = builtin_entity_mesh(&item_name) else {
        return;
    };
    let mut chain = HandTransformChain::new();
    // Entity-level orientation: `glg.a`'s anchor translate (the negated
    // `getRenderOffset` plus `T(dir*0.46875)`, netted by
    // [`item_frame_anchor`]) then `XP(xRot)` and `YP(180 - yRot)` in vanilla
    // call order.
    chain.push(HandTransformOp::Translate(item_frame_anchor(
        normal, origin,
    )));
    chain.push(HandTransformOp::RotateX(pitch.to_radians()));
    chain.push(HandTransformOp::RotateY((180.0 - body_yaw).to_radians()));
    chain.push(HandTransformOp::Translate([
        0.0,
        0.0,
        if visual.invisible { 0.5 } else { 0.4375 },
    ]));
    chain.push(HandTransformOp::RotateZ(
        frame.rotation as f32 * std::f32::consts::FRAC_PI_4,
    ));
    chain.push(HandTransformOp::Scale([0.5, 0.5, 0.5]));
    // `ItemRenderer.render`: the baked model's `display.fixed` entry
    // resolved through the `parent` chain, then the `-0.5` centre.
    if let Some(fixed) = cache
        .held_item_models
        .model_for(&item_name)
        .and_then(|model| model.fixed)
        .filter(|display| !display.is_identity())
    {
        let pose = fixed.for_hand(false);
        chain.push(HandTransformOp::Translate(pose.translation_blocks));
        chain.push(HandTransformOp::RotateX(pose.rotation_radians[0]));
        chain.push(HandTransformOp::RotateY(pose.rotation_radians[1]));
        chain.push(HandTransformOp::RotateZ(pose.rotation_radians[2]));
        chain.push(HandTransformOp::Scale(pose.scale));
    }
    chain.push(HandTransformOp::Translate([-0.5, -0.5, -0.5]));
    let mesh = extrude_builtin_entity_quads(&quads, &chain.compose());
    // `glg.a(entity, 15728880, packedLight)` — glow frames fullbright.
    let light = if glow { (15, 15) } else { light };
    cache.held_item_meshes.push((mesh, [1.0, 1.0, 1.0], light));
}

/// `HandTransform` → the column-major [`Mat4`] `map_pose_matrix` produces
/// (`m[col][row]`, translation in `m[3]`), so a [`HandTransformChain`]'s
/// composed pose can parent [`LiveMapStageRequest`]s.
pub(in crate::window) fn hand_transform_mat4(transform: &HandTransform) -> crate::Mat4 {
    let mut m = [[0.0_f32; 4]; 4];
    for (row, basis_row) in transform.basis.iter().enumerate() {
        for (col, value) in basis_row.iter().enumerate() {
            m[col][row] = *value;
        }
    }
    m[3] = [
        transform.offset[0],
        transform.offset[1],
        transform.offset[2],
        1.0,
    ];
    m
}
