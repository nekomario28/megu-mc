// SPDX-License-Identifier: LGPL-3.0-or-later
//! `live_session` world regression tests.

#![allow(unused_imports)]

use super::super::*;
use super::*;

/// The 3-D wall lane's bounds and tint come straight from
/// `WorldBorderState` + the dimension type, with no second copy of the
/// vanilla geometry.
#[test]
fn world_border_bounds_follow_the_live_border() {
    let mut live = live_flat_session();
    // A fresh session carries vanilla's default 60M x 60M border.
    let bounds = live.world_border_bounds();
    assert_eq!(bounds.center_x, 0.0);
    assert_eq!(bounds.center_z, 0.0);
    assert!((bounds.half_extent - 30_000_000.0).abs() < 1.0);
    assert_eq!(live.world_border_status(), WorldBorderStatus::Stationary);
    assert_eq!(
        live.world_border_status().tint(),
        crate::renderer::WORLD_BORDER_STATIONARY_RGB
    );

    live.world.world_border.center_x = 100.5;
    live.world.world_border.center_z = -7.25;
    live.world.world_border.current_diameter = 64.0;
    live.world.world_border.target_diameter = 32.0;
    let bounds = live.world_border_bounds();
    assert_eq!(bounds.center_x, 100.5);
    assert_eq!(bounds.center_z, -7.25);
    assert_eq!(bounds.half_extent, 32.0);
    assert_eq!(live.world_border_status(), WorldBorderStatus::Shrinking);
    assert_eq!(
        live.world_border_status().tint(),
        crate::renderer::WORLD_BORDER_SHRINKING_RGB
    );

    live.world.world_border.target_diameter = 128.0;
    assert_eq!(live.world_border_status(), WorldBorderStatus::Growing);
    assert_eq!(
        live.world_border_status().tint(),
        crate::renderer::WORLD_BORDER_GROWING_RGB
    );

    // The height span is the dimension type's, not a hardcoded constant.
    assert_eq!(bounds.min_y, f64::from(live.world.dimension.min_y));
    assert_eq!(
        bounds.max_y,
        f64::from(live.world.dimension.min_y + live.world.dimension.height)
    );
    assert!(bounds.is_drawable());
}

#[test]
fn w15_reset_dimension_clears_ephemeral_hurt_freeze_mining_and_item_use() {
    let mut live = LiveSession::offline_with_null_audio();
    live.hurt_flash_alpha = 0.85;
    live.local_hurt = Some(LocalHurtAnimation {
        yaw_deg: 45.0,
        elapsed_secs: 0.1,
    });
    live.ticks_frozen = 140;
    live.mining.target = Some(([1, 64, 1], 1));
    live.mining.progress = 0.6;
    live.item_use.active = true;

    live.reset_dimension(None);

    assert_eq!(live.hurt_flash_alpha, 0.0);
    assert!(live.local_hurt.is_none());
    assert_eq!(live.ticks_frozen, 0);
    assert!(live.mining.target.is_none());
    assert_eq!(live.mining.progress, 0.0);
    assert!(!live.is_using_item());
}

#[test]
fn w17_within_simulation_distance_respects_clamped_chunk_radius() {
    let mut live = LiveSession::offline_with_null_audio();
    live.pose = Some(PlayerPose {
        feet: [8.0, 64.0, 8.0],
        yaw: 0.0,
        pitch: 0.0,
    });

    let mut opts = megu_ui::vanilla_options::VanillaOptions {
        simulation_distance: 6,
        ..Default::default()
    };
    live.set_vanilla_gameplay_options(&opts);

    assert!(live.within_simulation_distance(6.0 * 16.0 + 4.0, 8.0));
    assert!(!live.within_simulation_distance(7.0 * 16.0 + 4.0, 8.0));

    // Values below 5 clamp to 5.
    opts.simulation_distance = 2;
    live.set_vanilla_gameplay_options(&opts);
    assert_eq!(live.simulation_distance, 5);
    assert!(live.within_simulation_distance(5.0 * 16.0 + 1.0, 8.0));
    assert!(!live.within_simulation_distance(6.0 * 16.0 + 1.0, 8.0));
}

#[test]
fn w17_prioritize_chunk_updates_adjusts_tier_and_submit_cap() {
    let mut live = LiveSession::offline_with_null_audio();
    let mut opts = megu_ui::vanilla_options::VanillaOptions {
        prioritize_chunk_updates: 0,
        ..Default::default()
    };
    live.set_vanilla_gameplay_options(&opts);
    assert_eq!(live.chunk_update_priority_tier(1.0), 1);
    assert_eq!(live.chunk_update_submit_cap(4), 4);

    opts.prioritize_chunk_updates = 1;
    live.set_vanilla_gameplay_options(&opts);
    assert_eq!(live.chunk_update_priority_tier(48.0 * 48.0), 0);
    assert_eq!(live.chunk_update_priority_tier(64.0 * 64.0), 1);
    assert_eq!(live.chunk_update_submit_cap(4), 6);

    opts.prioritize_chunk_updates = 2;
    live.set_vanilla_gameplay_options(&opts);
    assert_eq!(live.chunk_update_priority_tier(32.0 * 32.0), 0);
    assert_eq!(live.chunk_update_priority_tier(48.0 * 48.0), 1);
    assert_eq!(live.chunk_update_submit_cap(4), 8);
}

#[test]
fn light_effect_lanes_read_the_player_effects_and_boss_flags() {
    let (mut live, _tx) = session();
    // Nothing to read before a player and a boss bar exist.
    assert_eq!(live.light_effect_lanes(), (0.0, 0.0, 0.0));
    let player = 7;
    live.player_entity_id = Some(player);
    let effects = live.mob_effects.entry(player).or_default();
    // Registry id 15 = Night Vision, 32 = Darkness.
    effects.insert(
        15,
        LiveMobEffect {
            amplifier: 0,
            duration: -1,
            flags: 0,
            blend_factor: 1.0,
            blend_factor_previous: 1.0,
        },
    );
    effects.insert(
        32,
        LiveMobEffect {
            amplifier: 0,
            duration: 400,
            flags: 0,
            blend_factor: 1.0,
            blend_factor_previous: 1.0,
        },
    );
    let darken_sky = [4u8; 16];
    live.boss_bars.insert(
        darken_sky,
        LiveBossBar {
            action: 0,
            raw_payload: Vec::new(),
            title: String::new(),
            health: 1.0,
            color: 0,
            divisions: 0,
            flags: 0x04,
        },
    );
    let (night_vision, darkness, darken_world) = live.light_effect_lanes();
    // An infinite Night Vision effect never enters its fade window.
    assert!((night_vision - 1.0).abs() < 1.0e-6);
    assert!((darkness - 1.0).abs() < 1.0e-6);
    assert!((darken_world - 1.0).abs() < 1.0e-6);
    // Only the darken-sky bit (0x04) darkens the world; the fog bit
    // (0x02) alone does not.
    live.boss_bars.get_mut(&darken_sky).unwrap().flags = 0x02;
    assert!(live.light_effect_lanes().2.abs() < 1.0e-6);
    // A finite Night Vision effect inside its last 200 ticks fades.
    let effects = live.mob_effects.get_mut(&player).unwrap();
    effects.get_mut(&15).unwrap().duration = 100;
    let faded = live.light_effect_lanes().0;
    assert!(faded < 1.0, "night vision did not fade: {faded}");
}

/// Vanilla 1.21.1 `Player.travel` sends a flying tick through
/// `LivingEntity.travel`'s land branch: `Player.getFlyingSpeed` (0.05,
/// doubled while sprinting) is the horizontal acceleration, the drag is
/// 0.91, and the vertical is the `flyingSpeed * 3.0` impulse (±0.15)
/// re-damped to the pre-tick value times 0.6.
#[test]
fn creative_flight_runs_the_physics_tick_with_vanilla_fly_semantics() {
    let (mut live, _tx, _rx) = session_with_commands();
    live.status = SessionStatus::Playing;
    live.player_abilities.flags = 0x06; // flying + may_fly
    let feet = [0.5, 64.0, 0.5];
    // One 0.05 s frame is exactly one tick. `strafe` is window
    // right-positive, which lands on +x at yaw 180.
    live.pose = Some(PlayerPose {
        feet,
        yaw: 180.0,
        pitch: 0.0,
    });
    live.step_local_player_physics(0.05, 0.0, 1.0, false, false, false, 180.0, 0.0)
        .expect("flying tick");
    assert!(live.physics_state.is_creative_flying);
    assert!(
        !live.physics_state.on_ground,
        "flight must not report a ground contact"
    );
    let moved = live.pose.expect("pose").feet;
    let first_step = f64::from(0.05f32) * f64::from(0.98f32);
    assert!(
        (moved[0] - (feet[0] + first_step)).abs() < 1e-6,
        "0.05 * 0.98 blocks on the first flying tick, got {moved:?}"
    );
    assert!(
        (live.physics_state.vel[0] - first_step * 0.91).abs() < 1e-6,
        "the impulse is dragged by 0.91, got {:?}",
        live.physics_state.vel
    );

    // Sprinting doubles `Abilities.getFlyingSpeed`.
    live.pose = Some(PlayerPose {
        feet,
        yaw: 180.0,
        pitch: 0.0,
    });
    live.physics_state.vel = [0.0; 3];
    live.step_local_player_physics(0.05, 0.0, 1.0, false, false, true, 180.0, 0.0)
        .expect("sprinting flight tick");
    let sprinted = live.pose.expect("pose").feet;
    assert!(
        (sprinted[0] - (feet[0] + f64::from(0.1f32) * f64::from(0.98f32))).abs() < 1e-6,
        "sprint doubles the flying speed to 0.1 * 0.98, got {sprinted:?}"
    );

    // Jump ascends by the `flyingSpeed * 3.0` impulse and keeps 0.6 of it.
    live.pose = Some(PlayerPose {
        feet,
        yaw: 180.0,
        pitch: 0.0,
    });
    live.physics_state.vel = [0.0; 3];
    live.step_local_player_physics(0.05, 0.0, 0.0, true, false, false, 180.0, 0.0)
        .expect("ascending flight tick");
    let ascended = live.pose.expect("pose").feet;
    assert!(
        (ascended[1] - (feet[1] + 0.15)).abs() < 1e-6,
        "the ascent impulse is 0.15, got {ascended:?}"
    );
    assert!(
        (live.physics_state.vel[1] - 0.09).abs() < 1e-6,
        "the ascent carries 0.6 of the impulse, got {:?}",
        live.physics_state.vel
    );

    // Shift descends, but `Player.updatePlayerPose` skips CROUCHING while
    // flying, so the eye stays at the standing height.
    live.pose = Some(PlayerPose {
        feet,
        yaw: 180.0,
        pitch: 0.0,
    });
    live.physics_state.vel = [0.0; 3];
    live.step_local_player_physics(0.05, 0.0, 0.0, false, true, false, 180.0, 0.0)
        .expect("descending flight tick");
    let descended = live.pose.expect("pose").feet;
    assert!(
        (descended[1] - (feet[1] - 0.15)).abs() < 1e-6,
        "shift descends by 0.15, got {descended:?}"
    );
    assert!(
        (live.eye_height - 1.62).abs() < 1e-6,
        "flying keeps the standing eye height, got {}",
        live.eye_height
    );

    // Held jump accumulates through the session wiring: the carried
    // velocity settles on vanilla's 0.225 and a released key keeps 0.6 of
    // it, so the next tick still moves 0.225 blocks.
    live.pose = Some(PlayerPose {
        feet,
        yaw: 180.0,
        pitch: 0.0,
    });
    live.physics_state.vel = [0.0; 3];
    for _ in 0..40 {
        live.step_local_player_physics(0.05, 0.0, 0.0, true, false, false, 180.0, 0.0)
            .expect("ascending flight tick");
    }
    let carried = live.physics_state.vel[1];
    assert!(
        (carried - 0.225).abs() < 1e-6,
        "vanilla converges on 0.225 blocks/tick, got {carried}"
    );
    let before = live.physics_state.pos[1];
    live.step_local_player_physics(0.05, 0.0, 0.0, false, false, false, 180.0, 0.0)
        .expect("hover tick");
    let hovered = live.physics_state.pos[1] - before;
    assert!(
        (hovered - carried).abs() < 1e-6,
        "the released tick still moves the carried velocity, got {hovered}"
    );
    assert!(
        (live.physics_state.vel[1] - carried * 0.6).abs() < 1e-6,
        "the carried velocity decays by 0.6, got {}",
        live.physics_state.vel[1]
    );
}

