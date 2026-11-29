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

use megu_client_mesh::entity_rig::{
    build_entity_rig_mesh, build_entity_rig_mesh_with_pose, classify_entity_rig,
    entity_rig_orientation, humanoid_setup_anim, part_transform, EntityPose, EntityRigArchetype,
    EntityRigPart, EntityRigPose, HumanoidAnim,
};
use megu_client_mesh::vanilla_plus_3d::ExtrudedMesh;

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
    let body_yaw = (t.sqrt() * 6.283_185_5).sin() * 0.2;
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
        close(world[0], -1.0, "yaw +90 must look west");
        close(world[1], 0.0, "yaw +90 stays level");
        close(world[2], 0.0, "yaw +90 leaves no south component");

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
