// SPDX-License-Identifier: LGPL-3.0-or-later

/// P0-2/P0-3/P0-5A coverage: claims gate every grief/interact surface the
/// handlers now consult, the blast slice respects them, and a non-rectangular
/// frame ignites under the opt-in custom-shapes config.
#[cfg(test)]
mod audit1_finish_tests {
    use super::*;

    struct DimRestore(Vec<(DimId, i32, i32, i32, u32)>);
    impl DimRestore {
        fn new() -> Self {
            Self(Vec::new())
        }
        fn set(&mut self, dim: DimId, x: i32, y: i32, z: i32, st: u32) {
            self.0.push((dim, x, y, z, block_at_dim(dim, x, y, z)));
            set_block_dim(dim, x, y, z, st);
        }
    }
    impl std::ops::Drop for DimRestore {
        fn drop(&mut self) {
            for (dim, x, y, z, st) in self.0.drain(..).rev() {
                set_block_dim(dim, x, y, z, st);
            }
        }
    }

    /// A complete vanilla-shaped test portal: 2x3 interior, obsidian top and
    /// bottom rows plus side pillars, with the optional corners left untouched.
    fn write_test_portal(
        restore: &mut DimRestore,
        dim: DimId,
        x: i32,
        y: i32,
        z: i32,
        axis_x: bool,
    ) {
        let obsidian = name_to_state("obsidian").unwrap_or(2354);
        let portal = if axis_x { 5864 } else { 5865 };
        for off in 0..2 {
            let (px, pz) = if axis_x { (x + off, z) } else { (x, z + off) };
            restore.set(dim, px, y - 1, pz, obsidian);
            restore.set(dim, px, y + 3, pz, obsidian);
            for dy in 0..3 {
                restore.set(dim, px, y + dy, pz, portal);
            }
        }
        for dy in 0..3 {
            if axis_x {
                restore.set(dim, x - 1, y + dy, z, obsidian);
                restore.set(dim, x + 2, y + dy, z, obsidian);
            } else {
                restore.set(dim, x, y + dy, z - 1, obsidian);
                restore.set(dim, x, y + dy, z + 2, obsidian);
            }
        }
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn portal_frame_scan_recovers_axis_and_interior_bounds() {
        let _guard = world_guard();
        let dim = DimId::Overworld;
        let mut restore = DimRestore::new();
        let (x, y, z) = (31_000, 70, 31_000);
        write_test_portal(&mut restore, dim, x, y, z, true);
        assert_eq!(
            nether_portal_frame_at(dim, x + 1, y + 1, z),
            Some(NetherPortalFrame {
                axis_x: true,
                min_x: x,
                min_y: y,
                min_z: z,
                max_x: x + 1,
                max_y: y + 2,
                max_z: z,
            }),
            "the scan must recover the whole axis=x interior, not only the hit cell"
        );

        let (zx, zy, zz) = (31_040, 70, 31_000);
        write_test_portal(&mut restore, dim, zx, zy, zz, false);
        assert_eq!(
            nether_portal_frame_at(dim, zx, zy, zz + 1),
            Some(NetherPortalFrame {
                axis_x: false,
                min_x: zx,
                min_y: zy,
                min_z: zz,
                max_x: zx,
                max_y: zy + 2,
                max_z: zz + 1,
            }),
            "the scan must recover the whole axis=z interior, not only the hit cell"
        );
    }

    /// `NetherPortalBlock.updateShape`: the obsidian frame and the interior are each
    /// other's survival condition, so breaking a frame block clears the whole portal
    /// instead of leaving two orphaned columns behind.
    #[test]
    fn breaking_a_frame_block_clears_the_portal_interior() {
        let _guard = world_guard();
        let (me, _peer) = crate::effect_tests::client_pair();
        let me = Arc::new(me);
        // Creative: the break clears the cell and fans out the update, with none of the
        // survival bookkeeping the drop/durability tests cover.
        *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 1;
        let dim = DimId::Overworld;
        let mut restore = DimRestore::new();
        let (x, y, z) = (31_200, 70, 31_200);
        write_test_portal(&mut restore, dim, x, y, z, true);
        let obsidian = name_to_state("obsidian").unwrap_or(2354);
        assert_eq!(block_at_dim(dim, x, y, z), 5864, "the interior is a portal");
        finish_block_break(&me, dim, x, y - 1, z, obsidian);
        for px in [x, x + 1] {
            for dy in 0..3 {
                assert_eq!(
                    block_at_dim(dim, px, y + dy, z),
                    0,
                    "the interior at {px},{},{z} must go with the frame",
                    y + dy
                );
            }
        }
    }

    /// One broken interior cell leaves a rectangle that is no longer a portal, so the
    /// rest of the interior goes too — the same cascade vanilla reaches through
    /// `updateShape` on every neighbour.
    #[test]
    fn breaking_one_portal_cell_clears_the_rest_of_the_interior() {
        let _guard = world_guard();
        let (me, _peer) = crate::effect_tests::client_pair();
        let me = Arc::new(me);
        *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 1;
        let dim = DimId::Overworld;
        let mut restore = DimRestore::new();
        let (x, y, z) = (31_240, 70, 31_240);
        write_test_portal(&mut restore, dim, x, y, z, true);
        let portal = block_at_dim(dim, x, y, z);
        assert_eq!(portal, 5864);
        finish_block_break(&me, dim, x, y, z, portal);
        for px in [x, x + 1] {
            for dy in 0..3 {
                assert_eq!(
                    block_at_dim(dim, px, y + dy, z),
                    0,
                    "the rest of the portal at {px},{},{z} must go with the cell",
                    y + dy
                );
            }
        }
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn enter_portal_reuses_existing_destination_without_writing_portal_site_blocks() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let mut restore = DimRestore::new();
        let (sx, sy, sz) = (4_096, 200, 4_096);
        write_test_portal(&mut restore, DimId::Overworld, sx, sy, sz, true);

        let (tx, ty, tz) = (512, 200, 512);
        let stone = name_to_state("stone").unwrap_or(1);
        for dx in -1..=2 {
            restore.set(DimId::Nether, tx + dx, ty - 1, tz, stone);
        }
        let (ex, ey, ez) = (tx + 4, ty, tz);
        write_test_portal(&mut restore, DimId::Nether, ex, ey, ez, true);

        let mut baseline = HashMap::new();
        for x in tx - 2..=ex + 3 {
            for y in ty - 2..=ty + 5 {
                for z in tz - 2..=tz + 2 {
                    baseline.insert((x, y, z), block_at_dim(DimId::Nether, x, y, z));
                }
            }
        }

        let (client, _peer) = crate::effect_tests::client_pair();
        let me = Arc::new(client);
        *me.pos.lock().unwrap_or_else(|e| e.into_inner()) =
            (sx as f64 + 0.5, sy as f64, sz as f64 + 0.5, 0.0, 0.0, true);
        *me.lastp.lock().unwrap_or_else(|e| e.into_inner()) =
            (sx as f64 + 0.5, sy as f64, sz as f64 + 0.5);
        enter_portal(&me, 5864, sx, sy, sz, 0.0, 0.0, 1);

        assert_eq!(
            *me.dim.lock().unwrap_or_else(|e| e.into_inner()),
            DimId::Nether
        );
        let (x, y, z, ..) = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
        assert!(
            (x - (ex as f64 + 0.5)).abs() < 1.0e-9
                && (y - ey as f64).abs() < 1.0e-9
                && (z - (ez as f64 + 0.5)).abs() < 1.0e-9,
            "the player lands inside the existing portal at the preserved relative offset: {x},{y},{z}"
        );
        for (pos, before) in baseline {
            assert_eq!(
                block_at_dim(DimId::Nether, pos.0, pos.1, pos.2),
                before,
                "existing-portal reuse must not write the destination site at {pos:?}"
            );
        }
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn closest_existing_portal_uses_scaled_distance_low_y_and_hard_radius() {
        let _guard = world_guard();
        let dim = DimId::Overworld;
        let mut restore = DimRestore::new();
        let (x, z) = (31_200, 31_200);
        let policy = portal_search_policy(DimId::Nether, dim);
        write_test_portal(&mut restore, dim, x, 70, z, true);
        write_test_portal(&mut restore, dim, x, 90, z, true);
        // The nearest low cell is y=72 and the nearest high cell y=90, both
        // nine blocks from y=81; vanilla's lowest-y tiebreak chooses y=70's frame.
        let (frame, _) = find_existing_portal(
            dim,
            x,
            81,
            z,
            policy,
            NETHER_PORTAL_BLOCK,
            NETHER_PORTAL_FRAME_BLOCK,
        )
        .expect("a portal inside the search radius");
        assert_eq!(frame.min_y, 70, "lowest y breaks an equal-distance tie");

        assert!(
            find_existing_portal(
                dim,
                x + 130,
                81,
                z,
                policy,
                NETHER_PORTAL_BLOCK,
                NETHER_PORTAL_FRAME_BLOCK,
            )
            .is_none(),
            "the horizontal radius is a hard bound"
        );

        let high_x = x + 1_000;
        write_test_portal(&mut restore, dim, high_x, 320, z, true);
        assert!(
            find_existing_portal(
                dim,
                high_x,
                321,
                z,
                policy,
                NETHER_PORTAL_BLOCK,
                NETHER_PORTAL_FRAME_BLOCK,
            )
            .is_none(),
            "portal cells outside the dimension's valid y range are ignored"
        );
    }

    #[test]
    fn portal_relative_offset_round_trips_inside_frame_without_touching_neighbors() {
        let frame = NetherPortalFrame {
            axis_x: true,
            min_x: 500,
            min_y: 70,
            min_z: 600,
            max_x: 501,
            max_y: 73,
            max_z: 600,
        };
        let relative =
            portal_relative_position(frame, (501.0, 71.1, 600.5), PLAYER_ENTITY_DIMENSIONS);
        assert!((relative.0 - 0.5).abs() < 1.0e-9);
        assert!((relative.1 - 0.5).abs() < 1.0e-9);
        assert!(
            relative.2.abs() < 1.0e-9,
            "the portal plane centre has zero forward offset"
        );
        let exit = portal_position_in_frame(frame, relative, PLAYER_ENTITY_DIMENSIONS);
        assert!(
            (exit.0 - 501.0).abs() < 1.0e-9,
            "axis=x centre stays centred: {exit:?}"
        );
        assert!((exit.1 - 71.1).abs() < 1.0e-9);
        assert!((exit.2 - 600.5).abs() < 1.0e-9);

        let at_min = portal_position_in_frame(frame, (0.0, 0.0, 0.0), PLAYER_ENTITY_DIMENSIONS);
        let at_max = portal_position_in_frame(frame, (1.0, 1.0, 0.0), PLAYER_ENTITY_DIMENSIONS);
        assert!((at_min.0 - 500.3).abs() < 1.0e-9);
        assert!((at_max.0 - 501.7).abs() < 1.0e-9);
        assert!(at_min.1 >= 70.0 && at_max.1 + 1.8 <= 74.0 + 1.0e-9);
        let forward_min =
            portal_position_in_frame(frame, (0.5, 0.5, -10.0), PLAYER_ENTITY_DIMENSIONS);
        let forward_max =
            portal_position_in_frame(frame, (0.5, 0.5, 10.0), PLAYER_ENTITY_DIMENSIONS);
        assert!((forward_min.2 - 600.3).abs() < 1.0e-9);
        assert!((forward_max.2 - 600.7).abs() < 1.0e-9);
    }

    #[test]
    fn portal_ticks_advance_only_on_game_tick_edges() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let uuid = [0x5bu8; 16];
        clear_portal_game_ticks(uuid);
        assert_eq!(advance_portal_game_ticks(uuid, 100), 1);
        assert_eq!(
            advance_portal_game_ticks(uuid, 100),
            1,
            "same-tick polls are idempotent"
        );
        assert_eq!(advance_portal_game_ticks(uuid, 101), 2);
        assert_eq!(
            advance_portal_game_ticks(uuid, 111),
            12,
            "missed server ticks count in full"
        );
        assert_eq!(
            advance_portal_game_ticks(uuid, 105),
            12,
            "a backwards stamp cannot rewind the wait"
        );
        assert_eq!(
            advance_portal_game_ticks(uuid, 106),
            12,
            "a backwards stamp cannot rewind the last-tick watermark either"
        );
        clear_portal_game_ticks(uuid);
        assert_eq!(advance_portal_game_ticks(uuid, 200), 1);
        assert_eq!(advance_portal_game_ticks(uuid, 204), 5);
        assert_eq!(
            decay_portal_game_ticks(uuid, 205),
            1,
            "portal time decays by four per game tick outside"
        );
        assert_eq!(
            advance_portal_game_ticks(uuid, 206),
            2,
            "re-entry before expiry resumes the remainder"
        );
        assert_eq!(
            decay_portal_game_ticks(uuid, 207),
            0,
            "the remainder expires instead of going negative"
        );
        assert_eq!(
            advance_portal_game_ticks(uuid, 208),
            1,
            "re-entry after expiry starts over"
        );
        clear_portal_game_ticks(uuid);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn nonworking_bed_explosion_removes_both_halves_and_lights_exposed_crater_fire() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let dim = DimId::Nether;
        let reg = block_registry::breg().unwrap();
        let (x, y, z) = (32_600, 200, 32_600);
        let _tile_drops = play_vanilla_test_support::AtomicRuleGuard::store(&GR_DO_TILE_DROPS, 0);

        let bed = reg.state_of("minecraft:red_bed", None);
        let stone = reg.state_of("minecraft:stone", None);
        let obsidian = reg.state_of("minecraft:obsidian", None);
        let head = (x, y, z);
        let foot = (x, y, z + 1);
        // A stone field so the blast has a crater to draw its fire rolls from,
        // with one obsidian shelf that survives at power 5. The obsidian floor
        // (y-2) is blast-proof, so every destroyed cell on the field's bottom
        // layer (y-1) sits on a solid-render block — vanilla's fire tail only
        // lights a removed cell directly above `isSolidRender`, and without a
        // surviving floor every candidate reads air beneath it.
        for dx in -3..=3 {
            for dy in -1..=2 {
                for dz in -3..=3 {
                    set_block_dim(dim, x + dx, y + dy, z + dz, stone);
                }
            }
        }
        for dx in -3..=3 {
            for dz in -3..=3 {
                set_block_dim(dim, x + dx, y - 2, z + dz, obsidian);
            }
        }
        let shelf = (x + 2, y, z);
        set_block_dim(dim, shelf.0, shelf.1 - 1, shelf.2, obsidian);
        set_block_dim(dim, head.0, head.1, head.2, bed);
        set_block_dim(dim, foot.0, foot.1, foot.2, bed);

        // The blast raycast seed and every fire roll draw from the shared
        // world stream; seeding pins both under `world_guard`.
        world_rng::seed(9);
        explode_nonworking_bed(dim, head, foot, x, y, z);

        assert_eq!(
            block_at_dim(dim, head.0, head.1, head.2),
            0,
            "bed head is removed"
        );
        assert_eq!(
            block_at_dim(dim, foot.0, foot.1, foot.2),
            0,
            "bed foot is removed"
        );
        let fire = name_to_state("fire").expect("fire state");
        // The blast removes the stone floor cell beside the shelf, and the
        // owner's fire tail may then light that same cell: the obsidian floor
        // under it is solid-render, so it is a legal crater-fire candidate.
        // Either outcome proves the stone was blasted.
        let beside = block_at_dim(dim, shelf.0 - 1, shelf.1 - 1, shelf.2);
        assert!(
            beside == 0 || beside == fire,
            "power 5 reaches the stone floor beside the shelf (got {beside})"
        );
        assert_eq!(
            block_at_dim(dim, shelf.0, shelf.1 - 1, shelf.2),
            obsidian,
            "the fire-supporting obsidian survives the blast"
        );
        // The owner's fire tail: every cell it lit is air above a solid-render
        // block inside the crater, and the fire flag actually ran.
        let mut lit = 0;
        for dx in -6..=6 {
            for dy in -4..=4 {
                for dz in -6..=6 {
                    let (px, py, pz) = (x + dx, y + dy, z + dz);
                    if block_at_dim(dim, px, py, pz) != fire {
                        continue;
                    }
                    lit += 1;
                    assert!(
                        reg.is_solid_render(block_at_dim(dim, px, py - 1, pz)),
                        "crater fire at ({px},{py},{pz}) must sit on a solid-render block"
                    );
                }
            }
        }
        assert!(lit > 0, "a fire-flagged power-5 blast lights crater fire");

        for dx in -6..=6 {
            for dy in -4..=4 {
                for dz in -6..=6 {
                    set_block_dim(dim, x + dx, y + dy, z + dz, 0);
                }
            }
        }
    }

    fn stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, body) in entries {
            let name = name.as_bytes();
            let offset = out.len() as u32;
            let mut crc = flate2::Crc::new();
            crc.update(body);
            let crc = crc.sum();
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&[0; 4]);
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name);
            out.extend_from_slice(body);

            central.extend_from_slice(b"PK\x01\x02");
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&[0; 4]);
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&(body.len() as u32).to_le_bytes());
            central.extend_from_slice(&(body.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&[0; 8]);
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name);
        }
        let start = out.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(central.len() as u32).to_le_bytes());
        out.extend_from_slice(&start.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn minimal_vanilla_jar(path: &std::path::Path) {
        let obj: &[u8] = b"{}";
        let entries: &[(&str, &[u8])] = &[
            ("data/minecraft/dimension_type/overworld.json", obj),
            ("data/minecraft/worldgen/noise_settings/overworld.json", obj),
            ("data/minecraft/worldgen/biome/plains.json", obj),
            ("data/minecraft/tags/block/mineable/pickaxe.json", obj),
            ("data/minecraft/chat_type/chat.json", obj),
            ("data/minecraft/trim_pattern/sentry.json", obj),
            ("data/minecraft/trim_material/iron.json", obj),
            ("data/minecraft/wolf_variant/pale.json", obj),
            ("data/minecraft/painting_variant/alban.json", obj),
            ("data/minecraft/damage_type/in_fire.json", obj),
            ("data/minecraft/banner_pattern/creeper.json", obj),
            ("data/minecraft/enchantment/sharpness.json", obj),
            ("data/minecraft/jukebox_song/13.json", obj),
        ];
        std::fs::write(path, stored_zip(entries)).unwrap();
    }

    #[test]
    fn jar_backed_synthetic_config_stream_has_known_packs_registries_and_tags() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        let root = std::env::temp_dir().join(format!("megu-config-ok-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::env::set_current_dir(&root).unwrap();
        let jar = root.join("minimal-server.jar");
        minimal_vanilla_jar(&jar);
        std::env::set_var("MEGU_VANILLA_JAR", &jar);

        let config =
            synthesize_vanilla_config_packets().expect("minimal JAR backs a complete stream");
        assert_eq!(
            config.first().map(|(id, _)| *id),
            Some(0x0c),
            "vanilla feature flags precede registry sync"
        );
        assert!(
            config
                .iter()
                .any(|(id, _)| *id == CONFIG_S2C_SELECT_KNOWN_PACKS_767),
            "select_known_packs must be present"
        );
        assert_eq!(
            config
                .iter()
                .filter(|(id, _)| *id == CONFIG_S2C_REGISTRY_DATA_767)
                .count(),
            SYNCED_REGISTRIES.len(),
            "every synced registry must be present"
        );
        for kind in SYNCED_REGISTRIES {
            let want = format!("minecraft:{kind}");
            assert!(
                config.iter().any(|(id, packet)| {
                    *id == CONFIG_S2C_REGISTRY_DATA_767
                        && config_registry_header(packet).is_some_and(|(name, _)| name == want)
                }),
                "missing registry {want}"
            );
        }
        assert!(
            config.iter().any(|(id, _)| *id == 0x0d),
            "update tags must be present"
        );
        validate_config_exchange_packets(&config).unwrap();
        validate_config_exchange_ready().expect("the JAR-only install is configuration-ready");
    }

    #[test]
    fn config_validator_fails_when_capture_and_jar_are_both_absent() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        let root = std::env::temp_dir().join(format!("megu-config-missing-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::env::set_current_dir(&root).unwrap();
        std::env::set_var("MEGU_VANILLA_JAR", root.join("does-not-exist.jar"));
        let error = validate_config_exchange_ready()
            .expect_err("no capture and no usable JAR must fail fast");
        assert!(
            error.contains("cannot open")
                || error.contains("synced registries")
                || error.contains("vanilla datapack"),
            "unexpected validator error: {error}"
        );
    }
}

#[cfg(test)]
mod claims_portals_blast_tests {
    use super::*;

    fn claim_for(dim: DimId, bx: i32, bz: i32, owner: &str) -> (DimId, i32, i32) {
        let key = claim_chunk_key(dim, bx, bz);
        live_claims()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                key,
                LiveClaimRecord {
                    owner: owner.into(),
                    trusted: std::collections::BTreeSet::new(),
                    created_tick: 0,
                },
            );
        key
    }

    fn unclaim(key: (DimId, i32, i32)) {
        live_claims()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
    }

    /// Claimed chunk: an outsider cannot modify blocks, open containers,
    /// touch or hurt entities, or let an explosion take the chunk; the
    /// owner and an OP-4 bypass as before.
    #[test]
    fn claims_gate_blocks_containers_entities_and_explosions() {
        let _world_guard = world_guard();
        let dim = DimId::Overworld;
        // Deep in a claim-free region of the flat test world.
        let (bx, bz) = (24_032, 24_032);
        let key = claim_for(dim, bx, bz, "alice");

        assert!(
            !can_player_modify_block(dim, bx, bz, "mallory", 0),
            "outsider TNT ignite / dig / place / sign / bucket denied"
        );
        assert!(!can_player_open_container(
            dim, bx, bz, "mallory-uuid", "mallory", false
        ));
        assert!(!can_player_interact_entity(
            dim, bx, bz, "mallory-uuid", "mallory", false
        ));
        assert!(!can_player_damage_entity(
            dim, bx, bz, "mallory-uuid", "mallory", false
        ));
        // An explosion sourced outside the claim still cannot reach in.
        assert!(!can_explosion_damage_block(dim, bx + 64, bz + 64, bx, bz, None));
        // OpenPAC semantics: a claim does not protect itself from a blast it
        // hosts — the owner's own TNT inside their land still works.
        assert!(can_explosion_damage_block(dim, bx, bz, bx, bz, None));

        assert!(can_player_modify_block(dim, bx, bz, "alice", 0));
        assert!(can_player_open_container(
            dim, bx, bz, "alice-uuid", "alice", false
        ));
        assert!(can_player_modify_block(dim, bx, bz, "mallory", 4));
        // Unclaimed neighbours stay open.
        assert!(can_player_modify_block(dim, bx + 32, bz, "mallory", 0));
        assert!(can_explosion_damage_block(
            dim,
            bx + 64,
            bz + 64,
            bx + 32,
            bz,
            None
        ));

        unclaim(key);
    }

    /// The blast slice itself honours the claim verdict: a claimed target
    /// cell survives while an unclaimed neighbour in the same slice breaks.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn blast_slice_leaves_claimed_cells_intact() {
        let _world_guard = world_guard();
        let dim = DimId::Overworld;
        let (cx, cy, cz) = (26_000, 100, 26_000);
        let stone = name_to_state("stone").unwrap();
        let key = claim_for(dim, cx, cz, "alice");
        set_block_dim(dim, cx, cy, cz, stone);
        set_block_dim(dim, cx + 16, cy, cz, stone);

        // Source sits outside the claim so the target-side verdict denies it
        // (a blast the claim hosts itself would be allowed to self-grief).
        apply_blast_slice(
            dim,
            [cx + 64, cy, cz],
            &[
                BlastRemoval {
                    pos: [cx, cy, cz],
                },
                BlastRemoval {
                    pos: [cx + 16, cy, cz],
                },
            ],
        );

        assert_ne!(
            block_at_dim(dim, cx, cy, cz),
            0,
            "claimed cell survives the slice"
        );
        assert_eq!(
            block_at_dim(dim, cx + 16, cy, cz),
            0,
            "unclaimed neighbour still breaks"
        );
        set_block_dim(dim, cx, cy, cz, 0);
        unclaim(key);
    }
}

