// SPDX-License-Identifier: LGPL-3.0-or-later
#[cfg(all(test, megu_vanilla_data))]
mod wave49_phase7_parity_tests {
    use crate::*;

    #[test]
    fn wave49_tripwire_hook_attaches_and_powers_on_player_contact() {
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let (bx, by, bz) = (9_440_000, 140, 9_440_000);
        let air = reg.state_of("minecraft:air", None);
        let stone = reg.state_of("minecraft:stone", None);
        let hook_e = reg.with_prop(
            reg.state_of("minecraft:tripwire_hook", None),
            "facing",
            "east",
        );
        let hook_w = reg.with_prop(
            reg.state_of("minecraft:tripwire_hook", None),
            "facing",
            "west",
        );
        let tripwire = reg.state_of("minecraft:tripwire", None);
        let wire = reg.state_of("minecraft:redstone_wire", None);

        let old_rs = std::mem::take(&mut *live_redstone().lock_unpoison());
        let old_clients = std::mem::take(&mut *clients().lock_unpoison());

        set_block_dim(dim, bx, by, bz, stone);
        set_block_dim(dim, bx + 4, by, bz, stone);
        set_block_dim(dim, bx + 1, by, bz, hook_e);
        set_block_dim(dim, bx + 3, by, bz, hook_w);
        set_block_dim(dim, bx + 1, by, bz - 1, wire);
        // Placing tripwire between facing hooks must attach both hooks and the tripwire.
        set_block_dim(dim, bx + 2, by, bz, tripwire);

        let hw_att = reg.get_prop(block_at_dim(dim, bx + 1, by, bz), "attached");
        let he_att = reg.get_prop(block_at_dim(dim, bx + 3, by, bz), "attached");
        let tw_att = reg.get_prop(block_at_dim(dim, bx + 2, by, bz), "attached");

        // Place a survival player inside the tripwire cell and run pressure_plate_tick.
        let (c, _rx) = effect_tests::client_pair();
        *c.dim_guard() = dim;
        c.gm.set(0);
        *c.pos_guard() =
            (f64::from(bx + 2) + 0.5, f64::from(by), f64::from(bz) + 0.5, 0.0, 0.0, true);
        clients().lock_unpoison().push(Arc::new(c));
        pressure_plate_tick();

        let hw_pow = reg.get_prop(block_at_dim(dim, bx + 1, by, bz), "powered");
        let he_pow = reg.get_prop(block_at_dim(dim, bx + 3, by, bz), "powered");
        let tw_pow = reg.get_prop(block_at_dim(dim, bx + 2, by, bz), "powered");
        let wire_pow = reg.get_prop(block_at_dim(dim, bx + 1, by, bz - 1), "power");

        for dx in 0..=4 {
            set_block_dim(dim, bx + dx, by, bz, air);
        }
        set_block_dim(dim, bx + 1, by, bz - 1, air);
        *clients().lock_unpoison() = old_clients;
        *live_redstone().lock_unpoison() = old_rs;
        active_tripwires().clear();

        assert_eq!(hw_att.as_deref(), Some("true"), "west hook must attach");
        assert_eq!(he_att.as_deref(), Some("true"), "east hook must attach");
        assert_eq!(tw_att.as_deref(), Some("true"), "tripwire must attach");
        assert_eq!(hw_pow.as_deref(), Some("true"), "west hook must power");
        assert_eq!(he_pow.as_deref(), Some("true"), "east hook must power");
        assert_eq!(tw_pow.as_deref(), Some("true"), "tripwire must power");
        assert_eq!(wire_pow.as_deref(), Some("15"), "adjacent redstone_wire must reach 15");
    }

    #[test]
    fn wave49_weighted_pressure_plate_counts_dropped_items_and_powers_wire() {
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let (bx, by, bz) = (9_441_000, 140, 9_441_000);
        let air = reg.state_of("minecraft:air", None);
        let light = reg.state_of("minecraft:light_weighted_pressure_plate", None);
        let heavy = reg.state_of("minecraft:heavy_weighted_pressure_plate", None);
        let wire = reg.state_of("minecraft:redstone_wire", None);

        let old_rs = std::mem::take(&mut *live_redstone().lock_unpoison());
        let old_drops = std::mem::take(&mut *drops().lock_unpoison());
        let old_pw = std::mem::take(&mut *powered_plates().lock_unpoison());

        set_block_dim(dim, bx, by, bz, light);
        set_block_dim(dim, bx + 1, by, bz, wire);
        set_block_dim(dim, bx + 4, by, bz, heavy);

        let stone_item = name_to_item("stone").unwrap_or(1);
        let eid1 = drop_spawn_scattered(
            dim,
            f64::from(bx) + 0.5,
            f64::from(by) + 0.05,
            f64::from(bz) + 0.5,
            stone_item,
            1,
            Vec::new(),
            0,
            None,
            None,
        );
        // Clamp drop exactly inside the plate cell (drop_spawn_scattered adds small scatter).
        if let Some(d) = drops().lock_unpoison().iter_mut().find(|d| d.eid == eid1) {
            d.x = f64::from(bx) + 0.5;
            d.y = f64::from(by) + 0.05;
            d.z = f64::from(bz) + 0.5;
        }
        pressure_plate_tick();

        let light_pow = reg.get_prop(block_at_dim(dim, bx, by, bz), "power");
        let wire_pow = reg.get_prop(block_at_dim(dim, bx + 1, by, bz), "power");

        // Heavy weighted formula: 1..=10 -> 1, 11 -> 2, 0 -> 0.
        let (heavy_1, _) = plate_state_for_occupancy(reg, heavy, PlateOccupancy { living: 0, total: 1 })
            .expect("heavy plate state");
        let (heavy_11, _) = plate_state_for_occupancy(reg, heavy, PlateOccupancy { living: 0, total: 11 })
            .expect("heavy plate state");
        let heavy_pow_1 = reg.get_prop(heavy_1, "power");
        let heavy_pow_11 = reg.get_prop(heavy_11, "power");

        set_block_dim(dim, bx, by, bz, air);
        set_block_dim(dim, bx + 1, by, bz, air);
        set_block_dim(dim, bx + 4, by, bz, air);
        *drops().lock_unpoison() = old_drops;
        *powered_plates().lock_unpoison() = old_pw;
        *live_redstone().lock_unpoison() = old_rs;

        assert_eq!(light_pow.as_deref(), Some("1"), "1 item on light plate must emit power 1");
        assert_eq!(wire_pow.as_deref(), Some("1"), "adjacent wire must receive power 1");
        assert_eq!(heavy_pow_1.as_deref(), Some("1"), "1 item on heavy plate must emit power 1");
        assert_eq!(heavy_pow_11.as_deref(), Some("2"), "11 items on heavy plate must emit power 2");
    }

    #[test]
    fn wave49_jukebox_emits_direct_redstone_power_15_while_playing() {
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let (bx, by, bz) = (9_442_000, 140, 9_442_000);
        let air = reg.state_of("minecraft:air", None);
        let jukebox = reg.state_of("minecraft:jukebox", None);
        let wire = reg.state_of("minecraft:redstone_wire", None);
        let key = (dim, bx, by, bz);

        let old_rs = std::mem::take(&mut *live_redstone().lock_unpoison());
        set_block_dim(dim, bx, by, bz, jukebox);
        set_block_dim(dim, bx - 1, by, bz, wire);

        let wire_before = reg.get_prop(block_at_dim(dim, bx - 1, by, bz), "power");

        let disc_item = name_to_item("music_disc_cat").expect("music_disc_cat item");
        let (c, _rx) = effect_tests::client_pair();
        *c.dim_guard() = dim;
        c.gm.set(0);
        c.inv_guard().insert(36, (disc_item, 1, Vec::new()));

        let inserted = open_live_block_menu_for_hit(
            &c,
            key,
            block_at_dim(dim, bx, by, bz),
            0,
            true,
            None,
        );
        let wire_playing = reg.get_prop(block_at_dim(dim, bx - 1, by, bz), "power");

        // Eject disc with empty hand -> wire power returns to 0.
        let ejected = open_live_block_menu_for_hit(
            &c,
            key,
            block_at_dim(dim, bx, by, bz),
            0,
            true,
            None,
        );
        let wire_after_eject = reg.get_prop(block_at_dim(dim, bx - 1, by, bz), "power");

        unified_block_entities().lock_unpoison().remove(key);
        set_block_dim(dim, bx, by, bz, air);
        set_block_dim(dim, bx - 1, by, bz, air);
        *live_redstone().lock_unpoison() = old_rs;

        assert!(inserted && ejected, "jukebox insert and eject must succeed");
        assert_eq!(wire_before.as_deref(), Some("0"));
        assert_eq!(wire_playing.as_deref(), Some("15"), "playing jukebox must power adjacent wire to 15");
        assert_eq!(wire_after_eject.as_deref(), Some("0"), "ejected jukebox must stop powering wire");
    }

    #[test]
    fn wave49_copper_wax_consumes_honeycomb_in_survival() {
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let (bx, by, bz) = (9_443_000, 140, 9_443_000);
        let air = reg.state_of("minecraft:air", None);
        let copper = reg.state_of("minecraft:copper_block", None);
        set_block_dim(dim, bx, by, bz, copper);

        let honeycomb = name_to_item("honeycomb").expect("honeycomb item");
        let (c, _rx) = effect_tests::client_pair();
        let c = Arc::new(c);
        *c.dim_guard() = dim;
        c.gm.set(0);
        c.inv_guard().insert(36, (honeycomb, 4, Vec::new()));

        let ok = try_tool_block_use(&c, dim, (bx, by, bz), 1, 0, 1, &|pos, st| {
            set_block_dim(dim, pos.0, pos.1, pos.2, st);
            true
        });
        let block_after = reg.name_of(block_at_dim(dim, bx, by, bz)).to_string();
        let count_after = c.inv_guard().get(&36).map_or(0, |s| s.1);

        set_block_dim(dim, bx, by, bz, air);

        assert!(ok, "honeycomb waxing must succeed");
        assert_eq!(block_after, "minecraft:waxed_copper_block");
        assert_eq!(count_after, 3, "waxing in survival must consume 1 honeycomb (4 -> 3)");
    }

