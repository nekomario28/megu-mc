// SPDX-License-Identifier: LGPL-3.0-or-later

// === Consolidated from play_protocol_tests_part_07.rs ===

#[cfg(test)]
mod place_recipe_tests {
    use super::*;

    fn slots(recipe: &PlaceableRecipe, dim: usize) -> Vec<(i16, i64)> {
        recipe
            .placement(dim)
            .expect("the recipe fits the grid")
            .into_iter()
            .map(|(slot, ingredient)| {
                assert_eq!(
                    ingredient.len(),
                    1,
                    "the fixture ingredient names exactly one item"
                );
                (slot, i64::from(ingredient[0].item_id))
            })
            .collect()
    }

    /// The deleted `W3_PLACE_RECIPES` held seven recipes and `minecraft:iron_pickaxe`
    /// was not one of them, so a recipe-book click on it did nothing. Resolution
    /// now comes from the loaded recipe set, and the placed layout is the
    /// trimmed pattern at the grid origin.
    #[test]
    fn place_recipe_resolves_a_recipe_outside_the_old_seven() {
        let _guard = world_guard();
        let Some(recipe) = placeable_recipe("minecraft:iron_pickaxe") else {
            eprintln!(
                "skipping: {} carries no recipe datapack to resolve from",
                DATAPACK_DIRECTORY
            );
            return;
        };
        let iron = name_to_item("iron_ingot").expect("iron ingot exists");
        let stick = name_to_item("stick").expect("stick exists");
        // 1.21.1 `minecraft:iron_pickaxe`: ["XXX", " # ", " # "]
        assert_eq!(
            slots(&recipe, 3),
            vec![(1, iron), (2, iron), (3, iron), (5, stick), (8, stick)]
        );
        // A pickaxe does not fit the 2x2 grid: `canCraftInDimensions(2, 2)`.
        assert_eq!(recipe.placement(2), None);
    }

    /// A shaped pattern is trimmed to its occupied bounding box
    /// (`ShapedRecipePattern.shrink`), so a pattern drawn with an empty leading
    /// row/column still lands at the grid origin.
    #[test]
    fn shaped_pattern_is_trimmed_before_placement() {
        let body = r#"{"type":"minecraft:crafting_shaped","pattern":["  X","  S"],"key":{"X":{"item":"minecraft:iron_ingot"},"S":{"item":"minecraft:stick"}},"result":{"id":"minecraft:iron_sword"}}"#;
        let json = jparse(body.as_bytes()).expect("fixture parses");
        let recipe = placeable_recipe_from_json(&json).expect("shaped fixture is placeable");
        let iron = name_to_item("iron_ingot").unwrap();
        let stick = name_to_item("stick").unwrap();
        assert_eq!(recipe.width, 1);
        assert_eq!(recipe.height, 2);
        assert_eq!(slots(&recipe, 2), vec![(1, iron), (3, stick)]);
        assert_eq!(slots(&recipe, 3), vec![(1, iron), (4, stick)]);
    }

    /// Shapeless recipes fill the grid row-major in ingredient order.
    #[test]
    fn shapeless_recipe_fills_the_grid_in_order() {
        let body = r#"{"type":"minecraft:crafting_shapeless","ingredients":[{"item":"minecraft:oak_planks"},{"item":"minecraft:oak_planks"},{"item":"minecraft:red_dye"}],"result":{"id":"minecraft:stick"}}"#;
        let json = jparse(body.as_bytes()).expect("fixture parses");
        let recipe = placeable_recipe_from_json(&json).expect("shapeless fixture is placeable");
        let planks = name_to_item("oak_planks").unwrap();
        let dye = name_to_item("red_dye").unwrap();
        assert_eq!(
            slots(&recipe, 3),
            vec![(1, planks), (2, planks), (3, dye)]
        );
        // Three ingredients do not fit the 2x2 grid.
        assert_eq!(recipe.placement(2).map(|wants| wants.len()), Some(3));
        assert_eq!(recipe.placement(1), None);
    }

    /// Only craft-grid recipes are placeable; the same file for a cooking,
    /// stonecutting or special recipe is not a `ServerPlaceRecipe` target.
    #[test]
    fn non_grid_recipes_are_not_placeable() {
        for body in [
            r#"{"type":"minecraft:smelting","ingredient":{"item":"minecraft:iron_ore"},"result":{"id":"minecraft:iron_ingot"}}"#,
            r#"{"type":"minecraft:stonecutting","ingredient":{"item":"minecraft:stone"},"result":{"id":"minecraft:stone_slab"}}"#,
            r#"{"type":"minecraft:crafting_special_repairitem"}"#,
            // A pattern char with no `key` entry fails the vanilla codec too.
            r#"{"type":"minecraft:crafting_shaped","pattern":["Q"],"key":{},"result":{"id":"minecraft:stone"}}"#,
            // An unresolvable ingredient leaves an empty alternative list.
            r#"{"type":"minecraft:crafting_shapeless","ingredients":[{"item":"minecraft:not_an_item"}],"result":{"id":"minecraft:stone"}}"#,
        ] {
            let json = jparse(body.as_bytes()).expect("fixture parses");
            assert!(
                placeable_recipe_from_json(&json).is_none(),
                "not a placeable crafting-grid recipe: {body}"
            );
        }
    }
}


// === Consolidated from play_protocol_tests_part_08.rs ===

#[cfg(test)]
mod serverbound_interact_tests {
    use super::*;

    fn frame(target: i32, action: i64, payload: &[u8]) -> Vec<u8> {
        let mut p = Vec::new();
        write_varint(&mut p, i64::from(target));
        write_varint(&mut p, action);
        p.extend_from_slice(payload);
        p
    }

    /// Action ordinals come from `ahd$b.<clinit>` (`iconst_3`, fields a/b/c):
    /// 0 INTERACT, 1 ATTACK, 2 INTERACT_AT, each followed by the packet's one
    /// trailing `usingSecondaryAction` byte.
    #[test]
    fn interact_hand_and_secondary_action_decode_in_jar_order() {
        let mut payload = Vec::new();
        write_varint(&mut payload, 1); // hand: off hand
        payload.push(1); // usingSecondaryAction
        assert_eq!(
            decode_serverbound_interact(&frame(42, 0, &payload)),
            Some(ServerboundInteract::Interact {
                target: 42,
                hand: 1,
                using_secondary_action: true,
            })
        );

        assert_eq!(
            decode_serverbound_interact(&frame(42, 1, &[1])),
            Some(ServerboundInteract::Attack {
                target: 42,
                using_secondary_action: true,
            })
        );
    }

