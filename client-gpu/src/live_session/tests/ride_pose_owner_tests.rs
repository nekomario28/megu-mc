// SPDX-License-Identifier: LGPL-3.0-or-later
//! `live_session::ride_pose_owner_tests` regression suite.

#![allow(unused_imports)]

use super::super::*;
use super::*;

use super::*;

const TICK: f32 = 0.05;

fn entity_type_id(name: &str) -> i32 {
    let table = megu_proto::ProtocolTable::v767_builtin();
    let id = (0..512u32)
        .find(|id| table.registry_name("minecraft:entity_type", *id) == Some(name))
        .unwrap_or_else(|| panic!("{name} has a protocol-767 registry id"));
    i32::try_from(id).expect("entity type ids fit i32")
}

fn playing_with_queue() -> (LiveSession, std::sync::mpsc::Receiver<WorkerCommand>) {
    let (_tx, incoming) = mpsc::sync_channel(8);
    let (outgoing, rx) = mpsc::sync_channel(64);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.status = SessionStatus::Playing;
    live.player_entity_id = Some(11);
    live.pose = Some(PlayerPose {
        feet: [0.5, 64.0, 0.5],
        yaw: 0.0,
        pitch: 0.0,
    });
    (live, rx)
}

fn seed_ridden_mount(live: &mut LiveSession, at: [f64; 3]) {
    live.apply_event(ClientPlayEvent::Play(PlayEvent::AddEntity {
        eid: 21,
        uuid: [7; 16],
        entity_type: entity_type_id("minecraft:horse"),
        x: at[0],
        y: at[1],
        z: at[2],
        pitch: 0.0,
        yaw: 0.0,
        head_yaw: 0.0,
        data: 0,
        vx: 0.0,
        vy: 0.0,
        vz: 0.0,
    }))
    .expect("mount spawn");
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetPassengers {
        vehicle: 21,
        passengers: vec![11],
    }))
    .expect("seat assignment");
    assert_eq!(live.riding_vehicle_id(), Some(21));
}

fn move_mount(live: &mut LiveSession, to: [f64; 3]) {
    live.apply_event(ClientPlayEvent::Play(PlayEvent::TeleportEntity {
        eid: 21,
        x: to[0],
        y: to[1],
        z: to[2],
        yaw: 0.0,
        pitch: 0.0,
        on_ground: true,
    }))
    .expect("mount teleport");
}

fn seated_frame(live: &mut LiveSession, dt: f32, forward: f32, strafe: f32) -> RenderFramePose {
    let output = live
        .step_local_player_physics(dt, forward, strafe, false, false, true, 0.0, 0.0)
        .expect("a playing session steps physics");
    RenderFramePose::new(
        output.pose.feet,
        output.eye_height,
        output.pose.yaw,
        output.pose.pitch,
    )
}

#[test]
fn a_seated_player_is_moved_by_the_mount_and_never_by_the_walk_prediction() {
    let (mut live, rx) = playing_with_queue();
    seed_ridden_mount(&mut live, [4.5, 64.0, 0.5]);
    // The seat transition is published to the network half exactly once:
    // from here the worker sends `move_player_rot`, never a position.
    assert!(
        matches!(rx.try_recv(), Ok(WorkerCommand::RideSeat { seated: true })),
        "taking a seat must retarget the movement packet"
    );

    for frame in 0..40 {
        seated_frame(&mut live, TICK, 1.0, 1.0);
        assert!(
            !matches!(rx.try_recv(), Ok(WorkerCommand::Movement { .. })),
            "frame {frame}: a seated player must not claim its own position \
                 (`LocalPlayer.tick` sends a rotation packet, not a position one)"
        );
    }

    assert_eq!(
        live.pose.expect("pose").feet,
        [4.5, 64.0, 0.5],
        "held movement input must not walk the camera off the seat"
    );
    assert_eq!(
        live.physics_state.vel, [0.0; 3],
        "`Entity.rideTick` zeroes a passenger's delta movement every tick"
    );
    assert_eq!(
        live.physics_state.fall_distance, 0.0,
        "a carried passenger accrues no fall distance"
    );
    assert_eq!(
        live.pose.expect("pose").feet,
        live.riding_vehicle_position().expect("tracked mount"),
        "the mount is the seat anchor the client can prove"
    );

    // The mount moving is the only thing that moves the passenger.
    move_mount(&mut live, [6.5, 64.0, 2.5]);
    seated_frame(&mut live, TICK, 1.0, 1.0);
    assert_eq!(
        live.pose.expect("pose").feet,
        [6.5, 64.0, 2.5],
        "the passenger follows the mount on the tick the mount moved"
    );
    assert!(
        !matches!(rx.try_recv(), Ok(WorkerCommand::Movement { .. })),
        "following the mount must not queue a position packet either"
    );
}