    #[test]
    fn wave49_sugar_cane_and_cactus_support_cascade() {
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let (bx, by, bz) = (9_444_000, 140, 9_444_000);
        let air = reg.state_of("minecraft:air", None);
        let sand = reg.state_of("minecraft:sand", None);
        let water = reg.state_of("minecraft:water", None);
        let stone = reg.state_of("minecraft:stone", None);
        let cane = reg.state_of("minecraft:sugar_cane", None);
        let cactus = reg.state_of("minecraft:cactus", None);

        // 1) 3-tall sugar cane: breaking bottom must cascade upward to y+1 and y+2.
        set_block_dim(dim, bx, by - 1, bz, sand);
        set_block_dim(dim, bx + 1, by - 1, bz, water);
        set_block_dim(dim, bx, by, bz, cane);
        set_block_dim(dim, bx, by + 1, bz, cane);
        set_block_dim(dim, bx, by + 2, bz, cane);
        set_block_dim(dim, bx, by, bz, air);

        let cane_y1 = reg.name_of(block_at_dim(dim, bx, by + 1, bz)).to_string();
        let cane_y2 = reg.name_of(block_at_dim(dim, bx, by + 2, bz)).to_string();

        // 2) 2-tall cactus: placing solid stone horizontally adjacent must break both cells.
        let cx = bx + 5;
        set_block_dim(dim, cx, by - 1, bz, sand);
        set_block_dim(dim, cx, by, bz, cactus);
        set_block_dim(dim, cx, by + 1, bz, cactus);
        set_block_dim(dim, cx + 1, by, bz, stone);

        let cac_y0 = reg.name_of(block_at_dim(dim, cx, by, bz)).to_string();
        let cac_y1 = reg.name_of(block_at_dim(dim, cx, by + 1, bz)).to_string();

        for (x, y, z) in [
            (bx, by - 1, bz),
            (bx + 1, by - 1, bz),
            (bx, by, bz),
            (bx, by + 1, bz),
            (bx, by + 2, bz),
            (cx, by - 1, bz),
            (cx, by, bz),
            (cx, by + 1, bz),
            (cx + 1, by, bz),
        ] {
            set_block_dim(dim, x, y, z, air);
        }

        assert_eq!(cane_y1, "minecraft:air", "sugar_cane y+1 must cascade-break");
        assert_eq!(cane_y2, "minecraft:air", "sugar_cane y+2 must cascade-break");
        assert_eq!(cac_y0, "minecraft:air", "cactus y0 must break when solid block placed adjacent");
        assert_eq!(cac_y1, "minecraft:air", "cactus y+1 must cascade-break");
    }

