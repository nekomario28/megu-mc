// SPDX-License-Identifier: LGPL-3.0-or-later
/// The block-break loot seam: `minecraft:copy_components` (`source:
/// block_entity`) and `minecraft:dynamic` read the block entity a break is
/// retiring, so a named container keeps its name, a decorated pot drops its
/// sherds and a shulker box/head keeps the components its block entity owns.
///
/// Every test drives the production path — the block write that retires the
/// block entity, then the loot-table roll at that cell — because the dig path in
/// `play_protocol` does exactly that, and because the old seam (an empty
/// `source_components`, `at = None` from `block_destroy_drops`, no
/// `dynamic_sherds`) passes only if these assertions are never made.
#[cfg(test)]
mod loot_source_break_tests {
    use crate::*;
    use crate::nbt::Tag;

    /// A scratch cell: the block it replaced, the world RNG and any container
    /// slots it gained are restored on drop, so a failing assertion cannot leak
    /// a block, a container or an RNG stream into another test.
    struct LootCell {
        key: DimBlockPos,
        previous: u32,
        rng: u64,
    }

    impl LootCell {
        fn new(dim: DimId, x: i32, y: i32, z: i32) -> Self {
            Self {
                key: (dim, x, y, z),
                previous: block_at_dim(dim, x, y, z),
                rng: world_rng::saved_state(),
            }
        }

        fn place(&self, block: &str) -> u32 {
            let (dim, x, y, z) = self.key;
            let state = name_to_state(block).unwrap_or_else(|| panic!("unknown block {block}"));
            set_block_dim(dim, x, y, z, state);
            note_block_update_dim(dim, x, y, z, state);
            state
        }

        /// The dig path's order: the block write first (that is what retires the
        /// block entity), then the loot-table roll at the same cell.
        fn break_and_loot(&self, state: u32, held: Option<&Stack>) -> Vec<Stack> {
            let (dim, x, y, z) = self.key;
            set_block_dim(dim, x, y, z, 0);
            note_block_update_dim(dim, x, y, z, 0);
            block_loot_drop_stacks(state, held, Some(self.key)).unwrap_or_default()
        }
    }

    impl std::ops::Drop for LootCell {
        fn drop(&mut self) {
            let (dim, x, y, z) = self.key;
            set_block_dim(dim, x, y, z, self.previous);
            note_block_update_dim(dim, x, y, z, self.previous);
            unified_block_entities()
                .lock_unpoison()
                .remove(self.key);
            world_rng::restore(self.rng);
        }
    }

    fn item(name: &str) -> i64 {
        name_to_item(name).unwrap_or_else(|| panic!("unknown item {name}"))
    }

    /// The production seam needs the mounted vanilla block loot tables; a
    /// checkout without them reports the skip instead of passing silently.
    fn vanilla_block_loot_tables() -> bool {
        let mounted =
            breg().is_some() && crate::chest_loot::block_loot_table_available("minecraft:beacon");
        if !mounted {
            eprintln!(
                "loot_source_break_tests: skipped — no vanilla block registry or mounted \
                 loot_table/blocks data"
            );
        }
        mounted
    }

    /// The decorated-pot break gate reads two datapack tags
    /// (`#minecraft:breaks_decorated_pots` and
    /// `#minecraft:prevents_decorated_pot_shattering`), so the vanilla pack has to
    /// be published — the same mount the chest-loot tests perform. An isolated
    /// child, or a checkout with no extracted pack, skips with a note.
    fn mount_vanilla_datapack() -> bool {
        if crate::test_support::isolated_world_test() {
            return false;
        }
        if !crate::extracted_vanilla_pack_is_valid() {
            eprintln!("loot_source_break_tests: skipped — no extracted vanilla datapack");
            return false;
        }
        if crate::reload_datapacks(std::path::Path::new("datapacks"), None, false).is_err() {
            eprintln!("loot_source_break_tests: skipped — the vanilla datapack did not load");
            return false;
        }
        true
    }

    /// A tool stack carrying one enchantment, the shape `enchantments_get`
    /// reads for `match_tool` and for the pot-shatter gate.
    fn enchanted_tool(name: &str, enchantment: &str, level: i64) -> Stack {
        let id =
            enchant_id(enchantment).unwrap_or_else(|| panic!("unknown enchantment {enchantment}"));
        (
            item(name),
            1,
            vec![(COMP_ENCHANTMENTS, enchantments_data(&[(id, level)], true))],
        )
    }