    /// `ahd$e`: three `f32` hit-point components, then the hand VarInt, then the
    /// one trailing byte. This is the payload the old `sl.get(12..)` skip threw
    /// away.
    #[test]
    fn interact_at_carries_the_hit_point_and_hand() {
        let mut payload = Vec::new();
        for value in [1.5f32, 64.25, -3.0] {
            payload.extend_from_slice(&value.to_be_bytes());
        }
        write_varint(&mut payload, 0); // hand: main hand
        payload.push(0);
        assert_eq!(
            decode_serverbound_interact(&frame(7, 2, &payload)),
            Some(ServerboundInteract::InteractAt {
                target: 7,
                at: [1.5, 64.25, -3.0],
                hand: 0,
                using_secondary_action: false,
            })
        );
        // Byte-for-byte agreement with the client's `encode_interact_at`
        // (entityId, action, x, y, z, hand, sneaking): `client-app/src/protocol.rs`
        // writes exactly this, so the two ends cannot disagree about the packet.
        let mut client = Vec::new();
        write_varint(&mut client, 7);
        write_varint(&mut client, 2);
        client.extend_from_slice(&1.5f32.to_be_bytes());
        client.extend_from_slice(&64.25f32.to_be_bytes());
        client.extend_from_slice(&(-3.0f32).to_be_bytes());
        write_varint(&mut client, 0);
        client.push(0);
        assert_eq!(frame(7, 2, &payload), client);
    }

    #[test]
    fn interact_rejects_unrepresentable_frames() {
        // Unknown action ordinal (`ahd$b` has three values).
        assert_eq!(decode_serverbound_interact(&frame(1, 3, &[0])), None);
        // Hand outside `InteractionHand`.
        assert_eq!(decode_serverbound_interact(&frame(1, 0, &[2, 0])), None);
        // Truncated hit point.
        let mut short = Vec::new();
        short.extend_from_slice(&1.0f32.to_be_bytes());
        assert_eq!(decode_serverbound_interact(&frame(1, 2, &short)), None);
        // Missing trailing `usingSecondaryAction`.
        let mut no_flag = Vec::new();
        for value in [0.0f32, 0.0, 0.0] {
            no_flag.extend_from_slice(&value.to_be_bytes());
        }
        write_varint(&mut no_flag, 0);
        assert_eq!(decode_serverbound_interact(&frame(1, 2, &no_flag)), None);
        // Trailing bytes after the flag.
        let mut extra = Vec::new();
        write_varint(&mut extra, 0);
        extra.extend_from_slice(&[0, 0]);
        assert_eq!(decode_serverbound_interact(&frame(1, 0, &extra)), None);
        // Empty frame.
        assert_eq!(decode_serverbound_interact(&[]), None);
    }
}


// === Consolidated from play_protocol_tests_part_09.rs ===

#[cfg(test)]
#[path = "gamemode_interaction_tests.rs"]
mod gamemode_interaction_tests;

/// `CompassItem.useOn` and `CompassItem.inventoryTick` on the live paths: a
/// right-click on a lodestone writes the `lodestone_tracker` component through
/// [`LodestoneTracker`], and the `interest_tick` validation pass clears it once
/// the lodestone is gone.
#[cfg(all(test, megu_vanilla_data))]
mod lodestone_compass_wire_tests {
    use super::*;

    /// One `use_item_on` (0x38) body: hand, clicked block, face, cursor, the
    /// inside-block flag and the sequence ack id.
    fn use_item_on_body(hand: i64, pos: (i32, i32, i32), face: i64, seq: i64) -> Vec<u8> {
        let mut body = Vec::new();
        write_varint(&mut body, hand);
        write_pos(&mut body, pos.0, pos.1, pos.2);
        write_varint(&mut body, face);
        for _ in 0..3 {
            body.extend_from_slice(&0.5f32.to_be_bytes());
        }
        body.push(1);
        write_varint(&mut body, seq);
        body
    }

    fn tracker_of(me: &Arc<Client>, slot: i16) -> Option<LodestoneTracker> {
        let inv = me.inv_guard();
        let stack = inv.get(&slot)?;
        LodestoneTracker::from_component(comp_get(&stack.2, COMP_LODESTONE_TRACKER)?)
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn compass_binds_to_the_clicked_lodestone_and_clears_when_it_breaks() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let (me, _peer) = crate::effect_tests::client_pair();
        let me = Arc::new(me);
        *me.pos_guard() =
            (1.5, 70.0, 1.5, 0.0, 0.0, true);
        let pos = (1, 70, 1);
        let lodestone = name_to_state("lodestone").expect("lodestone state");
        let previous = block_at(pos.0, pos.1, pos.2);
        set_block(pos.0, pos.1, pos.2, lodestone);
        let slot = held_player_menu_slot(0);
        me.inv_guard().insert(
            slot,
            (name_to_item("compass").expect("compass item"), 1, Vec::new()),
        );

        let now = Instant::now();
        let mut cx = PlayPacketContext {
            me: &me,
            retry_chunks: &mut false,
            keepalive: &mut connection_limits::KeepaliveState::new(now),
            keepalive_sent_at: &mut None,
            view: &mut 2,
            held_slot: &mut 0,
            chat_throttle: &mut connection_limits::ChatThrottle::new(now),
            move_guard: &mut ingress_guard::MovementFloodGuard::new(),
        };
        let body = use_item_on_body(0, pos, 1, 9);
        play_c2s_world_interaction(&mut cx, 0x38, &body);

        let target = LodestoneTarget { dim: DimId::Overworld, pos };
        let bound = tracker_of(&me, slot).expect("lodestone tracker component");
        assert_eq!(bound.target, Some(target), "the binding stores dimension and position");
        assert!(bound.tracked, "a fresh binding is tracked");

        // The compass keeps its binding while the lodestone stands (the chunk
        // has to be ticketed for the tick pass to treat it as loaded).
        forceloaded()
            .insert((pos.0 >> 4, pos.2 >> 4));
        lodestone_compass_tick(std::slice::from_ref(&me));
        assert_eq!(tracker_of(&me, slot).unwrap().target, Some(target));

        // Breaking the lodestone clears the target on the next pass and leaves
        // the component in place, so the needle spins instead of vanishing.
        set_block(pos.0, pos.1, pos.2, 0);
        lodestone_compass_tick(std::slice::from_ref(&me));
        let cleared = tracker_of(&me, slot).expect("cleared component");
        assert_eq!(cleared.target, None);
        assert!(cleared.tracked);

        forceloaded()
            .remove(&(pos.0 >> 4, pos.2 >> 4));
        set_block(pos.0, pos.1, pos.2, previous);
        me.inv_guard().remove(&slot);
    }
}

/// Armor stands, item frames and paintings: the `use_item_on` placements, the
/// sounds they play and the sound-event names that feed them.
#[cfg(test)]
mod decoration_placement_tests {
    use super::*;

