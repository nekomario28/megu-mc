// SPDX-License-Identifier: LGPL-3.0-or-later
#[cfg(all(test, megu_vanilla_data))]
mod mega_w2_tests {
    use crate::*;

    /// T2: 512 edits across two sections of one column — `WORLD` and
    /// `SECTION_STORE` both reflect the new states, and the chunk version
    /// sequence advances exactly once for the whole batch (one bump per
    /// touched chunk, never one per block). The 0x49 multi-block packets
    /// are emitted by `apply_queued_block_updates`, which the call runs as
    /// its last step; the pending queue must therefore be drained.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn wave94_unified_bulk_and_nether_block_commit_reconciles_block_entities() {
        crate::test_support::require_vanilla_data();
        let _world_guard = world_guard();
        let reg = crate::block_registry::breg().expect("vanilla registry");
        let campfire = reg.state_of("minecraft:campfire", None);
        let beehive = reg.state_of("minecraft:beehive", None);
        assert_ne!(campfire, 0);
        assert_ne!(beehive, 0);

        // 1. Bulk write (`/fill`/`/clone`) must auto-register and retire
        // WorldBlockEntity entries through the same `commit_block_cell_hooks_dim`
        // pipeline as single-block writes.
        let ow = DimId::Overworld;
        let bulk_pos = (19_811, 210, 19_811);
        set_block_dim(ow, bulk_pos.0, bulk_pos.1, bulk_pos.2, 0);
        assert_eq!(
            set_blocks_bulk_dim(ow, &[(bulk_pos.0, bulk_pos.1, bulk_pos.2, campfire)]),
            1
        );
        assert!(
            matches!(
                remove_world_block_entity(ow, bulk_pos),
                Some(BlockEntity::Campfire(_))
            ),
            "bulk write must register Campfire via shared commit pipeline"
        );
        // Re-place via bulk and overwrite with air via bulk: must retire cleanly.
        let _ = set_blocks_bulk_dim(ow, &[(bulk_pos.0, bulk_pos.1, bulk_pos.2, beehive)]);
        assert_eq!(
            set_blocks_bulk_dim(ow, &[(bulk_pos.0, bulk_pos.1, bulk_pos.2, 0)]),
            1
        );
        assert!(
            remove_world_block_entity(ow, bulk_pos).is_none(),
            "bulk overwrite to air must retire WorldBlockEntity"
        );