    #[test]
    fn a_named_block_entity_copies_its_custom_name_onto_the_drop() {
        let _guard = crate::test_support::global_world_test_guard();
        if !vanilla_block_loot_tables() {
            return;
        }
        let cell = LootCell::new(DimId::Nether, 961, 70, 961);
        let beacon = cell.place("beacon");
        // The block entity's own NBT is the owner of the name; a beacon's table
        // copies `minecraft:custom_name` off `BlockEntity.collectComponents()`.
        let payload = block_entity_compound([
            ("id", block_entity_string("minecraft:beacon")),
            (
                "CustomName",
                block_entity_string(r#"{"text":"Beacon of Dawn"}"#),
            ),
        ]);
        assert!(restore_live_block_entity(cell.key, &payload));

        // Roll against the still-placed block: the live record is the source.
        let live = block_loot_drop_stacks(beacon, None, Some(cell.key))
            .expect("the beacon's vanilla table is mounted");
        assert_custom_name(&live, "Beacon of Dawn");

        // …and against the block a break already removed: the retiring write
        // parked the payload `playerDestroy` still reads.
        let broken = cell.break_and_loot(beacon, None);
        assert_custom_name(&broken, "Beacon of Dawn");
    }

    fn assert_custom_name(stacks: &[Stack], expected: &str) {
        assert_eq!(stacks.len(), 1, "the table rolls exactly one item");
        assert_eq!(stacks[0].0, item("beacon"));
        let name = comp_get(&stacks[0].2, COMP_CUSTOM_NAME)
            .expect("copy_components must carry the block entity's custom_name");
        assert_eq!(comp_text_string(name).as_deref(), Some(expected));
        // Byte-exact: the payload is the anonymous-NBT text component, not a
        // JSON round-trip of the block entity's stored spelling.
        assert_eq!(name, nbt_string(expected).as_slice());
    }

    /// The pot's four decoration sides in `PotDecorations` order.
    fn pot_nbt(sherds: [&str; 4]) -> Tag {
        block_entity_compound([
            ("id", block_entity_string("minecraft:decorated_pot")),
            (
                "sherds",
                block_entity_list(
                    8,
                    sherds
                        .iter()
                        .map(|sherd| block_entity_string(sherd))
                        .collect(),
                ),
            ),
        ])
    }

    const POT_SHERDS: [&str; 4] = [
        "minecraft:brick",
        "minecraft:angler_pottery_sherd",
        "minecraft:archer_pottery_sherd",
        "minecraft:brewer_pottery_sherd",
    ];

    #[test]
    fn a_pot_broken_with_a_pickaxe_drops_its_sherds_not_four_bricks() {
        // The tag mount runs in an isolated child, so the shared process never has
        // its datapack registry republished under a parallel test.
        if !mount_vanilla_datapack() {
            return;
        }
        if !vanilla_block_loot_tables() {
            return;
        }
        let _guard = crate::test_support::global_world_test_guard();
        let cell = LootCell::new(DimId::Nether, 963, 70, 963);
        let pot = cell.place("decorated_pot");
        assert!(restore_live_block_entity(cell.key, &pot_nbt(POT_SHERDS)));
        // A pickaxe is in `#minecraft:breaks_decorated_pots` and carries no
        // `#minecraft:prevents_decorated_pot_shattering` enchantment, so vanilla's
        // `playerWillDestroy` cracks the pot before `getDrops` and the table
        // takes its `minecraft:dynamic` sherds branch.
        let pickaxe = (item("diamond_pickaxe"), 1, Vec::new());
        let stacks = cell.break_and_loot(pot, Some(&pickaxe));
        assert_eq!(
            stacks
                .iter()
                .map(|stack| item_to_name(stack.0).unwrap_or_default())
                .collect::<Vec<_>>(),
            POT_SHERDS.map(|sherd| sherd.trim_start_matches("minecraft:").to_string()),
            "a cracked pot drops exactly its four decoration slots"
        );
        assert!(stacks.iter().all(|stack| stack.1 == 1));
        assert!(
            !stacks.iter().any(|stack| stack.0 == item("decorated_pot")),
            "a cracked pot does not drop itself"
        );
    }

    #[test]
    fn silk_touch_keeps_the_pot_and_its_pot_decorations() {
        if !mount_vanilla_datapack() {
            return;
        }
        if !vanilla_block_loot_tables() {
            return;
        }
        let _guard = crate::test_support::global_world_test_guard();
        let cell = LootCell::new(DimId::Nether, 965, 70, 965);
        let pot = cell.place("decorated_pot");
        assert!(restore_live_block_entity(cell.key, &pot_nbt(POT_SHERDS)));
        // Silk Touch is in `#minecraft:prevents_decorated_pot_shattering`, so the
        // pot never cracks and `copy_components [pot_decorations]` carries the
        // decorations onto the pot item.
        let silk = enchanted_tool("diamond_pickaxe", "silk_touch", 1);
        let stacks = cell.break_and_loot(pot, Some(&silk));
        assert_eq!(stacks.len(), 1);
        assert_eq!(stacks[0].0, item("decorated_pot"));
        assert_eq!(
            pot_item_sherds(&stacks[0]),
            POT_SHERDS.map(item),
            "the four sides survive as minecraft:pot_decorations"
        );
    }

    #[test]
    fn a_replaced_pot_never_inherits_the_previous_pots_sherds() {
        if !mount_vanilla_datapack() {
            return;
        }
        if !vanilla_block_loot_tables() {
            return;
        }
        let _guard = crate::test_support::global_world_test_guard();
        let cell = LootCell::new(DimId::Nether, 973, 70, 973);
        cell.place("decorated_pot");
        assert!(restore_live_block_entity(cell.key, &pot_nbt(POT_SHERDS)));
        let (dim, x, y, z) = cell.key;
        // Pot A with sherds is broken but its roll never runs (a break with
        // `doTileDrops` off), so its payload stays parked at the cell.
        set_block_dim(dim, x, y, z, 0);
        note_block_update_dim(dim, x, y, z, 0);
        // Pot B is empty, and no block entity record was ever written for it: the
        // placement's identity change must have voided A's parked payload.
        let empty = cell.place("decorated_pot");
        let pickaxe = (item("diamond_pickaxe"), 1, Vec::new());
        let stacks = cell.break_and_loot(empty, Some(&pickaxe));
        assert_eq!(stacks.len(), 4);
        assert!(
            stacks.iter().all(|stack| stack.0 == item("brick")),
            "an un-decorated pot drops four bricks, never the previous pot's sherds"
        );
    }

    #[test]
    fn a_broken_head_keeps_its_profile_and_note_block_sound() {
        let _guard = crate::test_support::global_world_test_guard();
        if !vanilla_block_loot_tables() {
            return;
        }
        let cell = LootCell::new(DimId::Nether, 967, 70, 967);
        let head = cell.place("player_head");
        let payload = block_entity_compound([
            ("id", block_entity_string("minecraft:skull")),
            (
                "note_block_sound",
                block_entity_string("minecraft:block.note_block.pling"),
            ),
            (
                "profile",
                block_entity_compound([
                    ("name", block_entity_string("Notch")),
                    (
                        "properties",
                        block_entity_list(
                            10,
                            vec![block_entity_compound([
                                ("name", block_entity_string("textures")),
                                ("value", block_entity_string("dGV4dHVyZXM=")),
                            ])],
                        ),
                    ),
                ]),
            ),
        ]);
        assert!(restore_live_block_entity(cell.key, &payload));
        let stacks = cell.break_and_loot(head, None);
        assert_eq!(stacks.len(), 1);
        assert_eq!(stacks[0].0, item("player_head"));
        // `player_head.json` copies profile, note_block_sound and custom_name.
        let profile = comp_get(&stacks[0].2, COMP_PROFILE)
            .expect("the skull's profile must survive the break");
        let decoded = skull_item_profile(&(stacks[0].0, 1, vec![(COMP_PROFILE, profile.to_vec())]))
            .expect("the profile payload decodes back into skull NBT");
        assert_eq!(
            block_entity_str_field(&decoded, "name").as_deref(),
            Some("Notch")
        );
        let sound = comp_get(&stacks[0].2, COMP_NOTE_BLOCK_SOUND)
            .expect("the skull's note_block_sound must survive the break");
        assert_eq!(
            apply_item_component_behavior(COMP_NOTE_BLOCK_SOUND, sound),
            Some(ComponentEffect::Sound(
                "minecraft:block.note_block.pling".to_string()
            ))
        );
    }

    #[test]
    fn a_container_roll_carries_its_slots_as_minecraft_container() {
        let _guard = crate::test_support::global_world_test_guard();
        if !vanilla_block_loot_tables() {
            return;
        }
        let cell = LootCell::new(DimId::Nether, 969, 70, 969);
        let shulker = cell.place("shulker_box");
        // `BaseContainerBlockEntity.collectImplicitComponents` serializes the
        // container's slots as `minecraft:container`; `chests()` owns them here.
        unified_block_entities().lock_unpoison().insert_container_items(
            cell.key,
            SlotMap::from_iter([
                (0i16, (item("apple"), 2u8, Vec::new())),
                (9i16, (item("dirt"), 5u8, Vec::new())),
            ]),
        );
        let stacks = block_loot_drop_stacks(shulker, None, Some(cell.key))
            .expect("the shulker box table is mounted");
        assert_eq!(stacks.len(), 1);
        assert_eq!(stacks[0].0, item("shulker_box"));
        let payload = comp_get(&stacks[0].2, COMP_CONTAINER)
            .expect("copy_components [container] must carry the box's slots");
        let decoded = decode_stack_list(payload, 256).expect("container payload decodes");
        // `ItemContainerContents` is positional, so slot 9 stays index 9.
        assert_eq!(decoded.len(), 10);
        assert_eq!(decoded[0], (item("apple"), 2, Vec::new()));
        assert_eq!(decoded[9], (item("dirt"), 5, Vec::new()));
    }

    #[test]
    fn a_silk_touched_hive_carries_its_bees_exactly_once() {
        let _guard = crate::test_support::global_world_test_guard();
        if !vanilla_block_loot_tables() {
            return;
        }
        let cell = LootCell::new(DimId::Nether, 971, 70, 971);
        let hive = cell.place("beehive");
        let (dim, x, y, z) = cell.key;
        let mut state = BeehiveState::default();
        assert!(state.try_enter_hive("minecraft:bee", true));
        register_world_block_entity(dim, (x, y, z), BlockEntity::Beehive(state));
        let silk = enchanted_tool("diamond_pickaxe", "silk_touch", 1);
        // The dig path's order: the write, then `BeehiveBlock.playerDestroy`'s
        // colony decision, then the roll — the occupants are already off the hive
        // record when the table runs.
        set_block_dim(dim, x, y, z, 0);
        note_block_update_dim(dim, x, y, z, 0);
        let kept = match break_world_beehive(dim, (x, y, z), hive, true) {
            Some(BeehiveBreak { kept, released, .. }) => {
                assert!(released.is_empty(), "silk touch releases no bee");
                kept
            }
            None => panic!("the hive record was not live"),
        };
        let hive_comps = beehive_bees_component(&kept).unwrap_or_default();
        assert!(!hive_comps.is_empty(), "silk touch keeps the colony");
        let stacks = block_loot_drop_stacks(hive, Some(&silk), Some(cell.key))
            .expect("the beehive table is mounted");
        assert_eq!(stacks.len(), 1);
        // What `play_protocol` does with the preserved half.
        let mut comps = stacks[0].2.clone();
        comps.extend(hive_comps.iter().cloned());
        assert_eq!(
            comps.iter().filter(|entry| entry.0 == COMP_BEES).count(),
            1,
            "exactly one minecraft:bees component: the loot context must not copy \
             the occupant list the break decision already took"
        );
        let drop_stack = (stacks[0].0, stacks[0].1, comps);
        assert_eq!(beehive_bees(&drop_stack).len(), 1);
    }
}

/// Every fixture here builds its states out of the block registry, so the
/// module compiles out in a strict-public export exactly like the other
/// registry-dependent suites. It must not stay on a bare `#[cfg(test)]`: the
/// tests then compile against a checkout where `require_vanilla_data()` panics
/// and half the whole-map test helpers (`ShardsWrite::remove`) do not exist.
#[cfg(all(test, megu_vanilla_data))]
mod main_rs_ops_tests {
    use crate::*;
    use crate::plate_test_helpers::*;
    use crate::flowing_fluid::Reader as _;