/// The kernel reads the creative acceleration from
/// `PlayerPhysicsState.flying_speed` (`Player.getFlyingSpeed`), so the
/// `player_abilities` value has to reach it: a boosted or modded flying
/// speed is what the tick applies, not a baked-in 0.05.
#[test]
fn creative_flight_acceleration_follows_the_synced_ability_speed() {
    let (mut live, _tx, _rx) = session_with_commands();
    live.status = SessionStatus::Playing;
    live.apply_event(ClientPlayEvent::Play(PlayEvent::PlayerAbilities {
        flags: 0x06, // flying + may_fly
        flying_speed: 0.1,
        walking_speed: 0.1,
    }))
    .unwrap();
    let feet = [0.5, 64.0, 0.5];
    live.pose = Some(PlayerPose {
        feet,
        yaw: 180.0,
        pitch: 0.0,
    });
    live.step_local_player_physics(0.05, 0.0, 1.0, false, false, false, 180.0, 0.0)
        .expect("flying tick");
    let moved = live.pose.expect("pose").feet;
    let step = f64::from(0.1f32) * f64::from(0.98f32);
    assert!(
        (moved[0] - (feet[0] + step)).abs() < 1e-6,
        "the synced 0.1 * 0.98 flying speed must reach the kernel, got {moved:?}"
    );
    assert!(
        (live.physics_state.vel[0] - step * 0.91).abs() < 1e-6,
        "the impulse is dragged by 0.91, got {:?}",
        live.physics_state.vel
    );
}

/// The regression this guards: creative flight used to add its input
/// straight to the feet, so a descending player sank through the floor.
/// Vanilla flies through `Entity.move`, so the sweep stops on the block.
#[test]
fn creative_flight_collides_with_terrain_instead_of_teleporting() {
    let mut live = live_flat_session();
    live.status = SessionStatus::Playing;
    live.player_abilities.flags = 0x06;
    live.pose = Some(PlayerPose {
        feet: [0.5, 20.0, 0.5],
        yaw: 0.0,
        pitch: 0.0,
    });
    for _ in 0..80 {
        live.step_local_player_physics(0.05, 0.0, 0.0, false, true, false, 0.0, 0.0)
            .expect("descending flight tick");
    }
    let feet = live.pose.expect("pose").feet;
    assert!(
        (feet[1] - 16.0).abs() < 1e-6,
        "flight must stop on the 0..16 floor, got {feet:?}"
    );
    assert!(
        live.physics_state.on_ground,
        "the floor must register as ground"
    );
}

/// Flights that used to bypass the tick now share its 20 Hz packet cadence
/// and the tick-velocity drag: 2 s of forward flight is 40 ticks whose
/// displacement matches `0.05` acceleration into `0.91` drag.
#[test]
fn creative_flight_queues_at_twenty_hertz_and_accelerates_to_vanilla_speed() {
    let (mut live, _tx, rx) = session_with_commands();
    live.status = SessionStatus::Playing;
    live.player_abilities.flags = 0x06;
    live.pose = Some(PlayerPose {
        feet: [0.5, 64.0, 0.5],
        yaw: 180.0,
        pitch: 0.0,
    });
    let mut packets = 0;
    let mut packet_frames = Vec::new();
    let mut still_frames = Vec::new();
    let mut previous_x = 0.5;
    for frame in 0..125 {
        let output = live
            .step_local_player_physics(0.016, 0.0, 1.0, false, false, false, 180.0, 0.0)
            .unwrap();
        let x = output.pose.feet[0];
        assert!(
            x >= previous_x,
            "frame {frame} moved backwards: {previous_x} -> {x}"
        );
        if x > previous_x {
            previous_x = x;
        } else {
            still_frames.push(frame);
        }
        let queued = rx.try_iter().count();
        if queued > 0 {
            packet_frames.push(frame);
        }
        packets += queued;
    }
    assert_eq!(packets, 40);
    assert_eq!(&packet_frames[..3], &[3, 6, 9]);
    // `0.016 s` of a `0.05 s` tick cannot fill before the fourth frame, and
    // the rendered pose has no earlier tick to interpolate towards, so those
    // three frames hold still and every frame after the first tick advances.
    assert_eq!(still_frames, vec![0, 1, 2]);
    // 40 ticks of `v = (v + 0.05 * 0.98) * 0.91`, each moving `v + 0.05 * 0.98`.
    let impulse = f64::from(0.05f32) * f64::from(0.98f32);
    let (mut velocity, mut expected) = (0.0f64, 0.5f64);
    for _ in 0..40 {
        expected += velocity + impulse;
        velocity = (velocity + impulse) * 0.91;
    }
    let travelled = live.pose.expect("pose").feet[0];
    assert!(
        (travelled - expected).abs() < 1e-6,
        "vanilla flight travels {expected}, got {travelled}"
    );
}

#[test]
fn world_light_sampling_falls_back_and_reads_loaded_chunk_lights() {
    let (mut live, _) = session();
    assert_eq!(live.sample_block_and_sky_light(-0.2, -64.0, -16.1), (0, 15));
    assert_eq!(live.sample_block_and_sky_light(0.0, f32::NAN, 0.0), (0, 15));
    assert_eq!(
        live.sample_block_and_sky_light(0.0, f32::INFINITY, 0.0),
        (0, 15)
    );
    let chunk = decode_chunk_packet(&decoded_frame(0x27, &stone_chunk()), 24, 64).unwrap();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::ChunkData(Box::new(chunk))))
        .unwrap();
    assert_eq!(live.sample_block_and_sky_light(0.5, -0.5, 0.5), (0, 15));
}

#[test]
fn subworld_custom_payload_channels_dispatch_inbound_and_outbound() {
    let (_incoming_tx, incoming) = mpsc::sync_channel(8);
    let (outgoing, outgoing_rx) = mpsc::sync_channel(8);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    let mut sw6d = Vec::new();
    sw6d.extend_from_slice(b"SW6D");
    sw6d.push(1);
    sw6d.extend_from_slice(&1u16.to_be_bytes());
    sw6d.extend_from_slice(&77u64.to_be_bytes());
    for value in [4.0f64, 5.0, 6.0] {
        sw6d.extend_from_slice(&value.to_be_bytes());
    }
    for value in [0.0f32, 0.0, 0.0, 1.0] {
        sw6d.extend_from_slice(&value.to_be_bytes());
    }
    for _ in 0..6 {
        sw6d.extend_from_slice(&0.0f32.to_be_bytes());
    }
    sw6d.push(0);
    live.apply_event(framed(SUBWORLD_SYNC_CHANNEL, &sw6d))
        .unwrap();
    assert_eq!(
        live.subworlds.get(77).unwrap().transform.position,
        [4.0, 5.0, 6.0]
    );

    let cmd = SubWorldHelmCmd {
        subworld_id: 77,
        throttle: 0.25,
        ..Default::default()
    };
    assert!(live.send_subworld_helm(&cmd));
    let WorkerCommand::SendCustomPayload { channel, payload } = outgoing_rx.recv().unwrap() else {
        panic!("helm helper must enqueue a custom payload")
    };
    assert_eq!(channel, SUBWORLD_HELM_CHANNEL);
    assert_eq!(
        crate::subworld_sync::decode_helm_cmd(&payload).unwrap(),
        cmd
    );
    let wire = encode_custom_payload_body(&channel, &payload);
    assert!(wire.ends_with(&payload));
    assert_eq!(play_custom_payload_packet_id(767), 0x12);
    assert_eq!(play_custom_payload_packet_id(777), 0x16);
}