/// P0-5A coverage: a non-rectangular frame ignites under the opt-in custom
/// shapes config. Needs the vanilla pack for the block registry, so it sits
/// behind the same `megu_vanilla_data` gate as the other live-wire tests.
#[cfg(all(test, megu_vanilla_data))]
mod custom_portal_tests {
    use super::*;

    /// With `MEGU_CUSTOM_PORTAL_SHAPES=1` a non-rectangular obsidian ring
    /// (corners are air, so the strict vanilla rectangle check rejects it)
    /// still ignites its interior.
    #[test]
    fn custom_shaped_portal_ignites_when_enabled() {
        crate::test_support::require_vanilla_data();
        let _world_guard = world_guard();
        let dim = DimId::Overworld;
        let reg = block_registry::breg().unwrap();
        let obsidian = reg.state_of("minecraft:obsidian", None);
        // 5x5 silhouette with air corners — a ring, not a rectangle.
        let (bx, by, bz) = (28_000, 140, 28_000);
        let frame: &[(i32, i32)] = &[
            (1, 0),
            (2, 0),
            (3, 0),
            (0, 1),
            (4, 1),
            (0, 2),
            (4, 2),
            (0, 3),
            (4, 3),
            (1, 4),
            (2, 4),
            (3, 4),
        ];
        let mut prev = Vec::new();
        for dx in 0..5 {
            for dy in 0..5 {
                prev.push((bx + dx, by + dy, block_at_dim(dim, bx + dx, by + dy, bz)));
            }
        }
        for &(dx, dy) in frame {
            set_block_dim(dim, bx + dx, by + dy, bz, obsidian);
        }
        let prev_flag = std::env::var("MEGU_CUSTOM_PORTAL_SHAPES").ok();
        std::env::set_var("MEGU_CUSTOM_PORTAL_SHAPES", "1");
        let ignited = try_ignite_nether_portal(reg, dim, bx + 2, by + 2, bz);
        match prev_flag {
            Some(v) => std::env::set_var("MEGU_CUSTOM_PORTAL_SHAPES", v),
            None => std::env::remove_var("MEGU_CUSTOM_PORTAL_SHAPES"),
        }
        assert!(ignited, "custom ring ignited");
        let st = block_at_dim(dim, bx + 2, by + 2, bz);
        assert!(
            st == 5864 || st == 5865,
            "interior cell is a portal state, got {st}"
        );
        for &(px, py, st0) in &prev {
            set_block_dim(dim, px, py, bz, st0);
        }
    }
}