    /// `BasePressurePlateBlock` / `WeightedPressurePlateBlock` states resolve
    /// from the registry: the family is the `minecraft:pressure_plates` tag and
    /// the signal is the block's own property. The ranges this replaced
    /// (`5650`/`5651`, `5716..=5733`) were one jar's numbering, so this test
    /// builds every state it asserts on from a name plus a property value and
    /// never mentions a numeric state id.
    #[test]
    fn plate_states_resolve_from_registry_properties() {
        crate::test_support::require_vanilla_data();
        let Some(reg) = breg() else { return };
        // Boolean plates: `powered` is the whole signal.
        for name in [
            "minecraft:stone_pressure_plate",
            "minecraft:polished_blackstone_pressure_plate",
            "minecraft:oak_pressure_plate",
            "minecraft:cherry_pressure_plate",
        ] {
            let up = reg.with_prop(reg.state_of(name, None), "powered", "false");
            let down = reg.with_prop(up, "powered", "true");
            assert!(reg.in_tag(up, "minecraft:pressure_plates"), "{name} is a plate");
            assert_ne!(up, down, "{name}'s two states are distinct");
            assert!(plate_unpowered(up), "{name} reads up");
            assert!(!plate_unpowered(down), "{name} pressed is not up");
            assert!(plate_powered(down), "{name} pressed is a signal source");
            assert!(!plate_powered(up), "{name} up is not a signal source");
            assert_eq!(
                plate_set_pressed(reg, up, true),
                Some(down),
                "{name}: pressing writes the property, not an id offset"
            );
            assert_eq!(plate_set_pressed(reg, down, false), Some(up));
            // Idempotent: the tick re-reads every contact cell each pass.
            assert_eq!(plate_set_pressed(reg, down, true), None);
        }
        // Weighted plates carry `power` (the entity weight) and no boolean, so
        // the contact scan leaves them to the weight owner while the signal
        // read still sees them.
        for name in [
            "minecraft:heavy_weighted_pressure_plate",
            "minecraft:light_weighted_pressure_plate",
        ] {
            let empty = reg.with_prop(reg.state_of(name, None), "power", "0");
            let loaded = reg.with_prop(empty, "power", "7");
            assert!(reg.in_tag(empty, "minecraft:pressure_plates"), "{name} is a plate");
            assert!(!plate_powered(empty), "{name} at weight 0 has no signal");
            assert!(plate_powered(loaded), "{name} at weight 7 emits one");
            assert!(!plate_unpowered(empty), "{name} is not a writable boolean plate");
            assert_eq!(
                plate_set_pressed(reg, empty, true),
                None,
                "{name}: the pressed value is an entity weight, not a guess"
            );
        }
        // A non-plate state is never a plate, whatever its id.
        let stone = reg.state_of("minecraft:stone", None);
        assert!(!plate_powered(stone) && !plate_unpowered(stone));
        assert_eq!(plate_set_pressed(reg, stone, true), None);
    }

    /// `LightningRodBlock.onLightningStrike` then `LightningRodBlock.tick`: the
    /// bolt sets `POWERED`, and the rod's own scheduled callback 8 game ticks
    /// later clears it. Both halves go through the production functions the
    /// strike path and the scheduled-tick drain use.
    #[test]
    fn a_struck_lightning_rod_is_powered_then_released_by_its_own_tick() {
        crate::test_support::require_vanilla_data();
        let Some(reg) = breg() else { return };
        let _guard = world_guard();
        let (x, y, z) = (2_600_201, 70, -2_600_201);
        let key = (DimId::Overworld, x >> 4, z >> 4);
        let cell = local_idx(x, y, z);
        let rod = block_state_named(reg, "minecraft:lightning_rod").expect("lightning rod");
        {
            let mut w = world().write(&key);
            w.entry(key).or_default().insert(cell, rod);
        }
        // The scheduled-tick drain only collects ticks in a hot chunk.
        let saved_hot = test_region();
        set_test_region(HashSet::from([(x >> 4, z >> 4)]), HashSet::new());
        let saved_idx = TICK_IDX.load(Ordering::Relaxed);
        let saved_ticks = {
            let mut queued = block_ticks().lock_unpoison();
            std::mem::replace(&mut *queued, scheduled_ticks::ScheduledTicks::new())
        };
        TICK_IDX.store(1_000, Ordering::Relaxed);
        power_lightning_rod(DimId::Overworld, x, y, z);
        let struck = overlay_block_dim(DimId::Overworld, x, y, z).expect("the rod cell is live");
        assert_eq!(
            reg.get_prop(struck, "powered").as_deref(),
            Some("true"),
            "a rod that takes the bolt is POWERED"
        );
        assert_eq!(reg.name_of(struck), "minecraft:lightning_rod");
        assert!(
            plate_signal(reg, struck).is_none(),
            "sanity: the rod is not a plate state"
        );
        // Before the callback's deadline the rod stays powered.
        TICK_IDX.store(1_000 + server_ticks(LIGHTNING_ROD_POWERED_GT) - 1, Ordering::Relaxed);
        scheduled_block_tick();
        let still = overlay_block_dim(DimId::Overworld, x, y, z).expect("the rod cell is live");
        assert_eq!(
            reg.get_prop(still, "powered").as_deref(),
            Some("true"),
            "the release is 8 game ticks out, not immediate"
        );
        // On the deadline it clears.
        TICK_IDX.store(1_000 + server_ticks(LIGHTNING_ROD_POWERED_GT), Ordering::Relaxed);
        scheduled_block_tick();
        let released = overlay_block_dim(DimId::Overworld, x, y, z).expect("the rod cell is live");
        assert_eq!(
            reg.get_prop(released, "powered").as_deref(),
            Some("false"),
            "LightningRodBlock.tick clears POWERED"
        );
        // Clean up: the queue, the index, the region and the fixture cell.
        {
            let mut queued = block_ticks().lock_unpoison();
            *queued = saved_ticks;
        }
        TICK_IDX.store(saved_idx, Ordering::Relaxed);
        set_test_region(saved_hot.0, saved_hot.1);
        {
            let mut w = world().write_all();
            if let Some(chunk) = w.get_mut(&key) {
                chunk.remove(&cell);
                if chunk.is_empty() {
                    w.remove(&key);
                }
            }
        }
    }

    /// P1-8: the reader answers the `dimension_type` fact itself, so a datapack
    /// dimension is not folded onto the Overworld row of the delay table.
    #[test]
    fn the_fluid_reader_answers_ultra_warm_from_the_dimension_type() {
        assert_eq!(
            DimFluidReader(DimId::Nether).ultra_warm(),
            Some(true),
            "the Nether's dimension_type is ultra_warm"
        );
        assert_eq!(
            DimFluidReader(DimId::Overworld).ultra_warm(),
            Some(false),
            "the Overworld's is not"
        );
        assert_eq!(DimFluidReader(DimId::End).ultra_warm(), Some(false));
    }

    /// `BasePressurePlateBlock.getSignalStrength` counts its touch box through
    /// `EntitySelector.NO_SPECTATORS`: a spectator standing in a plate's cell
    /// must leave it up, while a survival player in the same cell presses it.
    #[test]
    fn a_spectator_never_presses_a_pressure_plate() {
        crate::test_support::require_vanilla_data();
        let Some(reg) = breg() else { return };
        let _guard = world_guard();
        let (x, y, z) = (2_600_301, 70, -2_600_301);
        let key = (DimId::Overworld, x >> 4, z >> 4);
        let cell = local_idx(x, y, z);
        let up = reg.with_prop(
            reg.state_of("minecraft:stone_pressure_plate", None),
            "powered",
            "false",
        );
        {
            let mut w = world().write(&key);
            w.entry(key).or_default().insert(cell, up);
        }
        let saved_mobs =
            std::mem::take(&mut *mobs().lock_unpoison());
        powered_plates()
            .lock_unpoison()
            .clear();

        let place = |eid: i32, game_mode: u8| -> Arc<Client> {
            let (client, _sock) = crate::effect_tests::client_pair_with_eid(eid);
            client.gm.set(game_mode);
            *client.dim_guard() = DimId::Overworld;
            *client.pos_guard() =
                (f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5, 0.0, 0.0, true);
            let client = Arc::new(client);
            clients()
                .lock_unpoison()
                .push(Arc::clone(&client));
            client
        };
        let spectator = place(948_101, 3);
        pressure_plate_tick();
        let after_spectator = overlay_block_dim(DimId::Overworld, x, y, z);
        assert_eq!(
            after_spectator,
            Some(up),
            "a spectator in the plate's cell leaves it up"
        );
        // The same cell with an ordinary player must press it, or the assertion
        // above would pass for a scan that never saw the plate.
        clients()
            .lock_unpoison().remove_by_eid(spectator.eid);
        let survival = place(948_102, 0);
        pressure_plate_tick();
        let after_player = overlay_block_dim(DimId::Overworld, x, y, z);
        assert_eq!(
            after_player,
            plate_set_pressed(reg, up, true),
            "a survival player presses it"
        );
        // Clean up: the client fixture, the contact set and the fixture cell.
        clients()
            .lock_unpoison().remove_by_eid(survival.eid);
        powered_plates()
            .lock_unpoison()
            .clear();
        *mobs().lock_unpoison() = saved_mobs;
        {
            let mut w = world().write_all();
            if let Some(chunk) = w.get_mut(&key) {
                chunk.remove(&cell);
                if chunk.is_empty() {
                    w.remove(&key);
                }
            }
        }
    }
}

/// The entity-ticking gate both halves of `mob_tick` read
/// (`DistanceManager.inEntityTickingRange`), pinned where each half consumes it.
///
/// The shape this replaces staged every mob in the dimension and ran the
/// fire/persistence pass over every mob in the registry, so a mob behind a
/// flying player — in a chunk no player simulated — still cost a spatial grid,
/// a probe dispatch, an entity-push scan and a chunk read every tick. The
/// Chebyshev boundary, the dimension rule and the `/forceload` ticket are
/// asserted on the window itself; the two consumers are asserted behaviourally.
#[cfg(all(test, megu_vanilla_data))]
mod entity_ticking_window_tests {
    use crate::*;

