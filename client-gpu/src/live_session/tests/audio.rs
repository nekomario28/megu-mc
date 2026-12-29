// SPDX-License-Identifier: LGPL-3.0-or-later
//! `live_session` audio regression tests.

#![allow(unused_imports)]

use super::super::*;
use super::*;
use crate::live_session::play_events::demo_hint_line;

#[test]
fn sw6d_frames_drain_into_render_bank_and_interpolate() {
    let (mut live, tx) = session();
    tx.send(WorkerMessage::Play(framed(
        SUBWORLD_SYNC_CHANNEL,
        &sw6d_test_frame(&[(77, 4.0, 0x01)]),
    )))
    .unwrap();
    tx.send(WorkerMessage::Play(framed(
        SUBWORLD_SYNC_CHANNEL,
        &sw6d_test_frame(&[(77, 10.0, 0x01)]),
    )))
    .unwrap();
    live.poll([0.0; 3], &[]);
    assert_eq!(live.player_subworld(), Some(77));
    // `poll` interpolates against the previous snapshot instead of
    // snapping the transform to the newest pose.
    let x = live.subworlds.get(77).unwrap().transform.position[0];
    assert!(x < 5.0, "interpolated transform must not snap to {x}");
}

#[test]
fn voice_config_notice_decodes_from_the_megu_voice_channel() {
    use megu_proto::voice_relay::encode_voice_config;

    let (mut live, _tx) = session();
    // A vanilla server never offers a relay: no notice, so the window has
    // nothing to build a `VCR1` client from and opens no socket.
    assert!(live.voice_config().is_none());

    let notice = VoiceConfigNotice {
        udp_port: 24454,
        secret: [0x5a; 16],
        max_distance: 48.0,
        whisper_distance: 8.0,
    };
    let payload = encode_voice_config(&notice).expect("VCFG frame encodes");
    live.ingest_custom_channel_payload_for_test(
        megu_proto::voice_relay::VOICE_CONFIG_CHANNEL,
        &payload,
    );
    assert_eq!(live.voice_config(), Some(notice));
    assert_eq!(live.voice_config_frames_rejected, 0);
    // The typed arm owns the frame: the notice is decoded state, not opaque
    // mod bytes, so the generic inbox stays empty.
    assert_eq!(live.custom_payload_inbox.queued_len(), 0);
}

#[test]
fn malformed_voice_config_frames_fail_closed() {
    use megu_proto::voice_relay::encode_voice_config;

    let (mut live, _tx) = session();
    // Wrong magic / wrong length / port 0 are all rejected and counted, and
    // never leave a partially-applied notice behind.
    live.ingest_custom_channel_payload_for_test(
        megu_proto::voice_relay::VOICE_CONFIG_CHANNEL,
        b"not-a-vcfg-frame",
    );
    assert!(live.voice_config().is_none());
    assert_eq!(live.voice_config_frames_rejected, 1);
    assert_eq!(live.custom_payload_inbox.queued_len(), 0);

    let notice = VoiceConfigNotice {
        udp_port: 24454,
        secret: [0x11; 16],
        max_distance: 32.0,
        whisper_distance: 4.0,
    };
    let good = encode_voice_config(&notice).expect("VCFG frame encodes");
    live.ingest_custom_channel_payload_for_test(
        megu_proto::voice_relay::VOICE_CONFIG_CHANNEL,
        &good,
    );
    assert_eq!(live.voice_config(), Some(notice));

    // A truncated frame after a good one is still fail-closed: the previous
    // notice survives, so a corrupt re-advertisement can never silently
    // repoint a live session at a half-decoded relay port or secret.
    live.ingest_custom_channel_payload_for_test(
        megu_proto::voice_relay::VOICE_CONFIG_CHANNEL,
        &good[..good.len() - 1],
    );
    assert_eq!(live.voice_config(), Some(notice));
    assert_eq!(live.voice_config_frames_rejected, 2);
}

#[test]
fn server_peer_and_local_uuid_seed_the_voice_relay_address() {
    let (mut live, tx) = session();
    assert!(live.server_peer_ip().is_none());
    assert!(live.local_player_uuid_bytes().is_none());

    live.set_local_player_uuid([7; 16]);
    assert_eq!(live.local_player_uuid_bytes(), Some([7; 16]));

    // The worker reports the address it reached before `Connected`, so the
    // play-phase drain has the host half of the relay address in hand.
    let peer = SocketAddr::from(([203, 0, 113, 9], 25565));
    tx.send(WorkerMessage::ServerPeer(peer)).unwrap();
    live.poll([0.0; 3], &[]);
    assert_eq!(live.server_peer_ip(), Some(peer.ip()));
}