/// The metadata bodies above are hand-written mirrors of
/// `proto/src/entity_metadata.rs`, which this binary cannot link (see the
/// section comment at the top of this file). These tests pin every constant and
/// every emitted `(index, serializer)` pair to that canonical source and to the
/// values a vanilla 1.21.1 client resolves, so an index or serializer can never
/// drift again on a live connection.
#[cfg(test)]
mod entity_metadata_parity_tests {
    use super::*;

    /// The canonical 1.21.1 entity-metadata table this binary mirrors.
    const CANONICAL_METADATA: &str = include_str!("../proto/src/entity_metadata.rs");

    /// A body split into `(index, serializer, payload)` triples — exactly what
    /// the client loops over after the entity id.
    fn meta_entries(body: &[u8]) -> Vec<(u8, u8, Vec<u8>)> {
        let mut sl = body;
        let eid = read_varint(&mut sl);
        assert!(eid.is_some(), "body starts with the entity id");
        let mut out = Vec::new();
        while sl.first().is_some_and(|&index| index != META_TERMINATOR) {
            let index = sl[0];
            let serializer = sl[1];
            let rest = &sl[2..];
            let len = meta_payload_len(rest, serializer);
            out.push((index, serializer, rest[..len].to_vec()));
            sl = &rest[len..];
        }
        assert_eq!(sl, &[META_TERMINATOR], "body ends with one terminator");
        out
    }

    /// The payload width the serializer owns; a body that disagrees would run
    /// off the end, which is the misparse this pins against.
    fn meta_payload_len(sl: &[u8], serializer: u8) -> usize {
        match serializer {
            META_SERIALIZER_BYTE => 1,
            META_SERIALIZER_INT | META_SERIALIZER_POSE => {
                let mut rest = sl;
                let _ = read_varint(&mut rest);
                sl.len() - rest.len()
            }
            META_SERIALIZER_FLOAT => 4,
            META_SERIALIZER_OPTIONAL_BLOCK_POS => {
                if sl[0] == 0 {
                    1
                } else {
                    9
                }
            }
            other => panic!("no 1.21.1 payload layout for serializer {other}"),
        }
    }

    /// The canonical `meta_index` constant of one class submodule.
    fn canonical_index(module: &str, name: &str) -> Option<u8> {
        let mut current = String::new();
        for line in CANONICAL_METADATA.lines() {
            let line = line.trim();
            if let Some(rest) = line.strip_prefix("pub mod ") {
                current = rest.trim_end_matches('{').trim().to_string();
                continue;
            }
            let Some(decl) = line.strip_prefix("pub const ") else {
                continue;
            };
            let Some((declared, value)) = decl.split_once(": u8 = ") else {
                continue;
            };
            if current == module && declared.trim() == name {
                return value.trim_end_matches(';').trim().parse().ok();
            }
        }
        None
    }

    /// The canonical `MetaSerializer` ordinal of one variant.
    fn canonical_serializer(variant: &str) -> Option<u8> {
        for line in CANONICAL_METADATA.lines() {
            let line = line.trim();
            let Some(decl) = line.strip_suffix(',') else {
                continue;
            };
            let Some((declared, value)) = decl.split_once(" = ") else {
                continue;
            };
            if declared.trim() == variant {
                return value.trim().parse().ok();
            }
        }
        None
    }