    /// The process-wide registries a `mob_tick` reads. Every mob fixture in this
    /// binary takes and replaces them, so this one saves and puts back — the
    /// fire registry only for the ids it touched, since it is keyed by entity id
    /// and no other fixture owns these.
    struct WindowFixture {
        clients: ClientStore,
        mobs: MobStore,
        forced: HashSet<(i32, i32)>,
        tick: u64,
        raining: u64,
        fire_eids: Vec<i32>,
    }

    /// The production tick's handoff into the fire/persistence pass, for the
    /// fixtures that drive the step directly: one entity-ticking snapshot, then
    /// the retained work copies built from it, exactly as `mob_tick` does.
    fn run_fire_and_persistence(window: &EntityTickingWindow) {
        let mut live = Vec::new();
        let mut work = Vec::new();
        refill_entity_ticking_mobs(window, &mut live);
        mob_fire_and_persistence_tick(&live, &mut work);
    }

    impl WindowFixture {
        fn take(fire_eids: &[i32]) -> Self {
            // One registry per statement: no two of these guards is ever held
            // together, so the fixture cannot sit on the wrong side of the
            // tick's own mob → client → forceload order.
            let saved_clients =
                std::mem::take(&mut *clients().lock_unpoison());
            let saved_mobs = std::mem::take(&mut *mobs().lock_unpoison());
            let saved_forced =
                std::mem::take(&mut *forceloaded());
            Self {
                clients: saved_clients,
                mobs: saved_mobs,
                forced: saved_forced,
                tick: TICK.load(Ordering::Relaxed),
                raining: RAINING.load(Ordering::Relaxed),
                fire_eids: fire_eids.to_vec(),
            }
        }
    }

    impl std::ops::Drop for WindowFixture {
        fn drop(&mut self) {
            *clients().lock_unpoison() =
                std::mem::take(&mut self.clients);
            *mobs().lock_unpoison() = std::mem::take(&mut self.mobs);
            *forceloaded() =
                std::mem::take(&mut self.forced);
            TICK.store(self.tick, Ordering::Relaxed);
            RAINING.store(self.raining, Ordering::Relaxed);
            let mut fire = mob_fire_ticks();
            for eid in &self.fire_eids {
                fire.remove(eid);
            }
        }
    }

    /// A player, plus the peer socket it must keep for the broadcasts a tick
    /// attempts to reach it.
    fn player(eid: i32, dim: DimId, pos: (f64, f64, f64)) -> (Arc<Client>, TcpStream) {
        let (client, peer) = crate::effect_tests::client_pair_with_eid(eid);
        *client.dim_guard() = dim;
        *client.pos_guard() =
            (pos.0, pos.1, pos.2, 0.0, 0.0, true);
        (Arc::new(client), peer)
    }

    /// A live cow high above the terrain: no fluid to extinguish a burn, and no
    /// hostile type for `tick_natural_hostile_despawn` to claim.
    fn cow(eid: i32, dim: DimId, x: f64, y: f64, z: f64) -> Arc<Mob> {
        Arc::new(Mob {
            dim,
            eid,
            uuid: [eid as u8; 16],
            etype: 22,
            pos: Mutex::new((x, y, z, 0.0, 0.0)),
            hp: Mutex::new(10.0),
            hurt: Mutex::new(MobHurt { last_hit: Instant::now(), hurt_at: Instant::now(), last_hurt_tick: None }),
            fuse: std::sync::atomic::AtomicI32::new(0),
            fire_ticks: std::sync::atomic::AtomicI32::new(0),
            love: std::sync::atomic::AtomicI32::new(0),
            air: std::sync::atomic::AtomicI32::new(server_ticks(AIR_SUPPLY_GT) as i32),
            vel: Mutex::new([0.0; 3]),
        })
    }

    /// The block x that lands inside `chunk`, whatever the sign.
    fn chunk_edge(chunk: i32) -> f64 {
        f64::from(chunk * 16) + 0.5
    }

    fn fire_ticks_of(mob: &Arc<Mob>) -> i32 {
        mob.fire_ticks.get()
    }

    fn pos_of(mob: &Arc<Mob>) -> (f64, f64, f64, f32, f32) {
        *mob.pos.lock_unpoison()
    }

    #[test]
    fn the_window_is_the_chebyshev_square_around_each_player_chunk() {
        let _guard = world_guard();
        let _fixture = WindowFixture::take(&[]);
        let (me, _peer) = player(9_501, DimId::Overworld, (0.5, 64.0, 0.5));
        let players = [LiveMobPlayer::new(&me)];
        let window = EntityTickingWindow::new(&players);
        let sim = live_simulation_distance();

        assert!(
            window.ticks_entity(DimId::Overworld, 0.5, 0.5),
            "the player's own chunk is entity-ticking"
        );
        // `simulation-distance` is inclusive on both axes and on both sides.
        for (cx, cz) in [(sim, 0), (0, -sim), (sim, sim), (-sim, -sim)] {
            assert!(
                window.ticks_entity(DimId::Overworld, chunk_edge(cx), chunk_edge(cz)),
                "chunk ({cx}, {cz}) is inside simulation-distance {sim}"
            );
        }
        // One chunk past the ticket on either axis is outside it.
        assert!(
            !window.ticks_entity(DimId::Overworld, chunk_edge(sim + 1), 0.5),
            "chunk {} on x is past simulation-distance {sim}",
            sim + 1
        );
        assert!(
            !window.ticks_entity(DimId::Overworld, 0.5, chunk_edge(-(sim + 1))),
            "chunk -{} on z is past simulation-distance {sim}",
            sim + 1
        );
        assert!(
            !window.ticks_entity(DimId::Overworld, chunk_edge(sim + 1), chunk_edge(sim)),
            "the Chebyshev corner one past the ticket is outside it"
        );
        // A ticket is one dimension's: an Overworld player never ticks Nether mobs.
        assert!(
            !window.ticks_entity(DimId::Nether, 0.5, 0.5),
            "an Overworld player's ticket does not reach the Nether"
        );
    }

    #[test]
    fn a_forced_chunk_ticks_entities_with_no_player_near_it() {
        let _guard = world_guard();
        let _fixture = WindowFixture::take(&[]);
        let (me, _peer) = player(9_502, DimId::Overworld, (0.5, 64.0, 0.5));
        let far_chunk = 512;
        let players = [LiveMobPlayer::new(&me)];

        let cold = EntityTickingWindow::new(&players);
        assert!(
            !cold.ticks_entity(DimId::Overworld, chunk_edge(far_chunk), 0.5),
            "the fixture must start with the far chunk outside every ticket"
        );

        forceloaded()
            .insert((far_chunk, 0));
        let forced = EntityTickingWindow::new(&players);
        assert!(
            forced.ticks_entity(DimId::Overworld, chunk_edge(far_chunk), 0.5),
            "a `/forceload` chunk is entity-ticking like vanilla's forced ticket"
        );
        assert!(
            !forced.ticks_entity(DimId::Nether, chunk_edge(far_chunk), 0.5),
            "the forced chunk is an Overworld ticket; the same column in the Nether stays cold"
        );
    }