    #[test]
    fn wave49_item_frame_interact_rotates_and_updates_wall_comparator() {
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let (bx, by, bz) = (9_445_000, 140, 9_445_000);
        let air = reg.state_of("minecraft:air", None);
        let stone = reg.state_of("minecraft:stone", None);
        let comp = reg.with_prop(
            reg.with_prop(reg.state_of("minecraft:comparator", None), "facing", "south"),
            "mode",
            "compare",
        );
        let wire = reg.state_of("minecraft:redstone_wire", None);

        let old_rs = std::mem::take(&mut *live_redstone().lock_unpoison());
        let old_frames = std::mem::take(&mut generated_content().lock_unpoison().frames);

        set_block_dim(dim, bx, by, bz, stone);
        set_block_dim(dim, bx, by, bz - 1, comp);
        set_block_dim(dim, bx, by, bz - 2, wire);

        let placed = place_item_frame(reg, dim, (bx, by, bz), 3, DecorationItem::ItemFrame);
        let frame_eid = generated_content()
            .lock_unpoison()
            .frames
            .last()
            .map(|f| f.eid);

        let diamond = name_to_item("diamond").expect("diamond item");
        let (c, _rx) = effect_tests::client_pair();
        let c = Arc::new(c);
        *c.dim_guard() = dim;
        c.gm.set(0);
        *c.pos_guard() =
            (f64::from(bx) + 0.5, f64::from(by), f64::from(bz + 2) + 0.5, 180.0, 0.0, true);
        c.inv_guard().insert(36, (diamond, 1, Vec::new()));

        let mut ins_ok = false;
        let mut count_after_ins = 99u8;
        let mut wire_after_ins = None;
        let mut wire_after_rot = None;
        if let Some(eid) = frame_eid {
            ins_ok = frame_interact(&c, eid, 36);
            count_after_ins = c.inv_guard().get(&36).map_or(0, |s| s.1);
            // Advance 2 game ticks for the comparator scheduled tick.
            for _ in 0..3 {
                TICK_IDX.fetch_add(1, Ordering::Relaxed);
                live_redstone_tick();
            }
            wire_after_ins = reg.get_prop(block_at_dim(dim, bx, by, bz - 2), "power");

            frame_interact(&c, eid, 36);
            for _ in 0..3 {
                TICK_IDX.fetch_add(1, Ordering::Relaxed);
                live_redstone_tick();
            }
            wire_after_rot = reg.get_prop(block_at_dim(dim, bx, by, bz - 2), "power");
        }

        generated_content().lock_unpoison().frames = old_frames;
        set_block_dim(dim, bx, by, bz, air);
        set_block_dim(dim, bx, by, bz - 1, air);
        set_block_dim(dim, bx, by, bz - 2, air);
        *live_redstone().lock_unpoison() = old_rs;

        assert!(placed && frame_eid.is_some(), "item frame must place on south wall face");
        assert!(ins_ok, "inserting item into frame must succeed");
        assert_eq!(count_after_ins, 0, "inserting diamond must consume 1 in survival");
        assert_eq!(wire_after_ins.as_deref(), Some("1"), "comparator wire must read 1 after insert");
        assert_eq!(wire_after_rot.as_deref(), Some("2"), "comparator wire must read 2 after rotate");
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn wave52_scaffolding_bamboo_kelp_support_cascade() {
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let (bx, by, bz) = (9_450_000, 140, 9_450_000);
        let air = reg.state_of("minecraft:air", None);
        let dirt = reg.state_of("minecraft:dirt", None);
        let stone = reg.state_of("minecraft:stone", None);
        let water = reg.state_of("minecraft:water", None);
        let scaff = reg.state_of("minecraft:scaffolding", None);
        let bamboo = reg.state_of("minecraft:bamboo", None);
        let kelp_plant = reg.state_of("minecraft:kelp_plant", None);
        let kelp = reg.state_of("minecraft:kelp", None);

        // 1) Scaffolding 3-tall tower on stone: breaking bottom cascades to y+1 and y+2.
        set_block_dim(dim, bx, by - 1, bz, stone);
        set_block_dim(dim, bx, by, bz, reg.with_prop(scaff, "distance", "0"));
        set_block_dim(dim, bx, by + 1, bz, reg.with_prop(scaff, "distance", "0"));
        set_block_dim(dim, bx, by + 2, bz, reg.with_prop(scaff, "distance", "0"));
        set_block_dim(dim, bx, by, bz, air);
        let sc1 = reg.name_of(block_at_dim(dim, bx, by + 1, bz)).to_string();
        let sc2 = reg.name_of(block_at_dim(dim, bx, by + 2, bz)).to_string();

        // 2) Bamboo 3-tall stalk: breaking bottom cascades to y+1 and y+2.
        let ax = bx + 4;
        set_block_dim(dim, ax, by - 1, bz, dirt);
        set_block_dim(dim, ax, by, bz, bamboo);
        set_block_dim(dim, ax, by + 1, bz, bamboo);
        set_block_dim(dim, ax, by + 2, bz, bamboo);
        set_block_dim(dim, ax, by, bz, air);
        let bm1 = reg.name_of(block_at_dim(dim, ax, by + 1, bz)).to_string();
        let bm2 = reg.name_of(block_at_dim(dim, ax, by + 2, bz)).to_string();

        // 3) Kelp 3-tall stalk: breaking bottom to water cascades upper kelp to water.
        let kx = bx + 8;
        set_block_dim(dim, kx, by - 1, bz, stone);
        set_block_dim(dim, kx, by, bz, kelp_plant);
        set_block_dim(dim, kx, by + 1, bz, kelp_plant);
        set_block_dim(dim, kx, by + 2, bz, kelp);
        set_block_dim(dim, kx, by, bz, water);
        let kp1 = reg.name_of(block_at_dim(dim, kx, by + 1, bz)).to_string();
        let kp2 = reg.name_of(block_at_dim(dim, kx, by + 2, bz)).to_string();

        for (x, y, z) in [
            (bx, by, bz), (bx, by + 1, bz), (bx, by + 2, bz),
            (ax, by - 1, bz), (ax, by, bz), (ax, by + 1, bz), (ax, by + 2, bz),
            (kx, by - 1, bz), (kx, by, bz), (kx, by + 1, bz), (kx, by + 2, bz),
        ] {
            set_block_dim(dim, x, y, z, air);
        }

        assert_eq!(sc1, "minecraft:air");
        assert_eq!(sc2, "minecraft:air");
        assert_eq!(bm1, "minecraft:air");
        assert_eq!(bm2, "minecraft:air");
        assert_eq!(kp1, "minecraft:water");
        assert_eq!(kp2, "minecraft:water");
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn wave52_snow_layer_stack_to_eight() {
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let (bx, by, bz) = (9_451_000, 140, 9_451_000);
        let air = reg.state_of("minecraft:air", None);
        let snow_item = name_to_item("snow").expect("snow item");
        let snow1 = reg.with_prop(reg.state_of("minecraft:snow", None), "layers", "1");
        let snow7 = reg.with_prop(reg.state_of("minecraft:snow", None), "layers", "7");

        set_block_dim(dim, bx, by, bz, snow1);
        set_block_dim(dim, bx + 2, by, bz, snow7);

        let (c, _rx) = effect_tests::client_pair();
        let c = Arc::new(c);
        *c.dim_guard() = dim;
        c.gm.set(0);
        c.inv_guard().insert(36, (snow_item, 4, Vec::new()));

        let ok1 = try_live_block_placement(&c, (dim, bx, by, bz), 1, (0.5, 0.125, 0.5), 0, snow_item, snow1);
        let l1 = reg.get_prop(block_at_dim(dim, bx, by, bz), "layers");
        let ok2 = try_live_block_placement(&c, (dim, bx + 2, by, bz), 1, (0.5, 0.875, 0.5), 0, snow_item, snow7);
        let l2 = reg.get_prop(block_at_dim(dim, bx + 2, by, bz), "layers");

        set_block_dim(dim, bx, by, bz, air);
        set_block_dim(dim, bx + 2, by, bz, air);

        assert!(ok1 && ok2);
        assert_eq!(l1.as_deref(), Some("2"));
        assert_eq!(l2.as_deref(), Some("8"));
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn wave60_sugar_cane_placement_requires_water() {
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let (bx, by, bz) = (9_460_000, 140, 9_460_000);
        let air = reg.state_of("minecraft:air", None);
        let sand = reg.state_of("minecraft:sand", None);
        let water = reg.state_of("minecraft:water", None);
        let cane_item = name_to_item("sugar_cane").expect("sugar_cane item");

        // Dry sand at (bx, by-1, bz); wet sand at (bx+4, by-1, bz) with water at (bx+5, by-1, bz).
        set_block_dim(dim, bx, by - 1, bz, sand);
        set_block_dim(dim, bx + 4, by - 1, bz, sand);
        set_block_dim(dim, bx + 5, by - 1, bz, water);

        let (c, _rx) = effect_tests::client_pair();
        let c = Arc::new(c);
        *c.dim_guard() = dim;
        c.gm.set(0);
        c.inv_guard().insert(36, (cane_item, 4, Vec::new()));

        let ok_dry = try_live_block_placement(&c, (dim, bx, by - 1, bz), 1, (0.5, 1.0, 0.5), 0, cane_item, sand);
        let dry_after = reg.name_of(block_at_dim(dim, bx, by, bz)).to_string();
        let ok_wet = try_live_block_placement(&c, (dim, bx + 4, by - 1, bz), 1, (0.5, 1.0, 0.5), 0, cane_item, sand);
        let wet_after = reg.name_of(block_at_dim(dim, bx + 4, by, bz)).to_string();
        let cane_st = block_at_dim(dim, bx + 4, by, bz);
        let ok_top = try_live_block_placement(&c, (dim, bx + 4, by, bz), 1, (0.5, 1.0, 0.5), 0, cane_item, cane_st);
        let top_after = reg.name_of(block_at_dim(dim, bx + 4, by + 1, bz)).to_string();

        for (x, y, z) in [
            (bx, by - 1, bz),
            (bx, by, bz),
            (bx + 4, by - 1, bz),
            (bx + 5, by - 1, bz),
            (bx + 4, by, bz),
            (bx + 4, by + 1, bz),
        ] {
            set_block_dim(dim, x, y, z, air);
        }

        assert!(ok_dry && ok_wet && ok_top);
        assert_eq!(dry_after, "minecraft:air", "sugar_cane on dry sand must be rejected");
        assert_eq!(wet_after, "minecraft:sugar_cane", "sugar_cane on wet sand must place");
        assert_eq!(top_after, "minecraft:sugar_cane", "sugar_cane on sugar_cane must place");
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn wave52_beehive_bottle_and_shear() {
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let (bx, by, bz) = (9_452_000, 140, 9_452_000);
        let air = reg.state_of("minecraft:air", None);
        let hive = reg.with_prop(reg.state_of("minecraft:beehive", None), "honey_level", "5");
        set_block_dim(dim, bx, by, bz, hive);
        set_block_dim(dim, bx + 2, by, bz, hive);

        let bottle = name_to_item("glass_bottle").expect("glass_bottle");
        let honey_bottle = name_to_item("honey_bottle").expect("honey_bottle");
        let shears = name_to_item("shears").expect("shears");
        let (c, _rx) = effect_tests::client_pair();
        let c = Arc::new(c);
        *c.dim_guard() = dim;
        c.gm.set(0);
        c.inv_guard().insert(36, (bottle, 1, Vec::new()));

        let ok_bot = try_use_block_family(&c, dim, (bx, by, bz), hive, 0, 3);
        let lvl1 = reg.get_prop(block_at_dim(dim, bx, by, bz), "honey_level");
        let got_item = c.inv_guard().get(&36).map(|s| (s.0, s.1));

        c.inv_guard().insert(36, (shears, 1, Vec::new()));
        let ok_shr = try_use_block_family(&c, dim, (bx + 2, by, bz), hive, 0, 3);
        let lvl2 = reg.get_prop(block_at_dim(dim, bx + 2, by, bz), "honey_level");
        let shr_comps = c.inv_guard().get(&36).map(|s| s.2.len()).unwrap_or(0);

        set_block_dim(dim, bx, by, bz, air);
        set_block_dim(dim, bx + 2, by, bz, air);

        assert!(ok_bot && ok_shr);
        assert_eq!(lvl1.as_deref(), Some("0"));
        assert_eq!(got_item, Some((honey_bottle, 1)));
        assert_eq!(lvl2.as_deref(), Some("0"));
        assert!(shr_comps > 0, "shearing beehive must damage shears");
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn wave52_hopper_pulls_from_hopper_minecart_above() {
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let (bx, by, bz) = (9_453_000, 140, 9_453_000);
        let air = reg.state_of("minecraft:air", None);
        let hopper = reg.with_prop(reg.state_of("minecraft:hopper", None), "facing", "down");
        let rail = reg.state_of("minecraft:rail", None);
        let diamond = name_to_item("diamond").expect("diamond");
        let cart_etype = name_to_etype("hopper_minecart").expect("hopper_minecart");

        set_block_dim(dim, bx, by, bz, hopper);
        set_block_dim(dim, bx, by + 1, bz, rail);
        let mob = new_live_mob(
            cart_etype,
            dim,
            (f64::from(bx) + 0.5, f64::from(by) + 1.0625, f64::from(bz) + 0.5, 0.0, 0.0),
            6.0,
            None,
        );
        let uuid = mob.uuid;
        mobs().lock_unpoison().push(mob);
        hopper_cart_insert(uuid, diamond, 1, &Vec::new());

        let pulled = hopper_pull_dim(dim, bx, by, bz);
        let in_hopper = unified_block_entities()
            .lock_unpoison()
            .container_items((dim, bx, by, bz))
            .and_then(|m| m.get(&0))
            .map(|s| (s.0, s.1));

        mobs().lock_unpoison().retain(|m| m.uuid != uuid);
        unified_block_entities().lock_unpoison().remove((dim, bx, by, bz));
        entity_containers().lock_unpoison().remove(&EntityContainerKey::Cart(uuid));
        set_block_dim(dim, bx, by, bz, air);
        set_block_dim(dim, bx, by + 1, bz, air);

        assert!(pulled, "hopper below must pull from hopper_minecart above");
        assert_eq!(in_hopper, Some((diamond, 1)));
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn wave54_summon_villager_nbt_populates_offers_and_profession() {
        let _guard = world_guard();
        let villager_etype = name_to_etype("minecraft:villager").expect("villager");
        let emerald = name_to_item("minecraft:emerald").expect("emerald");
        let bread = name_to_item("minecraft:bread").expect("bread");
        let mob = new_live_mob(villager_etype, DimId::Overworld, (10.5, 64.0, 10.5, 0.0, 0.0), 20.0, None);
        let snbt = r#"{NoAI:1b,VillagerData:{profession:"minecraft:farmer",level:2,type:"minecraft:plains"},Offers:{Recipes:[{buy:{id:"minecraft:emerald",count:2},sell:{id:"minecraft:bread",count:4},maxUses:12,uses:0,xp:2}]}}"#;
        let mut reader = brigadier::StringReader::new(snbt);
        let tag = execute_read_snbt(&mut reader, 0).expect("valid villager snbt");
        summon_apply_mob_nbt(&mob, &tag);

        let record = live_villagers()
            .lock_unpoison()
            .remove(&mob.eid)
            .expect("villager must be registered in live_villagers");
        assert_eq!(record.profession, VillagerProfession::Farmer);
        assert_eq!(record.level() as i32, 2);
        assert_eq!(record.offers.len(), 1);
        assert_eq!(record.offers[0].cost_a.item, emerald);
        assert_eq!(record.offers[0].cost_a.count, 2);
        assert_eq!(record.offers[0].result.0, bread);
        assert_eq!(record.offers[0].result.1, 4);
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn wave54_armor_stand_interact_equips_head_slot_and_consumes_helmet() {
        let _guard = world_guard();
        let stand_etype = name_to_etype("minecraft:armor_stand").expect("armor_stand");
        let helmet = name_to_item("minecraft:iron_helmet").expect("iron_helmet");
        let stand = new_live_mob(stand_etype, DimId::Overworld, (12.5, 64.0, 12.5, 0.0, 0.0), 20.0, None);
        let stand_eid = stand.eid;
        mobs().lock_unpoison().push(stand);

        let (c, _rx) = crate::effect_tests::client_pair();
        let c = Arc::new(c);
        c.gm.set(0);
        c.inv_guard()
            .insert(36, (helmet, 1, Vec::new()));

        let handled = armor_stand_interact(&c, stand_eid, 36, Some([0.0, 1.5, 0.0]));
        let equipped = mob_equipment()
            .remove(&stand_eid)
            .map(|eq| (eq.get(EquipmentSlot::Head).0, eq.get(EquipmentSlot::Head).1));
        let remaining = c
            .inv_guard()
            .get(&36)
            .map(|s| s.1)
            .unwrap_or(0);
        mobs()
            .lock_unpoison().remove_by_eid(stand_eid);

        assert!(handled);
        assert_eq!(equipped, Some((helmet, 1)));
        assert_eq!(remaining, 0);
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn wave61_activator_rail_powers_unpowers_and_tnt_minecart_spares_rails() {
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let (bx, by, bz) = (9_461_000, 140, 9_461_000);
        let air = reg.state_of("minecraft:air", None);
        let stone = reg.state_of("minecraft:stone", None);
        let dirt = reg.state_of("minecraft:dirt", None);
        let redstone_block = reg.state_of("minecraft:redstone_block", None);
        let rail_ew = reg.with_prop(
            reg.with_prop(reg.state_of("minecraft:activator_rail", None), "shape", "east_west"),
            "powered",
            "false",
        );

        // 1) Isolated east_west activator_rail powered by adjacent redstone_block:
        //    must stay east_west, flip powered=true, queue powered=true to clients,
        //    and return to powered=false when the redstone_block is removed.
        set_block_dim(dim, bx, by - 1, bz, stone);
        set_block_dim(dim, bx, by, bz, rail_ew);
        pending_blocks().lock_unpoison().clear();
        place_block_dim(dim, bx, by, bz - 1, redstone_block);

        let rail_after_power = block_at_dim(dim, bx, by, bz);
        assert_eq!(
            reg.get_prop(rail_after_power, "shape").as_deref(),
            Some("east_west"),
            "adjacent non-rail block must not rotate an isolated east_west activator_rail"
        );
        assert_eq!(
            reg.get_prop(rail_after_power, "powered").as_deref(),
            Some("true"),
            "adjacent redstone_block must power activator_rail"
        );
        let queued_rail = pending_blocks()
            .lock_unpoison()
            .get(&(dim, bx.div_euclid(16), by.div_euclid(16), bz.div_euclid(16)))
            .and_then(|recs| {
                recs.get(&((((bx & 15) << 8) | ((bz & 15) << 4) | (by & 15)) as u16))
                    .copied()
            });
        assert_eq!(
            queued_rail,
            Some(rail_after_power),
            "pending_blocks must broadcast the post-redstone powered=true activator_rail state"
        );

        // Remove redstone_block -> activator_rail must return to powered=false.
        place_block_dim(dim, bx, by, bz - 1, air);
        let rail_after_unpower = block_at_dim(dim, bx, by, bz);
        assert_eq!(
            reg.get_prop(rail_after_unpower, "powered").as_deref(),
            Some("false"),
            "removing redstone_block must unpower activator_rail"
        );

        // 2) Chain propagation up to 8 connected activator_rails (distance 9 stays unpowered).
        for dx in 0..=9 {
            set_block_dim(dim, bx + dx, by - 1, bz, stone);
            set_block_dim(dim, bx + dx, by, bz, rail_ew);
        }
        place_block_dim(dim, bx, by, bz - 1, redstone_block);
        for dx in 0..=8 {
            assert_eq!(
                reg.get_prop(block_at_dim(dim, bx + dx, by, bz), "powered").as_deref(),
                Some("true"),
                "activator_rail at distance {dx} must be powered"
            );
        }
        assert_eq!(
            reg.get_prop(block_at_dim(dim, bx + 9, by, bz), "powered").as_deref(),
            Some("false"),
            "activator_rail at distance 9 must remain unpowered"
        );

        // 3) Primed tnt_minecart explosion must spare rails and the block directly beneath them
        //    while still destroying non-rail adjacent blocks.
        set_block_dim(dim, bx, by, bz + 1, dirt);
        let cart_etype = name_to_etype("minecraft:tnt_minecart").expect("tnt_minecart");
        let cart = new_live_mob(
            cart_etype,
            dim,
            (f64::from(bx) + 0.5, f64::from(by) + 0.1, f64::from(bz) + 0.5, 0.0, 0.0),
            6.0,
            None,
        );
        let cart_eid = cart.eid;
        mobs().lock_unpoison().push(cart);
        let cart_pos = [
            f64::from(bx) + 0.5,
            f64::from(by) + 0.1,
            f64::from(bz) + 0.5,
        ];
        for _ in 0..server_ticks(TNT_FUSE_GT) {
            w1_tick_tnt_minecarts(&[(cart_eid, dim, cart_pos)]);
        }

        let rail_post_blast = block_at_dim(dim, bx, by, bz);
        let support_post_blast = block_at_dim(dim, bx, by - 1, bz);
        let dirt_post_blast = block_at_dim(dim, bx, by, bz + 1);

        // Cleanup
        mobs()
            .lock_unpoison().remove_by_eid(cart_eid);
        tnt_minecart_fuses()
            .remove(&cart_eid);
        for dx in 0..=9 {
            set_block_dim(dim, bx + dx, by, bz, air);
            set_block_dim(dim, bx + dx, by - 1, bz, air);
        }
        set_block_dim(dim, bx, by, bz - 1, air);
        set_block_dim(dim, bx, by, bz + 1, air);

        assert_eq!(
            reg.name_of(rail_post_blast),
            "minecraft:activator_rail",
            "tnt_minecart explosion must spare the activator_rail"
        );
        assert_eq!(
            support_post_blast, stone,
            "tnt_minecart explosion must spare the block directly beneath a rail"
        );
        assert_eq!(
            dirt_post_blast, air,
            "tnt_minecart explosion must still destroy adjacent non-rail blocks"
        );
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn wave70_phase23_and_fuzz2000_engine_contracts() {
        let _guard = WORLD_TEST_LOCK.lock_unpoison();
        let reg = breg().expect("block registry");
        let dim = DimId::Overworld;
        let air = reg.state_of("minecraft:air", None);
        let stone = reg.state_of("minecraft:stone", None);

        // 1) honey_bottle converts to glass_bottle on consume.
        let honey = name_to_item("honey_bottle").expect("honey_bottle");
        let glass = name_to_item("glass_bottle").expect("glass_bottle");
        let fc = stack_food(&(honey, 1, Vec::new())).expect("honey food");
        assert_eq!(fc.converts_to.0, glass);
        assert_eq!(fc.converts_to.1, 1);

        // 2) Burning projectile ignites unlit campfire and primes TNT.
        let (bx, by, bz) = (9_700_000, 140, 9_700_000);
        let unlit_camp = reg.with_prop(reg.state_of("minecraft:campfire", None), "lit", "false");
        let tnt = reg.state_of("minecraft:tnt", None);
        set_block_dim(dim, bx, by, bz, unlit_camp);
        set_block_dim(dim, bx + 2, by, bz, tnt);
        assert!(ignite_block_from_burning_projectile(reg, dim, bx, by, bz));
        assert_eq!(
            reg.get_prop(block_at_dim(dim, bx, by, bz), "lit").as_deref(),
            Some("true")
        );
        let primed_before = primed().lock_unpoison().len();
        assert!(ignite_block_from_burning_projectile(reg, dim, bx + 2, by, bz));
        assert_eq!(block_at_dim(dim, bx + 2, by, bz), air);
        let primed_after = primed().lock_unpoison().len();
        assert_eq!(primed_after, primed_before + 1);
        primed().lock_unpoison().pop();

        // 3) Default max_stack_size stripped from item component patches.
        assert!(parse_item_comps("minecraft:written_book[minecraft:max_stack_size=16]").is_empty());
        assert!(parse_item_comps("minecraft:stone[minecraft:max_stack_size=64]").is_empty());
        assert!(!parse_item_comps("minecraft:stone[minecraft:max_stack_size=16]").is_empty());

        // 4) brewing_stand preserves explicit has_bottle_* on /setblock (Vanilla only
        // syncs in BrewingStandBlockEntity.serverTick) + isolated pointed_dripstone thickness=tip.
        let bs = reg.with_prop(
            reg.state_of("minecraft:brewing_stand", None),
            "has_bottle_2",
            "true",
        );
        let bs_fixed = setblock_update_from_neighbour_shapes(dim, bx + 4, by, bz, bs);
        assert_eq!(reg.get_prop(bs_fixed, "has_bottle_2").as_deref(), Some("true"));
        let drip = reg.with_prop(
            reg.state_of("minecraft:pointed_dripstone", None),
            "thickness",
            "base",
        );
        let drip_fixed = setblock_update_from_neighbour_shapes(dim, bx + 6, by, bz, drip);
        assert_eq!(reg.get_prop(drip_fixed, "thickness").as_deref(), Some("tip"));

        // 5) hopper_minecart pulls from chest above when unlocked, stays locked on powered activator_rail.
        let unpowered_rail = reg.with_prop(
            reg.state_of("minecraft:activator_rail", None),
            "powered",
            "false",
        );
        let powered_rail = reg.with_prop(
            reg.state_of("minecraft:activator_rail", None),
            "powered",
            "true",
        );
        let chest = reg.state_of("minecraft:chest", None);
        let diamond = name_to_item("diamond").expect("diamond");
        let redstone_block = reg.state_of("minecraft:redstone_block", None);
        set_block_dim(dim, bx + 8, by - 1, bz, stone);
        set_block_dim(dim, bx + 10, by - 1, bz, redstone_block);
        set_block_dim(dim, bx + 8, by + 1, bz, chest);
        set_block_dim(dim, bx + 10, by + 1, bz, chest);
        set_block_dim(dim, bx + 8, by, bz, unpowered_rail);
        set_block_dim(dim, bx + 10, by, bz, powered_rail);
        assert_eq!(
            reg.get_prop(block_at_dim(dim, bx + 10, by, bz), "powered")
                .as_deref(),
            Some("true")
        );
        {
            let mut store = unified_block_entities().lock_unpoison();
            store.insert_container_items(
                (dim, bx + 8, by + 1, bz),
                SlotMap::from_iter([(0, (diamond, 3, Vec::new()))]),
            );
            store.insert_container_items(
                (dim, bx + 10, by + 1, bz),
                SlotMap::from_iter([(0, (diamond, 3, Vec::new()))]),
            );
        }
        let u1 = [0x70; 16];
        let u2 = [0x71; 16];
        assert!(hopper_minecart_suck(
            dim,
            u1,
            [f64::from(bx + 8) + 0.5, f64::from(by) + 0.1, f64::from(bz) + 0.5]
        ));
        assert!(!hopper_minecart_suck(
            dim,
            u2,
            [f64::from(bx + 10) + 0.5, f64::from(by) + 0.1, f64::from(bz) + 0.5]
        ));
        {
            let mut store = unified_block_entities().lock_unpoison();
            assert_eq!(
                store.container_items((dim, bx + 8, by + 1, bz))
                    .and_then(|m| m.get(&0))
                    .map(|s| s.1),
                Some(2)
            );
            assert_eq!(
                store.container_items((dim, bx + 10, by + 1, bz))
                    .and_then(|m| m.get(&0))
                    .map(|s| s.1),
                Some(3)
            );
            store.remove((dim, bx + 8, by + 1, bz));
            store.remove((dim, bx + 10, by + 1, bz));
        }
        {
            let mut entities = entity_containers().lock_unpoison();
            entities.remove(&EntityContainerKey::Cart(u1));
            entities.remove(&EntityContainerKey::Cart(u2));
        }

        // 6) Scaffolding BFS cascade collapses pillar + overhang when base breaks.
        let sc0 = reg.with_prop(
            reg.with_prop(reg.state_of("minecraft:scaffolding", None), "distance", "0"),
            "bottom",
            "false",
        );
        let sc1 = reg.with_prop(
            reg.with_prop(reg.state_of("minecraft:scaffolding", None), "distance", "1"),
            "bottom",
            "true",
        );
        set_block_dim(dim, bx + 14, by - 1, bz, stone);
        set_block_dim(dim, bx + 14, by, bz, sc0);
        set_block_dim(dim, bx + 14, by + 1, bz, sc0);
        set_block_dim(dim, bx + 15, by + 1, bz, sc1);
        set_block_dim(dim, bx + 14, by, bz, air);
        note_fragile_supports_dim(DimId::Overworld, bx + 14, by, bz);
        assert_eq!(block_at_dim(dim, bx + 14, by + 1, bz), air);
        assert_eq!(block_at_dim(dim, bx + 15, by + 1, bz), air);
        // Wall button attaches to the wall behind `facing` (north -> south = 3).
        let btn = reg.state_of("minecraft:dark_oak_button", None);
        assert_eq!(attach_face_toward(reg, btn), 3);
        assert!(neighbor_loses_support(reg, btn, 3, btn));
        assert!(!neighbor_loses_support(reg, btn, 2, btn));
        // Standing sign loses support when cell below turns into non-solid water/air.
        let sign = reg.with_prop(
            reg.state_of("minecraft:dark_oak_sign", None),
            "waterlogged",
            "true",
        );
        let water = reg.state_of("minecraft:water", None);
        assert!(neighbor_loses_support(reg, sign, 0, water));
        assert!(!neighbor_loses_support(reg, sign, 0, stone));

        // Cleanup
        for dx in 0..=15 {
            set_block_dim(dim, bx + dx, by - 1, bz, air);
            set_block_dim(dim, bx + dx, by, bz, air);
            set_block_dim(dim, bx + dx, by + 1, bz, air);
        }
    }

    #[test]
    fn wave3_redstone_portal_plate_and_spider_climb_parity() {
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let (bx, by, bz) = (264_000, 96, 264_000);
        let air = reg.state_of("minecraft:air", None);
        let stone = reg.state_of("minecraft:stone", None);
        let obsidian = reg.state_of("minecraft:obsidian", None);
        let redstone_block = reg.state_of("minecraft:redstone_block", None);

        // 1) `plate_is_powered` tracks weighted power 0 vs >=1 so transition
        //    sounds fire only on unpowered <-> powered edges.
        let weighted = reg.state_of("minecraft:heavy_weighted_pressure_plate", None);
        assert!(!plate_is_powered(reg, weighted));
        let p1 = reg.with_prop(weighted, "power", "1");
        let p2 = reg.with_prop(weighted, "power", "2");
        assert!(plate_is_powered(reg, p1));
        assert!(plate_is_powered(reg, p2));

        // 2) `NoteBlock` has no vanilla `onPlace` trigger: placing it beside a
        //    live redstone block must not latch `powered=true` on placement.
        set_block_dim(dim, bx, by, bz, redstone_block);
        let note = reg.state_of("minecraft:note_block", None);
        set_block_dim(dim, bx + 1, by, bz, note);
        live_block_changed(dim, RsPos(bx + 1, by, bz), air, note);
        assert_eq!(
            reg.get_prop(block_at_dim(dim, bx + 1, by, bz), "powered").as_deref(),
            Some("false"),
            "placing a note block next to power must not self-trigger"
        );
        // A real neighbor update from the adjacent redstone block latches it.
        live_block_changed(dim, RsPos(bx, by, bz), air, redstone_block);
        assert_eq!(
            reg.get_prop(block_at_dim(dim, bx + 1, by, bz), "powered").as_deref(),
            Some("true")
        );

        // 3) `BellBlockEntity` ring + resonance highlights nearby raiders with Glowing.
        let pillager_etype = entity_spec_by_name("pillager").unwrap().id;
        let bell_pos = (bx + 4, by, bz);
        bell_ring_dim(dim, bell_pos);
        let raider_eid = 918_273;
        let snap = [LiveMobSnapshot {
            eid: raider_eid,
            etype: pillager_etype,
            pos: [f64::from(bx + 10) + 0.5, f64::from(by), f64::from(bz) + 0.5],
            alive: true,
            in_water_or_rain: false,
        }];
        for _ in 0..70 {
            tick_bell_block_entities(dim, &snap);
        }
        let glow_id = name_to_effect("minecraft:glowing").expect("glowing effect id");
        let has_glow = mob_effects()
            .get(&raider_eid)
            .is_some_and(|list| list.iter().any(|e| e.id == glow_id && e.left > 0));
        assert!(has_glow, "ringing bell near raider must apply Glowing after resonance");
        mob_effects()
            .remove(&raider_eid);
        unified_block_entities()
            .lock_unpoison()
            .remove((dim, bell_pos.0, bell_pos.1, bell_pos.2));

        // 4) `NetherPortalBlock.randomTick` spawns a zombified piglin only in
        //    Overworld when roll < difficulty on a sturdy floor.
        let portal = reg.state_of("minecraft:nether_portal", None);
        set_block_dim(dim, bx + 8, by - 1, bz, obsidian);
        set_block_dim(dim, bx + 8, by, bz, portal);
        set_block_dim(dim, bx + 8, by + 1, bz, portal);
        let prev_diff = DIFFICULTY.swap(2, Ordering::Relaxed);
        let prev_spawn = GR_MOB_SPAWNING.swap(1, Ordering::Relaxed);
        assert!(
            nether_portal_random_tick_with_roll(reg, dim, bx + 8, by + 1, bz, 2).is_none(),
            "roll >= difficulty must not spawn"
        );
        assert!(
            nether_portal_random_tick_with_roll(reg, DimId::Nether, bx + 8, by + 1, bz, 0)
                .is_none(),
            "non-Overworld nether portal must not spawn"
        );
        let spawned_eid = nether_portal_random_tick_with_roll(reg, dim, bx + 8, by + 1, bz, 0)
            .expect("roll < difficulty in Overworld must spawn zombified_piglin");
        let (spawned_mob, _) = remove_live_mob(spawned_eid).expect("spawned mob lives in mobs()");
        assert!(etype_is(spawned_mob.etype, "zombified_piglin"));
        DIFFICULTY.store(prev_diff, Ordering::Relaxed);
        GR_MOB_SPAWNING.store(prev_spawn, Ordering::Relaxed);

        // 5) Spider and CaveSpider climb solid vertical walls on horizontal
        //    collision (`+0.2`/tick + climbing flag), while Zombie does not.
        for dx in 10..=15 {
            for dz in -1..=1 {
                set_block_dim(dim, bx + dx, by - 1, bz + dz, stone);
                for dy in 0..=3 {
                    set_block_dim(dim, bx + dx, by + dy, bz + dz, air);
                }
            }
        }
        for dy in 0..=3 {
            for dz in -1..=1 {
                set_block_dim(dim, bx + 13, by + dy, bz + dz, stone);
            }
        }
        for name in ["spider", "cave_spider"] {
            let etype = entity_spec_by_name(name).unwrap().id;
            let mob = new_live_mob(
                etype,
                dim,
                (f64::from(bx + 12), f64::from(by), f64::from(bz) + 0.5, 0.0, 0.0),
                16.0,
                None,
            );
            let mut mp = *mob.pos.lock_unpoison();
            let y0 = mp.1;
            mob_collide_move_dim(dim, &mob, &mut mp, 0.8, 0.0);
            assert!(
                mp.1 > y0 + 0.15,
                "{name} must climb upward when horizontally colliding with wall (y0={y0}, y1={})",
                mp.1
            );
            assert!(
                spider_climbing_mobs()
                    .contains(&mob.eid),
                "{name} must latch climbing flag on horizontal collision"
            );
            retire_mob_side_tables(mob.eid, mob.etype, false);
        }
        let zombie_etype = entity_spec_by_name("zombie").unwrap().id;
        let zombie = new_live_mob(
            zombie_etype,
            dim,
            (f64::from(bx + 12), f64::from(by), f64::from(bz) + 0.5, 0.0, 0.0),
            20.0,
            None,
        );
        let mut zmp = *zombie.pos.lock_unpoison();
        let zy0 = zmp.1;
        mob_collide_move_dim(dim, &zombie, &mut zmp, 0.8, 0.0);
        assert!(
            (zmp.1 - zy0).abs() < 1e-6,
            "zombie must not climb vertical walls (y0={zy0}, y1={})",
            zmp.1
        );

        // Cleanup test arena cells.
        for dx in 0..=15 {
            for dz in -1..=1 {
                for dy in -1..=3 {
                    set_block_dim(dim, bx + dx, by + dy, bz + dz, air);
                }
            }
        }
    }
}

/// Wave 5 lane W5-A: the dimension- and data-ownership fixes in this file, pinned
/// so the shape cannot regress into a hand-kept table or an Overworld-only tick.
#[cfg(test)]
mod wave5_main_dimension_and_data_tests {
    // Every item below is a generated-fixture test, so the glob only has a
    // consumer when `build.rs` found the 1.21.1 artifacts; a strict-public
    // checkout compiles the module empty and the import must go with it.
    #[cfg(megu_vanilla_data)]
    use crate::*;

    #[cfg(megu_vanilla_data)]
    fn registry() -> &'static crate::block_registry::BReg {
        crate::test_support::require_vanilla_data();
        crate::block_registry::breg().expect("block registry")
    }

    /// The defect this lane removed: `falling_tick` gated its warm-chunk pause on
    /// `dim == DimId::Overworld`, so a falling block in the Nether or the End fell
    /// through chunks nothing was ticking. The old code moved the entity here; the
    /// current code parks it until its chunk warms.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn a_falling_block_parks_in_a_cold_chunk_of_every_dimension() {
        crate::test_support::require_vanilla_data();
        let _snapshot = crate::test_support::WorldStateSnapshot::take();
        let reg = registry();
        let sand = reg.state_of("minecraft:sand", None);
        let (x, y, z) = (12, 200, 12);
        let chunk = (x >> 4, z >> 4);
        for (eid, dim) in [(90_001, DimId::Nether), (90_002, DimId::End)] {
            falling()
                .lock_unpoison()
                .push(Fall {
                    eid,
                    x: f64::from(x) + 0.5,
                    y: f64::from(y),
                    z: f64::from(z) + 0.5,
                    dy: 0.0,
                    state: sand,
                    time: 0,
                });
            set_entity_dim(eid, dim);
        }
        // A cold region: no observer, no `/forceload`.
        set_test_region(HashSet::new(), HashSet::new());
        falling_tick();
        {
            let active = falling().lock_unpoison();
            for eid in [90_001, 90_002] {
                let fall = active
                    .iter()
                    .find(|f| f.eid == eid)
                    .unwrap_or_else(|| panic!("{eid} left the in-flight queue"));
                assert_eq!(
                    fall.y,
                    f64::from(y),
                    "a falling block in a cold chunk must not move ({eid})"
                );
                assert_eq!(fall.time, 0, "a parked block must not age ({eid})");
            }
        }
        // The same block moves as soon as its chunk is warm: the gate is a pause,
        // not a dropped entity.
        let mut warm = HashSet::new();
        warm.insert(chunk);
        set_test_region(HashSet::new(), warm);
        falling_tick();
        let active = falling().lock_unpoison();
        for eid in [90_001, 90_002] {
            let fall = active
                .iter()
                .find(|f| f.eid == eid)
                .unwrap_or_else(|| panic!("{eid} must stay in flight while it falls"));
            assert!(
                fall.y < f64::from(y),
                "a warm chunk resumes the fall ({eid}: {})",
                fall.y
            );
            assert_eq!(fall.time, 1, "the warm tick is the first aged tick ({eid})");
        }
    }

    /// `mob_block_resets_fall_distance` owns the fall-distance reset through data:
    /// `BlockStateBase.liquid()` (water, lava, bubble columns), `#minecraft:climbable`
    /// and the three soft cells vanilla names in code.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn fall_distance_resets_through_liquid_and_climbable_facts() {
        let reg = registry();
        let state = |name: &str| reg.state_of(name, None);
        for name in ["minecraft:water", "minecraft:lava", "minecraft:bubble_column"] {
            assert!(
                mob_block_resets_fall_distance(state(name)),
                "{name} is a liquid() block"
            );
        }
        for name in [
            "minecraft:ladder",
            "minecraft:vine",
            "minecraft:scaffolding",
            "minecraft:cave_vines",
            "minecraft:cave_vines_plant",
            "minecraft:twisting_vines",
            "minecraft:twisting_vines_plant",
            "minecraft:weeping_vines",
            "minecraft:weeping_vines_plant",
        ] {
            assert!(
                reg.in_tag(state(name), "minecraft:climbable"),
                "{name} must be in #minecraft:climbable for this rule to be data-driven"
            );
            assert!(mob_block_resets_fall_distance(state(name)), "{name}");
        }
        for name in [
            "minecraft:cobweb",
            "minecraft:powder_snow",
            "minecraft:sweet_berry_bush",
        ] {
            assert!(mob_block_resets_fall_distance(state(name)), "{name}");
        }
        // A waterlogged plant carries a fluid state but is not `liquid()`: the wider
        // `is_liquid` question would have reset the fall here and changed vanilla.
        let waterlogged = reg.with_prop(
            reg.state_of("minecraft:mangrove_propagule", None),
            "waterlogged",
            "true",
        );
        assert!(reg.is_liquid(waterlogged), "the wider question is true");
        assert!(
            !mob_block_resets_fall_distance(waterlogged),
            "a waterlogged plant is not a liquid block"
        );
        for name in ["minecraft:stone", "minecraft:sand", "minecraft:dirt"] {
            assert!(!mob_block_resets_fall_distance(state(name)), "{name}");
        }
    }

    /// `sapling_tree_blocks` derives the wood family from the registry instead of a
    /// seven-entry table, so a new wood family grows without an edit and a sapling
    /// with no `<wood>_log` / `<wood>_leaves` pair answers `None`.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn sapling_tree_blocks_resolves_every_wood_family_from_the_registry() {
        let reg = registry();
        // Every tree sapling the 1.21.1 pack carries resolves to its own family
        // through the registry, with no per-family entry in the source.
        for block in ["oak", "birch", "spruce", "jungle", "acacia", "dark_oak", "cherry"] {
            let sapling = format!("minecraft:{block}_sapling");
            assert_eq!(
                reg.name_of(reg.state_of(&sapling, None)),
                sapling,
                "the fixture sapling must exist in the pack"
            );
            assert_eq!(
                sapling_tree_blocks(&sapling),
                Some((
                    format!("minecraft:{block}_log"),
                    format!("minecraft:{block}_leaves")
                )),
                "{sapling}"
            );
        }
        // Not a tree: the trunk/leaves pair is absent from the registry.
        assert_eq!(sapling_tree_blocks("minecraft:bamboo_sapling"), None);
        // Not a `*_sapling` at all.
        assert_eq!(sapling_tree_blocks("minecraft:mangrove_propagule"), None);
        // No such family.
        assert_eq!(sapling_tree_blocks("minecraft:not_a_wood_sapling"), None);
        // A foreign namespace is not resolved through `minecraft:` block names.
        assert_eq!(sapling_tree_blocks("mymod:oak_sapling"), None);
    }

    /// `SpreadingSnowyDirtBlock` converts `minecraft:dirt` and nothing else vanilla,
    /// even though `#minecraft:dirt` is far wider.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn grass_spreads_only_onto_plain_dirt() {
        let reg = registry();
        let state = |name: &str| reg.state_of(name, None);
        assert!(grass_spreads_onto_dirt(reg, state("minecraft:dirt")));
        for name in [
            "minecraft:grass_block",
            "minecraft:podzol",
            "minecraft:coarse_dirt",
            "minecraft:mycelium",
            "minecraft:rooted_dirt",
            "minecraft:moss_block",
            "minecraft:mud",
            "minecraft:muddy_mangrove_roots",
        ] {
            assert!(
                reg.in_tag(state(name), "minecraft:dirt"),
                "{name} is in #minecraft:dirt, which is why the tag alone cannot answer"
            );
            assert!(
                !grass_spreads_onto_dirt(reg, state(name)),
                "vanilla never converts {name}"
            );
        }
        for name in [
            "minecraft:farmland",
            "minecraft:dirt_path",
            "minecraft:sand",
            "minecraft:stone",
        ] {
            assert!(!grass_spreads_onto_dirt(reg, state(name)), "{name}");
        }
    }

    /// The placement check and the support check share one soil rule: `#minecraft:dirt`
    /// plus the two farmed blocks, which is everything the two hand tables listed.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn bush_plant_support_is_one_rule_over_the_dirt_tag() {
        let reg = registry();
        let state = |name: &str| reg.state_of(name, None);
        for name in [
            "minecraft:dirt",
            "minecraft:grass_block",
            "minecraft:podzol",
            "minecraft:coarse_dirt",
            "minecraft:mycelium",
            "minecraft:rooted_dirt",
            "minecraft:moss_block",
            "minecraft:mud",
            "minecraft:muddy_mangrove_roots",
            "minecraft:farmland",
            "minecraft:dirt_path",
        ] {
            assert!(is_bush_plant_support(reg, state(name)), "{name}");
        }
        for name in ["minecraft:sand", "minecraft:stone", "minecraft:gravel"] {
            assert!(!is_bush_plant_support(reg, state(name)), "{name}");
        }
    }

    /// `#minecraft:crops` is the aged-crop dispatch: the tagged crops tick as crops,
    /// and the three that carry their own vanilla handler still do.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn crops_tag_covers_the_vanilla_crop_set() {
        let reg = registry();
        for name in [
            "minecraft:wheat",
            "minecraft:carrots",
            "minecraft:potatoes",
            "minecraft:beetroots",
            "minecraft:melon_stem",
            "minecraft:pumpkin_stem",
            "minecraft:torchflower_crop",
            "minecraft:pitcher_crop",
        ] {
            assert!(
                reg.in_tag(reg.state_of(name, None), "minecraft:crops"),
                "{name} must be in #minecraft:crops"
            );
        }
        // Not tagged: these keep their own arms in `on_random_tick_dim`.
        for name in [
            "minecraft:nether_wart",
            "minecraft:sweet_berry_bush",
            "minecraft:cocoa",
        ] {
            assert!(
                !reg.in_tag(reg.state_of(name, None), "minecraft:crops"),
                "{name} must not be in #minecraft:crops"
            );
        }
    }

    /// A fake player acts in the dimension it is registered under: the Overworld copy
    /// of the target at the same coordinates is untouched.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn an_actor_attacks_the_block_in_its_own_dimension() {
        crate::test_support::require_vanilla_data();
        let _snapshot = crate::test_support::WorldStateSnapshot::take();
        let reg = registry();
        let stone = reg.state_of("minecraft:stone", None);
        let (x, y, z) = (5, 70, 5);
        set_block(x, y, z, stone);
        set_block_dim(DimId::Nether, x, y, z, stone);
        let eid = 90_101;
        set_entity_dim(eid, DimId::Nether);
        let saved = std::mem::take(&mut *actors().lock_unpoison());
        actors().lock_unpoison().insert(
            "bot".into(),
            Arc::new(Actor {
                name: "bot".into(),
                eid,
                pos: Mutex::new((f64::from(x) + 0.5, f64::from(y), f64::from(z) + 2.5)),
                look: Mutex::new(Some((x, y, z))),
                action: Mutex::new("attack"),
                held: Mutex::new((0, 0, Vec::new())),
                inv: Mutex::new(SlotMap::default()),
            }),
        );
        actor_tick();
        *actors().lock_unpoison() = saved;
        assert_eq!(
            block_at_dim(DimId::Nether, x, y, z),
            0,
            "the actor must break the Nether cell it is registered in"
        );
        assert_eq!(
            block_at_dim(DimId::Overworld, x, y, z),
            stone,
            "the Overworld cell at the same coordinates must survive"
        );
    }
}

/// Lane W1-C: `Entity.baseTick` in Creative. Vanilla `Player.isInvulnerableTo`
/// refuses *damage*, not the environmental state machine — a creative player
/// standing in lava enters the burn state and visibly catches fire, extinguishes
/// in water, and freezes in powder snow, while taking no HP from any of it.
/// The state has to be reached through the production tick, so this drives
/// `tick_environment_players` instead of the bookkeeping helpers.
#[cfg(all(test, megu_vanilla_data))]
mod creative_environment_state_tests {
    use crate::*;

