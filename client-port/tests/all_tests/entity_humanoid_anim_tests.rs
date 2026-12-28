// SPDX-License-Identifier: LGPL-3.0-or-later

//! Vanilla `HumanoidModel.setupAnim` / `setupAttackAnimation` parity for the
//! biped rig family (audit `gfx-entity-model-jar-audit-20261129.md`, rows
//! ENTP-2..ENTP-5, plus the head rotation direction every family shares).
//!
//! Every golden below is the `1.21.1` `HumanoidModel` (`fvx`) formula read out
//! of `javap -p -c` on the pinned client jar
//! (sha1 `30c73b1c5da787909b2f73340419fdf13b9def88`); the offsets quoted next
//! to each case are the bytecode offsets of the `ldc`/`fmul` that produce it,
//! so the constant can be re-derived instead of trusted.

use std::f32::consts::PI;
use std::sync::{Mutex, MutexGuard};

use megu_client_mesh::entity_rig::{
    ARMOR_SLOT_ALL, ARMOR_SLOT_CHEST, ARMOR_SLOT_FEET, ARMOR_SLOT_HEAD, ARMOR_SLOT_LEGS,
    armor_shell_mesh, armor_shell_slot, build_entity_rig_mesh, build_entity_rig_mesh_with_pose,
    classify_entity_rig, entity_eye_height, elytra_wing_transform, entity_rig_orientation,
    humanoid_setup_anim, install_entity_rig_facts_from_json, part_transform,
    uninstall_entity_rig_facts, vanilla_player_body_pitch_deg, EntityPose, EntityRigArchetype,
    EntityRigPart, EntityRigPose, EntityTypeFacts, HumanoidAnim,
};
use megu_client_mesh::vanilla_plus_3d::{BoxUv, ExtrudedMesh, vanilla_box_face_uvs};

const EPS: f32 = 1e-5;

/// `HumanoidModel.setupAnim` walk constants, quoted here from the bytecode so
/// the production file carries no lookup table: phase `0.6662F`
/// (`fvx.setupAnim` offset 225), leg amplitude `1.4F` (offset 298), arm
/// amplitude `2.0F * 0.5F` (offsets 234/238).
const WALK_PHASE: f32 = 0.6662;
const LEG_AMPLITUDE: f32 = 1.4;

fn biped_pose(base: EntityPose) -> EntityRigPose {
    EntityRigPose::from(base)
}

fn parts(pose: EntityRigPose) -> Vec<(EntityRigPart, [f32; 3], [f32; 3])> {
    [
        EntityRigPart::Head,
        EntityRigPart::Torso,
        EntityRigPart::LeftArm,
        EntityRigPart::RightArm,
        EntityRigPart::LeftLeg,
        EntityRigPart::RightLeg,
    ]
    .into_iter()
    .map(|part| {
        let (rotation, offset) = part_transform(part, pose, EntityRigArchetype::Biped);
        (part, rotation, offset)
    })
    .collect()
}

fn rotation_of(pose: EntityRigPose, part: EntityRigPart) -> [f32; 3] {
    part_transform(part, pose, EntityRigArchetype::Biped).0
}

fn offset_of(pose: EntityRigPose, part: EntityRigPart) -> [f32; 3] {
    part_transform(part, pose, EntityRigArchetype::Biped).1
}

fn close(actual: f32, expected: f32, what: &str) {
    assert!(
        (actual - expected).abs() < EPS,
        "{what}: {actual} != {expected}"
    );
}

fn mesh_bounds(mesh: &ExtrudedMesh) -> ([f32; 3], [f32; 3]) {
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for quad in &mesh.quads {
        for point in &quad.positions {
            for axis in 0..3 {
                lo[axis] = lo[axis].min(point[axis]);
                hi[axis] = hi[axis].max(point[axis]);
            }
        }
    }
    (lo, hi)
}

fn rotate(angles: [f32; 3], point: [f32; 3]) -> [f32; 3] {
    let (sx, cx) = angles[0].sin_cos();
    let (sy, cy) = angles[1].sin_cos();
    let (sz, cz) = angles[2].sin_cos();
    let y = point[1] * cx - point[2] * sx;
    let z = point[1] * sx + point[2] * cx;
    let x2 = point[0] * cy + z * sy;
    let z2 = -point[0] * sy + z * cy;
    [x2 * cz - y * sz, x2 * sz + y * cz, z2]
}

fn apply_basis(m: [[f32; 3]; 3], p: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * p[0] + m[0][1] * p[1] + m[0][2] * p[2],
        m[1][0] * p[0] + m[1][1] * p[1] + m[1][2] * p[2],
        m[2][0] * p[0] + m[2][1] * p[1] + m[2][2] * p[2],
    ]
}

/// ENTP-2. `setupAnim` offsets 220-372: legs alternate on
/// `cos(limbSwing * 0.6662F)` at `1.4F` amplitude, arms run `2.0F * 0.5F` on
/// the opposite phase, and both legs carry Vanilla's static `±0.005F`
/// yaw/roll (offsets 334-372).
///
/// The rig authors Vanilla's mirrored model, so a Vanilla `xRot`/`yRot` reaches
/// the mesh negated and `zRot` unchanged.
#[test]
fn humanoid_walk_cycle_is_vanilla_phase_and_amplitude() {
    for (swing, amount) in [(1.0_f32, 1.0_f32), (0.37, 0.6), (2.9, 0.25)] {
        let pose = biped_pose(EntityPose {
            limb_swing: swing,
            limb_swing_amount: amount,
            ..EntityPose::default()
        });
        let phase = swing * WALK_PHASE;
        let vanilla_right_leg = phase.cos() * LEG_AMPLITUDE * amount;
        let vanilla_left_leg = (phase + PI).cos() * LEG_AMPLITUDE * amount;
        let vanilla_right_arm = (phase + PI).cos() * 2.0 * amount * 0.5;
        let vanilla_left_arm = phase.cos() * 2.0 * amount * 0.5;
        let right_leg = rotation_of(pose, EntityRigPart::RightLeg);
        let left_leg = rotation_of(pose, EntityRigPart::LeftLeg);
        close(
            right_leg[0],
            -vanilla_right_leg,
            "right leg swings on cos(0.6662*swing) at 1.4",
        );
        close(
            left_leg[0],
            -vanilla_left_leg,
            "left leg is the opposite phase",
        );
        close(
            rotation_of(pose, EntityRigPart::RightArm)[0],
            -vanilla_right_arm,
            "right arm is 2.0*0.5 and one phase behind the legs",
        );
        close(
            rotation_of(pose, EntityRigPart::LeftArm)[0],
            -vanilla_left_arm,
            "left arm mirrors the right",
        );
        close(right_leg[1], -0.005, "right leg static yaw");
        close(left_leg[1], 0.005, "left leg static yaw");
        close(right_leg[2], 0.005, "right leg static roll");
        close(left_leg[2], -0.005, "left leg static roll");
    }
    // The stride clock must be the phase-scaled one: one full cycle every
    // `2π/0.6662 ≈ 9.43` limb-swing radians, not every `2π`.
    let quarter_turn = biped_pose(EntityPose {
        limb_swing: 2.0 * PI,
        limb_swing_amount: 1.0,
        ..EntityPose::default()
    });
    assert!(
        rotation_of(quarter_turn, EntityRigPart::RightLeg)[0].abs() > 0.1,
        "a 2π limb swing is 42 % of a stride, not a zero crossing"
    );
}