    #[test]
    fn mob_tick_stages_only_mobs_in_entity_ticking_chunks() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let sim = live_simulation_distance();
        let far_chunk = sim + 8;
        let _fixture = WindowFixture::take(&[9_601, 9_602, 9_603]);
        // No rain, and a tick that is not a burn interval: `Mob.fire_ticks` can
        // then only move by the countdown the commit body itself applies.
        RAINING.store(0, Ordering::Relaxed);
        TICK.store(server_ticks(MOB_BURN_TICK_GT) + 1, Ordering::Relaxed);

        let near = cow(9_601, DimId::Overworld, 0.5, 120.0, 0.5);
        let distant = cow(9_602, DimId::Overworld, chunk_edge(far_chunk), 120.0, 0.5);
        let elsewhere = cow(9_603, DimId::Nether, 0.5, 120.0, 0.5);
        for mob in [&near, &distant, &elsewhere] {
            mob.fire_ticks.set(40);
        }
        let (me, _peer) = player(9_604, DimId::Overworld, (0.5, 64.0, 0.5));
        *clients().lock_unpoison() = vec![me].into();
        *mobs().lock_unpoison() =
            vec![near.clone(), distant.clone(), elsewhere.clone()].into();
        refresh_hot();
        mob_tick();

        assert_eq!(
            fire_ticks_of(&near),
            39,
            "a mob in the player's own chunk must be ticked"
        );
        assert_eq!(
            fire_ticks_of(&distant),
            40,
            "a mob past every player's simulation distance must not be ticked"
        );
        assert_eq!(
            fire_ticks_of(&elsewhere),
            40,
            "a mob in a dimension no player is in must not be ticked"
        );
        assert_eq!(
            pos_of(&distant),
            (chunk_edge(far_chunk), 120.0, 0.5, 0.0, 0.0),
            "a skipped mob keeps its position"
        );
        let mut staged = mob_tick_stage_view::staged_eids();
        staged.sort_unstable();
        assert_eq!(
            staged,
            vec![9_601],
            "the stage itself must never hold a mob the window excludes"
        );
    }

    #[test]
    fn fire_and_persistence_sees_only_entity_ticking_mobs() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let sim = live_simulation_distance();
        let far_chunk = sim + 8;
        let _fixture = WindowFixture::take(&[9_611, 9_612, 9_613]);
        RAINING.store(0, Ordering::Relaxed);
        TICK.store(server_ticks(MOB_BURN_TICK_GT) + 1, Ordering::Relaxed);

        let near = cow(9_611, DimId::Overworld, 0.5, 120.0, 0.5);
        let distant = cow(9_612, DimId::Overworld, chunk_edge(far_chunk), 120.0, 0.5);
        let elsewhere = cow(9_613, DimId::Nether, 0.5, 120.0, 0.5);
        for eid in [9_611, 9_612, 9_613] {
            ignite_mob(eid, 40);
        }
        *mobs().lock_unpoison() =
            vec![near.clone(), distant.clone(), elsewhere.clone()].into();
        let (me, _peer) = player(9_614, DimId::Overworld, (0.5, 64.0, 0.5));
        let players = [LiveMobPlayer::new(&me)];
        run_fire_and_persistence(&EntityTickingWindow::new(&players));

        assert_eq!(
            mob_fire_ticks_of(9_611),
            39,
            "a burning mob inside the window pays one tick of its countdown"
        );
        assert_eq!(
            mob_fire_ticks_of(9_612),
            40,
            "a burning mob outside every window must not burn down"
        );
        assert_eq!(
            mob_fire_ticks_of(9_613),
            40,
            "a burning mob in a dimension no player is in must not burn down"
        );
    }

    #[test]
    fn a_forced_chunk_keeps_its_mobs_in_the_fire_and_persistence_pass() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let far_chunk = 512;
        let _fixture = WindowFixture::take(&[9_621]);
        RAINING.store(0, Ordering::Relaxed);
        TICK.store(server_ticks(MOB_BURN_TICK_GT) + 1, Ordering::Relaxed);

        let distant = cow(9_621, DimId::Overworld, chunk_edge(far_chunk), 120.0, 0.5);
        ignite_mob(9_621, 40);
        *mobs().lock_unpoison() = vec![distant.clone()].into();
        let (me, _peer) = player(9_622, DimId::Overworld, (0.5, 64.0, 0.5));
        let players = [LiveMobPlayer::new(&me)];

        run_fire_and_persistence(&EntityTickingWindow::new(&players));
        assert_eq!(
            mob_fire_ticks_of(9_621),
            40,
            "without a ticket the far mob's burn is frozen"
        );

        forceloaded()
            .insert((far_chunk, 0));
        run_fire_and_persistence(&EntityTickingWindow::new(&players));
        assert_eq!(
            mob_fire_ticks_of(9_621),
            39,
            "a `/forceload` chunk keeps its mobs in the pass with no player near them"
        );
    }
}

/// Live `thunderHit` dispatch: `thunder_hit_apply` is the exact function
/// `natural_lightning_strike` calls for every mob inside the bolt's box, so
/// these tests exercise the production path rather than the enum alone.
#[cfg(test)]
mod thunder_hit_live_tests {
    use crate::*;

    fn spawn_mob(name: &str, pos: (f64, f64, f64, f32, f32), hp: f32) -> Arc<Mob> {
        let etype = name_to_etype(name).expect("registered entity type");
        insert_live_mob_entity(etype, DimId::Overworld, pos, hp, None)
            .expect("mob slot available")
    }

    fn mob_eids() -> HashSet<i32> {
        mobs()
            .lock_unpoison()
            .iter()
            .map(|m| m.eid)
            .collect()
    }

    /// The single mob `thunder_hit_apply` added after the strike: conversions
    /// replace the struck mob in place, so the newborn is the only unseen eid.
    #[cfg(megu_vanilla_data)]
    fn added_mob(before: &HashSet<i32>) -> Arc<Mob> {
        let added: Vec<Arc<Mob>> = mobs()
            .lock_unpoison()
            .iter()
            .filter(|m| !before.contains(&m.eid))
            .cloned()
            .collect();
        assert_eq!(added.len(), 1, "a conversion adds exactly one mob");
        added.into_iter().next().expect("one added mob")
    }

    /// Drop every per-eid row a thunder-hit mob can leave behind — live or
    /// already discarded — so tests do not leak into the next world guard.
    fn remove_test_mob(mob: &Mob) {
        let eid = mob.eid;
        remove_live_mob(eid);
        mob_equipment()
            .remove(&eid);
        mob_persistence_flags()
            .remove(&eid);
        mob_custom_names()
            .remove(&eid);
        live_mob_ages()
            .remove(&eid);
        data_entity_extras()
            .remove(&format!("e:{eid}"));
        mob_loot_hits().remove(&eid);
        entity_sides().retire_mob(eid, false);
    }

    /// `Pig.thunderHit` outside peaceful: the pig is discarded and a
    /// `zombified_piglin` takes its place — same position/rotation, baby age,
    /// custom name and persistence copied, `NoAI` carried over, golden sword
    /// in the main hand, and no lightning damage applied to the newborn.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn pig_thunder_hit_converts_to_armed_zombified_piglin() {
        let _guard = world_guard();
        crate::test_support::require_vanilla_data();
        let saved_diff = DIFFICULTY.swap(2, Ordering::Relaxed);
        let pos = (4_242_001.5, 70.0, -4_242_001.5, 90.0, 0.0);
        let pig = spawn_mob("pig", pos, 10.0);
        let old_eid = pig.eid;
        live_mob_ages()
            .insert(old_eid, MOB_BABY_START_AGE);
        mob_custom_names()
            .insert(old_eid, "Babe".to_owned());
        mark_mob_named_persistent(old_eid);
        let mut root = ExecTag::Compound(std::collections::BTreeMap::new());
        if let ExecTag::Compound(fields) = &mut root {
            fields.insert(
                crate::nbt::NbtString::text("NoAI"),
                ExecTag::Byte(1),
            );
        }
        data_entity_extras()
            .insert(format!("e:{old_eid}"), root);

        let before = mob_eids();
        thunder_hit_apply(&pig, DimId::Overworld, 9_999_001);