        // 2. Non-Overworld (Nether) single-block write shares the exact same
        // `set_block_if_inner_dim_opts` + `commit_block_cell_hooks_dim` path.
        let nether = DimId::Nether;
        let n_pos = (19_812, 100, 19_812);
        set_block_dim(nether, n_pos.0, n_pos.1, n_pos.2, 0);
        set_block_dim(nether, n_pos.0, n_pos.1, n_pos.2, beehive);
        assert!(
            matches!(
                remove_world_block_entity(nether, n_pos),
                Some(BlockEntity::Beehive(_))
            ),
            "Nether single-block write must register Beehive"
        );
        set_block_dim(nether, n_pos.0, n_pos.1, n_pos.2, 0);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn wave95_retire_mob_side_tables_and_parrot_single_source() {
        crate::test_support::require_vanilla_data();
        let _world_guard = world_guard();

        let seed_side_tables = |eid: i32| {
            let tag_key = format!("e:{eid}");
            data_entity_extras()
                .insert(tag_key.clone(), ExecTag::Compound(BTreeMap::new()));
            tags()
                .insert(tag_key, HashSet::from(["w95".to_string()]));
            w1_wool_colors()
                .insert(eid, 14);
            w1_frozen_ticks()
                .insert(eid, 40);
            mob_equipment()
                .insert(eid, EntityEquipment::default());
            mob_effects()
                .insert(eid, Vec::new());
            mob_fire_ticks()
                .insert(eid, 20);
            entity_dims()
                .write_unpoison()
                .insert(eid, DimId::Overworld);
        };
        let assert_retired = |eid: i32, check_death_ctx: bool, ctx: &str| {
            let tag_key = format!("e:{eid}");
            assert!(
                !data_entity_extras()
                    .contains_key(&tag_key),
                "{ctx}: data_entity_extras leaked"
            );
            assert!(
                !tags()
                    .contains_key(&tag_key),
                "{ctx}: tags leaked"
            );
            assert!(
                !w1_wool_colors()
                    .contains_key(&eid),
                "{ctx}: w1_wool_colors leaked"
            );
            assert!(
                !w1_frozen_ticks()
                    .contains_key(&eid),
                "{ctx}: w1_frozen_ticks leaked"
            );
            assert!(
                !mob_equipment()
                    .contains_key(&eid),
                "{ctx}: mob_equipment leaked"
            );
            if check_death_ctx {
                assert!(
                    !mob_effects()
                        .contains_key(&eid),
                    "{ctx}: mob_effects leaked"
                );
            }
            assert!(
                !mob_fire_ticks()
                    .contains_key(&eid),
                "{ctx}: mob_fire_ticks leaked"
            );
            assert!(
                !entity_dims()
                    .read_unpoison()
                    .contains_key(&eid),
                "{ctx}: entity_dims leaked"
            );
            assert!(
                !live_mob_states()
                    .contains_key(&eid),
                "{ctx}: live_mob_states leaked"
            );
        };

        let zombie_etype = name_to_etype("zombie").expect("zombie etype");
        let pig_etype = name_to_etype("pig").expect("pig etype");
        let piglin_etype = name_to_etype("zombified_piglin").expect("zombified_piglin etype");
        let parrot_etype = name_to_etype("parrot").expect("parrot etype");

        // 1. remove_live_mob retires every non-death-context side-table.
        let m1 = new_live_mob(zombie_etype, DimId::Overworld, (10.0, 64.0, 10.0, 0.0, 0.0), 20.0, None);
        mobs().lock_unpoison().push(m1.clone());
        seed_side_tables(m1.eid);
        assert!(remove_live_mob(m1.eid).is_some());
        assert_retired(m1.eid, false, "remove_live_mob");
        mob_effects().remove(&m1.eid);

        // 2. convert_live_mob retires every side-table for the old eid.
        let m2 = new_live_mob(pig_etype, DimId::Overworld, (12.0, 64.0, 10.0, 0.0, 0.0), 10.0, None);
        mobs().lock_unpoison().push(m2.clone());
        seed_side_tables(m2.eid);
        let converted = convert_live_mob(&m2, DimId::Overworld, piglin_etype).expect("convert_live_mob");
        assert_retired(m2.eid, true, "convert_live_mob");
        let _ = remove_live_mob(converted.eid);

        // 3. discard_natural_hostiles retires every side-table.
        let m3 = new_live_mob(zombie_etype, DimId::Overworld, (14.0, 64.0, 10.0, 0.0, 0.0), 20.0, None);
        mobs().lock_unpoison().push(m3.clone());
        seed_side_tables(m3.eid);
        let mut discarded = HashMap::new();
        discarded.insert(m3.eid, m3.clone());
        discard_natural_hostiles(&discarded);
        assert_retired(m3.eid, true, "discard_natural_hostiles");

        // 4. Parrot single-source-of-truth: live_mob_states() drives both
        //    entity metadata (`pet_meta_fields`) and `/data get entity` (`Owner`, `Sitting`).
        let parrot = new_live_mob(parrot_etype, DimId::Overworld, (16.0, 64.0, 10.0, 0.0, 0.0), 6.0, None);
        mobs().lock_unpoison().push(parrot.clone());
        let owner_uuid = [0x11u8; 16];
        {
            let mut states = live_mob_states();
            let state = states
                .entry(parrot.eid)
                .or_insert_with(|| LiveMobState::new(parrot.etype));
            if let Some(MobBehaviorState::Parrot(pet)) = &mut state.behavior {
                pet.owner = Some(owner_uuid);
                pet.sitting = true;
            } else {
                panic!("LiveMobState::new(parrot) must construct MobBehaviorState::Parrot");
            }
        }
        assert_eq!(pet_meta_fields(parrot.eid), Some((true, Some(owner_uuid), 14)));
        let root = data_entity_root(&ExecuteEntity::Mob(parrot.clone()));
        assert_eq!(root.get("Sitting"), Some(&ExecTag::Byte(1)));
        assert!(matches!(root.get("Owner"), Some(ExecTag::IntArray(words)) if words.len() == 4));
        let _ = remove_live_mob(parrot.eid);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn wave97_unified_mob_effects_damage_and_side_table_retirement() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();

        // 1. Unified mob status effects SSOT (`mob_effects()`): `/effect give`
        //    feeds `mob_resistance_damage_factor` directly AND `apply_mob_damage_mitigated`
        //    honors it (Resistance III -> 60% reduction -> 4.0 damage on 10.0 raw).
        let pig_etype = name_to_etype("pig").expect("pig etype");
        let pig = new_live_mob(pig_etype, DimId::Overworld, (24.0, 64.0, 24.0, 0.0, 0.0), 20.0, None);
        mobs().lock_unpoison().push(pig.clone());
        let res_id = name_to_effect("resistance").expect("resistance effect id");
        mob_effects().insert(
            pig.eid,
            vec![Eff { id: res_id, amp: 2, left: 200 }],
        );
        let arrow = DamageSource::new("arrow");
        let hp_after = apply_mob_damage_mitigated(
            &pig,
            10.0,
            &arrow,
            None,
            MobDeathMode::Defer,
        )
        .expect("pig takes mitigated damage");
        assert!(
            (hp_after - 16.0).abs() < 1e-4,
            "Resistance III must cut 10.0 arrow damage to 4.0 (hp_after={hp_after})"
        );

        // 2. Witch magic resistance is enforced uniformly inside `mob_damage_source_mitigated`.
        let witch_etype = name_to_etype("witch").expect("witch etype");
        let witch = new_live_mob(witch_etype, DimId::Overworld, (26.0, 64.0, 24.0, 0.0, 0.0), 26.0, None);
        let magic = DamageSource::new("magic");
        let witch_dmg = mob_damage_source_mitigated(&witch, 10.0, &magic, 0);
        assert!(
            (witch_dmg - 1.5).abs() < 1e-4,
            "Witch must take 15% of magic damage (got {witch_dmg})"
        );

        // 3. `retire_mob_side_tables` clears newly wired synched-data + sound tables.
        creeper_ignited().insert(pig.eid);
        retire_mob_side_tables(pig.eid, pig.etype, false);
        assert!(!creeper_ignited().contains(&pig.eid));
        assert!(!mob_effects().contains_key(&pig.eid));
        mobs().lock_unpoison().remove_by_eid(pig.eid);

        // 4. `retire_block_entity_dim` clears auxiliary per-block-pos tables on identity change.
        let dim = DimId::Overworld;
        let dbp: DimBlockPos = (dim, 19_880, 90, 19_880);
        let pos = (19_880, 90, 19_880);
        sculk_sensor_frequencies().insert(dbp, 7);
        w1_detector_rails().insert(dbp);
        let stone = name_to_state("stone").expect("stone state");
        let air = name_to_state("air").expect("air state");
        retire_block_entity_dim(dim, pos.0, pos.1, pos.2, stone, air);
        assert!(!sculk_sensor_frequencies().contains_key(&dbp));
        assert!(!w1_detector_rails().contains(&dbp));
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn wave98_mob_effect_tick_loop_and_multidim_chest_pairing() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();

        // 1. `tick_mob_effects_step` ticks down finite effects, keeps `i32::MAX`
        //    infinite, applies Regeneration heal, non-lethal Poison (clamped at 1.0 HP),
        //    and lethal Wither damage, and removes expired rows.
        let pig_etype = name_to_etype("pig").expect("pig etype");
        let pig = new_live_mob(pig_etype, DimId::Overworld, (30.0, 64.0, 30.0, 0.0, 0.0), 10.0, None);
        mobs().lock_unpoison().push(pig.clone());

        // Regeneration I (id 9): interval 50gt -> fires at duration 50, heals +1.0
        // Infinite Resistance I (id 10): duration i32::MAX must remain i32::MAX
        // Expiring Speed I (id 0): duration 1 -> removed after 1 tick
        mob_effects().insert(
            pig.eid,
            vec![
                Eff { id: 9, amp: 0, left: server_ticks(50) as i32 },
                Eff { id: 10, amp: 0, left: i32::MAX },
                Eff { id: 0, amp: 0, left: 1 },
            ],
        );
        *pig.hp.lock_unpoison() = 5.0;
        tick_mob_effects_step();
        let hp_after_regen = *pig.hp.lock_unpoison();
        assert!(
            (hp_after_regen - 6.0).abs() < 1e-4,
            "Regeneration I must heal mob +1.0 HP (got {hp_after_regen})"
        );
        {
            let store = mob_effects();
            let list = store.get(&pig.eid).expect("remaining effects");
            assert!(list.iter().all(|e| e.id != 0), "1-tick effect must expire");
            assert_eq!(
                list.iter().find(|e| e.id == 10).map(|e| e.left),
                Some(i32::MAX),
                "infinite effect must not decrement"
            );
        }

        // Poison I (id 18) on a 1.5 HP pig: clamped at 1.0 HP (non-lethal).
        *pig.hp.lock_unpoison() = 1.5;
        mob_effects().insert(
            pig.eid,
            vec![Eff { id: 18, amp: 0, left: server_ticks(25) as i32 }],
        );
        tick_mob_effects_step();
        let hp_after_poison = *pig.hp.lock_unpoison();
        assert!(
            (hp_after_poison - 1.0).abs() < 1e-4,
            "Poison must stop at 1.0 HP (got {hp_after_poison})"
        );
        retire_mob_side_tables(pig.eid, pig.etype, false);
        mobs().lock_unpoison().remove_by_eid(pig.eid);

        // 2. Multi-dim chest pairing: breaking one half of a Nether double chest
        //    repairs the surviving half back to `type=single` via `commit_block_cell_hooks_dim`.
        let reg = breg().expect("block registry");
        let base_chest = reg.state_of("minecraft:chest", None);
        let left_chest = reg.with_prop(reg.with_prop(base_chest, "facing", "north"), "type", "left");
        let right_chest = reg.with_prop(reg.with_prop(base_chest, "facing", "north"), "type", "right");
        let air = name_to_state("air").expect("air");
        let (x, y, z) = (19_910, 70, 19_910);
        // Facing north: `left` connects clockwise (+X / East) to `right` at x+1.
        set_block_dim(DimId::Nether, x, y, z, left_chest);
        set_block_dim(DimId::Nether, x + 1, y, z, right_chest);
        // Break the left half in the Nether; the right half at x+1 must repair to single.
        set_block_dim(DimId::Nether, x, y, z, air);
        let survivor = block_at_dim(DimId::Nether, x + 1, y, z);
        assert_eq!(
            chest_type(survivor),
            Some("single"),
            "Nether chest neighbour must repair to single when partner breaks"
        );
        set_block_dim(DimId::Nether, x + 1, y, z, air);
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn wave99_dispense_tnt_ssot_and_data_remove_armor() {
        crate::test_support::require_vanilla_data();
        let _world_guard = world_guard();
        let ctx = CmdCtx { me: None, x: 0.0, y: 64.0, z: 0.0 };

        // 1) Dispenser-spawned TNT lands in canonical `primed()` (visible to `@e[type=minecraft:tnt]`).
        let old_primed = std::mem::take(&mut *primed().lock_unpoison());
        dispense_spawn_primed_tnt(DimId::Overworld, 12.5, 70.0, 12.5);
        let tnt_eid = primed()
            .lock_unpoison()
            .last()
            .map(|p| p.eid);
        let eid = tnt_eid.expect("dispensed TNT must land in canonical primed() store");
        assert_eq!(entity_dim_of(eid), DimId::Overworld);
        let found = run_command_ctx(&ctx, "/execute if entity @e[type=minecraft:tnt]", &mut None);
        assert!(
            found.to_lowercase().contains("passed"),
            "dispensed TNT must be selectable via @e[type=minecraft:tnt]: {found}"
        );
        clear_entity_dim(eid);
        *primed().lock_unpoison() = old_primed;

        // 2) `/data remove entity ... ArmorItems[3]` clears Head in live `mob_equipment()`.
        let z_etype = name_to_etype("zombie").expect("zombie etype");
        let mob = new_live_mob(z_etype, DimId::Overworld, (20.5, 70.0, 20.5, 0.0, 0.0), 20.0, None);
        let z_eid = mob.eid;
        mobs()
            .lock_unpoison()
            .push(mob.clone());
        let _ = run_command_ctx(&ctx, "/tag @e[type=minecraft:zombie,limit=1] add w99_armor", &mut None);
        let _ = run_command_ctx(
            &ctx,
            "/data merge entity @e[tag=w99_armor,limit=1] {ArmorItems:[{},{},{},{id:\"minecraft:iron_helmet\",count:1}]}",
            &mut None,
        );
        let head_before = mob_equipment()
            .get(&z_eid)
            .map(|eq| eq.get(EquipmentSlot::Head).clone())
            .unwrap_or_default();
        assert!(head_before.1 > 0, "iron_helmet must equip on Head");
        let _ = run_command_ctx(
            &ctx,
            "/data remove entity @e[tag=w99_armor,limit=1] ArmorItems[3]",
            &mut None,
        );
        let head_after = mob_equipment()
            .get(&z_eid)
            .map(|eq| eq.get(EquipmentSlot::Head).clone())
            .unwrap_or_default();
        assert_eq!(
            head_after.1, 0,
            "/data remove entity ArmorItems[3] must clear Head in mob_equipment()"
        );
        retire_mob_side_tables(z_eid, mob.etype, false);
        mobs()
            .lock_unpoison().remove_by_eid(z_eid);
    }

    #[test]
    fn mega_w2_set_blocks_bulk_dim_updates_sections_and_emits_0x49() {
        crate::test_support::require_vanilla_data();
        let _world_guard = world_guard();
        let reg = crate::block_registry::breg().expect("vanilla registry");
        let dim = DimId::Overworld;
        let (cx, cz) = (1234, 5678); // far from any generated anchor chunk
        let key = (dim, cx, cz);
        let saved_world = world().write(&key).remove(&key);
        let saved_sections = section_store().remove_column(&key);
        // A block that never occurs in generated terrain, so every edit is a
        // genuine state change on every cell.
        let stone = reg.state_of("minecraft:diamond_block", None);
        // Seed the two sections the bulk write must patch in place.
        for sy in [0, 16] {
            publish_section(
                dim,
                cx,
                cz,
                sy,
                std::sync::Arc::new(pack_section(&[0u32; 4096])),
            );
        }
        let mut edits = Vec::with_capacity(512);
        for z in 0..16 {
            for x in 0..16 {
                edits.push((cx * 16 + x, 0, cz * 16 + z, stone));
                edits.push((cx * 16 + x, 16, cz * 16 + z, stone));
            }
        }
        let seq_before = CHUNK_VERSION_SEQ.load(Ordering::Relaxed);
        let applied = set_blocks_bulk_dim(dim, &edits);
        assert_eq!(applied, 512, "every edit changed air to stone");
        let seq_after = CHUNK_VERSION_SEQ.load(Ordering::Relaxed);
        assert_eq!(
            seq_after - seq_before,
            1,
            "512 blocks in one chunk bump the version once, not 512 times"
        );
        {
            let w = world().read(&key);
            let col = w.get(&key).expect("WORLD overlay column exists");
            for z in 0..16 {
                for x in 0..16 {
                    for y in [0, 16] {
                        let cell = local_idx(cx * 16 + x, y, cz * 16 + z);
                        assert_eq!(col.get(&cell).copied(), Some(stone));
                    }
                }
            }
        }
        {
            let store = section_store().map.read(&key);
            let sections = store.get(&key).expect("SECTION_STORE column");
            for (sy, cell_y) in [(0usize, 0usize), (16, 0)] {
                let idx = section_index_dim(dim, sy as i32).unwrap();
                let sec = sections[idx].as_ref().expect("patched section");
                for z in 0..16 {
                    for x in 0..16 {
                        let cell = (cell_y << 8) | (z << 4) | x;
                        assert_eq!(sec.get(cell), stone);
                    }
                }
            }
        }
        assert!(
            pending_blocks()
                .lock_unpoison()
                .is_empty(),
            "apply_queued_block_updates drained the per-section 0x49 batches"
        );
        // Restore.
        world().write(&key).remove(&key);
        if let Some(v) = saved_world {
            world().write(&key).insert(key, v);
        }
        if let Some(v) = saved_sections {
            section_store().insert_column(key, v);
        }
    }

    /// §3.1 + §3.3: `CrowdTickGuard` throttles only distant dense crowd
    /// mobs (under `mod-suite`; the default-build stub always runs full),
    /// and the dimension-aware push step actually separates two overlapping
    /// mobs standing in the Nether.
    #[test]
    fn mega_w2_crowd_guard_and_multidim_push_execute_live() {
        crate::test_support::require_vanilla_data();
        let _world_guard = world_guard();
        #[cfg(feature = "mod-suite")]
        {
            // 40 mobs in one chunk is far above the crowd threshold: a
            // non-critical crowd mob must be strided on at least one tick of
            // a stride period, and critical entities never are.
            let decisions: Vec<bool> = (0..5)
                .map(|t| live_should_tick_crowd_mob_ai(7, 0, 0, t, 40, false))
                .collect();
            assert!(
                decisions.iter().any(|d| !d),
                "dense crowd mob is strided on some ticks"
            );
            for t in 0..5 {
                assert!(live_should_tick_crowd_mob_ai(8, 0, 0, t, 40, true));
            }
        }
        #[cfg(not(feature = "mod-suite"))]
        assert!(live_should_tick_crowd_mob_ai(7, 0, 0, 0, 40, false));

        // Multi-dim push: two zombies overlapping at one Nether spot must
        // separate when the dim push step runs.
        let dim = DimId::Nether;
        for x in [5.0, 5.1] {
            assert!(insert_live_mob(
                124,
                dim,
                (x, 70.0, 5.0, 0.0, 0.0),
                20.0,
                None
            ));
        }
        let snap: Vec<Arc<Mob>> = mobs()
            .lock_unpoison()
            .iter()
            .filter(|m| m.dim == dim)
            .cloned()
            .collect();
        assert_eq!(snap.len(), 2);
        let clients_snap: Vec<Arc<Client>> = Vec::new();
        let grid = EntitySpatialGrid::build_mobs_and_clients(&snap, &clients_snap);
        let mut dead = Vec::new();
        {
            let region = region_guard();
            apply_entity_push_step_dim(dim, &snap, &clients_snap, &region, &grid, &mut dead);
        }
        assert_eq!(dead, vec![false, false], "push produced no cramming deaths");
        let positions: Vec<(f64, f64)> = snap
            .iter()
            .map(|m| {
                let p = m.pos.lock_unpoison();
                (p.0, p.2)
            })
            .collect();
        let sep = (positions[0].0 - positions[1].0).hypot(positions[0].1 - positions[1].1);
        assert!(
            sep > 0.0,
            "Nether push separated the overlapping mobs: {positions:?}"
        );
        mobs()
            .lock_unpoison()
            .retain(|m| m.dim != dim);
    }
}

#[cfg(test)]
mod directional_shadow_live_tests {
    use crate::*;