/// ENTP-4. `setupAnim` offsets 372-469: a ridden biped's legs are *assigned*
/// `(-1.4137167, ±0.31415927, ±0.07853982)` and both arms pull back by
/// `-0.62831855`.
#[test]
fn humanoid_riding_pose_uses_the_vanilla_leg_and_arm_angles() {
    let standing = biped_pose(EntityPose {
        limb_swing_amount: 1.0,
        ..EntityPose::default()
    });
    let riding = biped_pose(EntityPose {
        limb_swing_amount: 1.0,
        riding: true,
        ..EntityPose::default()
    });
    let right_leg = rotation_of(riding, EntityRigPart::RightLeg);
    let left_leg = rotation_of(riding, EntityRigPart::LeftLeg);
    close(right_leg[0], 1.413_716_7, "riden right leg xRot");
    close(right_leg[1], -0.314_159_27, "riden right leg yRot");
    close(right_leg[2], 0.078_539_82, "riden right leg zRot");
    close(left_leg[0], 1.413_716_7, "riden left leg xRot");
    close(left_leg[1], 0.314_159_27, "riden left leg yRot");
    close(left_leg[2], -0.078_539_82, "riden left leg zRot");
    // The riding block adds its arm pull to whatever the walk cycle left.
    close(
        rotation_of(riding, EntityRigPart::RightArm)[0]
            - rotation_of(standing, EntityRigPart::RightArm)[0],
        0.628_318_55,
        "riden right arm pulls back by 0.62831855",
    );
    close(
        rotation_of(riding, EntityRigPart::LeftArm)[0]
            - rotation_of(standing, EntityRigPart::LeftArm)[0],
        0.628_318_55,
        "riden left arm pulls back by 0.62831855",
    );
    // Riding replaces the legs, so a legless `limb_swing` cannot leak through.
    let idle_rider = biped_pose(EntityPose {
        riding: true,
        ..EntityPose::default()
    });
    close(
        rotation_of(idle_rider, EntityRigPart::RightLeg)[0],
        1.413_716_7,
        "the riding pose does not depend on the walk clock",
    );
}

/// ENTP-5. `setupAttackAnimation` (`fvx` offsets 0-340) at `t = 0.5`:
/// `body.yRot = sin(√t · 2π) · 0.2`, the attacking hand takes
/// `-sin((1-(1-t)^4)·π) · 1.2 - sin(t·π)·-(headPitch - 0.7)·0.75`, the off hand
/// takes only `leftArm.xRot += body.yRot`, and the block ends with the
/// `sin(t·π)·-0.4` roll.
///
/// Asserted in Vanilla model space (the space the bytecode describes), then
/// once more through the rig conversion so the mirrored mapping is pinned.
#[test]
fn humanoid_attack_pose_matches_setup_attack_animation() {
    let t = 0.5_f32;
    let anim = HumanoidAnim {
        attack_time: t,
        right_handed: true,
        ..HumanoidAnim::default()
    };
    let pose = humanoid_setup_anim(anim);
    let body_yaw = (t.sqrt() * std::f32::consts::TAU).sin() * 0.2;
    close(body_yaw, -0.192_781, "sin(√0.5·2π)·0.2");
    close(pose.body.rotation[1], body_yaw, "body twist");
    let mut eased = 1.0 - t;
    eased *= eased;
    eased *= eased;
    let envelope = ((1.0 - eased) * PI).sin();
    let coupling = (t * PI).sin() * -(0.0 - 0.7) * 0.75;
    close(
        pose.right_arm.rotation[0],
        -(envelope * 1.2 + coupling),
        "attacking arm swings by the quartic envelope plus the head coupling",
    );
    close(
        pose.left_arm.rotation[0],
        body_yaw,
        "the off hand only takes body.yRot",
    );
    close(
        pose.right_arm.rotation[1],
        body_yaw * 3.0,
        "the attacking hand takes body.yRot from both blocks",
    );
    close(
        pose.left_arm.rotation[1],
        body_yaw,
        "the off hand takes body.yRot once",
    );
    close(
        pose.right_arm.rotation[2],
        (t * PI).sin() * -0.4,
        "attacking arm keeps Vanilla's -0.4 roll",
    );
    close(pose.left_arm.rotation[2], 0.0, "the off hand keeps its roll");
    // The hand offsets are the deltas from the `PartPose.offset(∓5, 2, 0)`
    // rest the rig bakes: `x = 5 - 5·cos(body.yRot)`, `z = 5·sin(body.yRot)`.
    close(
        pose.right_arm.offset[0],
        5.0 - body_yaw.cos() * 5.0,
        "hand x fan",
    );
    close(pose.right_arm.offset[2], body_yaw.sin() * 5.0, "hand z fan");
    close(
        pose.left_arm.offset[0],
        body_yaw.cos() * 5.0 - 5.0,
        "off hand x fan",
    );
    // The rig mirrors model space: X/Y negate, Z and the model-pixel scale
    // carry through.
    let rig = biped_pose(EntityPose {
        swing_progress: t,
        ..EntityPose::default()
    });
    let right = rotation_of(rig, EntityRigPart::RightArm);
    close(right[0], -pose.right_arm.rotation[0], "rig arm pitch");
    close(right[1], -pose.right_arm.rotation[1], "rig arm yaw");
    close(right[2], pose.right_arm.rotation[2], "rig arm roll");
    close(
        offset_of(rig, EntityRigPart::RightArm)[0],
        -pose.right_arm.offset[0] / 16.0,
        "rig hand x lift",
    );
    // No swing, no attack: the pose stays at rest.
    let calm = biped_pose(EntityPose::default());
    for part in [EntityRigPart::RightArm, EntityRigPart::LeftArm] {
        assert_eq!(rotation_of(calm, part)[2], 0.0);
        assert_eq!(offset_of(calm, part), [0.0; 3]);
    }
}