        assert!(!mob_eids().contains(&old_eid), "the pig is discarded");
        let converted = added_mob(&before);
        assert_eq!(
            entity_spec_by_id(converted.etype).map(|spec| spec.name),
            Some("minecraft:zombified_piglin")
        );
        let (x, y, z, yaw, pitch) = *converted.pos.lock_unpoison();
        assert_eq!((x, y, z, yaw, pitch), pos, "position and rotation carry over");
        assert_eq!(
            live_mob_ages()
                .get(&converted.eid),
            Some(&MOB_BABY_START_AGE),
            "the pig-only baby copy rule keeps the exact age"
        );
        assert_eq!(
            mob_custom_names()
                .get(&converted.eid),
            Some(&"Babe".to_owned())
        );
        assert!(
            mob_persistence_flags()
                .get(&converted.eid)
                .is_some_and(|flags| flags.persistence_required),
            "PersistenceRequired copies to the newborn"
        );
        let extras = data_entity_extras()
            .get(&format!("e:{}", converted.eid))
            .cloned();
        assert!(
            extras
                .as_ref()
                .and_then(|tag| tag.get("NoAI"))
                == Some(&ExecTag::Byte(1)),
            "NoAI copies to the newborn's /data extras"
        );
        let sword = name_to_item("golden_sword").expect("golden sword item");
        let equipment = mob_equipment()
            .get(&converted.eid)
            .cloned()
            .expect("the conversion arms the newborn");
        let hand = equipment.get(EquipmentSlot::MainHand);
        assert_eq!(hand.0, sword, "Pig.thunderHit arms the golden sword");
        assert_eq!(hand.1, 1);
        assert_eq!(
            *converted.hp.lock_unpoison(),
            default_mob_hp("zombified_piglin"),
            "the conversion does not also apply lightning damage"
        );

        remove_test_mob(&converted);
        // The struck pig's orphaned per-eid rows go with it.
        remove_test_mob(&pig);
        DIFFICULTY.store(saved_diff, Ordering::Relaxed);
    }

    /// `Villager.thunderHit` outside peaceful: same conversion lane, witch
    /// target, no weapon, and the custom name still follows the newborn.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn villager_thunder_hit_converts_to_witch() {
        let _guard = world_guard();
        crate::test_support::require_vanilla_data();
        let saved_diff = DIFFICULTY.swap(2, Ordering::Relaxed);
        let pos = (4_343_002.5, 70.0, -4_343_002.5, 45.0, 0.0);
        let villager = spawn_mob("villager", pos, 20.0);
        let old_eid = villager.eid;
        mob_custom_names()
            .insert(old_eid, "Elder".to_owned());

        let before = mob_eids();
        thunder_hit_apply(&villager, DimId::Overworld, 9_999_002);

        assert!(!mob_eids().contains(&old_eid), "the villager is discarded");
        let converted = added_mob(&before);
        assert_eq!(
            entity_spec_by_id(converted.etype).map(|spec| spec.name),
            Some("minecraft:witch")
        );
        let (x, y, z, yaw, pitch) = *converted.pos.lock_unpoison();
        assert_eq!((x, y, z, yaw, pitch), pos);
        assert_eq!(
            mob_custom_names()
                .get(&converted.eid),
            Some(&"Elder".to_owned())
        );
        let sword = name_to_item("golden_sword").expect("golden sword item");
        let hand = mob_equipment()
            .get(&converted.eid)
            .map(|eq| eq.get(EquipmentSlot::MainHand).clone())
            .unwrap_or((0, 0, Vec::new()));
        assert_ne!(hand.0, sword, "Villager.thunderHit does not arm the witch");
        assert_eq!(hand.1, 0, "the witch's main hand stays empty");

        remove_test_mob(&converted);
        remove_test_mob(&villager);
        DIFFICULTY.store(saved_diff, Ordering::Relaxed);
    }

    /// `Turtle.thunderHit` hurts for `Float.MAX_VALUE` through the
    /// `lightning_bolt` damage type: the turtle dies and the lightning-
    /// conditioned `entities/turtle` pool drops its bowl.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn turtle_thunder_hit_dies_and_drops_the_lightning_bowl() {
        let _guard = world_guard();
        crate::test_support::require_vanilla_data();
        let saved_loot = GR_MOB_LOOT.swap(1, Ordering::Relaxed);
        let pos = (4_444_003.5, 70.0, -4_444_003.5, 0.0, 0.0);
        let turtle = spawn_mob("turtle", pos, 12.0);
        let eid = turtle.eid;
        let before_drops: HashSet<i32> = drops()
            .lock_unpoison()
            .iter()
            .map(|d| d.eid)
            .collect();

        thunder_hit_apply(&turtle, DimId::Overworld, 9_999_003);

        assert!(!mob_eids().contains(&eid), "Float.MAX_VALUE kills the turtle");
        let bowl = name_to_item("bowl").expect("bowl item");
        let spawned: Vec<(i64, u8)> = drops()
            .lock_unpoison()
            .iter()
            .filter(|d| !before_drops.contains(&d.eid))
            .map(|d| (d.item, d.cnt))
            .collect();
        assert!(
            spawned.iter().any(|&(item, cnt)| item == bowl && cnt == 1),
            "the lightning-conditioned bowl pool must drop exactly one bowl: {spawned:?}"
        );
        drops()
            .lock_unpoison()
            .retain(|d| before_drops.contains(&d.eid));
        remove_test_mob(&turtle);
        GR_MOB_LOOT.store(saved_loot, Ordering::Relaxed);
    }

    /// `ArmorStand.thunderHit` is an empty override: no damage, no fire, the
    /// stand stays live.
    #[test]
    fn armor_stand_thunder_hit_is_a_no_op() {
        let _guard = world_guard();
        let pos = (4_545_004.5, 70.0, -4_545_004.5, 0.0, 0.0);
        let stand = spawn_mob("armor_stand", pos, 10.0);
        let eid = stand.eid;
        let hp = *stand.hp.lock_unpoison();
        let fire = stand.fire_ticks.get();

        thunder_hit_apply(&stand, DimId::Overworld, 9_999_004);

        assert!(mob_eids().contains(&eid), "the stand is not removed");
        assert_eq!(*stand.hp.lock_unpoison(), hp);
        assert_eq!(
            stand.fire_ticks.get(),
            fire,
            "ArmorStand.thunderHit never reaches the base fire path"
        );
        remove_test_mob(&stand);
    }
}

#[cfg(all(test, megu_vanilla_data))]
mod w10_root_parity_main_tests {
    use crate::*;

    #[test]
    fn placement_states_waterlogs_blocks_in_source_water_only() {
        let _guard = world_guard();
        crate::test_support::require_vanilla_data();
        let reg = breg().expect("vanilla block registry");
        let water_src = reg.state_of("minecraft:water", None);
        let water_flow = reg.with_prop(water_src, "level", "1");
        let ctx_src = PlacementCtx {
            dim: DimId::Overworld,
            clicked: (0, 63, 0),
            face: 1,
            cursor: (0.5, 1.0, 0.5),
            yaw: 0.0,
            pitch: 0.0,
            sneaking: false,
            target: (0, 64, 0),
            target_old: water_src,
        };
        let writes = placement_states(reg, "oak_stairs", &ctx_src).expect("stairs placement");
        assert_eq!(
            reg.get_prop(writes[0].1, "waterlogged").as_deref(),
            Some("true"),
            "waterloggable blocks placed into source water must be waterlogged"
        );

        let ctx_flow = PlacementCtx {
            target_old: water_flow,
            ..ctx_src
        };
        let writes_flow =
            placement_states(reg, "oak_stairs", &ctx_flow).expect("stairs placement in flow");
        assert_eq!(
            reg.get_prop(writes_flow[0].1, "waterlogged").as_deref(),
            Some("false"),
            "flowing water must not waterlog placed blocks"
        );
    }

