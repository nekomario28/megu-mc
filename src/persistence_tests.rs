use super::*;

// Both shapes below are taken from the 1.21.1 jar rather than from this codec's
// history. `net.minecraft.world.level.chunk.storage.EntityStorage` (obf `dwk`)
// owns the entity region slot: `storeEntities` writes `DataVersion`, `Entities`
// and `Position` (`writeChunkPos`), `readChunkPos` cross-checks that `Position`
// against the slot it was read from, and an *empty* `ChunkEntities` is stored as
// `null` — which `RegionFileStorage.write` turns into `RegionFile.clear(pos)`.
// `RegionFileVersion` (obf `dwr`) registers id 4 as lz4-java's
// `LZ4BlockOutputStream` / `LZ4BlockInputStream`.

/// A deterministic temp directory per fixture, emptied before use.
fn anvil_persist_dir(tag: &str) -> std::path::PathBuf {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "megu-persist-anvil-{tag}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// One `Entity#save` compound in the shape a 1.21.1 server writes: `id`, `UUID`
/// and `Pos` are the three fields `EntityPersistRecord::from_vanilla_nbt` needs.
fn anvil_persist_entity(id: &str, uuid: [u8; 16], x: f64, z: f64) -> AnvilNbt {
    anvil_obj(&[
        ("id", anvil_s(id)),
        ("UUID", AnvilNbt::IntArray(uuid_to_int_array(&uuid))),
        (
            "Pos",
            anvil_list(vec![
                AnvilNbt::Double(x.to_bits()),
                AnvilNbt::Double(70.0f64.to_bits()),
                AnvilNbt::Double(z.to_bits()),
            ]),
        ),
        (
            "Motion",
            anvil_list(vec![
                AnvilNbt::Double(0.0f64.to_bits()),
                AnvilNbt::Double(0.0f64.to_bits()),
                AnvilNbt::Double(0.0f64.to_bits()),
            ]),
        ),
        (
            "Rotation",
            anvil_list(vec![
                AnvilNbt::Float(0.0f32.to_bits()),
                AnvilNbt::Float(0.0f32.to_bits()),
            ]),
        ),
    ])
}

fn anvil_persist_pig(uuid: [u8; 16], x: f64, z: f64) -> AnvilNbt {
    anvil_persist_entity("minecraft:pig", uuid, x, z)
}

/// One entity region slot. `position: None` is the mis-filed shape a broken tool
/// writes — no `Position` at all, which vanilla's `readChunkPos` cannot parse.
fn anvil_persist_entity_slot(
    position: Option<(i32, i32)>,
    entities: Vec<AnvilNbt>,
) -> AnvilChunkRecord {
    let mut pairs = vec![
        ("DataVersion", AnvilNbt::Int(ANVIL_DATA_VERSION)),
        ("Entities", anvil_list(entities)),
    ];
    if let Some((cx, cz)) = position {
        pairs.push(("Position", AnvilNbt::IntArray(vec![cx, cz])));
    }
    AnvilChunkRecord {
        timestamp: 11,
        compression: 2,
        nbt: anvil_obj(&pairs),
    }
}

/// Every entity region slot must carry `Position: [cx, cz]`, a slot the world has
/// emptied must be cleared (`RegionFile.clear`) instead of being copied through
/// with its stale records, and a slot that belongs to a chunk this process never
/// read must survive the same save untouched.
#[test]
fn anvil_entity_region_slots_keep_position_and_an_emptied_chunk_is_cleared() {
    let _world = crate::world_guard();
    let saved_entities = anvil_lock(anvil_entities()).clone();
    let saved_chunks = anvil_lock(anvil_entity_chunks()).clone();
    // `apply_anvil_import` replaces the `data/` lanes as well; this fixture
    // imports no `SavedData`, so the store has to be put back by hand.
    let saved_saved_data = anvil_lock(anvil_saved_data()).clone();
    let live_mobs = std::mem::take(&mut *mobs().lock().unwrap_or_else(|e| e.into_inner()));
    let dir = anvil_persist_dir("entity-position");
    let entity_dir = dir.join("entities");
    std::fs::create_dir_all(&entity_dir).unwrap();

    // Four slots: two well-formed, one with no `Position`, one whose `Position`
    // names a different chunk than the slot it sits in.
    let mut region = AnvilRegion::default();
    region.chunks.insert(
        (0, 0),
        anvil_persist_entity_slot(Some((0, 0)), vec![anvil_persist_pig([1; 16], 8.0, 8.0)]),
    );
    region.chunks.insert(
        (5, 0),
        anvil_persist_entity_slot(
            Some((5, 0)),
            vec![anvil_persist_pig([2; 16], 8.0 + 80.0, 8.0)],
        ),
    );
    region.chunks.insert(
        (6, 0),
        anvil_persist_entity_slot(None, vec![anvil_persist_pig([3; 16], 8.0 + 96.0, 8.0)]),
    );
    region.chunks.insert(
        (7, 0),
        anvil_persist_entity_slot(
            Some((9, 9)),
            vec![anvil_persist_pig([4; 16], 8.0 + 112.0, 8.0)],
        ),
    );
    let path = entity_dir.join("r.0.0.mca");
    write_region_file(&path, &region).expect("entity region fixture");

    // Vanilla's `readChunkPos` reports a mis-filed slot and loads the entities
    // anyway, so the import must keep all four mobs and record both diagnostics.
    let mut report = AnvilImportReport::default();
    anvil_import_entity_dir(&entity_dir, DimId::Overworld, &mut report).expect("entity import");
    assert_eq!(report.entities.len(), 4, "every entity loaded");
    assert_eq!(
        report.entity_chunks,
        vec![
            (DimId::Overworld, 0, 0),
            (DimId::Overworld, 5, 0),
            (DimId::Overworld, 6, 0),
            (DimId::Overworld, 7, 0),
        ],
        "each present slot is remembered for the clear half"
    );
    assert_eq!(
        report.chunk_errors.len(),
        2,
        "one missing Position and one wrong Position: {:?}",
        report.chunk_errors
    );
    assert!(
        report
            .chunk_errors
            .iter()
            .any(|e| e.contains("(6,0)") && e.contains("no usable Position")),
        "{:?}",
        report.chunk_errors
    );
    assert!(
        report
            .chunk_errors
            .iter()
            .any(|e| e.contains("(7,0)") && e.contains("wrong location") && e.contains("(9,9)")),
        "{:?}",
        report.chunk_errors
    );
    apply_anvil_import(&report);
    assert_eq!(anvil_lock(anvil_entity_chunks()).len(), 4);
    // `Position` is read back out of a slot exactly as `readChunkPos` does.
    assert_eq!(
        anvil_entity_chunk_position(&region.chunks[&(5, 0)].nbt),
        Some((5, 0))
    );
    assert_eq!(
        anvil_entity_chunk_position(&region.chunks[&(6, 0)].nbt),
        None
    );

    // A slot for a chunk no pass of ours read, dropped into the same file after
    // the import: the save must copy it through with its payload intact.
    let (mut on_disk, errors) = read_region_file_tolerant(&path).expect("merge read");
    assert!(errors.is_empty(), "{errors:?}");
    on_disk.chunks.insert(
        (3, 0),
        anvil_persist_entity_slot(None, vec![anvil_persist_pig([9; 16], 8.0 + 48.0, 8.0)]),
    );
    write_region_file(&path, &on_disk).expect("foreign slot fixture");

    // The chunk (0,0) pig dies: its record leaves the store, so the save has to
    // clear the slot instead of writing the world's dead mob back to disk.
    anvil_lock(anvil_entities()).remove(&(DimId::Overworld, [1; 16]));
    {
        let _transaction = anvil_save_transaction_lock();
        anvil_write_entity_regions(&dir, ANVIL_DATA_VERSION).expect("entity regions write");
    }

    let bytes = std::fs::read(&path).expect("region file");
    let (written, errors) = read_region_file_tolerant(&path).expect("reread");
    assert!(errors.is_empty(), "{errors:?}");
    assert!(
        !written.chunks.contains_key(&(0, 0)),
        "the emptied entity chunk slot is cleared: {:?}",
        written.chunks.keys().collect::<Vec<_>>()
    );
    // `RegionFile.clear` zeroes the location entry (slot 0 of `r.0.0.mca`) and
    // stamps the timestamp entry with `getTimestamp()` — a unix epoch second,
    // never 0. The payload is not carried into the new body.
    assert_eq!(
        &bytes[0..4],
        &[0u8, 0, 0, 0][..],
        "the cleared slot's location entry is zero"
    );
    let cleared_stamp = u32::from_be_bytes([
        bytes[ANVIL_SECTOR],
        bytes[ANVIL_SECTOR + 1],
        bytes[ANVIL_SECTOR + 2],
        bytes[ANVIL_SECTOR + 3],
    ]);
    assert!(
        cleared_stamp >= 1_500_000_000,
        "the cleared slot is stamped with a unix epoch second, not the process-relative \
         border clock: {cleared_stamp}"
    );
    for chunk in [(5, 0), (6, 0), (7, 0)] {
        assert!(
            written.chunks.contains_key(&chunk),
            "chunk {chunk:?} still holds an entity"
        );
        assert_eq!(
            written.chunks[&chunk].nbt.get("Position"),
            Some(&AnvilNbt::IntArray(vec![chunk.0, chunk.1])),
            "written slots name the chunk they hold, and a missing Position is repaired"
        );
    }
    assert_eq!(
        written.chunks[&(5, 0)].nbt.get("DataVersion"),
        Some(&AnvilNbt::Int(ANVIL_DATA_VERSION))
    );
    let foreign = &written.chunks[&(3, 0)];
    assert!(
        foreign.nbt.get("Position").is_none(),
        "a slot this process never read is copied through untouched"
    );
    let foreign_entity = match foreign.nbt.get("Entities") {
        Some(AnvilNbt::List(_, list)) => &list[0],
        other => panic!("foreign slot lost its Entities list: {other:?}"),
    };
    assert_eq!(
        anvil_str(foreign_entity, "id").as_deref(),
        Some("minecraft:pig"),
        "the foreign record's payload survives the merge"
    );

    *anvil_lock(anvil_entities()) = saved_entities;
    *anvil_lock(anvil_entity_chunks()) = saved_chunks;
    *anvil_lock(anvil_saved_data()) = saved_saved_data;
    *mobs().lock().unwrap_or_else(|e| e.into_inner()) = live_mobs;
    let _ = std::fs::remove_dir_all(&dir);
}

/// The cleared-slot timestamp is `RegionFile.getTimestamp()`, which is
/// `System.currentTimeMillis() / 1000` — a unix epoch second.
///
/// The stamp used to come from `border_now_ms()`, the world-border clock: a
/// monotonic counter of milliseconds since a process-local `Instant`. Divided by
/// 1000 it reads 0 for the first second of uptime, so a save that ran right
/// after startup stamped a cleared slot with all zeroes — byte-identical to a
/// slot that was never written, and nothing like the value a vanilla reader
/// expects to see there.
#[test]
fn anvil_cleared_entity_slot_stamps_a_unix_epoch_second() {
    let _world = crate::world_guard();
    let saved_entities = anvil_lock(anvil_entities()).clone();
    let saved_chunks = anvil_lock(anvil_entity_chunks()).clone();
    let live_mobs = std::mem::take(&mut *mobs().lock().unwrap_or_else(|e| e.into_inner()));
    let dir = anvil_persist_dir("entity-clear-stamp");
    let entity_dir = dir.join("entities");
    std::fs::create_dir_all(&entity_dir).unwrap();

    // One slot the store still knows about with no record left for it: the save
    // has to clear it. Chunk (100,100) keeps the fixture away from the coordinates
    // every small-position test mob uses, so no mob another test leaves in `mobs()`
    // lands in this slot.
    let chunk = (100i32, 100i32);
    let mut region = AnvilRegion::default();
    region.chunks.insert(
        chunk,
        anvil_persist_entity_slot(
            Some(chunk),
            vec![anvil_persist_pig(
                [9; 16],
                f64::from(chunk.0) * 16.0 + 8.0,
                f64::from(chunk.1) * 16.0 + 8.0,
            )],
        ),
    );
    let (rx, rz) = (chunk.0.div_euclid(32), chunk.1.div_euclid(32));
    let path = entity_dir.join(format!("r.{rx}.{rz}.mca"));
    write_region_file(&path, &region).expect("entity region fixture");
    // `ChunkPos` slot packing: `(cx & 31) + (cz & 31) * 32`.
    let slot = usize::try_from((chunk.0 & 31) + (chunk.1 & 31) * 32).expect("slot index");
    anvil_lock(anvil_entities()).clear();
    anvil_lock(anvil_entity_chunks()).clear();
    anvil_lock(anvil_entity_chunks()).insert((DimId::Overworld, chunk.0, chunk.1));

    // The production clock is the oracle: vanilla region timestamps are a
    // wall-clock seconds counter by format, so the write must land inside the
    // before/after window the same clock reports.
    let before = u64::from(anvil_region_timestamp());
    {
        let _transaction = anvil_save_transaction_lock();
        anvil_write_entity_regions(&dir, ANVIL_DATA_VERSION).expect("entity regions write");
    }
    let after = u64::from(anvil_region_timestamp()) + 1;

    let bytes = std::fs::read(&path).expect("region file");
    assert_eq!(
        &bytes[slot * 4..slot * 4 + 4],
        &[0u8, 0, 0, 0][..],
        "the cleared slot's location entry is zero"
    );
    let stamp_at = ANVIL_SECTOR + slot * 4;
    let stamp = u64::from(u32::from_be_bytes([
        bytes[stamp_at],
        bytes[stamp_at + 1],
        bytes[stamp_at + 2],
        bytes[stamp_at + 3],
    ]));
    assert!(
        stamp >= 1_500_000_000,
        "a cleared slot carries a unix epoch second, not process uptime: {stamp}"
    );
    assert!(
        stamp >= before.saturating_sub(5) && stamp <= after + 5,
        "the stamp is the save's own wall-clock second ({stamp} vs {before}..{after})"
    );

    *anvil_lock(anvil_entities()) = saved_entities;
    *anvil_lock(anvil_entity_chunks()) = saved_chunks;
    *mobs().lock().unwrap_or_else(|e| e.into_inner()) = live_mobs;
    let _ = std::fs::remove_dir_all(&dir);
}

/// An imported mob that dies must not be resurrected by the next save.
///
/// `ANVIL_ENTITIES` keeps the *verbatim* compound an import read so mob-specific and
/// modded keys survive a round trip, but that raw tag outlives the mob it describes.
/// The export pass used to write every record back unconditionally, which put every
/// imported mob that had been killed in live gameplay back on disk on the next save.
///
/// Two independent retirement signals are pinned here — an explicit
/// `anvil_record_entity_death`, and a record that was materialised into `mobs()` and
/// is no longer there (a despawn, a burn, a kill no path reported) — together with the
/// case both must leave alone: a record no pass of ours ever spawned, which is what an
/// unloaded passive mob or an entity type this build does not simulate looks like.
#[test]
fn anvil_killed_imported_mob_is_not_resurrected_by_the_next_entity_export() {
    let _world = crate::world_guard();
    let saved_entities = anvil_lock(anvil_entities()).clone();
    let saved_chunks = anvil_lock(anvil_entity_chunks()).clone();
    let live_mobs = std::mem::take(&mut *mobs().lock().unwrap_or_else(|e| e.into_inner()));
    anvil_lock(anvil_entity_tombstones()).clear();
    anvil_lock(anvil_entity_spawns()).clear();
    let dir = anvil_persist_dir("entity-tombstone");
    let entity_dir = dir.join("entities");
    std::fs::create_dir_all(&entity_dir).unwrap();

    // Four imported mobs: a pig that will be killed, a cow that will be spawned into
    // live gameplay and then die, and — in one shared chunk — a sheep nothing ever
    // spawns beside a cat that is killed, so the kill half cannot get away with
    // clearing the whole chunk.
    let mut region = AnvilRegion::default();
    let slots: Vec<((i32, i32), Vec<AnvilNbt>)> = vec![
        (
            (0, 0),
            vec![anvil_persist_entity("minecraft:pig", [1u8; 16], 8.0, 8.0)],
        ),
        (
            (1, 0),
            vec![anvil_persist_entity("minecraft:cow", [2u8; 16], 24.0, 8.0)],
        ),
        (
            (2, 0),
            vec![
                anvil_persist_entity("minecraft:sheep", [3u8; 16], 40.0, 8.0),
                anvil_persist_entity("minecraft:cat", [4u8; 16], 41.0, 8.0),
            ],
        ),
    ];
    for (slot, entities) in slots {
        region
            .chunks
            .insert(slot, anvil_persist_entity_slot(Some(slot), entities));
    }
    let path = entity_dir.join("r.0.0.mca");
    write_region_file(&path, &region).expect("entity region fixture");
    let mut report = AnvilImportReport::default();
    anvil_import_entity_dir(&entity_dir, DimId::Overworld, &mut report).expect("entity import");
    assert_eq!(report.entities.len(), 4, "every entity loaded");
    apply_anvil_import(&report);
    assert_eq!(anvil_lock(anvil_entities()).len(), 4);
    assert!(
        anvil_lock(anvil_entity_spawns()).is_empty(),
        "an import spawns nothing by itself, so nothing is recorded as spawned yet"
    );

    // The cow is materialised into live gameplay, in the chunk its record names.
    let cow_etype = crate::entity_spec_by_name("cow")
        .expect("cow is a vanilla entity type")
        .id;
    mobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Arc::new(Mob {
            dim: DimId::Overworld,
            eid: 4242,
            uuid: [2u8; 16],
            etype: cow_etype,
            pos: Mutex::new((24.5, 70.0, 8.5, 0.0, 0.0)),
            hp: Mutex::new(10.0),
            last_hit: Mutex::new(Instant::now()),
            hurt_at: Mutex::new(Instant::now()),
            last_hurt_tick: Mutex::new(None),
            vel: Mutex::new([0.0; 3]),
            fuse: Mutex::new(0),
            fire_ticks: Mutex::new(0),
            love: Mutex::new(0),
            air: Mutex::new(300),
        }));

    // A save while every record still has its mob behind it writes all three chunks.
    // The cow's presence in `mobs()` is also what records it as spawned, without any
    // spawn path reporting it.
    {
        let _transaction = anvil_save_transaction_lock();
        anvil_write_entity_regions(&dir, ANVIL_DATA_VERSION).expect("first write");
    }
    let (first, errors) = read_region_file_tolerant(&path).expect("first region image");
    assert!(errors.is_empty(), "{errors:?}");
    for chunk in [(0, 0), (1, 0), (2, 0)] {
        assert!(
            first.chunks.contains_key(&chunk),
            "chunk {chunk:?} still holds its mob: {:?}",
            first.chunks.keys().collect::<Vec<_>>()
        );
    }
    assert!(
        anvil_lock(anvil_entity_spawns()).contains(&(DimId::Overworld, [2u8; 16])),
        "a record with a live mob behind it is recorded as spawned"
    );

    // The pig is killed and reported, and so is the cat in the sheep's chunk; the cow
    // dies without a report and is simply gone from `mobs()`, which is all the export
    // needs to know.
    anvil_vanilla_data_test_support::anvil_record_entity_death([1u8; 16]);
    anvil_vanilla_data_test_support::anvil_record_entity_death([4u8; 16]);
    mobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    {
        let _transaction = anvil_save_transaction_lock();
        anvil_write_entity_regions(&dir, ANVIL_DATA_VERSION).expect("second write");
    }

    let (second, errors) = read_region_file_tolerant(&path).expect("merged region image");
    assert!(errors.is_empty(), "{errors:?}");
    assert!(
        !second.chunks.contains_key(&(0, 0)),
        "the killed pig's chunk is cleared instead of resurrecting the mob: {:?}",
        second.chunks.keys().collect::<Vec<_>>()
    );
    assert!(
        !second.chunks.contains_key(&(1, 0)),
        "the record that no longer has a live mob behind it is cleared too: {:?}",
        second.chunks.keys().collect::<Vec<_>>()
    );
    let survivors = match second.chunks[&(2, 0)].nbt.get("Entities") {
        Some(AnvilNbt::List(_, list)) => list.clone(),
        other => panic!("the sheep's chunk lost its Entities list: {other:?}"),
    };
    assert_eq!(
        survivors.len(),
        1,
        "killing the cat must not empty the chunk it shared: {survivors:?}"
    );
    assert_eq!(
        anvil_str(&survivors[0], "id").as_deref(),
        Some("minecraft:sheep"),
        "the surviving record is the mob no pass of ours ever spawned"
    );
    assert_eq!(
        survivors[0].get("UUID"),
        Some(&AnvilNbt::IntArray(uuid_to_int_array(&[3u8; 16]))),
        "the surviving record is the sheep's own verbatim compound"
    );

    anvil_lock(anvil_entity_tombstones()).clear();
    anvil_lock(anvil_entity_spawns()).clear();
    *anvil_lock(anvil_entities()) = saved_entities;
    *anvil_lock(anvil_entity_chunks()) = saved_chunks;
    *mobs().lock().unwrap_or_else(|e| e.into_inner()) = live_mobs;
    let _ = std::fs::remove_dir_all(&dir);
}

