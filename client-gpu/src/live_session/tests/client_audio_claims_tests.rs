// SPDX-License-Identifier: LGPL-3.0-or-later
//! `live_session::client_audio_claims_tests` regression suite.

#![allow(unused_imports)]

use super::super::*;
use super::*;

use super::*;

use megu_proto::claims_wire::{
    encode_claims_s2c, ClaimsUiMetadata, ClaimsWireBatch, ClaimsWireCell, ClaimsWireEntry,
    WireCostPreview, WireOwnerKind,
};

fn session() -> (LiveSession, SyncSender<WorkerMessage>) {
    let (tx, incoming) = mpsc::sync_channel(8);
    let (outgoing, _rx) = mpsc::sync_channel(8);
    (LiveSession::with_channels(incoming, outgoing), tx)
}

fn subtitle_asset_dir(tag: &str) -> PathBuf {
    const HASH: &str = "0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a";
    let root =
        std::env::temp_dir().join(format!("megu-live-subtitles-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("indexes")).expect("create indexes dir");
    std::fs::create_dir_all(root.join("objects").join(&HASH[..2])).expect("create objects dir");
    std::fs::write(
        root.join("indexes/17.json"),
        format!(r#"{{"objects":{{"minecraft/sounds.json":{{"hash":"{HASH}"}}}}}}"#),
    )
    .expect("write index");
    std::fs::write(
        root.join("objects").join(&HASH[..2]).join(HASH),
        r#"{
                "block.note_block.harp": {
                    "subtitle": "subtitles.block.note_block.play",
                    "sounds": [{"name": "block/note_block/harp"}]
                },
                "ui.button.click": {"sounds": [{"name": "ui/button/click"}]}
            }"#,
    )
    .expect("write sounds.json");
    root
}

fn force_placeholder_audio(live: &mut LiveSession, tag: &str) {
    let root =
        std::env::temp_dir().join(format!("megu-live-no-audio-{tag}-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&root);
    live.audio
        .reload_sound_library(Some(root), Some("no-index".to_owned()));
}

#[test]
fn ui_button_click_routes_to_master_bus_not_players_bus() {
    let (mut live, _tx) = session();
    force_placeholder_audio(&mut live, "click");
    live.play_ui_click();
    // One mixer block admits the queued voice; the synchronous mixer is the
    // live path here because no dedicated mix thread was started.
    live.pump_audio_frames(64);
    assert!(
        live.audio
            .mixer
            .has_live_voice_in_category(SOUND_CATEGORY_MASTER),
        "a UI click sounds on the Master bus"
    );
    assert!(
        !live
            .audio
            .mixer
            .has_live_voice_in_category(megu_client::audio_out::SOUND_CATEGORY_PLAYERS),
        "a UI click must not ride the Players bus"
    );
    live.audio.finish();
}

#[test]
fn unsubtitled_sound_event_emits_no_subtitle_and_subtitled_event_uses_translation() {
    let (mut live, _tx) = session();
    let assets = subtitle_asset_dir("gate");
    live.audio
        .reload_sound_library(Some(assets.clone()), Some("17".to_owned()));
    live.set_subtitle_translations(Arc::new(HashMap::from([(
        "subtitles.block.note_block.play".to_owned(),
        "ノートブロックが演奏された".to_owned(),
    )])));

    // An event with no `subtitle` field is heard but never subtitled.
    live.emit_effect_sound(
        "minecraft:ui.button.click",
        SOUND_CATEGORY_MASTER,
        0.25,
        1.0,
        [1.0, 64.0, 1.0],
    );
    live.pump_audio_frames(64);
    let mut hud = live.hud.clone();
    live.refresh_subtitle_hud(0.05, &mut hud);
    assert!(
        hud.subtitle_hud.entries().is_empty(),
        "an unsubtitled event must not push a row: {:?}",
        hud.subtitle_hud.entries()
    );

    // The same play for a subtitled event pushes the translated row.
    live.emit_effect_sound(
        "minecraft:block.note_block.harp",
        SOUND_CATEGORY_RECORD,
        3.0,
        1.0,
        [3.0, 64.0, 3.0],
    );
    live.pump_audio_frames(64);
    live.refresh_subtitle_hud(0.05, &mut hud);
    let rows = hud.subtitle_hud.entries();
    assert_eq!(rows.len(), 1, "the subtitled event owns one row: {rows:?}");
    assert_eq!(rows[0].id, "subtitles.block.note_block.play");
    assert_eq!(rows[0].label, "ノートブロックが演奏された");

    // A key the loaded lang does not carry stays verbatim (never
    // humanized), so a missing translation is visible.
    assert_eq!(
        live.subtitle_text("subtitles.untranslated.key"),
        "subtitles.untranslated.key"
    );
    let _ = std::fs::remove_dir_all(assets);
    live.audio.finish();
}

#[test]
fn claims_s2c_chunk_batch_and_metadata_decode_into_session_queue() {
    let (mut live, _tx) = session();
    assert!(!live.server_supports_claims());
    assert!(live.drain_claims_s2c().is_empty());

    let batch = ClaimsWireBatch::new(
        0,
        7,
        "minecraft:overworld",
        vec![ClaimsWireEntry {
            cx: 3,
            cz: -2,
            state: Some(ClaimsWireCell {
                owner_kind: WireOwnerKind::Player,
                owner_id: "3f9d0d2c-1111-2222-3333-444455556666".to_owned(),
                sub_claim: "main".to_owned(),
                forceloaded: true,
                color_rgb: 0x3e_9e_4a,
            }),
        }],
    );
    let metadata = ClaimsUiMetadata::new(
        "minecraft:overworld",
        12,
        64,
        4,
        WireCostPreview::Points(250),
    );
    for message in [
        ClaimsS2cMessage::ChunkBatch(batch.clone()),
        ClaimsS2cMessage::UiMetadata(metadata.clone()),
    ] {
        let payload = encode_claims_s2c(&message).expect("the codec encodes its own message");
        live.ingest_custom_channel_payload_for_test(CHANNEL_MEGU_CLAIMS_V1, &payload);
    }

    assert!(
        live.server_supports_claims(),
        "a decodable claim frame proves the peer speaks the channel"
    );
    let drained = live.drain_claims_s2c();
    assert_eq!(
        drained,
        vec![
            ClaimsS2cMessage::ChunkBatch(batch),
            ClaimsS2cMessage::UiMetadata(metadata)
        ]
    );
    // Drained once: the window applies each message to `ClaimsUiState`.
    assert!(live.drain_claims_s2c().is_empty());

    // A frame the codec rejects never enters the queue.
    live.ingest_custom_channel_payload_for_test(CHANNEL_MEGU_CLAIMS_V1, &[0xff, 0x00]);
    assert_eq!(live.claims_s2c_frames_rejected, 1);
    assert!(live.drain_claims_s2c().is_empty());
    assert!(live
        .custom_payload_inbox
        .entries()
        .iter()
        .all(|entry| entry.channel != CHANNEL_MEGU_CLAIMS_V1));
}

#[test]
fn level_event_global_flag_marks_cue_non_attenuated() {
    let (mut live, _tx) = session();
    force_placeholder_audio(&mut live, "level-event");
    let cue = |global: bool, name: &str| megu_client::level_event_sounds::LevelEventSoundCue {
        event: 1023,
        center: [8.5, 64.5, -8.5],
        global,
        name: Some(name.to_owned()),
        source: Some("HOSTILE".to_owned()),
        source_id: Some(5),
        volume: Some(1.0),
        pitch: Some(1.0),
        volume_term: None,
        pitch_term: None,
        block_sound_group: None,
        data: 0,
    };

    live.world
        .level_event_sound_cues
        .push_back(cue(true, "minecraft:entity.wither.spawn"));
    live.play_level_event_sound_at(1023, None, 0);
    live.pump_audio_frames(64);
    let global_voice = live
        .audio
        .mixer
        .voice_debug()
        .into_iter()
        .find(|voice| voice.0 == "minecraft:entity.wither.spawn")
        .expect("the global cue admits a voice");
    assert!(
        !global_voice.4,
        "a global cue must take the non-attenuated 2D lane: {global_voice:?}"
    );

    // A non-global cue keeps the packet's block position and its engine.
    live.world
        .level_event_sound_cues
        .push_back(cue(false, "minecraft:entity.ender_dragon.death"));
    live.play_level_event_sound_at(1023, None, 0);
    live.pump_audio_frames(64);
    let positional = live
        .audio
        .mixer
        .voice_debug()
        .into_iter()
        .find(|voice| voice.0 == "minecraft:entity.ender_dragon.death")
        .expect("the positional cue admits a voice");
    assert!(
        positional.4,
        "a positional cue keeps its spatial engine: {positional:?}"
    );
    assert_eq!(
        positional.2,
        [8.5, 64.5, -8.5],
        "a positional cue keeps the event's centre"
    );
    live.audio.finish();
}

const FIXTURE_PLAINS_BIOME: &str = r#"{
        "has_precipitation": true,
        "effects": {
            "music": {
                "sound": "minecraft:music.overworld.plains",
                "min_delay": 12000,
                "max_delay": 24000,
                "replace_current_music": false
            },
            "mood_sound": {
                "sound": "minecraft:ambient.cave",
                "tick_delay": 1,
                "block_search_extent": 0,
                "offset": 2.0
            },
            "ambient_sound": "minecraft:ambient.crimson_forest.loop"
        }
    }"#;

const FIXTURE_RIVER_BIOME: &str = r#"{
        "has_precipitation": true,
        "effects": {
            "music": {
                "sound": "minecraft:music.overworld.river",
                "min_delay": 12000,
                "max_delay": 24000,
                "replace_current_music": false
            },
            "mood_sound": {
                "sound": "minecraft:ambient.cave",
                "tick_delay": 6000,
                "block_search_extent": 8,
                "offset": 2.0
            }
        }
    }"#;

fn fixture_biome_audio_catalog(tag: &str) -> &'static BiomeAudioCatalog {
    let root = std::env::temp_dir().join(format!("megu-biome-audio-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let biome_dir = root.join("data/minecraft/worldgen/biome");
    std::fs::create_dir_all(&biome_dir).expect("biome fixture directory");
    std::fs::write(biome_dir.join("plains.json"), FIXTURE_PLAINS_BIOME)
        .expect("plains fixture document");
    std::fs::write(biome_dir.join("river.json"), FIXTURE_RIVER_BIOME)
        .expect("river fixture document");
    let tag_dir = root.join("data/minecraft/tags/worldgen/biome");
    std::fs::create_dir_all(&tag_dir).expect("biome tag fixture directory");
    // `plays_underwater_music` names two nested tags, one of which names
    // the other as well — the cycle guard must not recurse forever.
    std::fs::write(
        tag_dir.join("plays_underwater_music.json"),
        r##"{"values": ["#minecraft:is_river", "#minecraft:is_ocean"]}"##,
    )
    .expect("underwater fixture tag");
    std::fs::write(
        tag_dir.join("is_river.json"),
        r##"{"values": ["minecraft:river", "#minecraft:is_river"]}"##,
    )
    .expect("river fixture tag");
    std::fs::write(
        tag_dir.join("is_ocean.json"),
        r##"{"values": ["#minecraft:is_deep_ocean"]}"##,
    )
    .expect("ocean fixture tag");
    std::fs::write(
        tag_dir.join("is_deep_ocean.json"),
        r#"{"values": [{"id": "minecraft:deep_ocean", "required": false}]}"#,
    )
    .expect("deep ocean fixture tag");
    let catalog =
        BiomeAudioCatalog::from_datapack_root(&root).expect("the fixture catalog must parse");
    Box::leak(Box::new(catalog))
}

fn plains_biome_id() -> Option<u32> {
    let facts = megu_client::visual_facts::active_world_facts()?;
    facts
        .biomes()
        .position(|(name, _)| name == "minecraft:plains")
        .and_then(|index| u32::try_from(index).ok())
}

fn state_id_named(live: &LiveSession, name: &str) -> Option<u32> {
    live.world
        .blocks
        .state_names()
        .iter()
        .position(|candidate| {
            block_state_base_name(candidate).trim_start_matches("minecraft:") == name
        })
        .and_then(|index| u32::try_from(index).ok())
}

fn uniform_section(state: u32, state_count: usize) -> megu_client::world::StoredSection {
    megu_client::world::StoredSection {
        palette: megu_kernel::PalettedSection::new_single_bounded(state, state_count)
            .expect("uniform section state must fit the palette bound"),
        block_light: megu_client_mesh::CompactLight::Uniform(0),
        sky_light: megu_client_mesh::CompactLight::Uniform(0),
        biomes: [0; 64],
        has_non_air: state != 0,
    }
}

#[test]
fn cave_mood_accumulates_in_dark_enclosure_and_fires_ambient_bus() {
    let (mut live, _tx) = session();
    force_placeholder_audio(&mut live, "cave-mood");
    let Some(plains) = plains_biome_id() else {
        // No biome artifact: the palette id cannot be resolved, so the lane
        // has no biome fact to read. Never a guessed id.
        return;
    };
    let state_count = live.world.state_count;
    super::seed_air_column(&mut live, state_count);
    live.set_biome_audio_catalog(Some(fixture_biome_audio_catalog("cave-mood")));
    {
        let column = live.world.columns.get_mut(&(0, 0)).expect("seeded column");
        for section in &mut column.sections {
            // Air, no sky and no block light anywhere: every probe cell is
            // enclosed, which is what arms the mood ramp.
            section.sky_light = megu_client_mesh::CompactLight::Uniform(0);
            section.block_light = megu_client_mesh::CompactLight::Uniform(0);
            section.biomes = [plains; 64];
        }
    }
    live.pose = Some(PlayerPose {
        feet: [8.0, 100.0, 8.0],
        yaw: 0.0,
        pitch: 0.0,
    });
    assert_eq!(live.ambient_telemetry.mood_sounds, 0);
    // One 20 Hz game tick: `tickDelay == 1` and `blockLight == 0` puts the
    // meter past `1.0` on the first dark sample.
    live.tick_gameplay_frame(0.05);
    assert_eq!(
        live.ambient_telemetry.last_mood_sound.as_deref(),
        Some("minecraft:ambient.cave"),
        "the biome document's own mood id is what plays"
    );
    assert_eq!(live.ambient_telemetry.mood_sounds, 1);
    assert!(
        live.cave_mood < 1.0,
        "the meter resets when it fires: {}",
        live.cave_mood
    );
    live.pump_audio_frames(64);
    assert!(
        live.audio
            .mixer
            .has_live_voice_in_category(SOUND_CATEGORY_AMBIENT),
        "a mood sound rides the Ambient bus"
    );

    // Sky light at the probe decays the meter and plays nothing more.
    {
        let column = live.world.columns.get_mut(&(0, 0)).expect("seeded column");
        for section in &mut column.sections {
            section.sky_light = megu_client_mesh::CompactLight::Uniform(15);
        }
    }
    live.cave_mood = 0.5;
    live.tick_gameplay_frame(0.05);
    assert!(
        live.cave_mood < 0.5,
        "a lit sample decays the mood meter: {}",
        live.cave_mood
    );
    assert_eq!(
        live.ambient_telemetry.mood_sounds, 1,
        "no second mood sound from a lit enclosure"
    );
    live.audio.finish();
}

#[test]
fn underwater_submerge_starts_and_surface_stops_underwater_ambience() {
    let (mut live, _tx) = session();
    force_placeholder_audio(&mut live, "underwater");
    let state_count = live.world.state_count;
    super::seed_air_column(&mut live, state_count);
    let Some(water) = state_id_named(&live, "water") else {
        return;
    };
    let min_section = live.world.dimension.min_section_y();
    let section_index = usize::try_from(101_i32.div_euclid(16) - min_section)
        .expect("the eye's section index must fit a usize");
    live.world
        .columns
        .get_mut(&(0, 0))
        .expect("seeded column")
        .sections[section_index] = uniform_section(water, state_count);
    live.pose = Some(PlayerPose {
        feet: [8.0, 100.0, 8.0],
        yaw: 0.0,
        pitch: 0.0,
    });
    live.tick_gameplay_frame(0.05);
    assert!(
        live.underwater_ambience_active,
        "a submerged eye owns the underwater bed"
    );
    assert_eq!(live.ambient_telemetry.underwater_loop_starts, 1);
    assert_eq!(live.ambient_telemetry.underwater_loop_stops, 0);
    assert_eq!(live.underwater_ticks, 1);
    assert_eq!(
        live.ambient_telemetry.underwater_additions, 1,
        "the first submerged tick re-rolls the additions family"
    );
    assert!(live
        .ambient_telemetry
        .last_underwater_addition
        .as_deref()
        .is_some_and(|sound| sound.starts_with("minecraft:ambient.underwater.loop.additions")));
    live.pump_audio_frames(64);
    assert!(
        live.audio
            .mixer
            .has_live_voice_in_category(SOUND_CATEGORY_AMBIENT),
        "the underwater bed rides the Ambient bus"
    );

    // Surface: plain air at the eye stops the loop and resets the counters.
    live.world
        .columns
        .get_mut(&(0, 0))
        .expect("seeded column")
        .sections[section_index] = uniform_section(0, state_count);
    live.tick_gameplay_frame(0.05);
    assert!(!live.underwater_ambience_active);
    assert_eq!(live.ambient_telemetry.underwater_loop_stops, 1);
    assert_eq!(live.underwater_ticks, 0);
    assert_eq!(
        live.ambient_telemetry.underwater_loop_starts, 1,
        "surfacing does not restart the bed"
    );
    live.audio.finish();
}

#[test]
fn rain_ambient_chooses_rain_vs_rain_above_from_overhead_cover() {
    let (mut live, _tx) = session();
    force_placeholder_audio(&mut live, "rain");
    let Some(plains) = plains_biome_id() else {
        return;
    };
    let state_count = live.world.state_count;
    super::seed_air_column(&mut live, state_count);
    live.set_biome_audio_catalog(Some(fixture_biome_audio_catalog("rain")));
    {
        let column = live.world.columns.get_mut(&(0, 0)).expect("seeded column");
        for section in &mut column.sections {
            section.biomes = [plains; 64];
        }
    }
    live.world.rain_level = 1.0;
    live.pose = Some(PlayerPose {
        feet: [8.0, 100.0, 8.0],
        yaw: 0.0,
        pitch: 0.0,
    });
    // Open sky: the seeded column holds no roof, so the level's rain bed is
    // the open-sky id.
    live.tick_gameplay_frame(0.05);
    assert_eq!(
        live.ambient_telemetry.last_rain_sound.as_deref(),
        Some("minecraft:weather.rain")
    );
    assert_eq!(live.ambient_telemetry.rain_sounds, 1);

    // A stone roof four blocks above the feet is a `MOTION_BLOCKING` cell
    // inside the probe depth: the roofed id takes over.
    let Some(stone) = state_id_named(&live, "stone") else {
        return;
    };
    let min_section = live.world.dimension.min_section_y();
    let roof_section = usize::try_from(104_i32.div_euclid(16) - min_section)
        .expect("the roof section index must fit a usize");
    live.world
        .columns
        .get_mut(&(0, 0))
        .expect("seeded column")
        .sections[roof_section]
        .palette
        .set(megu_client_mesh::section_index(8, 8, 8), stone)
        .expect("the roof cell must fit the palette bound");
    live.rain_sound_cooldown = 0;
    live.tick_gameplay_frame(0.05);
    assert_eq!(
        live.ambient_telemetry.last_rain_sound.as_deref(),
        Some("minecraft:weather.rain.above"),
        "a roof swaps the rain bed for the roofed one"
    );
    assert_eq!(live.ambient_telemetry.rain_sounds, 2);

    // Below the audibility gate nothing plays at all.
    live.world.rain_level = 0.0;
    live.rain_sound_cooldown = 0;
    live.tick_gameplay_frame(0.05);
    assert_eq!(
        live.ambient_telemetry.rain_sounds, 2,
        "a rain level under 0.05 owns no bed"
    );
    live.audio.finish();
}

#[test]
fn biome_audio_catalog_loads_music_mood_and_underwater_tag_from_datapack() {
    let catalog = fixture_biome_audio_catalog("catalog");
    assert_eq!(catalog.biome_count(), 2, "two fixture documents");
    let plains = catalog.spec("minecraft:plains").expect("plains document");
    assert_eq!(
        plains.music.as_ref().map(|music| music.sound.as_str()),
        Some("minecraft:music.overworld.plains")
    );
    assert_eq!(
        plains.music.as_ref().map(|music| (
            music.min_delay,
            music.max_delay,
            music.replace_current_music
        )),
        Some((12_000, 24_000, false))
    );
    let mood = plains.mood_sound.as_ref().expect("plains mood sound");
    assert_eq!(mood.sound, "minecraft:ambient.cave");
    assert_eq!((mood.tick_delay, mood.block_search_extent), (1, 0));
    assert!((mood.offset - 2.0).abs() < f32::EPSILON);
    assert_eq!(
        plains.ambient_sound.as_deref(),
        Some("minecraft:ambient.crimson_forest.loop")
    );
    assert!(plains.has_precipitation);
    // A bare file-name lookup resolves like the canonical id.
    assert!(catalog.spec("plains").is_some());
    assert!(catalog.spec("minecraft:the_void").is_none());

    // `#minecraft:plays_underwater_music` -> `#is_river` (which names
    // itself again) + `#is_ocean` -> `#is_deep_ocean` -> one id.
    assert!(catalog.plays_underwater_music("river"));
    assert!(catalog.plays_underwater_music("minecraft:deep_ocean"));
    assert!(!catalog.plays_underwater_music("minecraft:plains"));
    assert_eq!(
        catalog.underwater_music_biomes().len(),
        2,
        "river + deep_ocean, the self-referential tag expanded once: {:?}",
        catalog.underwater_music_biomes()
    );

    // The generated tree, when this checkout has one, carries the vanilla
    // shape: 64 biomes, the 31 biome tracks and the 11 underwater biomes.
    if let Some(real) = biome_audio_catalog(&SessionPaths::default()) {
        assert_eq!(real.biome_count(), 64, "the 1.21.1 biome registry");
        assert_eq!(
            real.biome_ids()
                .filter(|id| real.spec(id).is_some_and(|spec| spec.music.is_some()))
                .count(),
            31,
            "every `effects.music` biome owns a track"
        );
        assert_eq!(
            real.underwater_music_biomes().len(),
            11,
            "the ocean and river families the tag expands to"
        );
        assert!(real.plays_underwater_music("minecraft:ocean"));
        assert!(real.plays_underwater_music("minecraft:deep_lukewarm_ocean"));
        assert!(!real.plays_underwater_music("minecraft:plains"));
    }
}
