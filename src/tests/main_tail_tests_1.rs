// SPDX-License-Identifier: LGPL-3.0-or-later
/// The live movement half: `tick_environment_xp_orbs` must move a hot orb through
/// the real block view and leave a cold one where it is, and `XpOrbTerrain` must
/// answer the vanilla collision the orb's `Entity.move` asks for.
#[cfg(test)]
mod xp_orb_motion_tests {
    use crate::*;

    /// A feet height above every generated surface and every other world
    /// fixture, in the chunk this test marks hot itself, so the fall has nothing
    /// to land on inside one tick.
    const ORB_Y: f64 = 300.0;

    #[test]
    fn the_orb_tick_falls_a_hot_orb_and_leaves_a_cold_one_frozen() {
        let _guard = world_guard();
        let old_xps = std::mem::take(&mut *xps().lock_unpoison());
        let old_model =
            std::mem::take(&mut *xp_orb_model());
        let (old_hot, old_warm) = test_region();
        // The first orb's chunk is hot; the second one is a chunk away and cold.
        set_test_region(HashSet::from([(0, 0)]), HashSet::new());
        for (eid, x) in [(91_001, 0.5), (91_002, 16.5)] {
            xps().lock_unpoison().push(Xp {
                eid,
                x,
                y: ORB_Y,
                z: 0.5,
                val: 1,
                age: 0,
            });
        }
        {
            let region = region_guard();
            tick_environment_xp_orbs(&region);
        }
        let ys: Vec<(i32, f64)> = xps()
            .lock_unpoison()
            .iter()
            .map(|row| (row.eid, row.y))
            .collect();
        *xps().lock_unpoison() = old_xps;
        *xp_orb_model() = old_model;
        set_test_region(old_hot, old_warm);
        let hot = ys.iter().find(|(eid, _)| *eid == 91_001).map(|(_, y)| *y);
        let cold = ys.iter().find(|(eid, _)| *eid == 91_002).map(|(_, y)| *y);
        assert_eq!(
            hot,
            Some(ORB_Y - xp_orbs::ORB_GRAVITY),
            "one tick of vanilla gravity must reach the row store the wire reads"
        );
        assert_eq!(cold, Some(ORB_Y), "an unloaded orb must not tick");
    }

    /// `XpOrbTerrain`'s `Entity.move` arm: a falling `0.5` by `0.5` orb stops on the
    /// block's top face, reports `onGround`, and rests on the cell
    /// `getOnPos(0.999999f)` names.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn the_production_terrain_lands_an_orb_on_a_placed_block() {
        // The trait is imported by its only user, not at module scope: a
        // checkout without the block registry compiles this test out, and the
        // module-scope import was then an unused import there.
        use crate::xp_orbs::OrbTerrain as _;
        let _guard = world_guard();
        let dim = DimId::Overworld;
        let (x, y, z) = (-701, 70, -701);
        let previous = block_at_dim(dim, x, y, z);
        let stone = name_to_state("stone").expect("the block registry is mounted");
        set_block_dim(dim, x, y, z, stone);
        let mut terrain = XpOrbTerrain { dim };
        let floor_top = f64::from(y + 1);
        let mut pos = [f64::from(x) + 0.5, floor_top + 4.0, f64::from(z) + 0.5];
        let blocked_in_the_air = terrain.box_blocked(pos);
        let mut landed = None;
        for _ in 0..8 {
            let step = terrain.move_self(pos, [0.0, -1.5, 0.0]);
            pos = step.pos;
            if step.on_ground {
                landed = Some(pos[1]);
                break;
            }
        }
        let cell = xp_orbs::friction_cell(pos);
        let blocked_at_rest = terrain.box_blocked(pos);
        set_block_dim(dim, x, y, z, previous);
        assert!(!blocked_in_the_air, "four blocks of air are not a block");
        assert_eq!(
            landed,
            Some(floor_top),
            "the slab's top face stops the fall"
        );
        assert_eq!(cell, [x, y, z], "the friction cell is the supporting block");
        assert!(!blocked_at_rest, "an orb on the slab is not inside a block");
    }
}

#[cfg(test)]
pub(crate) mod sky_tower_parity_tests {
    use crate::*;

    struct SkyFixture {
        world: HashMap<DimChunkKey, HashMap<u32, u32>>,
        unified: BlockEntityStore,
        entity_containers: HashMap<EntityContainerKey, SlotMap>,
        drops: Vec<Drop>,
        drop_dims: EntityIntMap<DimId>,
        mobs: MobStore,
        clients: ClientStore,
        arrows: Vec<Arrow>,
        entity_dims: EntityIntMap<DimId>,
        generated: generated_content::Content,
        region: RegionSets,
        tick: u64,
    }

    impl SkyFixture {
        fn take() -> Self {
            *world_surface_cache().lock_unpoison() =
                WorldSurfaceCache::default();
            Self {
                world: world().take_all(),
                unified: std::mem::take(&mut *unified_block_entities().lock_unpoison()),
                entity_containers: std::mem::take(&mut *entity_containers().lock_unpoison()),
                drops: std::mem::take(&mut *drops().lock_unpoison()),
                drop_dims: std::mem::take(
                    &mut *drop_dims().lock_unpoison(),
                ),
                mobs: std::mem::take(&mut *mobs().lock_unpoison()),
                clients: std::mem::take(&mut *clients().lock_unpoison()),
                arrows: std::mem::take(&mut *arrows().lock_unpoison()),
                entity_dims: std::mem::take(
                    &mut *entity_dims().write_unpoison(),
                ),
                generated: std::mem::take(
                    &mut *generated_content().lock_unpoison(),
                ),
                region: test_region(),
                tick: TICK_IDX.load(Ordering::Relaxed),
            }
        }
    }

    impl std::ops::Drop for SkyFixture {
        fn drop(&mut self) {
            world().restore_all(std::mem::take(&mut self.world));
            *unified_block_entities().lock_unpoison() = std::mem::take(&mut self.unified);
            *entity_containers().lock_unpoison() = std::mem::take(&mut self.entity_containers);
            *drops().lock_unpoison() = std::mem::take(&mut self.drops);
            *drop_dims().lock_unpoison() =
                std::mem::take(&mut self.drop_dims);
            *mobs().lock_unpoison() = std::mem::take(&mut self.mobs);
            *clients().lock_unpoison() =
                std::mem::take(&mut self.clients);
            *arrows().lock_unpoison() = std::mem::take(&mut self.arrows);
            *entity_dims().write_unpoison() =
                std::mem::take(&mut self.entity_dims);
            *generated_content().lock_unpoison() =
                std::mem::take(&mut self.generated);
            set_test_region(self.region.0.clone(), self.region.1.clone());
            TICK_IDX.store(self.tick, Ordering::Relaxed);
            mob_fall_distances()
                .clear();
            *world_surface_cache().lock_unpoison() =
                WorldSurfaceCache::default();
        }
    }

    #[cfg(megu_vanilla_data)]
    fn sky_mob_in_dim(
        dim: DimId,
        eid: i32,
        etype: i64,
        x: f64,
        y: f64,
        z: f64,
        hp: f32,
    ) -> Arc<Mob> {
        let mut uuid = [0u8; 16];
        uuid[..4].copy_from_slice(&eid.to_be_bytes());
        Arc::new(Mob {
            dim,
            eid,
            uuid,
            etype,
            pos: Mutex::new((x, y, z, 0.0, 0.0)),
            hp: Mutex::new(hp),
            hurt: Mutex::new(MobHurt { last_hit: Instant::now() - Duration::from_secs(10), hurt_at: Instant::now() - Duration::from_secs(10), last_hurt_tick: None }),
            vel: Mutex::new([0.0; 3]),
            fuse: std::sync::atomic::AtomicI32::new(0),
            fire_ticks: std::sync::atomic::AtomicI32::new(0),
            love: std::sync::atomic::AtomicI32::new(0),
            air: std::sync::atomic::AtomicI32::new(server_ticks(AIR_SUPPLY_GT) as i32),
        })
    }

    #[cfg(megu_vanilla_data)]
    fn sky_mob(eid: i32, etype: i64, x: f64, y: f64, z: f64, hp: f32) -> Arc<Mob> {
        sky_mob_in_dim(DimId::Overworld, eid, etype, x, y, z, hp)
    }

    #[cfg(megu_vanilla_data)]
    fn test_stone_state() -> u32 {
        breg().map_or_else(
            || name_to_state("stone").expect("stone state"),
            |reg| reg.state_of("minecraft:stone", None),
        )
    }