    #[test]
    fn metadata_constants_track_the_canonical_1_21_1_table() {
        for (variant, id) in [
            ("Byte", META_SERIALIZER_BYTE),
            ("Int", META_SERIALIZER_INT),
            ("Float", META_SERIALIZER_FLOAT),
            ("OptionalBlockPos", META_SERIALIZER_OPTIONAL_BLOCK_POS),
            ("Pose", META_SERIALIZER_POSE),
            ("OptionalComponent", META_SERIALIZER_OPTIONAL_COMPONENT),
            ("String", META_SERIALIZER_STRING),
            ("ItemStack", META_SERIALIZER_ITEM_STACK),
            ("Boolean", META_SERIALIZER_BOOLEAN),
            ("Rotations", META_SERIALIZER_ROTATIONS),
            ("Direction", META_SERIALIZER_DIRECTION),
            ("OptionalUuid", META_SERIALIZER_OPTIONAL_UUID),
            ("VillagerData", META_SERIALIZER_VILLAGER_DATA),
            ("OptionalUnsignedInt", META_SERIALIZER_OPTIONAL_UNSIGNED_INT),
            ("CatVariant", META_SERIALIZER_CAT_VARIANT),
            ("WolfVariant", META_SERIALIZER_WOLF_VARIANT),
            ("FrogVariant", META_SERIALIZER_FROG_VARIANT),
            ("PaintingVariant", META_SERIALIZER_PAINTING_VARIANT),
            ("Vector3", META_SERIALIZER_VECTOR3),
            ("Quaternion", META_SERIALIZER_QUATERNION),
        ] {
            assert_eq!(canonical_serializer(variant), Some(id), "{variant}");
        }
        for (module, name, index) in [
            ("entity", "SHARED_FLAGS", META_INDEX_SHARED_FLAGS),
            ("entity", "POSE", META_INDEX_POSE),
            ("living_entity", "HEALTH", META_INDEX_HEALTH),
            ("living_entity", "SLEEPING_POS", META_INDEX_SLEEPING_POS),
            ("snow_golem", "PUMPKIN", META_INDEX_SNOW_GOLEM_PUMPKIN),
            ("tamable_animal", "FLAGS", META_INDEX_TAMABLE_FLAGS),
            ("wolf", "COLLAR_COLOR", META_INDEX_WOLF_COLLAR),
            ("cat", "COLLAR_COLOR", META_INDEX_CAT_COLLAR),
        ] {
            assert_eq!(
                canonical_index(module, name),
                Some(index),
                "meta_index::{module}::{name}"
            );
        }
    }

    /// The registration table is the id set the encoder refuses to step out of.
    /// Ids are append-only in vanilla, so the order is `0..=30` with no holes
    /// and no id past `quaternion`; `vector3` and `quaternion` are the two rows
    /// this binary has no producer for, and they still have to be named here so
    /// a display-entity spawn cannot invent 31 or 32.
    #[test]
    fn serializer_registration_is_the_canonical_zero_to_thirty_order() {
        let ids: Vec<u8> = META_SERIALIZER_REGISTRATION
            .iter()
            .map(|&(id, _)| id)
            .collect();
        assert_eq!(ids, (0..=30u8).collect::<Vec<_>>());
        for &(id, name) in META_SERIALIZER_REGISTRATION {
            assert_eq!(canonical_serializer(name), Some(id), "{name}");
            assert!(meta_serializer_registered(id), "{name} at {id}");
        }
        assert_eq!(META_SERIALIZER_VECTOR3, 29);
        assert_eq!(META_SERIALIZER_QUATERNION, 30);
        assert!(
            !meta_serializer_registered(31),
            "1.21.1 registers 31 serializers (0..=30)"
        );
    }

    /// Every payload this binary can build, written out and compared with the
    /// layout its serializer owns: the id is derived from the value, so a
    /// variant mapped to the wrong serializer would put a readable payload
    /// under a layout the client parses differently. The expected bytes are
    /// written from the 1.21.1 codec (`ByteBufCodecs`/`BlockPos`/holder
    /// reference kinds), not from `MetaValue::encode`'s output.
    #[test]
    fn every_meta_value_writes_its_serializer_id_and_payload_layout() {
        let mut packed_pos = Vec::new();
        write_pos(&mut packed_pos, 1, 2, 3);
        let mut some_pos = vec![1];
        some_pos.extend_from_slice(&packed_pos);

        let mut varint_300 = Vec::new();
        write_varint(&mut varint_300, 300);
        let mut varint_8 = Vec::new();
        write_varint(&mut varint_8, 8);
        let mut string_brown = Vec::new();
        write_str(&mut string_brown, "brown");
        let mut villager = Vec::new();
        for field in [1i64, 2, 3] {
            write_varint(&mut villager, field);
        }
        let mut cat_id = Vec::new();
        write_varint(&mut cat_id, 4);
        let mut holder_id = Vec::new();
        write_varint(&mut holder_id, 5);
        let mut some_uuid = vec![1];
        some_uuid.extend_from_slice(&[0xabu8; 16]);

        let cases: Vec<(MetaValue, &str, Vec<u8>)> = vec![
            (MetaValue::Byte(0x2a), "Byte", vec![0x2a]),
            (MetaValue::Int(300), "Int", varint_300),
            (MetaValue::Float(13.5), "Float", 13.5f32.to_be_bytes().to_vec()),
            (
                MetaValue::OptionalBlockPos(Some((1, 2, 3))),
                "OptionalBlockPos",
                some_pos,
            ),
            (MetaValue::OptionalBlockPos(None), "OptionalBlockPos", vec![0]),
            (MetaValue::Pose(POSE_SLEEPING), "Pose", vec![2]),
            (
                MetaValue::OptionalComponent(Some(vec![0x08, 0x00])),
                "OptionalComponent",
                vec![1, 0x08, 0x00],
            ),
            (
                MetaValue::OptionalComponent(None),
                "OptionalComponent",
                vec![0],
            ),
            (MetaValue::String("brown".into()), "String", string_brown),
            (MetaValue::ItemStack(vec![0x01, 0x02]), "ItemStack", vec![1, 2]),
            (MetaValue::Boolean(true), "Boolean", vec![1]),
            (
                MetaValue::Rotations([1.0, 2.0, 3.0]),
                "Rotations",
                [
                    1.0f32.to_be_bytes(),
                    2.0f32.to_be_bytes(),
                    3.0f32.to_be_bytes(),
                ]
                .concat(),
            ),
            (MetaValue::Direction(3), "Direction", vec![3]),
            (
                MetaValue::OptionalUuid(Some([0xabu8; 16])),
                "OptionalUuid",
                some_uuid,
            ),
            (MetaValue::OptionalUuid(None), "OptionalUuid", vec![0]),
            (
                MetaValue::VillagerData {
                    kind: 1,
                    profession: 2,
                    level: 3,
                },
                "VillagerData",
                villager,
            ),
            (
                MetaValue::OptionalUnsignedInt(Some(7)),
                "OptionalUnsignedInt",
                varint_8,
            ),
            (
                MetaValue::OptionalUnsignedInt(None),
                "OptionalUnsignedInt",
                vec![0],
            ),
            (MetaValue::CatVariant(4), "CatVariant", cat_id),
            (MetaValue::FrogVariant(4), "FrogVariant", vec![4]),
            // `ByteBufCodecs.holder` reference kind: registry id + 1.
            (MetaValue::WolfVariant(4), "WolfVariant", holder_id.clone()),
            (
                MetaValue::PaintingVariant(4),
                "PaintingVariant",
                holder_id,
            ),
        ];
        for (value, name, payload) in cases {
            assert_eq!(canonical_serializer(name), Some(value.serializer()), "{name}");
            let mut encoded = Vec::new();
            value.encode(&mut encoded);
            assert_eq!(encoded, payload, "{name} payload");
        }
    }

    #[test]
    fn sleep_metadata_writes_pose_6_and_an_optional_block_pos_at_14() {
        let bed = (12, 64, -7);
        let sleeping = meta_entries(&sleep_meta_pkt(77, true, bed));
        assert_eq!(sleeping.len(), 2);
        assert_eq!(
            (sleeping[0].0, sleeping[0].1),
            (META_INDEX_POSE, META_SERIALIZER_POSE),
            "Entity.DATA_POSE is index 6"
        );
        assert_eq!(sleeping[0].2, vec![2], "Pose.SLEEPING");
        assert_eq!(
            (sleeping[1].0, sleeping[1].1),
            (META_INDEX_SLEEPING_POS, META_SERIALIZER_OPTIONAL_BLOCK_POS),
            "LivingEntity.DATA_SLEEPING_POS_ID is index 14, OptionalBlockPos"
        );
        let mut packed = vec![1];
        write_pos(&mut packed, bed.0, bed.1, bed.2);
        assert_eq!(sleeping[1].2, packed, "presence flag then packed position");

        let awake = meta_entries(&sleep_meta_pkt(77, false, bed));
        assert_eq!(
            (awake[0].0, awake[0].1, awake[0].2.clone()),
            (META_INDEX_POSE, META_SERIALIZER_POSE, vec![0]),
            "Pose.STANDING"
        );
        assert_eq!(
            (awake[1].0, awake[1].1, awake[1].2.clone()),
            (
                META_INDEX_SLEEPING_POS,
                META_SERIALIZER_OPTIONAL_BLOCK_POS,
                vec![0]
            ),
            "no bed: the presence flag alone"
        );
    }

    #[test]
    fn mob_health_metadata_writes_a_float_at_index_9() {
        let body = mob_health_metadata(41, 13.5);
        let rows = meta_entries(&body);
        assert_eq!(rows.len(), 1);
        assert_eq!(
            (rows[0].0, rows[0].1),
            (META_INDEX_HEALTH, META_SERIALIZER_FLOAT),
            "LivingEntity.DATA_HEALTH_ID is index 9, not the flags at 8"
        );
        assert_eq!(rows[0].2, 13.5f32.to_be_bytes().to_vec());
    }