    /// One player standing at `pos` with `game_mode`. It is also registered in
    /// `clients()` — `WorldStateSnapshot` parks and restores that registry — so
    /// the `0x58` metadata the tick broadcasts to the player's own socket is
    /// observable here, exactly as it is on a live connection.
    fn player_at(
        eid: i32,
        game_mode: u8,
        pos: (i32, i32, i32),
    ) -> (Arc<Client>, std::net::TcpStream) {
        let (client, peer) = crate::effect_tests::client_pair_with_eid(eid);
        client.gm.set(game_mode);
        *client.dim_guard() = DimId::Overworld;
        *client.pos_guard() = (
            f64::from(pos.0) + 0.5,
            f64::from(pos.1),
            f64::from(pos.2) + 0.5,
            0.0,
            0.0,
            true,
        );
        let client = Arc::new(client);
        clients()
            .lock_unpoison()
            .push(Arc::clone(&client));
        (client, peer)
    }

    /// Every frame the server wrote to `peer` so far, as `(packet id, body)`.
    /// The 50 ms read timeout is what ends the drain, so a test that expects no
    /// frame simply sees none.
    fn drain_frames(peer: &mut std::net::TcpStream) -> Vec<(i64, Vec<u8>)> {
        use std::io::Read;
        peer.set_read_timeout(Some(std::time::Duration::from_millis(50)))
            .ok();
        let mut pending = Vec::new();
        let mut buf = [0u8; 8192];
        while let Ok(read) = peer.read(&mut buf) {
            if read == 0 {
                break;
            }
            pending.extend_from_slice(&buf[..read]);
        }
        let mut out = Vec::new();
        let mut rest: &[u8] = &pending;
        while !rest.is_empty() {
            let Some(len) = read_varint(&mut rest) else { break };
            let Ok(len) = usize::try_from(len) else { break };
            if rest.len() < len {
                break;
            }
            let (body, tail) = rest.split_at(len);
            rest = tail;
            let mut body_ref = body;
            let Some(id) = read_varint(&mut body_ref) else {
                continue;
            };
            out.push((id, body_ref.to_vec()));
        }
        out
    }