#[test]
fn seamless_portal_channel_frames_queue_and_drain_bounded() {
    let (_incoming_tx, incoming) = mpsc::sync_channel(8);
    let (outgoing, _outgoing_rx) = mpsc::sync_channel(8);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    assert!(live.drain_seamless_portal_frames().is_empty());

    live.apply_event(framed(SEAMLESS_PORTAL_CHANNEL, b"MSP1-frame-1"))
        .unwrap();
    live.apply_event(framed(SEAMLESS_PORTAL_CHANNEL, b"MSP1-frame-2"))
        .unwrap();
    // Unrelated custom channels must not enter the portal queue.
    live.apply_event(framed("megu:other_v1", b"ignored"))
        .unwrap();
    assert_eq!(
        live.drain_seamless_portal_frames(),
        vec![b"MSP1-frame-1".to_vec(), b"MSP1-frame-2".to_vec()]
    );
    assert!(live.drain_seamless_portal_frames().is_empty());

    // The queue is bounded: a burst keeps only the newest 16 frames.
    for index in 0..20u8 {
        live.apply_event(framed(SEAMLESS_PORTAL_CHANNEL, &[index]))
            .unwrap();
    }
    let frames = live.drain_seamless_portal_frames();
    assert_eq!(frames.len(), 16);
    assert_eq!(frames.first().unwrap(), &vec![4u8]);
    assert_eq!(frames.last().unwrap(), &vec![19u8]);
}

#[test]
fn portal_links_payload_decodes_and_rejects_corrupt_bytes_fail_closed() {
    let (mut live, _tx) = session();
    assert!(live.portal_link_table().is_empty());

    let table = portal_test_link_table();
    let bytes = table.encode();
    assert!(bytes.starts_with(b"PLK1"));
    assert_eq!(live.apply_portal_links_payload(&bytes), Ok(1));
    assert_eq!(live.portal_link_table(), &table);

    let (mut wire_live, _wire_tx) = session();
    wire_live.ingest_custom_channel_payload_for_test(SUBWORLD_SYNC_CHANNEL, &bytes);
    assert_eq!(
        wire_live.portal_link_table(),
        &table,
        "the live subworld channel must install the same PLK1 table"
    );

    let mut corrupt = bytes.clone();
    corrupt.truncate(corrupt.len() - 3);
    assert!(live.apply_portal_links_payload(&corrupt).is_err());
    assert_eq!(
        live.portal_link_table(),
        &table,
        "a corrupt frame must not replace the last valid table"
    );
    assert!(live.apply_portal_links_payload(b"PLK2").is_err());
    assert_eq!(live.portal_link_table(), &table);

    wire_live.ingest_custom_channel_payload_for_test(SUBWORLD_SYNC_CHANNEL, &corrupt);
    assert_eq!(wire_live.portal_link_frames_rejected, 1);
    assert_eq!(wire_live.portal_link_table(), &table);
}

#[test]
fn straddling_sw6d_subworld_emits_clipped_source_and_mirror_entries() {
    let (mut live, _tx) = session();
    live.apply_event(framed(
        SUBWORLD_SYNC_CHANNEL,
        &sw6d_portal_ship_frame(true, 0.3, 1),
    ))
    .unwrap();
    assert_eq!(
        live.subworlds
            .get_network(77, 0)
            .map(|entry| entry.clip_keep),
        Some(PORTAL_CLIP_DISABLED)
    );

    let table = portal_test_link_table();
    assert_eq!(live.apply_portal_links_payload(&table.encode()), Ok(1));

    let source = live
        .subworlds
        .get_network(77, 0)
        .expect("authoritative source hull");
    let expected_source_clip = portal_half_space_clip_plane([0.5, 0.5, 0.0], [0.0, 0.0, 1.0]);
    assert_eq!(source.clip_keep, expected_source_clip);

    let mirror = live
        .subworlds
        .get_network(77, 1)
        .expect("synthesized target-dimension mirror");
    let expected_mirror_clip = portal_half_space_clip_plane([0.5, 0.5, 100.0], [0.0, 0.0, 1.0]);
    assert_eq!(mirror.clip_keep, expected_mirror_clip);
    // The portal's rigid transfer re-labels the lateral axis: an
    // identity source orientation arrives as a 180° Y rotation. The
    // pivot therefore rotates with the body, so the render origin is the
    // mapped center [0.5, 0.5, 99.7] minus rotated pivot
    // [-0.5, 0.5, -0.5], not minus the unrotated pivot.
    assert_eq!(mirror.transform.quaternion, [0.0, 1.0, 0.0, 0.0]);
    let expected_origin = [1.0, 0.0, 100.2];
    for (axis, &expected) in expected_origin.iter().enumerate() {
        assert!(
            (mirror.transform.position[axis] - expected).abs() < 1.0e-5,
            "mirror render origin must be the mapped center minus the rotated pivot: {:?}",
            mirror.transform.position
        );
    }

    // A pose delta that leaves the aperture restores the vanilla draw and
    // removes precisely the mirror, not the same-id authoritative source.
    live.apply_event(framed(
        SUBWORLD_SYNC_CHANNEL,
        &sw6d_portal_ship_frame(false, 5.0, 2),
    ))
    .unwrap();
    assert_eq!(
        live.subworlds
            .get_network(77, 0)
            .map(|entry| entry.clip_keep),
        Some(PORTAL_CLIP_DISABLED),
        "a clear hull returns to the unclipped vanilla path"
    );
    assert!(
        live.subworlds.get_network(77, 1).is_none(),
        "the stale mirror must leave the render bank"
    );
    assert!(
        live.subworlds.get_network(77, 0).is_some(),
        "scoped mirror cleanup must not remove the source hull"
    );

    // A valid empty PLK1 table is an explicit clear, not merely an absent
    // channel, and remains behavior-identical to a portal-free session.
    assert_eq!(
        live.apply_portal_links_payload(&PortalLinkTable::new().encode()),
        Ok(0)
    );
    assert!(live.portal_link_table().is_empty());
    assert_eq!(
        live.subworlds
            .get_network(77, 0)
            .map(|entry| entry.clip_keep),
        Some(PORTAL_CLIP_DISABLED)
    );
}

/// A real SW6D entry already occupying the mirror's `(id, mirror_dim)`
/// key is authoritative: it receives the mirror clip but never the
/// synthesized pose, is not tracked as synthetic, and survives the
/// straddle's end unclipped — while the same-id source hull in the
/// other dimension is untouched throughout.
#[test]
fn portal_mirror_yields_pose_to_authoritative_same_id_target_entry() {
    let (mut live, _tx) = session();
    // Source hull straddling the dim-0 aperture.
    live.apply_event(framed(
        SUBWORLD_SYNC_CHANNEL,
        &sw6d_portal_ship_frame(true, 0.3, 1),
    ))
    .unwrap();
    // A real network hull reusing the same id in the destination dim —
    // e.g. a hull that crossed earlier or a same-id spawn in dim 1.
    live.apply_event(framed(
        SUBWORLD_SYNC_CHANNEL,
        &sw6d_portal_record_frame(Sw6dPortalRecordSpec {
            subworld_id: 77,
            dimension_id: 1,
            pos: [0.5, 0.5, 50.5],
            quat: [0.0, 0.0, 0.0, 1.0],
            vel: [0.0; 3],
            pivot: [0.5, 0.5, 0.5],
            voxels: vec![([0, 0, 0], 1)],
            revision: 1,
        }),
    ))
    .unwrap();
    let authoritative_transform = live
        .subworlds
        .get_network(77, 1)
        .expect("real dim-1 hull")
        .transform;

    let table = portal_test_link_table();
    assert_eq!(live.apply_portal_links_payload(&table.encode()), Ok(1));

    let authoritative = live
        .subworlds
        .get_network(77, 1)
        .expect("authoritative dim-1 hull survives mirror synthesis");
    for axis in 0..3 {
        assert!(
            (authoritative.transform.position[axis] - authoritative_transform.position[axis]).abs()
                < 1.0e-5,
            "an authoritative entry must never receive the mirror pose: {:?} vs {:?}",
            authoritative.transform.position,
            authoritative_transform.position
        );
    }
    // The mirror clip belongs to the synthetic half only: a real hull
    // parked away from the aperture must render unclipped, not clipped
    // out of existence by a plane it never straddles.
    assert_eq!(
        authoritative.clip_keep, PORTAL_CLIP_DISABLED,
        "an authoritative non-straddling hull receives no mirror clip"
    );
    assert!(
        !live.portal_mirror_keys.contains(&(77, 1)),
        "an authoritative entry is not tracked as a synthetic mirror"
    );
    assert!(
        live.subworlds.get_network(77, 0).is_some(),
        "the same-id source hull is untouched"
    );

    // The straddle ends: the authoritative entry keeps its pose, loses
    // only the portal clip, and is never mistaken for a stale mirror.
    live.apply_event(framed(
        SUBWORLD_SYNC_CHANNEL,
        &sw6d_portal_ship_frame(false, 5.0, 2),
    ))
    .unwrap();
    let after = live
        .subworlds
        .get_network(77, 1)
        .expect("authoritative entry survives straddle cleanup");
    assert_eq!(after.clip_keep, PORTAL_CLIP_DISABLED);
    for axis in 0..3 {
        assert!(
            (after.transform.position[axis] - authoritative_transform.position[axis]).abs()
                < 1.0e-5
        );
    }
}

/// The bank's `view_dim` is the raw `DimId` slot space SW6D records and
/// PLK1 gates share: vanilla dimension names resolve to 0/1/2 directly,
/// while a custom dimension name — which `legacy_dimension_id` parks in
/// the `0x8000_0000` hash namespace — takes the slot the record stream
/// actually routed under.
#[test]
fn subworld_view_dim_uses_raw_record_dim_for_custom_dimensions() {
    let (mut live, _tx) = session();
    live.poll([0.0; 3], &[]);
    assert_eq!(
        live.subworlds.view_dim(),
        Some(0),
        "the session's vanilla overworld name maps to slot 0"
    );

    live.world.dimension.name = "megu:custom_dimension".to_string();
    live.poll([0.0; 3], &[]);
    assert_eq!(
        live.subworlds.view_dim(),
        None,
        "a custom dimension with no record stream has no known slot"
    );

    live.apply_event(framed(
        SUBWORLD_SYNC_CHANNEL,
        &sw6d_portal_record_frame(Sw6dPortalRecordSpec {
            subworld_id: 77,
            dimension_id: 9,
            pos: [0.5, 0.5, 0.5],
            quat: [0.0, 0.0, 0.0, 1.0],
            vel: [0.0; 3],
            pivot: [0.5, 0.5, 0.5],
            voxels: vec![([0, 0, 0], 1)],
            revision: 1,
        }),
    ))
    .unwrap();
    live.poll([0.0; 3], &[]);
    assert_eq!(
        live.subworlds.view_dim(),
        Some(9),
        "the accepted record stream reveals the custom dimension's raw slot"
    );
}