/// ENTP-3. `setupAnim` offsets 610-811: crouching assigns `body.xRot = 0.5`,
/// adds `0.4` to both arms, and translates the parts to `legs (±0, 12.2, 4.0)`,
/// `head y 4.2`, `body y 3.2`, `arms y 5.2` — all in model pixels over the
/// `PartPose.offset` rest the rig already bakes (arms 2, legs 12).
#[test]
fn humanoid_crouch_uses_the_vanilla_part_offsets() {
    let standing = biped_pose(EntityPose::default());
    let crouched = biped_pose(EntityPose {
        sneaking: true,
        ..EntityPose::default()
    });
    close(
        rotation_of(crouched, EntityRigPart::Torso)[0],
        -0.5,
        "crouching pitches the body forward by 0.5 rad",
    );
    for part in [EntityRigPart::LeftArm, EntityRigPart::RightArm] {
        close(
            rotation_of(crouched, part)[0] - rotation_of(standing, part)[0],
            -0.4,
            "both arms take the 0.4 crouch pitch",
        );
    }
    close(offset_of(crouched, EntityRigPart::Torso)[1], -3.2 / 16.0, "body y");
    close(offset_of(crouched, EntityRigPart::Head)[1], -4.2 / 16.0, "head y");
    for part in [EntityRigPart::LeftArm, EntityRigPart::RightArm] {
        close(offset_of(crouched, part)[1], -3.2 / 16.0, "arm y");
    }
    for part in [EntityRigPart::LeftLeg, EntityRigPart::RightLeg] {
        close(offset_of(crouched, part)[1], -0.2 / 16.0, "leg y");
        close(offset_of(crouched, part)[2], 4.0 / 16.0, "leg z");
    }
    // Audit oracle: the crouched head top drops `4.2/16 = 0.2625` blocks.
    let player = classify_entity_rig(128).expect("player rig");
    let standing_mesh = build_entity_rig_mesh_with_pose(player, standing);
    let crouched_mesh = build_entity_rig_mesh_with_pose(player, crouched);
    let (_, standing_hi) = mesh_bounds(&standing_mesh);
    let (_, crouched_hi) = mesh_bounds(&crouched_mesh);
    close(crouched_hi[1] - standing_hi[1], -0.2625, "crouched head top");
}

/// Every family shares the head rotation, and Vanilla's `(pitch, yaw)` reach
/// the mirrored rig negated (`HumanoidModel` `head.xRot`/`head.yRot` are
/// `headPitch`/`netHeadYaw` in degrees, and rig space is the mirror
/// `vanilla_box_face_uvs` documents).
///
/// The check is the *world* direction: at body yaw 0 a `netHeadYaw` of `+90`
/// is Vanilla's "look right", i.e. west (`-X`), and `headPitch` `+60` looks
/// down. Both are asserted through `entity_rig_orientation`, the same matrix
/// the staged mesh multiplies in.
#[test]
fn head_turns_toward_the_direction_the_wire_reports() {
    for (archetype, front) in [
        (EntityRigArchetype::Biped, [0.0, 0.0, -1.0]),
        (EntityRigArchetype::Quadruped, [0.0, 0.0, -1.0]),
    ] {
        let pose = EntityRigPose::from(EntityPose {
            head_yaw_deg: 90.0,
            ..EntityPose::default()
        });
        let (rig_rotation, _) = part_transform(EntityRigPart::Head, pose, archetype);
        let orientation = entity_rig_orientation(0.0);
        let world = apply_basis(orientation, rotate(rig_rotation, front));
        // `LivingEntityRenderer.render` clamps net head yaw to ±85° off the body axis.
        let clamped_rad = 85.0f32.to_radians();
        close(world[0], -clamped_rad.sin(), "yaw +90 clamps to +85 west");
        close(world[1], 0.0, "yaw +90 stays level");
        close(
            world[2],
            clamped_rad.cos(),
            "yaw +90 leaves cos(85°) south component",
        );

        let down = EntityRigPose::from(EntityPose {
            head_pitch_deg: 60.0,
            ..EntityPose::default()
        });
        let (rig_rotation, _) = part_transform(EntityRigPart::Head, down, archetype);
        let world = apply_basis(orientation, rotate(rig_rotation, front));
        assert!(
            world[1] < -0.5,
            "{archetype:?}: positive pitch must look down, got {world:?}"
        );
    }
}

/// The ported `HumanoidModel` state is what the constructor returns, so a
/// caller that only knows [`HumanoidAnim`] gets Vanilla's numbers too.
#[test]
fn humanoid_setup_anim_exposes_vanilla_model_space() {
    let pose = humanoid_setup_anim(HumanoidAnim {
        limb_swing: 1.0,
        limb_swing_amount: 1.0,
        head_yaw_deg: 0.0,
        head_pitch_deg: 0.0,
        attack_time: 0.0,
        right_handed: true,
        crouching: false,
        riding: false,
        ..HumanoidAnim::default()
    });
    close(pose.right_leg.rotation[0], WALK_PHASE.cos() * 1.4, "right leg");
    close(
        pose.left_leg.rotation[0],
        (WALK_PHASE + PI).cos() * 1.4,
        "left leg",
    );
    // Vanilla model space is Y-down: the crouch `y` offsets are positive there
    // and the rig converts them to a downward translation.
    let crouched = humanoid_setup_anim(HumanoidAnim {
        crouching: true,
        ..HumanoidAnim::default()
    });
    close(crouched.body.offset[1], 3.2, "vanilla body y");
    close(crouched.head.offset[1], 4.2, "vanilla head y");
    close(crouched.right_leg.offset[2], 4.0, "vanilla leg z");
}