    /// The `on_fire` byte of every `0x58` metadata frame in `frames`, in order.
    /// The packet is `index, serializer, value, 0xff`, so the flag is the byte
    /// before the terminator.
    fn fire_flag_bytes(frames: &[(i64, Vec<u8>)]) -> Vec<u8> {
        frames
            .iter()
            .filter(|(id, _)| *id == 0x58)
            .filter_map(|(_, body)| body.len().checked_sub(2).map(|i| body[i]))
            .collect()
    }

    fn tick_once(c: &Arc<Client>, t: u64) {
        let clients = [Arc::clone(c)];
        tick_environment_players(&clients, t, false, &mut None);
    }

    fn fire_ticks(eid: i32) -> i32 {
        player_fire_ticks()
            .get(&eid)
            .copied()
            .unwrap_or(0)
    }

    #[test]
    fn a_creative_player_burns_in_lava_takes_no_damage_and_extinguishes_in_water() {
        crate::test_support::require_vanilla_data();
        let _snapshot = crate::test_support::WorldStateSnapshot::take();
        let reg = breg().expect("vanilla block registry");
        let (x, y, z) = (2_700_401, 70, -2_700_401);
        let lava = reg.state_of("minecraft:lava", None);
        let water = reg.state_of("minecraft:water", None);

        let (creative, mut peer) = player_at(970_101, 1, (x, y, z));
        let before = *creative.hp_guard();

        set_block_dim(DimId::Overworld, x, y, z, lava);
        tick_once(&creative, 20);
        assert!(
            fire_ticks(creative.eid) > 0,
            "a creative player standing in lava must enter the burn state"
        );
        assert!(
            fire_flag_bytes(&drain_frames(&mut peer)).contains(&0x01),
            "the burning creative player must be told so on the wire"
        );
        assert_eq!(
            *creative.hp_guard(),
            before,
            "creative lava damage must be refused"
        );

        set_block_dim(DimId::Overworld, x, y, z, water);
        tick_once(&creative, 21);
        assert_eq!(
            fire_ticks(creative.eid),
            0,
            "water must extinguish the creative player"
        );
        let extinguished = fire_flag_bytes(&drain_frames(&mut peer));
        assert!(
            extinguished.contains(&0x00),
            "the extinguished player's on_fire bit must go back down: {extinguished:?}"
        );
        assert_eq!(
            *creative.hp_guard(),
            before,
            "the water cell deals no damage either"
        );
        player_fire_ticks()
            .remove(&creative.eid);
    }

