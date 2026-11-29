// Tests for the server-side map pipeline in `map_data.rs`: the `MapItem.update` colour walk,
// the vanilla patch byte layout and the fill-clock cadence. Every expected value is either a
// state's `BlockState.getMapColor` id out of `assets/map_colors_1211.json` or a number the
// bytecode arithmetic produces, never a hand-maintained palette.
mod map_data_tests {
    use super::*;

    /// A deterministic world: two closures instead of a chunk store, so every test states the
    /// column it means. The pipeline under test is the production `map_update`.
    struct TestWorld {
        height: Box<dyn Fn(i32, i32) -> i32>,
        block: Box<dyn Fn(i32, i32, i32) -> u32>,
    }

    impl MapWorld for TestWorld {
        fn surface_height(&mut self, x: i32, z: i32) -> i32 {
            (self.height)(x, z)
        }

        fn state_at(&mut self, x: i32, y: i32, z: i32) -> u32 {
            (self.block)(x, y, z)
        }
    }

    fn registry() -> &'static crate::block_registry::BReg {
        breg().expect("block registry")
    }

    fn facts() -> &'static MapColorFacts {
        map_color_facts().expect("assets/map_colors_1211.json")
    }

    fn state(name: &str) -> u32 {
        registry().state_of(name, None)
    }

    fn packed(color: u8, brightness: u8) -> u8 {
        (color << 2) | brightness
    }

    fn flat_world(top: u32, top_y: i32) -> TestWorld {
        TestWorld {
            height: Box::new(move |_, _| top_y),
            block: Box::new(move |_, y, _| if y <= top_y { top } else { 0 }),
        }
    }

    /// The production adapter over the live server's own store and heightmap: a block placed in
    /// the world is what a map pixel votes with, at the pixel the geometry says.
    #[test]
    fn live_world_adapter_reads_the_server_heightmap_and_block_store() {
        let dim = DimId::Overworld;
        // Pixel (69, 69) of a map centred on (0, 0) at scale 0 covers block (5, 5).
        let (x, z, y) = (5, 5, 200);
        let before = block_at_dim(dim, x, y, z);
        let sand = state("minecraft:sand");
        place_block_dim(dim, x, y, z, sand);
        let sand_color = facts().color_of(sand);
        assert_ne!(sand_color, facts().color_of(state("minecraft:stone")));
        let mut colors = [0u8; MAP_COLORS_LEN];
        let mut dirty = MapDirty::default();
        let mut world = LiveMapWorld { dim };
        map_update(
            &mut world,
            registry(),
            facts(),
            0,
            (0, 0),
            (0.5, 0.5),
            crate::worldgen::dim_has_ceiling(dim),
            dim.min_y(),
            1,
            &mut colors,
            &mut dirty,
        );
        let pixel = colors[69 + 69 * MAP_SIDE];
        set_block_dim(dim, x, y, z, before);
        assert_eq!(pixel >> 2, sand_color, "pixel (69,69) must vote sand");
    }

    /// A flat stone world maps every pixel to `MapColor.STONE` with the map's height shading: the
    /// pixel that opens a column has no previous height, so it takes the `> 0.6` HIGH step, and
    /// every pixel after it sits on a flat delta and takes NORMAL.
    #[test]
    fn flat_stone_votes_stone_ids_and_column_opening_brightness() {
        let stone = facts().color_of(state("minecraft:stone"));
        assert_eq!(stone, 11, "pinned MapColor.STONE id");
        let mut colors = [0u8; MAP_COLORS_LEN];
        let mut dirty = MapDirty::default();
        let mut world = flat_world(state("minecraft:stone"), 63);
        let changed = map_update(
            &mut world,
            registry(),
            facts(),
            0,
            (0, 0),
            (0.5, 0.5),
            false,
            -64,
            1,
            &mut colors,
            &mut dirty,
        );
        assert!(changed, "a blank map must fill");
        assert_eq!(
            dirty.take(),
            Some(MapPatchRect {
                columns: 128,
                rows: 128,
                x: 0,
                y: 0
            }),
            "the first packet carries the whole map"
        );
        // The fill clock admits columns `k1 & 15 == step & 15` plus the ones a change cascades
        // into, so step 1 opens at column 1 and leaves column 0 for the tick whose step is 0.
        for row in 0..MAP_SIDE {
            let want = packed(stone, 1);
            for column in 1..MAP_SIDE {
                assert_eq!(
                    colors[column + row * MAP_SIDE],
                    want,
                    "pixel ({column},{row})"
                );
            }
            assert_eq!(colors[row * MAP_SIDE], 0, "column 0 waits for step 0");
        }
        let mut world = flat_world(state("minecraft:stone"), 63);
        assert!(map_update(
            &mut world,
            registry(),
            facts(),
            0,
            (0, 0),
            (0.5, 0.5),
            false,
            -64,
            16,
            &mut colors,
            &mut dirty
        ));
        assert_eq!(
            dirty.take(),
            Some(MapPatchRect {
                columns: 1,
                rows: 128,
                x: 0,
                y: 0
            }),
            "the last column is the only pending one"
        );
        for row in 0..MAP_SIDE {
            let want = packed(stone, if row == 0 { 2 } else { 1 });
            assert_eq!(colors[row * MAP_SIDE], want, "column 0 row {row}");
        }
    }

    /// A four-deep water column votes `MapColor.WATER` and shades by the counted depth:
    /// `depth * 0.1 + ((x + y) & 1) * 0.2` is 0.4 on even pixels (HIGH) and 0.6 on odd ones
    /// (NORMAL).
    #[test]
    fn water_column_votes_water_with_depth_brightness() {
        let water_state = state("minecraft:water");
        let water = facts().water;
        assert!(registry().is_liquid(water_state));
        let stone_state = state("minecraft:stone");
        let mut colors = [0u8; MAP_COLORS_LEN];
        let mut dirty = MapDirty::default();
        let mut world = TestWorld {
            height: Box::new(|_, _| 63),
            block: Box::new(move |_, y, _| match y {
                60..=63 => water_state,
                ..=59 => stone_state,
                _ => 0,
            }),
        };
        map_update(
            &mut world,
            registry(),
            facts(),
            0,
            (0, 0),
            (0.5, 0.5),
            false,
            -64,
            1,
            &mut colors,
            &mut dirty,
        );
        for row in 0..MAP_SIDE {
            // Step 1 opens at column 1 (see the fill-clock note above), so column 0 is still
            // blank on the first pass.
            assert_eq!(colors[row * MAP_SIDE], 0, "column 0 waits for step 0");
            for column in 1..MAP_SIDE {
                let want = packed(water, if (column + row) % 2 == 0 { 2 } else { 1 });
                assert_eq!(
                    colors[column + row * MAP_SIDE],
                    want,
                    "pixel ({column},{row})"
                );
            }
        }
    }

    /// A height step brightens the row it lands on and darkens the row that drops back, which is
    /// the `(d1 - d0) * 4 / (size + 4)` term at `scale = 3` (`size = 8`, so 4/12 per block: an
    /// 8-block step is 2.67, past the 0.6 threshold either way the parity term lands).
    #[test]
    fn height_step_sets_brightness_on_the_step_rows() {
        let stone_state = state("minecraft:stone");
        let stone = facts().color_of(stone_state);
        let run = |up: bool| {
            let mut colors = [0u8; MAP_COLORS_LEN];
            let mut dirty = MapDirty::default();
            let mut world = TestWorld {
                height: Box::new(move |_, z| match (up, z >= 0) {
                    (true, true) => 71,
                    (true, false) => 63,
                    (false, true) => 63,
                    (false, false) => 71,
                }),
                block: Box::new(move |_, y, _| if y <= 71 { stone_state } else { 0 }),
            };
            map_update(
                &mut world,
                registry(),
                facts(),
                3,
                (0, 0),
                (0.5, 0.5),
                false,
                -64,
                1,
                &mut colors,
                &mut dirty,
            );
            colors
        };
        // `scale = 3` refreshes only the 2n - 1 = 31 pixel columns around the carrier, which is
        // also the proof that nothing but the carrier's own position drives the window.
        let up = run(true);
        for column in 0..MAP_SIDE {
            let inside = (49..80).contains(&column);
            let step_row = up[column + 64 * MAP_SIDE];
            if inside {
                assert_eq!(step_row, packed(stone, 2), "column {column} step row");
                assert_eq!(
                    up[column + 65 * MAP_SIDE],
                    packed(stone, 1),
                    "column {column} row after the step"
                );
            } else {
                assert_eq!(step_row, 0, "column {column} is outside the scan window");
            }
        }
        let down = run(false);
        for column in 49..80 {
            assert_eq!(
                down[column + 64 * MAP_SIDE],
                packed(stone, 0),
                "column {column} drops into LOW"
            );
        }
    }

    /// At scale 0 vanilla divides the height delta by `size + 4 = 5` (`cvc.a` reads `i`,
    /// the `1 << scale` factor, at bci 831): a two-block step is `2 * 4/5 = 1.6`, past the
    /// 0.6 threshold no matter how the parity term lands. The `n + 4` misreading (4/132 per
    /// block) can never shade any natural terrain, so this fails on the old denominator.
    #[test]
    fn scale_zero_two_block_step_shades_both_rows() {
        let stone_state = state("minecraft:stone");
        let stone = facts().color_of(stone_state);
        let mut colors = [0u8; MAP_COLORS_LEN];
        let mut dirty = MapDirty::default();
        let mut world = TestWorld {
            height: Box::new(move |_, z| if z >= 0 { 65 } else { 63 }),
            block: Box::new(move |_, y, _| if y <= 65 { stone_state } else { 0 }),
        };
        map_update(
            &mut world,
            registry(),
            facts(),
            0,
            (0, 0),
            (0.5, 0.5),
            false,
            -64,
            1,
            &mut colors,
            &mut dirty,
        );
        // The carrier sits at pixel (64, 64) over block z = 0, so row 64 is the rise and
        // row 65 is the flat high plateau behind it.
        for column in 1..MAP_SIDE {
            assert_eq!(
                colors[column + 64 * MAP_SIDE],
                packed(stone, 2),
                "column {column} rise must shade HIGH"
            );
            assert_eq!(
                colors[column + 65 * MAP_SIDE],
                packed(stone, 1),
                "column {column} plateau stays NORMAL"
            );
        }
    }

    /// `MapPatch.mapColors` is `x + y * width`: `HoldingPlayer.createPatch` fills `bs[m + n * k]`
    /// (`eqt$a` offsets 62–92) and `MapPatch.applyToMap` reads the same expression (`eqt$b`
    /// offsets 110–149). A 2×5 rect therefore round-trips through the client's
    /// `chunks_exact(width)` decode without a transpose.
    #[test]
    fn patch_bytes_are_row_major_with_the_width_as_stride() {
        let rect = MapPatchRect {
            columns: 2,
            rows: 5,
            x: 10,
            y: 20,
        };
        let mut colors = [0u8; MAP_COLORS_LEN];
        let value = |column: usize, row: usize| (column + row * 2 + 1) as u8;
        for row in 0..5usize {
            for column in 0..2usize {
                colors[10 + column + (20 + row) * MAP_SIDE] = value(column, row);
            }
        }
        let bytes = map_patch_bytes(&colors[..], rect);
        assert_eq!(bytes, vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
        // The client half (`PlayEvent::MapItemData`): `colors.chunks_exact(width)`, row by row.
        let mut decoded = [0u8; MAP_COLORS_LEN];
        for (row, chunk) in bytes.chunks_exact(usize::from(rect.columns)).enumerate() {
            let start = (usize::from(rect.y) + row) * MAP_SIDE + usize::from(rect.x);
            decoded[start..start + usize::from(rect.columns)].copy_from_slice(chunk);
        }
        assert_eq!(decoded, colors, "patch round-trip must preserve the rect");
        // A column-major encoder (`x * height + y`) would emit these instead, and the client
        // would mirror the rect; the two layouts differ, so this pins the orientation.
        let mut transposed = Vec::new();
        for column in 0..2usize {
            for row in 0..5usize {
                transposed.push(value(column, row));
            }
        }
        assert_ne!(bytes, transposed);
    }

    /// The wire field order is `width, height, startX, startY` (`MapPatch.write`), then a VarInt
    /// length and the bytes.
    #[test]
    fn patch_wire_order_is_width_height_origin_then_bytes() {
        let rect = MapPatchRect {
            columns: 2,
            rows: 5,
            x: 10,
            y: 20,
        };
        let colors = [0u8; MAP_COLORS_LEN];
        let bytes = map_patch_bytes(&colors[..], rect);
        let patch = PlayMapPatch {
            columns: rect.columns,
            rows: rect.rows,
            x: rect.x,
            y: rect.y,
            colors: &bytes,
        };
        let (_, payload) =
            encode_play_map_item_data(1, 0, false, None, Some(&patch)).expect("patch encodes");
        // `map_id`, scale, locked, icons-present, then the patch's
        // `width, height, startX, startY, VarInt len`.
        assert_eq!(&payload[..9], &[1, 0, 0, 0, 2, 5, 10, 20, 10]);
        assert_eq!(payload.len(), 9 + bytes.len());
    }

    /// The fill clock: a holder's `step` admits only the columns whose `k1 & 15` matches, so a
    /// change at pixel column 5 is picked up by the tick whose step is 5 (mod 16) and never by
    /// one whose step is 2.
    #[test]
    fn fill_clock_scans_one_sixteenth_of_the_columns_per_tick() {
        let stone_state = state("minecraft:stone");
        let sand_state = state("minecraft:sand");
        let mut colors = [0u8; MAP_COLORS_LEN];
        let mut dirty = MapDirty::default();
        let mut world = flat_world(stone_state, 63);
        assert!(map_update(
            &mut world,
            registry(),
            facts(),
            0,
            (0, 0),
            (0.5, 0.5),
            false,
            -64,
            1,
            &mut colors,
            &mut dirty
        ));
        let _ = dirty.take();
        // Pixel column 5 covers block x = 5 - 64 = -59; make that one column sand.
        let mut changed_world = TestWorld {
            height: Box::new(|_, _| 63),
            block: Box::new(move |x, y, _| match (y <= 63, x == -59) {
                (false, _) => 0,
                (true, true) => sand_state,
                (true, false) => stone_state,
            }),
        };
        let quiet = map_update(
            &mut changed_world,
            registry(),
            facts(),
            0,
            (0, 0),
            (0.5, 0.5),
            false,
            -64,
            2,
            &mut colors,
            &mut dirty,
        );
        assert!(!quiet, "step 2 does not visit column 5");
        assert_eq!(dirty.take(), None);
        let found = map_update(
            &mut changed_world,
            registry(),
            facts(),
            0,
            (0, 0),
            (0.5, 0.5),
            false,
            -64,
            5,
            &mut colors,
            &mut dirty,
        );
        assert!(found, "step 5 visits column 5");
        assert_eq!(
            dirty.take(),
            Some(MapPatchRect {
                columns: 1,
                rows: 128,
                x: 5,
                y: 0
            }),
            "one column out is one column wide"
        );
        let sand = facts().color_of(sand_state);
        assert_eq!(colors[5 + MAP_SIDE], packed(sand, 1));
    }

    /// `MapItem.inventoryTick`'s gate: locked maps never rescan, an uncarried map never rescans,
    /// and a map from another dimension never rescans.
    #[test]
    fn scan_gate_matches_inventory_tick() {
        assert!(map_scans(false, true, true));
        assert!(
            !map_scans(true, true, true),
            "locked maps keep their pixels"
        );
        assert!(
            !map_scans(false, false, true),
            "a map in the bag is not drawn"
        );
        assert!(
            !map_scans(false, true, false),
            "another dimension is not drawn"
        );
    }

    /// The generated artifact's palette is internally consistent: every `(id, brightness)` byte
    /// decodes to `calculateRGBColor`, which is the identity the client texture relies on.
    #[test]
    fn map_colours_shade_like_calculate_rgb() {
        let facts = facts();
        assert_eq!(facts.material_rgb.len(), 64);
        assert_eq!(facts.material_rgb[0], Some(0), "NONE has colour 0");
        assert!(facts.material_rgb[62].is_none() && facts.material_rgb[63].is_none());
        assert_eq!(facts.brightness, [180, 220, 255, 135]);
        for id in 0..62usize {
            let material = facts.material_rgb[id].expect("palette slot");
            for slot in 0..4usize {
                let packed_id = id << 2 | slot;
                let want = if material == 0 {
                    0
                } else {
                    let modifier = facts.brightness[slot];
                    let channel = |shift: u32| ((material >> shift) & 255) * modifier / 255;
                    (0xFF00_0000 | channel(0) << 16 | channel(8) << 8 | channel(16)) as u32
                };
                assert_eq!(
                    facts.shaded_rgba[packed_id], want,
                    "packed {packed_id:#04x}"
                );
            }
        }
        assert_eq!(facts.shaded_rgba[0], 0, "MapColor.NONE is transparent");
        assert_eq!(facts.water, 12, "pinned MapColor.WATER id");
        assert_eq!(
            facts.state_colors.len(),
            26684,
            "one colour per protocol state"
        );
    }
}