    #[test]
    fn collar_metadata_names_the_wolf_at_20_and_the_cat_at_22() {
        let wolf = meta_entries(&pet_collar_metadata(9, WOLF_ENTITY_TYPE, 14));
        assert_eq!(wolf.len(), 1);
        assert_eq!(
            (wolf[0].0, wolf[0].1),
            (META_INDEX_WOLF_COLLAR, META_SERIALIZER_INT),
            "Wolf.DATA_COLLAR_COLOR is index 20, Int"
        );
        assert_eq!(wolf[0].2, vec![14]);

        let cat = meta_entries(&pet_collar_metadata(9, 15, 11));
        assert_eq!(cat.len(), 1);
        assert_eq!(
            (cat[0].0, cat[0].1),
            (META_INDEX_CAT_COLLAR, META_SERIALIZER_INT),
            "Cat.DATA_COLLAR_COLOR is index 22, not the boolean RELAX_STATE_ONE at 21"
        );
        assert_eq!(cat[0].2, vec![11]);
    }

    #[test]
    fn pose_metadata_writes_shared_flags_and_the_pose_they_imply() {
        let glide = meta_entries(&encode_player_pose_metadata(3, false, false, true));
        assert_eq!(
            (glide[0].0, glide[0].1, glide[0].2.clone()),
            (META_INDEX_SHARED_FLAGS, META_SERIALIZER_BYTE, vec![0x80]),
            "the gliding bit"
        );
        assert_eq!(
            (glide[1].0, glide[1].1, glide[1].2.clone()),
            (META_INDEX_POSE, META_SERIALIZER_POSE, vec![1]),
            "Pose.FALL_FLYING"
        );

        let crouch = meta_entries(&encode_player_pose_metadata(3, true, false, false));
        assert_eq!(crouch[0].2, vec![0x02], "the sneaking bit");
        assert_eq!(crouch[1].2, vec![5], "Pose.CROUCHING");
    }

    /// Where the glide fixture stands: far from every other fixture and over air
    /// once the test paints it, so no generated terrain is consulted.
    const GLIDE_CELL: (i32, i32, i32) = (30_000, 70, 30_000);

    /// An airborne player wearing one Elytra, standing at [`GLIDE_CELL`].
    fn glide_fixture() -> Client {
        let (client, _peer) = effect_tests::client_pair();
        let (x, y, z) = (
            f64::from(GLIDE_CELL.0) + 0.5,
            f64::from(GLIDE_CELL.1),
            f64::from(GLIDE_CELL.2) + 0.5,
        );
        {
            let mut pos = client.pos.lock().unwrap_or_else(|e| e.into_inner());
            pos.0 = x;
            pos.1 = y;
            pos.2 = z;
            pos.5 = false;
        }
        client.inv.lock().unwrap_or_else(|e| e.into_inner()).insert(
            6,
            (name_to_item("elytra").expect("elytra item"), 1, Vec::new()),
        );
        client
    }

    fn set_elytra_damage(client: &Client, damage: i64) {
        let mut inv = client.inv.lock().unwrap_or_else(|e| e.into_inner());
        let chest = inv.get_mut(&6).expect("the fixture wears an Elytra");
        comp_set_varint(&mut chest.2, COMP_DAMAGE, damage);
    }

    #[test]
    fn fall_flying_start_rejects_a_spent_elytra_and_levitation() {
        let _guard = world_guard();
        let client = glide_fixture();
        // `GLIDE_CELL` is 70 blocks up, above the generated surface of this
        // column, so the body reads air without a block write here.
        assert!(
            can_start_fall_flying(&client),
            "an airborne player with an intact Elytra may glide"
        );

        // `ElytraItem.isFlyEnabled` is `damage < max_damage - 1`, so 431 of 432
        // is one point short of breaking and already spent.
        set_elytra_damage(&client, 431);
        assert!(!can_start_fall_flying(&client), "431/432 cannot glide");
        set_elytra_damage(&client, 430);
        assert!(can_start_fall_flying(&client), "430/432 still glides");

        let levitation = effects::effect_registry_id("levitation")
            .and_then(effects::effect_internal_id)
            .expect("levitation is in the effect registry");
        client
            .effs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Eff {
                id: levitation,
                amp: 0,
                left: 200,
            });
        assert!(!can_start_fall_flying(&client), "levitation cannot glide");
        client
            .effs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        assert!(
            can_start_fall_flying(&client),
            "the gate returns once the Levitation is gone"
        );
    }

    /// The water arm needs the block-state registry, which a strict-public tree
    /// ships without; the gate itself is shared with the test above.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn fall_flying_start_rejects_a_body_in_water() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let client = glide_fixture();
        set_block(GLIDE_CELL.0, GLIDE_CELL.1, GLIDE_CELL.2, 0);
        assert!(can_start_fall_flying(&client), "dry air may glide");

        let water = name_to_state("water").expect("water block state");
        set_block(GLIDE_CELL.0, GLIDE_CELL.1, GLIDE_CELL.2, water);
        assert!(
            !can_start_fall_flying(&client),
            "a body in water cannot glide, even with the head clear"
        );
        set_block(GLIDE_CELL.0, GLIDE_CELL.1, GLIDE_CELL.2, 0);
        assert!(can_start_fall_flying(&client), "drained, it may glide again");
    }
}

// ---------------- container, cake, flower pot and bell parity ----------------
//
// Every expectation below is written from the vanilla derivation documented on
// the helper it pins, not from the helper's own output, so a change in the port
// has to disagree with the jar to pass.

#[cfg(all(test, megu_vanilla_data))]
mod block_use_parity_tests {
    use super::*;

    /// `LeverBlock.useWithoutItem` flips `powered`; `ButtonBlock.useWithoutItem`
    /// presses once and CONSUMEs while already powered. Both run through the
    /// production `try_use_block_family` dispatch arm.
    #[test]
    fn lever_and_button_press_flip_powered_through_use_path() {
        let _guard = world_guard();
        let (client, _peer) = effect_tests::client_pair();
        let me = Arc::new(client);
        let reg = breg().unwrap();
        let dim = DimId::Overworld;
        let pos = (32_100, 250, 32_100);

        let lever = reg.state_of("minecraft:lever", None);
        set_block_dim(dim, pos.0, pos.1, pos.2, lever);
        assert!(try_use_block_family(&me, dim, pos, lever, 0, 1));
        let pressed = block_at_dim(dim, pos.0, pos.1, pos.2);
        assert_eq!(reg.get_prop(pressed, "powered").as_deref(), Some("true"));
        assert!(try_use_block_family(&me, dim, pos, pressed, 0, 1));
        assert_eq!(
            reg.get_prop(block_at_dim(dim, pos.0, pos.1, pos.2), "powered").as_deref(),
            Some("false")
        );

        let button = reg.state_of("minecraft:stone_button", None);
        set_block_dim(dim, pos.0, pos.1, pos.2, button);
        assert!(try_use_block_family(&me, dim, pos, button, 0, 1));
        let held_down = block_at_dim(dim, pos.0, pos.1, pos.2);
        assert_eq!(reg.get_prop(held_down, "powered").as_deref(), Some("true"));
        // Vanilla CONSUMEs a second press while powered — no state change.
        assert!(try_use_block_family(&me, dim, pos, held_down, 0, 1));
        assert_eq!(block_at_dim(dim, pos.0, pos.1, pos.2), held_down);
        set_block_dim(dim, pos.0, pos.1, pos.2, 0);
    }

    /// `ComparatorBlock`/`RepeaterBlock` `useWithoutItem` gate on `mayBuild`
    /// (Survival & Creative cycle, Adventure PASSes), while `LightBlock` is
    /// Creative-only (Survival & Adventure PASS).
    #[test]
    fn creative_gated_cycles_pass_in_survival_and_cycle_in_creative() {
        let _guard = world_guard();
        let (client, _peer) = effect_tests::client_pair();
        let me = Arc::new(client);
        let reg = breg().unwrap();
        let dim = DimId::Overworld;
        let pos = (32_200, 250, 32_200);

        // Adventure (`gm == 2`): cannot build, so all three PASS.
        *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 2;
        for name in ["minecraft:comparator", "minecraft:repeater", "minecraft:light"] {
            let state = reg.state_of(name, None);
            set_block_dim(dim, pos.0, pos.1, pos.2, state);
            assert!(
                !try_use_block_family(&me, dim, pos, state, 0, 1),
                "{name} must PASS for an adventure player"
            );
            assert_eq!(block_at_dim(dim, pos.0, pos.1, pos.2), state);
        }

        // Survival (`gm == 0`): `light` PASSes; `comparator` and `repeater` cycle.
        *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 0;
        let light = reg.state_of("minecraft:light", None);
        set_block_dim(dim, pos.0, pos.1, pos.2, light);
        assert!(
            !try_use_block_family(&me, dim, pos, light, 0, 1),
            "minecraft:light must PASS for a survival player"
        );
        assert_eq!(block_at_dim(dim, pos.0, pos.1, pos.2), light);

        // `LightBlock`'s gate is the whole of `canUseGameMasterBlocks`, so the
        // permission half alone is not enough: an operator in survival still
        // PASSes, and only an operator in Creative cycles the level. A dedicated
        // name keeps the shared fixture's own identity out of the op list.
        let (mut op_client, _op_peer) = effect_tests::client_pair_with_eid(970_301);
        op_client.name = "w1c-light-op".into();
        *op_client.gm.lock().unwrap_or_else(|e| e.into_inner()) = 0;
        *op_client.dim.lock().unwrap_or_else(|e| e.into_inner()) = dim;
        *op_client.pos.lock().unwrap_or_else(|e| e.into_inner()) = (
            f64::from(pos.0) + 0.5,
            f64::from(pos.1),
            f64::from(pos.2) + 0.5,
            0.0,
            0.0,
            true,
        );
        let op = Arc::new(op_client);
        ops_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set("w1c-light-op", 4, false);
        assert!(
            !try_use_block_family(&op, dim, pos, light, 0, 1),
            "an operator in survival must still PASS on minecraft:light"
        );
        assert_eq!(block_at_dim(dim, pos.0, pos.1, pos.2), light);
        *op.gm.lock().unwrap_or_else(|e| e.into_inner()) = 1;
        // The default light level is 15, so the first cycle wraps to 0.
        assert!(try_use_block_family(&op, dim, pos, light, 0, 1));
        let dimmed = block_at_dim(dim, pos.0, pos.1, pos.2);
        assert_eq!(reg.get_prop(dimmed, "level").as_deref(), Some("0"));
        assert!(try_use_block_family(&op, dim, pos, dimmed, 0, 1));
        assert_eq!(
            reg.get_prop(block_at_dim(dim, pos.0, pos.1, pos.2), "level").as_deref(),
            Some("1"),
            "the level cycles (level + 1) % 16"
        );
        ops_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove("w1c-light-op");
        set_block_dim(dim, pos.0, pos.1, pos.2, light);

        let comparator = reg.state_of("minecraft:comparator", None);
        set_block_dim(dim, pos.0, pos.1, pos.2, comparator);
        assert!(try_use_block_family(&me, dim, pos, comparator, 0, 1));
        let cycled = block_at_dim(dim, pos.0, pos.1, pos.2);
        assert_ne!(cycled, comparator);
        assert_eq!(reg.get_prop(cycled, "mode").as_deref(), Some("subtract"));

        let repeater = reg.state_of("minecraft:repeater", None);
        set_block_dim(dim, pos.0, pos.1, pos.2, repeater);
        assert!(try_use_block_family(&me, dim, pos, repeater, 0, 1));
        assert_eq!(
            reg.get_prop(block_at_dim(dim, pos.0, pos.1, pos.2), "delay").as_deref(),
            Some("2")
        );
        set_block_dim(dim, pos.0, pos.1, pos.2, 0);
    }