    #[test]
    fn a_spectator_never_lights_and_extinguishes_what_it_carried() {
        crate::test_support::require_vanilla_data();
        let _snapshot = crate::test_support::WorldStateSnapshot::take();
        let reg = breg().expect("vanilla block registry");
        let (x, y, z) = (2_700_402, 70, -2_700_402);
        let lava = reg.state_of("minecraft:lava", None);
        set_block_dim(DimId::Overworld, x, y, z, lava);

        let (spectator, _peer) = player_at(970_102, 3, (x, y, z));
        tick_once(&spectator, 20);
        assert_eq!(
            fire_ticks(spectator.eid),
            0,
            "a spectator in lava must not enter the burn state"
        );

        // A mode change into Spectator has to clear what the previous mode
        // accumulated, or the client keeps the fire flag forever.
        player_fire_ticks()
            .insert(spectator.eid, 120);
        w1_frozen_ticks()
            .insert(spectator.eid, 60);
        tick_once(&spectator, 21);
        assert_eq!(fire_ticks(spectator.eid), 0, "spectator extinguishes");
        assert!(
            !w1_frozen_ticks()
                .contains_key(&spectator.eid),
            "the freeze ramp is cleared with the burn"
        );
        assert_eq!(
            *spectator.hp_guard(),
            20.0,
            "environmental damage never reaches a spectator"
        );
        w1_frozen_ticks()
            .remove(&spectator.eid);
    }