#[test]
fn ssn1_season_frames_drive_ambience_and_atmosphere() {
    let (mut live, _tx) = session();
    assert!(live.latest_season.is_none());
    assert!(live.season_ambience.is_seasonless);
    let base_target = live.atmosphere_blender.target();

    // Mid-autumn frame with a warm crimson foliage tint.
    let autumn = ssn1_frame(7, 32_767, [255, 120, 40], [200, 160, 80], 0);
    live.apply_event(framed(CHANNEL_SEASON_V1, &autumn))
        .unwrap();
    assert_eq!(
        live.latest_season.as_ref().unwrap().sub_season_idx,
        7,
        "SSN1 should reach LiveSession"
    );
    assert_eq!(live.season_ambience.season, ActiveSeasonKind::Autumn);
    assert!(!live.season_ambience.is_seasonless);
    assert_eq!(live.season_ambience.sub_season_index, 7);
    assert!(live.season_ambience.autumn_ramp() > 0.5);
    assert_eq!(live.nature_env.season, live.season_ambience);

    // The foliage multiplier tinted the blend target: green/blue drop
    // while the (already 1.0) red channel holds.
    let autumn_target = live.atmosphere_blender.target();
    assert!(autumn_target.ambient_rgb[1] < base_target.ambient_rgb[1]);
    assert!(autumn_target.ambient_rgb[2] < base_target.ambient_rgb[2]);
    assert!((autumn_target.ambient_rgb[0] - base_target.ambient_rgb[0]).abs() < 1e-6);

    // A mid-winter frame with snow enabled: frosty haze + snow motes.
    let winter = ssn1_frame(10, 49_151, [235, 240, 255], [220, 230, 240], 0b100);
    live.apply_event(framed(CHANNEL_SEASON_V1, &winter))
        .unwrap();
    assert_eq!(live.season_ambience.season, ActiveSeasonKind::Winter);
    assert!(live.season_ambience.snow_override);
    assert!(live.season_ambience.snow_amount() > 0.5);
    let winter_target = live.atmosphere_blender.target();
    assert!(
        winter_target.fog_density > autumn_target.fog_density,
        "winter snow should haze the fog"
    );
    assert!(winter_target.sun_intensity < autumn_target.sun_intensity);

    // The ambience tick picks the live season up: snow drifts, and the
    // pack toggle still gates spawning (default OFF stays quiet).
    for _ in 0..40 {
        live.step_nature_ambience(0.05);
    }
    assert!(
        live.nature_ambience
            .particles()
            .iter()
            .all(|p| !matches!(p.kind, NatureParticleKind::SnowMote { .. })),
        "default-OFF pack must emit no ambience"
    );
    live.vanilla_plus_cfg.nature.enabled = true;
    live.vanilla_plus_cfg.nature.nature_ambience = true;
    for _ in 0..40 {
        live.step_nature_ambience(0.05);
    }
    assert!(
        live.nature_ambience
            .particles()
            .iter()
            .any(|p| matches!(p.kind, NatureParticleKind::SnowMote { .. })),
        "winter SSN1 should drift snow motes through NatureAmbience"
    );

    // A tropical frame keeps the same sub-season but kills the snow.
    let tropical = ssn1_frame(10, 49_151, [200, 255, 200], [180, 240, 180], 0b101);
    live.apply_event(framed(CHANNEL_SEASON_V1, &tropical))
        .unwrap();
    assert!(live.season_ambience.is_tropical);
    assert_eq!(live.season_ambience.snow_amount(), 0.0);
    let tropical_target = live.atmosphere_blender.target();
    assert!(
        tropical_target.fog_density < winter_target.fog_density,
        "tropical dims lose the snowy haze"
    );
}