/// A left-handed `LivingEntity` mirrors the attacking hand and the body twist
/// (`setupAttackAnimation` negates `body.yRot` and picks `getAttackArm`).
#[test]
fn left_handed_attack_mirrors_the_swing() {
    let right = humanoid_setup_anim(HumanoidAnim {
        attack_time: 0.4,
        right_handed: true,
        ..HumanoidAnim::default()
    });
    let left = humanoid_setup_anim(HumanoidAnim {
        attack_time: 0.4,
        right_handed: false,
        ..HumanoidAnim::default()
    });
    close(left.body.rotation[1], -right.body.rotation[1], "body twist");
    let roll = (0.4_f32 * PI).sin() * -0.4;
    close(left.left_arm.rotation[2], roll, "the left hand takes the roll");
    close(right.right_arm.rotation[2], roll, "the right hand takes the roll");
    close(left.right_arm.rotation[2], 0.0, "the off hand keeps its roll");
    close(right.left_arm.rotation[2], 0.0, "the off hand keeps its roll");
    // The attacking hand's own swing is the same either way; only the body
    // basis it is added to flips (`leftArm.xRot += body.yRot` runs before the
    // attack block, so it is subtracted back out here).
    close(
        right.right_arm.rotation[0],
        left.left_arm.rotation[0] - left.body.rotation[1],
        "the mirrored hand takes the same swing",
    );
    close(left.right_arm.rotation[0], 0.0, "the off hand keeps its pitch");
    close(
        left.left_arm.rotation[1],
        3.0 * left.body.rotation[1],
        "the attacking hand's yRot is body.yRot three times",
    );
    close(
        left.right_arm.rotation[1],
        left.body.rotation[1],
        "the off hand takes body.yRot once",
    );
}

/// The biped default (no swing, no crouch, no ride) has to be the rest pose:
/// a vanilla `HumanoidModel` with `limbSwingAmount = 0` leaves every limb at 0.
#[test]
fn idle_biped_rests_at_zero() {
    let pose = biped_pose(EntityPose::default());
    for (part, rotation, offset) in parts(pose) {
        match part {
            EntityRigPart::RightLeg => close(rotation[1], -0.005, "right leg yaw"),
            EntityRigPart::LeftLeg => close(rotation[1], 0.005, "left leg yaw"),
            _ => close(rotation[0], 0.0, "rest pitch"),
        }
        assert_eq!(offset, [0.0; 3], "{part:?} rest offset");
    }
    // Every rig still builds, animates and keeps its quads finite.
    for id in [128_u16, 114, 116, 119] {
        let spec = classify_entity_rig(id).expect("rig");
        let mesh = build_entity_rig_mesh(
            spec,
            EntityPose {
                limb_swing: 1.0,
                limb_swing_amount: 1.0,
                swing_progress: 0.5,
                riding: true,
                sneaking: true,
                ..EntityPose::default()
            },
        );
        assert!(!mesh.quads.is_empty(), "id {id}");
        assert!(mesh.quads.iter().all(|quad| quad
            .positions
            .iter()
            .flatten()
            .all(|value| value.is_finite())), "id {id}");
        assert!(mesh.quads.iter().all(|quad| quad
            .normal
            .iter()
            .all(|value| value.is_finite())), "id {id}");
    }
}

// ---------------------------------------------------------------------------
// W3-GFX-PLAYER-ARMOR-CAPE-ELYTRA: slim arms, second-layer skin boxes,
// per-slot armor shells, elytra wings and fall-flying/swimming body pitch.
// Bytecode owners: `fwp` PlayerModel, `fvh` ElytraModel, `gol`
// HumanoidArmorLayer, `goe` ElytraLayer, `gpo` PlayerRenderer.
// ---------------------------------------------------------------------------

fn player_spec() -> megu_client_mesh::entity_rig::EntityRigSpec {
    classify_entity_rig(128).expect("player rig spec")
}

/// UVs of every quad whose face net equals the Vanilla cube
/// `(model_size, tex_off, tex_size, mirror)` — the same engine the rig's
/// procedural boxes use, so a match pins the authored UV rectangle exactly.
fn quads_with_cube_uv(
    mesh: &ExtrudedMesh,
    model_size: [f32; 3],
    tex_off: [u16; 2],
    tex_size: [u16; 2],
    mirror: bool,
) -> Vec<[[f32; 2]; 4]> {
    let uv = BoxUv::new(tex_off[0], tex_off[1], tex_size[0], tex_size[1]).with_mirror(mirror);
    let expected: Vec<[[f32; 2]; 4]> = vanilla_box_face_uvs(model_size, uv).to_vec();
    mesh.quads
        .iter()
        .filter(|quad| expected.contains(&quad.uv))
        .map(|quad| quad.uv)
        .collect()
}

fn cube_quad_positions(
    mesh: &ExtrudedMesh,
    model_size: [f32; 3],
    tex_off: [u16; 2],
    tex_size: [u16; 2],
    mirror: bool,
) -> Vec<[f32; 3]> {
    let uv = BoxUv::new(tex_off[0], tex_off[1], tex_size[0], tex_size[1]).with_mirror(mirror);
    let expected: Vec<[[f32; 2]; 4]> = vanilla_box_face_uvs(model_size, uv).to_vec();
    mesh.quads
        .iter()
        .filter(|quad| expected.contains(&quad.uv))
        .flat_map(|quad| quad.positions)
        .collect()
}

fn x_span(points: &[[f32; 3]]) -> f32 {
    let lo = points.iter().map(|p| p[0]).fold(f32::INFINITY, f32::min);
    let hi = points.iter().map(|p| p[0]).fold(f32::NEG_INFINITY, f32::max);
    hi - lo
}