    /// `StandingAndWallBlockItem.getStateForPlacement`: a horizontal face places
    /// the wall twin, and the wall twin takes `facing` from that face because it
    /// has no `rotation`. The retired suffix list knew `_torch`/`_sign`/`_skull`/
    /// `_head` only, so a wall click with a banner or a hanging sign placed a
    /// *standing* block inside the wall.
    #[test]
    fn wall_faces_place_the_wall_twin_of_banners_and_hanging_signs() {
        let _guard = world_guard();
        crate::test_support::require_vanilla_data();
        let reg = breg().expect("vanilla block registry");
        // `RsDir::ALL`: 0 = Down, 1 = Up, 5 = East (a horizontal face).
        assert_eq!(
            placement_block_name("white_banner", 5).as_deref(),
            Some("white_wall_banner")
        );
        assert_eq!(
            placement_block_name("oak_hanging_sign", 5).as_deref(),
            Some("oak_wall_hanging_sign"),
            "`oak_hanging_sign` must not strip through the `_sign` boundary"
        );
        // Floor (Up) and ceiling (Down) keep the standing block.
        assert_eq!(
            placement_block_name("white_banner", 1).as_deref(),
            Some("white_banner")
        );
        assert_eq!(
            placement_block_name("oak_hanging_sign", 0).as_deref(),
            Some("oak_hanging_sign")
        );
        // The families the retired list did carry keep their twin, and a family
        // with no wall block is not remapped to a name the registry lacks.
        assert_eq!(
            placement_block_name("oak_sign", 5).as_deref(),
            Some("oak_wall_sign")
        );
        assert_eq!(
            placement_block_name("soul_torch", 5).as_deref(),
            Some("soul_wall_torch")
        );
        assert_eq!(
            placement_block_name("white_carpet", 5).as_deref(),
            Some("white_carpet")
        );

        let air = reg.state_of("minecraft:air", None);
        let wall = |target: (i32, i32, i32)| PlacementCtx {
            dim: DimId::Overworld,
            clicked: (0, 63, 0),
            face: 5,
            cursor: (0.5, 0.5, 1.0),
            yaw: 90.0,
            pitch: 0.0,
            sneaking: false,
            target,
            target_old: air,
        };
        let banner = placement_states(reg, "white_banner", &wall((1, 63, 0)))
            .expect("wall banner placement")[0]
            .1;
        assert_eq!(reg.name_of(banner), "minecraft:white_wall_banner");
        assert_eq!(
            reg.get_prop(banner, "facing").as_deref(),
            Some("east"),
            "a wall banner faces the face it was clicked against"
        );
        assert_eq!(
            reg.get_prop(banner, "rotation"),
            None,
            "a wall banner carries no `rotation` property"
        );
        let hanging = placement_states(reg, "oak_hanging_sign", &wall((1, 63, 0)))
            .expect("wall hanging sign placement")[0]
            .1;
        assert_eq!(reg.name_of(hanging), "minecraft:oak_wall_hanging_sign");
        assert_eq!(reg.get_prop(hanging, "facing").as_deref(), Some("east"));
        assert_eq!(
            reg.get_prop(hanging, "waterlogged").as_deref(),
            Some("false"),
            "the ceiling block's `waterlogged` is carried by the wall twin too"
        );
        // Standing placement keeps `rotation` (16 rotations) and no `facing`.
        let floor = placement_states(reg, "white_banner", &PlacementCtx {
            face: 1,
            clicked: (0, 63, 0),
            target: (0, 64, 0),
            ..wall((0, 64, 0))
        })
        .expect("floor banner placement")[0]
        .1;
        assert_eq!(reg.name_of(floor), "minecraft:white_banner");
        assert_eq!(
            reg.get_prop(floor, "rotation").as_deref(),
            Some("4"),
            "yaw 90 is rotation 4"
        );
    }

    #[test]
    fn redstone_component_includes_vanilla_devices() {
        let _guard = world_guard();
        crate::test_support::require_vanilla_data();
        let reg = breg().expect("vanilla block registry");
        for name in [
            "minecraft:oak_pressure_plate",
            "minecraft:stone_pressure_plate",
            "minecraft:tripwire_hook",
            "minecraft:trapped_chest",
            "minecraft:crafter",
            "minecraft:lectern",
            "minecraft:lightning_rod",
            "minecraft:jukebox",
            "minecraft:sculk_sensor",
            "minecraft:calibrated_sculk_sensor",
            "minecraft:copper_bulb",
            "minecraft:oxidized_copper_bulb",
            "minecraft:waxed_weathered_copper_bulb",
            // The device classes the retired hand-written list reached through block tags,
            // plus the families it never carried at all.
            "minecraft:oak_button",
            "minecraft:iron_door",
            "minecraft:oak_trapdoor",
            "minecraft:crimson_fence_gate",
            "minecraft:redstone_lamp",
            "minecraft:piston",
            "minecraft:sticky_piston",
            "minecraft:note_block",
            "minecraft:tnt",
            "minecraft:bell",
            "minecraft:powered_rail",
            "minecraft:activator_rail",
            "minecraft:detector_rail",
            "minecraft:structure_block",
            "minecraft:command_block",
            "minecraft:chain_command_block",
            "minecraft:big_dripleaf",
        ] {
            let st = reg.state_of(name, None);
            assert!(
                redstone_component(reg, st),
                "{name} must be recognized as a redstone component"
            );
        }
        // A comparator-readable container is not a redstone device: nothing about it reacts to
        // or carries a signal, so its placement must not wake a redstone pass.
        for name in [
            "minecraft:stone",
            "minecraft:dirt",
            "minecraft:oak_planks",
            "minecraft:air",
            "minecraft:water",
            "minecraft:chest",
            "minecraft:ender_chest",
            "minecraft:barrel",
            "minecraft:furnace",
            "minecraft:brewing_stand",
            "minecraft:shulker_box",
        ] {
            let st = reg.state_of(name, None);
            assert!(
                !redstone_component(reg, st),
                "{name} must not be recognized as a redstone component"
            );
        }
    }

    #[test]
    fn falling_land_state_hydrates_concrete_powder_and_waterlogs_dripstone() {
        let _guard = world_guard();
        crate::test_support::require_vanilla_data();
        let reg = breg().expect("vanilla block registry");
        let water_src = reg.state_of("minecraft:water", None);
        let water_flow = reg.with_prop(water_src, "level", "2");

        let powder = reg.state_of("minecraft:red_concrete_powder", None);
        let hydrated = falling_land_state(reg, powder, water_flow);
        assert_eq!(
            reg.name_of(hydrated),
            "minecraft:red_concrete",
            "concrete powder landing in water must hydrate to concrete"
        );

        let dripstone = reg.state_of("minecraft:pointed_dripstone", None);
        let wet_drip = falling_land_state(reg, dripstone, water_src);
        assert_eq!(
            reg.get_prop(wet_drip, "waterlogged").as_deref(),
            Some("true"),
            "pointed_dripstone landing in source water must become waterlogged"
        );
        let dry_drip = falling_land_state(reg, dripstone, water_flow);
        assert_eq!(
            reg.get_prop(dry_drip, "waterlogged").as_deref(),
            Some("false"),
            "pointed_dripstone landing in flowing water must stay dry"
        );
    }

    #[test]
    fn composter_level_7_scheduled_tick_matures_to_level_8_after_20_ticks() {
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let old_forced =
            std::mem::take(&mut *forceloaded());
        let old_tick = TICK.swap(1, Ordering::Relaxed);
        let old_index = TICK_IDX.swap(100, Ordering::Relaxed);
        let (old_hot, old_warm) = test_region();

        let (bx, by, bz) = (32, 140, 32);
        forceloaded()
            .insert((bx >> 4, bz >> 4));
        refresh_hot();

        let composter_base = reg.state_of("minecraft:composter", None);
        let composter_7 = reg.with_prop(composter_base, "level", "7");
        let composter_8 = reg.with_prop(composter_base, "level", "8");
        let prev = block_at(bx, by, bz);
        set_block(bx, by, bz, composter_7);

        schedule_composter_ready(DimId::Overworld, bx, by, bz, composter_base);
        TICK_IDX.store(100 + server_ticks(19), Ordering::Relaxed);
        scheduled_block_tick();
        let before_due = block_at(bx, by, bz);

        TICK_IDX.store(100 + server_ticks(20), Ordering::Relaxed);
        scheduled_block_tick();
        let at_due = block_at(bx, by, bz);

        set_block(bx, by, bz, prev);
        *forceloaded() = old_forced;
        TICK.store(old_tick, Ordering::Relaxed);
        TICK_IDX.store(old_index, Ordering::Relaxed);
        set_test_region(old_hot, old_warm);

        assert_eq!(before_due, composter_7, "composter must stay level=7 before 20 ticks");
        assert_eq!(at_due, composter_8, "composter must mature to level=8 at 20 ticks");
    }