    #[cfg(megu_vanilla_data)]
    fn test_water_state() -> u32 {
        breg().map_or_else(
            || name_to_state("water").expect("water state"),
            |reg| reg.with_prop(reg.state_of("minecraft:water", None), "level", "0"),
        )
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn world_surface_sky_platform_is_live_and_invalidates() {
        let _guard = world_guard();
        let _fixture = SkyFixture::take();
        let stone = test_stone_state();
        let before = world_surface_dim(DimId::Overworld, 0, 0);
        assert!(before < 195, "fixture column must start below the platform");
        set_block(0, 195, 0, stone);
        assert_eq!(world_surface_dim(DimId::Overworld, 0, 0), 195);
        assert_eq!(
            (world_surface_dim(DimId::Overworld, 0, 0) + 1)
                .min(DimId::Overworld.min_y() + DimId::Overworld.height() - 1),
            196,
            "the natural-spawner top must reach the first dark cell above the platform"
        );
        set_block(0, 195, 0, 0);
        assert_eq!(world_surface_dim(DimId::Overworld, 0, 0), before);
    }

    #[test]
    fn dispenser_bucket_places_and_scoops_water_cycle() {
        let _guard = world_guard();
        let _fixture = SkyFixture::take();
        let Some(reg) = breg() else {
            return;
        };
        let dispenser = reg.with_prop(
            reg.with_prop(reg.state_of("minecraft:dispenser", None), "facing", "east"),
            "triggered",
            "true",
        );
        let water = reg.with_prop(reg.state_of("minecraft:water", None), "level", "0");
        // `live_dispense_dim` reads the dispenser's facing from the world block,
        // so the block itself must be placed, not just its inventory.
        set_block_dim(DimId::Overworld, 10, 70, 0, dispenser);
        let key = (DimId::Overworld, 10, 70, 0);
        let water_bucket = name_to_item("water_bucket").expect("water bucket item");
        let empty_bucket = name_to_item("bucket").expect("empty bucket item");
        unified_block_entities()
            .lock_unpoison()
            .insert_container_items(key, SlotMap::from_iter([(0i16, (water_bucket, 1, Vec::new()))]));
        fire_dispenser_dim(DimId::Overworld, 10, 70, 0, dispenser);
        assert_eq!(block_at(11, 70, 0), water);
        assert_eq!(
            unified_block_entities().lock_unpoison().container_items(key).and_then(|m| m.get(&0)).map(|s| s.0),
            Some(empty_bucket)
        );
        fire_dispenser_dim(DimId::Overworld, 10, 70, 0, dispenser);
        assert_eq!(block_at(11, 70, 0), 0);
        assert_eq!(
            unified_block_entities().lock_unpoison().container_items(key).and_then(|m| m.get(&0)).map(|s| s.0),
            Some(water_bucket)
        );
    }

    #[cfg(megu_vanilla_data)]
    pub(crate) fn mob_snap_y(m: &Arc<Mob>, mp: &mut (f64, f64, f64, f32, f32)) -> Option<((i32, i32, i32), f32)> {
        let dim = m.dim;
        let min_y = dim.min_y();
        if mob_has_support_dim(dim, m.etype, mp.0, mp.1, mp.2)
            || mob_in_water_dim(dim, m.etype, mp.0, mp.1, mp.2)
            || mob_in_lava_dim(dim, m.etype, mp.0, mp.1, mp.2)
        {
            mob_reset_fall_distance(m.eid);
            return None;
        }
        let (land_x, land_z) = (mp.0.floor() as i32, mp.2.floor() as i32);
        let mut sy = world_surface_dim(dim, land_x, land_z) as f64 + 1.0;
        if sy > mp.1 + 1.2 {
            let mut by = mp.1.floor() as i32 - 1;
            let mut found_support = false;
            while by >= min_y {
                if !mob_passable(block_at_dim(dim, land_x, by, land_z)) {
                    sy = by as f64 + 1.0;
                    found_support = true;
                    break;
                }
                by -= 1;
            }
            if !found_support {
                return None;
            }
        }
        let mut landed_in_water = false;
        while sy > min_y as f64 {
            let below = block_at_dim(dim, land_x, sy as i32 - 1, land_z);
            if !fluid_blocks_motion(below)
                && entity_fluid_state_of(below).is_some_and(|fs| fs.kind == EntityFluidKind::Water)
            {
                landed_in_water = true;
                sy -= 1.0;
            } else {
                break;
            }
        }
        if (4286..=4293).contains(&block_at_dim(dim, land_x, sy as i32 - 1, land_z)) {
            sy -= 1.0 / 16.0;
        }
        if !mob_cell_solid_dim(dim, mp.0, mp.1, mp.2) || sy - mp.1 <= 1.2 {
            let (fx, fz) = (land_x, land_z);
            let mut yy = mp.1.floor() as i32 + 1;
            while yy < sy.floor() as i32 {
                if !mob_passable(block_at_dim(dim, fx, yy, fz)) {
                    return None;
                }
                yy += 1;
            }
            landed_in_water |= mob_in_water_dim(dim, m.etype, mp.0, sy, mp.2);
            let mut reset_in_path = landed_in_water;
            if !reset_in_path {
                let scan_top = mp.1.floor() as i32;
                let scan_bottom = (sy.floor() as i32).max(min_y);
                let mut yy = scan_bottom;
                while yy <= scan_top {
                    if mob_block_resets_fall_distance(block_at_dim(dim, fx, yy, fz)) {
                        reset_in_path = true;
                        break;
                    }
                    yy += 1;
                }
            }
            let resets_fall = landed_in_water || reset_in_path;
            let landing = (!resets_fall).then_some((
                (land_x, (sy - 0.2).floor() as i32, land_z),
                (mp.1 - sy) as f32,
            ));
            let descent = (mp.1 - sy) as f32;
            if !resets_fall && descent > 0.0 {
                mob_fall_distances()
                    .entry(m.eid)
                    .and_modify(|dist| *dist += descent)
                    .or_insert(descent);
            }
            mob_apply_fall_landing(m, m.dim, mp.0, sy, mp.2, descent, resets_fall);
            mp.1 = sy;
            return landing;
        }
        None
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn mob_fall_twenty_two_softens_twenty_four_kills_and_immunities() {
        let _guard = world_guard();
        let _fixture = SkyFixture::take();
        let stone = test_stone_state();
        for x in 20..27 {
            set_block(x, 199, 20, stone);
            set_block(x, 225, 20, stone);
        }
        let zombie = sky_mob(121001, 124, 20.5, 222.0, 20.5, 20.0);
        {
            let mut pos = zombie.pos.lock_unpoison();
            mob_snap_y(&zombie, &mut pos);
        }
        assert_eq!(*zombie.hp.lock_unpoison(), 1.0);

        let dying = sky_mob(121002, 124, 21.5, 224.0, 20.5, 20.0);
        mobs().lock_unpoison().push(dying.clone());
        let (dx, dy, dz) = {
            let mut pos = dying.pos.lock_unpoison();
            mob_snap_y(&dying, &mut pos);
            (pos.0, pos.1, pos.2)
        };
        assert!(
            *dying.hp.lock_unpoison() <= 0.0,
            "a lethal landing must drop HP to <= 0 while deferring mob_env_die outside m.pos lock"
        );
        mob_env_die(dying.eid, dying.etype, dx, dy, dz, dying.fire_ticks.get() > 0);
        assert!(
            !mobs().lock_unpoison().contains_eid(dying.eid),
            "deferred environmental death outside m.pos lock must remove the mob"
        );

        for (eid, etype) in [(121003, 57), (121004, 19)] {
            let immune = sky_mob(eid, etype, 22.5 + f64::from(eid - 121003), 224.0, 20.5, 20.0);
            {
                let mut pos = immune.pos.lock_unpoison();
                mob_snap_y(&immune, &mut pos);
            }
            assert_eq!(*immune.hp.lock_unpoison(), 20.0);
        }

        let water = test_water_state();
        set_block(26, 200, 20, water);
        let wet = sky_mob(121005, 124, 26.5, 222.0, 20.5, 20.0);
        {
            let mut pos = wet.pos.lock_unpoison();
            mob_snap_y(&wet, &mut pos);
        }
        assert_eq!(*wet.hp.lock_unpoison(), 20.0);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn hopper_minecart_sucks_through_full_block_and_respects_activator_disable() {
        let _guard = world_guard();
        let _fixture = SkyFixture::take();
        let stone = test_stone_state();
        let item = name_to_item("rotten_flesh").expect("rotten flesh item");
        set_block(30, 65, 30, stone);
        let pos = [30.5, 64.0625, 30.5];
        let uuid = [77u8; 16];
        let deid = 122001;
        drops().lock_unpoison().push(Drop {
            eid: deid,
            x: 30.5,
            y: 66.0,
            z: 30.5,
            item,
            cnt: 3,
            comps: Vec::new(),
            age: 100,
            target: None,
            thrower: None,
        });
        drop_dims()
            .lock_unpoison()
            .insert(deid, DimId::Overworld);
        assert!(hopper_minecart_suck(DimId::Overworld, uuid, pos));
        let key = EntityContainerKey::Cart(uuid);
        assert_eq!(
            entity_containers().lock_unpoison().get(&key).and_then(|m| m.get(&0)).map(|s| (s.0, s.1)),
            Some((item, 3))
        );
        assert!(drops().lock_unpoison().is_empty());

        let Some(reg) = breg() else {
            return;
        };
        let rail = reg.with_prop(
            reg.with_prop(reg.state_of("minecraft:activator_rail", None), "powered", "true"),
            "shape",
            "north_south",
        );
        set_block(30, 63, 30, reg.state_of("minecraft:redstone_block", None));
        set_block(30, 64, 30, rail);
        let uuid2 = [78u8; 16];
        let deid2 = 122002;
        drops().lock_unpoison().push(Drop {
            eid: deid2,
            x: 30.5,
            y: 66.0,
            z: 30.5,
            item,
            cnt: 1,
            comps: Vec::new(),
            age: 100,
            target: None,
            thrower: None,
        });
        drop_dims()
            .lock_unpoison()
            .insert(deid2, DimId::Overworld);
        assert!(!hopper_minecart_suck(DimId::Overworld, uuid2, pos));
        assert!(entity_containers()
            .lock_unpoison()
            .get(&EntityContainerKey::Cart(uuid2))
            .is_none_or(|m| m.is_empty()));
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn end_projectile_breaks_chorus_flower_only_in_end() {
        let _guard = world_guard();
        let _fixture = SkyFixture::take();
        let flower = name_to_state("chorus_flower").expect("chorus flower state");
        let (x, y, z) = (401, 80, 401);
        set_block_dim(DimId::End, x, y, z, flower);
        set_block_dim(DimId::Overworld, x, y, z, flower);
        let eid = 122_101;
        set_entity_dim(eid, DimId::End);
        arrows().lock_unpoison().push(Arrow {
            eid,
            owner: -1,
            x: x as f64 + 0.5,
            y: y as f64 + 0.5,
            z: z as f64 + 0.5,
            dx: 0.0,
            dy: 0.0,
            dz: 0.0,
            ttl: 100,
            dmg: 0.0,
            fire: 0,
            punch: 0,
            kind: 0,
            loy: 0,
            ret_item: 0,
            ret_comps: Vec::new(),
            pierce: 0,
            last_hit: -1,
            stuck: false,
            dmg_base: 0.0,
            crit: false,
            shake: 0,
            pickup: 1,
        });

        w1_arrow_tick();

        assert_eq!(
            block_at_dim(DimId::End, x, y, z),
            0,
            "the projectile's own End cell must break"
        );
        assert_eq!(
            block_at_dim(DimId::Overworld, x, y, z),
            flower,
            "the same Overworld cell must not be collateral damage"
        );
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn nether_live_mob_commit_runs_lava_fluid_velocity() {
        let _guard = world_guard();
        let _fixture = SkyFixture::take();
        TICK_IDX.store(1, Ordering::Relaxed);
        let lava = name_to_state("lava").expect("lava state");
        let (x, y, z) = (500, 80, 500);
        for dx in 0..=1 {
            for dy in 0..=1 {
                set_block_dim(DimId::Nether, x + dx, y + dy, z, 0);
                set_block_dim(DimId::Overworld, x + dx, y + dy, z, 0);
            }
        }
        set_block_dim(DimId::Nether, x, y, z, lava);
        set_test_region(HashSet::from([(31, 31)]), HashSet::new());
        let cow = name_to_etype("cow").expect("cow entity type");
        let mob = sky_mob_in_dim(
            DimId::Nether,
            122_110,
            cow,
            x as f64 + 0.5,
            y as f64 + 0.2,
            z as f64 + 0.5,
            20.0,
        );
        *mob.vel.lock_unpoison() = [0.2, 0.0, 0.0];
        mobs().lock_unpoison().push(mob.clone());
        let (client, _receiver) = effect_tests::client_pair_with_eid(122_111);
        *client.dim_guard() = DimId::Nether;
        *client.pos_guard() =
            (x as f64 + 3.5, y as f64 + 1.0, z as f64 + 0.5, 0.0, 0.0, true);
        let client = Arc::new(client);
        let players = vec![LiveMobPlayer::new(&client)];
        let mut stage = DimTickStage::default();
        stage.mobs.push(mob.clone());
        prepare_live_mob_dimension(DimId::Nether, &mut stage, &players);
        assert!(
            stage.hot.first().copied().unwrap_or(false),
            "the fixture chunk is hot"
        );
        let reg = breg().expect("block registry");
        let mut breed = Vec::new();

        commit_live_mob_dimension(DimId::Nether, reg, &mut stage, &players, &mut breed);

        let vel = *mob.vel.lock_unpoison();
        assert!(
            vel.iter().any(|component| component.abs() > 1e-9),
            "the Nether lava travel branch must preserve fluid velocity; the old Overworld gate cleared it: {vel:?}"
        );
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn tethered_mob_grounded_reads_nether_and_end_blocks() {
        let _guard = world_guard();
        let _fixture = SkyFixture::take();
        let stone = test_stone_state();
        let cow = name_to_etype("cow").expect("cow entity type");
        for (case, dim, x) in [(0, DimId::Nether, 540), (1, DimId::End, 544)] {
            let z = 540;
            for other in [DimId::Overworld, DimId::Nether, DimId::End] {
                set_block_dim(other, x, 64, z, if other == dim { stone } else { 0 });
            }
            let eid = 122_120 + case;
            let mob = sky_mob_in_dim(dim, eid, cow, x as f64 + 0.5, 65.0, z as f64 + 0.5, 20.0);
            mobs().lock_unpoison().push(mob);
            let (client, mut receiver) = effect_tests::client_pair_with_eid(122_130 + case);
            client
                .seen
                .lock_unpoison()
                .insert(eid);
            clients()
                .lock_unpoison()
                .push(Arc::new(client));

            tether_move(eid, [0.0, 0.0, 0.0]);

            let (id, packet) = read_packet(&mut receiver, Instant::now() + Duration::from_secs(1))
                .expect("tether teleport packet");
            assert_eq!(id, 0x70);
            assert_eq!(
                packet.last(),
                Some(&1),
                "{dim:?} support must make the tether teleport grounded"
            );
        }
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn nether_cart_tick_sucks_nether_drop_not_overworld_drop() {
        let _guard = world_guard();
        let _fixture = SkyFixture::take();
        let (x, y, z) = (560, 64, 560);
        set_test_region(HashSet::from([(35, 35)]), HashSet::new());
        let uuid = [91u8; 16];
        let mut cart =
            generated_content::Cart::new_in_dim(122_140, uuid, (x, y, z), 0, DimId::Nether);
        if let crate::nbt::Tag::Compound(fields) = &mut cart.data {
            fields.insert(
                crate::nbt::NbtString::text("id"),
                crate::nbt::Tag::String(crate::nbt::NbtString::text("minecraft:hopper_minecart")),
            );
            fields.remove(&crate::nbt::NbtString::text("LootTable"));
            fields.remove(&crate::nbt::NbtString::text("LootTableSeed"));
        }
        generated_content()
            .lock_unpoison()
            .carts
            .push(cart);
        let nether_item = name_to_item("rotten_flesh").expect("rotten flesh item");
        let overworld_item = name_to_item("dirt").expect("dirt item");
        let nether_drop = 122_141;
        let overworld_drop = 122_142;
        for (eid, item) in [(overworld_drop, overworld_item), (nether_drop, nether_item)] {
            drops().lock_unpoison().push(Drop {
                eid,
                x: x as f64 + 0.5,
                y: y as f64 + 1.5,
                z: z as f64 + 0.5,
                item,
                cnt: 2,
                comps: Vec::new(),
                age: 100,
                target: None,
                thrower: None,
            });
        }
        drop_dims()
            .lock_unpoison()
            .insert(nether_drop, DimId::Nether);

        cart_tick();

        assert_eq!(
            entity_containers()
                .lock_unpoison()
                .get(&EntityContainerKey::Cart(uuid))
                .and_then(|slots| slots.get(&0))
                .map(|stack| (stack.0, stack.1)),
            Some((nether_item, 2)),
            "the cart must collect the drop in its own Nether dimension"
        );
        let remaining: Vec<i32> = drops()
            .lock_unpoison()
            .iter()
            .map(|drop| drop.eid)
            .collect();
        assert!(
            !remaining.contains(&nether_drop),
            "the Nether drop is consumed: {remaining:?}"
        );
        assert!(
            remaining.contains(&overworld_drop),
            "the Overworld drop at the same coordinates is untouched: {remaining:?}"
        );
    }

}

#[cfg(test)]
mod resource_pack_url_tests {
    use crate::{resource_pack_http_action, resource_pack_http_target, resource_pack_url};
    #[test]
    fn loopback_only_by_default_and_explicit_external_url() {
        assert_eq!(
            resource_pack_url("127.0.0.1", None).as_deref(),
            Some("http://127.0.0.1:25598/pack.zip")
        );
        assert!(resource_pack_url("0.0.0.0", None).is_none());
        assert_eq!(
            resource_pack_url("0.0.0.0", Some("https://example.org/pack.zip")).as_deref(),
            Some("https://example.org/pack.zip")
        );
        assert!(resource_pack_url("0.0.0.0", Some("javascript:alert(1)")).is_none());
    }

    #[test]
    fn resource_pack_http_target_matches_advertised_url() {
        assert_eq!(
            resource_pack_http_target("http://127.0.0.1:25598/pack.zip"),
            "/pack.zip"
        );
        assert_eq!(
            resource_pack_http_target("https://packs.example.org/a.zip?key=1"),
            "/a.zip?key=1"
        );
        assert_eq!(
            resource_pack_http_target("https://packs.example.org?key=1"),
            "/?key=1"
        );
        assert_eq!(resource_pack_http_target("https://packs.example.org"), "/");
    }

    #[test]
    fn resource_pack_http_allows_only_get_head_and_advertised_path() {
        let target = "/pack.zip";
        assert_eq!(
            resource_pack_http_action(b"GET /pack.zip HTTP/1.1\r", target),
            (200, "OK", true)
        );
        assert_eq!(
            resource_pack_http_action(b"HEAD /pack.zip HTTP/1.1\r", target),
            (200, "OK", false)
        );
        assert_eq!(
            resource_pack_http_action(b"POST /pack.zip HTTP/1.1", target).0,
            405
        );
        assert_eq!(resource_pack_http_action(b"GET / HTTP/1.1", target).0, 404);
        assert_eq!(
            resource_pack_http_action(b"GET /pack.zip?extra=1 HTTP/1.1", target).0,
            404
        );
        assert_eq!(resource_pack_http_action(b"GET /pack.zip", target).0, 400);
        assert_eq!(
            resource_pack_http_action(b"GET /pack.zip HTTP/2", target).0,
            400
        );
    }
}

#[cfg(all(test, megu_vanilla_data))]
mod dim_block_entity_invalidation_tests {
    use crate::*;

    struct Restore {
        store: BlockEntityStore,
        cells: Vec<(DimBlockPos, u32)>,
        signs: Vec<DimBlockPos>,
    }

    impl Restore {
        fn take() -> Self {
            Self {
                store: std::mem::take(
                    &mut *unified_block_entities()
                        .lock_unpoison(),
                ),
                cells: Vec::new(),
                signs: Vec::new(),
            }
        }
    }

    impl std::ops::Drop for Restore {
        fn drop(&mut self) {
            for &((dim, x, y, z), state) in self.cells.iter().rev() {
                set_block_dim(dim, x, y, z, state);
            }
            if !self.signs.is_empty() {
                let mut store = unified_block_entities().lock_unpoison();
                for &key in &self.signs {
                    store.remove_sign(key);
                }
            }
            *unified_block_entities()
                .lock_unpoison() = std::mem::take(&mut self.store);
        }
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn dim_block_rewrite_drops_live_block_entity_immediately_but_keeps_state_writes() {
        let _guard = world_guard();
        let mut restore = Restore::take();
        let dim = DimId::Nether;
        let (x, y, z) = (93_500, 220, 93_500);
        let key = (dim, x, y, z);
        let reg = breg().unwrap();
        let banner = item_to_state(name_to_item("red_banner").unwrap()).unwrap();

        restore.cells.push((key, block_at_dim(dim, x, y, z)));
        set_block_dim(dim, x, y, z, banner);
        assert!(live_block_entity_snapshot(key).is_some());

        // A payload a fresh placement cannot produce.
        let layer = block_entity_compound([
            ("pattern", block_entity_string("minecraft:stripe_center")),
            ("color", block_entity_string("blue")),
        ]);
        let patterns = block_entity_list(10, vec![layer]);
        let banner_tag = block_entity_compound([
            ("id", block_entity_string("minecraft:banner")),
            ("patterns", patterns.clone()),
        ]);
        assert!(restore_live_block_entity(key, &banner_tag));

        // A same-block property write keeps the entity and its payload.
        let rotated = reg.with_prop(banner, "rotation", "3");
        assert_ne!(rotated, banner);
        set_block_dim(dim, x, y, z, rotated);
        let (_, tag) = live_block_entity_snapshot(key).unwrap();
        assert_eq!(tag.get("patterns"), Some(&patterns));

        // Sign text follows the same identity rule on this write path.
        restore.signs.push(key);
        unified_block_entities()
            .lock_unpoison()
            .with_sign_mut(key, false, |sign| {
                sign.front_lines = [
                    "text".to_owned(),
                    String::new(),
                    String::new(),
                    String::new(),
                ];
                sign.back_lines = sign.front_lines.clone();
            });

        // Breaking the block retires the entity and the sign text at once —
        // no discovery scan required.
        set_block_dim(dim, x, y, z, 0);
        assert!(unified_block_entities()
            .lock_unpoison()
            .get(key)
            .is_none());
        assert!(unified_block_entities()
            .lock_unpoison()
            .sign(key)
            .is_none());

        // Re-placing the same block must not resurrect the stale payload.
        set_block_dim(dim, x, y, z, banner);
        let (_, fresh) = live_block_entity_snapshot(key).unwrap();
        assert!(fresh.get("patterns").is_none());
    }
}

#[cfg(test)]
mod wire_ops_tests {
    use crate::*;

    /// Poison-tolerant lock: the ratchet forbids growing `.lock_unpoison()`,
    /// tests included.
    fn wire_lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        m.lock_unpoison()
    }

    fn wire_ops_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("megu-wire-ops-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Disarm the journal: the append path returns to its zero-cost early
    /// return and the slot is emptied so a later `dwal_boot_recover_and_arm`
    /// starts clean. The §5.2③ coalesced buffer drops with it — stale
    /// pending records must not flush into the next journal.
    fn wire_ops_dwal_disarm() {
        DWAL_ON.store(false, Ordering::Relaxed);
        *wire_lock(live_dwal()) = None;
        wire_lock(per_tick_wal_buffer()).clear();
    }

    /// Every real `game_tick` must land in the shared profiler and in the
    /// OPS-2 lag-compensation feed, in matching units off one `Instant`.
    #[test]
    fn wire_ops_game_tick_feeds_profiler_and_lag_compensation() {
        // A live `game_tick` walks `tick_controller`, the profiler, the lag feed
        // and `dwal_flush_pending` — all process-global, so it runs serialized.
        let _guard = world_guard();
        {
            // Another test may leave the controller frozen; a skipped tick
            // would feed nothing.
            let mut ctl = wire_lock(tick_controller());
            ctl.frozen = false;
            ctl.step_remaining = 0;
            ctl.sprint_remaining = 0;
        }
        // `ring_len` saturates at capacity once the shared ring fills, so the
        // signal a tick landed is `ring_next` advancing by exactly one slot.
        let before = wire_lock(live_hotspot_profiler()).ring_next;
        game_tick(|_, tick| tick());
        let last_us = {
            let profiler = wire_lock(live_hotspot_profiler());
            assert_eq!(profiler.ring_next, (before + 1) % PROFILER_RING_CAPACITY);
            profiler.ring
                [(profiler.ring_next + PROFILER_RING_CAPACITY - 1) % PROFILER_RING_CAPACITY]
        };
        assert_eq!(ac_last_tick_ms(), last_us / 1000);
    }

    /// The play loop feeds `ac_note_player_rtt_ms` on every keepalive reply;
    /// the readback is what the movement envelope scales with.
    #[test]
    fn wire_ops_keepalive_rtt_feeds_lag_compensation() {
        let _guard = world_guard();
        ac_note_player_rtt_ms(-4242, 250);
        assert_eq!(ac_player_rtt_ms(-4242), 250);
    }

    /// Opt-in `MEGU_WAL_PATH`: a live edit lands in the journal, a
    /// crash-recovery replays it into the live overlay, and a checkpointed
    /// full save compacts the log to its anchor marker.
    #[test]
    fn wire_ops_dwal_append_recover_replay_and_compact() {
        // `MEGU_WAL_PATH`, `DWAL_ON`, the journal slot and live world cells
        // are all process-global: the §5.2 WAL tests share every one of them.
        let _guard = world_guard();
        let dir = wire_ops_dir("dwal");
        let wal_path = dir.join("delta.wal");
        let save_dir = dir.join("save");
        std::fs::create_dir_all(&save_dir).unwrap();
        std::env::set_var("MEGU_WAL_PATH", &wal_path);
        wire_ops_dwal_disarm();

        let dim = DimId::Overworld;
        let (x, y, z) = (3_000_001, 80, -2_999_999);
        let chunk_key = (dim, x >> 4, z >> 4);
        let state = name_to_state("stone").unwrap_or(1);
        assert_ne!(block_at_dim(dim, x, y, z), state);

        // Arm through the same entry point boot uses.
        dwal_boot_recover_and_arm();
        assert!(dwal_enabled());

        // A live edit lands in the journal at the tick-end coalesced flush
        // (§5.2③): RAM-only while buffered, one batch write when drained.
        set_block_dim(dim, x, y, z, state);
        dwal_flush_pending();
        let report = recover_after_checkpoint(&wal_path).unwrap();
        assert!(report.records.contains(&DeltaWalRecord::BlockSet {
            dim,
            x,
            y,
            z,
            state,
        }));

        // Crash: journal handle gone, the overlay edit lost with it.
        wire_ops_dwal_disarm();
        world().remove(&chunk_key);
        assert!(overlay_block_dim(dim, x, y, z).is_none());

        // Boot recovery replays the journaled edit into the live overlay.
        dwal_boot_recover_and_arm();
        assert_eq!(block_at_dim(dim, x, y, z), state);

        // A checkpointed full save compacts the log to its anchor marker.
        dwal_save_checkpointed(&save_dir).unwrap();
        let report = recover_after_checkpoint(&wal_path).unwrap();
        assert!(report.checkpoint_seq.is_some());
        assert!(report.records.is_empty());

        // Post-checkpoint edits keep journaling on the rotated sequence.
        set_block_dim(dim, x, y, z, 0);
        dwal_flush_pending();
        let report = recover_after_checkpoint(&wal_path).unwrap();
        assert!(report.records.contains(&DeltaWalRecord::BlockSet {
            dim,
            x,
            y,
            z,
            state: 0,
        }));

        // Leave nothing behind: journal off, env cleared, cells dropped.
        wire_ops_dwal_disarm();
        std::env::remove_var("MEGU_WAL_PATH");
        world().remove(&chunk_key);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An invalid `MEGU_WAL_PATH` must behave like an unset one — no
    /// journal, no writes, no crash.
    #[test]
    fn wire_ops_dwal_rejects_traversal_path() {
        // Mutates `MEGU_WAL_PATH`; another WAL test's `dwal_path_from_env`
        // read beside this one is exactly the flake the guard exists for.
        let _guard = world_guard();
        let dir = wire_ops_dir("dwal-bad");
        let saved = std::env::var_os("MEGU_WAL_PATH");
        std::env::set_var("MEGU_WAL_PATH", dir.join("..").join("escape.wal"));
        assert!(dwal_path_from_env().is_none());
        match saved {
            Some(v) => std::env::set_var("MEGU_WAL_PATH", v),
            None => std::env::remove_var("MEGU_WAL_PATH"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ---------------- Lane ULTRA-DISK-5: §5.2 zero-waste persistence tests ----------------

#[cfg(test)]
mod ultra_disk_5_tests {
    use crate::*;

    /// Poison-tolerant lock: the ratchet forbids growing `.lock_unpoison()`,
    /// tests included.
    fn d5_lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        m.lock_unpoison()
    }

    fn d5_dir(tag: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("megu-ultra-disk-5-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Journal off, journal slot empty, coalesced buffer empty — the clean
    /// state every WAL test enters and leaves.
    fn d5_dwal_disarm() {
        DWAL_ON.store(false, Ordering::Relaxed);
        *d5_lock(live_dwal()) = None;
        d5_lock(per_tick_wal_buffer()).clear();
    }

    /// §5.2①: an unchanged epoch skips the periodic save (0 writes, skip
    /// counted); a committed block edit bumps the epoch and the next periodic
    /// pass saves again.
    #[test]
    fn ultra_disk_5_autosave_skips_unchanged_epoch_and_saves_when_dirty() {
        let _guard = world_guard();
        d5_dwal_disarm();
        // The path the save path writes: the overlay base `world_save_dir()` resolves
        // (`save_world`, `autosave_world` and `shutdown_world_save` all derive it), never a bare cwd
        // name — a test process with no `MEGU_OVERLAY_DIR` resolves that base off the checkout.
        let save_dir = world_save_dir();
        let level_dat = save_dir.join("level.dat");
        let pre_existing = level_dat.exists();

        // Clean epoch pair → every periodic pass skips without a write.
        LAST_SAVED_EPOCH.store(
            WORLD_PERSIST_DIRTY_EPOCH.load(Ordering::Acquire),
            Ordering::Release,
        );
        let skipped0 = AUTOSAVE_SKIPPED_UNCHANGED.load(Ordering::Relaxed);
        autosave_world();
        autosave_world();
        assert_eq!(
            AUTOSAVE_SKIPPED_UNCHANGED.load(Ordering::Relaxed),
            skipped0 + 2,
            "two unchanged autosaves must count two skips"
        );
        assert_eq!(
            level_dat.exists(),
            pre_existing,
            "an unchanged autosave must not touch level.dat"
        );

        // A committed block edit is a persisted-state mutation: the epoch
        // advances and the next periodic pass performs a real save.
        let dim = DimId::Overworld;
        let (x, y, z) = (3_100_001, 90, -3_099_997);
        let chunk_key = (dim, x >> 4, z >> 4);
        let state = name_to_state("stone").unwrap_or(1);
        set_block_dim(dim, x, y, z, state);
        let dirty = WORLD_PERSIST_DIRTY_EPOCH.load(Ordering::Acquire);
        assert!(dirty > LAST_SAVED_EPOCH.load(Ordering::Acquire));
        autosave_world();
        assert_eq!(
            LAST_SAVED_EPOCH.load(Ordering::Acquire),
            dirty,
            "a dirty autosave covers the epoch it observed"
        );
        if !pre_existing {
            assert!(level_dat.exists(), "the dirty autosave wrote level.dat");
            test_support::remove_world_save(&save_dir).unwrap();
        }

        // Covered again → the very next periodic pass skips once more.
        let skipped1 = AUTOSAVE_SKIPPED_UNCHANGED.load(Ordering::Relaxed);
        autosave_world();
        assert_eq!(
            AUTOSAVE_SKIPPED_UNCHANGED.load(Ordering::Relaxed),
            skipped1 + 1
        );

        // Leave nothing behind: the edit's cell drops and the epoch pair is
        // re-baselined so later tests are not forced through a save.
        world().remove(&chunk_key);
        LAST_SAVED_EPOCH.store(
            WORLD_PERSIST_DIRTY_EPOCH.load(Ordering::Acquire),
            Ordering::Release,
        );
        if !pre_existing {
            test_support::remove_world_save(&save_dir).unwrap();
        }
    }

    /// §5.2③: 1,000 overlapping `dwal_note_block_set` calls across 50
    /// coordinates produce zero disk writes while buffered, then ONE batch
    /// flush emitting exactly 50 coalesced records in sorted order carrying
    /// the latest states — and the buffer cap auto-flushes.
    #[test]
    fn ultra_disk_5_wal_coalesces_1000_block_edits_into_single_batch_flush() {
        let _guard = world_guard();
        let dir = d5_dir("wal");
        let wal_path = dir.join("delta.wal");
        let save_dir = dir.join("save");
        std::fs::create_dir_all(&save_dir).unwrap();
        std::env::set_var("MEGU_WAL_PATH", &wal_path);
        d5_dwal_disarm();
        dwal_boot_recover_and_arm();
        assert!(dwal_enabled());

        let flushes0 = WAL_BATCH_FLUSHES.load(Ordering::Relaxed);
        let coalesced0 = WAL_COALESCED_WRITES.load(Ordering::Relaxed);
        for i in 0..1000u32 {
            let idx = i % 50;
            dwal_note_block_set(DimId::Overworld, idx as i32, 64, -(idx as i32), i);
        }
        // While buffered: not one frame, not one flush reached the disk.
        let report = recover_after_checkpoint(&wal_path).unwrap();
        assert!(
            report.records.is_empty(),
            "coalesced edits must not touch the WAL before the tick end"
        );
        assert_eq!(WAL_BATCH_FLUSHES.load(Ordering::Relaxed), flushes0);

        // Tick end: one batch flush, exactly 50 records, latest state per
        // coordinate, deterministic sorted key order.
        dwal_flush_pending();
        assert_eq!(
            WAL_BATCH_FLUSHES.load(Ordering::Relaxed),
            flushes0 + 1,
            "1,000 edits over 50 coords collapse into one batch flush"
        );
        assert_eq!(
            WAL_COALESCED_WRITES.load(Ordering::Relaxed),
            coalesced0 + 50
        );
        let report = recover_after_checkpoint(&wal_path).unwrap();
        assert_eq!(report.records.len(), 50);
        for (i, record) in report.records.iter().enumerate() {
            let idx = i as u32;
            assert_eq!(
                *record,
                DeltaWalRecord::BlockSet {
                    dim: DimId::Overworld,
                    x: idx as i32,
                    y: 64,
                    z: -(idx as i32),
                    state: 950 + idx,
                },
                "coordinate {idx} must carry its latest committed state"
            );
        }

        // The cap flushes a full buffer on its own — memory stays bounded
        // even when no tick end ever arrives between edits.
        for i in 0..PER_TICK_WAL_CAP {
            dwal_note_block_set(DimId::Nether, 1_000_000 + i as i32, 70, -7, 42);
        }
        assert!(
            d5_lock(per_tick_wal_buffer()).is_empty(),
            "a full buffer auto-flushes at the cap"
        );
        assert_eq!(WAL_BATCH_FLUSHES.load(Ordering::Relaxed), flushes0 + 2);

        // A checkpointed save drains pending frames before the marker: an
        // unflushed edit followed by a save leaves an empty post-marker log.
        dwal_note_block_set(DimId::Overworld, 8, 80, -8, 7);
        dwal_save_checkpointed(&save_dir).unwrap();
        let report = recover_after_checkpoint(&wal_path).unwrap();
        assert!(report.checkpoint_seq.is_some());
        assert!(report.records.is_empty());

        d5_dwal_disarm();
        std::env::remove_var("MEGU_WAL_PATH");
        let _ = std::fs::remove_dir_all(&dir);
    }



    /// BUG-SP3: the last player leaving is the world's final live snapshot.
    /// `save_live_player_snapshot` must mark the world dirty and the teardown
    /// must flush a save while `clients()` is empty — a 25-second session
    /// ends before the 600-tick periodic pass ever runs.
    #[test]
    fn ultra_disk_5_last_client_disconnect_flushes_world_save() {
        let _guard = world_guard();
        d5_dwal_disarm();
        // Same anchor as `ultra_disk_5_autosave_skips_unchanged_epoch_and_saves_when_dirty`: the
        // disconnect teardown saves through `world_save_dir()`, so the assertion reads that base.
        let save_dir = world_save_dir();
        let level_dat = save_dir.join("level.dat");
        let pre_existing = level_dat.exists();

        // Baseline the epoch pair: a periodic pass would now skip, so the
        // only dirty mark in play is the one the disconnect snapshot makes.
        LAST_SAVED_EPOCH.store(
            WORLD_PERSIST_DIRTY_EPOCH.load(Ordering::Acquire),
            Ordering::Release,
        );
        let baseline = LAST_SAVED_EPOCH.load(Ordering::Acquire);

        let saved_clients =
            std::mem::take(&mut *clients().lock_unpoison());
        let uuid = [0x5du8; 16];
        let (mut client, _peer) = effect_tests::client_pair();
        client.eid = 97_531;
        client.uuid = uuid;
        client.name = "sp3-save-test".into();
        let me = Arc::new(client);
        clients()
            .lock_unpoison()
            .push(me.clone());

        play_wire_test_support::disconnect_cleanup(&me, "127.0.0.1:test");
        let after_disconnect_missing = clients()
            .lock_unpoison()
            .iter()
            .all(|c| c.eid != me.eid);
        *clients().lock_unpoison() = saved_clients;

        assert!(after_disconnect_missing, "teardown removed the client");
        assert!(
            saved_players()
                .lock_unpoison()
                .contains_key(&uuid),
            "the disconnect snapshot reached saved_players"
        );
        assert!(
            LAST_SAVED_EPOCH.load(Ordering::Acquire) > baseline,
            "the disconnect flush covered the snapshot's dirty mark"
        );
        assert!(
            level_dat.exists(),
            "the disconnect flush wrote {}",
            level_dat.display()
        );

        // Leave nothing behind: the player's stores, the overlay file (only
        // when this test created it) and a re-baselined epoch pair.
        saved_players()
            .lock_unpoison()
            .remove(&uuid);
        inv_store()
            .lock_unpoison()
            .remove("sp3-save-test");
        pos_store()
            .lock_unpoison()
            .remove("sp3-save-test");
        if !pre_existing {
            test_support::remove_world_save(&save_dir).unwrap();
        }
        LAST_SAVED_EPOCH.store(
            WORLD_PERSIST_DIRTY_EPOCH.load(Ordering::Acquire),
            Ordering::Release,
        );
    }
}

// ---------------- Lane P8a: parity tests ----------------

#[cfg(all(test, megu_vanilla_data))]
mod p8a_parity_tests {
    use crate::*;

    /// Poison-tolerant lock: the ratchet forbids growing `.lock_unpoison()`,
    /// tests included.
    fn p8a_lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        m.lock_unpoison()
    }

    /// #124: `game_tick` stages follow Vanilla `ServerLevel.tick` order —
    /// scheduled block ticks, fluid ticks, raids, the chunk pass (entities,
    /// block entities, `tickChunk` random ticks), then queued block events.
    #[test]
    fn p8a_parity_tick_phases_follow_vanilla_order() {
        // `game_tick` mutates shared world and controller state; the stage
        // order assertion only holds when no second tick runs beside it.
        let _guard = world_guard();
        {
            let mut ctl = p8a_lock(tick_controller());
            ctl.frozen = false;
            ctl.step_remaining = 0;
            ctl.sprint_remaining = 0;
        }
        let mut names: Vec<&'static str> = Vec::new();
        game_tick(|name, _| names.push(name));
        let at = |name: &str| {
            names
                .iter()
                .position(|&n| n == name)
                .unwrap_or_else(|| panic!("stage {name} missing from {names:?}"))
        };
        assert!(at("scheduled_blocks") < at("generated_fluids"));
        assert!(at("redstone") < at("villager_raid"));
        assert!(at("generated_fluids") < at("water"));
        assert!(at("water") < at("villager_raid"));
        assert!(at("villager_raid") < at("drops"));
        assert!(at("villager_raid") < at("mobs"));
        assert!(at("drops") < at("mobs"));
        assert!(at("mobs") < at("furnaces"));
        assert!(at("furnaces") < at("random_ticks"));
        assert!(at("hoppers") < at("random_ticks"));
        assert!(at("random_ticks") < at("block_updates"));
        assert!(at("block_updates") < at("live_mods"));
    }

    /// #120: `villager_raid` is a real `game_tick` stage — omen conversion and
    /// raid progression run every server tick — gated by the live
    /// `disableRaids` gamerule atomic.
    #[test]
    fn p8a_parity_raid_stage_is_wired_and_disable_gated() {
        // Live `game_tick` plus `GR_DISABLE_RAIDS` are process-global.
        let _guard = world_guard();
        {
            let mut ctl = p8a_lock(tick_controller());
            ctl.frozen = false;
            ctl.step_remaining = 0;
            ctl.sprint_remaining = 0;
        }
        let mut names: Vec<&'static str> = Vec::new();
        game_tick(|name, _| names.push(name));
        assert!(
            names.contains(&"villager_raid"),
            "raid trigger and progression must tick inside game_tick"
        );
        let saved = GR_DISABLE_RAIDS.swap(1, Ordering::Relaxed);
        assert!(gr_disable_raids());
        GR_DISABLE_RAIDS.store(0, Ordering::Relaxed);
        assert!(!gr_disable_raids());
        GR_DISABLE_RAIDS.store(saved, Ordering::Relaxed);
    }
}

//// Lane W3 live-wire coverage: the W-BE registry through the
/// `block_entities` `game_tick` stage, the live policy into the join fair-play
/// signal and play frame bound.
#[cfg(all(test, megu_vanilla_data))]
mod w3_live_wire_tests {
    use crate::*;
    use std::env;

    /// Records an overlay block write so the original cell (set or absent)
    /// goes back exactly — the same discipline `DimCells` uses in
    /// `p8a_parity_tests`, which lives in a different test module.
    struct LiveCells(Vec<(DimId, i32, i32, i32, Option<u32>)>);
    impl LiveCells {
        fn new() -> Self {
            Self(Vec::new())
        }
        fn set(&mut self, dim: DimId, x: i32, y: i32, z: i32, st: u32) {
            let key = (dim, x >> 4, z >> 4);
            let cell = local_idx(x, y, z);
            let prev = {
                let mut w = world().write(&key);
                let chunk = w.entry(key).or_default();
                let prev = chunk.get(&cell).copied();
                chunk.insert(cell, st);
                prev
            };
            self.0.push((dim, x, y, z, prev));
        }
    }
    impl std::ops::Drop for LiveCells {
        fn drop(&mut self) {
            for (dim, x, y, z, prev) in self.0.drain(..).rev() {
                let key = (dim, x >> 4, z >> 4);
                let mut w = world().write(&key);
                if let Some(chunk) = w.get_mut(&key) {
                    match prev {
                        Some(st) => {
                            chunk.insert(local_idx(x, y, z), st);
                        }
                        None => {
                            chunk.remove(&local_idx(x, y, z));
                        }
                    }
                }
            }
        }
    }

    /// Runs one `game_tick` but only the named stage — proof the stage is
    /// registered in the live tick loop, without letting the whole world tick.
    fn run_tick_stage(stage: &'static str) {
        {
            let mut ctl = tick_controller().lock_unpoison();
            ctl.frozen = false;
            ctl.step_remaining = 0;
            ctl.sprint_remaining = 0;
        }
        let mut ran = false;
        game_tick(|name, tick| {
            if name == stage {
                tick();
                ran = true;
            }
        });
        assert!(ran, "game_tick must schedule the {stage} stage");
    }

    /// #2a: the `block_entities` stage of `game_tick` runs
    /// `tick_world_block_entities` live — a lit campfire's finished slot
    /// commits as a cooked-item entity drop, and the jukebox's song timer
    /// advances in the same pass.
    #[test]
    fn w3_live_wire_game_tick_campfire_drop_and_jukebox_advance() {
        crate::test_support::require_vanilla_data();
        let Some(reg) = breg() else { return };
        let _guard = world_guard();
        let dim = DimId::Overworld;
        let fire_pos = (2_531_001, 200, -2_531_001);
        let box_pos = (2_531_009, 200, -2_531_009);
        let campfire = reg.state_of("minecraft:campfire", None);
        let mut cells = LiveCells::new();
        cells.set(
            dim,
            fire_pos.0,
            fire_pos.1,
            fire_pos.2,
            reg.with_prop(campfire, "lit", "true"),
        );
        let mut fire = Campfire::default();
        let mut beef = BlockEntityItem::new("beef", 1);
        assert!(fire.place(&mut beef, |_| Some(1)).is_some());
        let _ = register_world_block_entity(dim, fire_pos, BlockEntity::Campfire(fire));
        let mut jb = Jukebox::default();
        let mut disc = BlockEntityItem::new("minecraft:music_disc_cat", 1);
        assert!(jb.insert(&mut disc, jukebox_song_for));
        let _ = register_world_block_entity(dim, box_pos, BlockEntity::Jukebox(jb));
        let base_drops = drops().lock_unpoison().len();
        run_tick_stage("block_entities");
        let cooked = name_to_item("minecraft:cooked_beef").expect("item id");
        let dropped = drops()
            .lock_unpoison()
            .iter()
            .skip(base_drops)
            .any(|drop| {
                drop.item == cooked
                    && drop.cnt == 1
                    && (drop.x - (f64::from(fire_pos.0) + 0.5)).abs() < f64::EPSILON
                    && (drop.z - (f64::from(fire_pos.2) + 0.5)).abs() < f64::EPSILON
            });
        drops()
            .lock_unpoison()
            .truncate(base_drops);
        let BlockEntity::Jukebox(jukebox) =
            remove_world_block_entity(dim, box_pos).expect("jukebox")
        else {
            panic!("jukebox must still be registered")
        };
        let BlockEntity::Campfire(fire) =
            remove_world_block_entity(dim, fire_pos).expect("campfire")
        else {
            panic!("campfire must still be registered")
        };
        assert!(dropped, "cooked beef must appear as a live item drop");
        assert!(fire.slots.iter().all(Option::is_none));
        assert_eq!(jukebox.ticks_since_song_started(), Some(i64::from(GAME_TICKS_PER_TICK)));
    }

    /// #2b: the same stage grants a beacon's effect pulse — a level-1 pyramid
    /// under a live beacon must reach a nearby survival client through
    /// `w_be_grant_effect` (and the 0x76 packet path).
    #[test]
    fn w3_live_wire_game_tick_beacon_grants_effect() {
        crate::test_support::require_vanilla_data();
        let Some(reg) = breg() else { return };
        let _guard = world_guard();
        let dim = DimId::Overworld;
        let pos = (2_532_001, 250, -2_532_001);
        let iron = reg.state_of("minecraft:iron_block", None);
        let beacon_state = reg.state_of("minecraft:beacon", None);
        let mut cells = LiveCells::new();
        for dx in -1..=1 {
            for dz in -1..=1 {
                cells.set(dim, pos.0 + dx, pos.1 - 1, pos.2 + dz, iron);
            }
        }
        cells.set(dim, pos.0, pos.1, pos.2, beacon_state);
        let mut beacon = Beacon {
            levels: 1,
            primary: Some(BeaconEffect::Haste),
            ..Beacon::default()
        };
        beacon.set_beam_clear_for_test(true);
        let _ = register_world_block_entity(dim, pos, BlockEntity::Beacon(beacon));
        let (mut client, _receiver) = crate::effect_tests::client_pair();
        client.eid = 0x7A33;
        *client.pos_guard() = (
            f64::from(pos.0) + 1.5,
            f64::from(pos.1) + 2.0,
            f64::from(pos.2) + 1.5,
            0.0,
            0.0,
            true,
        );
        clients()
            .lock_unpoison()
            .push(Arc::new(client));
        // The beacon fires on `world_tick % 80 == 0`; game_tick advances
        // TICK_IDX once before the stage runs.
        let saved_tick = TICK_IDX.swap(79, Ordering::Relaxed);
        run_tick_stage("block_entities");
        TICK_IDX.store(saved_tick, Ordering::Relaxed);
        let mut cls = clients().lock_unpoison();
        let client = cls
            .iter()
            .find(|c| c.eid == 0x7A33)
            .cloned()
            .expect("client still connected");
        cls.retain(|c| c.eid != 0x7A33);
        drop(cls);
        remove_world_block_entity(dim, pos);
        let effects = client.effs.lock_unpoison();
        assert!(
            effects
                .iter()
                .any(|eff| eff.id == 2 && eff.amp == 0 && eff.left > 0),
            "haste (effect id 2) must be granted by the live beacon pulse"
        );
    }

    /// #3: `live_server_policy()` joins `MEGU_FAIR_PLAY` at the join
    /// decision — `unrestricted` sends nothing, `fair_play` sends the reset
    /// plus selective deny codes, `disabled` sends the full lock — and
    /// `max_frame_mib` scales the decompressed play-frame bound.
    #[test]
    fn w3_live_wire_policy_minimap_signal_and_frame_bound() {
        let _guard = world_guard();
        const ENVS: [&str; 3] = [
            "MEGU_FAIR_PLAY",
            "MEGU_ALLOW_CAVE_MAP",
            "MEGU_ALLOW_ENTITY_RADAR",
        ];
        let saved_env: Vec<Option<std::ffi::OsString>> = ENVS.iter().map(env::var_os).collect();
        let saved_policy = live_server_policy()
            .lock_unpoison()
            .clone();
        for name in ENVS {
            env::remove_var(name);
        }
        let restore = |saved_env: &[Option<std::ffi::OsString>],
                       saved_policy: &LiveServerPolicy| {
            *live_server_policy()
                .lock_unpoison() = saved_policy.clone();
            for (name, value) in ENVS.iter().zip(saved_env) {
                match value {
                    Some(v) => env::set_var(name, v),
                    None => env::remove_var(name),
                }
            }
        };
        // Default: unrestricted + env unset → vanilla-permissive, zero codes.
        let policy = map_fair_play_policy();
        assert!(!policy.fair_play);
        assert!(map_fair_play_join_chats(&policy).is_empty());
        // fair_play with all features allowed → the reset signal only.
        live_server_policy()
            .lock_unpoison()
            .minimap_mode = "fair_play".to_owned();
        let policy = map_fair_play_policy();
        assert!(policy.fair_play);
        assert_eq!(policy.control, "§r§e§s§e§t§x§a§e§r§o");
        assert_eq!(map_fair_play_join_chats(&policy).len(), 1);
        // Denying mob radar adds the selective code after the reset.
        live_server_policy()
            .lock_unpoison()
            .allow_mob_radar = false;
        let policy = map_fair_play_policy();
        assert_eq!(
            policy.control,
            "§r§e§s§e§t§x§a§e§r§o§n§o§e§n§t§i§t§y§r§a§d§a§r§x§a§e§r§o"
        );
        // Denying everything under fair_play collapses to the full lock.
        live_server_policy()
            .lock_unpoison()
            .allow_cave_map = false;
        let policy = map_fair_play_policy();
        assert_eq!(policy.control, "§f§a§i§r§x§a§e§r§o");
        // `disabled` is the full lock on its own.
        {
            let mut p = live_server_policy()
                .lock_unpoison();
            p.minimap_mode = "disabled".to_owned();
            p.allow_cave_map = true;
            p.allow_mob_radar = true;
        }
        let policy = map_fair_play_policy();
        assert_eq!(policy.control, "§f§a§i§r§x§a§e§r§o");
        // The env flag still forces the lock under an unrestricted policy.
        {
            let mut p = live_server_policy()
                .lock_unpoison();
            p.minimap_mode = "unrestricted".to_owned();
        }
        env::set_var("MEGU_FAIR_PLAY", "1");
        let policy = map_fair_play_policy();
        assert_eq!(policy.control, "§f§a§i§r§x§a§e§r§o");
        env::remove_var("MEGU_FAIR_PLAY");
        // `max_frame_mib` scales the decompressed frame bound.
        live_server_policy()
            .lock_unpoison()
            .max_frame_mib = 8;
        assert_eq!(live_play_frame_bound(), (8usize << 20) - 1);
        live_server_policy()
            .lock_unpoison()
            .max_frame_mib = 2;
        assert_eq!(live_play_frame_bound(), ingress_guard::MAX_PLAY_FRAME);
        restore(&saved_env, &saved_policy);
    }

}

#[cfg(test)]
mod xplat2_tests {
    use crate::os_fill_random;

    #[test]
    fn xplat2_os_fill_random_produces_non_zero_entropy() {
        let mut a = [0u8; 32];
        let mut b = [0u8; 32];
        assert!(os_fill_random(&mut a), "OS entropy source must fill");
        assert!(os_fill_random(&mut b), "OS entropy source must fill");
        assert!(
            a.iter().any(|&x| x != 0),
            "filled buffer must not stay zeroed"
        );
        assert_ne!(a, b, "two consecutive draws must differ");
    }
}

#[cfg(test)]
mod vanilla_leash_tests {
    use crate::*;

    fn vl_deadline() -> Instant {
        Instant::now() + Duration::from_secs(5)
    }

    fn vl_spawn_mob(etype: i64, pos: (f64, f64, f64)) -> Arc<Mob> {
        let mob = new_live_mob(
            etype,
            DimId::Overworld,
            (pos.0, pos.1, pos.2, 0.0, 0.0),
            8.0,
            None,
        );
        mobs()
            .lock_unpoison()
            .push(mob.clone());
        mob
    }

    /// A registered, tracking client: in `clients()` with the entity marked
    /// `seen` so the broadcast helpers write onto its socket pair.
    fn vl_client(eid: i32, pos: (f64, f64, f64)) -> (Arc<Client>, TcpStream) {
        let (mut client, peer) = effect_tests::client_pair();
        client.eid = eid;
        *client.pos_guard() = (pos.0, pos.1, pos.2, 0.0, 0.0, true);
        let client = Arc::new(client);
        clients()
            .lock_unpoison()
            .push(client.clone());
        (client, peer)
    }

    struct VlCleanup {
        eids: Vec<i32>,
        client_eids: Vec<i32>,
    }
    impl std::ops::Drop for VlCleanup {
        fn drop(&mut self) {
            for &eid in &self.eids {
                mobs()
                    .lock_unpoison().remove_by_eid(eid);
                live_mob_states()
                    .remove(&eid);
                mob_custom_names()
                    .remove(&eid);
            }
            entity_tethers()
                .clear();
            leash_knots()
                .clear();
            drops().lock_unpoison().clear();
            let mut cls = clients().lock_unpoison();
            for &eid in &self.client_eids {
                cls.retain(|c| c.eid != eid);
            }
        }
    }

    fn vl_read(peer: &mut TcpStream) -> (i64, Vec<u8>) {
        read_packet(peer, vl_deadline()).expect("expected a packet on the wire")
    }

    #[test]
    fn vanilla_leash_set_entity_link_wire_bytes() {
        // Protocol 767 `set_entity_link` (`0x59`): two big-endian i32s,
        // attached then holding; -1 is the detach form.
        assert_eq!(
            set_entity_link_pkt(0x0102_0304, 0x0506_0708),
            vec![1, 2, 3, 4, 5, 6, 7, 8]
        );
        assert_eq!(
            set_entity_link_pkt(0x0102_0304, -1),
            vec![1, 2, 3, 4, 0xff, 0xff, 0xff, 0xff]
        );
    }

    #[test]
    fn vanilla_leash_attach_pull_snap_and_drop() {
        let _world_guard = world_guard();
        drops().lock_unpoison().clear();
        let mob = vl_spawn_mob(22, (0.0, 70.0, 8.0)); // cow, 8 blocks out
        let (client, mut peer) = vl_client(42420, (0.0, 70.0, 0.0));
        client
            .seen
            .lock_unpoison()
            .insert(mob.eid);
        let _cleanup = VlCleanup {
            eids: vec![mob.eid],
            client_eids: vec![client.eid],
        };
        let lead = name_to_item("lead").unwrap();
        client
            .inv_guard()
            .insert(36, (lead, 2, Vec::new()));

        // Right-click with a lead: tether to the player, wire 0x59(mob, player),
        // one lead consumed in survival (the slot resync packet trails it).
        assert!(leash_name_tag_interact(&client, mob.eid, 36));
        assert_eq!(
            vl_read(&mut peer),
            (0x59, set_entity_link_pkt(mob.eid, client.eid))
        );
        let (id, _) = vl_read(&mut peer); // 0x15 slot resync for the spent lead
        assert_eq!(id, 0x15);
        assert_eq!(
            client
                .inv_guard()
                .get(&36)
                .map(|s| s.1),
            Some(1)
        );
        {
            let tethers = entity_tethers();
            let t = tethers.get(&mob.eid).expect("tether recorded");
            assert_eq!(t.anchor, TetherAnchor::Entity(client.eid));
            assert_eq!((t.max_length, t.elastic_start), (10.0, 6.0));
            assert!(t.break_on_stretch);
            assert_eq!(t.drop_item_on_break, Some(lead as i32));
        }

        // At 8 blocks the elastic band applies the vanilla impulse
        // copySign(d^2 * 0.4, d): one tick pulls 0.4 toward the holder.
        tether_tick();
        {
            let p = *mob.pos.lock_unpoison();
            assert!(
                (p.2 - 7.6).abs() < 1e-9,
                "elastic pull must move the mob 0.4 blocks, got z={}",
                p.2
            );
            assert_eq!(
                *mob.vel.lock_unpoison(),
                [0.0, 0.0, -0.4]
            );
        }
        let (id, _) = vl_read(&mut peer); // 0x70 teleport for the pull
        assert_eq!(id, 0x70);

        // Past the 10-block lead it snaps: detach on the wire and a lead drop
        // at the mob's position.
        *mob.pos.lock_unpoison() = (0.0, 70.0, 11.0, 0.0, 0.0);
        tether_tick();
        assert!(entity_tethers()
            .is_empty());
        assert_eq!(vl_read(&mut peer), (0x59, set_entity_link_pkt(mob.eid, -1)));
        let ds = drops().lock_unpoison();
        assert_eq!(ds.len(), 1);
        assert_eq!((ds[0].item, ds[0].cnt), (lead, 1));
        assert!(
            (ds[0].x - 0.0).abs() <= 1.6 && (ds[0].z - 11.0).abs() <= 1.6 && ds[0].y == 70.0,
            "leash drop scatters within spawnAtLocation reach, got {:?}",
            (ds[0].x, ds[0].y, ds[0].z)
        );
    }

    #[test]
    fn vanilla_leash_chain_tether_clamps_at_max_length() {
        let _world_guard = world_guard();
        drops().lock_unpoison().clear();
        let mob = vl_spawn_mob(22, (20.0, 70.0, 0.0));
        let (client, _peer) = vl_client(42421, (0.0, 70.0, 0.0));
        let _cleanup = VlCleanup {
            eids: vec![mob.eid],
            client_eids: vec![client.eid],
        };
        entity_tethers()
            .insert(
                mob.eid,
                EntityTether {
                    target_eid: mob.eid,
                    anchor: TetherAnchor::Entity(client.eid),
                    max_length: 14.0,
                    elastic_start: 6.0,
                    break_on_stretch: false,
                    drop_item_on_break: None,
                },
            );
        tether_tick();
        // 20 > 14, non-breaking: pulled onto the 14-block sphere, still held.
        let p = *mob.pos.lock_unpoison();
        assert!(
            (p.0 - 14.0).abs() < 1e-9,
            "clamped to max_length, x={}",
            p.0
        );
        assert!(entity_tethers()
            .contains_key(&mob.eid));
        assert!(drops().lock_unpoison().is_empty());
        // A second tick at exactly max_length leaves the tether intact.
        tether_tick();
        assert!(entity_tethers()
            .contains_key(&mob.eid));
    }

    #[test]
    fn vanilla_leash_fence_hitch_reanchors_and_knot_break_detaches() {
        let _world_guard = world_guard();
        drops().lock_unpoison().clear();
        let mob = vl_spawn_mob(87, (2.0, 70.0, 2.0)); // sheep
        let (client, mut peer) = vl_client(42422, (0.0, 70.0, 0.0));
        {
            let mut seen = client.seen.lock_unpoison();
            seen.insert(mob.eid);
        }
        let _cleanup = VlCleanup {
            eids: vec![mob.eid],
            client_eids: vec![client.eid],
        };
        attach_tether(vanilla_lead_tether(
            mob.eid,
            TetherAnchor::Entity(client.eid),
        ));
        assert_eq!(
            vl_read(&mut peer),
            (0x59, set_entity_link_pkt(mob.eid, client.eid))
        );

        // Hitch to a fence: one knot entity is created at the block and the
        // tether re-anchors to it on the wire.
        assert!(hitch_player_tethers(
            client.eid,
            DimId::Overworld,
            (5, 70, 5)
        ));
        let knot = knot_eid_at(DimId::Overworld, (5, 70, 5)).expect("knot spawned");
        client
            .seen
            .lock_unpoison()
            .insert(knot);
        assert_eq!(
            vl_read(&mut peer),
            (0x59, set_entity_link_pkt(mob.eid, knot))
        );
        {
            let tethers = entity_tethers();
            assert_eq!(
                tethers.get(&mob.eid).map(|t| t.anchor),
                Some(TetherAnchor::FenceKnot {
                    dim: DimId::Overworld,
                    pos: (5, 70, 5),
                    knot_eid: knot,
                })
            );
        }
        // A second hitch reuses the knot rather than spawning another.
        attach_tether(vanilla_lead_tether(
            mob.eid,
            TetherAnchor::Entity(client.eid),
        ));
        let _ = vl_read(&mut peer);
        assert!(hitch_player_tethers(
            client.eid,
            DimId::Overworld,
            (5, 70, 5)
        ));
        assert_eq!(knot_eid_at(DimId::Overworld, (5, 70, 5)), Some(knot));
        let _ = vl_read(&mut peer); // re-anchor 0x59

        // Breaking the knot detaches the tether, drops the lead at the mob and
        // destroys the knot entity for its trackers.
        assert!(break_leash_knot(knot));
        assert!(entity_tethers()
            .is_empty());
        assert_eq!(vl_read(&mut peer), (0x59, set_entity_link_pkt(mob.eid, -1)));
        assert_eq!(vl_read(&mut peer), (0x42, remove_entities_payload(&[knot])));
        let ds = drops().lock_unpoison();
        assert_eq!(ds.len(), 1);
        assert_eq!(ds[0].item, name_to_item("lead").unwrap());
    }

    /// `LeashFenceKnotEntity.survives` is
    /// `level().getBlockState(blockPosition()).is(BlockTags.FENCES)`. The knot
    /// therefore reads the `minecraft:fences` tag: a member of the tag holds it
    /// and any block outside the tag drops it. The block-id name shape is not
    /// the rule, so a pack's own fence — a tag member whose id need not end in
    /// `_fence` — survives here while the old suffix check killed it.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn leash_knot_uses_the_fence_tag() {
        let _world_guard = world_guard();
        let reg = breg().expect("vanilla block data");
        let fence = reg.state_of("minecraft:oak_fence", None);
        let stone = reg.state_of("minecraft:stone", None);
        assert!(
            reg.in_tag(fence, "minecraft:fences"),
            "oak_fence is a member of the fences tag"
        );
        assert!(
            !reg.in_tag(stone, "minecraft:fences"),
            "stone is outside the fences tag"
        );
        let tagged = (8, 70, 8);
        let untagged = (12, 70, 12);
        set_block_dim(DimId::Overworld, tagged.0, tagged.1, tagged.2, fence);
        set_block_dim(DimId::Overworld, untagged.0, untagged.1, untagged.2, stone);
        let (on_tag, off_tag) = (42_501, 42_502);
        leash_knots()
            .extend([
                (on_tag, (DimId::Overworld, tagged)),
                (off_tag, (DimId::Overworld, untagged)),
            ]);
        tether_tick();
        let surviving = leash_knots()
            .get(&on_tag)
            .copied();
        assert_eq!(
            surviving,
            Some((DimId::Overworld, tagged)),
            "a knot on a tagged fence survives the tick"
        );
        assert!(
            !leash_knots()
                .contains_key(&off_tag),
            "a knot on a block outside the fences tag dies the same tick"
        );
        leash_knots()
            .clear();
        set_block_dim(
            DimId::Overworld,
            untagged.0,
            untagged.1,
            untagged.2,
            reg.state_of("minecraft:air", None),
        );
    }

    #[test]
    fn vanilla_leash_name_tag_renames_and_consumes() {
        let _world_guard = world_guard();
        let mob = vl_spawn_mob(77, (1.0, 70.0, 1.0)); // pig
        let (client, mut peer) = vl_client(42423, (0.0, 70.0, 0.0));
        client
            .seen
            .lock_unpoison()
            .insert(mob.eid);
        let _cleanup = VlCleanup {
            eids: vec![mob.eid],
            client_eids: vec![client.eid],
        };
        let tag = name_to_item("name_tag").unwrap();
        // An unrenamed tag does nothing.
        client
            .inv_guard()
            .insert(36, (tag, 1, Vec::new()));
        assert!(!leash_name_tag_interact(&client, mob.eid, 36));
        // A renamed tag applies the custom name and is consumed in survival.
        client
            .inv_guard()
            .insert(36, (tag, 1, vec![(COMP_CUSTOM_NAME, nbt_string("Bessie"))]));
        assert!(leash_name_tag_interact(&client, mob.eid, 36));
        assert_eq!(
            mob_custom_names()
                .get(&mob.eid)
                .cloned(),
            Some("Bessie".to_string())
        );
        let (id, body) = vl_read(&mut peer);
        assert_eq!(id, 0x58);
        assert_eq!(body, mob_custom_name_meta_pkt(mob.eid, "Bessie"));
        // Slot 2 (Optional<TextComponent>, serializer 6) carries the name;
        // Vanilla NameTagItem does not set slot 3 (CustomNameVisible) unless
        // explicitly enabled via NBT.
        let mut sl = &body[..];
        let _eid = read_varint(&mut sl).unwrap();
        assert_eq!(&sl[..4], &[2, 6, 1, 8]);
        let name_len = u16::from_be_bytes(sl[4..6].try_into().unwrap()) as usize;
        assert_eq!(&sl[6..6 + name_len], b"Bessie");
        assert_eq!(&sl[6 + name_len..], &[0xff]);
        // When CustomNameVisible: 1b is explicitly set, slot 3 is emitted.
        data_entity_extras()
            .insert(
                format!("e:{}", mob.eid),
                ExecTag::Compound(std::collections::BTreeMap::from([(
                    crate::nbt::NbtString::text("CustomNameVisible"),
                    ExecTag::Byte(1),
                )])),
            );
        let visible_body = mob_custom_name_meta_pkt(mob.eid, "Bessie");
        let mut vsl = &visible_body[..];
        assert!(read_varint(&mut vsl).is_some());
        assert_eq!(&vsl[6 + name_len..], &[3, 8, 1, 0xff]);
        data_entity_extras()
            .remove(&format!("e:{}", mob.eid));
        assert!(client
            .inv_guard()
            .get(&36)
            .is_none());
    }

    #[test]
    fn vanilla_leash_disconnect_detaches_held_leads() {
        let _world_guard = world_guard();
        drops().lock_unpoison().clear();
        let mob = vl_spawn_mob(22, (4.0, 70.0, 4.0));
        let (client, mut peer) = vl_client(42424, (0.0, 70.0, 0.0));
        client
            .seen
            .lock_unpoison()
            .insert(mob.eid);
        let _cleanup = VlCleanup {
            eids: vec![mob.eid],
            client_eids: vec![client.eid],
        };
        attach_tether(vanilla_lead_tether(
            mob.eid,
            TetherAnchor::Entity(client.eid),
        ));
        assert_eq!(
            vl_read(&mut peer),
            (0x59, set_entity_link_pkt(mob.eid, client.eid))
        );
        // The disconnect path calls detach_tethers_involving: held leads
        // detach with the wire form and drop at the mob.
        detach_tethers_involving(client.eid, None);
        assert!(entity_tethers()
            .is_empty());
        assert_eq!(vl_read(&mut peer), (0x59, set_entity_link_pkt(mob.eid, -1)));
        let ds = drops().lock_unpoison();
        assert_eq!(ds.len(), 1);
        assert_eq!(ds[0].item, name_to_item("lead").unwrap());
        assert!(
            (ds[0].x - 4.0).abs() <= 1.6
                && (ds[0].z - 4.0).abs() <= 1.6
                && ds[0].y <= 71.0
                && ds[0].y > -64.0,
            "leash drop scatters within spawnAtLocation reach, got {:?}",
            (ds[0].x, ds[0].y, ds[0].z)
        );
    }
}

#[cfg(test)]
mod issue88_seed_mobs_tests {
    use crate::*;

    /// Issue #88: startup seeding is opt-in. `seed_debug_mobs(false)` leaves
    /// an empty world with zero debug mobs; `true` seeds the fixed pair, and
    /// a second call never re-seeds.
    #[test]
    fn seed_debug_mobs_off_by_default_and_only_into_empty_world() {
        let _world_guard = world_guard();
        let saved = std::mem::take(&mut *mobs().lock_unpoison());
        seed_debug_mobs(false);
        assert_eq!(mobs().lock_unpoison().len(), 0);
        seed_debug_mobs(true);
        assert_eq!(mobs().lock_unpoison().len(), 4);
        seed_debug_mobs(true);
        assert_eq!(mobs().lock_unpoison().len(), 4);
        let mut ms = mobs().lock_unpoison();
        ms.clear();
        ms.extend(saved);
    }
}