/// PSKIN-2. `PlayerModel(boolean slim)` (`fwp` 87-267) authors the slim arms
/// 3 px wide where the wide variant is 4 px; only the UV *net* changes with
/// the cube width, the texel origin stays `(40,16)`/`(32,48)` on the 64x64
/// player sheet.
#[test]
fn player_slim_arms_are_three_pixels_wide_with_slim_uv_net() {
    let spec = player_spec();
    let wide = build_entity_rig_mesh(spec, EntityPose::default());
    let slim = build_entity_rig_mesh(
        spec,
        EntityPose {
            slim_arms: true,
            ..EntityPose::default()
        },
    );
    for (arm, tex_off) in [("right", [40_u16, 16_u16]), ("left", [32, 48])] {
        let wide_uvs = quads_with_cube_uv(&wide, [4.0, 12.0, 4.0], tex_off, [64, 64], false);
        let slim_uvs = quads_with_cube_uv(&slim, [3.0, 12.0, 4.0], tex_off, [64, 64], false);
        assert_eq!(wide_uvs.len(), 6, "{arm}: wide arm is one 4x12x4 cube");
        assert_eq!(slim_uvs.len(), 6, "{arm}: slim arm is one 3x12x4 cube");
        // Only the +X side face (depth 4 × height 12) shares its UV rect
        // between a 3×12×4 slim net and a 4×12×4 wide net; all width-bearing
        // faces (+Y/-Y/+Z/-Z/-X) must shift to the 3 px net.
        assert!(
            quads_with_cube_uv(&slim, [4.0, 12.0, 4.0], tex_off, [64, 64], false).len() <= 1,
            "{arm}: the slim build must not keep the 4 px net"
        );
        let wide_span = x_span(&cube_quad_positions(
            &wide, [4.0, 12.0, 4.0], tex_off, [64, 64], false,
        ));
        let slim_span = x_span(&cube_quad_positions(
            &slim, [3.0, 12.0, 4.0], tex_off, [64, 64], false,
        ));
        close(slim_span / wide_span, 0.75, "{arm}: slim arm is 3/4 of the wide arm width");
    }
    // Other bipeds have no slim variant: the flag must not leak sideways.
    let zombie = classify_entity_rig(124).expect("zombie rig");
    let zombie_wide = build_entity_rig_mesh(zombie, EntityPose::default());
    let zombie_slim = build_entity_rig_mesh(
        zombie,
        EntityPose {
            slim_arms: true,
            ..EntityPose::default()
        },
    );
    assert_eq!(zombie_wide, zombie_slim, "slim_arms is player-only");
}

/// PSKIN-3. `PlayerModel.createMesh` (`fwp` 268-380) adds six second-layer
/// boxes — `hat` (32,0 +0.5 px), `jacket` (16,32 +0.25 px), `left_sleeve`
/// (48,48), `right_sleeve` (40,32), `left_pants` (0,48), `right_pants`
/// (0,32) — gated on the skin-layers flag and articulated with their parent.
#[test]
fn player_second_layer_boxes_match_vanilla_dims_uvs_and_inflate() {
    let spec = player_spec();
    let base = build_entity_rig_mesh(spec, EntityPose::default());
    let layered = build_entity_rig_mesh(
        spec,
        EntityPose {
            enable_skin_3d_layers: true,
            ..EntityPose::default()
        },
    );
    assert_eq!(layered.quad_count(), base.quad_count() + 36, "six overlay boxes");
    let cases: [([f32; 3], [u16; 2], &str); 6] = [
        ([8.0, 8.0, 8.0], [32, 0], "hat"),
        ([8.0, 12.0, 4.0], [16, 32], "jacket"),
        ([4.0, 12.0, 4.0], [48, 48], "left_sleeve"),
        ([4.0, 12.0, 4.0], [40, 32], "right_sleeve"),
        ([4.0, 12.0, 4.0], [0, 48], "left_pants"),
        ([4.0, 12.0, 4.0], [0, 32], "right_pants"),
    ];
    for (model_size, tex_off, name) in cases {
        let uvs = quads_with_cube_uv(&layered, model_size, tex_off, [64, 64], false);
        assert_eq!(uvs.len(), 6, "{name}: exactly one overlay cube");
    }
    // Vanilla inflates (`PlayerRenderer.scale = 0.9375f`): hat +0.5 px, the
    // rest +0.25 px in player model pixels (`0.9375 / 16.0` blocks/px). The
    // overlay span must exceed its base part span by exactly twice the inflate
    // on every axis the cube shares.
    let player_px = 0.9375 / 16.0;
    let hat_span = x_span(&cube_quad_positions(
        &layered, [8.0, 8.0, 8.0], [32, 0], [64, 64], false,
    ));
    let head_span = x_span(&cube_quad_positions(
        &layered, [8.0, 8.0, 8.0], [0, 0], [64, 64], false,
    ));
    close(hat_span - head_span, 2.0 * 0.5 * player_px, "hat inflate +0.5px");
    let jacket_span = x_span(&cube_quad_positions(
        &layered, [8.0, 12.0, 4.0], [16, 32], [64, 64], false,
    ));
    let torso_span = x_span(&cube_quad_positions(
        &layered, [8.0, 12.0, 4.0], [16, 16], [64, 64], false,
    ));
    close(
        jacket_span - torso_span,
        2.0 * 0.25 * player_px,
        "jacket inflate +0.25px",
    );
    // Slim sleeves follow the slim arm width (`fwp` slim arm = 3 px).
    let slim_layered = build_entity_rig_mesh(
        spec,
        EntityPose {
            enable_skin_3d_layers: true,
            slim_arms: true,
            ..EntityPose::default()
        },
    );
    for tex_off in [[48_u16, 48_u16], [40, 32]] {
        assert_eq!(
            quads_with_cube_uv(&slim_layered, [3.0, 12.0, 4.0], tex_off, [64, 64], false).len(),
            6,
            "slim sleeve at {tex_off:?} uses the 3 px net"
        );
    }
}