    /// The Creative arm must still keep the survival arm's arrival: a survival
    /// player in the same lava cell takes the damage the creative one refuses.
    #[test]
    fn the_same_lava_cell_still_damages_a_survival_player() {
        crate::test_support::require_vanilla_data();
        let _snapshot = crate::test_support::WorldStateSnapshot::take();
        let reg = breg().expect("vanilla block registry");
        let (x, y, z) = (2_700_403, 70, -2_700_403);
        set_block_dim(DimId::Overworld, x, y, z, reg.state_of("minecraft:lava", None));

        let (survival, _peer) = player_at(970_103, 0, (x, y, z));
        // `ServerPlayer.doTick` zeroes the hurt window, so the first sample is
        // not rejected by an inherited invulnerability cooldown.
        survival
            .hurt_guard().invulnerable = 0;
        tick_once(&survival, 20);
        assert!(
            *survival.hp_guard() < 20.0,
            "the survival arm must still take lava damage in the same cell"
        );
        player_fire_ticks()
            .remove(&survival.eid);
        w1_frozen_ticks()
            .remove(&survival.eid);
    }
}

/// Lane W1-C: the singleplayer-only world pause. The predicate and the console
/// channel are the two seams the tick and the launcher meet at, so each is
/// pinned on its own; the latch itself is exercised through
/// `consume_singleplayer_pause_line`, which is the only door into it.
#[cfg(test)]
mod singleplayer_pause_tests {
    use crate::*;

    #[test]
    fn an_integrated_paused_world_with_one_player_suspends() {
        assert!(should_suspend_world_tick(true, true, 1, false));
        // Nobody connected is still "at most one player": the world is paused
        // before the first join too.
        assert!(should_suspend_world_tick(true, true, 0, false));
    }

    #[test]
    fn a_multiplayer_or_non_integrated_world_never_suspends() {
        assert!(
            !should_suspend_world_tick(true, true, 2, false),
            "a second player resumes the world"
        );
        assert!(
            !should_suspend_world_tick(true, true, 1, true),
            "Open-to-LAN resumes the world"
        );
        assert!(
            !should_suspend_world_tick(false, true, 1, false),
            "a dedicated server has no pause"
        );
        assert!(
            !should_suspend_world_tick(true, false, 1, false),
            "an unarmed pause suspends nothing"
        );
    }

    #[test]
    fn the_pause_line_parses_both_arguments_and_rejects_everything_else() {
        assert_eq!(singleplayer_pause_command("__megu_sp_pause 1"), Some(true));
        assert_eq!(singleplayer_pause_command("__megu_sp_pause 0"), Some(false));
        assert_eq!(
            singleplayer_pause_command("  __megu_sp_pause   1  "),
            Some(true),
            "the console trims the line it hands over"
        );
        assert_eq!(
            singleplayer_pause_command("/__megu_sp_pause 1"),
            Some(true),
            "a slash is the console's own decoration, not the argument"
        );
        assert_eq!(singleplayer_pause_command("__megu_sp_pause"), None);
        assert_eq!(singleplayer_pause_command("__megu_sp_pause 2"), None);
        assert_eq!(singleplayer_pause_command("__megu_sp_pause 1 2"), None);
        assert_eq!(singleplayer_pause_command("say __megu_sp_pause 1"), None);
        assert_eq!(singleplayer_pause_command("stop"), None);
    }

    /// A dedicated server must not answer the launcher's line at all: the line
    /// would otherwise be a second, unlogged way to freeze a public world.
    #[test]
    fn a_non_integrated_server_ignores_the_pause_line() {
        if singleplayer_integrated() {
            // An integrated harness sets the variable for the whole process;
            // the assertion would only re-prove its own environment.
            return;
        }
        assert!(!consume_singleplayer_pause_line("__megu_sp_pause 1"));
        assert!(!consume_singleplayer_pause_line("__megu_sp_pause 0"));
        assert!(!singleplayer_paused(), "the latch must stay down");
    }

    /// The latch is only ever armed when the world would suspend: the arming
    /// check and the tick predicate are the same function, so this pins that a
    /// refused arm leaves the latch down.
    #[test]
    fn arming_is_refused_where_the_tick_would_not_suspend() {
        if singleplayer_integrated() {
            return;
        }
        set_singleplayer_paused(true);
        assert!(!singleplayer_paused());
        // Dropping is always allowed, so a stale arm cannot outlive its world.
        set_singleplayer_paused(false);
        assert!(!singleplayer_paused());
    }

    #[test]
    fn the_observer_retires_an_armed_pause_when_the_world_becomes_multiplayer() {
        if singleplayer_integrated() {
            return;
        }
        SINGLEPLAYER_PAUSED.store(true, Ordering::Release);
        singleplayer_pause_observe(1, false);
        assert!(
            !singleplayer_paused(),
            "a non-integrated world must not keep the latch"
        );
        SINGLEPLAYER_PAUSED.store(false, Ordering::Release);
    }
}

/// Lane W1-C: the "Create New World" bonus chest. Vanilla `BonusChestFeature`
/// plants one chest at the spawn column and lights up to four open sides; its
/// contents come from `minecraft:chests/spawn_bonus_chest`, so the chest is
/// filled through the shared loot materializer rather than from a table here.
#[cfg(all(test, megu_vanilla_data))]
mod spawn_bonus_chest_tests {
    use crate::*;

    #[test]
    fn the_bonus_chest_lands_at_spawn_lit_on_all_four_sides() {
        crate::test_support::require_vanilla_data();
        let _snapshot = crate::test_support::WorldStateSnapshot::take();
        let reg = breg().expect("vanilla block registry");
        let stone = reg.state_of("minecraft:stone", None);
        let (x, y, z) = (2_700_501, 70, -2_700_501);
        let key = (DimId::Overworld, x, y, z);
        // Solid ground under the chest and its four sides, open air above it.
        for (dx, dz) in [(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1)] {
            set_block_dim(DimId::Overworld, x + dx, y - 1, z + dz, stone);
            set_block_dim(DimId::Overworld, x + dx, y, z + dz, 0);
        }
        unified_block_entities()
            .lock_unpoison()
            .remove(key);

        assert!(place_spawn_bonus_chest((
            f64::from(x) + 0.5,
            f64::from(y),
            f64::from(z) + 0.5
        )));
        assert_eq!(
            reg.name_of(block_at_dim(DimId::Overworld, x, y, z)),
            "minecraft:chest",
            "the chest is written at the spawn column"
        );
        let torches = [(1, 0), (-1, 0), (0, 1), (0, -1)]
            .iter()
            .filter(|&&(dx, dz)| {
                reg.name_of(block_at_dim(DimId::Overworld, x + dx, y, z + dz))
                    == "minecraft:torch"
            })
            .count();
        assert_eq!(
            torches, 4,
            "every open side with a solid floor under it gets a torch"
        );
        // The contents are the datapack table's, so only assert them where the
        // install actually mounts `minecraft:chests/spawn_bonus_chest`.
        if crate::chest_loot::loot_table_available("minecraft:chests/spawn_bonus_chest") {
            let store = unified_block_entities().lock_unpoison();
            assert!(
                store.container_items(key).is_some_and(|slots| !slots.is_empty()),
                "the spawn chest must be filled from its loot table"
            );
        }
        unified_block_entities()
            .lock_unpoison()
            .remove(key);
    }

    /// The chest is a `RandomizableContainer` in vanilla, so it must stay
    /// openable through the same container slot store every other chest uses.
    #[test]
    fn the_bonus_chest_registers_as_a_container() {
        crate::test_support::require_vanilla_data();
        let _snapshot = crate::test_support::WorldStateSnapshot::take();
        let (x, y, z) = (2_700_502, 70, -2_700_502);
        assert!(place_spawn_bonus_chest((
            f64::from(x) + 0.5,
            f64::from(y),
            f64::from(z) + 0.5
        )));
        assert!(
            container_kind(block_at_dim(DimId::Overworld, x, y, z)).is_some(),
            "the placed cell must answer as a container"
        );
        unified_block_entities()
            .lock_unpoison()
            .remove((DimId::Overworld, x, y, z));
    }
}

/// Lane W1-C: the `minecraft:block_state` component on the placement leg. The
/// creative menu's "light block, level N" stack carries its level in that
/// component, so the production placement path — not a helper — has to apply it.
#[cfg(all(test, megu_vanilla_data))]
mod block_state_placement_tests {
    use crate::*;

    /// The `{level: "N"}` payload a creative light-block stack carries: one
    /// property override, then the `(name, value)` pair. `None` is the plain
    /// `minecraft:light` item, which carries no component at all.
    fn light_stack(level: Option<&str>) -> Stack {
        let item = name_to_item("light").expect("minecraft:light item");
        let Some(level) = level else {
            return (item, 1, Vec::new());
        };
        let mut payload = Vec::new();
        write_varint(&mut payload, 1);
        comp_write_string(&mut payload, "level");
        comp_write_string(&mut payload, level);
        (item, 1, vec![(COMP_BLOCK_STATE, payload)])
    }

    fn place_light(level: Option<&str>) -> u32 {
        let reg = breg().expect("vanilla block registry");
        let dim = DimId::Overworld;
        let (x, y, z) = (2_700_601, 70, -2_700_601);
        let stone = reg.state_of("minecraft:stone", None);
        set_block_dim(dim, x, y, z, stone);
        set_block_dim(dim, x, y + 1, z, 0);
        let stack = light_stack(level);
        let (client, _peer) = crate::effect_tests::client_pair_with_eid(970_401);
        client.gm.set(0);
        *client.dim_guard() = dim;
        *client.pos_guard() = (
            f64::from(x) + 0.5,
            f64::from(y) + 1.0,
            f64::from(z) + 0.5,
            0.0,
            0.0,
            true,
        );
        client
            .inv_guard()
            .insert(36, stack.clone());
        // Up-face click on the stone below: the light lands at (x, y+1, z).
        assert!(try_live_block_placement(
            &Arc::new(client),
            (dim, x, y, z),
            1,
            (0.5, 1.0, 0.5),
            0,
            stack.0,
            stone
        ));
        block_at_dim(dim, x, y + 1, z)
    }

    #[test]
    fn a_light_block_stack_places_at_its_component_level() {
        crate::test_support::require_vanilla_data();
        let _snapshot = crate::test_support::WorldStateSnapshot::take();
        let reg = breg().expect("vanilla block registry");
        let placed = place_light(Some("7"));
        assert_eq!(reg.name_of(placed), "minecraft:light");
        assert_eq!(
            reg.get_prop(placed, "level").as_deref(),
            Some("7"),
            "the block_state component sets the placed light level"
        );
    }

    #[test]
    fn a_light_block_stack_without_the_component_keeps_the_default_level() {
        crate::test_support::require_vanilla_data();
        let _snapshot = crate::test_support::WorldStateSnapshot::take();
        let reg = breg().expect("vanilla block registry");
        let placed = place_light(None);
        assert_eq!(reg.name_of(placed), "minecraft:light");
        assert_eq!(
            reg.get_prop(placed, "level").as_deref(),
            Some("15"),
            "no component means the registry's default state, which is level 15"
        );
    }
}

/// Wall-mounted attachment parity: the `canSurvive` rules of `WallSignBlock`,
/// `WallBannerBlock`, `BannerBlock`, `StandingSignBlock`, `WallHangingSignBlock`
/// and `CeilingHangingSignBlock`, on both sides of the seam — the placement
/// (`getStateForPlacement` + `canSurvive`) check and the neighbour-update drop.
///
/// Both sides read the pinned `isSolid`/`isFaceSturdy` predicates, so the rules
/// stay data-driven: nothing here names a solid block.
#[cfg(all(test, megu_vanilla_data))]
mod wall_mount_survive_tests {
    use crate::*;