    #[test]
    fn respawn_anchor_comparator_updates_wire_from_11_to_15_across_warm_netlist_cache() {
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let old_tick = TICK_IDX.swap(500, Ordering::Relaxed);
        let dim = DimId::Overworld;
        let (ax, ay, az) = (12_400, 120, 12_400);
        let stone = reg.state_of("minecraft:stone", None);
        let anchor_base = reg.state_of("minecraft:respawn_anchor", None);
        let comp_base = reg.state_of("minecraft:comparator", None);
        let comp_state = reg.with_prop(
            reg.with_prop(comp_base, "facing", "west"),
            "mode",
            "compare",
        );
        let wire_base = reg.state_of("minecraft:redstone_wire", None);

        for dx in 0..=4 {
            set_block_dim(dim, ax + dx, ay - 1, az, stone);
            set_block_dim(dim, ax + dx, ay, az, 0);
        }
        set_block_dim(dim, ax, ay, az, reg.with_prop(anchor_base, "charges", "0"));
        set_block_dim(dim, ax + 1, ay, az, comp_state);
        set_block_dim(dim, ax + 2, ay, az, wire_base);

        let expected = [(1u8, "3"), (2, "7"), (3, "11"), (4, "15")];
        let mut tick = 500u64;
        for (charges, want_power) in expected {
            let next_anchor = reg.with_prop(anchor_base, "charges", &charges.to_string());
            set_block_dim(dim, ax, ay, az, next_anchor);
            // Advance 4 game ticks so the comparator's 2-game-tick scheduled tick fires.
            for _ in 0..4 {
                tick += server_ticks(1);
                TICK_IDX.store(tick, Ordering::Relaxed);
                live_redstone_tick();
            }
            let wire_state = block_at_dim(dim, ax + 2, ay, az);
            assert_eq!(
                reg.get_prop(wire_state, "power").as_deref(),
                Some(want_power),
                "respawn_anchor charges={charges} must drive wire power={want_power}"
            );
        }

        for dx in 0..=4 {
            set_block_dim(dim, ax + dx, ay, az, 0);
            set_block_dim(dim, ax + dx, ay - 1, az, 0);
        }
        TICK_IDX.store(old_tick, Ordering::Relaxed);
    }

    #[test]
    fn wave48_chiseled_bookshelf_packet_hit_inserts_slots_and_updates_comparator() {
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let Some(book_item) = name_to_item("book") else { return };
        let dim = DimId::Overworld;
        let (bx, by, bz) = (9_410_000, 140, 9_410_000);
        let key = (dim, bx, by, bz);
        let prev = block_at_dim(dim, bx, by, bz);

        let shelf_state = reg.with_prop(
            reg.state_of("minecraft:chiseled_bookshelf", None),
            "facing",
            "south",
        );
        set_block_dim(dim, bx, by, bz, shelf_state);
        unified_block_entities()
            .lock_unpoison()
            .remove(key);

        let (c, _rx) = effect_tests::client_pair();
        *c.dim_guard() = dim;
        // Look direction deliberately misses the block so only packet_hit resolves the slot.
        *c.pos_guard() =
            (f64::from(bx) + 0.5, f64::from(by), f64::from(bz) + 1.5, 180.0, 10.0, true);
        c.inv_guard()
            .insert(36, (book_item, 4, Vec::new()));

        let ok0 = open_live_block_menu_for_hit(
            &c,
            key,
            block_at_dim(dim, bx, by, bz),
            0,
            true,
            Some((RsDir::South, [0.15, 0.8, 1.0])),
        );
        let st1 = block_at_dim(dim, bx, by, bz);
        let sig1 = comparator_analog_output_dim(dim, (bx, by, bz));
        let count1 = c
            .inv_guard()
            .get(&36)
            .map_or(0, |s| s.1);

        let ok1 = open_live_block_menu_for_hit(
            &c,
            key,
            st1,
            0,
            true,
            Some((RsDir::South, [0.5, 0.8, 1.0])),
        );
        let st2 = block_at_dim(dim, bx, by, bz);
        let sig2 = comparator_analog_output_dim(dim, (bx, by, bz));

        unified_block_entities()
            .lock_unpoison()
            .remove(key);
        set_block_dim(dim, bx, by, bz, prev);

        assert!(ok0 && ok1, "packet-hit bookshelf clicks must succeed");
        assert_eq!(count1, 3, "inserting one book must decrement stack 4 -> 3");
        assert_eq!(reg.get_prop(st1, "slot_0_occupied").as_deref(), Some("true"));
        assert_eq!(sig1, Some(1), "slot 0 interaction must report comparator signal 1");
        assert_eq!(reg.get_prop(st2, "slot_1_occupied").as_deref(), Some("true"));
        assert_eq!(sig2, Some(2), "slot 1 interaction must report comparator signal 2");
    }

    #[test]
    fn wave48_golem_summon_clears_and_queues_block_updates_for_all_pattern_blocks() {
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let (bx, by, bz) = (9_420_000, 140, 9_420_000);
        let air = reg.state_of("minecraft:air", None);
        let snow = reg.state_of("minecraft:snow_block", None);
        let iron = reg.state_of("minecraft:iron_block", None);
        let pumpkin = reg.state_of("minecraft:carved_pumpkin", None);

        let old_mobs = std::mem::take(&mut *mobs().lock_unpoison());
        let old_pending = std::mem::take(&mut *pending_blocks().lock_unpoison());

        let snow_cells = [(bx, by, bz), (bx, by + 1, bz), (bx, by + 2, bz)];
        set_block_dim(dim, bx, by, bz, snow);
        set_block_dim(dim, bx, by + 1, bz, snow);
        set_block_dim(dim, bx, by + 2, bz, pumpkin);
        let snow_mob = live_construct_golem(dim, (bx, by + 2, bz));

        let ix = bx + 6;
        let iron_cells = [
            (ix, by, bz),
            (ix, by + 1, bz),
            (ix - 1, by + 1, bz),
            (ix + 1, by + 1, bz),
            (ix, by + 2, bz),
        ];
        set_block_dim(dim, ix, by, bz, iron);
        set_block_dim(dim, ix, by + 1, bz, iron);
        set_block_dim(dim, ix - 1, by + 1, bz, iron);
        set_block_dim(dim, ix + 1, by + 1, bz, iron);
        set_block_dim(dim, ix, by + 2, bz, pumpkin);
        let iron_mob = live_construct_golem(dim, (ix, by + 2, bz));

        let queued = pending_blocks().lock_unpoison().clone();
        let all_air = snow_cells
            .iter()
            .chain(iron_cells.iter())
            .all(|&(x, y, z)| block_at_dim(dim, x, y, z) == air);
        let all_queued = snow_cells.iter().chain(iron_cells.iter()).all(|&(x, y, z)| {
            let key = (dim, x.div_euclid(16), y.div_euclid(16), z.div_euclid(16));
            let local = (((x & 15) << 8) | ((z & 15) << 4) | (y & 15)) as u16;
            queued.get(&key).and_then(|m| m.get(&local)) == Some(&air)
        });

        for &(x, y, z) in snow_cells.iter().chain(iron_cells.iter()) {
            set_block_dim(dim, x, y, z, air);
        }
        *mobs().lock_unpoison() = old_mobs;
        *pending_blocks().lock_unpoison() = old_pending;

        assert!(snow_mob.is_some(), "snow golem must spawn");
        assert!(iron_mob.is_some(), "iron golem must spawn");
        assert!(all_air, "all golem pattern blocks must be cleared to air");
        assert!(all_queued, "all cleared golem pattern blocks must be queued for client block updates");
    }

    /// `Entity.isSteppingCarefully`: a crouching walk is silent to the sculk
    /// sensor, and the same walk standing still vibes `step` (frequency 1).
    #[test]
    fn a_sneaking_walk_is_silent_while_a_standing_walk_vibes_step() {
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let dim = DimId::Overworld;
        let (bx, by, bz) = (9_460_000, 140, 9_460_000);
        let air = reg.state_of("minecraft:air", None);
        let sensor = reg.state_of("minecraft:sculk_sensor", None);
        let old_rs =
            std::mem::take(&mut *live_redstone().lock_unpoison());
        set_block_dim(dim, bx, by, bz, sensor);
        let (me, _peer) = crate::effect_tests::client_pair();
        player_move_samples()
            .lock_unpoison()
            .remove(&me.eid);
        let stand_at = |x: f64| {
            *me.pos_guard() =
                (f64::from(bx) + x, f64::from(by) + 1.0, f64::from(bz) + 0.5, 0.0, 0.0, true);
        };
        let heard = || {
            sculk_sensor_frequencies()
                .get(&(dim, bx, by, bz))
                .copied()
        };
        // First sample: no delta, so nothing is emitted and the phase stays put.
        stand_at(0.5);
        player_movement_statistics(&me, dim);
        me.sneaking.set(true);
        stand_at(1.5);
        player_movement_statistics(&me, dim);
        let sneaking_frequency = heard();
        me.sneaking.set(false);
        stand_at(2.5);
        player_movement_statistics(&me, dim);
        let standing_frequency = heard();
        player_move_samples()
            .lock_unpoison()
            .remove(&me.eid);
        set_block_dim(dim, bx, by, bz, air);
        *live_redstone().lock_unpoison() = old_rs;
        assert_eq!(
            sneaking_frequency, None,
            "a crouching walk must emit no step vibration"
        );
        assert_eq!(
            standing_frequency,
            Some(1),
            "an upright walk must emit step (frequency 1)"
        );
    }
}