/// PARM-2. `HumanoidArmorLayer.setPartVisibility` (`gol` 87-249) paints head
/// shells for HEAD, torso+arms for CHEST, torso+legs layer-2 for LEGS and
/// legs layer-1 for FEET — never the whole rig for a lone piece.
#[test]
fn armor_shells_follow_vanilla_equipment_slot_visibility() {
    let spec = player_spec();
    let build = |slots: u8| {
        build_entity_rig_mesh_with_pose(
            spec,
            EntityRigPose {
                armor_visible: true,
                armor_slots: slots,
                ..EntityRigPose::from(EntityPose::default())
            },
        )
    };
    let shells = |slots: u8| armor_shell_mesh(&build(slots));
    // Helmet only: every shell quad decodes to HEAD and there are no
    // phantom boots/chestplate quads anywhere in the mesh.
    let helmet = shells(ARMOR_SLOT_HEAD);
    assert_eq!(helmet.quads.len(), 6, "one head shell box");
    assert!(helmet
        .quads
        .iter()
        .all(|quad| armor_shell_slot(quad.tint_index) == Some(ARMOR_SLOT_HEAD)));
    // Unspecified mask keeps the historical whole-armor behaviour.
    let all = shells(0);
    for slot in [ARMOR_SLOT_HEAD, ARMOR_SLOT_CHEST, ARMOR_SLOT_LEGS, ARMOR_SLOT_FEET] {
        assert!(all.quads.iter().any(|quad| armor_shell_slot(quad.tint_index)
            .is_some_and(|mask| mask & slot != 0)));
    }
    // CHEST paints torso + both arms (3 boxes), LEGS torso + both legs
    // (layer-2 geometry), FEET the two leg boxes (layer-1 geometry).
    assert_eq!(shells(ARMOR_SLOT_CHEST).quads.len(), 18);
    assert_eq!(shells(ARMOR_SLOT_LEGS).quads.len(), 18);
    assert_eq!(shells(ARMOR_SLOT_FEET).quads.len(), 12);
    // A combined mask unions the groups; LEG+FEET shares the leg boxes but
    // tags them per slot, so each leg quad still decodes one mask.
    let legs_feet = shells(ARMOR_SLOT_LEGS | ARMOR_SLOT_FEET);
    assert!(legs_feet
        .quads
        .iter()
        .all(|quad| armor_shell_slot(quad.tint_index)
            .is_some_and(|mask| mask & (ARMOR_SLOT_LEGS | ARMOR_SLOT_FEET) != 0)));
    assert!(legs_feet.quads.iter().any(|quad| armor_shell_slot(quad.tint_index)
        == Some(ARMOR_SLOT_LEGS)));
    assert!(legs_feet.quads.iter().any(|quad| armor_shell_slot(quad.tint_index)
        == Some(ARMOR_SLOT_FEET)));
    // The bare pre-transport marker still decodes as the full set.
    assert_eq!(armor_shell_slot(20), Some(ARMOR_SLOT_ALL));
}

/// PCAPE-4. `ElytraModel` (`fvh`) authors two mirrored `10x20x2` wing boxes
/// at `texOffs(22,0)` on the 64x32 elytra sheet; `ElytraLayer` (`goe`)
/// renders them whenever the chest slot holds an elytra.
#[test]
fn elytra_wings_emit_vanilla_geometry_and_pose_angles() {
    let spec = player_spec();
    let plain = build_entity_rig_mesh(spec, EntityPose::default());
    let equipped = build_entity_rig_mesh_with_pose(
        spec,
        EntityRigPose {
            elytra_equipped: true,
            ..EntityRigPose::from(EntityPose::default())
        },
    );
    assert_eq!(equipped.quads.len(), plain.quads.len() + 12, "two wing boxes");
    // Wing span: the wings reach well past the arm line (|x| > 0.4 for the
    // 0.6-wide player spec).
    let (equipped_lo, equipped_hi) = mesh_bounds(&equipped);
    let wing_reach = equipped_lo[0].abs().max(equipped_hi[0].abs());
    let (plain_lo, plain_hi) = mesh_bounds(&plain);
    let body_reach = plain_lo[0].abs().max(plain_hi[0].abs());
    assert!(wing_reach > body_reach + 0.2, "elytra wings extend past the arms");

    // Rest pose (`fvh` createBodyLayer + setupAnim defaults).
    let rest = EntityRigPose::from(EntityPose::default());
    let left = elytra_wing_transform(-1.0, rest, 1.8);
    let right = elytra_wing_transform(1.0, rest, 1.8);
    close(left.0[0], -0.261_799_4, "left wing xRot");
    close(left.0[2], -0.261_799_4, "left wing zRot");
    close(right.0[0], -0.261_799_4, "right wing xRot");
    close(right.0[2], 0.261_799_4, "right wing zRot mirrors");
    // Fall-flying at full amount (fallFlyTicks^2/100 clamped to 1):
    // xRot += 0.34906584, zRot += -1.5707964 (left, mirrored right).
    let flying = EntityRigPose::from(EntityPose {
        elytra_flying: true,
        fall_fly_ticks: 10.0,
        ..EntityPose::default()
    });
    let fly_left = elytra_wing_transform(-1.0, flying, 1.8);
    close(fly_left.0[0], -(0.261_799_4 + 0.349_065_84), "flying left xRot opens");
    close(fly_left.0[2], -(0.261_799_4 + std::f32::consts::FRAC_PI_2), "flying left zRot opens");
    let fly_right = elytra_wing_transform(1.0, flying, 1.8);
    close(fly_right.0[2], 0.261_799_4 + std::f32::consts::FRAC_PI_2, "flying right zRot mirrors");
    // Sneaking (not flying): the tucked pose plus the 3 px root drop.
    let sneaking = EntityRigPose::from(EntityPose {
        sneaking: true,
        ..EntityPose::default()
    });
    let sneak_left = elytra_wing_transform(-1.0, sneaking, 1.8);
    close(sneak_left.0[0], -0.698_131_7, "sneak left xRot");
    close(sneak_left.0[1], -0.087_266_46, "sneak left yRot");
    close(sneak_left.0[2], -std::f32::consts::FRAC_PI_4, "sneak left zRot");
    close(sneak_left.1[1], -3.0 * 1.8 / 32.0, "sneak drops the wing root 3 px");
    // Non-player rigs never grow elytra wings.
    let zombie = classify_entity_rig(124).expect("zombie rig");
    let zombie_wings = build_entity_rig_mesh_with_pose(
        zombie,
        EntityRigPose {
            elytra_equipped: true,
            ..EntityRigPose::from(EntityPose::default())
        },
    );
    assert_eq!(
        zombie_wings,
        build_entity_rig_mesh_with_pose(zombie, EntityRigPose::from(EntityPose::default())),
        "elytra_equipped is player-only"
    );
}