    /// Decodes the packed `minecraft:<name>` identifier from a sound body whose
    /// holder is inline, then the absent-range flag, and returns the index of the
    /// sound source that follows it.
    fn sound_body_name(body: &[u8]) -> (i64, String, bool, usize) {
        let mut sl = body;
        let holder = read_varint(&mut sl).expect("holder");
        let len = usize::try_from(read_varint(&mut sl).expect("length")).expect("length fits");
        let name = std::str::from_utf8(&sl[..len]).expect("utf8 name").to_owned();
        let rest = &sl[len..];
        (holder, name, rest[0] != 0, body.len() - rest.len() + 1)
    }

    /// One `use_item_on` (0x38) body: hand, clicked block, face, cursor, inside
    /// flag and the sequence the ack must echo.
    #[cfg(megu_vanilla_data)]
    fn use_item_on_body(hand: i64, pos: (i32, i32, i32), face: i64, seq: i64) -> Vec<u8> {
        let mut p = Vec::new();
        write_varint(&mut p, hand);
        write_pos(&mut p, pos.0, pos.1, pos.2);
        write_varint(&mut p, face);
        for axis in [0.5f32, 0.5, 0.5] {
            p.extend_from_slice(&axis.to_be_bytes());
        }
        p.push(0);
        write_varint(&mut p, seq);
        p
    }

    #[cfg(megu_vanilla_data)]
    fn use_on(me: &Arc<Client>, held_slot: &mut i16, pos: (i32, i32, i32), face: i64) {
        let body = use_item_on_body(0, pos, face, 7);
        let now = Instant::now();
        let mut retry = false;
        let mut keepalive = connection_limits::KeepaliveState::new(now);
        let mut sent_at = None;
        let mut view = 8;
        let mut throttle = connection_limits::ChatThrottle::new(now);
        let mut guard = ingress_guard::MovementFloodGuard::new();
        let mut cx = PlayPacketContext {
            me,
            retry_chunks: &mut retry,
            keepalive: &mut keepalive,
            keepalive_sent_at: &mut sent_at,
            view: &mut view,
            held_slot,
            chat_throttle: &mut throttle,
            move_guard: &mut guard,
        };
        play_c2s_world_interaction(&mut cx, 0x38, &body);
    }

    #[cfg(megu_vanilla_data)]
    fn hold(me: &Client, slot: i16, item: &str) {
        *me.inv_guard() =
            SlotMap::from_iter([(held_player_menu_slot(slot), (name_to_item(item).unwrap(), 2, Vec::new()))]);
    }

    #[cfg(megu_vanilla_data)]
    fn held_count(me: &Client, slot: i16) -> Option<u8> {
        me.inv_guard()
            .get(&held_player_menu_slot(slot))
            .map(|stack| stack.1)
    }

    /// Registers the test client in the live `clients()` list so the world-sound
    /// fan-out reaches its socket, and unregisters on drop.
    #[cfg(megu_vanilla_data)]
    struct Registered(i32);

    #[cfg(megu_vanilla_data)]
    impl Registered {
        fn add(me: &Arc<Client>) -> Self {
            clients()
                .lock_unpoison()
                .push(me.clone());
            Self(me.eid)
        }
    }

    #[cfg(megu_vanilla_data)]
    impl std::ops::Drop for Registered {
        fn drop(&mut self) {
            clients()
                .lock_unpoison().remove_by_eid(self.0);
        }
    }

    #[cfg(megu_vanilla_data)]
    fn live_mob(etype: i64, at: (i32, i32, i32)) -> Option<Arc<Mob>> {
        mobs()
            .lock_unpoison()
            .iter()
            .find(|mob| {
                if mob.dim != DimId::Overworld || mob.etype != etype {
                    return false;
                }
                let (x, y, z, ..) = *mob.pos.lock_unpoison();
                (
                    (x - 0.5).round() as i32,
                    (y - 0.5).round() as i32 + i32::from(etype != ARMOR_STAND_ENTITY_TYPE),
                    (z - 0.5).round() as i32,
                ) == at
            })
            .cloned()
    }

    /// The `mobs()`/frame spot in the `Vec`s and the cells a test touches, all
    /// restored on drop so the guard-serialized world stays clean.
    #[cfg(megu_vanilla_data)]
    struct DecoWorld {
        mobs_before: usize,
        frames_before: usize,
        cells: Vec<(i32, i32, i32)>,
    }

    #[cfg(megu_vanilla_data)]
    impl DecoWorld {
        fn new(cells: &[(i32, i32, i32)]) -> Self {
            let mobs_before = mobs().lock_unpoison().len();
            let frames_before = generated_content()
                .lock_unpoison()
                .frames
                .len();
            for &(x, y, z) in cells {
                set_block_dim(DimId::Overworld, x, y, z, 0);
            }
            Self {
                mobs_before,
                frames_before,
                cells: cells.to_vec(),
            }
        }

        fn clear(&mut self) {
            for &(x, y, z) in &self.cells {
                set_block_dim(DimId::Overworld, x, y, z, 0);
            }
            self.cells.clear();
        }
    }

    #[cfg(megu_vanilla_data)]
    impl std::ops::Drop for DecoWorld {
        fn drop(&mut self) {
            self.clear();
            let mut live = mobs().lock_unpoison();
            live.truncate(self.mobs_before);
            drop(live);
            let mut gen = generated_content()
                .lock_unpoison();
            gen.frames.truncate(self.frames_before);
        }
    }

    const SOUND_SOURCE_MASTER: u32 = 0;

    #[test]
    #[cfg(megu_vanilla_data)]
    fn every_live_sound_name_is_a_1211_registry_event() {
        // The names the live server emits, with the wire holder value
        // (`Registry.getId` + 1) the pinned jar produced. The id itself is read
        // from `assets/sound_facts_1211.json`, so this test pins the mapping
        // rather than a copy of it: a registry shift moves `sound_id` and the
        // assertion together only for the value vanilla actually writes.
        for (name, holder) in [
            ("entity.item.break", 762),
            ("entity.warden.sonic_charge", 1512),
            ("item.totem.use", 1384),
            ("block.sign.waxed_interact_fail", 1516),
            ("entity.armor_stand.place", 82),
            ("entity.painting.place", 1014),
            ("entity.item_frame.place", 759),
            ("entity.glow_item_frame.place", 602),
        ] {
            assert_eq!(sound_id(name).map(|id| id + 1), Some(holder), "{name}");
            let mut prefix = Vec::new();
            assert_eq!(
                write_sound_event_holder(&mut prefix, name),
                Some(()),
                "{name}"
            );
            let mut pl = &prefix[..];
            assert_eq!(read_varint(&mut pl), Some(i64::from(holder)), "{name}");
            assert!(pl.is_empty(), "the holder prefix is the id and nothing else");
            let body = sound_pkt_named_ex(name, SOUND_SOURCE_MASTER, 0.0, 0.0, 0.0, 1.0, 1.0);
            let (inline, decoded, ranged, _) = sound_body_name(&body);
            // Holder 0 is the inline reference; the identifier follows, so the
            // event can never collapse onto registry entry 0.
            assert_eq!(inline, 0, "{name}");
            assert_eq!(decoded, format!("minecraft:{name}"));
            assert!(!ranged, "{name}");
        }
        // The 1.21.1 spelling; the pre-1.21 name is not an event at all.
        assert!(sound_id("block.waxed_sign_interact_fail").is_none());
        assert!(sound_id("block.sign.waxed_interact_fail").is_some());
    }