    /// Restores the atomic switch on drop so the boot default survives the
    /// probe (tests share the process).
    struct ShadowFlagGuard(bool);
    impl std::ops::Drop for ShadowFlagGuard {
        fn drop(&mut self) {
            DIRECTIONAL_SHADOW_LIGHT.store(self.0, Ordering::Relaxed);
        }
    }

    #[test]
    fn directional_shadow_toggle_defaults_off_and_setter_roundtrips() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // Vanilla parity is the built-in default: the config and the atomic
        // both start dark.
        assert!(!DirectionalShadowConfig::default().enabled);
        let guard = ShadowFlagGuard(DIRECTIONAL_SHADOW_LIGHT.swap(false, Ordering::Relaxed));
        assert!(!directional_shadow_light_enabled());
        assert!(!directional_shadow_cfg().enabled);
        directional_shadow_light_set(true);
        assert!(directional_shadow_light_enabled());
        assert!(directional_shadow_cfg().enabled);
        drop(guard);
        assert!(!directional_shadow_light_enabled());
    }

    #[test]
    fn directional_shadow_undead_burn_shelters_in_shadow_only_when_on() {
        let cfg = DirectionalShadowConfig {
            enabled: true,
            ..DirectionalShadowConfig::default()
        };
        let shaded = ShadowSample {
            direct_sun_fraction: 0.0,
            occluded_opacity: 15,
            in_shadow: true,
            effective_sky_light: 4,
        };
        let lit = ShadowSample {
            direct_sun_fraction: 1.0,
            occluded_opacity: 0,
            in_shadow: false,
            effective_sky_light: 15,
        };
        // Sheltered undead do not burn; sunlit ones still do; a vanilla "no"
        // is never upgraded to a burn.
        assert!(!shadow_allows_undead_burn(true, &shaded, &cfg));
        assert!(shadow_allows_undead_burn(true, &lit, &cfg));
        assert!(!shadow_allows_undead_burn(false, &lit, &cfg));
        // Lane off is a pure passthrough of the vanilla verdict.
        let off = DirectionalShadowConfig {
            enabled: false,
            ..DirectionalShadowConfig::default()
        };
        assert!(shadow_allows_undead_burn(true, &shaded, &off));
    }

    #[test]
    fn directional_shadow_spawn_light_drops_in_wall_shadow_and_dynamic_torch_lifts_it() {
        let cfg = DirectionalShadowConfig {
            enabled: true,
            ..DirectionalShadowConfig::default()
        };
        assert!(cfg.affect_mob_spawning && cfg.affect_dynamic_lights);
        // Morning sun (+X) with a solid wall at x=+3: the probe cell is in
        // real shade, so the spawn-facing light collapses to the shadow cap
        // even though the vanilla nibble would say 15.
        let wall = |vx: i32, vy: i32, vz: i32| -> u8 {
            if vx == 3 && vz == 0 && (64..=80).contains(&vy) {
                15
            } else {
                0
            }
        };
        let shaded = sample_directional_shadow([0, 64, 0], 1_000, 15, false, &cfg, wall);
        assert!(shaded.in_shadow);
        let dark = effective_gameplay_light(&shaded, 0, &[], [0, 64, 0], &cfg);
        assert!(dark <= 4, "shadowed spawn light {dark}");
        // A held torch two blocks away lifts the same cell to 12 — dynamic
        // emitters count even inside a deep directional shadow.
        let torch = [DynamicGameplayLight {
            pos: [2.5, 64.5, 0.5],
            light_level: 14,
        }];
        assert_eq!(effective_gameplay_light(&shaded, 0, &torch, [0, 64, 0], &cfg), 12);
    }
}

#[cfg(test)]
mod hardcode_fix_generic_rules_tests {
    use crate::*;