#[test]
fn respawn_clears_stale_season_tint_and_ambience() {
    let (mut live, _tx) = session();
    // Install a winter SSN1 frame: tinted atmosphere target + winter
    // ambience state.
    let winter = ssn1_frame(10, 49_151, [235, 240, 255], [220, 230, 240], 0b100);
    live.apply_event(framed(CHANNEL_SEASON_V1, &winter))
        .unwrap();
    assert!(!live.season_ambience.is_seasonless);
    assert_ne!(
        live.atmosphere_blender.target(),
        live.base_atmosphere_target
    );

    // Respawning into another dimension must not keep the old
    // dimension's seasonal grade or ambience: the untinted base is
    // restored and the SSN1 bookkeeping resets until the next frame.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::Respawn {
        dimension: DimensionMeta {
            name: "minecraft:the_nether".to_string(),
            min_y: 0,
            height: 256,
            has_skylight: false,
        },
        game_mode: 0,
    }))
    .unwrap();
    assert!(live.latest_season.is_none());
    assert!(live.season_ambience.is_seasonless);
    assert!(live.nature_env.season.is_seasonless);
    assert_eq!(
        live.atmosphere_blender.target(),
        live.base_atmosphere_target
    );
    assert_eq!(
        live.atmosphere_blender.current(),
        live.base_atmosphere_target
    );
}

#[test]
fn tactile_effects_default_off_stays_silent() {
    let (mut live, _tx) = session();
    assert_eq!(live.tactile_config().preset, TactilePreset::Off);
    assert_eq!(live.tactile_sim().len(), 0);
    assert_eq!(live.tactile_sim().tier(), live.vfx.budget_tier());

    live.on_fluid_entry(FluidEntryEvent {
        pos: [0.0, 64.0, 0.0],
        impact_speed: 6.0,
        body: FluidEntryBody::PlayerOrMediumMob,
        is_lava: false,
        seed_tick: 42,
    });
    live.on_tree_shake([0.0, 70.0, 0.0], None, 1.0);
    live.on_footstep_or_landing([0.0, 64.0, 0.0], GroundSurfaceKind::Snow, 5.0);
    live.on_impact_sparks(
        [0.0, 64.0, 0.0],
        [0.0, 1.0, 0.0],
        ImpactMaterial::CriticalHit,
    );
    live.step_tactile_frame(0.05, 18_000, true, true, 0, 0.9, true);
    assert_eq!(live.tactile_sim().len(), 0, "Off preset emits no particles");
    assert!(live.latest_night_sky_drama().is_empty());
    assert_eq!(
        live.latest_camera_micro_offset(),
        CameraMicroOffset::default()
    );

    // Even with the camera opt-in flag set, the Off preset pins the
    // micro-physics output to an exact zero offset.
    live.set_tactile_config(TactileEffectsConfig {
        subtle_camera_motion: true,
        ..TactileEffectsConfig::default()
    });
    live.on_footstep_or_landing([0.0, 64.0, 0.0], GroundSurfaceKind::StoneOrWood, 8.0);
    live.step_tactile_frame(0.05, 18_100, true, false, 15, 0.0, false);
    assert_eq!(
        live.latest_camera_micro_offset(),
        CameraMicroOffset::default(),
        "Off preset must zero the camera offset even when opted in"
    );
    assert_eq!(live.tactile_sim().len(), 0);
}