    /// Every live emitter writes its own `SoundSource`, so a client's
    /// per-category volume sliders can separate the categories. The source is
    /// the varint right after the holder form and the absent-range flag; a body
    /// that collapsed onto `MASTER` would fail this for every row.
    #[test]
    fn live_sound_packets_carry_the_vanilla_sound_source() {
        for (source, label) in [
            (SOUND_SOURCE_WEATHER, "weather"),
            (SOUND_SOURCE_BLOCKS, "blocks"),
            (SOUND_SOURCE_HOSTILE, "hostile"),
            (SOUND_SOURCE_NEUTRAL, "neutral"),
            (SOUND_SOURCE_PLAYERS, "players"),
            (SOUND_SOURCE_AMBIENT, "ambient"),
        ] {
            let body = sound_pkt_named_src("block.lever.click", source, 1.0, 2.0, 3.0);
            let (holder, name, ranged, source_at) = sound_body_name(&body);
            assert_eq!(holder, 0, "{label}: the identifier form is inline");
            assert_eq!(name, "minecraft:block.lever.click", "{label}");
            assert!(!ranged, "{label}");
            let mut at = &body[source_at..];
            assert_eq!(read_varint(&mut at), Some(i64::from(source)), "{label}");
            assert_ne!(source, SOUND_SOURCE_MASTER, "{label} is never MASTER");
        }
        // Two categories are two different bodies for the same event.
        assert_ne!(
            sound_pkt_named_src("entity.arrow.shoot", SOUND_SOURCE_PLAYERS, 0.0, 0.0, 0.0),
            sound_pkt_named_src("entity.arrow.shoot", SOUND_SOURCE_HOSTILE, 0.0, 0.0, 0.0),
        );
    }

    /// `ServerPlayer.checkMovementStatistics`' arm selection: the pose picks
    /// exactly one statistic, and the distance is whole centimetres.
    #[test]
    fn movement_stat_arms_select_the_vanilla_pose_arm() {
        let straight = [0.25, 0.0, 0.0];
        assert_eq!(
            movement_stat_arms(MovePose::OnGround, false, false, straight),
            vec![("minecraft:walk_one_cm", 25)]
        );
        assert_eq!(
            movement_stat_arms(MovePose::OnGround, true, false, straight),
            vec![("minecraft:sprint_one_cm", 25)]
        );
        // Crouching is the on-ground arm's third branch, not a separate pose.
        assert_eq!(
            movement_stat_arms(MovePose::OnGround, false, true, straight),
            vec![("minecraft:crouch_one_cm", 25)]
        );
        // Swimming / eye-in-water / elytra take the three-dimensional distance.
        assert_eq!(
            movement_stat_arms(MovePose::Swimming, true, false, [0.3, 0.4, 0.0]),
            vec![("minecraft:swim_one_cm", 50)]
        );
        assert_eq!(
            movement_stat_arms(MovePose::EyeInWater, false, false, [0.3, 0.4, 0.0]),
            vec![("minecraft:walk_under_water_one_cm", 50)]
        );
        assert_eq!(
            movement_stat_arms(MovePose::FallFlying, false, false, [0.3, 0.4, 0.0]),
            vec![("minecraft:aviate_one_cm", 50)]
        );
        // Water-walking and the airborne arm are horizontal only.
        assert_eq!(
            movement_stat_arms(MovePose::InWater, false, false, [0.3, 0.4, 0.0]),
            vec![("minecraft:walk_on_water_one_cm", 30)]
        );
        assert_eq!(
            movement_stat_arms(MovePose::Airborne, false, false, [0.3, 0.4, 0.0]),
            vec![("minecraft:fly_one_cm", 30)]
        );
        // Climbing charges only upward motion, and a stationary tick charges
        // nothing at all (`didNotMove`).
        assert_eq!(
            movement_stat_arms(MovePose::OnClimbable, false, false, [0.0, 0.5, 0.0]),
            vec![("minecraft:climb_one_cm", 50)]
        );
        assert!(movement_stat_arms(MovePose::OnClimbable, false, false, [0.0, -0.5, 0.0]).is_empty());
        assert!(movement_stat_arms(MovePose::OnGround, false, false, [0.0, 0.0, 0.0]).is_empty());
    }

    /// A custom statistic id is a registry fact. A name the table does not carry
    /// answers `None` — the helper never invents a number from a local table —
    /// and an unresolvable name leaves the counter untouched.
    #[test]
    fn custom_statistics_resolve_through_the_registry_and_never_fabricate_ids() {
        assert_eq!(custom_stat_id("minecraft:megu_not_a_statistic"), None);
        // A uuid no other test writes: the counter is keyed by player identity.
        let (mut me, _peer) = crate::effect_tests::client_pair();
        me.uuid = [0x5a; 16];
        custom_stat_inc(&me, "minecraft:megu_not_a_statistic", 1);
        let stats = player_stats()
            .lock_unpoison()
            .get(&me.uuid)
            .cloned()
            .unwrap_or_default();
        assert_eq!(stats.len(), 0, "an unknown statistic records nothing");
    }

    #[cfg(megu_vanilla_data)]
    fn write_sound_event_holder(out: &mut Vec<u8>, name: &str) -> Option<()> {
        let (namespace, path) = match name.split_once(':') {
            Some((namespace, path)) => (namespace, path),
            None => ("minecraft", name),
        };
        if namespace == "minecraft" {
            write_varint(out, i64::from(sound_id(path)?) + 1);
        } else {
            write_varint(out, 0);
            write_str(out, name);
            out.push(0); // no fixed audible range
        }
        Some(())
    }