#[test]
fn a_player_position_packet_while_riding_is_counted_and_becomes_the_seat_offset() {
    let (mut live, _rx) = playing_with_queue();
    seed_ridden_mount(&mut live, [4.5, 64.0, 0.5]);
    seated_frame(&mut live, TICK, 0.0, 0.0);
    assert_eq!(live.pose.expect("pose").feet, [4.5, 64.0, 0.5]);
    assert_eq!(live.ride_setbacks, 0, "nothing has been corrected yet");

    // The server re-seats the passenger above the mount's feet (the vanilla
    // horse attachment) and reports that pose as a position packet.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::Teleport(TeleportSync {
        x: 4.5,
        y: 65.15,
        z: 0.5,
        yaw: 0.0,
        pitch: 0.0,
        flags: 0,
        teleport_id: 7,
    })))
    .expect("player position packet");
    assert_eq!(
        live.ride_setbacks, 1,
        "a correction while riding is counted"
    );
    assert_eq!(
        live.pose.expect("pose").feet,
        [4.5, 64.0, 0.5],
        "the packet corrects the seat; it must not become a second pose writer"
    );

    // The seat is still the only writer: the mount moves and the passenger
    // lands on the server's own seat, not on the mount's origin.
    move_mount(&mut live, [5.5, 64.0, 0.5]);
    seated_frame(&mut live, TICK, 0.0, 0.0);
    let feet = live.pose.expect("pose").feet;
    assert!(
        (feet[0] - 5.5).abs() < 1e-9 && (feet[2] - 0.5).abs() < 1e-9,
        "the seat must follow the mount horizontally, got {feet:?}"
    );
    assert!(
        (feet[1] - 65.15).abs() < 1e-9,
        "the learned 1.15 seat attachment must carry over, got {feet:?}"
    );
}

#[test]
fn the_ride_camera_interpolates_the_seat_once_per_tick() {
    let (mut live, _rx) = playing_with_queue();
    seed_ridden_mount(&mut live, [4.5, 64.0, 0.5]);
    // 60 Hz frames are exactly three per 20 Hz tick, so in steady state
    // each frame carries a third of one tick's mount motion.
    let per_tick = 0.5;
    let frame = 1.0 / 60.0;
    let mut mount_z = 0.5;
    let mut previous = seated_frame(&mut live, frame, 0.0, 0.0).feet[2];
    let mut steps = Vec::new();
    // The first ticks after the seat binds still render the pre-seat pose,
    // which is fixture transient, not ride motion: warm two tick groups.
    for _ in 0..2 {
        mount_z += per_tick;
        move_mount(&mut live, [4.5, 64.0, mount_z]);
        for _ in 0..3 {
            previous = seated_frame(&mut live, frame, 0.0, 0.0).feet[2];
        }
    }
    let mut ticks = 0;
    for _ in 0..60 {
        mount_z += per_tick;
        move_mount(&mut live, [4.5, 64.0, mount_z]);
        ticks += 1;
        for _ in 0..3 {
            let z = seated_frame(&mut live, frame, 0.0, 0.0).feet[2];
            steps.push(z - previous);
            previous = z;
        }
    }
    let min = steps.iter().copied().fold(f64::INFINITY, f64::min);
    let max = steps.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    assert!(
        min >= -1e-9,
        "the ride camera must never move backwards, saw {min}"
    );
    assert!(
        max / min.max(1e-9) < 1.10,
        "one interpolator per tick: the frame step must stay uniform \
             (min {min}, max {max})"
    );
    for &step in &steps {
        assert!(
            (step - per_tick / 3.0).abs() < 1e-5,
            "each frame must carry a third of one tick's mount motion, \
                 got {step} for {per_tick}/3"
        );
    }
    let total: f64 = steps.iter().sum();
    let expected = per_tick * f64::from(ticks);
    assert!(
        (total - expected).abs() < 1e-6,
        "the ride camera must advance by the mount's own motion \
             ({total} vs {expected}) — twice that is a double-applied tick"
    );
}