#[test]
#[cfg(megu_vanilla_data)]
fn player_subworld_binding_and_mainhand_item_helpers() {
    let (mut live, _tx) = session();
    // An unflagged pose registers in the bank but binds nobody.
    live.apply_event(framed(
        SUBWORLD_SYNC_CHANNEL,
        &sw6d_test_frame(&[(77, 4.0, 0)]),
    ))
    .unwrap();
    assert!(live.subworlds.get(77).is_some());
    assert_eq!(live.player_subworld(), None);
    // A player-aboard flagged pose binds; an empty snapshot releases.
    live.apply_event(framed(
        SUBWORLD_SYNC_CHANNEL,
        &sw6d_test_frame(&[(77, 4.0, 0x01)]),
    ))
    .unwrap();
    assert_eq!(live.player_subworld(), Some(77));
    live.apply_event(framed(SUBWORLD_SYNC_CHANNEL, &sw6d_test_frame(&[])))
        .unwrap();
    assert_eq!(live.player_subworld(), None);
    assert!(live.subworlds.get(77).is_none());

    live.apply_event(ClientPlayEvent::Play(PlayEvent::AddEntity {
        eid: 9,
        uuid: [1; 16],
        entity_type: 42,
        x: 1.0,
        y: 64.0,
        z: 2.0,
        pitch: 0.0,
        yaw: 0.0,
        head_yaw: 0.0,
        data: 0,
        vx: 0.0,
        vy: 0.0,
        vz: 0.0,
    }))
    .unwrap();
    assert_eq!(live.entity_rig(9).unwrap().name, "minecraft:fox");
    assert_eq!(live.entity_mainhand_item_id(9), None);
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetEquipment {
        eid: 9,
        entries: vec![
            EquipmentEntry {
                slot: 0,
                item_wire: vec![1, 5, 0, 0],
            },
            EquipmentEntry {
                slot: 4,
                item_wire: vec![1, 7, 0, 0],
            },
        ],
    }))
    .unwrap();
    // Slot 0 only — the boots entry must not leak into the main hand.
    assert_eq!(live.entity_mainhand_item_id(9), Some(5));
}

#[test]
fn chunk_arrival_fades_until_advanced_and_unload_forgets() {
    let (mut live, _) = session();
    let body = decoded_frame(0x27, &stone_chunk());
    let chunk = decode_chunk_packet(&body, 24, 64).unwrap();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::ChunkData(Box::new(chunk))))
        .unwrap();
    assert_eq!(live.chunk_fades.fade_alpha(0, 0), 0.0);
    assert!(live.chunk_fades.is_fading(0, 0));

    let mut ui = UiState::new();
    live.record_frame_and_refresh_compact_debug_hud(0.125, 0.125, &mut ui);
    assert!((live.chunk_fades.fade_alpha(0, 0) - 0.5).abs() < 0.001);
    live.record_frame_and_refresh_compact_debug_hud(0.125, 0.125, &mut ui);
    assert!(!live.chunk_fades.is_fading(0, 0));

    live.apply_event(ClientPlayEvent::Play(PlayEvent::UnloadChunk {
        cx: 0,
        cz: 0,
    }))
    .unwrap();
    assert_eq!(live.chunk_fades.len(), 0);
}

#[test]
fn loopback_tcp_767_worker_receives_chunks_and_channels() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (done_tx, done_rx) = mpsc::channel::<()>();

    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        socket
            .set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        assert_eq!(read_loopback_frame(&mut socket).0, 0); // handshake
        assert_eq!(read_loopback_frame(&mut socket).0, 0); // login_start

        let mut login = offline_uuid("Loopback").to_vec();
        wire_string(&mut login, "Loopback");
        varint(&mut login, 0); // profile properties
        login.push(0);
        send_loopback_frame(&mut socket, 0x02, &login);
        assert_eq!(read_loopback_frame(&mut socket).0, 0x03); // login_acknowledged

        send_loopback_frame(&mut socket, 0x03, &[]); // finish_configuration
        assert_eq!(read_loopback_frame(&mut socket).0, 0x00); // client_information
        assert_eq!(read_loopback_frame(&mut socket).0, 0x02); // custom_payload (minecraft:brand)
        assert_eq!(read_loopback_frame(&mut socket).0, 0x03); // finish ack

        send_loopback_frame(&mut socket, 0x26, &29i64.to_be_bytes());
        let mut teleport = Vec::new();
        for value in [8.0f64, 64.0, 30.0] {
            teleport.extend_from_slice(&value.to_be_bytes());
        }
        teleport.extend_from_slice(&0.0f32.to_be_bytes()); // yaw
        teleport.extend_from_slice(&0.0f32.to_be_bytes()); // pitch
        teleport.push(0); // absolute position
        varint(&mut teleport, 3); // teleport ID
        send_loopback_frame(&mut socket, 0x40, &teleport);
        send_loopback_frame(&mut socket, 0x27, &stone_chunk());

        let mut magic = b"MAG1".to_vec();
        magic.extend_from_slice(&9.0f32.to_le_bytes());
        magic.extend_from_slice(&20.0f32.to_le_bytes());
        magic.push(0); // no cast
        varint(&mut magic, 0); // no cooldowns
        varint(&mut magic, 0); // no statuses
        let mut payload = Vec::new();
        wire_string(&mut payload, CHANNEL_MAGIC_V1);
        payload.extend_from_slice(&magic);
        send_loopback_frame(&mut socket, 0x19, &payload);

        let vfx = Vfx1Packet {
            commands: vec![VfxCommand::SpawnLight {
                id: 17,
                light: DynamicColoredLight {
                    pos: [4.0, 4.0, 4.0],
                    rgb: [1.0, 1.0, 1.0],
                    radius: 3.0,
                    intensity: 1.0,
                    ttl_ticks: 50,
                    priority: 1,
                },
            }],
        }
        .encode()
        .unwrap();
        payload.clear();
        wire_string(&mut payload, CHANNEL_VFX_V1);
        payload.extend_from_slice(&vfx);
        send_loopback_frame(&mut socket, 0x19, &payload);

        let animation = encode_animation_trigger(AnimationTrigger {
            entity_id: 77,
            layer: 0,
            clip_id: 0,
            speed: 1.0,
            fade_ticks: 0,
            loop_mode: LoopMode::Loop,
            restart: true,
        })
        .unwrap();
        payload.clear();
        wire_string(&mut payload, CHANNEL_ANIM_V1);
        payload.extend_from_slice(&animation);
        send_loopback_frame(&mut socket, 0x19, &payload);

        let mut keep_alive = false;
        let mut accepted_teleport = false;
        let mut renamed = false;
        let mut beacon_set = false;
        let mut trade_selected = false;
        let mut received_ids = Vec::new();
        for _ in 0..32 {
            let (packet_id, body) = read_loopback_frame(&mut socket);
            received_ids.push(packet_id);
            if packet_id == 0x18 {
                assert_eq!(body, 29i64.to_be_bytes());
                keep_alive = true;
            }
            if packet_id == 0x00 {
                assert_eq!(WireReader::new(&body).read_varint().unwrap(), 3);
                accepted_teleport = true;
            }
            if packet_id == 0x2a {
                assert_eq!(body, vec![1, b'M']);
                renamed = true;
            }
            if packet_id == 0x2e {
                assert_eq!(body, vec![1, 5, 1, 12]);
                beacon_set = true;
            }
            if packet_id == 0x2d {
                assert_eq!(body, vec![2]);
                trade_selected = true;
            }
            if keep_alive && accepted_teleport && renamed && beacon_set && trade_selected {
                break;
            }
        }
        assert!(
                keep_alive && accepted_teleport && renamed && beacon_set && trade_selected,
                "server must receive play acknowledgments and all workstation packet bodies; got {received_ids:?}"
            );
        done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    });

    let mut live = LiveSession::connect("127.0.0.1".into(), port, "Loopback".into(), "767".into());
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        live.poll([8.0, 20.0, 30.0], &[]);
        if live.world.loaded_chunks() == 1
            && live.magic.mana == 9.0
            && live.vfx_admitted == 1
            && live.animation_packets == 1
            && live.camera_sync.is_some()
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        live.world.loaded_chunks(),
        1,
        "TCP chunk should reach ClientWorld"
    );
    assert_eq!(live.magic.mana, 9.0, "TCP MAG1 should reach the HUD");
    assert_eq!(live.vfx_admitted, 1, "TCP VFX1 should reach the VFX host");
    assert_eq!(
        live.animation_packets, 1,
        "TCP ANM1 should reach animation host"
    );
    assert_eq!(live.camera_sync.unwrap().feet, [8.0, 64.0, 30.0]);
    for action in [
        megu_ui::container_screen::WorkstationAction::RenameItem("M".to_owned()),
        megu_ui::container_screen::WorkstationAction::SetBeacon {
            primary: Some(5),
            secondary: Some(12),
        },
        megu_ui::container_screen::WorkstationAction::SelectTrade(2),
    ] {
        assert!(live.dispatch_workstation_action(&action));
    }
    done_tx.send(()).unwrap();
    server.join().unwrap();
    let mesh = live.world.packed_meshes().next().expect("TCP chunk mesh");
    let geometry = section_geometry(
        mesh.1,
        live.world.translucent_order(mesh.0).unwrap_or(&[]),
        [
            mesh.0 .0 as f32 * 16.0,
            mesh.0 .1 as f32 * 16.0,
            mesh.0 .2 as f32 * 16.0,
        ],
        FluidSurface::Vanilla,
    );
    assert!(!geometry.opaque.is_empty());
    let _ = assert_live_gpu_frame(&live.world);
}

#[test]
fn decoded_play_chunk_meshes_and_renders_live_gpu_frame() {
    let (mut live, _tx) = session();
    let chunk_body = decoded_frame(0x27, &stone_chunk());
    live.apply_event(ClientPlayEvent::Play(PlayEvent::ChunkData(Box::new(
        decode_chunk_packet(&chunk_body, 24, 64).unwrap(),
    ))))
    .unwrap();
    live.poll([8.0, 8.0, 24.0], &[]);
    assert_eq!(live.world.loaded_chunks(), 1);
    let mesh = live
        .world
        .packed_meshes()
        .next()
        .expect("solid section mesh");
    let geometry = section_geometry(
        mesh.1,
        live.world.translucent_order(mesh.0).unwrap_or(&[]),
        [
            mesh.0 .0 as f32 * 16.0,
            mesh.0 .1 as f32 * 16.0,
            mesh.0 .2 as f32 * 16.0,
        ],
        FluidSurface::Vanilla,
    );
    assert!(!geometry.opaque.is_empty());
    assert!(!geometry.opaque_indices.is_empty());

    let renderer = assert_live_gpu_frame(&live.world);

    live.apply_event(ClientPlayEvent::Play(PlayEvent::UnloadChunk {
        cx: 0,
        cz: 0,
    }))
    .unwrap();
    assert_eq!(live.world.loaded_chunks(), 0);
    if let Some(mut renderer) = renderer {
        renderer.update_live_terrain(&live.world);
        assert_eq!(renderer.live_section_count(), 0);
    }
}