    /// `Holder<SoundEvent>`: `id + 1` once for a registered event, the inline
    /// direct form for a modded namespace, and no encoding at all for a
    /// `minecraft:` name the pinned registry does not carry (vanilla's
    /// `SoundEventArgumentType` refuses it too).
    #[test]
    #[cfg(megu_vanilla_data)]
    fn sound_holder_writes_the_registry_id_once_and_inlines_modded_names() {
        // Verified 1.21.1 zero-based `minecraft:sound_event` id of
        // `block.stone.break` is 1361, so the wire holder is 1362 — not 1363,
        // which is what the old `sound_id(...) + 1` double offset wrote.
        assert_eq!(sound_id("block.stone.break"), Some(1361));
        let mut prefix = Vec::new();
        assert_eq!(write_sound_event_holder(&mut prefix, "minecraft:block.stone.break"), Some(()));
        let mut pl = &prefix[..];
        assert_eq!(read_varint(&mut pl), Some(1362));
        assert!(pl.is_empty());
        // The bare spelling resolves to the same event.
        let mut bare = Vec::new();
        assert_eq!(write_sound_event_holder(&mut bare, "block.stone.break"), Some(()));
        assert_eq!(bare, prefix);

        // A modded event has no ordinal here: the inline direct form is `0`, the
        // identifier, then the absent-range flag.
        let mut modded = Vec::new();
        assert_eq!(write_sound_event_holder(&mut modded, "mymod:zap"), Some(()));
        let mut ml = &modded[..];
        assert_eq!(read_varint(&mut ml), Some(0));
        let len = usize::try_from(read_varint(&mut ml).expect("identifier length")).unwrap();
        assert_eq!(std::str::from_utf8(&ml[..len]).unwrap(), "mymod:zap");
        assert_eq!(&ml[len..], &[0u8][..], "absent fixed range closes the holder");
        assert_eq!(sound_id("mymod:zap"), None);

        // A `minecraft:` name outside the registry is an error, not a neighbour.
        assert_eq!(write_sound_event_holder(&mut Vec::new(), "minecraft:not_a_sound"), None);
    }

    /// `level_particles`' `ParticleOptions` body per family: the bytes vanilla's
    /// option stream codec writes after the type id, and exactly what
    /// `client-app`'s `read_particle_options` reads back.
    #[test]
    #[cfg(megu_vanilla_data)] // the block/item arms read the loaded registries
    fn particle_options_emit_the_vanilla_codec_payload() {
        // `DustParticleOptions` = `Vector3f` colour + `FLOAT` scale.
        let dust = particle_options_wire("dust", &["1", "0", "0", "1"]).expect("dust payload");
        assert_eq!(dust.len(), 16);
        let floats: Vec<f32> = dust
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| f32::from_be_bytes(*c))
            .collect();
        assert_eq!(floats, [1.0, 0.0, 0.0, 1.0]);

        // `DustColorTransitionOptions` = from RGB, to RGB, scale.
        let transition =
            particle_options_wire("dust_color_transition", &["1", "0", "0", "0", "0", "1", "0.5"])
                .expect("dust_color_transition payload");
        assert_eq!(transition.len(), 28);

        // `BlockParticleOption` = the registry's block-state id as a VarInt, with
        // no `+1` (it is `ByteBufCodecs.registry`, not a holder).
        let state = name_to_state("stone").expect("stone state");
        let block = particle_options_wire("block", &["minecraft:stone"]).expect("block payload");
        let mut bl = &block[..];
        assert_eq!(read_varint(&mut bl), Some(i64::from(state)));
        assert!(bl.is_empty());

        // `ItemParticleOption` = a whole `ItemStack`, which `slot_wire` already
        // owns, so the particle payload and every inventory slot agree.
        let stone = name_to_item("stone").expect("stone item");
        let item = particle_options_wire("item", &["minecraft:stone"]).expect("item payload");
        assert_eq!(item, slot_wire(&(stone, 1, Vec::new())));

        // `ColorParticleOption` = one ARGB int; `#RRGGBB` is opaque.
        let effect = particle_options_wire("entity_effect", &["#123456"]).expect("effect payload");
        assert_eq!(
            i32::from_be_bytes(effect[..4].try_into().unwrap()),
            0xff12_3456u32 as i32
        );

        // `SculkChargeParticleOptions` = the roll float; `ShriekParticleOption` =
        // the delay VarInt.
        assert_eq!(particle_options_wire("sculk_charge", &["1.25"]).unwrap().len(), 4);
        let shriek = particle_options_wire("shriek", &["8"]).expect("shriek payload");
        let mut shl = &shriek[..];
        assert_eq!(read_varint(&mut shl), Some(8));
        assert!(shl.is_empty());

        // `VibrationParticleOption` = block source (VarInt 0 + packed BlockPos),
        // then the arrival ticks.
        let vibration =
            particle_options_wire("vibration", &["1", "64", "3", "20"]).expect("vibration payload");
        let mut vl = &vibration[..];
        assert_eq!(read_varint(&mut vl), Some(0), "BlockPositionSource");
        let mut packed = [0u8; 8];
        packed.copy_from_slice(&vl[..8]);
        assert_eq!(i64::from_be_bytes(packed), ((1i64 << 38) | (3i64 << 12) | 64));
        assert_eq!(read_varint(&mut &vl[8..]), Some(20));