    /// `FenceGateBlock.useWithoutItem`: a free gate opens (never toggles shut
    /// on a second click semantics-wise — powered force-close is the redstone
    /// lane's write), and `SweetBerryBushBlock.useWithoutItem` picks berries
    /// only above age 1.
    #[test]
    fn fence_gate_opens_and_berry_bush_harvests_through_use_path() {
        let _guard = world_guard();
        let (client, _peer) = effect_tests::client_pair();
        let me = Arc::new(client);
        let reg = breg().unwrap();
        let dim = DimId::Overworld;
        let pos = (32_300, 250, 32_300);

        let gate = reg.state_of("minecraft:oak_fence_gate", None);
        set_block_dim(dim, pos.0, pos.1, pos.2, gate);
        assert!(try_use_block_family(&me, dim, pos, gate, 0, 1));
        let opened = block_at_dim(dim, pos.0, pos.1, pos.2);
        assert_eq!(reg.get_prop(opened, "open").as_deref(), Some("true"));

        let bush = reg.with_prop(
            reg.state_of("minecraft:sweet_berry_bush", None),
            "age",
            "3",
        );
        set_block_dim(dim, pos.0, pos.1, pos.2, bush);
        assert!(try_use_block_family(&me, dim, pos, bush, 0, 1));
        assert_eq!(
            reg.get_prop(block_at_dim(dim, pos.0, pos.1, pos.2), "age").as_deref(),
            Some("1")
        );
        set_block_dim(dim, pos.0, pos.1, pos.2, 0);
    }

    /// `Shulker.getProgressDeltaAabb(1.0F, facing, 0.0F, 0.5F)`: the box the lid
    /// swings through is the half-cell slab on the box's facing side, so `up`
    /// opens into the cell above and `north` into the cell to the north.
    #[test]
    fn shulker_lid_box_is_the_facing_side_half_cell() {
        let expected: [([i32; 3], [f64; 6]); 6] = [
            ([0, -1, 0], [0.0, -0.5, 0.0, 1.0, 0.0, 1.0]),
            ([0, 1, 0], [0.0, 1.0, 0.0, 1.0, 1.5, 1.0]),
            ([0, 0, -1], [0.0, 0.0, -0.5, 1.0, 1.0, 0.0]),
            ([0, 0, 1], [0.0, 0.0, 1.0, 1.0, 1.0, 1.5]),
            ([-1, 0, 0], [-0.5, 0.0, 0.0, 0.0, 1.0, 1.0]),
            ([1, 0, 0], [1.0, 0.0, 0.0, 1.5, 1.0, 1.0]),
        ];
        for (step, want) in expected {
            let (min, max) = shulker_progress_delta_aabb(1.0, step, 0.0, 0.5);
            let got = [min[0], min[1], min[2], max[0], max[1], max[2]];
            assert_eq!(got, want, "lid box for step {step:?}");
        }
    }

    /// The gate itself: an obstructing block in the facing cell closes the box,
    /// the same block in another dimension does not, and removing it reopens.
    #[test]
    fn shulker_lid_gate_reads_every_facing_in_its_own_dimension() {
        let _guard = world_guard();
        let reg = breg().unwrap();
        let base = reg.state_of("minecraft:shulker_box", None);
        let stone = reg.state_of("minecraft:stone", None);
        assert_ne!(base, 0);
        assert_ne!(stone, 0);
        let origin = (31_000, 250, 31_000);
        for (index, facing) in ["down", "up", "north", "south", "west", "east"]
            .into_iter()
            .enumerate()
        {
            let state = reg.with_prop(base, "facing", facing);
            assert_eq!(
                reg.get_prop(state, "facing").as_deref(),
                Some(facing),
                "{facing} must be a real facing value"
            );
            let (dx, dy, dz) = FACE_OFF[index];
            let pos = (
                origin.0 + index as i32 * 4,
                origin.1,
                origin.2 + index as i32 * 4,
            );
            let blocked_cell = (pos.0 + dx, pos.1 + dy, pos.2 + dz);
            set_block_dim(DimId::Overworld, pos.0, pos.1, pos.2, state);
            assert!(
                shulker_box_can_open(DimId::Overworld, pos, state),
                "{facing}: empty lid cell must open"
            );
            // The obstruction lands in another dimension first: the gate is a
            // per-level query and must not see it.
            set_block_dim(DimId::Nether, blocked_cell.0, blocked_cell.1, blocked_cell.2, stone);
            assert!(
                shulker_box_can_open(DimId::Overworld, pos, state),
                "{facing}: a Nether obstruction must not close an Overworld box"
            );
            set_block_dim(DimId::Overworld, blocked_cell.0, blocked_cell.1, blocked_cell.2, stone);
            assert!(
                !shulker_box_can_open(DimId::Overworld, pos, state),
                "{facing}: a block in the lid cell must close the box"
            );
            set_block_dim(DimId::Overworld, blocked_cell.0, blocked_cell.1, blocked_cell.2, 0);
            set_block_dim(DimId::Nether, blocked_cell.0, blocked_cell.1, blocked_cell.2, 0);
            assert!(
                shulker_box_can_open(DimId::Overworld, pos, state),
                "{facing}: clearing the lid cell must reopen the box"
            );
            set_block_dim(DimId::Overworld, pos.0, pos.1, pos.2, 0);
        }
    }

    /// `ShulkerBoxSlot.mayPlace` and `canPlaceItemThroughFace` reject exactly the
    /// shulker box block items, including every dyed variant.
    #[test]
    fn shulker_container_slots_reject_nested_shulker_boxes() {
        for stem in [
            "shulker_box",
            "white_shulker_box",
            "orange_shulker_box",
            "magenta_shulker_box",
            "light_blue_shulker_box",
            "yellow_shulker_box",
            "lime_shulker_box",
            "pink_shulker_box",
            "gray_shulker_box",
            "light_gray_shulker_box",
            "cyan_shulker_box",
            "purple_shulker_box",
            "blue_shulker_box",
            "brown_shulker_box",
            "green_shulker_box",
            "red_shulker_box",
            "black_shulker_box",
        ] {
            let item = name_to_item(stem).unwrap_or_else(|| panic!("{stem} item"));
            assert!(
                !shulker_menu_slot_accepts(item),
                "{stem} must not fit inside another shulker box"
            );
        }
        for stem in ["stone", "diamond", "oak_planks", "chest", "barrel"] {
            let item = name_to_item(stem).unwrap_or_else(|| panic!("{stem} item"));
            assert!(shulker_menu_slot_accepts(item), "{stem} may be stored");
        }
    }

    /// The ender chest is recognised by the registry name, so every facing state
    /// answers, and a chest is not mistaken for one.
    #[test]
    fn ender_chest_is_matched_by_name_across_all_facings() {
        let reg = breg().unwrap();
        let base = reg.state_of("minecraft:ender_chest", None);
        assert_ne!(base, 0);
        let mut matched = 0;
        for facing in ["north", "south", "west", "east"] {
            let state = reg.with_prop(base, "facing", facing);
            assert!(ender_chest_named(state), "ender_chest[{facing}] must match");
            matched += 1;
        }
        assert_eq!(matched, 4);
        assert!(!ender_chest_named(reg.state_of("minecraft:chest", None)));
        assert!(!ender_chest_named(reg.state_of("minecraft:trapped_chest", None)));
        assert!(!ender_chest_named(reg.state_of("minecraft:stone", None)));
    }