/// PPOSE-1. `PlayerRenderer.setupRotations` (`gpo` 527-687): fall-flying
/// pitches the whole model by `clamp(fallFlyTicks^2/100) * (-90 - xRot)` and
/// swimming lerps toward `-90`/`viewXRot` by `swimAmount`.
#[test]
fn fall_flying_and_swimming_body_pitch_matches_player_renderer() {
    // Fall-flying: ticks^2/100 clamped, times (-90 - view pitch).
    let base = EntityPose {
        elytra_flying: true,
        fall_fly_ticks: 10.0,
        ..EntityPose::default()
    };
    close(
        vanilla_player_body_pitch_deg(&base).unwrap(),
        -90.0,
        "full fall-fly amount pitches -90 at level view",
    );
    let half = EntityPose {
        fall_fly_ticks: 5.0,
        ..base
    };
    close(
        vanilla_player_body_pitch_deg(&half).unwrap(),
        -22.5,
        "ticks^2/100 = 0.25",
    );
    let looking = EntityPose {
        head_pitch_deg: 30.0,
        ..base
    };
    close(
        vanilla_player_body_pitch_deg(&looking).unwrap(),
        -120.0,
        "pitch follows -90 - viewXRot",
    );
    // Swimming: rotLerp(swimAmount, start, viewXRot), start = -90 - xRot
    // when visually swimming else -90.
    let swim = EntityPose {
        swimming: true,
        swim_amount: 1.0,
        ..EntityPose::default()
    };
    close(
        vanilla_player_body_pitch_deg(&swim).unwrap(),
        0.0,
        "full swim adopts the view pitch",
    );
    let swim_look = EntityPose {
        head_pitch_deg: 30.0,
        ..swim
    };
    close(
        vanilla_player_body_pitch_deg(&swim_look).unwrap(),
        30.0,
        "full swim at +30 pitch tilts the body +30",
    );
    let half_swim = EntityPose {
        swim_amount: 0.5,
        ..swim_look
    };
    close(
        vanilla_player_body_pitch_deg(&half_swim).unwrap(),
        -45.0,
        "half swim lerps -120 -> +30 to -45",
    );
    // Upright idle has no body pitch at all.
    assert_eq!(vanilla_player_body_pitch_deg(&EntityPose::default()), None);

    // The pitch is a whole-model rotation about the entity origin: at full
    // fall-fly amount the player's head top collapses from standing height
    // to near ground level.
    let spec = player_spec();
    let standing = build_entity_rig_mesh(spec, EntityPose::default());
    let flying = build_entity_rig_mesh(
        spec,
        EntityPose {
            elytra_flying: true,
            fall_fly_ticks: 10.0,
            ..EntityPose::default()
        },
    );
    let (_, standing_hi) = mesh_bounds(&standing);
    let (_, flying_hi) = mesh_bounds(&flying);
    assert!(
        flying_hi[1] < standing_hi[1] * 0.5,
        "fall-flying pitches the body horizontal: {flying_hi:?} vs {standing_hi:?}"
    );
    // Swimming at full amount with a steep view pitch tilts the mesh
    // through the rig's mirrored x axis.
    let swimming = build_entity_rig_mesh(
        spec,
        EntityPose {
            swimming: true,
            swim_amount: 1.0,
            head_pitch_deg: 60.0,
            ..EntityPose::default()
        },
    );
    let (_, swim_hi) = mesh_bounds(&swimming);
    assert!(swim_hi[1] < standing_hi[1], "swimming pitch lowers the head top");
    // Non-player rigs never take the player renderer's body pitch: the
    // fall-fly tick count and swim amount must not move their mesh (the
    // elytra/swim arm glide is a separate, pre-existing rig convention).
    let zombie = classify_entity_rig(124).expect("zombie rig");
    assert_eq!(
        build_entity_rig_mesh(
            zombie,
            EntityPose {
                elytra_flying: true,
                fall_fly_ticks: 10.0,
                ..EntityPose::default()
            },
        ),
        build_entity_rig_mesh(
            zombie,
            EntityPose {
                elytra_flying: true,
                fall_fly_ticks: 0.0,
                ..EntityPose::default()
            },
        ),
        "fall_fly_ticks is player-only"
    );
    // `HumanoidModel.setupAnim` (`fud.a:105,192`) applies `swimAmount` to every
    // humanoid rig (including zombies), whereas `PlayerRenderer.setupRotations`
    // body pitch (`fall_fly_ticks`) is player-only.
    assert_ne!(
        build_entity_rig_mesh(
            zombie,
            EntityPose {
                swimming: true,
                swim_amount: 1.0,
                head_pitch_deg: 60.0,
                ..EntityPose::default()
            },
        ),
        build_entity_rig_mesh(
            zombie,
            EntityPose {
                swimming: true,
                swim_amount: 0.0,
                head_pitch_deg: 60.0,
                ..EntityPose::default()
            },
        ),
        "HumanoidModel.setupAnim applies swim_amount to all bipeds"
    );
}

// ---------------------------------------------------------------------------
// `assets/vanilla_world_facts_1211.json` — the entity-size data path
// ---------------------------------------------------------------------------

/// The install slot is process-wide, so the two fact tests take turns and each
/// one drops its install before the next starts.
static FACTS_LOCK: Mutex<()> = Mutex::new(());

fn facts_lock() -> MutexGuard<'static, ()> {
    FACTS_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Drops the explicit install even when an assertion panics, so a failing fact
/// test cannot leave every later rig test on sentinel dimensions.
struct FactsOnLoan;

impl Drop for FactsOnLoan {
    fn drop(&mut self) {
        uninstall_entity_rig_facts();
    }
}

/// The generated world-facts artifact, or `None` with the reason printed.
///
/// `assets/**` is gitignored, so a clean-room checkout carries no artifact and
/// the artifact assertions skip instead of passing silently.
fn world_facts_artifact() -> Option<String> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../assets/vanilla_world_facts_1211.json");
    match std::fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("skip: {} is not generated", path.display());
            None
        }
        Err(error) => panic!("cannot read {}: {error}", path.display()),
    }
}

/// One artifact document carrying `rows`, with the provenance fields
/// `tools/vanilla_world_facts.py` writes.
fn facts_document(rows: &str) -> String {
    format!(
        r#"{{
        "format": 1,
        "minecraft": "1.21.1",
        "jar_sha1": "30c73b1c5da787909b2f73340419fdf13b9def88",
        "generated_by": "tools/vanilla_world_facts.py",
        "extractor_version": 2,
        "entity_types": [{rows}]
    }}"#
    )
}