/// Task 1B: releasing a section after its VRAM upload must drop not only the
/// session's shaped sidecars but also the renderer-side delta mirrors
/// (`external_baked_sections` / `external_unpacked_sections`), without retiring
/// the resident `external_sections` entry or the uploaded GPU geometry.
#[test]
fn release_uploaded_cpu_copies_drops_shaped_sidecar_deltas() {
    use std::sync::Arc;

    let (mut live, _tx) = session();
    let chunk_body = decoded_frame(0x27, &stone_chunk());
    live.apply_event(ClientPlayEvent::Play(PlayEvent::ChunkData(Box::new(
        decode_chunk_packet(&chunk_body, 24, 64).unwrap(),
    ))))
    .unwrap();
    live.poll([8.0, 8.0, 24.0], &[]);
    let Some(mut renderer) = assert_live_gpu_frame(&live.world) else {
        return;
    };
    let coord = SectionCoord(0, 0, 0);
    assert!(
        renderer.uploaded_section_coords_for_test().contains(&coord),
        "the section's upload was committed before CPU release"
    );

    // Worker-shaped sidecars mirrored through the normal upsert delta path.
    let shaped_rev = live.shaped_terrain_revision;
    let had_external = live.external_sections.contains_key(&coord);
    live.baked_sections.insert(coord, Arc::from([]));
    live.unpacked_sections.insert(coord, Arc::from([]));
    live.mark_external_upsert(coord);
    renderer.sync_external_sections_from(&mut live);
    assert_eq!(renderer.shaped_sidecar_counts_for_test(), (1, 1));

    live.release_uploaded_cpu_copies(&mut renderer);

    assert!(live.baked_sections.is_empty());
    assert!(live.unpacked_sections.is_empty());
    assert_eq!(
        live.shaped_terrain_revision,
        shaped_rev.wrapping_add(1),
        "release bumps the shaped-terrain revision"
    );
    // The renderer consumes the shaped-only delta on its next sync.
    renderer.sync_external_sections_from(&mut live);
    assert_eq!(
        renderer.shaped_sidecar_counts_for_test(),
        (0, 0),
        "external baked/unpacked delta mirrors must release their Arc clones"
    );
    assert_eq!(
        renderer.external_sections.contains_key(&coord),
        had_external,
        "shaped-only release must not retire a resident external_sections entry"
    );
    assert_eq!(
        renderer.live_section_count(),
        1,
        "VRAM geometry remains drawn"
    );
}

#[test]
fn toggle_flight_needs_may_fly_and_echoes_flags() {
    let (mut live, _tx, rx) = session_with_commands();
    live.status = SessionStatus::Playing;
    // No may_fly grant: a double-space never toggles and never emits.
    assert!(!live.toggle_flight());
    assert!(rx.try_recv().is_err());

    live.apply_event(ClientPlayEvent::Play(PlayEvent::PlayerAbilities {
        flags: 0x04, // may_fly only
        flying_speed: 0.05,
        walking_speed: 0.1,
    }))
    .unwrap();
    assert!(live.toggle_flight());
    assert_eq!(live.player_abilities.flags, 0x06);
    assert!(live.physics_state.is_creative_flying);
    match rx.try_recv() {
        Ok(WorkerCommand::PlayerAbilities { flags }) => assert_eq!(flags, 0x06),
        _ => panic!("expected PlayerAbilities echo"),
    }
    // Toggling back off clears the flag and echoes again.
    assert!(live.toggle_flight());
    assert_eq!(live.player_abilities.flags, 0x04);
    assert!(!live.physics_state.is_creative_flying);
    match rx.try_recv() {
        Ok(WorkerCommand::PlayerAbilities { flags }) => assert_eq!(flags, 0x04),
        _ => panic!("expected PlayerAbilities echo"),
    }
}

#[test]
fn prefetch_boost_map_prioritizes_predicted_heading_cone() {
    let (mut live, _tx) = session();
    live.pose = Some(PlayerPose {
        feet: [0.0, 70.0, 0.0],
        yaw: 0.0,
        pitch: 0.0,
    });
    live.last_motion_delta = [4.0, 0.0]; // moving +X
    live.refresh_prefetcher();
    let boosts = live.prefetch_boost_map();
    assert!(
        !boosts.is_empty(),
        "a clear heading must emit forward-cone prefetch entries"
    );
    assert!(
        boosts.keys().all(|&(cx, _)| cx > 0),
        "every boosted chunk lies in the +X heading cone: {boosts:?}"
    );
    let max_boost = boosts.values().copied().fold(0.0f32, f32::max);
    assert!(
        max_boost > 0.0 && max_boost <= PREFETCH_MAX_CHUNKS as f32 * PREFETCH_BOOST_BLOCKS_PER_RANK,
        "boosts stay bounded, got {max_boost}"
    );

    // A heading reversal cancels the stale entries and emits the new
    // cone only — stale generations never produce a boost.
    live.last_motion_delta = [-4.0, 0.0];
    live.refresh_prefetcher();
    let boosted = live.prefetch_boost_map();
    assert!(
        boosted.keys().all(|&(cx, _)| cx < 0),
        "after reversal every boost must point -X: {boosted:?}"
    );
}

#[test]
fn teleport_flushes_stale_prefetch_and_boosts_arrival_ring_once() {
    let (mut live, _tx) = session();
    live.pose = Some(PlayerPose {
        feet: [0.0, 70.0, 0.0],
        yaw: 0.0,
        pitch: 0.0,
    });
    live.last_motion_delta = [4.0, 0.0];
    live.refresh_prefetcher();
    assert!(live.prefetcher.pending_count() > 0);

    live.pose = Some(PlayerPose {
        feet: [100.0, 70.0, 0.0],
        yaw: 0.0,
        pitch: 0.0,
    });
    live.last_motion_delta = [40.0, 0.0];
    live.refresh_prefetcher();
    assert_eq!(
        live.prefetcher.pending_count(),
        0,
        "teleport must flush every stale directional bet immediately"
    );
    let ring = live.prefetch_boost_map();
    assert_eq!(ring.len(), 8);
    let base = ((100.0f64 / 16.0).floor() as i32, 0);
    assert!(ring
        .keys()
        .all(|&(cx, cz)| { (cx - base.0).abs().max((cz - base.1).abs()) == 1 }));
    assert!(ring.keys().any(|&(cx, _)| cx < base.0));
    assert!(ring.keys().any(|&(cx, _)| cx > base.0));
    assert!(ring.keys().any(|&(_, cz)| cz < base.1));
    assert!(ring.keys().any(|&(_, cz)| cz > base.1));

    // Refreshing the same sample again does not retrigger the teleport:
    // the ring is consumed and velocity-scaled +X lookahead resumes.
    live.refresh_prefetcher();
    let resumed = live.prefetch_boost_map();
    assert!(!resumed.is_empty());
    assert!(
        resumed.keys().all(|&(cx, _)| cx > base.0),
        "lookahead resumes in the movement direction: {resumed:?}"
    );
}

#[test]
fn velocity_scaled_prefetch_budget_is_smooth_and_capped() {
    let walking = velocity_scaled_prefetch_budget([0.07, 0.0]);
    let sprinting = velocity_scaled_prefetch_budget([0.10, 0.0]);
    let ice_boat = velocity_scaled_prefetch_budget([0.67, 0.0]);
    let elytra = velocity_scaled_prefetch_budget([1.0, 0.0]);
    assert!(walking.0 >= PREFETCH_MIN_VIEW_DISTANCE);
    assert!(sprinting.1 >= walking.1);
    assert!(ice_boat.0 > sprinting.0 || ice_boat.1 > sprinting.1);
    assert_eq!(elytra, (PREFETCH_VIEW_DISTANCE, PREFETCH_MAX_CHUNKS));
    assert!(elytra.0 <= PREFETCH_VIEW_DISTANCE && elytra.1 <= PREFETCH_MAX_CHUNKS);
    assert_eq!(
        velocity_scaled_prefetch_budget([f64::NAN, 0.0]),
        (PREFETCH_MIN_VIEW_DISTANCE, PREFETCH_MIN_CHUNKS)
    );
}

/// Vanilla builds a new `ParticleEngine` per level, so a dimension
/// change drops every live packet particle.
#[test]
fn dimension_change_clears_level_particles() {
    let (mut live, _tx) = session();
    live.apply_event(level_particles(55, 6, [0.0, 64.0, 0.0]))
        .unwrap();
    assert!(!live.vanilla_particles.is_empty());
    live.apply_event(ClientPlayEvent::Play(PlayEvent::Respawn {
        dimension: megu_client::protocol::DimensionMeta {
            name: "minecraft:the_nether".to_string(),
            has_skylight: false,
            ..megu_client::protocol::DimensionMeta::default()
        },
        game_mode: 0,
    }))
    .unwrap();
    assert!(live.vanilla_particles.is_empty());
}

/// Vanilla and modded block items take their emitted light from the
/// loaded registry rows, and a container inherits the emission of the
/// block or fluid its own name resolves to — no per-item table.
#[test]
fn declared_item_light_level_reads_registry_facts() {
    let (mut live, _tx) = session();
    live.world.registry = Some(light_fixture_registry());
    // Vanilla block item.
    assert_eq!(live.declared_item_light_level("minecraft:torch"), Some(14));
    // Modded block item: the same rows, no per-mod entry.
    assert_eq!(
        live.declared_item_light_level("mymod:plasma_lamp"),
        Some(12)
    );
    // A container carries what it holds: `minecraft:lava` is the fluid
    // block row, not an item row.
    assert_eq!(
        live.declared_item_light_level("minecraft:lava_bucket"),
        Some(15)
    );
    // Non-emitters stay dark instead of inheriting a guessed level.
    assert_eq!(live.declared_item_light_level("minecraft:stone"), None);
    assert_eq!(
        live.declared_item_light_level("minecraft:water_bucket"),
        None
    );
    assert_eq!(live.declared_item_light_level("minecraft:blaze_rod"), None);

    // The whole held-item path reads those facts.
    let torch = live
        .held_item_emitter(&stack(item_id("minecraft:torch")), false)
        .expect("a held torch emits");
    assert_eq!(torch.light_level, 14);
    // An item with no luminous block form and no vocabulary token is dark.
    assert!(live
        .held_item_emitter(&stack(item_id("minecraft:stick")), false)
        .is_none());
}