#[test]
fn tactile_effects_fancy_and_live_seasons_drive_sky_splash_leaves_audio() {
    let (mut live, _tx) = session();

    // A mid-winter SSN1 frame with snow override.
    let winter = ssn1_frame(10, 49_151, [235, 240, 255], [220, 230, 240], 0b100);
    live.apply_event(framed(CHANNEL_SEASON_V1, &winter))
        .unwrap();
    assert_eq!(live.season_ambience.season, ActiveSeasonKind::Winter);
    assert!(live.season_ambience.snow_override);

    live.set_tactile_config(TactileEffectsConfig {
        preset: TactilePreset::Fancy,
        ..TactileEffectsConfig::default()
    });
    assert_eq!(live.tactile_config().preset, TactilePreset::Fancy);
    assert_eq!(live.tactile_sim().config().preset, TactilePreset::Fancy);

    // Winter clear night -> polar aurora bands in the sky layer.
    live.step_tactile_frame(0.05, 18_000, true, false, 4, 0.0, false);
    assert!(
        !live.latest_night_sky_drama().aurora_bands.is_empty(),
        "winter SSN1 + Fancy should drive polar aurora bands"
    );

    // Water entry -> droplets plus a concentric ripple ring.
    let before = live.tactile_sim().len();
    live.on_fluid_entry(FluidEntryEvent {
        pos: [2.0, 63.0, 2.0],
        impact_speed: 8.0,
        body: FluidEntryBody::PlayerOrMediumMob,
        is_lava: false,
        seed_tick: 7,
    });
    let spawned = &live.tactile_sim().particles()[before..];
    assert!(
        spawned
            .iter()
            .any(|p| matches!(p.kind, TactileParticleKind::SplashDroplet)),
        "water entry must spawn splash droplets"
    );
    assert!(
        spawned
            .iter()
            .any(|p| matches!(p.kind, TactileParticleKind::WaterRippleRing { .. })),
        "water entry must spawn a concentric ripple ring"
    );

    // Spring SSN1 -> a trunk shake sheds sakura-pink petals.
    let spring = ssn1_frame(1, 30_000, [255, 200, 220], [200, 230, 180], 0);
    live.apply_event(framed(CHANNEL_SEASON_V1, &spring))
        .unwrap();
    assert_eq!(live.season_ambience.season, ActiveSeasonKind::Spring);
    let before = live.tactile_sim().len();
    live.on_tree_shake([4.0, 70.0, 4.0], None, 1.0);
    let petals = &live.tactile_sim().particles()[before..];
    assert!(!petals.is_empty(), "spring shake must shed petals");
    assert!(
        petals
            .iter()
            .all(|p| matches!(p.kind, TactileParticleKind::LeafPetal)
                && p.rgba[0] > 0.9
                && p.rgba[2] > p.rgba[1]),
        "spring seasonal pick must tint petals sakura pink"
    );

    // Autumn SSN1 -> maple-amber leaves, and the aurora is gone now
    // that the live season is no longer winter.
    let autumn = ssn1_frame(7, 32_767, [255, 120, 40], [200, 160, 80], 0);
    live.apply_event(framed(CHANNEL_SEASON_V1, &autumn))
        .unwrap();
    assert_eq!(live.season_ambience.season, ActiveSeasonKind::Autumn);
    let before = live.tactile_sim().len();
    live.on_tree_shake([8.0, 70.0, 8.0], None, 1.0);
    let petals = &live.tactile_sim().particles()[before..];
    assert!(!petals.is_empty(), "autumn shake must shed leaves");
    assert!(
        petals
            .iter()
            .all(|p| matches!(p.kind, TactileParticleKind::LeafPetal)
                && p.rgba[0] > p.rgba[1]
                && p.rgba[1] > p.rgba[2] + 0.1),
        "autumn seasonal pick must tint leaves maple amber"
    );
    live.step_tactile_frame(0.05, 18_000, true, false, 4, 0.0, false);
    assert!(
        live.latest_night_sky_drama().aurora_bands.is_empty(),
        "autumn nights get no polar aurora: live seasonal coupling"
    );

    // Submerged in a dark enclosed cave while it rains: underwater
    // low-pass, cave reverb and rain-eaves occlusion all engage.
    live.step_tactile_frame(0.05, 18_100, true, true, 0, 0.9, true);
    let hint = live.latest_audio_hint();
    assert!(hint.underwater_lowpass > 0.0, "submerged -> low-pass");
    assert!(hint.cave_reverb_mix > 0.0, "dark enclosed -> reverb");
    assert!(hint.rain_eaves_occlusion > 0.0, "rain + cover -> occlusion");
}

#[test]
fn poll_consumes_ducb_select_arm_as_drain_profile() {
    let (mut live, _tx) = session();
    let mut ui = megu_ui::state::UiState::new();
    // Untried arms win lowest-first; each poll selects the next arm
    // and the submit cap follows the selected drain profile.
    let mut caps = Vec::new();
    for _ in 0..4 {
        live.poll([8.0, 20.0, 24.0], &[]);
        caps.push((live.ducb_selected_arm(), live.offthread_submit_cap()));
        live.record_frame_and_refresh_compact_debug_hud(1.0 / 60.0, 1.0 / 60.0, &mut ui);
    }
    assert_eq!(
        caps,
        vec![(0, 2), (1, 8), (2, 16), (3, 32)],
        "select_arm must steer the off-thread submission cap each poll"
    );
}

