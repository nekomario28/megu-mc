// SPDX-License-Identifier: LGPL-3.0-or-later
use crate::*;
use super::mineshaft_runtime_tests_a::*;

/// An end-ship `Elytra` frame reaches the runtime as a hanging entity: the store
/// keeps the native save shape (block centre, `Facing` byte, framed stack), the
/// spawn packet's object data is the facing and its yaw is `get2DDataValue * 90`,
/// the metadata packet carries the stack at index 8, and a save/load keeps both.
#[test]
fn item_frame_payloads_materialize_spawn_and_survive_a_save() {
    let _guard = world_guard();
    let _snap = RuntimeSnapshot::take();
    forceloaded()
        .insert((0, 0));
    refresh_hot();

    materialize_generation_payloads_inner(vec![
        (
            (4, 70, 4),
            crate::generation_payload::GenerationPayload::ItemFrame {
                glow: false,
                facing: 4,
                item: Some(("minecraft:elytra".to_owned(), 1)),
            },
        ),
        (
            (5, 70, 4),
            crate::generation_payload::GenerationPayload::ItemFrame {
                glow: true,
                facing: 3,
                item: None,
            },
        ),
    ]);
    let frames = generated_content()
        .lock_unpoison()
        .frames
        .clone();
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0].pos().unwrap(), [4.5, 70.5, 4.5]);
    assert_eq!(frames[0].facing().unwrap(), 4);
    assert!(!frames[0].glow());
    assert_eq!(
        frames[0].item(),
        Some(("minecraft:elytra".to_string(), 1)),
        "the framed elytra is stored, not just the entity"
    );
    assert!(frames[1].glow());
    assert_eq!(frames[1].item(), None);

    // `spawn_entity`: ... x/y/z doubles, pitch/yaw/head bytes, then the object data.
    let spawn = spawn_generated_frame(&frames[0]).unwrap();
    let (eid, p) = read_varint_at(&spawn, 0);
    assert_eq!(eid, i64::from(frames[0].eid));
    let (etype, after) = read_varint_at(&spawn, p + 16);
    assert_eq!(etype, name_to_etype("item_frame").unwrap());
    let x = f64::from_be_bytes(spawn[after..after + 8].try_into().unwrap());
    assert_eq!(x, 4.5);
    let angles = after + 24;
    assert_eq!(spawn[angles], 0, "pitch");
    assert_eq!(spawn[angles + 1], angle(90.0) as u8, "west is 90 degrees");
    let (data, _) = read_varint_at(&spawn, angles + 3);
    assert_eq!(data, 4, "the facing travels as the object data");

    // `set_entity_data`: index 8 holds the `ItemStack`, index 9 the rotation.
    let meta = frame_meta_pkt(&frames[0]);
    let (meta_eid, p) = read_varint_at(&meta, 0);
    assert_eq!(meta_eid, i64::from(frames[0].eid));
    assert_eq!(meta[p], 8);
    let (kind, p) = read_varint_at(&meta, p + 1);
    assert_eq!(kind, 7, "ITEM_STACK serializer");
    let (count, p) = read_varint_at(&meta, p);
    assert_eq!(count, 1);
    let (item, p) = read_varint_at(&meta, p);
    assert_eq!(item, name_to_item("minecraft:elytra").unwrap());
    let (added, p) = read_varint_at(&meta, p);
    assert_eq!(added, 0, "no added components");
    let (removed, p) = read_varint_at(&meta, p);
    assert_eq!(removed, 0, "no removed components");
    // `getNonDefaultValues`: rotation 0 is the define default, so the
    // packet terminates right after the item.
    assert_eq!(meta[p], 0xff, "rotation 0 is not sent");

    // A non-default rotation travels as index 9 / INT.
    let mut turned = frames[0].clone();
    frame_set_field(&mut turned, "ItemRotation", crate::nbt::Tag::Byte(3));
    let meta = frame_meta_pkt(&turned);
    let pos = meta
        .windows(2)
        .position(|w| w == [9, 1])
        .expect("index 9 INT entry present");
    let (rot, _) = read_varint_at(&meta, pos + 2);
    assert_eq!(rot, 3);

    // `setRotation`'s dirty packet is the single index-9 INT entry; the
    // item pop is index 8 carrying `ItemStack.EMPTY` (a lone zero count).
    let mut change = Vec::new();
    write_varint(&mut change, i64::from(frames[0].eid));
    change.extend_from_slice(&[9, 1, 3, 0xff]);
    assert_eq!(frame_meta_change_pkt(frames[0].eid, 9, 1, &[3]), change);
    let mut empty = Vec::new();
    write_varint(&mut empty, i64::from(frames[0].eid));
    empty.extend_from_slice(&[8, 7, 0, 0xff]);
    assert_eq!(
        frame_meta_change_pkt(frames[0].eid, 8, 7, &slot_wire(&(0, 0, Vec::new()))),
        empty
    );

    // A client in range is spawned the frame and sent its stack.
    let (client, mut receiver) = effect_tests::client_pair();
    *client.pos_guard() = (4.5, 70.0, 4.5, 0.0, 0.0, true);
    client
        .chunks_state.lock_unpoison().chunks.insert((0, 0));
    let client = Arc::new(client);
    clients()
        .lock_unpoison()
        .push(client.clone());
    interest_tick();
    let _ = client
        .sock
        .lock_unpoison()
        .shutdown(Shutdown::Write);
    let (mut saw_spawn, mut saw_data, mut spawn_data) = (false, false, 0i64);
    while let Some((pid, body)) =
        read_packet(&mut receiver, Instant::now() + Duration::from_secs(1))
    {
        if pid == 0x01 {
            let (spawned, p) = read_varint_at(&body, 0);
            if spawned == i64::from(frames[0].eid) {
                saw_spawn = true;
                let (etype, after) = read_varint_at(&body, p + 16);
                assert_eq!(etype, name_to_etype("item_frame").unwrap());
                spawn_data = read_varint_at(&body, after + 24 + 3).0;
            }
        } else if pid == 0x58 {
            let (target, p) = read_varint_at(&body, 0);
            if target == i64::from(frames[0].eid) {
                assert_eq!(body[p], 8);
                saw_data = true;
            }
        }
    }
    assert!(
        saw_spawn && saw_data,
        "tracker sent spawn={saw_spawn} data={saw_data}"
    );
    assert_eq!(spawn_data, 4, "the object data survives the tracker");

    // Anvil entity persistence carries the frames across a save and load.
    let saved_dir = std::env::temp_dir().join(format!("megu-frames-rt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&saved_dir);
    save_world_in(&saved_dir).unwrap();
    generated_content()
        .lock_unpoison()
        .frames
        .clear();
    load_world_in(&saved_dir).unwrap();
    let _ = std::fs::remove_dir_all(&saved_dir);
    let mut reloaded = generated_content()
        .lock_unpoison()
        .frames
        .clone();
    reloaded.sort_by(|a, b| {
        a.pos()
            .unwrap()[0]
            .total_cmp(&b.pos().unwrap()[0])
    });
    assert_eq!(reloaded.len(), 2);
    assert_eq!(reloaded[0].pos().unwrap(), [4.5, 70.5, 4.5]);
    assert_eq!(reloaded[0].facing().unwrap(), 4);
    assert!(!reloaded[0].glow());
    assert_eq!(
        reloaded[0].item(),
        Some(("minecraft:elytra".to_string(), 1))
    );
    assert!(reloaded[1].glow());
    assert_eq!(reloaded[1].item(), None);
    assert_ne!(reloaded[0].uuid().unwrap(), [0u8; 16]);
    assert_ne!(
        reloaded[0].uuid().unwrap(),
        reloaded[1].uuid().unwrap(),
        "two frames keep distinct identities"
    );
}

#[test]
fn generated_payloads_materialize_in_their_dimension() {
    let _guard = world_guard();
    let _snap = RuntimeSnapshot::take();
    let chest = crate::generation_payload::GenerationPayload::LootContainer {
        kind: crate::generation_payload::ContainerKind::Chest,
        loot_table: "minecraft:chests/nether_bridge".to_owned(),
        loot_seed: Some(31),
        record: None,
    };
    let blaze = crate::generation_payload::GenerationPayload::SpawnerEntity(
        "minecraft:blaze".to_owned(),
    );
    materialize_generation_payloads_for_dim(
        DimId::Nether,
        vec![((0, 64, 0), chest), ((1, 64, 0), blaze)],
    );
    materialize_generation_payloads_for_dim(
        DimId::Overworld,
        vec![(
            (3, 64, 0),
            crate::generation_payload::GenerationPayload::SpawnerEntity(
                "minecraft:zombie".to_owned(),
            ),
        )],
    );
    let end_payloads = vec![
        (
            (0, 64, 0),
            crate::generation_payload::GenerationPayload::LootContainer {
                kind: crate::generation_payload::ContainerKind::Chest,
                loot_table: "minecraft:chests/end_city_treasure".to_owned(),
                loot_seed: Some(32),
                record: None,
            },
        ),
        (
            (1, 64, 0),
            crate::generation_payload::GenerationPayload::Entity {
                id: "minecraft:shulker".to_owned(),
                pos: [1.5, 64.5, 0.5],
                yaw: 0.0,
                nbt: None,
            },
        ),
        (
            (4, 64, 0),
            crate::generation_payload::GenerationPayload::SpawnerEntity(
                "minecraft:shulker".to_owned(),
            ),
        ),
        (
            (2, 64, 0),
            crate::generation_payload::GenerationPayload::ItemFrame {
                glow: false,
                facing: 4,
                item: Some(("minecraft:elytra".to_owned(), 1)),
            },
        ),
    ];
    materialize_generation_payloads_for_dim(DimId::End, end_payloads);

    let store = unified_block_entities().lock_unpoison();
    assert!(store.has_pending_loot((DimId::Nether, 0, 64, 0)));
    assert!(store.has_pending_loot((DimId::End, 0, 64, 0)));
    assert!(!store.has_pending_loot((DimId::Overworld, 0, 64, 0)));
    drop(store);
    // Deferred loot chests materialize lazily on first open/unpack, not eagerly at generation.
    assert!(unpack_block_loot_if_needed((DimId::Nether, 0, 64, 0)));
    assert!(unpack_block_loot_if_needed((DimId::End, 0, 64, 0)));
    let store = unified_block_entities().lock_unpoison();
    assert!(store.container_items((DimId::Nether, 0, 64, 0)).is_some());
    assert!(store.container_items((DimId::End, 0, 64, 0)).is_some());
    assert!(store.container_items(ow_block((0, 64, 0))).is_none());
    drop(store);
    let generated = generated_content().lock_unpoison();
    assert!(generated.spawners.contains_key(&(DimId::Nether, (1, 64, 0))));
    assert!(generated.spawners.contains_key(&(DimId::Overworld, (3, 64, 0))));
    assert!(generated.spawners.contains_key(&(DimId::End, (4, 64, 0))));
    assert!(!generated.spawners.contains_key(&(DimId::Overworld, (1, 64, 0))));
    assert_eq!(generated.frames.len(), 1);
    assert_eq!(generated.frames[0].dim(), DimId::End);
    drop(generated);
    assert!(generated_spawner_chunk_entities(DimId::Nether, 0, 0)
        .iter()
        .any(|(pos, _, _)| *pos == (1, 64, 0)));
    assert!(generated_spawner_chunk_entities(DimId::End, 0, 0)
        .iter()
        .any(|(pos, _, _)| *pos == (4, 64, 0)));
    assert!(!generated_spawner_chunk_entities(DimId::Overworld, 0, 0)
        .iter()
        .any(|(pos, _, _)| *pos == (1, 64, 0)));
    assert!(mobs().lock_unpoison().iter().any(|mob| {
        mob.dim == DimId::End && mob.etype == name_to_etype("shulker").unwrap()
    }));
    let brushable_pos = (6, 64, 0);
    set_block_dim(
        DimId::End,
        brushable_pos.0,
        brushable_pos.1 - 1,
        brushable_pos.2,
        name_to_state("stone").unwrap(),
    );
    set_block_dim(
        DimId::End,
        brushable_pos.0,
        brushable_pos.1,
        brushable_pos.2,
        name_to_state("suspicious_gravel").unwrap(),
    );
    materialize_generation_payloads_for_dim(
        DimId::End,
        vec![(brushable_pos, crate::generation_payload::GenerationPayload::Brushable {
            loot_table: "minecraft:archaeology/trail_ruins_rare".to_owned(),
            loot_seed: Some(903),
        })],
    );

    let saved_dir = std::env::temp_dir().join(format!("megu-genpayload-rt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&saved_dir);
    save_world_in(&saved_dir).unwrap();
    *generated_content().lock_unpoison() =
        generated_content::Content::default();
    unified_block_entities().lock_unpoison().clear();
    load_world_in(&saved_dir).expect("generated payload save reload");
    let _ = std::fs::remove_dir_all(&saved_dir);
    let generated = generated_content().lock_unpoison();
    for key in [
        (DimId::Overworld, (3, 64, 0)),
        (DimId::Nether, (1, 64, 0)),
        (DimId::End, (4, 64, 0)),
    ] {
        assert!(generated.spawners.contains_key(&key), "spawner {key:?} survives reload");
    }
    assert!(generated.frames.iter().any(|frame| frame.dim() == DimId::End));
    drop(generated);
    assert_eq!(
        generated_brushable_loot_table(DimId::End, brushable_pos).as_deref(),
        Some("minecraft:archaeology/trail_ruins_rare")
    );
}

#[test]
fn spawner_entity_and_mob_payloads_materialize_and_tick_fails_closed() {
    if !crate::entity_registry_facts_loaded() {
        return;
    }
    let _guard = world_guard();
    let _snap = RuntimeSnapshot::take();
    forceloaded()
        .insert((0, 0));
    refresh_hot();

    let (client, _receiver) = effect_tests::client_pair();
    *client.pos_guard() = (0.5, 64.0, 0.5, 0.0, 0.0, true);
    client.gm.set(0);
    clients()
        .lock_unpoison()
        .push(Arc::new(client));

    // Direct spawner::tick accepts the general 1.21.1 monster mobs (the
    // `SpawnData.entity.id` resolves, so the cycle reaches the insert stage)
    // and still refuses a malformed id without panicking.
    struct DummySpawnerWorld;
    impl spawner::World for DummySpawnerWorld {
        fn resolve(&mut self, _: &str) -> Option<spawner::EntityRef> {
            Some(spawner::EntityRef::new(0))
        }
        fn active(&mut self, _: BlockPos, _: i32) -> bool {
            true
        }
        fn no_collision(&mut self, _: spawner::EntityRef, _: [f64; 3]) -> bool {
            true
        }
        fn rules(
            &mut self,
            _: spawner::EntityRef,
            _: [f64; 3],
            _: Option<spawner::LightRules>,
            _: &mut generation_math::Lcg,
        ) -> bool {
            true
        }
        fn nearby(&mut self, _: spawner::EntityRef, _: BlockPos, _: i32) -> usize {
            0
        }
        fn unobstructed(&mut self, _: spawner::EntityRef, _: [f64; 3]) -> bool {
            true
        }
        fn insert(&mut self, _: spawner::EntityRef, _: [f64; 3], _: f32) -> bool {
            true
        }
        fn effects(&mut self, _: BlockPos, _: [f64; 3]) {}
    }
    let mut rng = generation_math::Lcg::new(7);
    let mut dummy = DummySpawnerWorld;
    for id in ["minecraft:blaze", "minecraft:silverfish"] {
        let mut tag = generated_content::spawner_nbt_for((0, 64, 0), id);
        if let crate::nbt::Tag::Compound(ref mut map) = tag {
            map.insert(
                crate::nbt::NbtString::text("Delay"),
                crate::nbt::Tag::Short(0),
            );
        }
        assert!(spawner::tick(&mut tag, (0, 64, 0), &mut dummy, &mut rng).is_ok());
    }
    // Vanilla keeps any well-formed ResourceLocation (even an unregistered
    // modded name); only a malformed id fails the spawner closed.
    let mut unsupported =
        generated_content::spawner_nbt_for((0, 64, 0), "bad id");
    if let crate::nbt::Tag::Compound(ref mut map) = unsupported {
        map.insert(
            crate::nbt::NbtString::text("Delay"),
            crate::nbt::Tag::Short(0),
        );
    }
    assert!(spawner::tick(&mut unsupported, (0, 64, 0), &mut dummy, &mut rng).is_err());

    // Materialize SpawnerEntity + living structure Entity payloads.
    let mut payloads = vec![
        (
            (1, 64, 2),
            crate::generation_payload::GenerationPayload::SpawnerEntity(
                "minecraft:blaze".to_owned(),
            ),
        ),
        (
            (3, 64, 4),
            crate::generation_payload::GenerationPayload::SpawnerEntity(
                "minecraft:silverfish".to_owned(),
            ),
        ),
    ];
    let expected_mobs = [
        ("minecraft:elder_guardian", 80.0f32),
        ("minecraft:witch", 26.0),
        ("minecraft:cat", 10.0),
        ("minecraft:shulker", 30.0),
        ("minecraft:evoker", 24.0),
        ("minecraft:vindicator", 24.0),
        ("minecraft:allay", 20.0),
        ("minecraft:drowned", 20.0),
        ("minecraft:zombie_villager", 20.0),
        ("minecraft:villager", 20.0),
        ("minecraft:piglin", 16.0),
        ("minecraft:piglin_brute", 50.0),
        ("minecraft:hoglin", 40.0),
        ("minecraft:pillager", 24.0),
        ("minecraft:iron_golem", 100.0),
    ];
    for (i, (id, _)) in expected_mobs.iter().enumerate() {
        let fx = i as f64 + 0.5;
        payloads.push((
            (i as i32, 65, 5),
            crate::generation_payload::GenerationPayload::Entity {
                id: (*id).to_owned(),
                pos: [fx, 65.0, 5.5],
                yaw: 90.0,
                nbt: None,
            },
        ));
    }
    materialize_generation_payloads_inner(payloads);

    // Verify spawners inserted and runtime spawner_tick() safely ignores them.
    let spawner_state = name_to_state("spawner").unwrap();
    assert_eq!(block_at(1, 64, 2), spawner_state);
    assert_eq!(block_at(3, 64, 4), spawner_state);
    {
        let mut gen = generated_content()
            .lock_unpoison();
        for (pos, expected_id) in [
            ((1, 64, 2), "minecraft:blaze"),
            ((3, 64, 4), "minecraft:silverfish"),
        ] {
            let tag = gen
                .spawners
                .get_mut(&(DimId::Overworld, pos))
                .expect("materialized spawner NBT");
            let spawn_id = tag
                .get("SpawnData")
                .and_then(|d| d.get("entity"))
                .and_then(|e| e.get("id"))
                .and_then(crate::nbt::Tag::string);
            assert_eq!(spawn_id, Some(&crate::nbt::NbtString::text(expected_id)));
            if let crate::nbt::Tag::Compound(ref mut map) = tag {
                map.insert(
                    crate::nbt::NbtString::text("Delay"),
                    crate::nbt::Tag::Short(0),
                );
            }
        }
    }
    // The two materialized Overworld spawners name a blaze and a silverfish.
    // Both are hostile, so a Peaceful level skips them before any light or mob
    // count: the spawners stay inert here and the count below is the structure
    // entities alone. The positive spawn path is pinned by
    // `spawner_spawns_the_type_its_spawn_data_names` and its siblings.
    let difficulty = DIFFICULTY.load(Ordering::Relaxed);
    DIFFICULTY.store(0, Ordering::Relaxed);
    spawner_tick();
    DIFFICULTY.store(difficulty, Ordering::Relaxed);

    // Verify all 15 living structure entities materialized with expected etype, pos, and HP.
    let ms = mobs().lock_unpoison();
    assert_eq!(ms.len(), expected_mobs.len());
    for (i, (id, expected_hp)) in expected_mobs.iter().enumerate() {
        let etype = name_to_etype(id).unwrap();
        let mob = ms
            .iter()
            .find(|m| m.etype == etype)
            .expect("materialized mob");
        assert_eq!(
            *mob.hp.lock_unpoison(),
            *expected_hp
        );
        let p = *mob.pos.lock_unpoison();
        assert_eq!(p, (i as f64 + 0.5, 65.0, 5.5, 90.0, 0.0));
    }
    drop(ms);

    // Respect MOB_CAP when mobs() is full.
    {
        let mut ms = mobs().lock_unpoison();
        while ms.len() < MOB_CAP {
            ms.push(Arc::new(Mob {
                dim: DimId::Overworld,
                eid: NEXT_EID.fetch_add(1, Ordering::SeqCst),
                uuid: [1u8; 16],
                etype: 124,
                pos: Mutex::new((0.5, 65.0, 0.5, 0.0, 0.0)),
                hp: Mutex::new(20.0),
                hurt: Mutex::new(MobHurt { last_hit: Instant::now(), hurt_at: Instant::now(), last_hurt_tick: None }),
                vel: Mutex::new([0.0; 3]),
                fuse: std::sync::atomic::AtomicI32::new(0),
                fire_ticks: std::sync::atomic::AtomicI32::new(0),
                love: std::sync::atomic::AtomicI32::new(0),
                air: std::sync::atomic::AtomicI32::new(60),
            }));
        }
    }
    materialize_generation_payloads_inner(vec![(
        (0, 65, 0),
        crate::generation_payload::GenerationPayload::Entity {
            id: "minecraft:witch".to_owned(),
            pos: [0.5, 65.0, 0.5],
            yaw: 0.0,
            nbt: None,
        },
    )]);
    assert_eq!(
        mobs().lock_unpoison().len(),
        MOB_CAP
    );
}

/// The type `SpawnData.entity.id` names is the type that spawns, carrying its
/// own hit points, and `nearby` counts that same type.
///
/// Worldgen writes the exact vanilla id per structure — `skeleton`/`zombie`/
/// `spider` for a dungeon, `cave_spider` for a mineshaft, `silverfish` for a
/// stronghold portal room, `blaze` for a fortress, `magma_cube` for a bastion.
/// A runtime that hardcoded one of them (`cave_spider`, hp 12) answered every
/// dungeon and stronghold spawner with the wrong entity, which is the defect
/// this test pins.
#[test]
fn spawner_spawns_the_type_its_spawn_data_names() {
    if !crate::entity_registry_facts_loaded() {
        return;
    }
    if crate::test_support::isolated_world_test() {
        return;
    }
    let _guard = world_guard();
    let _snap = RuntimeSnapshot::take();
    DIFFICULTY.store(2, Ordering::Relaxed);
    WORLD_TIME.store(6000, Ordering::Relaxed);
    forceloaded()
        .insert((0, 0));
    refresh_hot();

    let spawner_state = name_to_state("spawner").unwrap();
    seal_chamber(name_to_state("stone").unwrap());
    // The spawner block itself sits outside the chamber: it is a full block and
    // would collide with the fixed spawn position inside it.
    set_block(-1, 40, 3, spawner_state);
    let (client, _receiver) = effect_tests::client_pair();
    // Eight blocks from the fixed position: `Silverfish.checkSilverfishSpawnRules`
    // needs no player within five, and every rule needs one within
    // `RequiredPlayerRange`.
    *client.pos_guard() = (10.5, 40.0, 2.5, 0.0, 0.0, true);
    client.gm.set(0);
    clients()
        .lock_unpoison()
        .push(Arc::new(client));

    // Dungeon (25% skeleton, 50% zombie, 25% spider) and stronghold (silverfish)
    // inner spawners, one at a time so each answer is unambiguous. The hit points
    // are the types' registered maxima from `EntityType`/`DefaultAttributes`.
    for (id, hp) in [
        ("minecraft:zombie", 20.0f32),
        ("minecraft:skeleton", 20.0),
        ("minecraft:spider", 16.0),
        ("minecraft:silverfish", 8.0),
    ] {
        tick_one_spawner(
            DimId::Overworld,
            SPAWNER_CELL,
            armed_spawner(id, Some(CHAMBER_SPAWN)),
        );
        let etype = name_to_etype(id).unwrap();
        let ms = mobs().lock_unpoison();
        assert_eq!(ms.len(), 1, "{id}: one fixed position, one spawn");
        assert_eq!(ms[0].etype, etype, "{id} spawns the type its NBT names");
        assert_eq!(ms[0].dim, DimId::Overworld, "{id} stays in its dimension");
        assert_eq!(
            *ms[0].hp.lock_unpoison(),
            hp,
            "{id} takes its own registered hit points"
        );
    }

    // `nearby` uses `EntityTypeTest.forExactClass` for the spawner's own type:
    // six zombies cap a zombie spawner, six cave spiders do not.
    let cave_spider = name_to_etype("cave_spider").unwrap();
    let zombie = name_to_etype("zombie").unwrap();
    for (other, capped) in [(zombie, true), (cave_spider, false)] {
        {
            let mut ms = mobs().lock_unpoison();
            ms.clear();
            for at in NEIGHBOUR_CELLS {
                ms.push(new_live_mob(
                    other,
                    DimId::Overworld,
                    (at[0], at[1], at[2], 0.0, 0.0),
                    20.0,
                    None,
                ));
            }
        }
        {
            let mut gen = generated_content()
                .lock_unpoison();
            gen.spawners.clear();
            gen.spawners.insert(
                (DimId::Overworld, SPAWNER_CELL),
                armed_spawner("minecraft:zombie", Some(CHAMBER_SPAWN)),
            );
        }
        spawner_tick();
        let zombies = mobs()
            .lock_unpoison()
            .iter()
            .filter(|m| m.etype == zombie)
            .count();
        let expected_zombies = if capped { NEIGHBOUR_CELLS.len() } else { 1 };
        assert_eq!(
            zombies,
            expected_zombies,
            "six nearby {} {} a zombie spawner",
            if capped { "zombies" } else { "cave spiders" },
            if capped { "cap" } else { "do not cap" }
        );
    }
}

/// A Nether Fortress blaze spawner and a Bastion magma cube spawner are Nether
/// spawners: the runtime skipped every non-Overworld spawner outright, so no
/// fortress or bastion spawner ever ticked.
///
/// The Nether's `dimension_type` carries `monster_spawn_block_light_limit: 15`
/// and a constant `monster_spawn_light_level: 7` and has no skylight, so
/// `Monster.isDarkEnoughToSpawn` reduces to `blockLight <= 7` there — and
/// neither type even reads it: `Monster.checkAnyLightMonsterSpawnRules` and
/// `MagmaCube.checkMagmaCubeSpawnRules` answer the difficulty alone.
#[test]
fn nether_spawners_tick_and_spawn_in_the_nether() {
    if crate::test_support::isolated_world_test() {
        return;
    }
    let _guard = world_guard();
    let _snap = RuntimeSnapshot::take();
    DIFFICULTY.store(2, Ordering::Relaxed);
    WORLD_TIME.store(6000, Ordering::Relaxed);
    forceloaded()
        .insert((0, 0));
    refresh_hot();

    let (client, _receiver) = effect_tests::client_pair();
    *client.pos_guard() = (0.5, 40.0, 0.5, 0.0, 0.0, true);
    client.gm.set(0);
    *client.dim_guard() = DimId::Nether;
    clients()
        .lock_unpoison()
        .push(Arc::new(client));
    set_block_dim(DimId::Nether, 0, 40, 0, name_to_state("spawner").unwrap());

    // Nether Fortress (`minecraft:blaze`) then Bastion Remnant
    // (`minecraft:magma_cube`), both at a fixed position in the same level.
    for (id, hp) in [
        ("minecraft:blaze", Some(20.0f32)),
        ("minecraft:magma_cube", None),
    ] {
        tick_one_spawner(
            DimId::Nether,
            SPAWNER_CELL,
            armed_spawner(id, Some([2.5, 40.0, 0.5])),
        );
        let etype = name_to_etype(id).unwrap();
        let ms = mobs().lock_unpoison();
        assert_eq!(ms.len(), 1, "{id}: a Nether player activates the spawner");
        assert_eq!(ms[0].etype, etype, "{id} spawns its own type");
        assert_eq!(ms[0].dim, DimId::Nether, "{id} spawns in the Nether");
        let alive = *ms[0].hp.lock_unpoison();
        match hp {
            Some(hp) => assert_eq!(alive, hp, "{id} takes its registered hit points"),
            // A magma cube's hit points follow its `finalizeSpawn` size roll,
            // which this path does not roll yet; what must hold is that the cube
            // arrives alive with its own type's maxima rather than a neighbour's.
            None => assert!(alive > 0.0, "{id} spawns alive"),
        }
    }
}

/// An id no registry holds keeps the spawner inert: `EntityType.by` answers
/// empty, so `serverTick` re-arms the delay and returns before drawing a
/// position. A modded spawner must round-trip without panicking and without
/// inserting anything.
#[test]
fn unregistered_spawner_entity_stays_inert() {
    if crate::test_support::isolated_world_test() {
        return;
    }
    let _guard = world_guard();
    let _snap = RuntimeSnapshot::take();
    DIFFICULTY.store(2, Ordering::Relaxed);
    forceloaded()
        .insert((0, 0));
    refresh_hot();

    let (client, _receiver) = effect_tests::client_pair();
    *client.pos_guard() = (0.5, 40.0, 0.5, 0.0, 0.0, true);
    client.gm.set(0);
    clients()
        .lock_unpoison()
        .push(Arc::new(client));

    tick_one_spawner(
        DimId::Overworld,
        SPAWNER_CELL,
        armed_spawner("mymod:shadow_knight", None),
    );
    assert!(
        mobs().lock_unpoison().is_empty(),
        "an unregistered entity id inserts nothing"
    );
    let delay = generated_content()
        .lock_unpoison()
        .spawners[&(DimId::Overworld, SPAWNER_CELL)]
        .get("Delay")
        .and_then(|t| match t {
            crate::nbt::Tag::Short(v) => Some(*v),
            _ => None,
        })
        .unwrap();
    assert!(
        (200..=800).contains(&delay),
        "the spawner re-arms instead of spinning: Delay={delay}"
    );
}

/// A structure entity's template compound reaches the live entity, not only its id.
///
/// `StructureTemplate.placeEntities` loads the record's own compound before
/// `Entity.moveTo`, so a placed igloo cleric carries `VillagerData`/`Offers`/
/// `PersistenceRequired` and a placed taiga stand `ArmorItems`/`Pose`/`DisabledSlots`.
/// Against a materializer that only stages `id`/`pos`/`yaw` every one of those is
/// absent, the villager reads as a default one, and `mob_is_persistent` answers
/// `false` for it — which is the defect this test pins.
#[test]
fn structure_entity_payload_applies_the_template_compound() {
    let _guard = world_guard();
    let _snap = RuntimeSnapshot::take();
    use crate::generation_payload::GenerationPayload;

    fn compound_tag(
        fields: impl IntoIterator<Item = (&'static str, crate::nbt::Tag)>,
    ) -> crate::nbt::Tag {
        crate::nbt::Tag::Compound(
            fields
                .into_iter()
                .map(|(key, value)| (crate::nbt::NbtString::text(key), value))
                .collect(),
        )
    }
    fn string_tag(value: &str) -> crate::nbt::Tag {
        crate::nbt::Tag::String(crate::nbt::NbtString::text(value))
    }
    /// The payload encoding: the unnamed root compound `write_named` produces.
    fn staged_compound(
        fields: impl IntoIterator<Item = (&'static str, crate::nbt::Tag)>,
    ) -> Option<Vec<u8>> {
        Some(
            crate::nbt::write_named(&crate::nbt::NbtString::text(""), &compound_tag(fields))
                .expect("payload compound"),
        )
    }

    // `igloo/bottom.nbt`'s cleric, condensed to the fields this test follows: the
    // template-local `Pos`/`Rotation` are the values native overwrites before the
    // load, so a pass-through that applied them would place the villager in the
    // template's own frame.
    let villager_nbt = staged_compound([
        ("id", string_tag("minecraft:villager")),
        (
            "VillagerData",
            compound_tag([
                ("profession", string_tag("minecraft:cleric")),
                ("type", string_tag("minecraft:plains")),
                ("level", crate::nbt::Tag::Int(1)),
            ]),
        ),
        ("Offers", compound_tag(std::iter::empty())),
        ("PersistenceRequired", crate::nbt::Tag::Byte(1)),
        (
            "Pos",
            crate::nbt::Tag::List(
                6,
                vec![
                    crate::nbt::Tag::Double(2.5f64.to_bits()),
                    crate::nbt::Tag::Double(1.0f64.to_bits()),
                    crate::nbt::Tag::Double(1.5f64.to_bits()),
                ],
            ),
        ),
        (
            "Rotation",
            crate::nbt::Tag::List(
                5,
                vec![
                    crate::nbt::Tag::Float(10.0f32.to_bits()),
                    crate::nbt::Tag::Float(12.0f32.to_bits()),
                ],
            ),
        ),
    ]);
    // `village/taiga/houses/taiga_armorer_2.nbt`'s first stand: an iron helmet in the
    // head slot (`ArmorItems` order is feet, legs, chest, head) plus its pose.
    let stand_nbt = staged_compound([
        ("id", string_tag("minecraft:armor_stand")),
        (
            "ArmorItems",
            crate::nbt::Tag::List(
                10,
                vec![
                    compound_tag(std::iter::empty()),
                    compound_tag(std::iter::empty()),
                    compound_tag(std::iter::empty()),
                    compound_tag([("id", string_tag("minecraft:iron_helmet"))]),
                ],
            ),
        ),
        (
            "Pose",
            compound_tag([(
                "Head",
                crate::nbt::Tag::List(
                    5,
                    vec![
                        crate::nbt::Tag::Float(0.0f32.to_bits()),
                        crate::nbt::Tag::Float(0.0f32.to_bits()),
                        crate::nbt::Tag::Float(0.0f32.to_bits()),
                    ],
                ),
            )]),
        ),
        ("DisabledSlots", crate::nbt::Tag::Int(0)),
        ("ShowArms", crate::nbt::Tag::Byte(0)),
    ]);

    materialize_generation_payloads_for_dim(
        DimId::Overworld,
        vec![
            (
                (2, 71, 1),
                GenerationPayload::Entity {
                    id: "minecraft:villager".to_owned(),
                    pos: [2.5, 71.0, 1.5],
                    yaw: 45.0,
                    nbt: villager_nbt,
                },
            ),
            (
                (4, 71, 5),
                GenerationPayload::Entity {
                    id: "minecraft:armor_stand".to_owned(),
                    pos: [4.5, 71.0, 5.5],
                    yaw: 90.0,
                    nbt: stand_nbt,
                },
            ),
        ],
    );

    let (villager_eid, stand_eid) = {
        let ms = mobs().lock_unpoison();
        let villager = ms
            .iter()
            .find(|mob| mob.etype == name_to_etype("minecraft:villager").unwrap())
            .expect("the template villager is spawned");
        let stand = ms
            .iter()
            .find(|mob| mob.etype == name_to_etype("minecraft:armor_stand").unwrap())
            .expect("the template armor stand is spawned");
        // `moveTo` after the load: the payload's position and yaw, the loaded pitch —
        // the compound's own `Pos`/`Rotation[0]` never survive.
        assert_eq!(
            *villager.pos.lock_unpoison(),
            (2.5, 71.0, 1.5, 45.0, 12.0),
            "the placement's triple and transformed yaw win, the compound's pitch stays"
        );
        assert_eq!(
            *stand.pos.lock_unpoison(),
            (4.5, 71.0, 5.5, 90.0, 0.0)
        );
        (villager.eid, stand.eid)
    };

    let extras = data_entity_extras();
    let villager = extras
        .get(&format!("e:{villager_eid}"))
        .expect("the villager's compound reached its `/data` record");
    let villager_data = villager
        .get("VillagerData")
        .expect("`VillagerData` is on the live entity");
    assert_eq!(
        villager_data
            .get("profession")
            .and_then(crate::nbt::Tag::string)
            .and_then(|name| name.to_utf8().ok())
            .as_deref(),
        Some("minecraft:cleric"),
        "the cellar villager is the template's cleric, not a default one"
    );
    assert_eq!(
        villager_data.get("level").and_then(crate::nbt::Tag::int),
        Some(1)
    );
    assert!(
        villager.get("Offers").is_some(),
        "the template's trade offers are kept for the trade menu"
    );
    assert!(
        matches!(villager.get("PersistenceRequired"), Some(crate::nbt::Tag::Byte(1))),
        "`PersistenceRequired` is on the live entity"
    );

    let stand = extras
        .get(&format!("e:{stand_eid}"))
        .expect("the stand's compound reached its `/data` record");
    assert!(
        stand
            .get("Pose")
            .and_then(|pose| pose.get("Head"))
            .and_then(crate::nbt::Tag::list)
            .is_some(),
        "the stand's pose is kept"
    );
    assert_eq!(
        stand
            .get("DisabledSlots")
            .and_then(crate::nbt::Tag::int),
        Some(0)
    );
    drop(extras);

    // `ArmorItems` is stored on live `mob_equipment()` as the SSOT.
    let head_item = mob_equipment()
        .get(&stand_eid)
        .map(|eq| eq.get(EquipmentSlot::Head).0)
        .unwrap_or(0);
    assert_eq!(
        head_item,
        name_to_item("minecraft:iron_helmet").expect("iron_helmet item id"),
        "the stand wears the template's helmet in live mob_equipment()"
    );

    assert!(
        mob_is_persistent(villager_eid),
        "the template's `PersistenceRequired` keeps the cellar villager alive on peaceful"
    );
}