    /// `CakeBlock.eat`: one slice is `+2` food and `0.4` saturation, `bites`
    /// walks 0..=6 and the seventh slice replaces the block with air.
    #[test]
    fn cake_bites_advance_to_air_and_feed_two_food() {
        let _guard = world_guard();
        let (client, _peer) = effect_tests::client_pair();
        let me = Arc::new(client);
        *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 0;
        let reg = breg().unwrap();
        let dim = DimId::Overworld;
        let pos = (32_000, 250, 32_000);
        // Every slice needs room on the hunger bar, as `Player.canEat(false)` asks.
        for bites in 0..CAKE_MAX_BITES {
            let state = cake_state_with_bites(reg, bites);
            set_block_dim(dim, pos.0, pos.1, pos.2, state);
            *me.food.lock().unwrap_or_else(|e| e.into_inner()) = 19;
            *me.sat.lock().unwrap_or_else(|e| e.into_inner()) = 0.0;
            assert!(try_eat_cake(&me, dim, pos, state), "slice {bites} must be eaten");
            assert_eq!(*me.food.lock().unwrap_or_else(|e| e.into_inner()), 20);
            let sat = *me.sat.lock().unwrap_or_else(|e| e.into_inner());
            assert!((sat - CAKE_SLICE_SATURATION).abs() < 1e-6, "saturation {sat}");
            let advanced = (bites + 1).to_string();
            assert_eq!(
                reg.get_prop(block_at_dim(dim, pos.0, pos.1, pos.2), "bites")
                    .as_deref(),
                Some(advanced.as_str()),
                "bites after slice {bites}"
            );
        }
        let last = cake_state_with_bites(reg, CAKE_MAX_BITES);
        set_block_dim(dim, pos.0, pos.1, pos.2, last);
        *me.food.lock().unwrap_or_else(|e| e.into_inner()) = 19;
        assert!(try_eat_cake(&me, dim, pos, last), "the last slice is eaten");
        assert_eq!(block_at_dim(dim, pos.0, pos.1, pos.2), 0, "cake leaves air");
        // A full hunger bar refuses the slice and reports the click as unhandled
        // so the caller can fall through, exactly like `InteractionResult.PASS`.
        let again = cake_state_with_bites(reg, 0);
        set_block_dim(dim, pos.0, pos.1, pos.2, again);
        *me.food.lock().unwrap_or_else(|e| e.into_inner()) = 20;
        assert!(!try_eat_cake(&me, dim, pos, again), "full hunger cannot eat");
        assert_eq!(block_at_dim(dim, pos.0, pos.1, pos.2), again);
        set_block_dim(dim, pos.0, pos.1, pos.2, 0);
    }

    /// `CandleCakeBlock.useWithoutItem`: the slice is eaten against a fresh cake
    /// state, so the cell becomes `cake[bites=1]` and the candle comes back.
    #[test]
    fn candle_cake_leaves_a_bitten_cake_and_returns_the_candle() {
        let _guard = world_guard();
        let (client, _peer) = effect_tests::client_pair();
        let me = Arc::new(client);
        *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 0;
        let reg = breg().unwrap();
        let dim = DimId::Overworld;
        let pos = (32_100, 250, 32_100);
        let state = reg.state_of("minecraft:red_candle_cake", None);
        assert_ne!(state, 0);
        set_block_dim(dim, pos.0, pos.1, pos.2, state);
        *me.food.lock().unwrap_or_else(|e| e.into_inner()) = 18;
        *me.sat.lock().unwrap_or_else(|e| e.into_inner()) = 0.0;
        assert!(try_eat_cake(&me, dim, pos, state));
        assert_eq!(*me.food.lock().unwrap_or_else(|e| e.into_inner()), 20);
        let after = block_at_dim(dim, pos.0, pos.1, pos.2);
        assert_eq!(reg.name_of(after), "minecraft:cake");
        assert_eq!(reg.get_prop(after, "bites").as_deref(), Some("1"));
        let candle = name_to_item("red_candle").expect("red_candle item");
        let dropped = {
            let mut ds = drops().lock().unwrap_or_else(|e| e.into_inner());
            let found = ds.iter().any(|d| {
                d.item == candle
                    && d.cnt == 1
                    && (d.x - (pos.0 as f64 + 0.5)).abs() < 1.5
                    && (d.z - (pos.2 as f64 + 0.5)).abs() < 1.5
            });
            ds.retain(|d| {
                !(d.item == candle
                    && (d.x - (pos.0 as f64 + 0.5)).abs() < 1.5
                    && (d.z - (pos.2 as f64 + 0.5)).abs() < 1.5)
            });
            found
        };
        assert!(dropped, "eating candle_cake spawns the candle as a world drop");
        set_block_dim(dim, pos.0, pos.1, pos.2, 0);
    }

    /// `POTTED_BY_CONTENT` is the registry's own potted blocks: every plant the
    /// jar ships pots into its `potted_*` form and round-trips back, while an
    /// item that is not a plant never pots.
    #[test]
    fn flower_pot_table_is_driven_by_the_registry() {
        let _guard = world_guard();
        let reg = breg().unwrap();
        let potted_names = [
            "dandelion",
            "poppy",
            "blue_orchid",
            "allium",
            "azure_bluet",
            "red_tulip",
            "orange_tulip",
            "white_tulip",
            "pink_tulip",
            "oxeye_daisy",
            "cornflower",
            "lily_of_the_valley",
            "wither_rose",
            "torchflower",
            "red_mushroom",
            "brown_mushroom",
            "oak_sapling",
            "spruce_sapling",
            "birch_sapling",
            "jungle_sapling",
            "acacia_sapling",
            "dark_oak_sapling",
            "mangrove_propagule",
            "cherry_sapling",
            "fern",
            "dead_bush",
            "cactus",
            "bamboo",
            "crimson_fungus",
            "warped_fungus",
            "crimson_roots",
            "warped_roots",
            "azalea",
            "flowering_azalea",
        ];
        for stem in potted_names {
            let item = name_to_item(stem).unwrap_or_else(|| panic!("{stem} item"));
            let potted = potted_state_for_item(reg, item)
                .unwrap_or_else(|| panic!("{stem} has no potted block"));
            assert!(
                reg.name_of(potted).starts_with("minecraft:potted_"),
                "{stem} potted into {}",
                reg.name_of(potted)
            );
            assert_eq!(
                unpotted_plant_item(reg, potted),
                Some(item),
                "{stem} must round-trip out of its pot"
            );
        }
        // The bushes are the only `potted_<stem>_bush` spellings, so the probe
        // has to find them without a plant list.
        assert_eq!(
            potted_state_for_item(reg, name_to_item("azalea").unwrap())
                .map(|state| reg.name_of(state).to_string()),
            Some("minecraft:potted_azalea_bush".to_string())
        );
        assert_eq!(
            potted_state_for_item(reg, name_to_item("flowering_azalea").unwrap())
                .map(|state| reg.name_of(state).to_string()),
            Some("minecraft:potted_flowering_azalea_bush".to_string())
        );
        for stem in ["diamond", "stone", "iron_ingot", "apple", "torch"] {
            let item = name_to_item(stem).unwrap_or_else(|| panic!("{stem} item"));
            assert!(
                potted_state_for_item(reg, item).is_none(),
                "{stem} must not pot"
            );
        }
        // An occupied pot swaps back to the empty pot state.
        let potted = potted_state_for_item(reg, name_to_item("dandelion").unwrap()).unwrap();
        let empty = reg.state_of("minecraft:flower_pot", None);
        set_block_dim(DimId::Overworld, 32_200, 250, 32_200, potted);
        let (client, _peer) = effect_tests::client_pair();
        let me = Arc::new(client);
        assert!(try_use_flower_pot(
            &me,
            DimId::Overworld,
            (32_200, 250, 32_200),
            potted,
            0,
            0
        ));
        assert_eq!(block_at_dim(DimId::Overworld, 32_200, 250, 32_200), empty);
        assert_eq!(reg.name_of(empty), "minecraft:flower_pot");
        set_block_dim(DimId::Overworld, 32_200, 250, 32_200, 0);
    }

    /// Potting consumes exactly one plant in survival and none in creative.
    #[test]
    fn potting_a_plant_costs_one_item() {
        let _guard = world_guard();
        let reg = breg().unwrap();
        let dim = DimId::Overworld;
        for (x, gm, want_count) in [(32_300, 0u8, 1u8), (32_304, 1u8, 2u8)] {
            let (client, _peer) = effect_tests::client_pair();
            let me = Arc::new(client);
            *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = gm;
            let dandelion = name_to_item("dandelion").unwrap();
            me.inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(held_player_menu_slot(0), (dandelion, 2, Vec::new()));
            let empty = reg.state_of("minecraft:flower_pot", None);
            set_block_dim(dim, x, 250, 32_300, empty);
            assert!(try_use_flower_pot(&me, dim, (x, 250, 32_300), empty, 0, dandelion));
            assert_eq!(reg.name_of(block_at_dim(dim, x, 250, 32_300)), "minecraft:potted_dandelion");
            let left = me
                .inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&held_player_menu_slot(0))
                .map_or(0, |stack| stack.1);
            assert_eq!(left, want_count, "gm {gm} keeps {want_count} dandelions");
            set_block_dim(dim, x, 250, 32_300, 0);
        }
    }

    /// `BellBlock.isProperHit` and the highlight contract the raid lane exposes:
    /// a proper side hit rings, a top hit or a hit above the lip does not, and
    /// the glow reaches 48 blocks for 60 ticks.
    #[test]
    fn bell_rings_on_a_proper_hit_and_glows_raiders_within_forty_eight() {
                // Writes the shared live world; the guard keeps concurrent tests out.
        let _guard = crate::world_guard();
let reg = breg().unwrap();
        let base = reg.state_of("minecraft:bell", None);
        assert_ne!(base, 0);
        let floor = reg
            .with_prop(reg.with_prop(base, "attachment", "floor"), "facing", "north");
        // A floor bell rings from a hit on either Z face and neither X face.
        assert!(bell_hit_is_proper(floor, 2, 0.5));
        assert!(bell_hit_is_proper(floor, 3, 0.5));
        assert!(!bell_hit_is_proper(floor, 4, 0.5));
        assert!(!bell_hit_is_proper(floor, 5, 0.5));
        // Ceiling bells ring from any side face.
        let ceiling = reg.with_prop(base, "attachment", "ceiling");
        for face in 2..=5 {
            assert!(bell_hit_is_proper(ceiling, face, 0.5), "ceiling face {face}");
        }
        // A wall bell rings from the faces across its own axis.
        let wall = reg
            .with_prop(reg.with_prop(base, "attachment", "single_wall"), "facing", "north");
        assert!(!bell_hit_is_proper(wall, 2, 0.5));
        assert!(bell_hit_is_proper(wall, 4, 0.5));
        // Top and bottom faces never ring, and neither does a hit above the lip.
        for face in 0..2 {
            assert!(!bell_hit_is_proper(floor, face, 0.5), "face {face}");
        }
        assert!(!bell_hit_is_proper(floor, 2, 0.9));
        // The highlight is the raid lane's, and this is the contract it promises.
        assert_eq!(RAID_BELL_GLOWING_TICKS, 60);
        assert_eq!(RAID_BELL_GLOWING_RADIUS, 48);
        assert!(bell_glowing_range_contains((0, 64, 0), (48, 64, 0)));
        assert!(!bell_glowing_range_contains((0, 64, 0), (49, 64, 0)));
        // A proper hit on a real bell consumes the click.
        let dim = DimId::Overworld;
        set_block_dim(dim, 32_400, 250, 32_400, floor);
        assert!(try_ring_bell(dim, (32_400, 250, 32_400), floor, 2, 0.5));
        assert!(!try_ring_bell(dim, (32_400, 250, 32_400), floor, 0, 0.5));
        // A non-bell block never rings.
        let stone = reg.state_of("minecraft:stone", None);
        assert!(!try_ring_bell(dim, (32_400, 250, 32_400), stone, 2, 0.5));
        set_block_dim(dim, 32_400, 250, 32_400, 0);
    }

    /// A waxed sign answers every item with the failure sound and, because the
    /// edit handler reads the same `is_waxed` flag, refuses `SignUpdate` too.
    #[test]
    fn waxed_sign_rejects_edits_and_further_waxing() {
        let _guard = world_guard();
        let (client, _peer) = effect_tests::client_pair();
        let me = Arc::new(client);
        *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 0;
        let reg = breg().unwrap();
        let dim = DimId::Overworld;
        let pos = (32_500, 250, 32_500);
        let sign = reg.state_of("minecraft:oak_sign", None);
        assert_ne!(sign, 0);
        assert!(is_sign_block_state(sign));
        set_block_dim(dim, pos.0, pos.1, pos.2, sign);
        let honeycomb = name_to_item("honeycomb").expect("honeycomb item");
        me.inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(held_player_menu_slot(0), (honeycomb, 1, Vec::new()));
        assert!(
            use_sign_item(&me, dim, pos.0, pos.1, pos.2, 0, 1),
            "honeycomb waxes the sign"
        );
        assert!(sign_meta_at(dim, pos.0, pos.1, pos.2).is_waxed);
        assert!(
            !me.inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&held_player_menu_slot(0)),
            "the only honeycomb is consumed"
        );
        // Already waxed: the click is consumed with the failure sound and the
        // flag stays set, so the edit path's `is_waxed` guard keeps rejecting.
        assert!(use_sign_item(&me, dim, pos.0, pos.1, pos.2, 0, 2));
        assert!(sign_meta_at(dim, pos.0, pos.1, pos.2).is_waxed);
        set_block_dim(dim, pos.0, pos.1, pos.2, 0);
    }
}