        // A simple particle takes no payload at all, and a malformed or missing
        // option is rejected instead of emitting a truncated record.
        assert_eq!(particle_option_arity("flame"), 0);
        assert_eq!(particle_options_wire("flame", &[]), None);
        assert_eq!(particle_options_wire("dust", &["1", "0", "0"]), None);
        assert_eq!(particle_options_wire("dust", &["1", "0", "x", "1"]), None);
        assert_eq!(particle_options_wire("block", &["not_a_block"]), None);
        assert_eq!(particle_options_wire("shriek", &["-1"]), None);
    }

    #[test]
    fn sound_effect_body_matches_vanilla_named_layout() {
        let body = sound_pkt_named_ex("entity.painting.place", SOUND_SOURCE_NEUTRAL, 1.5, 64.0, -2.25, 0.75, 1.25);
        let (_, name, ranged, offset) = sound_body_name(&body);
        assert_eq!(name, "minecraft:entity.painting.place");
        assert!(!ranged);
        let mut sl = &body[offset..];
        assert_eq!(read_varint(&mut sl), Some(i64::from(SOUND_SOURCE_NEUTRAL)));
        let pos: Vec<i32> = (0..3)
            .map(|_| {
                let mut int = [0u8; 4];
                int.copy_from_slice(&sl[..4]);
                sl = &sl[4..];
                i32::from_be_bytes(int)
            })
            .collect();
        assert_eq!(pos, [12, 512, -18]);
        assert_eq!(f32::from_be_bytes(sl[..4].try_into().unwrap()), 0.75);
        assert_eq!(f32::from_be_bytes(sl[4..8].try_into().unwrap()), 1.25);
        assert_eq!(sl.len(), 8 + 8);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn armor_stand_places_facing_the_player_and_costs_one_item() {
        let _guard = world_guard();
        let (me, mut peer) = crate::effect_tests::client_pair();
        let me = Arc::new(me);
        let _registered = Registered::add(&me);
        let floor = (1, 70, 1);
        let mut world = DecoWorld::new(&[
            (1, 70, 0),
            (1, 71, 0),
            (1, 70, 1),
            (1, 71, 1),
            (1, 72, 1),
        ]);
        set_block_dim(DimId::Overworld, floor.0, floor.1, floor.2, name_to_state("stone").unwrap());
        hold(&me, 0, "armor_stand");
        // A 90-degree look yaw snaps to -90: `floor((wrap(90 - 180) + 22.5) / 45) * 45`.
        *me.pos_guard() = (0.5, 70.0, 0.5, 90.0, 0.0, true);
        let mut slot = 0;
        use_on(&me, &mut slot, floor, 1);
        assert_eq!(held_count(&me, 0), Some(1), "survival spends one stand");
        let stand = live_mob(ARMOR_STAND_ENTITY_TYPE, (1, 71, 1)).expect("stand spawned");
        let (x, y, z, yaw, _) = *stand.pos.lock_unpoison();
        assert_eq!((x, y, z), (1.5, 71.0, 1.5));
        assert_eq!(yaw, -90.0);
        // The placement sound is the stand's, at its own position.
        let mut frames = Vec::new();
        while let Some((id, body)) = read_frame(&mut peer) {
            frames.push((id, body));
        }
        world.clear();
        // `world_guard` serializes the singleton world, so dropping it first is
        // enough for the compaction below to see the stand we just made.
        assert!(frames
            .iter()
            .any(|(id, body)| *id == 0x68 && sound_body_name(body).1 == "minecraft:entity.armor_stand.place"));
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn armor_stand_keeps_the_item_in_creative_and_needs_two_free_cells() {
        let _guard = world_guard();
        let (me, _peer) = crate::effect_tests::client_pair();
        let me = Arc::new(me);
        let floor = (1, 70, 1);
        let mut world = DecoWorld::new(&[(1, 71, 1), (1, 72, 1)]);
        set_block_dim(DimId::Overworld, floor.0, floor.1, floor.2, name_to_state("stone").unwrap());
        hold(&me, 0, "armor_stand");
        *me.pos_guard() = (0.5, 70.0, 0.5, 0.0, 0.0, true);

        // A block in the stand's upper cell blocks the 0.5 x 1.975 box.
        set_block_dim(DimId::Overworld, 1, 72, 1, name_to_state("stone").unwrap());
        let mut slot = 0;
        use_on(&me, &mut slot, floor, 1);
        assert_eq!(held_count(&me, 0), Some(2), "blocked clearance keeps the stack");
        assert!(live_mob(ARMOR_STAND_ENTITY_TYPE, (1, 71, 1)).is_none());

        set_block_dim(DimId::Overworld, 1, 72, 1, 0);
        me.gm.set(1);
        use_on(&me, &mut slot, floor, 1);
        assert_eq!(held_count(&me, 0), Some(2), "creative keeps the stand");
        assert!(live_mob(ARMOR_STAND_ENTITY_TYPE, (1, 71, 1)).is_some());

        // Face-down is `InteractionResult.FAIL` in `ArmorStandItem.useOn`.
        me.gm.set(0);
        set_block_dim(DimId::Overworld, 1, 71, 1, 0);
        let before = mobs().lock_unpoison().len();
        use_on(&me, &mut slot, floor, 0);
        assert_eq!(
            mobs().lock_unpoison().len(),
            before,
            "a downward face places nothing"
        );
        world.clear();
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn item_frames_hang_on_the_clicked_face_with_their_own_sound() {
        let _guard = world_guard();
        let (me, _peer) = crate::effect_tests::client_pair();
        let me = Arc::new(me);
        let wall = (1, 70, 1);
        let mut world = DecoWorld::new(&[(1, 70, 0), (1, 71, 1)]);
        set_block_dim(DimId::Overworld, wall.0, wall.1, wall.2, name_to_state("stone").unwrap());
        *me.pos_guard() = (0.5, 70.0, 0.5, 0.0, 0.0, true);

        hold(&me, 0, "item_frame");
        let mut slot = 0;
        use_on(&me, &mut slot, wall, 2); // north face: the frame hangs at z-1
        assert_eq!(held_count(&me, 0), Some(1));
        let frames = generated_content()
            .lock_unpoison()
            .frames
            .clone();
        let frame = frames.iter().find(|f| f.facing() == Ok(2) && !f.glow()).expect("frame placed");
        assert_eq!(frame.pos().unwrap(), [1.5, 70.5, 0.5]);
        assert_eq!(frame.item(), None);

        hold(&me, 1, "glow_item_frame");
        let mut slot = 1;
        use_on(&me, &mut slot, wall, 1); // top face: a frame may hang under a ceiling
        assert_eq!(held_count(&me, 1), Some(1));
        let frames = generated_content()
            .lock_unpoison()
            .frames
            .clone();
        assert!(
            frames
                .iter()
                .any(|f| f.glow() && f.facing() == Ok(1) && f.pos() == Ok([1.5, 71.5, 1.5])),
            "glow frame on the up face"
        );

        // A frame needs a sturdy support: an isolated fence post covers no
        // whole face (`isFaceSturdy(FULL)` is false on every side), while glass
        // does — its collision shape is a full cube.
        set_block_dim(
            DimId::Overworld,
            1,
            70,
            1,
            name_to_state("oak_fence").unwrap(),
        );
        hold(&me, 2, "item_frame");
        let mut slot = 2;
        let before = generated_content()
            .lock_unpoison()
            .frames
            .len();
        use_on(&me, &mut slot, wall, 2);
        assert_eq!(
            generated_content()
                .lock_unpoison()
                .frames
                .len(),
            before
        );
        assert_eq!(held_count(&me, 2), Some(2));
        world.clear();
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn painting_picks_the_largest_variant_that_fits_the_wall() {
        let _guard = world_guard();
        let (me, _peer) = crate::effect_tests::client_pair();
        let me = Arc::new(me);
        let mut world = DecoWorld::new(&[
            (0, 70, 2),
            (1, 70, 2),
            (2, 70, 2),
            (3, 70, 2),
            (1, 69, 2),
            (1, 71, 2),
            (1, 70, 1),
            (2, 70, 1),
            (1, 69, 1),
            (1, 71, 1),
        ]);
        // A two-wide, one-tall wall: only `width <= 2` variants survive
        // `Painting.survives`, and the largest remaining area is 2x1.
        for x in 1..=2 {
            set_block_dim(DimId::Overworld, x, 70, 2, name_to_state("stone").unwrap());
        }
        *me.pos_guard() = (0.5, 70.0, 0.5, 0.0, 0.0, true);
        hold(&me, 0, "painting");
        let mut slot = 0;
        use_on(&me, &mut slot, (1, 70, 2), 2);
        assert_eq!(held_count(&me, 0), Some(1), "survival spends the painting");
        // A painting's position is its bounding-box centre, not a cell the
        // `live_mob` rounding can name, so find the overworld painting nearest
        // the clicked wall's centre.
        let painting = {
            let ms = mobs().lock_unpoison();
            let mut best: Option<(Arc<Mob>, f64)> = None;
            for mob in ms.iter() {
                if mob.dim != DimId::Overworld || mob.etype != PAINTING_ENTITY_TYPE {
                    continue;
                }
                let p = *mob.pos.lock_unpoison();
                let d = (p.0 - 2.0).powi(2) + (p.1 - 70.5).powi(2) + (p.2 - 2.0).powi(2);
                if best.as_ref().is_none_or(|(_, bd)| d < *bd) {
                    best = Some((mob.clone(), d));
                }
            }
            best.map(|(mob, _)| mob).expect("painting spawned")
        };
        let (x, y, z, yaw, _) = *painting.pos.lock_unpoison();
        // Even width shifts the centre half a block along the wall's right axis
        // (east for a north-facing painting); a 1x1 pick would keep x at 1.5.
        assert_eq!((x, y, z), (2.0, 70.5, 1.5 + 0.46875));
        assert_eq!(yaw, 180.0);
        assert_eq!(hanging_object_data(yaw), 2);

        // Vertical faces are `HangingEntityItem.mayPlace` failures.
        let before = mobs().lock_unpoison().len();
        hold(&me, 1, "painting");
        let mut slot = 1;
        use_on(&me, &mut slot, (1, 70, 2), 1);
        assert_eq!(mobs().lock_unpoison().len(), before);
        assert_eq!(held_count(&me, 1), Some(2));

        // No sturdy wall at all -> `Painting.create` returns empty and nothing
        // is consumed.
        world.clear();
        hold(&me, 2, "painting");
        let mut slot = 2;
        use_on(&me, &mut slot, (1, 70, 2), 2);
        assert_eq!(mobs().lock_unpoison().len(), before);
        assert_eq!(held_count(&me, 2), Some(2));
    }

    /// `Painting.calculateBoundingBox` geometry and the stand's yaw snap: pure
    /// table arithmetic, so it is pinned without the block pack.
    #[test]
    fn decoration_geometry_matches_vanilla_offsets() {
        assert_eq!(painting_span(1), (0, 0));
        assert_eq!(painting_span(2), (0, 1));
        assert_eq!(painting_span(3), (-1, 1));
        assert_eq!(painting_span(4), (-1, 2));
        // A 1x1 variant is centred on its anchor cell, pulled `0.46875` toward
        // the wall it hangs on.
        let one_by_one = PaintingVariantSpec {
            name: "alban",
            width: 1,
            height: 1,
        };
        assert_eq!(
            painting_centre((0, 70, 1), 2, &one_by_one),
            (0.5, 70.5, 1.5 + 0.46875)
        );
        // `offsetForPaintingSize` shifts an even span by half a block.
        let even = PaintingVariantSpec {
            name: "courbet",
            width: 2,
            height: 1,
        };
        assert_eq!(
            painting_centre((0, 70, 1), 2, &even),
            (1.0, 70.5, 1.5 + 0.46875)
        );
        // `floor((wrapDegrees(rotation - 180) + 22.5) / 45) * 45`.
        assert_eq!(armor_stand_spawn_yaw(0.0), -180.0);
        assert_eq!(armor_stand_spawn_yaw(90.0), -90.0);
        assert_eq!(armor_stand_spawn_yaw(180.0), 0.0);
        assert_eq!(armor_stand_spawn_yaw(270.0), 90.0);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn painting_variant_selection_matches_the_wall_rectangle() {
        if painting_variants_1211().is_empty() {
            return;
        }
        let _guard = world_guard();
        let reg = crate::block_registry::breg().expect("block registry");
        let clicked = (0, 70, 0);
        // A single support block: only 1x1 variants fit, so the centre offset is
        // zero on both axes.
        set_block_dim(DimId::Overworld, 0, 70, 0, name_to_state("stone").unwrap());
        let one_by_one = painting_variants_1211()
            .iter()
            .filter(|variant| painting_wall_fits(reg, DimId::Overworld, clicked, 2, variant))
            .map(|variant| variant.name)
            .collect::<Vec<_>>();
        set_block_dim(DimId::Overworld, 0, 70, 0, 0);
        assert_eq!(one_by_one.len(), 8, "the eight 1x1 paintings: {one_by_one:?}");
        assert!(one_by_one.contains(&"alban"));
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn sneaking_with_an_item_skips_the_decoration_placement() {
        let _guard = world_guard();
        let (me, _peer) = crate::effect_tests::client_pair();
        let me = Arc::new(me);
        let floor = (1, 70, 1);
        let mut world = DecoWorld::new(&[(1, 71, 1), (1, 72, 1)]);
        set_block_dim(DimId::Overworld, floor.0, floor.1, floor.2, name_to_state("stone").unwrap());
        hold(&me, 0, "armor_stand");
        *me.pos_guard() = (0.5, 70.0, 0.5, 0.0, 0.0, true);
        me.sneaking.set(true);
        let mut slot = 0;
        use_on(&me, &mut slot, floor, 1);
        assert_eq!(held_count(&me, 0), Some(2));
        assert!(live_mob(ARMOR_STAND_ENTITY_TYPE, (1, 71, 1)).is_none());
        world.clear();
    }

    #[cfg(megu_vanilla_data)]
    fn read_frame(peer: &mut std::net::TcpStream) -> Option<(i64, Vec<u8>)> {
        peer.set_read_timeout(Some(Duration::from_millis(200))).ok()?;
        let mut buf = [0u8; 8192];
        let n = peer.read(&mut buf).ok()?;
        if n == 0 {
            return None;
        }
        let mut body = &buf[..n];
        let _len = read_varint(&mut body)?;
        let id = read_varint(&mut body)?;
        Some((id, body.to_vec()))
    }
}

#[cfg(test)]
mod dimension_ceiling_and_border_wire_tests {
    use super::*;

    /// `data/minecraft/dimension_type/*.json` in the pinned 1.21.1 jar: the Overworld
    /// and the End fill their window (`logical_height == height`), the Nether does not —
    /// its 128 sits under a 256-block `height` because the bedrock roof ends the
    /// buildable world at 127.
    #[test]
    fn dimension_logical_height_matches_the_pinned_dimension_types() {
        assert_eq!(crate::worldgen::dim_logical_height(DimId::Overworld), 384);
        assert_eq!(crate::worldgen::dim_logical_height(DimId::Nether), 128);
        assert_eq!(crate::worldgen::dim_logical_height(DimId::End), 256);
        // `PortalForcer.createPortal` keeps a frame only while `floor + 4` stays at or
        // under `min(min_y + height, min_y + logical_height) - 1`, so the Nether's
        // ceiling is 127 and its last legal floor 123 — 3 rows of interior plus the top
        // frame row all fit under the roof.
        assert_eq!(portal_floor_ceiling(DimId::Nether), 123);
        assert_eq!(portal_floor_ceiling(DimId::End), 251);
        assert_eq!(portal_floor_ceiling(DimId::Overworld), 315);
        assert!(
            portal_floor_ceiling(DimId::Nether) + 4 < DimId::Nether.logical_height(),
            "a Nether portal's top frame row must stay under the roof"
        );
    }

    /// The landing a Nether hop picks used to clamp against `height` alone, which left
    /// the whole 128..=248 band — everything on and above the bedrock roof — reachable.
    /// Every source Y now lands at or under the last legal floor.
    #[test]
    fn nether_portal_targets_never_land_on_the_roof() {
        let ceiling = portal_floor_ceiling(DimId::Nether);
        for by in [0i32, 60, 120, 127, 128, 200, 250, 300, 1_000] {
            let (dim, _, y, _) = nether_portal_target(DimId::Overworld, 0, by, 0)
                .expect("the Overworld has a Nether twin");
            assert_eq!(dim, DimId::Nether);
            assert!(
                y <= ceiling - 8,
                "source y {by} landed at {y}, above the ceiling-8 landing bound {ceiling}"
            );
            assert!(y + 4 <= 127, "source y {by} put the frame through the roof at {y}");
        }
        // The reverse hop targets the Overworld, which is still bounded by its own
        // window rather than the Nether's.
        let (dim, _, y, _) =
            nether_portal_target(DimId::Nether, 0, 127, 0).expect("the Nether has a twin");
        assert_eq!(dim, DimId::Overworld);
        assert_eq!(y, 127, "a Nether exit keeps its Y inside the Overworld window");
    }

    /// `PortalForcer.createPortal`'s spiral is clamped to the same floor ceiling: a
    /// site search seeded above the roof descends into the buildable Nether instead of
    /// materialising a frame on top of it, even when a ready-made floor sits higher.
    ///
    /// The fixture clears one column from 100 to 127 and puts a platform on 124 — a
    /// portal floor at 125 with the roof's air above it, which is exactly the frame an
    /// unbounded search used to build — plus the legal floor at 99.
    #[test]
    fn portal_site_search_stays_under_the_nether_roof() {
        let _guard = world_guard();
        let nether = DimId::Nether;
        let stone = name_to_state("stone").unwrap_or(1);
        let (x, z) = (4_000, 4_000);
        let mut restore: Vec<(i32, i32, i32, u32)> = Vec::new();
        let write = |restore: &mut Vec<(i32, i32, i32, u32)>, y: i32, st: u32| {
            for ox in -1..=2 {
                restore.push((x + ox, y, z, block_at_dim(nether, x + ox, y, z)));
                set_block_dim(nether, x + ox, y, z, st);
            }
        };
        // Every cell the site predicate reads for a floor at 116..=125: four columns,
        // from the legal interior row inside `y0 - 16` (`123 - 16 = 107`) to the roof.
        for y in 116..=127 {
            write(&mut restore, y, 0);
        }
        write(&mut restore, 124, stone);
        write(&mut restore, 115, stone);
        let policy = portal_search_policy(DimId::Overworld, nether);
        for by in [127i32, 200, 255] {
            let site = find_safe_portal_site(nether, x, by, z, policy)
                .unwrap_or_else(|| panic!("a floor at y 115 must be found for seed y {by}"));
            assert_eq!(
                site,
                (x, 116, z),
                "seed y {by} must land under the {} floor ceiling, never on the roof platform",
                portal_floor_ceiling(nether)
            );
            assert!(
                site.1 + 3 <= 127,
                "site y {} puts the top frame row past the roof",
                site.1
            );
        }
        for (px, py, pz, st) in restore.into_iter().rev() {
            set_block_dim(nether, px, py, pz, st);
        }
    }

    /// The `initialize_border` body in 1.21.1 wire order: `f64` centre X, centre Z,
    /// `oldSize`, `newSize`, the remaining lerp as a **VarLong**, then the absolute max
    /// size, warning blocks and warning time as `VarInt`s.
    #[test]
    fn initialize_border_packet_matches_the_1211_wire_layout() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // `WorldBorder`'s defaults: a 59 999 968-block border, absolute max 29 999 984,
        // 5 warning blocks and 15 warning seconds, not lerping.
        let mut want = Vec::new();
        want.extend_from_slice(&0f64.to_be_bytes()); // newCenterX
        want.extend_from_slice(&0f64.to_be_bytes()); // newCenterZ
        want.extend_from_slice(&59_999_968f64.to_be_bytes()); // oldSize
        want.extend_from_slice(&59_999_968f64.to_be_bytes()); // newSize
        want.push(0x00); // VarLong lerpTime = 0
        want.extend_from_slice(&[0xf0, 0x86, 0xa7, 0x0e]); // VarInt 29 999 984
        want.push(0x05); // warningBlocks
        want.push(0x0f); // warningTime
        assert_eq!(
            encode_initialize_border_packet(&WorldBorderState::default(), 0),
            (0x25, want),
            "initialize_border must keep 1.21.1's field order, widths and defaults"
        );

        // A live resize carries the lerp: `VarLong` 20 000 is three bytes
        // (`0xa0 0x9c 0x01`), and `oldSize` is the size when the resize started.
        let mut border = WorldBorderState::default();
        border.lerp_to(100.0, 0, 20_000);
        let mut want = Vec::new();
        want.extend_from_slice(&0f64.to_be_bytes());
        want.extend_from_slice(&0f64.to_be_bytes());
        want.extend_from_slice(&59_999_968f64.to_be_bytes()); // oldSize
        want.extend_from_slice(&100f64.to_be_bytes()); // newSize
        want.extend_from_slice(&[0xa0, 0x9c, 0x01]); // VarLong 20 000
        want.extend_from_slice(&[0xf0, 0x86, 0xa7, 0x0e]); // VarInt 29 999 984
        want.push(0x05);
        want.push(0x0f);
        assert_eq!(
            encode_initialize_border_packet(&border, 0),
            (0x25, want),
            "the remaining lerp time is a VarLong, not a VarInt"
        );
    }
}