/// `data/scoreboard.dat` is a `SavedData` document this codec models rather than
/// passing through, because the live scoreboard is the canonical form.
///
/// The fixture therefore has to pin vanilla's own `ScoreboardSaveData` layout in both
/// directions: the writer must emit `{DataVersion, data:{Objectives, PlayerScores,
/// Teams, DisplaySlots}}` with the jar's key names and tag types (a `Byte` for every
/// boolean, a component JSON string for every display name, an objective *name* in
/// each display slot), and the reader must rebuild the live registries from it —
/// criteria, render type, trigger lock, all 19 slots, and every team option including
/// `DeathMessageVisibility`, which this runtime keeps beside the team.
#[test]
fn anvil_scoreboard_dat_round_trips_objectives_scores_slots_and_teams() {
    let _world = crate::world_guard();
    let saved_board = std::mem::take(&mut *scoreboard().lock().unwrap_or_else(|e| e.into_inner()));
    let saved_teams = std::mem::take(&mut *teams().lock().unwrap_or_else(|e| e.into_inner()));
    let saved_visibilities = anvil_lock(team_death_message_visibilities()).clone();
    anvil_lock(team_death_message_visibilities()).clear();
    let dir = anvil_persist_dir("scoreboard");
    let path = anvil_scoreboard_dat_path(&dir).expect("scoreboard.dat path");
    std::fs::create_dir_all(path.parent().expect("data directory")).unwrap();

    let mut board = ScoreboardEngine::default();
    board
        .add_objective(ScoreboardObjective {
            name: "obj".to_owned(),
            criteria: ScoreboardCriteria::Dummy,
            display_name: "Kills".to_owned(),
            // Not the criterion's own default: `hearts` has to survive as written.
            render_type: ScoreboardRenderType::Hearts,
        })
        .unwrap();
    board
        .add_objective(ScoreboardObjective {
            name: "gate".to_owned(),
            criteria: ScoreboardCriteria::Trigger,
            display_name: "Gate".to_owned(),
            render_type: ScoreboardRenderType::Integer,
        })
        .unwrap();
    board.set("alice", "obj", 7).unwrap();
    // One unlocked trigger and one still locked: `Locked` is vanilla's
    // `ScoreboardScore.locked`, so the two rows pin both polarities.
    board.set("alice", "gate", 2).unwrap();
    board.enable_trigger("alice", "gate").unwrap();
    board.set("bob", "gate", 0).unwrap();
    // Every one of the 19 protocol display slots, so a missing name in the table shows
    // up as a missing slot rather than passing unnoticed.
    for slot in board.display_slots.iter_mut() {
        *slot = Some("obj".to_owned());
    }

    let mut team_registry = TeamRegistry::default();
    team_registry.add("red", Some("Red Team")).unwrap();
    {
        let team = team_registry.get_mut("red").expect("red team");
        team.color = team_color_id("red").expect("red is a formatting colour");
        team.friendly_fire = false;
        team.see_friendly_invisibles = true;
        team.nametag_visibility = "hideForOtherTeams".to_owned();
        team.collision_rule = "pushOwnTeam".to_owned();
        team.prefix = "PRE ".to_owned();
        team.suffix = " SUF".to_owned();
    }
    team_registry.join("red", "alice").unwrap();
    team_registry.join("red", "bob").unwrap();
    anvil_lock(team_death_message_visibilities()).insert("red".to_owned(), "never".to_owned());

    write_scoreboard_dat(&path, &board, &team_registry).expect("scoreboard.dat write");
    assert!(path.is_file(), "the write lands under <world>/data/");

    // The on-disk shape, read back through the shared NBT codec: a gzipped root with
    // the `SavedData` envelope around vanilla's four sections.
    let bytes = std::fs::read(&path).expect("scoreboard.dat bytes");
    let (_, root) =
        crate::nbt::read_gzip(&bytes, ANVIL_LEVEL_NBT_BUDGET).expect("scoreboard.dat is gzip NBT");
    assert_eq!(
        anvil_i32(&root, "DataVersion"),
        Some(ANVIL_DATA_VERSION),
        "the envelope is stamped with this release's DataVersion"
    );
    assert_eq!(ANVIL_DATA_VERSION, 3955, "1.21.1's DataVersion");
    let data = root.get("data").expect("`data` compound beside DataVersion");
    let Some(AnvilNbt::List(objectives_kind, objectives)) = data.get("Objectives") else {
        panic!("Objectives is a list of compounds");
    };
    assert_eq!(*objectives_kind, 10, "a compound list, as vanilla writes it");
    assert_eq!(objectives.len(), 2);
    let gate = objectives
        .iter()
        .find(|tag| anvil_str(tag, "Name").as_deref() == Some("gate"))
        .expect("the trigger objective");
    assert_eq!(
        anvil_str(gate, "CriteriaName").as_deref(),
        Some("trigger"),
        "the criteria's canonical name"
    );
    assert_eq!(
        anvil_str(gate, "RenderType").as_deref(),
        Some("integer"),
        "`RenderType` is the enum's serialised name"
    );
    assert_eq!(
        anvil_str(gate, "DisplayName").as_deref(),
        Some("{\"text\": \"Gate\"}"),
        "a component is a Gson component JSON string"
    );
    let obj = objectives
        .iter()
        .find(|tag| anvil_str(tag, "Name").as_deref() == Some("obj"))
        .expect("the dummy objective");
    assert_eq!(
        anvil_str(obj, "RenderType").as_deref(),
        Some("hearts"),
        "a render type that is not the criterion's default still round trips"
    );

    let Some(AnvilNbt::List(_, scores)) = data.get("PlayerScores") else {
        panic!("PlayerScores is a list of compounds");
    };
    assert_eq!(scores.len(), 3);
    let locked_state = |owner: &str| {
        let tag = scores
            .iter()
            .find(|tag| {
                anvil_str(tag, "Name").as_deref() == Some(owner)
                    && anvil_str(tag, "Objective").as_deref() == Some("gate")
            })
            .expect("the trigger score row");
        (
            anvil_i32(tag, "Score").expect("Score is an Int"),
            anvil_flag(tag, "Locked").expect("Locked is a Byte"),
        )
    };
    assert_eq!(
        locked_state("alice"),
        (2, false),
        "an armed trigger writes `Locked: 0b` — the inverse of this runtime's flag"
    );
    assert_eq!(locked_state("bob"), (0, true), "a locked trigger writes 1");

    let display_slots = data.get("DisplaySlots").expect("DisplaySlots compound");
    for slot in ANVIL_SCOREBOARD_SLOTS {
        assert_eq!(
            anvil_str(display_slots, slot).as_deref(),
            Some("obj"),
            "display slot '{slot}' carries the objective's name"
        );
    }
    let Some(AnvilNbt::Compound(slot_map)) = data.get("DisplaySlots") else {
        panic!("DisplaySlots is a compound, not a list or a primitive");
    };
    assert_eq!(
        slot_map.len(),
        ANVIL_SCOREBOARD_SLOT_COUNT,
        "all 19 vanilla display slot names are written"
    );

    let Some(AnvilNbt::List(_, saved_teams_tag)) = data.get("Teams") else {
        panic!("Teams is a list of compounds");
    };
    let red = saved_teams_tag.first().expect("the red team");
    assert_eq!(anvil_str(red, "Name").as_deref(), Some("red"));
    assert_eq!(
        anvil_str(red, "DisplayName").as_deref(),
        Some("{\"text\": \"Red Team\"}")
    );
    assert_eq!(anvil_str(red, "TeamColor").as_deref(), Some("red"));
    assert_eq!(anvil_flag(red, "AllowFriendlyFire"), Some(false));
    assert_eq!(anvil_flag(red, "SeeFriendlyInvisibles"), Some(true));
    assert_eq!(
        anvil_str(red, "MemberNamePrefix").as_deref(),
        Some("{\"text\": \"PRE \"}")
    );
    assert_eq!(
        anvil_str(red, "MemberNameSuffix").as_deref(),
        Some("{\"text\": \" SUF\"}")
    );
    assert_eq!(
        anvil_str(red, "NameTagVisibility").as_deref(),
        Some("hideForOtherTeams")
    );
    assert_eq!(
        anvil_str(red, "DeathMessageVisibility").as_deref(),
        Some("never")
    );
    assert_eq!(anvil_str(red, "CollisionRule").as_deref(), Some("pushOwnTeam"));
    let Some(AnvilNbt::List(_, players)) = red.get("Players") else {
        panic!("Players is a list of strings");
    };
    let members: Vec<String> = players.iter().filter_map(anvil_str_of).collect();
    assert_eq!(members, vec!["alice".to_owned(), "bob".to_owned()]);

    // The reader rebuilds the same document, so the live registries are what a reload
    // of this file would see.
    let snapshot = read_scoreboard_dat(&path).expect("scoreboard.dat reads back");
    assert_eq!(snapshot.objectives.len(), 2);
    let obj = snapshot
        .objectives
        .iter()
        .find(|objective| objective.name == "obj")
        .expect("the dummy objective");
    assert_eq!(obj.criteria, ScoreboardCriteria::Dummy);
    assert_eq!(obj.render_type, ScoreboardRenderType::Hearts);
    assert_eq!(obj.display_name, "Kills");
    assert_eq!(
        snapshot.slots.len(),
        ANVIL_SCOREBOARD_SLOT_COUNT,
        "every display slot was read back"
    );
    assert!(
        snapshot
            .slots
            .iter()
            .all(|slot| slot.as_deref() == Some("obj")),
        "every slot names the objective: {:?}",
        snapshot.slots
    );
    assert_eq!(snapshot.teams.len(), 1);
    let (team, death_message_visibility) = &snapshot.teams[0];
    assert_eq!(team.name, "red");
    assert_eq!(team.display_name, "Red Team");
    assert_eq!(team.color, team_color_id("red").unwrap());
    assert!(!team.friendly_fire);
    assert!(team.see_friendly_invisibles);
    assert_eq!(team.nametag_visibility, "hideForOtherTeams");
    assert_eq!(team.collision_rule, "pushOwnTeam");
    assert_eq!(team.prefix, "PRE ");
    assert_eq!(team.suffix, " SUF");
    assert_eq!(death_message_visibility, "never");
    assert_eq!(
        team.members.iter().cloned().collect::<Vec<_>>(),
        vec!["alice".to_owned(), "bob".to_owned()]
    );

    // Installing the document is what an import does, so the live board has to match
    // the fixture it came from.
    anvil_apply_scoreboard_dat(&snapshot);
    {
        let live = scoreboard().lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(live.objectives.len(), 2);
        assert_eq!(live.get("alice", "obj"), Some(7));
        assert_eq!(live.get("alice", "gate"), Some(2));
        assert!(
            live.scores["gate"]["alice"].trigger_enabled,
            "`Locked: 0b` has to come back as an armed trigger"
        );
        assert!(
            !live.scores["gate"]["bob"].trigger_enabled,
            "`Locked: 1b` has to come back as a locked one"
        );
        assert_eq!(
            live.display(ScoreboardDisplaySlot::Sidebar),
            Some("obj"),
            "the sidebar slot is restored"
        );
        assert_eq!(
            live.display(ScoreboardDisplaySlot::TeamWhite),
            Some("obj"),
            "the last of the 19 slots is restored"
        );
    }
    {
        let registry = teams().lock().unwrap_or_else(|e| e.into_inner());
        let team = registry.get("red").expect("the red team is restored");
        assert_eq!(team.display_name, "Red Team");
        assert_eq!(team.color, team_color_id("red").unwrap());
        assert!(!team.friendly_fire);
        assert!(team.see_friendly_invisibles);
        assert_eq!(team.nametag_visibility, "hideForOtherTeams");
        assert_eq!(team.collision_rule, "pushOwnTeam");
        assert_eq!(team.prefix, "PRE ");
        assert_eq!(team.suffix, " SUF");
        assert_eq!(
            registry.team_of("bob"),
            Some("red"),
            "the member index is rebuilt, not just the member set"
        );
    }
    assert_eq!(
        team_death_message_visibility("red"),
        "never",
        "the side map the packet lane reads keeps the team's visibility"
    );

    *scoreboard().lock().unwrap_or_else(|e| e.into_inner()) = saved_board;
    *teams().lock().unwrap_or_else(|e| e.into_inner()) = saved_teams;
    *anvil_lock(team_death_message_visibilities()) = saved_visibilities;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A `PlayerSave` with only the fields these playerdata tests care about set.
fn anvil_persist_player_save() -> PlayerSave {
    PlayerSave {
        position: (DimId::Overworld, 0.5, 64.0, 0.5, 0.0, 0.0),
        inventory: HashMap::new(),
        ender_chest: HashMap::new(),
        held: 0,
        health: 20.0,
        absorption: 0.0,
        food: 20,
        saturation: 5.0,
        exhaustion: 0.0,
        xp_level: 0,
        xp_progress: 0.0,
        xp_total: 0,
        gamemode: 0,
        effects: Vec::new(),
        respawn: None,
    }
}

/// A save rotates `<uuid>.dat` to `<uuid>.dat_old` before the new generation
/// takes the live name, and a `<uuid>.dat` that will not parse is quarantined so
/// the loader can fall back to that `.dat_old` instead of handing the player an
/// empty one — or letting the next save rotate the corrupt file over the good
/// copy.
#[test]
fn playerdata_save_rotates_dat_old_and_the_loader_falls_back_to_it() {
    if test_support::isolated_world_test() {
        return;
    }
    let _world = crate::world_guard();
    let dir = anvil_persist_dir("playerdata-rotation");
    let playerdata = dir.join("playerdata");
    let uuid = [0xB2u8; 16];
    let live_path = playerdata.join(playerdata_file_name(&uuid));
    let backup_path = playerdata_backup_path(&live_path);
    let corrupt_path = playerdata.join(format!(
        "{}{}",
        playerdata_file_name(&uuid),
        PLAYERDATA_CORRUPT_SUFFIX
    ));

    // The first generation: a player who logged out at (1.5, 64, 2.5) at full
    // health. A first write has nothing to rotate.
    let mut first = anvil_persist_player_save();
    first.position = (DimId::Overworld, 1.5, 64.0, 2.5, 0.0, 0.0);
    anvil_lock(saved_players()).insert(uuid, first.clone());
    write_all_playerdata_dat(&dir).expect("first playerdata write");
    assert!(live_path.is_file(), "the live .dat exists");
    assert!(
        !backup_path.exists(),
        "a first save has no previous generation to rotate"
    );

    // The second generation: the same player took damage and moved. The save has
    // to rotate the first generation aside, not overwrite it in place.
    let mut second = first.clone();
    second.position = (DimId::Overworld, 40.5, 70.0, -12.5, 90.0, 0.0);
    second.health = 7.0;
    anvil_lock(saved_players()).insert(uuid, second);
    write_all_playerdata_dat(&dir).expect("second playerdata write");
    assert!(backup_path.is_file(), "the previous generation is kept");
    let (_, rotated, _) =
        playerdata_from_bytes(&std::fs::read(&backup_path).expect("backup bytes")).expect("backup");
    assert_eq!(
        rotated.position, first.position,
        "`.dat_old` holds the previous generation"
    );
    assert_eq!(rotated.health, 20.0, "and its own health");
    let (_, live, _) =
        playerdata_from_bytes(&std::fs::read(&live_path).expect("live bytes")).expect("live");
    assert_eq!(live.health, 7.0, "the live file holds the current state");

    // Corrupt the live generation: the loader must quarantine it and restore the
    // player from `.dat_old`.
    std::fs::write(&live_path, b"not gzip at all").unwrap();
    anvil_lock(saved_players()).remove(&uuid);
    assert_eq!(
        load_all_playerdata_dat(&dir).expect("load falls back"),
        1,
        "the previous generation still restores the player"
    );
    assert!(
        !live_path.exists(),
        "the corrupt file no longer holds the live name"
    );
    assert_eq!(
        std::fs::read(&corrupt_path).expect("quarantined bytes"),
        b"not gzip at all",
        "the rejected bytes are kept as evidence, never deleted"
    );
    assert!(
        backup_path.is_file(),
        "the generation the player was restored from is still on disk"
    );
    let restored = anvil_lock(saved_players())
        .get(&uuid)
        .cloned()
        .expect("the player was restored from `.dat_old`");
    assert_eq!(
        restored.position, first.position,
        "the restored state is the previous generation, not an empty player"
    );
    assert_eq!(
        restored.health, 20.0,
        "and its health, not the corrupt file"
    );

    // A crash between the rotation's two renames leaves `.dat_old` alone with no
    // live file: the next load adopts it, because it is that player's only copy.
    anvil_lock(saved_players()).remove(&uuid);
    assert_eq!(
        load_all_playerdata_dat(&dir).expect("load adopts .dat_old"),
        1,
        "a lone `.dat_old` restores the player"
    );
    let adopted = anvil_lock(saved_players())
        .get(&uuid)
        .cloned()
        .expect("a lone `.dat_old` restores the player");
    assert_eq!(
        adopted.position, first.position,
        "the adopted state is the rotated generation"
    );
    assert_eq!(adopted.health, 20.0, "unchanged by the adoption");

    anvil_lock(saved_players()).remove(&uuid);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A save writes `playerdata/<uuid>.dat` from the *live* player, not from the
/// disconnect snapshot `saved_players` still holds for them.
///
/// `saved_players` only receives a capture when a player disconnects, so a
/// `/save-all` during play used to persist the position, health, food, XP,
/// absorption, gamemode, dimension and inventory the player had when they last
/// left. Vanilla's `PlayerList.saveAll` saves the live `ServerPlayer`; this
/// export has to do the same.
#[test]
fn playerdata_export_writes_the_live_online_state_over_the_stale_snapshot() {
    if test_support::isolated_world_test() {
        return;
    }
    let _world = crate::world_guard();
    test_support::require_vanilla_data();
    let dir = anvil_persist_dir("playerdata-live");
    let uuid = [0xC7u8; 16];
    let sword = name_to_item("minecraft:iron_sword").expect("iron sword item");

    // What the player looked like when they last disconnected: nearly dead, no
    // food, no locations moved, still in the Overworld with 5 XP.
    let mut stale = anvil_persist_player_save();
    stale.health = 3.0;
    stale.food = 2;
    stale.xp_total = 5;
    anvil_lock(saved_players()).insert(uuid, stale);

    // They are still online, and every field has moved on since: the Nether at
    // (100.5, 70, -200.5), creative, 17 health, 11 food, 6 absorption, 55 XP and
    // an iron sword in the hotbar.
    let (mut live, _peer) = effect_tests::client_pair_with_eid(9501);
    live.uuid = uuid;
    *live.pos.lock().unwrap_or_else(|e| e.into_inner()) = (100.5, 70.0, -200.5, 90.0, -5.0, true);
    *live.dim.lock().unwrap_or_else(|e| e.into_inner()) = DimId::Nether;
    *live.hp.lock().unwrap_or_else(|e| e.into_inner()) = 17.0;
    *live.food.lock().unwrap_or_else(|e| e.into_inner()) = 11;
    *live.absorb.lock().unwrap_or_else(|e| e.into_inner()) = 6.0;
    *live.gm.lock().unwrap_or_else(|e| e.into_inner()) = 1;
    *live.xp.lock().unwrap_or_else(|e| e.into_inner()) = 55;
    *live.sat.lock().unwrap_or_else(|e| e.into_inner()) = 3.5;
    live.inv
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(36i16, (sword, 1u8, Vec::new()));
    let live = std::sync::Arc::new(live);
    clients()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(live.clone());

    let written = write_all_playerdata_dat(&dir).expect("playerdata export").0;
    clients()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|c| c.eid != 9501);
    assert!(written >= 1, "the online player was written: {written}");

    let bytes = std::fs::read(dir.join("playerdata").join(playerdata_file_name(&uuid)))
        .expect("playerdata bytes");
    let (recorded, save, _) = playerdata_from_bytes(&bytes).expect("playerdata record");
    assert_eq!(recorded, Some(uuid), "the record names the live player");
    assert_eq!(save.position.0, DimId::Nether, "the live dimension");
    assert_eq!(
        (save.position.1, save.position.2, save.position.3),
        (100.5, 70.0, -200.5),
        "the live position, not the disconnect snapshot"
    );
    assert_eq!(save.health, 17.0, "the live health");
    assert_eq!(save.food, 11, "the live food");
    assert_eq!(save.absorption, 6.0, "the live absorption");
    assert_eq!(save.gamemode, 1, "the live gamemode");
    assert_eq!(save.xp_total, 55, "the live experience total");
    assert_eq!(
        save.inventory.get(&36),
        Some(&(sword, 1u8, Vec::new())),
        "the live hotbar"
    );

    anvil_lock(saved_players()).remove(&uuid);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Decode a hex literal into bytes.
fn anvil_unhex(hex: &str) -> Vec<u8> {
    assert_eq!(hex.len() % 2, 0, "hex literal has an even length");
    let digit = |b: u8| match b {
        b'0'..=b'9' => b - b'0',
        b'a'..=b'f' => b - b'a' + 10,
        other => panic!("not a hex digit: {}", other as char),
    };
    hex.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| digit(pair[0]) << 4 | digit(pair[1]))
        .collect()
}

/// The lz4-java block stream, byte for byte: one `LZ4Block` header per 64 KiB
/// block carrying the XXH32 of the *uncompressed* block, then an empty
/// terminator header.
///
/// The two reference frames were produced by the same lz4-java 1.8.0 jar a 1.21.1
/// server links, through `new LZ4BlockOutputStream(out)` — the constructor
/// `RegionFileVersion`'s type-4 wrapper lambda calls —
/// `write(payload); finish(); close();`.
#[test]
fn anvil_lz4_type4_stream_decodes_lz4_java_frames_and_round_trips_multi_block() {
    // `XXHashFactory.newStreamingHash32(0x9747b28c)`, the seed
    // `LZ4BlockInputStream` is built with.
    const SEED: u32 = 0x9747_b28c;
    // Plain XXH32, against the reference implementation's one-shot hash.
    assert_eq!(anvil_xxh32(b"", 0), 0x02cc_5d05);
    assert_eq!(anvil_xxh32(b"abc", 0), 0x32d1_53ff);
    assert_eq!(anvil_xxh32(b"", SEED), 0x8d3b_42d8);
    assert_eq!(anvil_xxh32(b"abc", SEED), 0x4d4c_b222);
    // The trailer the file carries is that hash through lz4-java's
    // `StreamingXXHash32.asChecksum()` adapter, which masks it to 28 bits.
    assert_eq!(anvil_lz4_check(b""), 0x0d3b_42d8);
    assert_eq!(anvil_lz4_check(b"abc"), 0x0d4c_b222);
    assert_eq!(anvil_lz4_check(&[0u8; 64]), 0x03fa_9904);
    assert_eq!(anvil_lz4_check(&[0u8; 100]), 0x07f6_a0ea);
    let happy = [b'a'; 200];
    assert_eq!(anvil_lz4_check(&happy), 0x035b_d821);

    // "abc" does not shrink, so lz4-java stores the block raw: magic, token
    // `0x16` (raw | 64 KiB window), lengths 3/3, XXH32, the bytes, terminator.
    let raw_abc = anvil_unhex(concat!(
        "4c5a34426c6f636b16030000000300000022b24c0d616263",
        "4c5a34426c6f636b16000000000000000000000000"
    ));
    assert_eq!(&anvil_decompress(4, &raw_abc).unwrap()[..], &b"abc"[..]);
    // A raw block is verbatim, so the encoder has to reproduce that frame exactly.
    assert_eq!(anvil_compress(4, b"abc").unwrap(), raw_abc);

    // 200 x 'a' compresses to 11 bytes: token `0x26` (LZ4 | 64 KiB window).
    let lz4_happy = anvil_unhex(concat!(
        "4c5a34426c6f636b260b000000c800000021d85b031f610100af506161616161",
        "4c5a34426c6f636b16000000000000000000000000"
    ));
    assert_eq!(&anvil_decompress(4, &lz4_happy).unwrap()[..], &happy[..]);
    let ours = anvil_compress(4, &happy).unwrap();
    // The compressor's own output may differ; everything the checksum covers may
    // not. The header is magic(8) token(1) comp(4) orig(4) xxh32(4).
    assert_eq!(
        &ours[..9],
        &lz4_happy[..9],
        "magic, token and length prefix"
    );
    assert_eq!(
        &ours[9..13],
        &(megu_core::lz4::compress_block(&happy).len() as u32).to_le_bytes()[..]
    );
    assert_eq!(&ours[13..17], &lz4_happy[13..17], "original length");
    assert_eq!(
        &ours[17..21],
        &lz4_happy[17..21],
        "the per-block XXH32 trailer"
    );
    assert_eq!(&anvil_decompress(4, &ours).unwrap()[..], &happy[..]);

    // Past 64 KiB a chunk is several blocks, each with its own header, then the
    // empty terminator header: 200 KiB is 3 x 64 KiB + 8 KiB.
    let big: Vec<u8> = (0..200 * 1024).map(|i| (i % 251) as u8).collect();
    let stream = anvil_compress(4, &big).unwrap();
    assert_eq!(&anvil_decompress(4, &stream).unwrap()[..], &big[..]);
    let mut at = 0usize;
    let mut blocks: Vec<(u8, usize, usize)> = Vec::new();
    while at < stream.len() {
        let header = &stream[at..at + ANVIL_LZ4_HEADER_LEN];
        assert_eq!(&header[..8], &ANVIL_LZ4_MAGIC[..], "block {at} magic");
        let method = header[8] & 0xf0;
        assert!(
            method == ANVIL_LZ4_METHOD_RAW || method == ANVIL_LZ4_METHOD_LZ4,
            "block {at} method {method:#04x}"
        );
        assert_eq!(
            header[8] & 0x0f,
            ANVIL_LZ4_TOKEN_LEVEL,
            "the token's low nibble is the 64 KiB window lz4-java writes"
        );
        let comp = u32::from_le_bytes([header[9], header[10], header[11], header[12]]) as usize;
        let orig = u32::from_le_bytes([header[13], header[14], header[15], header[16]]) as usize;
        blocks.push((method, comp, orig));
        if comp == 0 && orig == 0 {
            break;
        }
        at += ANVIL_LZ4_HEADER_LEN + comp;
    }
    assert_eq!(
        blocks.iter().map(|(_, _, orig)| *orig).collect::<Vec<_>>(),
        vec![65536, 65536, 65536, 8192, 0],
        "one 21-byte header per 64 KiB block plus the terminator: {blocks:?}"
    );
    assert!(
        blocks[..4].iter().all(|(_, comp, _)| *comp > 0),
        "{blocks:?}"
    );

    // The stream is only complete with its terminator, and a block is only
    // trusted while its XXH32 trailer matches.
    let unterminated = &stream[..stream.len() - ANVIL_LZ4_HEADER_LEN];
    assert!(
        anvil_decompress(4, unterminated).is_err(),
        "a stream that stops between blocks is truncated, not complete"
    );
    let mut bad_check = stream.clone();
    bad_check[ANVIL_LZ4_HEADER_LEN + 17] ^= 0x01;
    assert!(
        anvil_decompress(4, &bad_check).is_err(),
        "a flipped checksum byte fails the block"
    );
}