/// The portal matrix is a table, not an enum pair: these tests pin that block detection
/// resolves through registry *names* and that routing resolves through the link registry.
#[cfg(test)]
mod portal_matrix_tests {
    use super::*;

    /// A portal block is recognised by its registry name, so a datapack that inserts
    /// states and renumbers everything after them cannot shift detection. Every state the
    /// registry calls a portal matches its predicate; no other state matches any.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn portal_predicates_match_registry_names_not_state_ids() {
        crate::test_support::require_vanilla_data();
        let reg = block_registry::breg().expect("the block registry");
        let mut nether_states = 0usize;
        for state in 0..reg.state_count() as u32 {
            match reg.name_of(state) {
                "minecraft:nether_portal" => {
                    nether_states += 1;
                    assert!(
                        is_nether_portal_state(state),
                        "state {state} is a nether portal"
                    );
                }
                "minecraft:end_portal" => assert!(
                    is_end_portal_state(state),
                    "state {state} is the end portal"
                ),
                "minecraft:end_gateway" => assert!(
                    is_end_gateway_state(state),
                    "state {state} is an end gateway"
                ),
                other => {
                    assert!(
                        !is_nether_portal_state(state),
                        "state {state} ({other}) is not a nether portal"
                    );
                    assert!(!is_end_portal_state(state), "state {state} ({other})");
                    assert!(!is_end_gateway_state(state), "state {state} ({other})");
                }
            }
        }
        // `nether_portal` has exactly the `axis=x` / `axis=z` pair.
        assert_eq!(nether_states, 2);
        // The write side resolves through the same table: what a completed frame fills
        // with is a state the predicate accepts.
        assert!(is_nether_portal_state(nether_portal_state_for(true)));
        assert!(is_nether_portal_state(nether_portal_state_for(false)));
        assert_ne!(
            nether_portal_state_for(true),
            nether_portal_state_for(false),
            "the two horizontal axes are distinct states"
        );
        assert_eq!(
            Some(nether_portal_state_for(true)),
            reg.checked_state(
                "minecraft:nether_portal",
                &[("axis".to_string(), "x".to_string())]
            )
        );
        assert!(is_end_portal_state(end_portal_state()));
        assert_eq!(end_portal_state(), reg.state_of("minecraft:end_portal", None));
    }

    /// Vanilla's rows survive the link table: the Overworld and the Nether are twins at
    /// an 8:1 horizontal ratio with their own search radii, and the End has no
    /// nether-portal destination at all.
    #[test]
    fn vanilla_portal_links_are_the_default_rows() {
        let to_nether = portal_link(DimId::Overworld).expect("the Overworld has a twin");
        assert_eq!(to_nether.to, DimId::Nether);
        assert_eq!(to_nether.search_radius, NETHER_PORTAL_SEARCH_RADIUS);
        assert_eq!(to_nether.coordinate_ratio, 0.125);
        assert_eq!(to_nether.portal_block, NETHER_PORTAL_BLOCK);
        assert_eq!(to_nether.frame_block, NETHER_PORTAL_FRAME_BLOCK);

        let to_overworld = portal_link(DimId::Nether).expect("the Nether has a twin");
        assert_eq!(to_overworld.to, DimId::Overworld);
        assert_eq!(
            to_overworld.search_radius,
            OVERWORLD_PORTAL_SEARCH_RADIUS
        );
        assert_eq!(to_overworld.coordinate_ratio, 8.0);

        // No row, no destination: the End stays unreachable through a nether portal.
        assert_eq!(portal_link(DimId::End), None);
        assert_eq!(nether_portal_target(DimId::End, 0, 64, 0), None);
        // A slot nothing ever links (200 belongs to the routing test below).
        assert_eq!(nether_portal_target(DimId::from_raw(202), 0, 64, 0), None);

        // A link the table cannot use is refused, so the default keeps answering.
        assert!(!register_portal_link(PortalLinkRule {
            coordinate_ratio: f64::NAN,
            ..to_nether
        }));
        assert!(!register_portal_link(PortalLinkRule {
            search_radius: 0,
            ..to_nether
        }));
    }

    /// A custom dimension becomes reachable by registering one row: its own ratio, its
    /// own radius, its own portal and frame blocks. Nothing in the port names the
    /// dimension.
    #[test]
    fn registered_portal_link_routes_a_custom_dimension() {
        // Slot 200 is never a registered dimension or another test's fixture.
        let realm = DimId::from_raw(200);
        assert_eq!(portal_link(realm), None, "an unwired slot has no destination");

        let rule = PortalLinkRule {
            from: realm,
            to: DimId::Overworld,
            portal_block: NETHER_PORTAL_BLOCK,
            frame_block: NETHER_PORTAL_FRAME_BLOCK,
            coordinate_ratio: 4.0,
            search_radius: 32,
        };
        assert!(register_portal_link(rule));
        assert_eq!(portal_link(realm), Some(rule));

        // The link owns the search policy, both radius and X/Z ratio.
        let policy = portal_search_policy(realm, DimId::Overworld);
        assert_eq!(policy.horizontal_radius, 32);
        assert_eq!(policy.scale_xz, 4.0);
        assert_eq!(policy.landing_min_y_margin, 4);
        assert_eq!(policy.landing_max_y_margin, 8);

        // 4:1 horizontal scaling onto the Overworld, Y inside its own window.
        assert_eq!(
            nether_portal_target(realm, 20, 64, -8),
            Some((DimId::Overworld, 80, 64, -32))
        );
        // The destination's window still bounds the landing: a source Y above the
        // Overworld buildable ceiling is clamped into it, not carried across.
        assert_eq!(
            nether_portal_target(realm, 0, 1_000, 0),
            Some((
                DimId::Overworld,
                0,
                portal_floor_ceiling(DimId::Overworld) - policy.landing_max_y_margin,
                0
            ))
        );

        // Re-registering the same source replaces the row instead of stacking a second.
        let retargeted = PortalLinkRule {
            coordinate_ratio: 2.0,
            search_radius: 8,
            ..rule
        };
        assert!(register_portal_link(retargeted));
        assert_eq!(portal_link(realm), Some(retargeted));
        assert_eq!(portal_search_policy(realm, DimId::Overworld).scale_xz, 2.0);

        // The vanilla rows are untouched by a custom registration.
        assert_eq!(
            portal_link(DimId::Overworld).map(|link| link.to),
            Some(DimId::Nether)
        );
        assert_eq!(portal_link(DimId::End), None);
    }

    /// The bed and respawn-anchor rules read the dimension rows, so a custom dimension's
    /// `dimension_type` decides them — the dimension list is gone from both call sites.
    #[test]
    fn bed_and_respawn_anchor_rules_read_the_dimension_rows() {
        assert!(crate::worldgen::dim_bed_works(DimId::Overworld));
        assert!(!crate::worldgen::dim_bed_works(DimId::Nether));
        assert!(!crate::worldgen::dim_bed_works(DimId::End));

        assert!(!crate::worldgen::dim_respawn_anchor_works(DimId::Overworld));
        assert!(crate::worldgen::dim_respawn_anchor_works(DimId::Nether));
        assert!(!crate::worldgen::dim_respawn_anchor_works(DimId::End));

        // A row that declares neither working agrees with both rules.
        let unregistered = DimId::from_raw(201);
        assert!(!crate::worldgen::dim_bed_works(unregistered));
        assert!(!crate::worldgen::dim_respawn_anchor_works(unregistered));
    }
}