/// One `entity_types` row back as JSON, so a test can install a document that
/// differs from the artifact in exactly the row it names.
fn row_json(row: &EntityTypeFacts) -> String {
    format!(
        concat!(
            r#"{{"id":{:?},"width":{:?},"height":{:?},"eye_height":{},"#,
            r#""category":{:?},"fire_immune":{},"client_tracking_range":{},"#,
            r#""max_health":{}}}"#,
        ),
        row.id,
        row.width,
        row.height,
        row.eye_height
            .map_or_else(|| "null".to_owned(), |value| format!("{value:?}")),
        row.category,
        row.fire_immune,
        row.client_tracking_range,
        row.max_health
            .map_or_else(|| "null".to_owned(), |value| format!("{value:?}")),
    )
}

/// `entity_types` is the dimension authority: every protocol-767 id must report
/// the row the extractor read out of `EntityType.<clinit>`, not a literal in
/// this crate. The allay is the jar's first builder registration, so its row is
/// pinned here against the same values `visual_facts` pins for the artifact.
#[test]
fn entity_rig_dimensions_come_from_the_generated_world_facts() {
    let _lock = facts_lock();
    let _loan = FactsOnLoan;
    let Some(text) = world_facts_artifact() else {
        return;
    };
    let facts =
        install_entity_rig_facts_from_json(&text).expect("the generated artifact must parse");
    assert_eq!(facts.len(), 130, "every protocol id needs a row");
    assert_eq!(
        facts.source(),
        std::path::Path::new("vanilla_world_facts_1211.json")
    );

    let allay = facts.entity(0).expect("allay row");
    assert_eq!(allay.id, "minecraft:allay");
    assert_eq!((allay.width, allay.height), (0.35, 0.6));
    assert_eq!(allay.eye_height, Some(0.36));

    // The player row pins one value per parsed field: the `sized` pair, the
    // `eyeHeight` override, the `MobCategory` and the non-default tracking range.
    let player = facts.entity(128).expect("player row");
    assert_eq!((player.width, player.height), (0.6, 1.8));
    assert_eq!(player.eye_height, Some(1.62));
    assert_eq!(player.category, "MISC");
    assert_eq!(player.client_tracking_range, 32);
    assert!(!player.fire_immune);

    // `eye_height` is present only where the builder calls `eyeHeight`, so
    // "absent" and "zero" have to stay distinguishable: the creeper only sizes,
    // the armor stand and the ghast override, and a breeze wind charge sets zero.
    let creeper = facts.entity(23).expect("creeper row");
    assert_eq!(creeper.eye_height, None, "the creeper only sizes");
    let stand = facts.entity(3).expect("armor stand row");
    assert_eq!((stand.width, stand.height), (0.5, 1.975));
    assert_eq!(stand.eye_height, Some(1.7775));
    assert_eq!(facts.entity(45).expect("ghast row").eye_height, Some(2.6));
    assert_eq!(
        facts.entity(13).expect("wind charge row").eye_height,
        Some(0.0),
        "zero eye height is a value, not an absent one"
    );

    for id in 0..=129u16 {
        let spec = classify_entity_rig(id).expect("protocol id must classify");
        let row = facts.entity(id).expect("artifact row");
        assert_eq!(spec.name, row.id.as_str(), "id {id}");
        assert_eq!((spec.width, spec.height), (row.width, row.height), "id {id}");
        assert_eq!(entity_eye_height(id), row.eye_height, "id {id}");
    }
    assert!(facts.entity(130).is_none());
}

/// `install_entity_rig_facts_from_json` is the seam those dimensions ride: a
/// sentinel row must reach `classify_entity_rig` and `entity_eye_height`, and
/// the ids the document does not carry must keep the pinned clean-room sizes.
#[test]
fn installed_world_facts_supply_the_entity_rig_dimensions() {
    let _lock = facts_lock();
    let _loan = FactsOnLoan;

    // Re-emit the artifact's own rows so the install perturbs exactly one id.
    // Without an artifact (clean-room) the document carries that row alone, and
    // every other id reads the clean-room table as it did before the install.
    let artifact = world_facts_artifact();
    let has_artifact = artifact.is_some();
    let mut rows: Vec<String> = artifact
        .map(|text| {
            install_entity_rig_facts_from_json(&text).expect("the generated artifact must parse")
        })
        .map(|facts| {
            facts
                .rows()
                .filter(|row| row.id != "minecraft:fishing_bobber")
                .map(row_json)
                .collect()
        })
        .unwrap_or_default();
    rows.push(
        concat!(
            r#"{"id":"minecraft:fishing_bobber","width":3.5,"height":4.5,"#,
            r#""eye_height":4.25,"category":"MISC","fire_immune":true,"#,
            r#""client_tracking_range":12}"#,
        )
        .to_owned(),
    );
    let installed = install_entity_rig_facts_from_json(&facts_document(&rows.join(",")))
        .expect("the sentinel document must parse");

    // With `vanilla_world_facts_1211.json` on disk, canonical protocol-767
    // order places `minecraft:fishing_bobber` at id 129; on a clean-room
    // checkout without generated assets, `EntityRigFacts::parse` indexes rows
    // positionally (slot 0 for this single-row sentinel document).
    let bobber_id = installed
        .index_of_path("fishing_bobber")
        .expect("sentinel row must be indexed");
    if has_artifact {
        assert_eq!(bobber_id, 129);
    }

    let bobber = installed.entity(bobber_id).expect("sentinel row");
    assert_eq!((bobber.width, bobber.height), (3.5, 4.5));
    assert_eq!(bobber.eye_height, Some(4.25));
    assert!(bobber.fire_immune);
    assert_eq!(bobber.client_tracking_range, 12);

    let spec = classify_entity_rig(bobber_id).expect("bobber rig");
    assert_eq!(
        (spec.width, spec.height),
        (3.5, 4.5),
        "the installed row is the dimension the rig reports"
    );
    assert_eq!(entity_eye_height(bobber_id), Some(4.25));

    // An id the document omits keeps the pinned collision size, so the artifact
    // is a per-row override and not an all-or-nothing switch.
    assert_eq!(classify_entity_rig(31).expect("dragon rig").width, 16.0);
}