#[test]
fn tick_local_body_yaw_clamps_to_vanilla_50_and_15_blocking_deg_and_flips_backward_walk() {
    // Walking straight backward (head facing +Z yaw=0, velocity along -Z):
    // torso stays aligned forward instead of twisting 180 deg backwards.
    let body = LiveSession::tick_local_body_yaw(Some(0.0), 0.0, 0.0, -0.2, false);
    assert!(
        body.abs() <= 1.0,
        "backward walk must keep torso facing head yaw, got {body}"
    );

    // Turning head sharply while idle clamps body yaw within ±50 deg of head
    // yaw (`LivingEntity.getMaxHeadRotationRelativeToBody()`).
    let clamped_pos = LiveSession::tick_local_body_yaw(Some(0.0), 140.0, 0.0, 0.0, false);
    assert!(
        (140.0 - clamped_pos - 50.0).abs() < 1e-3,
        "body yaw must trail head by at most 50 deg, got {clamped_pos}"
    );
    let clamped_neg = LiveSession::tick_local_body_yaw(Some(0.0), -140.0, 0.0, 0.0, false);
    assert!(
        (-140.0 - clamped_neg + 50.0).abs() < 1e-3,
        "body yaw must lead head by at most 50 deg, got {clamped_neg}"
    );

    // While shield-blocking (`Player.getMaxHeadRotationRelativeToBody()`),
    // the clamp tightens to ±15 deg.
    let block_pos = LiveSession::tick_local_body_yaw(Some(0.0), 140.0, 0.0, 0.0, true);
    assert!(
        (140.0 - block_pos - 15.0).abs() < 1e-3,
        "blocking body yaw must trail head by at most 15 deg, got {block_pos}"
    );
    let block_neg = LiveSession::tick_local_body_yaw(Some(0.0), -140.0, 0.0, 0.0, true);
    assert!(
        (-140.0 - block_neg + 15.0).abs() < 1e-3,
        "blocking body yaw must lead head by at most 15 deg, got {block_neg}"
    );
}

#[test]
fn layered_voxel_clouds_default_disabled_and_opt_in_generates_cells() {
    let mut cfg = megu_client_mesh::vanilla_plus_nature::VanillaPlusNatureConfig::default();
    assert!(
        generate_layered_voxel_clouds(&cfg, 0.0, 0.0, 6_000).is_empty(),
        "vanilla default (enabled=false) must emit zero voxel cloud cells"
    );
    cfg.enabled = true;
    cfg.cloud_layers = 3;
    assert!(
        !generate_layered_voxel_clouds(&cfg, 0.0, 0.0, 6_000).is_empty(),
        "opt-in voxel clouds must generate cloud cells"
    );
}

#[test]
fn w28_cookies_ghost_recipe_and_server_distances_wire_into_session() {
    let mut live = LiveSession::offline_with_null_audio();
    live.pose = Some(PlayerPose {
        feet: [8.0, 64.0, 8.0],
        yaw: 0.0,
        pitch: 0.0,
    });

    live.apply_event(ClientPlayEvent::Play(PlayEvent::StoreCookie {
        key: "megu:token".to_string(),
        payload: b"abc".to_vec(),
    }))
    .expect("store cookie");
    assert_eq!(
        live.server_cookies.get("megu:token").map(Vec::as_slice),
        Some(b"abc".as_slice())
    );

    live.apply_event(ClientPlayEvent::Play(PlayEvent::CookieRequest(
        "megu:token".to_string(),
    )))
    .expect("cookie request");
    assert_eq!(live.last_cookie_request.as_deref(), Some("megu:token"));

    // Player inventory ghost recipe (window 0) and server container ghost
    // recipe: one window-scoped fact, not one copy per surface.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::PlaceGhostRecipe {
        window_id: 0,
        recipe: "minecraft:oak_planks".to_string(),
    }))
    .expect("window 0 ghost recipe");
    assert_eq!(
        live.ghost_recipe,
        Some((0, "minecraft:oak_planks".to_string()))
    );

    live.apply_event(ClientPlayEvent::Play(PlayEvent::OpenScreen {
        window_id: 3,
        menu_type: 12,
        title_nbt: Vec::new(),
    }))
    .expect("open crafting table");
    live.apply_event(ClientPlayEvent::Play(PlayEvent::PlaceGhostRecipe {
        window_id: 3,
        recipe: "minecraft:chest".to_string(),
    }))
    .expect("window 3 ghost recipe");
    assert_eq!(
        live.ghost_recipe,
        Some((3, "minecraft:chest".to_string())),
        "the newest ghost recipe wins and carries its window"
    );

    // Server simulation distance tightens `within_simulation_distance`.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetSimulationDistance(3)))
        .expect("server simulation distance");
    assert!(live.within_simulation_distance(3.0 * 16.0 + 4.0, 8.0));
    assert!(!live.within_simulation_distance(4.0 * 16.0 + 4.0, 8.0));

    // Server chunk cache radius updates world state and refreshes prefetcher.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetChunkCacheRadius(8)))
        .expect("chunk cache radius");
    assert_eq!(live.world.server_chunk_cache_radius, Some(8));
}