/// The resolver still owns spectrum, radius, flicker and quench; it is
/// fed the declared level instead of looking one up in a table.
#[test]
fn item_dynamic_light_spec_maps_emitter_families() {
    let torch = item_dynamic_light_spec("minecraft:torch", Some(14), false).unwrap();
    // Warm torch flame + open-flame flicker through the resolver.
    assert_eq!(torch.rgb, [1.0, 0.62, 0.22]);
    assert!(torch.flicker > 0.0, "open flame must flicker");
    assert!((13.0..=15.0).contains(&torch.radius));
    // Bare paths resolve the same as namespaced ids.
    assert_eq!(
        item_dynamic_light_spec("torch", Some(14), false),
        Some(torch)
    );

    // Open flames drown; enclosed lanterns keep burning underwater.
    assert_eq!(
        item_dynamic_light_spec("minecraft:torch", Some(14), true),
        None
    );
    assert_eq!(
        item_dynamic_light_spec("minecraft:campfire", Some(15), true),
        None
    );
    assert_eq!(
        item_dynamic_light_spec("minecraft:wall_torch", Some(14), true),
        None
    );
    assert!(item_dynamic_light_spec("minecraft:lantern", Some(15), true).is_some());
    assert!(item_dynamic_light_spec("minecraft:jack_o_lantern", Some(15), true).is_some());

    let soul = item_dynamic_light_spec("minecraft:soul_lantern", Some(10), false).unwrap();
    assert_eq!(soul.rgb, [0.3, 0.85, 1.0]);
    assert!((9.0..=11.0).contains(&soul.radius));

    let lava = item_dynamic_light_spec("minecraft:lava_bucket", Some(15), false).unwrap();
    assert!(lava.rgb[0] == 1.0 && lava.rgb[2] < 0.2, "lava stays golden");
    assert!((13.0..=15.0).contains(&lava.radius));

    let sea = item_dynamic_light_spec("minecraft:sea_lantern", Some(15), false).unwrap();
    assert!(sea.intensity > 0.5, "sea lantern must still shine");
    assert!((9.0..=15.0).contains(&sea.radius));

    let redstone = item_dynamic_light_spec("minecraft:redstone_torch", Some(7), false).unwrap();
    assert!(
        redstone.rgb[0] > 0.9 && redstone.rgb[1] < 0.3 && redstone.rgb[2] < 0.2,
        "redstone torch must glow crimson: {:?}",
        redstone.rgb
    );
    assert!((6.0..=9.0).contains(&redstone.radius));

    // Modded light-bearing items resolve through the same universal
    // vocabulary — no per-mod tables — with or without a declared level.
    let mod_gem = item_dynamic_light_spec("mymod:plasma_gem", None, false).unwrap();
    assert!(mod_gem.radius >= 8.0 && mod_gem.intensity > 0.5);

    assert_eq!(
        item_dynamic_light_spec("minecraft:stone", None, false),
        None
    );
    assert_eq!(item_dynamic_light_spec("minecraft:dirt", None, true), None);
}

/// Shears and sword rules name block classes, so they read the same
/// `material` column instead of block names: shears bite cobweb/leaves
/// instantly, wool fast, vines slowly; a sword is 15 on cobweb, instant on
/// the sword-instant tag and 1.5 on `#minecraft:sword_efficient`.
#[test]
fn tool_block_classes_come_from_the_material_column() {
    let speed = |item: &str, block: &str| {
        let meta = vanilla_block_mining_meta(block);
        let path = canonical_block_path(block);
        let tier = mining_tool_facts(item).1;
        mining_item_destroy_speed(item, &meta, path, None, tier, false)
    };
    assert_eq!(speed("minecraft:shears", "minecraft:cobweb"), 15.0);
    assert_eq!(speed("minecraft:shears", "minecraft:oak_leaves"), 15.0);
    assert_eq!(speed("minecraft:shears", "minecraft:white_wool"), 5.0);
    assert_eq!(speed("minecraft:shears", "minecraft:vine"), 2.0);
    assert_eq!(speed("minecraft:shears", "minecraft:stone"), 1.0);
    assert_eq!(speed("minecraft:diamond_sword", "minecraft:cobweb"), 15.0);
    assert_eq!(
        speed("minecraft:diamond_sword", "minecraft:bamboo"),
        f32::MAX
    );
    assert_eq!(
        speed("minecraft:diamond_sword", "minecraft:jack_o_lantern"),
        1.5
    );
    assert_eq!(speed("minecraft:diamond_sword", "minecraft:stone"), 1.0);
    // A modded block keeps the naming convention but no invented class.
    assert_eq!(speed("minecraft:shears", "mymod:rubber_leaves"), 15.0);
    assert_eq!(speed("minecraft:diamond_sword", "mymod:rubber_leaves"), 1.5);
    assert_eq!(speed("minecraft:diamond_sword", "mymod:brass_ore"), 1.0);
}

#[test]
fn collect_dynamic_lights_held_torch_hand_anchor_and_settings_gate() {
    let (mut live, _tx) = session();
    // The declared luminance of a held block item is a registry row, so a
    // checkout with no generated assets has no light to check here.
    if live.world.registry.is_none() {
        eprintln!("skipped: no pinned block registry (assets/ absent)");
        return;
    }
    live.pose = Some(PlayerPose {
        feet: [8.0, 64.0, 8.0],
        yaw: 0.0,
        pitch: 0.0,
    });
    live.hud.selected_slot = 0;
    live.player_inventory
        .insert(36, stack(item_id("minecraft:torch")));

    // World Effects (nature pack) no longer gates torch/entity
    // lights — the Video `Dynamic Lights` toggle owns the switch at
    // the call site — so a held torch lights even with it off.
    let lights = live.collect_dynamic_lights([8.0, 64.0, 8.0]);
    assert_eq!(lights.len(), 1);
    let torch = &lights[0];
    assert_eq!(torch.rgb, [1.0, 0.62, 0.22]);
    // Hand flame-tip anchor: yaw 0 -> forward +z, right -x, so the
    // torch floats slightly ahead (+z) and to the right (-x) at
    // hand height feet+1.48, not dead-center at the eye.
    assert_eq!(torch.pos, [7.75, 65.48, 8.35]);
    let spec = item_dynamic_light_spec("minecraft:torch", Some(14), false).unwrap();
    let jitter = spec.intensity * spec.flicker;
    assert!(
        (torch.intensity - spec.intensity).abs() <= jitter + 1e-6,
        "modulated flicker must stay inside the ±{:.2} band: {} vs {}",
        spec.flicker,
        torch.intensity,
        spec.intensity
    );

    // The brighter of the two hands wins: offhand lava bucket beats
    // the mainhand torch.
    live.player_inventory
        .insert(45, stack(item_id("minecraft:lava_bucket")));
    let lights = live.collect_dynamic_lights([8.0, 64.0, 8.0]);
    assert_eq!(lights.len(), 1);
    assert_eq!(lights[0].rgb[0], 1.0);
    assert!(
        lights[0].rgb[2] < 0.2,
        "lava stays golden: {:?}",
        lights[0].rgb
    );
    assert_eq!(lights[0].radius, 15.0);
}

#[test]
#[cfg(megu_vanilla_data)]
fn collect_dynamic_lights_mobs_fire_drops_and_remote_held_items() {
    let (mut live, _tx) = session();
    live.vanilla_plus_cfg.nature.enabled = true;

    // Blaze (type 8) and glow squid (type 48) emit on their own.
    add_entity(&mut live, 10, 8, [4.0, 64.0, 0.0]);
    add_entity(&mut live, 11, 48, [-4.0, 64.0, 0.0]);
    // A zombie (type 124) is dark until the on-fire flag lands.
    add_entity(&mut live, 12, 124, [0.0, 64.0, 4.0]);
    // Dropped torch: `minecraft:item` (type 58) + metadata slot 8.
    add_entity(&mut live, 13, 58, [0.0, 64.0, -4.0]);
    let mut item_meta = vec![8u8, 7];
    item_meta.extend_from_slice(&slot_wire(item_id("minecraft:torch")));
    item_meta.push(0xFF);
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetEntityData {
        eid: 13,
        raw_entries: item_meta,
    }))
    .unwrap();
    // Remote player (type 128) holding a torch in mainhand slot 0.
    add_entity(&mut live, 14, 128, [6.0, 64.0, 6.0]);
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetEquipment {
        eid: 14,
        entries: vec![EquipmentEntry {
            slot: 0,
            item_wire: slot_wire(item_id("minecraft:torch")),
        }],
    }))
    .unwrap();

    let lights = live.collect_dynamic_lights([0.0, 64.0, 0.0]);
    // Blaze, glow squid, dropped torch and the remote torch-holder:
    // four lights (the zombie stays dark until it burns).
    assert_eq!(lights.len(), 4);
    // Nearest-first ordering for the UBO pack: the farthest remote
    // player (dist² ~72.8) sorts last.
    assert_eq!(lights[3].pos, [6.0, 64.9, 6.0]);
    assert!(
        lights.iter().any(|l| l.rgb[0] == 1.0 && l.rgb[2] < 0.2),
        "blaze must glow magma-gold: {lights:?}"
    );
    assert!(
        lights.iter().any(|l| l.rgb[1] == 1.0 && l.rgb[0] < 1.0),
        "glow squid must emit its phosphor tint: {lights:?}"
    );
    assert!(
        lights.iter().filter(|l| l.rgb == [1.0, 0.62, 0.22]).count() == 2,
        "dropped + remote-held torches: {lights:?}"
    );

    // On-fire flag bit 0x01 lights even a non-luminous mob, and the
    // spectral-glow bit 0x40 gives a pale cyan-white emitter.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetEntityData {
        eid: 12,
        raw_entries: vec![0, 0, 0x01, 0xFF],
    }))
    .unwrap();
    let lights = live.collect_dynamic_lights([0.0, 64.0, 0.0]);
    assert_eq!(lights.len(), 5);
    assert!(
        lights.iter().any(|l| l.rgb == [1.0, 0.55, 0.12]),
        "burning zombie must carry the fire overlay: {lights:?}"
    );
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetEntityData {
        eid: 12,
        raw_entries: vec![0, 0, 0x40, 0xFF],
    }))
    .unwrap();
    let lights = live.collect_dynamic_lights([0.0, 64.0, 0.0]);
    assert_eq!(lights.len(), 5);
    assert!(
        lights.iter().any(|l| l.rgb == [0.75, 0.95, 1.0]),
        "glowing zombie must carry the spectral overlay: {lights:?}"
    );
}