/// The blast sound's pitch is the only per-blast variance vanilla has:
/// `(1 + (rand - rand) * 0.2) * 0.7`, inside `0.56..=0.84` and different
/// for two otherwise identical blasts.
#[test]
fn explosion_sound_pitch_stays_inside_the_vanilla_band_and_varies() {
    let mut low = f32::MAX;
    let mut high = f32::MIN;
    let mut pitches = Vec::new();
    for step in 0..64u64 {
        let pitch = explosion_sound_pitch(step.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        assert!(
            (0.56..=0.84).contains(&pitch),
            "pitch {pitch} left the vanilla 0.56..=0.84 band"
        );
        low = low.min(pitch);
        high = high.max(pitch);
        pitches.push(pitch);
    }
    // The triangular `rand - rand` draw spans the band, not just its middle.
    assert!(low < 0.62 && high > 0.78, "band {low}..={high}");
    assert!(pitches.windows(2).any(|pair| pair[0] != pair[1]));

    // Two identical blasts each draw a particle seed and a pitch seed, so
    // they can never reuse one pitch.
    let (mut live, _tx) = session();
    let blast = |live: &mut LiveSession| {
        live.apply_event(ClientPlayEvent::Play(PlayEvent::Explosion {
            x: 0.0,
            y: 64.0,
            z: 0.0,
            power: 1.0,
            records: Vec::new(),
            knockback: [0.0; 3],
            block_interaction: 1,
            small_particle_id: 22,
            large_particle_id: 21,
            sound_name: Some("minecraft:entity.generic.explode".to_string()),
            sound_id: None,
        }))
        .unwrap();
    };
    blast(&mut live);
    let after_first = live.level_particle_sequence;
    blast(&mut live);
    assert_eq!(live.level_particle_sequence, after_first + 2);
}

/// `level_event`/`block_event`/`level_particles`/`take_item_entity`
/// flow through `apply_play` into the bounded world history queues —
/// and into synthesized sound ingests that must never error.
#[test]
fn world_feedback_events_route_to_queues_and_sound() {
    let (mut live, _tx) = session();
    let particle_data = [0.2f32, 0.8, 0.4, 1.0]
        .into_iter()
        .flat_map(f32::to_be_bytes)
        .collect();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::LevelEvent {
        event: 1006,
        pos: [1, 64, 2],
        data: 0,
        disable_relative_volume: false,
    }))
    .unwrap();
    assert_eq!(live.world.level_events.len(), 1);

    live.apply_event(ClientPlayEvent::Play(PlayEvent::BlockEvent {
        pos: [1, 64, 2],
        action: 0,
        parameter: 0,
        block_type: 33,
    }))
    .unwrap();
    assert_eq!(live.world.block_events.len(), 1);

    live.apply_event(ClientPlayEvent::Play(PlayEvent::LevelParticles {
        particle_id: 13,
        long_distance: false,
        x: 1.0,
        y: 65.0,
        z: 2.0,
        offset_x: 0.0,
        offset_y: 0.0,
        offset_z: 0.0,
        max_speed: 0.0,
        count: 4,
        particle_data,
    }))
    .unwrap();
    // The packet stage drains the queue into the billboard store, which
    // keeps the packet's `count` as four independent particles of the
    // decoded kind (`13` = `dust`) carrying the dust payload.
    assert_eq!(live.world.level_particles.len(), 0);
    assert_eq!(live.vanilla_particles.len(), 4);
    for particle in live.vanilla_particles.particles() {
        assert_eq!(particle.kind, VanillaParticleKind::Dust);
        assert_eq!(
            particle.payload,
            VanillaParticlePayload::Dust {
                rgb: [0.2, 0.8, 0.4],
                scale: 1.0,
            }
        );
    }

    live.apply_event(ClientPlayEvent::Play(PlayEvent::TakeItemEntity {
        item_entity: 5,
        player: 7,
        amount: 1,
    }))
    .unwrap();
    assert_eq!(live.world.item_pickups.len(), 1);
}

/// The level-event sound half is the generated artifact rather than a list
/// typed here: a case the pinned jar dispatches resolves, and the ids it
/// retired stay absent.
#[test]
fn level_event_sounds_come_from_the_artifact() {
    let Some(facts) = megu_client::level_event_sounds::active() else {
        assert!(
            megu_client::level_event_sounds::missing_reason().is_some(),
            "absent level-event facts state why"
        );
        return;
    };
    assert_eq!(
        facts.event(1000).and_then(|row| row.sound.as_deref()),
        Some("block.dispenser.dispense")
    );
    assert!(
        facts.event(1006).is_none(),
        "1.21.1 retired the door ids; they travel as sound_effect packets"
    );
    assert_eq!(
        facts.event(2002).map(|row| row.sound.is_none()),
        Some(true),
        "the splash-potion case owns no constant sound"
    );
}