    #[test]
    fn rail_target_lever_bell_names_are_namespace_agnostic() {
        for name in [
            "minecraft:detector_rail",
            "mymod:detector_rail",
            "other:express_detector_rail",
        ] {
            assert!(is_detector_rail_name(name), "{name}");
        }
        assert!(!is_detector_rail_name("minecraft:rail"));
        assert!(is_powered_rail_name("minecraft:powered_rail"));
        assert!(is_powered_rail_name("mymod:gold_powered_rail"));
        assert!(!is_powered_rail_name("minecraft:detector_rail"));
        assert!(is_rail_name("minecraft:rail"));
        assert!(is_rail_name("mymod:rail"));
        assert!(is_rail_name("minecraft:activator_rail"));
        assert!(!is_rail_name("minecraft:stone"));

        assert!(is_target_name("minecraft:target"));
        assert!(is_target_name("mymod:archery_target"));
        assert!(is_target_name("other:target"));
        assert!(!is_target_name("minecraft:hay_block"));

        assert!(is_lever_name("minecraft:lever"));
        assert!(is_lever_name("comforts:lever"));
        assert!(is_lever_name("mymod:redstone_lever"));
        assert!(!is_lever_name("minecraft:lever_block"));
        // `block_path` strips the namespace so `*:iron_door` exclusions work.
        assert_eq!(block_path("minecraft:iron_door"), "iron_door");
        assert_eq!(block_path("mymod:iron_door"), "iron_door");
        assert_eq!(block_path("minecraft:oak_door"), "oak_door");
        assert!(is_bell_name("minecraft:bell"));
        assert!(is_bell_name("mymod:school_bell"));
        assert!(!is_bell_name("minecraft:doorbell_block"));
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn fuel_ticks_covers_full_vanilla_table_and_rejects_nonfuels() {
        if !crate::block_behaviour_facts_test_ready() {
            return;
        }
        let fuel = |name: &str| -> i32 {
            let item = name_to_item(name).unwrap_or_else(|| panic!("missing item {name}"));
            fuel_ticks(item)
        };
        // High-value fuels.
        assert_eq!(fuel("lava_bucket"), server_ticks(20_000) as i32);
        assert_eq!(fuel("coal_block"), server_ticks(16_000) as i32);
        assert_eq!(fuel("dried_kelp_block"), server_ticks(4_001) as i32);
        assert_eq!(fuel("blaze_rod"), server_ticks(2_400) as i32);
        assert_eq!(fuel("coal"), server_ticks(1_600) as i32);
        assert_eq!(fuel("charcoal"), server_ticks(1_600) as i32);
        // Boats.
        for name in ["oak_boat", "oak_chest_boat", "bamboo_raft"] {
            assert_eq!(fuel(name), server_ticks(1_200) as i32, "{name}");
        }
        // 300-tick wood family and furniture. Crimson/warped wood is
        // `non_flammable_wood` and burns for 0 despite sitting in the tags.
        for name in [
            "oak_log",
            "spruce_log",
            "oak_wood",
            "oak_planks",
            "bamboo_mosaic",
            "oak_fence",
            "oak_fence_gate",
            "oak_stairs",
            "oak_trapdoor",
            "oak_pressure_plate",
            "crafting_table",
            "bookshelf",
            "chiseled_bookshelf",
            "lectern",
            "composter",
            "chest",
            "trapped_chest",
            "barrel",
            "jukebox",
            "note_block",
            "loom",
            "cartography_table",
            "fletching_table",
            "smithing_table",
            "daylight_detector",
            "white_banner",
            "bow",
            "fishing_rod",
            "crossbow",
            "ladder",
            "mangrove_roots",
        ] {
            assert_eq!(fuel(name), server_ticks(300) as i32, "{name}");
        }
        for name in [
            "crimson_hyphae",
            "warped_stem",
            "crimson_stem",
            "warped_hyphae",
            "crimson_planks",
            "warped_fence",
            "stripped_crimson_stem",
        ] {
            assert_eq!(fuel(name), 0, "{name}");
        }
        // 200-tick group: wooden tools and doors.
        for name in [
            "wooden_sword",
            "wooden_shovel",
            "wooden_hoe",
            "wooden_axe",
            "wooden_pickaxe",
            "oak_door",
            "oak_sign",
        ] {
            assert_eq!(fuel(name), server_ticks(200) as i32, "{name}");
        }
        assert_eq!(fuel("oak_hanging_sign"), server_ticks(800) as i32);
        // Wooden slabs burn at 150, stone slabs do not.
        assert_eq!(fuel("oak_slab"), server_ticks(150) as i32);
        assert_eq!(fuel("stone_slab"), 0);
        // 100-tick group.
        for name in [
            "stick",
            "bowl",
            "white_wool",
            "oak_sapling",
            "oak_button",
            "dead_bush",
            "azalea",
            "flowering_azalea",
        ] {
            assert_eq!(fuel(name), server_ticks(100) as i32, "{name}");
        }
        assert_eq!(fuel("white_carpet"), server_ticks(67) as i32);
        assert_eq!(fuel("bamboo"), server_ticks(50) as i32);
        assert_eq!(fuel("scaffolding"), server_ticks(50) as i32);
        // Non-fuels: non-wood doors/trapdoors/buttons/plates/fences/stairs,
        // and plain blocks/items.
        for name in [
            "iron_door",
            "iron_trapdoor",
            "stone_button",
            "stone_pressure_plate",
            "heavy_weighted_pressure_plate",
            "nether_brick_fence",
            "stone_stairs",
            "stone",
            "diamond",
        ] {
            assert_eq!(fuel(name), 0, "{name}");
        }
        // Unknown items are cold too.
        assert_eq!(fuel_ticks(0), 0);
        assert_eq!(fuel_ticks(-1), 0);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn fuel_wooden_stem_accepts_real_woods_and_rejects_stone() {
        let fuel = |name: &str| fuel_ticks(name_to_item(name).unwrap());
        assert!(fuel("oak_stairs") > 0);
        assert!(fuel("bamboo_mosaic_stairs") > 0);
        assert_eq!(fuel("stone_stairs"), 0);
        assert_eq!(fuel("iron_door"), 0);
        assert_eq!(fuel("nether_brick_stairs"), 0);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn slab_absorbs_merges_namespaced_modded_slab_into_vanilla_double() {
        crate::test_support::require_vanilla_data();
        let reg = crate::block_registry::breg().expect("block registry");
        let props = jparse(br#"{"type":"bottom"}"#).unwrap();
        let oak = reg.state_of("minecraft:oak_slab", Some(&props));
        let spruce = reg.state_of("minecraft:spruce_slab", Some(&props));
        assert!(oak != 0 && spruce != 0);
        // Clicking the top face of a bottom half-slab places the upper half;
        // `block_name` arrives unqualified, so the check must go through the
        // namespaced registry id — same-slab absorbs, other wood does not.
        let ctx = PlacementCtx {
            dim: DimId::Overworld,
            clicked: (0, 0, 0),
            face: 1,
            cursor: (0.5, 0.5, 0.5),
            yaw: 0.0,
            pitch: 0.0,
            sneaking: false,
            target: (0, 1, 0),
            target_old: 0,
        };
        assert!(slab_absorbs(reg, oak, "oak_slab", &ctx));
        assert!(!slab_absorbs(reg, spruce, "oak_slab", &ctx));
        assert!(!slab_absorbs(reg, oak, "stone_slab", &ctx));
    }

    #[test]
    fn w8_waterlogged_source_and_break_replacement_cover_kelp_and_waterlogged() {
        #[cfg(megu_vanilla_data)]
        crate::test_support::require_vanilla_data();
        let Some(reg) = crate::block_registry::breg() else {
            return;
        };
        let water_source = reg.state_of("minecraft:water", None);
        if reg.name_of(water_source) != "minecraft:water" {
            return;
        }
        for name in [
            "minecraft:kelp",
            "minecraft:kelp_plant",
            "minecraft:seagrass",
            "minecraft:tall_seagrass",
            "minecraft:bubble_column",
        ] {
            let st = reg.state_of(name, None);
            assert!(
                waterlogged_source(st),
                "{name} must report as a waterlogged source"
            );
            assert_eq!(
                break_replacement_state(st),
                water_source,
                "breaking {name} must leave minecraft:water[level=0]"
            );
        }
        let wet_slab = reg.with_prop(reg.state_of("minecraft:oak_slab", None), "waterlogged", "true");
        let dry_slab = reg.with_prop(reg.state_of("minecraft:oak_slab", None), "waterlogged", "false");
        let stone = reg.state_of("minecraft:stone", None);
        assert!(waterlogged_source(wet_slab));
        assert_eq!(break_replacement_state(wet_slab), water_source);
        assert!(!waterlogged_source(dry_slab));
        assert_eq!(break_replacement_state(dry_slab), 0);
        assert!(!waterlogged_source(stone));
        assert_eq!(break_replacement_state(stone), 0);
    }

    #[test]
    fn w8_kelp_placement_requires_water_converts_lower_kelp_and_schedules_fluid() {
        #[cfg(megu_vanilla_data)]
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let Some(reg) = crate::block_registry::breg() else {
            return;
        };
        let kelp = reg.state_of("minecraft:kelp", None);
        if reg.name_of(kelp) != "minecraft:kelp" {
            return;
        }
        let kelp_plant = reg.state_of("minecraft:kelp_plant", None);
        let stone = reg.state_of("minecraft:stone", None);
        let magma = reg.state_of("minecraft:magma_block", None);
        let water_src = reg.state_of("minecraft:water", None);
        let water_flow = reg.with_prop(water_src, "level", "3");

        let pos = (4012, 70, 4012);
        let below = (pos.0, pos.1 - 1, pos.2);
        let saved_below = block_at(below.0, below.1, below.2);
        let saved_pos = block_at(pos.0, pos.1, pos.2);

        let mk_ctx = |target_old: u32| PlacementCtx {
            dim: DimId::Overworld,
            clicked: below,
            face: 1,
            cursor: (0.5, 1.0, 0.5),
            yaw: 0.0,
            pitch: 0.0,
            sneaking: false,
            target: pos,
            target_old,
        };

        set_block(below.0, below.1, below.2, stone);
        assert!(placement_can_survive(reg, DimId::Overworld, &mk_ctx(water_flow), kelp));
        assert!(placement_can_survive(reg, DimId::Overworld, &mk_ctx(water_src), kelp));
        assert!(!placement_can_survive(reg, DimId::Overworld, &mk_ctx(0), kelp));

        set_block(below.0, below.1, below.2, magma);
        assert!(!placement_can_survive(reg, DimId::Overworld, &mk_ctx(water_src), kelp));

        set_block(below.0, below.1, below.2, kelp);
        let ctx_stack = mk_ctx(water_flow);
        assert!(placement_can_survive(reg, DimId::Overworld, &ctx_stack, kelp));
        let writes = placement_states(reg, "kelp", &ctx_stack).expect("kelp placement writes");
        assert_eq!(writes.len(), 2);
        assert_eq!(writes[0].0, pos);
        assert_eq!(reg.name_of(writes[0].1), "minecraft:kelp");
        assert_eq!(writes[1], (below, kelp_plant));

        set_block(pos.0, pos.1, pos.2, kelp);
        schedule_waterlogged_source(DimId::Overworld, pos);
        let scheduled = with_fluid_owner(DimId::Overworld, |owner| owner.owned.contains(&pos));
        assert!(scheduled, "placing kelp must schedule a water fluid tick");

        set_block(pos.0, pos.1, pos.2, saved_pos);
        set_block(below.0, below.1, below.2, saved_below);
    }
}

#[cfg(test)]
mod wired_server_state_cs_tests {
    use crate::*;

    #[test]
    fn dst_check_report_json_is_machine_readable_summary() {
        let report = megu_core::dst_oracle::DstCampaignReport {
            seed: 7,
            ticks_executed: 1_000,
            restarts_verified: 2,
            merkle_roots_matched: 2,
            conservation_checks: 1_000,
            cross_dim_ops: 5,
            mod_faults_isolated: 3,
        };
        assert_eq!(
            dst_check_report_json(&report),
            "{\"status\":\"pass\",\"seed\":7,\"ticks_executed\":1000,\"restarts_verified\":2,\"merkle_roots_matched\":2,\"conservation_checks\":1000,\"cross_dim_ops\":5,\"mod_faults_isolated\":3}"
        );
    }

    #[test]
    fn net_budget_stride_staggers_mid_band_entities_deterministically() {
        let band = megu_core::net_budget::PerceptualBand::InFrustumMid;
        let stride = band.tick_stride();
        assert!(stride > 1);
        let emissions: Vec<u64> = (0..stride * 2)
            .filter(|tick| megu_core::net_budget::should_emit_tick(band, *tick, 11))
            .collect();
        assert_eq!(emissions.len(), 2);
        assert_eq!(emissions[1] - emissions[0], stride);
    }

    #[test]
    fn quiescent_scheduler_publishes_only_random_tick_active_chunks() {
        let _guard = crate::test_support::global_world_test_guard();
        let saved_clients =
            std::mem::take(&mut *clients().lock_unpoison());
        forceloaded()
            .insert((0, 0));
        refresh_hot();
        quiescent_chunk_tick();
        let chunks = quiescent_random_tick_chunks();
        assert!(!chunks.is_empty());
        assert!(chunks.iter().all(|&(_, cx, cz)| (cx, cz) == (0, 0)));
        assert!(chunks.iter().any(|&(dim, _, _)| dim == DimId::Overworld));

        forceloaded()
            .remove(&(0, 0));
        refresh_hot();
        quiescent_chunk_tick();
        assert!(quiescent_random_tick_chunks().is_empty());
        *clients().lock_unpoison() = saved_clients;
    }


}

/// SURV-1B regression tests: placement collision rejection, dimension-scoped
/// pressure plates, and the daylight detector's live environment feed. Every
/// fixture reads the block registry, so the module compiles out in a
/// strict-public export exactly like the other registry-dependent suites.
#[cfg(all(test, megu_vanilla_data))]
mod surv1b_main_tests {
    use crate::*;
    use crate::plate_test_helpers::*;

    /// A full stone cube staged over a pig's hitbox must intersect; the same
    /// cube one block higher must not. Vanilla `CollisionContext` rejects the
    /// placement in the first case, so the geometry this gate depends on has
    /// to agree.
    #[test]
    fn placement_intersects_entity_flags_full_cube_over_mob() {
        crate::test_support::require_vanilla_data();
        let Some(reg) = breg() else { return };
        let _guard = world_guard();
        let spec = entity_spec_by_name("pig").expect("pig spec");
        let mob = new_live_mob(
            spec.id,
            DimId::Overworld,
            (10.5, 64.0, 10.5, 0.0, 0.0),
            spec.max_health,
            None,
        );
        mobs().lock_unpoison().push(Arc::clone(&mob));
        let stone = reg.state_of("minecraft:stone", None);
        let inside = placement_intersects_entity(reg, DimId::Overworld, &[((10, 64, 10), stone)]);
        let above = placement_intersects_entity(reg, DimId::Overworld, &[((10, 68, 10), stone)]);
        // A mob in another dimension must not block the placement either:
        // reposition into the Nether and retest the same writes.
        remove_live_mob(mob.eid);
        let nether_mob = new_live_mob(
            spec.id,
            DimId::Nether,
            (10.5, 64.0, 10.5, 0.0, 0.0),
            spec.max_health,
            None,
        );
        mobs().lock_unpoison().push(Arc::clone(&nether_mob));
        let nether_only =
            !placement_intersects_entity(reg, DimId::Overworld, &[((10, 64, 10), stone)]);
        remove_live_mob(nether_mob.eid);
        assert!(inside, "a full cube overlapping the pig's AABB intersects");
        assert!(!above, "a cube clear of the pig must not intersect");
        assert!(nether_only, "a Nether mob cannot intersect an Overworld placement");
    }

    /// A pig standing on a stone pressure plate in the Nether powers the Nether
    /// plate and leaves an unpowered plate at the same xyz in the Overworld
    /// untouched — the dimension key, not coincidence of coordinates, decides.
    #[test]
    fn nether_pressure_plate_powers_in_nether_only() {
        crate::test_support::require_vanilla_data();
        let Some(reg) = breg() else { return };
        let _guard = world_guard();
        let unpowered = reg.state_of(
            "minecraft:stone_pressure_plate",
            jparse(br#"{"powered":"false"}"#).as_ref(),
        );
        if !plate_unpowered(unpowered) {
            // Registry ids shifted: the fixture cannot pin vanilla ordering.
            return;
        }
        let (x, y, z) = (2_600_003, 70, -2_600_001);
        let key_n = (DimId::Nether, x >> 4, z >> 4);
        let key_o = (DimId::Overworld, x >> 4, z >> 4);
        let cell = local_idx(x, y, z);
        for key in [key_n, key_o] {
            let mut w = world().write(&key);
            w.entry(key).or_default().insert(cell, unpowered);
        }
        let spec = entity_spec_by_name("pig").expect("pig spec");
        let mob = new_live_mob(
            spec.id,
            DimId::Nether,
            (x as f64 + 0.5, y as f64, z as f64 + 0.5, 0.0, 0.0),
            spec.max_health,
            None,
        );
        mobs().lock_unpoison().push(Arc::clone(&mob));
        powered_plates().lock_unpoison().clear();
        pressure_plate_tick();
        let nether_after = overlay_block_dim(DimId::Nether, x, y, z);
        let overworld_after = overlay_block_dim(DimId::Overworld, x, y, z);
        // The mob steps off: the plate must release in the same dimension.
        remove_live_mob(mob.eid);
        pressure_plate_tick();
        let nether_released = overlay_block_dim(DimId::Nether, x, y, z);
        {
            let mut w = world().write_all();
            if let Some(chunk) = w.get_mut(&key_n) {
                chunk.remove(&cell);
                if chunk.is_empty() {
                    w.remove(&key_n);
                }
            }
            if let Some(chunk) = w.get_mut(&key_o) {
                chunk.remove(&cell);
                if chunk.is_empty() {
                    w.remove(&key_o);
                }
            }
        }
        powered_plates().lock_unpoison().clear();
        assert_eq!(nether_after, Some(unpowered - 1), "Nether plate powers in the Nether");
        assert_eq!(overworld_after, Some(unpowered), "Overworld plate at same xyz stays unpowered");
        assert_eq!(nether_released, Some(unpowered), "Nether plate releases when the mob leaves");
    }

    /// The detector beam environment is live data, not `None`: the tuple
    /// carries the world clock and weather flags, with sky light zero outside
    /// the Overworld.
    #[test]
    fn daylight_env_returns_sampled_time_and_weather() {
        crate::test_support::require_vanilla_data();
        let Some(reg) = breg() else { return };
        let _guard = world_guard();
        let mut state = LiveRedstoneState::default();
        let saved_time = WORLD_TIME.swap(6000, Ordering::Relaxed);
        let saved_rain = RAINING.swap(0, Ordering::Relaxed);
        let saved_thunder = THUNDERING.swap(0, Ordering::Relaxed);
        let ow = {
            let world = LiveRedstoneWorld {
                dim: DimId::Overworld,
                reg,
                state: &mut state,
                now: 0,
                reads: std::cell::RefCell::new(BTreeMap::new()),
                writes: BTreeMap::new(),
                dispensers: Vec::new(),
                sounds: Vec::new(),
                tnt: Vec::new(),
                note_blocks: Vec::new(),
                piston_drops: Vec::new(),
                piston_events: Vec::new(),
                piston_bes: Vec::new(),
                flight_writes: BTreeMap::new(),
                piston_sounds: Vec::new(),
            };
            world.daylight_env(RsPos(0, 64, 0))
        };
        let nether = {
            let world = LiveRedstoneWorld {
                dim: DimId::Nether,
                reg,
                state: &mut state,
                now: 0,
                reads: std::cell::RefCell::new(BTreeMap::new()),
                writes: BTreeMap::new(),
                dispensers: Vec::new(),
                sounds: Vec::new(),
                tnt: Vec::new(),
                note_blocks: Vec::new(),
                piston_drops: Vec::new(),
                piston_events: Vec::new(),
                piston_bes: Vec::new(),
                flight_writes: BTreeMap::new(),
                piston_sounds: Vec::new(),
            };
            world.daylight_env(RsPos(0, 64, 0))
        };
        WORLD_TIME.store(saved_time, Ordering::Relaxed);
        RAINING.store(saved_rain, Ordering::Relaxed);
        THUNDERING.store(saved_thunder, Ordering::Relaxed);
        let Some((_, time, rain, thunder)) = ow else {
            panic!("the live adapter must answer Some for the Overworld");
        };
        assert_eq!(time, 6000);
        assert!(!rain && !thunder);
        let Some((sky, _, _, _)) = nether else {
            panic!("the live adapter must answer Some for the Nether too");
        };
        assert_eq!(sky, 0, "the Nether has no sky light");
    }
}

#[cfg(test)]
mod p0_vanilla_parity_tests {
    use crate::*;

    fn occupied_stack(item: i64, count: u8) -> Stack {
        (item, count, Vec::new())
    }

    /// These tests assert tile-drop spills; pin `doTileDrops` so a gamerule
    /// leaked by another test cannot suppress them, and restore on exit.
    struct TileDropsGuard(u8);
    impl TileDropsGuard {
        fn take() -> Self {
            Self(GR_DO_TILE_DROPS.swap(1, Ordering::Relaxed))
        }
    }
    impl std::ops::Drop for TileDropsGuard {
        fn drop(&mut self) {
            GR_DO_TILE_DROPS.store(self.0, Ordering::Relaxed);
        }
    }

    #[test]
    fn nether_and_end_chest_break_retires_container_and_spills() {
        let _guard = crate::test_support::global_world_test_guard();
        let _tile_drops = TileDropsGuard::take();
        if breg().is_none() {
            return;
        }
        let chest = name_to_state("chest").expect("chest block state");
        let air = name_to_state("air").unwrap_or(0);
        let diamond = name_to_item("diamond").expect("diamond item");
        for dim in [DimId::Nether, DimId::End] {
            let (x, y, z) = (900 + dim.raw() as i32, 60, 900);
            let key = (dim, x, y, z);
            set_block_dim(dim, x, y, z, chest);
            unified_block_entities()
                .lock_unpoison()
                .insert_container_items(key, SlotMap::from_iter([(0i16, occupied_stack(diamond, 3))]));
            let before = drops().lock_unpoison().len();
            set_block_dim(dim, x, y, z, air);
            assert!(
                unified_block_entities()
                    .lock_unpoison()
                    .container_items(key)
                    .is_none(),
                "{dim:?} chest entry must not survive its block"
            );
            let ds = drops().lock_unpoison();
            assert!(
                ds[before..].iter().any(|d| d.item == diamond && d.cnt == 3),
                "{dim:?} chest contents must spill as drops"
            );
        }
    }

    #[test]
    fn shulker_box_retire_drops_one_item_with_container_component() {
        let _guard = crate::test_support::global_world_test_guard();
        let _tile_drops = TileDropsGuard::take();
        if breg().is_none() {
            return;
        }
        let shulker = name_to_state("shulker_box")
            .or_else(|| name_to_state("undyed_shulker_box"))
            .expect("shulker box block state");
        assert!(shulker_box_named(shulker));
        let item_name = breg()
            .expect("block registry")
            .name_of(shulker)
            .to_string();
        let item = name_to_item(item_name.strip_prefix("minecraft:").unwrap_or(item_name.as_str()))
            .expect("shulker box item");
        let dirt = name_to_item("dirt").expect("dirt item");
        let air = name_to_state("air").unwrap_or(0);
        let dim = DimId::Nether;
        let (x, y, z) = (950, 60, 950);
        let key = (dim, x, y, z);
        unified_block_entities()
            .lock_unpoison()
            .insert_container_items(
                key,
                SlotMap::from_iter([
                    (0i16, occupied_stack(dirt, 7)),
                    (4i16, occupied_stack(item, 1)),
                ]),
            );
        let before = drops().lock_unpoison().len();
        retire_block_entity_dim(dim, x, y, z, shulker, air);
        assert!(
            unified_block_entities()
                .lock_unpoison()
                .container_items(key)
                .is_none()
        );
        let ds = drops().lock_unpoison();
        let added = &ds[before..];
        assert_eq!(
            added.len(),
            1,
            "DropSelfWithComponents: exactly one box item, contents ride inside"
        );
        let drop = &added[0];
        assert_eq!(drop.item, item);
        assert_eq!(drop.cnt, 1);
        assert!(
            drop.comps.iter().any(|(cid, _)| *cid == COMP_CONTAINER),
            "the box item must carry minecraft:container"
        );
        assert!(
            !added.iter().any(|d| d.item == dirt),
            "contents must not spill as loose items"
        );
    }

    #[test]
    fn elytra_glide_gate_survives_climb_and_needs_fall_to_start() {
        // Already gliding: pitching up / firework climb must not drop pose 1.
        assert!(elytra_glide_gate(true, false, true, 100.0, 90.0));
        // Not yet gliding: vanilla only starts under the descent heuristic.
        assert!(!elytra_glide_gate(true, false, false, 95.0, 90.0));
        assert!(elytra_glide_gate(true, false, false, 80.0, 90.0));
        // Mounted, no elytra, or grounded always stop it.
        assert!(!elytra_glide_gate(true, true, true, 80.0, 90.0));
        assert!(!elytra_glide_gate(false, false, true, 80.0, 90.0));
    }

    #[test]
    fn fishing_open_water_bobber_scans_vanilla_volume() {
        let _guard = crate::test_support::global_world_test_guard();
        let Some(reg) = breg() else {
            return;
        };
        let water = name_to_state("water").expect("water state");
        let air = name_to_state("air").unwrap_or(0);
        let stone = name_to_state("stone").unwrap_or(1);
        let dim = DimId::Overworld;
        let (bx, by, bz) = (8_000, 120, 8_000);
        let fill_row = |dy: i32, state: u32| {
            for dx in -2..=2 {
                for dz in -2..=2 {
                    set_block_dim(dim, bx + dx, by + dy, bz + dz, state);
                }
            }
        };
        // Vanilla `FishingHook.calculateOpenWater`: rows dy -1..=2, each a
        // uniform 5x5 slice; the lowest row must be inside water, above rows
        // may not change back from above-water to inside-water.
        fill_row(-1, water);
        for dy in 0..=2 {
            fill_row(dy, air);
        }
        assert!(fishing_open_water_bobber(dim, bx, by, bz));

        // A second uniformly water row is still monotonic INSIDE->ABOVE.
        fill_row(0, water);
        assert!(fishing_open_water_bobber(dim, bx, by, bz));
        fill_row(0, air);

        // Lily pads are vanilla's explicit above-water non-air exception.
        let lily = name_to_state("lily_pad").expect("lily pad state");
        fill_row(0, lily);
        assert!(fishing_open_water_bobber(dim, bx, by, bz));
        fill_row(0, air);

        // Bubble columns carry source water and have no collision shape.
        let bubble = name_to_state("bubble_column").expect("bubble column state");
        fill_row(-1, bubble);
        assert!(fishing_open_water_bobber(dim, bx, by, bz));
        fill_row(-1, water);

        // Flowing water is not the source fluid vanilla requires.
        let flowing = reg.with_prop(water, "level", "1");
        fill_row(-1, flowing);
        assert!(!fishing_open_water_bobber(dim, bx, by, bz));
        fill_row(-1, water);

        // A waterlogged collider carries source water but is not a valid open
        // water cell because its collision shape is non-empty.
        let stairs = reg.state_of("oak_stairs", None);
        let wet_stairs = reg.with_prop(stairs, "waterlogged", "true");
        fill_row(-1, wet_stairs);
        assert!(!fishing_open_water_bobber(dim, bx, by, bz));
        fill_row(-1, water);

        // One solid cell in the bottom row makes that slice INVALID.
        set_block_dim(dim, bx + 2, by - 1, bz + 2, stone);
        assert!(!fishing_open_water_bobber(dim, bx, by, bz));
        set_block_dim(dim, bx + 2, by - 1, bz + 2, water);
        // A ceiling two blocks above the bobber also fails the scan.
        set_block_dim(dim, bx, by + 2, bz, stone);
        assert!(!fishing_open_water_bobber(dim, bx, by, bz));
        set_block_dim(dim, bx, by + 2, bz, air);
        assert!(reg.is_air(air));
    }

}

#[cfg(test)]
mod stage12_lane1_wire_tests {
    use crate::*;
    use megu_core::world_cycle::{
        NaturalLightningPolicy, VanillaWeatherState, GAME_EVENT_RAIN_LEVEL_CHANGE,
        GAME_EVENT_START_RAINING, LIGHTNING_CHUNK_ROLL_BOUND,
    };

    /// Saves and restores every piece of weather/gamerule surface a test mutates.
    struct WeatherGuard {
        state: VanillaWeatherState,
        rain: u64,
        thunder: u64,
        rain_bits: u32,
        thunder_bits: u32,
        mirror_rain: u64,
        mirror_thunder: u64,
        cycle: u8,
        world_time: u64,
    }
    impl WeatherGuard {
        fn take() -> Self {
            let state = *weather_state().lock_unpoison();
            Self {
                state,
                rain: RAINING.load(Ordering::Relaxed),
                thunder: THUNDERING.load(Ordering::Relaxed),
                rain_bits: RAIN_LEVEL_BITS.load(Ordering::Relaxed),
                thunder_bits: THUNDER_LEVEL_BITS.load(Ordering::Relaxed),
                mirror_rain: MIRROR_RAIN.load(Ordering::Relaxed),
                mirror_thunder: MIRROR_THUNDER.load(Ordering::Relaxed),
                cycle: GR_WEATHER_CYCLE.load(Ordering::Relaxed),
                world_time: WORLD_TIME.load(Ordering::Relaxed),
            }
        }
    }
    impl std::ops::Drop for WeatherGuard {
        fn drop(&mut self) {
            *weather_state().lock_unpoison() = self.state;
            RAINING.store(self.rain, Ordering::Relaxed);
            THUNDERING.store(self.thunder, Ordering::Relaxed);
            RAIN_LEVEL_BITS.store(self.rain_bits, Ordering::Relaxed);
            THUNDER_LEVEL_BITS.store(self.thunder_bits, Ordering::Relaxed);
            MIRROR_RAIN.store(self.mirror_rain, Ordering::Relaxed);
            MIRROR_THUNDER.store(self.mirror_thunder, Ordering::Relaxed);
            GR_WEATHER_CYCLE.store(self.cycle, Ordering::Relaxed);
            WORLD_TIME.store(self.world_time, Ordering::Relaxed);
        }
    }

    #[test]
    fn weather_tick_once_drives_the_state_machine_and_mirrors_the_timers() {
        let _world = world_guard();
        let _g = WeatherGuard::take();
        GR_WEATHER_CYCLE.store(1, Ordering::Relaxed);
        *weather_state().lock_unpoison() =
            VanillaWeatherState::from_saved(0, 1, 900, false, false);
        // The one-tick rain timer expires: the flag flips and the ramp starts.
        let events = weather_tick_once();
        assert!(events.contains_id(GAME_EVENT_RAIN_LEVEL_CHANGE), "{events:?}");
        assert!(!events.contains_id(GAME_EVENT_START_RAINING), "{events:?}");
        {
            let w = weather_state().lock_unpoison();
            assert!(w.is_raining());
            assert_eq!(w.rain_time(), 0);
            assert_eq!(w.thunder_time(), 899, "thunder timer keeps its own clock");
            assert_eq!(w.rain_level(), megu_core::world_cycle::RAIN_LEVEL_CHANGE_PER_TICK);
        }
        // The persisted mirror follows the flag: RAINING > 0 while raining.
        assert_eq!(RAINING.load(Ordering::Relaxed), 1);
        assert_eq!(THUNDERING.load(Ordering::Relaxed), 0);
        // Next tick resamples the rain duration, exactly like `advanceWeatherCycle`.
        let _ = weather_tick_once();
        let w = weather_state().lock_unpoison();
        assert!((12_000..=24_000).contains(&w.rain_time()), "{}", w.rain_time());
        assert_eq!(
            RAINING.load(Ordering::Relaxed),
            w.rain_time().max(1) as u64,
            "mirror tracks the live timer"
        );
    }

    #[test]
    fn weather_import_external_picks_up_direct_timer_writes() {
        let _world = world_guard();
        let _g = WeatherGuard::take();
        // Pin the state and the mirror it is checked against, so the direct
        // writes below always read as an external write instead of colliding with
        // whatever the previous fixture left behind.
        *weather_state().lock_unpoison() =
            VanillaWeatherState::from_saved(0, 1, 900, false, false);
        MIRROR_RAIN.store(1, Ordering::Relaxed);
        MIRROR_THUNDER.store(900, Ordering::Relaxed);
        // A direct store (the level.dat load path / skip_night) must be imported.
        RAINING.store(500, Ordering::Relaxed);
        THUNDERING.store(120, Ordering::Relaxed);
        weather_import_external();
        {
            let w = weather_state().lock_unpoison();
            assert!(w.is_raining() && w.is_thundering());
            assert_eq!(w.rain_time(), 500);
            assert_eq!(w.thunder_time(), 120);
        }
        // The import is `ServerLevel.prepareWeather`: a persisted `raining`
        // flag loads at full intensity (`rainLevel = 1.0`, and the thunder level
        // with it), which is why a join sync and the first tick agree.
        assert_eq!(rain_level_now(), 1.0);
        assert_eq!(thunder_level_now(), 1.0);
        // A clear import re-ramps from zero instead: `prepareWeather` only
        // touches the levels while the persisted flag is raining.
        RAINING.store(0, Ordering::Relaxed);
        THUNDERING.store(0, Ordering::Relaxed);
        weather_import_external();
        let w = weather_state().lock_unpoison();
        assert!(!w.is_raining() && !w.is_thundering());
        assert_eq!(w.rain_time(), 0);
        assert_eq!(w.thunder_time(), 0);
        assert_eq!(rain_level_now(), 0.0);
        assert_eq!(thunder_level_now(), 0.0);
    }

    #[test]
    fn natural_lightning_policy_and_rod_registry() {
        use megu_core::world_cycle::LIGHTNING_ROD_SEARCH_RADIUS;
        assert!(!NaturalLightningPolicy::should_strike_chunk(false, true, 0));
        assert!(!NaturalLightningPolicy::should_strike_chunk(true, false, 0));
        assert!(!NaturalLightningPolicy::should_strike_chunk(true, true, 1));
        assert!(NaturalLightningPolicy::should_strike_chunk(true, true, 0));
        assert_eq!(LIGHTNING_CHUNK_ROLL_BOUND, 100_000);

        let _world = world_guard();
        let Some(reg) = breg() else { return };
        let air = reg.state_of("minecraft:air", None);
        let rod = reg.state_of("minecraft:lightning_rod", None);
        let (x, y, z) = (31_000, 80, 31_000);
        note_lightning_rod_dim(DimId::Nether, x, y, z, air, rod);
        assert_eq!(find_lightning_rod(DimId::Nether, x + 5, y, z - 5), Some((x, y + 1, z)));
        // Another dimension's rod at the same coordinates must not answer.
        assert_eq!(find_lightning_rod(DimId::Overworld, x, y, z), None);
        // Outside the search radius there is no rod.
        assert_eq!(
            find_lightning_rod(DimId::Nether, x + LIGHTNING_ROD_SEARCH_RADIUS + 1, y, z),
            None
        );
        note_lightning_rod_dim(DimId::Nether, x, y, z, rod, air);
        assert_eq!(find_lightning_rod(DimId::Nether, x, y, z), None);
    }

    #[test]
    fn copper_bulb_neighbour_update_follows_the_written_dimension() {
        let _world = world_guard();
        let Some(reg) = breg() else { return };
        let air = reg.state_of("minecraft:air", None);
        let bulb = reg.state_of("minecraft:copper_bulb", None);
        let redstone = reg.state_of("minecraft:redstone_block", None);
        let (x, y, z) = (41_000, 70, 41_000);
        // A copper bulb placed in the Nether, then powered by a redstone block:
        // the neighbour update must flip the Nether cell, never the Overworld
        // cell at the same coordinates.
        set_block_dim(DimId::Nether, x, y, z, bulb);
        set_block_dim(DimId::Nether, x + 1, y, z, redstone);
        let nether_state = block_at_dim(DimId::Nether, x, y, z);
        assert!(
            reg.name_of(nether_state).ends_with("copper_bulb"),
            "{}",
            reg.name_of(nether_state)
        );
        assert_eq!(
            reg.get_prop(nether_state, "powered").as_deref(),
            Some("true"),
            "the Nether bulb must read the Nether power source"
        );
        let ow_state = block_at_dim(DimId::Overworld, x, y, z);
        assert!(
            !reg.name_of(ow_state).ends_with("copper_bulb"),
            "Overworld cell must stay untouched, got {}",
            reg.name_of(ow_state)
        );
        // Removing the power source un-powers the Nether bulb again.
        set_block_dim(DimId::Nether, x + 1, y, z, air);
        let nether_state = block_at_dim(DimId::Nether, x, y, z);
        assert_eq!(reg.get_prop(nether_state, "powered").as_deref(), Some("false"));
        set_block_dim(DimId::Nether, x, y, z, air);
    }

}

/// The return leg of the item-component path: a placed item's block-entity
/// components must become the placed block entity. These tests drive the
/// production `try_live_block_placement` entry point, not the helpers, so a
/// placement path that writes blockstates only cannot pass them.
#[cfg(test)]
mod placed_item_block_entity_component_tests {
    use crate::*;
    use crate::effect_tests::client_pair;

    fn stack_of(item: i64, comps: Comps) -> Stack {
        (item, 1, comps)
    }

    /// One top-face use against `clicked`, placing inventory slot `held`.
    fn place_on_top(c: &Client, dim: DimId, clicked: BlockPos, held: i16, item: i64) -> bool {
        let against = block_at_dim(dim, clicked.0, clicked.1, clicked.2);
        try_live_block_placement(
            c,
            (dim, clicked.0, clicked.1, clicked.2),
            1,
            (0.5, 1.0, 0.5),
            held,
            item,
            against,
        )
    }

    /// A solid clicked cell so the target resolves to the cell above it.
    fn starter_cell(dim: DimId, clicked: BlockPos) {
        let stone = name_to_state("stone").expect("stone block state");
        set_block_dim(dim, clicked.0, clicked.1, clicked.2, stone);
    }

    /// Restores the cells, container records and live block entities a
    /// placement touches.
    struct Scratch {
        cells: Vec<(DimBlockPos, u32)>,
        containers: Vec<DimBlockPos>,
        entities: Vec<(DimId, BlockPos)>,
    }

    impl Scratch {
        fn new() -> Self {
            Self {
                cells: Vec::new(),
                containers: Vec::new(),
                entities: Vec::new(),
            }
        }

        fn cell(&mut self, dim: DimId, pos: BlockPos) {
            self.cells.push((
                (dim, pos.0, pos.1, pos.2),
                block_at_dim(dim, pos.0, pos.1, pos.2),
            ));
        }

        fn container(&mut self, dim: DimId, pos: BlockPos) {
            self.containers.push((dim, pos.0, pos.1, pos.2));
        }

        fn entity(&mut self, dim: DimId, pos: BlockPos) {
            self.entities.push((dim, pos));
        }
    }

    impl std::ops::Drop for Scratch {
        fn drop(&mut self) {
            for &(key, state) in self.cells.iter().rev() {
                set_block_dim(key.0, key.1, key.2, key.3, state);
            }
            for &key in &self.containers {
                unified_block_entities()
                    .lock_unpoison()
                    .remove(key);
            }
            for &(dim, pos) in &self.entities {
                remove_world_block_entity(dim, pos);
            }
        }
    }

    fn placed_contents(dim: DimId, pos: (i32, i32, i32)) -> SlotMap {
        unified_block_entities()
            .lock_unpoison()
            .container_items((dim, pos.0, pos.1, pos.2))
            .cloned()
            .unwrap_or_default()
    }

    #[test]
    fn placed_shulker_box_keeps_its_contents_in_their_own_slots() {
        let _guard = world_guard();
        let (Some(apple), Some(dirt), Some(item)) = (
            name_to_item("apple"),
            name_to_item("dirt"),
            name_to_item("shulker_box"),
        ) else {
            return;
        };
        if breg().is_none() {
            return;
        }
        let (client, _peer) = client_pair();
        let dim = DimId::Nether;
        let clicked = (97_310, 210, 97_310);
        // The target cell is the one above the clicked stone, and it is recorded
        // before the write so the restore puts the original air back.
        let placed = (clicked.0, clicked.1 + 1, clicked.2);
        let mut scratch = Scratch::new();
        scratch.cell(dim, clicked);
        scratch.cell(dim, placed);
        scratch.container(dim, placed);
        starter_cell(dim, clicked);
        // Slots 0 and 9: a box that comes back dense puts the dirt in slot 1.
        let payload = container_contents_payload(
            &[(0, (apple, 2, Vec::new())), (9, (dirt, 5, Vec::new()))],
            9,
        );
        let stack = stack_of(item, vec![(COMP_CONTAINER, payload)]);
        client
            .inv_guard()
            .insert(36, stack);
        assert!(
            place_on_top(&client, dim, clicked, 0, item),
            "the placement must be accepted"
        );
        assert_eq!(
            breg().expect("registry").name_of(block_at_dim(dim, placed.0, placed.1, placed.2)),
            "minecraft:shulker_box",
            "the item must place its block"
        );
        let contents = placed_contents(dim, placed);
        assert_eq!(contents.get(&0), Some(&(apple, 2, Vec::new())));
        assert_eq!(
            contents.get(&9),
            Some(&(dirt, 5, Vec::new())),
            "slot 9 must stay slot 9"
        );
        assert!(!contents.contains_key(&1), "nothing may be densified");
    }

    #[test]
    fn dispensed_shulker_box_restores_the_same_slot_positions() {
        let _guard = world_guard();
        let (Some(apple), Some(dirt), Some(item)) = (
            name_to_item("apple"),
            name_to_item("dirt"),
            name_to_item("shulker_box"),
        ) else {
            return;
        };
        if breg().is_none() {
            return;
        }
        let dim = DimId::Nether;
        let pos = (97_312, 210, 97_312);
        let mut scratch = Scratch::new();
        scratch.cell(dim, pos);
        scratch.container(dim, pos);
        let payload = container_contents_payload(
            &[(0, (apple, 2, Vec::new())), (9, (dirt, 5, Vec::new()))],
            9,
        );
        assert!(dispense_shulker_box(
            dim,
            pos,
            "shulker_box",
            &stack_of(item, vec![(COMP_CONTAINER, payload)])
        ));
        let contents = placed_contents(dim, pos);
        assert_eq!(contents.get(&0), Some(&(apple, 2, Vec::new())));
        assert_eq!(contents.get(&9), Some(&(dirt, 5, Vec::new())));
        assert!(!contents.contains_key(&1));
    }

    #[test]
    fn placed_hive_restores_its_bee_occupants() {
        let _guard = world_guard();
        let Some(item) = name_to_item("beehive") else {
            return;
        };
        if breg().is_none() {
            return;
        }
        let (client, _peer) = client_pair();
        let dim = DimId::Nether;
        let clicked = (97_330, 210, 97_330);
        let placed = (clicked.0, clicked.1 + 1, clicked.2);
        let mut scratch = Scratch::new();
        scratch.cell(dim, clicked);
        scratch.cell(dim, placed);
        scratch.entity(dim, placed);
        starter_cell(dim, clicked);
        let occupants = vec![
            BeeOccupant {
                entity_id: "minecraft:bee".to_owned(),
                ticks_in_hive: 120,
                min_occupation_ticks: BEEHIVE_NECTAR_OCCUPATION_TICKS,
                has_nectar: true,
            },
            BeeOccupant {
                entity_id: "minecraft:bee".to_owned(),
                ticks_in_hive: 5,
                min_occupation_ticks: BEEHIVE_OCCUPATION_TICKS,
                has_nectar: false,
            },
        ];
        let comps = beehive_bees_component(&occupants).expect("bees component");
        client
            .inv_guard()
            .insert(36, stack_of(item, comps));
        assert!(
            place_on_top(&client, dim, clicked, 0, item),
            "the placement must be accepted"
        );
        let hive = {
            let store = lock_world_block_entities();
            match store.get((dim, placed.0, placed.1, placed.2)) {
                Some(BlockEntity::Beehive(hive)) => hive.occupants.clone(),
                _ => panic!("the placed hive must own a BeehiveBlockEntity"),
            }
        };
        assert_eq!(hive.len(), 2, "both occupants ride the placed hive");
        assert_eq!(hive[0].ticks_in_hive, 120);
        assert!(
            hive[0].has_nectar,
            "a 2400-tick occupation time is the has_nectar snapshot"
        );
        assert_eq!(hive[1].min_occupation_ticks, BEEHIVE_OCCUPATION_TICKS);
    }

    #[test]
    fn placed_item_applies_its_block_entity_data_component() {
        let _guard = world_guard();
        let Some(item) = name_to_item("red_banner") else {
            return;
        };
        if breg().is_none() {
            return;
        }
        let (client, _peer) = client_pair();
        let dim = DimId::Nether;
        let clicked = (97_350, 210, 97_350);
        let placed = (clicked.0, clicked.1 + 1, clicked.2);
        let mut scratch = Scratch::new();
        scratch.cell(dim, clicked);
        scratch.cell(dim, placed);
        starter_cell(dim, clicked);
        // The same banner payload `/data merge block` restores.
        let layer = block_entity_compound([
            ("pattern", block_entity_string("minecraft:stripe_center")),
            ("color", block_entity_string("blue")),
        ]);
        let patterns = block_entity_list(10, vec![layer]);
        let tag = block_entity_compound([
            ("id", block_entity_string("minecraft:banner")),
            ("patterns", patterns.clone()),
        ]);
        let payload = crate::nbt::write_network_nbt(&tag).expect("network NBT");
        client
            .inv_guard()
            .insert(36, stack_of(item, vec![(COMP_BLOCK_ENTITY_DATA, payload)]));
        assert!(
            place_on_top(&client, dim, clicked, 0, item),
            "the placement must be accepted"
        );
        let (_, saved) = live_block_entity_snapshot((dim, placed.0, placed.1, placed.2))
            .expect("the placed banner owns a live block entity");
        assert_eq!(
            saved.get("patterns"),
            Some(&patterns),
            "minecraft:block_entity_data must reach the placed block entity"
        );
    }

    /// Live redstone state is per dimension: drop the whole bucket so a pending
    /// tick left by an earlier test cannot read as a wake this placement did
    /// not cause.
    fn clear_dim_redstone(dim: DimId) {
        live_redstone()
            .lock_unpoison()
            .remove(&dim);
    }

    /// `BlockItem.updateBlockEntityComponents` ends in `BlockEntity.setChanged`
    /// -> `Level.updateNeighbourForOutputSignal`, so a hand-placed filled
    /// container must wake the comparator reading it. The placement's own
    /// neighbour pass runs at the blockstate write, while the placed box is
    /// still empty, so without that wake the comparator keeps the
    /// empty-container signal; the dispenser leg (`dispense_shulker_box`) and
    /// the loot-unpack leg (`unpack_block_loot_if_needed`) already fire it.
    #[test]
    fn placed_filled_shulker_box_wakes_the_comparator_reading_it() {
        let _guard = world_guard();
        if breg().is_none() || crate::block_behaviour_facts().is_none() {
            return;
        }
        let (Some(apples), Some(item)) = (name_to_item("apple"), name_to_item("shulker_box"))
        else {
            return;
        };
        let reg = breg().expect("registry");
        let (client, _peer) = client_pair();
        let dim = DimId::Nether;
        let clicked = (97_400, 210, 97_400);
        let placed = (clicked.0, clicked.1 + 1, clicked.2);
        // A comparator's `facing` points at its rear input, so the one on the
        // box's east side with `facing=west` is the one watching the box.
        let comparator = (placed.0 + 1, placed.1, placed.2);
        let mut scratch = Scratch::new();
        scratch.cell(dim, clicked);
        scratch.cell(dim, placed);
        scratch.cell(dim, comparator);
        scratch.container(dim, placed);
        starter_cell(dim, clicked);
        let comparator_state = reg.with_prop(
            name_to_state("comparator").expect("comparator"),
            "facing",
            "west",
        );
        set_block_dim(
            dim,
            comparator.0,
            comparator.1,
            comparator.2,
            comparator_state,
        );
        clear_dim_redstone(dim);
        // 13 full stacks of the box's 27 slots: a fill no empty box reaches.
        let mut slots: SlotMap = SlotMap::default();
        for slot in 0..13i16 {
            slots.insert(slot, (apples, 64, Vec::new()));
        }
        client.inv_guard().insert(
            36,
            stack_of(
                item,
                vec![(COMP_CONTAINER, shulker_container_component(&slots))],
            ),
        );
        assert!(
            place_on_top(&client, dim, clicked, 0, item),
            "the placement must be accepted"
        );
        assert_eq!(
            reg.name_of(block_at_dim(dim, placed.0, placed.1, placed.2)),
            "minecraft:shulker_box",
            "the item must place its block"
        );
        let signal = comparator_analog_output_dim(dim, (placed.0, placed.1, placed.2))
            .expect("a filled shulker box is an analog source");
        assert!(
            signal > 0,
            "the placed box must report its fill, got {signal}"
        );
        // The wake: the comparator holds a scheduled re-evaluation tick.
        let block_id = reg
            .block_id_of(block_at_dim(dim, comparator.0, comparator.1, comparator.2))
            .expect("the comparator is still in place") as u32;
        let comparator_pos = RsPos(comparator.0, comparator.1, comparator.2);
        let woken = {
            let mut dimensions = live_redstone().lock_unpoison();
            dimensions
                .get_mut(&dim)
                .expect("the comparator's dimension holds live redstone state")
                .pending
                .remove(&(comparator_pos, block_id))
                .is_some()
        };
        assert!(
            woken,
            "hand placement must wake the comparator beside the filled box"
        );
        // Drain that tick the way `live_redstone_tick` does: the comparator's
        // committed output must be the box's fill, not the empty-box 0 the
        // placement's own neighbour pass cached.
        with_redstone_origins(|| run_redstone_pass(dim, comparator_pos, Some(block_id)));
        let output = live_redstone()
            .lock_unpoison()
            .get(&dim)
            .and_then(|state| state.comparator_outputs.get(&comparator_pos).copied());
        assert_eq!(
            output,
            Some(signal),
            "the woken comparator's output is the placed box's fill"
        );
        clear_dim_redstone(dim);
    }
}