#[test]
#[cfg(megu_vanilla_data)]
fn collect_dynamic_lights_caps_at_wgsl_64_light_budget() {
    let (mut live, _tx) = session();
    live.vanilla_plus_cfg.nature.enabled = true;
    // 80 blazes receding along +X from the camera.
    for index in 0..80 {
        add_entity(&mut live, 1000 + index, 8, [(index + 1) as f64, 64.0, 0.0]);
    }
    let lights = live.collect_dynamic_lights([0.0, 64.0, 0.0]);
    assert_eq!(lights.len(), MAX_DYNAMIC_LIGHTS);
    // The sort is stable nearest-first: the last admitted light is
    // closer than the first rejected one would have been.
    let farthest_kept = lights.iter().map(|l| l.pos[0]).fold(0.0f32, f32::max);
    assert!(
        farthest_kept <= MAX_DYNAMIC_LIGHTS as f32 + 0.5,
        "only the 64 nearest lights may be packed: {farthest_kept}"
    );
}

/// Vanilla `LevelRenderer.renderSnowAndRain`'s per-column facts come from
/// the loaded voxel columns: a single solid roof block clamps
/// `MOTION_BLOCKING` to its top face in that column only (the neighbouring
/// column keeps the dimension floor), the light nibbles ride through at
/// `max(surface, camera layer)`, and an unloaded column answers `None`
/// rather than inventing a surface.
#[test]
fn precipitation_columns_clip_at_the_motion_blocking_surface() {
    let (mut live, _tx) = session();
    let state_count = live.world.state_count;
    super::seed_air_column(&mut live, state_count);
    // `Heightmap.Types.MOTION_BLOCKING` counts any non-empty collision
    // shape; pick a full-cube state out of the loaded table instead of
    // pinning an id.
    let mut scratch = Vec::new();
    let solid = (1..state_count as u32)
        .find(|&state| live.entity_shadow_cell_is_full_cube(state, 0, 63, 0, &mut scratch))
        .expect("the block table has a full-cube state");
    {
        use megu_client::world::StoredSection;
        // `min_y = -64`, so section 7 spans y 48..=63. One solid block at
        // local `(0, 15, 0)` = world `(0, 63, 0)`: a one-block roof.
        let mut palette = megu_kernel::PalettedSection::new_single_bounded(0, state_count).unwrap();
        palette
            .set(megu_client_mesh::section_index(0, 15, 0), solid)
            .expect("the roof cell must fit the palette bound");
        let roof = StoredSection {
            palette,
            block_light: megu_client_mesh::CompactLight::Uniform(0),
            sky_light: megu_client_mesh::CompactLight::Uniform(15),
            // Plains: `has_precipitation`, temperature 0.8.
            biomes: [39; 64],
            has_non_air: true,
        };
        let col = live.world.columns.get_mut(&(0, 0)).unwrap();
        col.sections[7] = roof;
        // `surface_y = 64` sits in section 8 (y 64..=79), where precipitation
        // samples the biome and sky light above the roof.
        col.sections[8].biomes = [39; 64];
    }
    let mut scratch = Vec::new();
    // Under the roof: the column's `getFirstAvailable` is the roof's top
    // face, so the quad's bottom lands on it and nothing is drawn indoors.
    let roofed = live
        .precipitation_column(0, 0, 40, &mut scratch)
        .expect("column loaded");
    assert_eq!(
        roofed.surface_y, 64,
        "MOTION_BLOCKING surface above the roof"
    );
    assert_eq!(
        (roofed.block_light, roofed.sky_light),
        (0, 15),
        "the light sample is the roof column's own nibbles"
    );
    // The neighbouring column has no roof, so its surface is the dimension
    // floor: the scan is column-local, not section-wide.
    let open = live
        .precipitation_column(1, 0, 40, &mut scratch)
        .expect("column loaded");
    assert_eq!(open.surface_y, live.world.dimension.min_y);
    // `l2 = max(i2, j)`: a camera layer above the surface moves the light
    // sample up the column, not down onto the roof.
    let above = live
        .precipitation_column(0, 0, 70, &mut scratch)
        .expect("column loaded");
    assert_eq!(above.surface_y, 64);
    assert_eq!((above.block_light, above.sky_light), (0, 15));
    // An unloaded chunk answers `None` — the renderer counts it and draws
    // no column there, exactly like vanilla drawing nothing above nothing.
    assert!(live
        .precipitation_column(200, 5, 70, &mut scratch)
        .is_none());
    // `Biome.getPrecipitationAt`: plains is rain once the pinned world
    // facts are loaded, `NONE` (observable via
    // `biome_precipitation_facts_available`) when the artifact is absent.
    if live.biome_precipitation_facts_available() {
        assert_eq!(
            roofed.kind,
            crate::world_env_pass::ColumnPrecipitation::Rain,
            "plains precipitation is rain"
        );
    } else {
        assert_eq!(
            roofed.kind,
            crate::world_env_pass::ColumnPrecipitation::None,
            "no biome artifact means no precipitation, never a guess"
        );
    }
}

#[test]
fn collect_dynamic_lights_scans_placed_luminous_blocks() {
    let (mut live, _tx) = session();
    live.vanilla_plus_cfg.nature.enabled = true;
    let registry = luminous_test_registry();
    live.world.state_count = registry.state_count();
    live.world.registry = Some(registry);
    let state_count = live.world.state_count;
    super::seed_air_column(&mut live, state_count);

    // Torch on the floor, lit + unlit lamps, powered wire and a
    // modded lantern — plus a stone floor under them all.
    for x in -8..=8 {
        live.world
            .apply_block_update([x, 63, 0], 1)
            .expect("floor placement");
    }
    live.world.apply_block_update([0, 64, 0], 2).unwrap();
    live.world.apply_block_update([2, 64, 0], 4).unwrap();
    live.world.apply_block_update([-2, 64, 0], 3).unwrap();
    live.world.apply_block_update([4, 64, 0], 5).unwrap();
    live.world.apply_block_update([6, 64, 0], 6).unwrap();

    let lights = live.collect_dynamic_lights([0.0, 65.0, 0.0]);
    // Torch flame tip at the exact `torch_flame_world_offset`
    // standing origin [0.5, 0.625, 0.5], not the block centre.
    assert!(
        lights.iter().any(|l| l.pos == [0.5, 64.625, 0.5]),
        "placed torch must radiate from its flame tip: {lights:?}"
    );
    // Lit redstone lamp at the resolved block origin.
    assert!(
        lights.iter().any(|l| l.pos == [2.5, 64.5, 0.5]),
        "lit lamp must emit from its block origin: {lights:?}"
    );
    // Powered signal components glow subtly from the floor plane.
    let wire = lights
        .iter()
        .find(|l| (l.pos[0] - 4.5).abs() < 0.3 && l.pos[1] < 64.5);
    assert!(
        wire.is_some_and(|l| l.rgb[0] > 0.9 && l.rgb[1] < 0.3),
        "powered wire must glow crimson at floor height: {lights:?}"
    );
    // The modded lantern resolves through the same universal path.
    assert!(
        lights.iter().any(|l| l.pos == [6.5, 64.5, 0.5]),
        "modded luminous block must emit: {lights:?}"
    );
    // The unlit lamp state stays dark — the lit gate still applies.
    assert!(
        !lights.iter().any(|l| (l.pos[0] + 1.5).abs() < 0.6),
        "unlit lamp must not emit: {lights:?}"
    );
    // Torch flame is warm, lamp is warm-white, count is bounded.
    let torch = lights.iter().find(|l| l.pos == [0.5, 64.625, 0.5]).unwrap();
    assert_eq!(torch.rgb, [1.0, 0.62, 0.22]);
}

#[test]
fn placed_light_cache_hits_on_steady_camera_and_preserves_flicker() {
    let (mut live, _tx) = session();
    seed_placed_light_fixture(&mut live);

    // First frame scans (miss); the next frames at the same
    // integer block — different sub-block camera coords — must
    // all hit with zero rescans.
    live.world.time_of_day = 0;
    let first = live.collect_dynamic_lights([0.4, 65.4, 0.4]);
    assert_eq!(live.placed_light_cache_stats(), (0, 1));
    let second = live.collect_dynamic_lights([0.9, 65.9, 0.9]);
    let third = live.collect_dynamic_lights([0.0, 65.0, 0.0]);
    assert_eq!(live.placed_light_cache_stats(), (2, 1));
    // Positions/colors freeze at scan time and re-emit identically.
    for lights in [&second, &third] {
        assert_eq!(
            lights
                .iter()
                .map(|l| (l.pos, l.rgb, l.radius))
                .collect::<Vec<_>>(),
            first
                .iter()
                .map(|l| (l.pos, l.rgb, l.radius))
                .collect::<Vec<_>>()
        );
    }
    assert!(first.iter().any(|l| l.pos == [0.5, 64.625, 0.5]));

    // A forced rescan must reproduce the cached output bit-for-bit
    // (same tick_time_sec, same camera).
    live.placed_light_scan.get_mut().valid = false;
    let rescanned = live.collect_dynamic_lights([0.4, 65.4, 0.4]);
    assert_eq!(
        first
            .iter()
            .map(|l| (l.pos, l.rgb, l.radius, l.intensity))
            .collect::<Vec<_>>(),
        rescanned
            .iter()
            .map(|l| (l.pos, l.rgb, l.radius, l.intensity))
            .collect::<Vec<_>>()
    );
    assert_eq!(live.placed_light_cache_stats().1, 2);

    // Advancing `tick_time_sec` stays on the hit path but flicker
    // still animates — the open-flame modulation re-evaluates per
    // frame instead of freezing at scan time.
    let torch = |lights: &[megu_client_mesh::vfx_engine::DynamicColoredLight]| {
        lights
            .iter()
            .find(|l| l.pos == [0.5, 64.625, 0.5])
            .map(|l| l.intensity)
            .expect("torch light present")
    };
    let mut distinct = std::collections::BTreeSet::new();
    for &tick in &[0_i64, 37, 91, 153, 611] {
        live.world.time_of_day = tick;
        let lights = live.collect_dynamic_lights([0.4, 65.4, 0.4]);
        distinct.insert(torch(&lights).to_bits());
    }
    assert!(
        distinct.len() > 1,
        "cached flicker must keep animating with tick time"
    );
    assert_eq!(live.placed_light_cache_stats().1, 2);
}