/// The remaining synthesized tables stay pinned to the vanilla ordinals.
#[test]
fn synthesized_sound_tables_cover_the_vanilla_ids() {
    // The retired `block_event_sound` table synthesized chest/barrel/
    // shulker/bell/piston sounds at a hardcoded `0.5`/`1.0` on top of the
    // authoritative `sound_effect` packets the server already sends
    // (`audit G3` P1). Only the note block still owns client-side audio,
    // and its sound comes from the block state's own `instrument`
    // property — a block with no such property derives nothing.
    let (live, _tx) = session();
    assert_eq!(
        note_block_instrument(&live.world, u32::MAX),
        None,
        "a note block whose state is unknown plays no synthesized note"
    );

    let break_sound =
        |name: &str| block_sound_group_fact(name).map(|g| format!("minecraft:{}", g.break_sound));
    if crate::block_sound_facts::active().is_some() {
        assert_eq!(
            live.note_block_sound_for_instrument("dragon").as_deref(),
            Some("minecraft:block.note_block.imitate.ender_dragon")
        );
        assert_eq!(
            live.note_block_sound_for_instrument("piglin").as_deref(),
            Some("minecraft:block.note_block.imitate.piglin")
        );
        assert_eq!(
            live.note_block_sound_for_instrument("custom_head"),
            None,
            "custom_head placeholder ui.button.click must not play as a synthesized note"
        );
        assert_eq!(
            break_sound("minecraft:oak_log").as_deref(),
            Some("minecraft:block.wood.break")
        );
        assert_eq!(
            break_sound("minecraft:glass").as_deref(),
            Some("minecraft:block.glass.break")
        );
        assert_eq!(
            break_sound("minecraft:stone").as_deref(),
            Some("minecraft:block.stone.break")
        );
    } else {
        // Public clean-room checkouts omit the local jar-extracted
        // `assets/block_sound_facts_1211.json`; verify the reader fails
        // closed with a diagnostic instead of falling back to a hardcoded table.
        assert_eq!(break_sound("minecraft:oak_log"), None);
        assert!(crate::block_sound_facts::missing_reason().is_some());
    }

    assert!(demo_hint_line(103).is_some());
    assert!(demo_hint_line(104).is_some());
    assert!(demo_hint_line(55).is_none());
}

#[test]
fn custom_head_note_block_resolves_skull_nbt_sound_above_pos() {
    fn encode_skull_nbt(sound: Option<&str>) -> Vec<u8> {
        let mut out = vec![0x0a]; // TAG_Compound (unnamed network root)
        let write_str = |buf: &mut Vec<u8>, k: &str, v: &str| {
            buf.push(0x08);
            buf.extend_from_slice(&(k.len() as u16).to_be_bytes());
            buf.extend_from_slice(k.as_bytes());
            buf.extend_from_slice(&(v.len() as u16).to_be_bytes());
            buf.extend_from_slice(v.as_bytes());
        };
        write_str(&mut out, "id", "minecraft:skull");
        if let Some(s) = sound {
            write_str(&mut out, "note_block_sound", s);
        }
        out.push(0x00); // TAG_End
        out
    }

    let (mut live, _tx) = session();
    let note_pos = [4, 64, -2];
    let head_pos = [4, 65, -2];
    assert_eq!(live.note_block_custom_head_sound(note_pos), None);

    live.apply_event(ClientPlayEvent::Play(PlayEvent::BlockEntityData {
        pos: head_pos,
        kind: 15,
        nbt_bytes: encode_skull_nbt(Some("entity.warden.ambient")),
    }))
    .unwrap();
    assert_eq!(
        live.note_block_custom_head_sound(note_pos).as_deref(),
        Some("minecraft:entity.warden.ambient")
    );

    live.apply_event(ClientPlayEvent::Play(PlayEvent::BlockEntityData {
        pos: head_pos,
        kind: 15,
        nbt_bytes: encode_skull_nbt(None),
    }))
    .unwrap();
    assert_eq!(live.note_block_custom_head_sound(note_pos), None);
}