    const BX: i32 = 9_470_000;
    const BY: i32 = 140;
    const BZ: i32 = 9_470_000;

    /// A placement context whose click lands on the `face` side of `clicked`,
    /// with the cursor at that face's centre.
    fn ctx_for(
        clicked: (i32, i32, i32),
        face: u8,
        target: (i32, i32, i32),
        old: u32,
    ) -> PlacementCtx {
        let (dx, dy, dz) = RsDir::ALL[face as usize].offset();
        PlacementCtx {
            dim: DimId::Overworld,
            clicked,
            face,
            cursor: (
                0.5 + dx as f32 * 0.5,
                0.5 + dy as f32 * 0.5,
                0.5 + dz as f32 * 0.5,
            ),
            yaw: 0.0,
            pitch: 0.0,
            sneaking: false,
            target,
            target_old: old,
        }
    }

    #[test]
    fn wall_banner_needs_a_solid_cell_behind_facing_and_drops_with_it() {
        let Some(reg) = breg() else { return };
        let _guard = world_guard();
        let dim = DimId::Overworld;
        let air = reg.state_of("minecraft:air", None);
        let stone = reg.state_of("minecraft:stone", None);
        let wall_banner = reg.with_prop(
            reg.state_of("minecraft:white_wall_banner", None),
            "facing",
            "south",
        );
        assert!(
            banner_is_wall_mounted(reg, wall_banner),
            "the wall banner is the `#minecraft:banners` half that carries `facing`"
        );
        let support = (BX, BY, BZ);
        let here = (BX, BY, BZ + 1);
        // `facing=south` mounts the banner on the cell to its north (index 2).
        assert_eq!(facing_support_dir(reg, wall_banner), Some(2));

        set_block_dim(dim, support.0, support.1, support.2, stone);
        set_block_dim(dim, here.0, here.1, here.2, air);
        // Click the south face of the stone: the banner lands in the cell south of it.
        let ctx = ctx_for(support, 3, here, air);
        assert!(
            placement_can_survive(reg, dim, &ctx, wall_banner),
            "a wall banner on the south face of stone survives"
        );

        set_block_dim(dim, support.0, support.1, support.2, air);
        assert!(
            !placement_can_survive(reg, dim, &ctx, wall_banner),
            "a wall banner with air behind `facing` is rejected"
        );

        // `updateShape`: losing the stone drops the banner and clears the cell.
        let banner_drop = reg
            .block_drop(wall_banner)
            .expect("the wall banner drops a banner item");
        set_block_dim(dim, support.0, support.1, support.2, stone);
        set_block_dim(dim, here.0, here.1, here.2, wall_banner);
        let drops_before = drops().lock_unpoison().len();
        let tile_drops = GR_DO_TILE_DROPS.swap(1, Ordering::Relaxed);
        set_block_dim(dim, support.0, support.1, support.2, air);
        note_fragile_supports_dim(dim, support.0, support.1, support.2);
        GR_DO_TILE_DROPS.store(tile_drops, Ordering::Relaxed);
        let spawned = drops()
            .lock_unpoison()
            .iter()
            .skip(drops_before)
            .filter(|drop| drop.item == banner_drop)
            .count();

        assert_eq!(
            block_at_dim(dim, here.0, here.1, here.2),
            air,
            "the neighbour update clears the wall banner's cell"
        );
        assert_eq!(spawned, 1, "the banner item is dropped exactly once");
    }

    #[test]
    fn wall_sign_needs_a_solid_cell_behind_facing() {
        let Some(reg) = breg() else { return };
        let _guard = world_guard();
        let dim = DimId::Overworld;
        let air = reg.state_of("minecraft:air", None);
        let stone = reg.state_of("minecraft:stone", None);
        let wall_sign = reg.with_prop(
            reg.state_of("minecraft:oak_wall_sign", None),
            "facing",
            "west",
        );
        assert!(reg.in_tag(wall_sign, "minecraft:wall_signs"));
        // `facing=west` mounts the sign on the cell to its east (index 5).
        assert_eq!(facing_support_dir(reg, wall_sign), Some(5));
        let support = (BX + 6, BY, BZ);
        let here = (BX + 5, BY, BZ);

        set_block_dim(dim, support.0, support.1, support.2, stone);
        set_block_dim(dim, here.0, here.1, here.2, air);
        let ctx = ctx_for(support, 5, here, air);
        assert!(
            placement_can_survive(reg, dim, &ctx, wall_sign),
            "a wall sign on the east face of stone survives"
        );
        set_block_dim(dim, support.0, support.1, support.2, air);
        assert!(
            !placement_can_survive(reg, dim, &ctx, wall_sign),
            "a wall sign with air behind `facing` is rejected"
        );

        set_block_dim(dim, support.0, support.1, support.2, stone);
        set_block_dim(dim, here.0, here.1, here.2, wall_sign);
        set_block_dim(dim, support.0, support.1, support.2, air);
        note_fragile_supports_dim(dim, support.0, support.1, support.2);
        assert_eq!(
            block_at_dim(dim, here.0, here.1, here.2),
            air,
            "breaking the wall clears the wall sign"
        );
    }

    #[test]
    fn wall_hanging_sign_hangs_from_either_perpendicular_side() {
        let Some(reg) = breg() else { return };
        let _guard = world_guard();
        let dim = DimId::Overworld;
        let air = reg.state_of("minecraft:air", None);
        let stone = reg.state_of("minecraft:stone", None);
        let here = (BX + 10, BY, BZ);
        let west_side = (BX + 9, BY, BZ);
        let east_side = (BX + 11, BY, BZ);
        let hanging = reg.with_prop(
            reg.state_of("minecraft:oak_wall_hanging_sign", None),
            "facing",
            "south",
        );
        assert!(reg.in_tag(hanging, "minecraft:wall_hanging_signs"));

        for pos in [here, west_side, east_side] {
            set_block_dim(dim, pos.0, pos.1, pos.2, air);
        }
        // `facing=south` hangs along the Z axis, so the carriers are the two
        // cells on the X axis: west and east.
        assert!(
            !wall_hanging_sign_can_survive(reg, dim, here, hanging),
            "neither perpendicular side carries the sign"
        );
        set_block_dim(dim, east_side.0, east_side.1, east_side.2, stone);
        assert!(
            wall_hanging_sign_can_survive(reg, dim, here, hanging),
            "one sturdy perpendicular side is enough"
        );
        let ctx = ctx_for(east_side, 5, here, air);
        assert!(
            placement_can_survive(reg, dim, &ctx, hanging),
            "placement accepts the sign when the east side is sturdy"
        );

        // A neighbouring wall hanging sign on the same axis carries it instead.
        set_block_dim(dim, east_side.0, east_side.1, east_side.2, air);
        let neighbour = reg.with_prop(
            reg.state_of("minecraft:oak_wall_hanging_sign", None),
            "facing",
            "east",
        );
        set_block_dim(dim, east_side.0, east_side.1, east_side.2, neighbour);
        assert!(
            wall_hanging_sign_can_survive(reg, dim, here, hanging),
            "two wall hanging signs join end to end along their own axis"
        );
        // A neighbour facing across the step axis does not carry it.
        let across = reg.with_prop(
            reg.state_of("minecraft:oak_wall_hanging_sign", None),
            "facing",
            "south",
        );
        set_block_dim(dim, east_side.0, east_side.1, east_side.2, across);
        assert!(
            !wall_hanging_sign_can_survive(reg, dim, here, hanging),
            "a sign facing across the step axis is not a carrier"
        );

        // `updateShape`: restoring a sturdy side and then breaking it drops the sign.
        set_block_dim(dim, east_side.0, east_side.1, east_side.2, stone);
        set_block_dim(dim, here.0, here.1, here.2, hanging);
        set_block_dim(dim, east_side.0, east_side.1, east_side.2, air);
        note_fragile_supports_dim(dim, east_side.0, east_side.1, east_side.2);
        assert_eq!(
            block_at_dim(dim, here.0, here.1, here.2),
            air,
            "losing the last perpendicular carrier clears the wall hanging sign"
        );
    }

    #[test]
    fn standing_banner_and_ceiling_hanging_sign_need_their_own_support() {
        let Some(reg) = breg() else { return };
        let _guard = world_guard();
        let dim = DimId::Overworld;
        let air = reg.state_of("minecraft:air", None);
        let stone = reg.state_of("minecraft:stone", None);
        let banner = reg.state_of("minecraft:white_banner", None);
        let ceiling = reg.state_of("minecraft:oak_hanging_sign", None);
        assert!(
            !banner_is_wall_mounted(reg, banner),
            "the standing banner is the `#minecraft:banners` half without `facing`"
        );
        assert!(reg.in_tag(ceiling, "minecraft:ceiling_hanging_signs"));

        // Standing banner: the cell below must be solid.
        let below = (BX + 20, BY - 1, BZ);
        let here = (BX + 20, BY, BZ);
        set_block_dim(dim, here.0, here.1, here.2, air);
        set_block_dim(dim, below.0, below.1, below.2, stone);
        let ctx = ctx_for(below, 1, here, air);
        assert!(
            placement_can_survive(reg, dim, &ctx, banner),
            "a standing banner on stone survives"
        );
        set_block_dim(dim, below.0, below.1, below.2, air);
        assert!(
            !placement_can_survive(reg, dim, &ctx, banner),
            "a standing banner over air is rejected"
        );
        assert!(neighbor_loses_support(reg, banner, 0, air));
        assert!(!neighbor_loses_support(reg, banner, 0, stone));

        // Ceiling hanging sign: the cell above must support a centre.
        let above = (BX + 24, BY + 1, BZ);
        let hung = (BX + 24, BY, BZ);
        set_block_dim(dim, hung.0, hung.1, hung.2, air);
        set_block_dim(dim, above.0, above.1, above.2, stone);
        let ctx = ctx_for(above, 0, hung, air);
        assert!(
            placement_can_survive(reg, dim, &ctx, ceiling),
            "a ceiling hanging sign under stone survives"
        );
        set_block_dim(dim, above.0, above.1, above.2, air);
        assert!(
            !placement_can_survive(reg, dim, &ctx, ceiling),
            "a ceiling hanging sign under air is rejected"
        );
        assert!(neighbor_loses_support(reg, ceiling, 1, air));
        assert!(!neighbor_loses_support(reg, ceiling, 1, stone));

        // `updateShape`: dropping the ceiling clears the sign.
        set_block_dim(dim, above.0, above.1, above.2, stone);
        set_block_dim(dim, hung.0, hung.1, hung.2, ceiling);
        set_block_dim(dim, above.0, above.1, above.2, air);
        note_fragile_supports_dim(dim, above.0, above.1, above.2);
        assert_eq!(
            block_at_dim(dim, hung.0, hung.1, hung.2),
            air,
            "losing the ceiling clears the ceiling hanging sign"
        );
    }
}