#[test]
fn placed_light_cache_invalidates_on_block_place_break_and_chunk_unload() {
    let (mut live, _tx) = session();
    live.vanilla_plus_cfg.nature.enabled = true;
    let registry = luminous_test_registry();
    live.world.state_count = registry.state_count();
    live.world.registry = Some(registry);
    let state_count = live.world.state_count;
    super::seed_air_column(&mut live, state_count);

    // Baseline: all-air box scans once, then hits.
    let baseline = live.collect_dynamic_lights([0.0, 65.0, 0.0]);
    assert!(baseline.is_empty());
    let _ = live.collect_dynamic_lights([0.0, 65.0, 0.0]);
    assert_eq!(live.placed_light_cache_stats(), (1, 1));

    // Placing a torch under a still camera must invalidate on the
    // very next frame — the world mutation counters move
    // synchronously with `apply_block_update`.
    live.world.apply_block_update([0, 64, 0], 2).unwrap();
    let lit = live.collect_dynamic_lights([0.0, 65.0, 0.0]);
    assert!(
        lit.iter().any(|l| l.pos == [0.5, 64.625, 0.5]),
        "placed torch must emit the same frame: {lit:?}"
    );
    assert_eq!(live.placed_light_cache_stats(), (1, 2));
    let _ = live.collect_dynamic_lights([0.0, 65.0, 0.0]);
    assert_eq!(live.placed_light_cache_stats(), (2, 2));

    // Breaking it invalidates just as fast.
    live.world.apply_block_update([0, 64, 0], 0).unwrap();
    let dark = live.collect_dynamic_lights([0.0, 65.0, 0.0]);
    assert!(dark.is_empty(), "broken torch must go dark: {dark:?}");
    assert_eq!(live.placed_light_cache_stats(), (2, 3));

    // Relight, then unload the whole column: every overlapping
    // section disappears, so the cache drops and the box goes dark.
    live.world.apply_block_update([0, 64, 0], 2).unwrap();
    let _ = live.collect_dynamic_lights([0.0, 65.0, 0.0]);
    let _ = live.collect_dynamic_lights([0.0, 65.0, 0.0]);
    assert_eq!(live.placed_light_cache_stats(), (3, 4));
    live.world.unload_chunk(0, 0);
    let unloaded = live.collect_dynamic_lights([0.0, 65.0, 0.0]);
    assert!(
        unloaded.is_empty(),
        "unloaded chunk emits no lights: {unloaded:?}"
    );
    assert_eq!(live.placed_light_cache_stats(), (3, 5));
}

#[test]
fn placed_light_cache_invalidates_on_camera_block_crossing() {
    let (mut live, _tx) = session();
    seed_placed_light_fixture(&mut live);

    let _ = live.collect_dynamic_lights([0.9, 65.0, 0.9]);
    assert_eq!(live.placed_light_cache_stats(), (0, 1));
    // Sub-block drift inside block 0 stays cached.
    let _ = live.collect_dynamic_lights([0.99, 65.9, 0.99]);
    assert_eq!(live.placed_light_cache_stats(), (1, 1));
    // Crossing into block 1 re-anchors the ±8 window: one miss,
    // then hits again on the new center.
    let _ = live.collect_dynamic_lights([1.1, 65.0, 0.9]);
    assert_eq!(live.placed_light_cache_stats(), (1, 2));
    let _ = live.collect_dynamic_lights([1.9, 65.0, 0.9]);
    assert_eq!(live.placed_light_cache_stats(), (2, 2));
    // Moving one block in y/z re-anchors as well.
    let _ = live.collect_dynamic_lights([1.9, 66.1, 0.9]);
    let _ = live.collect_dynamic_lights([1.9, 66.1, -0.1]);
    assert_eq!(live.placed_light_cache_stats(), (2, 4));
}

#[test]
fn placed_light_overlapping_sections_always_bounded_by_eight() {
    use std::collections::BTreeSet;
    // For every `rem_euclid(16)` residue the ±8 axis window spans
    // exactly two sections whose local ranges union to the full
    // 17-cell window — so the 3-D box always overlaps exactly 8.
    for base in [-32, -16, 0, 16, 160] {
        for rem in 0..16 {
            let c = base + rem;
            let axis = placed_scan_axis(c);
            assert_eq!(axis.len(), 2);
            assert_eq!(axis[0].0 + 1, axis[1].0);
            let mut cells = BTreeSet::new();
            for (s, range) in &axis {
                for l in range.clone() {
                    cells.insert(s * 16 + l);
                }
            }
            let expect: BTreeSet<i32> =
                (c - PLACED_LIGHT_SCAN_RADIUS..=c + PLACED_LIGHT_SCAN_RADIUS).collect();
            assert_eq!(cells, expect, "axis coverage for c={c}");
        }
    }
    // The 3-D sweep touches exactly eight distinct section coords
    // for a spread of centers (including negative coords).
    for center in [0, 7, 8, 15, -1, -9, 64, -64, 1000] {
        let mut coords = BTreeSet::new();
        for (sy, _) in placed_scan_axis(center) {
            for (sz, _) in placed_scan_axis(center) {
                for (sx, _) in placed_scan_axis(center) {
                    coords.insert((sx, sy, sz));
                }
            }
        }
        assert_eq!(coords.len(), 8, "center={center}");
    }
}

/// `updateLightTexture`'s `f6` is the Darkness `getBlendFactor` ramp, not
/// a flat `1.0`: a freshly applied Darkness effect reads `0` on the light
/// lane, rises at `1/22` per tick to `1.0`, and fades back out over the
/// effect's last 22 ticks. The retired implementation returned `1.0` from
/// the first frame, so the light map snapped dark instead of fading.
#[test]
fn light_effect_lanes_carry_the_darkness_blend_ramp() {
    let (mut live, _tx) = session();
    let player = 7;
    live.player_entity_id = Some(player);
    live.mob_effects.entry(player).or_default().insert(
        DARKNESS_EFFECT_ID,
        LiveMobEffect {
            amplifier: 0,
            duration: 400,
            flags: 0,
            blend_factor: 0.0,
            blend_factor_previous: 0.0,
        },
    );
    // Frame 0: the effect exists, its `BlendState` has not ramped yet.
    let (_, darkness, _) = live.light_effect_lanes();
    assert!(
        darkness.abs() < 1.0e-6,
        "a fresh Darkness effect must fade in, not snap the light map dark: {darkness}"
    );
    // Eleven ticks in, `getBlendFactor` at a tick boundary reads the
    // previous frame's `10/22`.
    for _ in 0..11 {
        live.tick_gameplay_frame(0.05);
    }
    let (_, darkness, _) = live.light_effect_lanes();
    assert!(
        (darkness - (10.0 / 22.0)).abs() < 1.0e-3,
        "11 ticks into the 22-tick ramp: {darkness}"
    );
    // Mid-tick the light lane and the fog lane lerp the same pair.
    live.status_effect_accumulator = 0.025;
    let (_, darkness, _) = live.light_effect_lanes();
    let (_, _, blend) = live.fog_mob_effect_state();
    assert_eq!(
        darkness, blend,
        "the light map and the fog read one Darkness ramp"
    );
    assert!((darkness - (21.0 / 44.0)).abs() < 1.0e-3);
    live.status_effect_accumulator = 0.0;
    // The ramp completes at tick 22 and holds while the duration is
    // outside the fade window.
    for _ in 0..30 {
        live.tick_gameplay_frame(0.05);
    }
    let (_, darkness, _) = live.light_effect_lanes();
    assert!(
        (darkness - 1.0).abs() < 1.0e-3,
        "a sustained Darkness effect reads the full blend: {darkness}"
    );
    // An effect with no Darkness instance leaves the lane at `0.0`
    // (`getDarknessGamma` returns `0` without the effect).
    live.mob_effects.get_mut(&player).unwrap().clear();
    assert_eq!(live.light_effect_lanes().1, 0.0);
}

/// The off-thread `SectionMesh` lane publishes into `external_sections`
/// and never touches the world's mesh cache, so a column it meshed used to
/// look unmeshed to the LOD "loaded full" set — and the flat summary drew
/// over the real mesh. The column identity must move with the lane's
/// content epoch for the same reason.
#[test]
fn active_full_detail_columns_sees_offthread_lane_sections() {
    let (mut live, _tx) = session();
    let state_count = live.world.state_count;
    seed_air_column(&mut live, state_count);
    assert!(
        live.active_full_detail_columns().is_empty(),
        "an unmeshed column carries no full-detail geometry"
    );
    let min_section = live.world.dimension.min_section_y();
    let coord = SectionCoord(0, min_section, 0);
    let epoch = live.lod_full_detail_epoch();
    live.insert_external_section(coord, external_mesh_stub());
    assert!(
        live.lod_full_detail_epoch() > epoch,
        "publishing a lane mesh must move the LOD full-detail epoch"
    );
    assert_eq!(
        live.active_full_detail_columns(),
        HashSet::from([(0, 0)]),
        "a lane-meshed column is full detail"
    );
    // D5: the lane's content epoch rides the column identity, so a cached
    // summary can never survive a lane completion.
    let revision = live.column_mesh_revision(0, 0, min_section);
    live.section_mesh_lane.mark_dirty(coord);
    assert_ne!(
        live.column_mesh_revision(0, 0, min_section),
        revision,
        "a lane dirty mark must move the column identity"
    );
    // Dropping the payload hands the column back to the summary.
    assert!(live.remove_external_section(coord).is_some());
    assert!(live.active_full_detail_columns().is_empty());
}
