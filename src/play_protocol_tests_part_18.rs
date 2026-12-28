// SPDX-License-Identifier: LGPL-3.0-or-later

/// The portal-and-sleep rules that hold for *any* entity: the shape math with a
/// non-player's dimensions, the perpendicular-axis motion turn, the 300-tick
/// non-player cooldown, and `playersSleepingPercentage`. None of these read a
/// block registry or a fixture, so they run in the clean-room lane too.
#[cfg(test)]
mod portal_entity_and_sleep_rule_tests {
    use super::*;

    fn axis_x_frame() -> NetherPortalFrame {
        NetherPortalFrame {
            axis_x: true,
            min_x: 500,
            min_y: 70,
            min_z: 600,
            max_x: 501,
            max_y: 72,
            max_z: 600,
        }
    }

    fn axis_z_frame() -> NetherPortalFrame {
        NetherPortalFrame {
            axis_x: false,
            min_x: 600,
            min_y: 70,
            min_z: 500,
            max_x: 600,
            max_y: 72,
            max_z: 501,
        }
    }

    /// `PortalShape.getRelativePosition` subtracts the traveller's own width and
    /// height, so a 0.25-wide item uses the full 1.75 cells a player leaves at
    /// 0.6 wide: the same entry offset is a different fraction for each.
    #[test]
    fn portal_relative_position_subtracts_the_travellers_own_dimensions() {
        let frame = axis_x_frame();
        // Dead centre along X, but the y the item occupies.
        let item = portal_relative_position(frame, (501.0, 70.5, 600.5), ITEM_ENTITY_DIMENSIONS);
        let player = portal_relative_position(frame, (501.0, 70.5, 600.5), PLAYER_ENTITY_DIMENSIONS);
        assert!((item.0 - 0.5).abs() < 1.0e-9, "{item:?}");
        assert!((player.0 - 0.5).abs() < 1.0e-9, "{player:?}");
        // Item height 0.25 leaves 2.75 of the 3-block interior: 0.5 / 2.75.
        assert!((item.1 - 0.5 / 2.75).abs() < 1.0e-9, "{item:?}");
        // Player height 1.8 leaves 1.2: 0.5 / 1.2.
        assert!((player.1 - 0.5 / 1.2).abs() < 1.0e-9, "{player:?}");

        // A traveller wider than the interior collapses to the frame centre,
        // exactly the `width <= 0` arm vanilla takes.
        let wide = portal_relative_position(frame, (501.0, 70.5, 600.5), (4.0, 4.0));
        assert!((wide.0 - 0.5).abs() < 1.0e-9);
        assert!(wide.1.abs() < 1.0e-9);
    }

    /// `NetherPortalBlock.createDimensionTransition` places the entity at
    /// `width / 2 + (width - entityWidth) * relativeRight` and, on the
    /// perpendicular horizontal axis, `0.5 + relativeForward`. Both ends of the
    /// relative range stay inside the frame for every entity size.
    #[test]
    fn portal_position_in_frame_keeps_every_traveller_inside_the_frame() {
        for frame in [axis_x_frame(), axis_z_frame()] {
            for dimensions in [
                PLAYER_ENTITY_DIMENSIONS,
                ITEM_ENTITY_DIMENSIONS,
                ARROW_ENTITY_DIMENSIONS,
                MINECART_ENTITY_DIMENSIONS,
            ] {
                let (width, height) = dimensions;
                let min_along = f64::from(if frame.axis_x { frame.min_x } else { frame.min_z });
                let min_across = f64::from(if frame.axis_x { frame.min_z } else { frame.min_x });
                let min_y = f64::from(frame.min_y);
                let frame_width = f64::from(frame.width());
                let frame_height = f64::from(frame.height());
                for right in [0.0, 0.5, 1.0] {
                    for up in [0.0, 1.0] {
                        let at = portal_position_in_frame(
                            frame,
                            (right, up, 0.0),
                            dimensions,
                        );
                        let along = if frame.axis_x { at.0 } else { at.2 };
                        let across = if frame.axis_x { at.2 } else { at.0 };
                        assert!(
                            along >= min_along + width / 2.0 - 1.0e-9
                                && along <= min_along + frame_width - width / 2.0 + 1.0e-9,
                            "{dimensions:?} right={right} lands outside the interior: {at:?}"
                        );
                        assert!(
                            at.1 >= min_y - 1.0e-9
                                && at.1 + height <= min_y + frame_height + 1.0e-9,
                            "{dimensions:?} up={up} leaves the interior vertically: {at:?}"
                        );
                        // The one-block-deep plane keeps the hitbox out of the
                        // obsidian on both sides.
                        assert!(
                            across > min_across && across < min_across + 1.0,
                            "{dimensions:?} forward={across} leaves the plane: {at:?}"
                        );
                    }
                }
            }
        }
        // A traveller wider than the one-block plane still gets a valid landing:
        // the half width is capped, so the forward clamp cannot invert.
        let wide = portal_position_in_frame(axis_x_frame(), (0.5, 0.5, 0.0), (1.4, 0.9));
        assert!((wide.2 - 600.5).abs() < 1.0e-9, "plane centre: {wide:?}");
    }

    /// `new Vec3(delta.z, delta.y, -delta.x)` next to `yRot + 90` is what
    /// `createDimensionTransition` does when the exit portal's axis is
    /// perpendicular. Two turns reverse the motion, and a same-axis crossing
    /// leaves it alone.
    #[test]
    fn portal_rotate_motion_turns_a_perpendicular_crossing_90_degrees() {
        let motion = [0.3, -0.08, 0.4];
        assert_eq!(portal_rotate_motion(motion, false), motion);
        let turned = portal_rotate_motion(motion, true);
        assert_eq!(turned, [0.4, -0.08, -0.3]);
        // A quarter turn keeps the vertical component and the horizontal speed.
        assert_eq!(turned[1], motion[1]);
        assert!(
            (turned[0].abs() + turned[2].abs() - (motion[0].abs() + motion[2].abs())).abs()
                < 1.0e-12
        );
        assert_eq!(portal_rotate_motion(turned, true), [-0.3, -0.08, -0.4]);
        // An entity walking straight into an X-axis portal keeps its speed but
        // arrives travelling along Z.
        assert_eq!(portal_rotate_motion([0.0, 0.0, 1.0], true), [1.0, 0.0, 0.0]);
    }

    /// `Entity.setAsInsidePortal` re-arms the 300-tick delay while the entity is
    /// still in a portal; `Entity.processPortalCooldown` decays it by one tick
    /// per tick outside. A crossing is legal only from a zeroed delay, and a
    /// repeated poll inside one server tick never grants a second one.
    #[test]
    fn non_player_portal_cooldown_arms_rearms_and_decays() {
        let mut state = PortalCooldown::default();
        // First tick inside a portal: zero delay, so it crosses and arms 300.
        assert!(non_player_portal_cooldown_step(&mut state, true, 1));
        assert_eq!(state.remaining, NON_PLAYER_PORTAL_COOLDOWN_TICKS);
        assert_eq!(state.stamp, 1);
        // A second poll on the same tick changes nothing and crosses nothing.
        assert!(!non_player_portal_cooldown_step(&mut state, true, 1));
        assert_eq!(state.remaining, NON_PLAYER_PORTAL_COOLDOWN_TICKS);
        // Still standing in the arrival portal: re-armed, never a bounce.
        assert!(!non_player_portal_cooldown_step(&mut state, true, 2));
        assert_eq!(state.remaining, NON_PLAYER_PORTAL_COOLDOWN_TICKS);
        // Outside: one tick per tick.
        assert!(!non_player_portal_cooldown_step(&mut state, false, 3));
        assert_eq!(state.remaining, NON_PLAYER_PORTAL_COOLDOWN_TICKS - 1);
        // A stalled tick loop counts every skipped tick.
        assert!(!non_player_portal_cooldown_step(&mut state, false, 13));
        assert_eq!(state.remaining, NON_PLAYER_PORTAL_COOLDOWN_TICKS - 11);
        // A stamp at or after the poll's tick is not a new tick: no decay, no
        // re-arm, and never a crossing.
        assert!(!non_player_portal_cooldown_step(&mut state, false, 13));
        assert!(!non_player_portal_cooldown_step(&mut state, false, 12));
        assert_eq!(state.remaining, NON_PLAYER_PORTAL_COOLDOWN_TICKS - 11);
        // Tick 0 is behind a fresh row's stamp, so a world that never advanced
        // its clock grants nothing.
        let mut fresh = PortalCooldown::default();
        assert!(!non_player_portal_cooldown_step(&mut fresh, true, 0));
        assert_eq!(fresh.remaining, 0);

        // Out of the portal for the full delay, the entity may cross again.
        let mut state = PortalCooldown::default();
        assert!(non_player_portal_cooldown_step(&mut state, true, 100));
        assert!(!non_player_portal_cooldown_step(&mut state, false, 101));
        let last = 101 + u64::from(NON_PLAYER_PORTAL_COOLDOWN_TICKS) - 2;
        assert!(!non_player_portal_cooldown_step(&mut state, false, last));
        assert_eq!(state.remaining, 1);
        assert!(!non_player_portal_cooldown_step(&mut state, false, last + 1));
        assert_eq!(state.remaining, 0);
        assert!(non_player_portal_cooldown_step(&mut state, true, last + 2));
    }

    /// The registry view arms, refuses a same-tick replay, decays, and drops a
    /// zeroed row so the table stays proportional to the entities in portals.
    #[test]
    fn non_player_portal_cooldowns_are_pruned_once_zeroed() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let eid = 77_777_001;
        assert!(non_player_portal_cooldown(eid, true, 7));
        assert!(!non_player_portal_cooldown(eid, true, 7));
        assert!(!non_player_portal_cooldown(eid, false, 8));
        {
            let cooldowns = NON_PLAYER_PORTAL_COOLDOWN
                .get()
                .expect("armed by the call above")
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            assert_eq!(
                cooldowns.get(&eid),
                Some(&PortalCooldown {
                    remaining: NON_PLAYER_PORTAL_COOLDOWN_TICKS - 1,
                    stamp: 8,
                })
            );
        }
        assert!(!non_player_portal_cooldown(
            eid,
            false,
            8 + u64::from(NON_PLAYER_PORTAL_COOLDOWN_TICKS)
        ));
        let cooldowns = NON_PLAYER_PORTAL_COOLDOWN
            .get()
            .expect("armed by the call above")
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        assert!(
            !cooldowns.contains_key(&eid),
            "a zeroed row outside a portal is dropped"
        );
    }

    /// `SleepStatus.areEnoughSleeping`: `max(1, ceil(all * pct / 100))`, with
    /// `> 100` meaning "never skip".
    #[test]
    fn sleep_skip_gate_matches_players_sleeping_percentage() {
        // A lone player at the default 100 skips the night.
        assert!(sleep_skip_allowed(1, 1, 100));
        // One of two is not enough at 100, but is at 50.
        assert!(!sleep_skip_allowed(1, 2, 100));
        assert!(sleep_skip_allowed(1, 2, 50));
        // `ceil(3 * 50 / 100) == 2`, so one of three is short.
        assert!(!sleep_skip_allowed(1, 3, 50));
        assert!(sleep_skip_allowed(2, 3, 50));
        // `0` needs exactly one sleeper, and none is still no skip.
        assert!(sleep_skip_allowed(1, 4, 0));
        assert!(!sleep_skip_allowed(0, 4, 0));
        // Above 100 the night is never skipped, however many are in bed.
        assert!(!sleep_skip_allowed(4, 4, 101));
        assert!(!sleep_skip_allowed(4, 4, 1_000));
    }
}

/// `PortalShape.findCollisionFreePosition` is the last thing that decides where a
/// traveller lands, so both of its arms are read through the same function the portal
/// trip calls: a clear exit keeps the relative position, an obstructed one is nudged to
/// the nearest clear spot inside the search box, and a search box with no clear spot
/// leaves the candidate where vanilla's `Optional.orElse(pos)` would.
#[cfg(all(test, megu_vanilla_data))]
mod portal_collision_free_position_tests {
    use super::*;

    /// A block region snapshotted when it is built and restored when the test ends, so a
    /// fixture in the shared world leaves nothing behind. The fixtures and the two tests
    /// share one gate: a build without the pinned vanilla data compiles neither, rather
    /// than leaving unused helpers behind.
    #[cfg(megu_vanilla_data)]
    struct BlockPatch {
        dim: DimId,
        saved: Vec<(i32, i32, i32, u32)>,
    }

    #[cfg(megu_vanilla_data)]
    impl BlockPatch {
        fn new(dim: DimId, min: (i32, i32, i32), max: (i32, i32, i32)) -> Self {
            let mut saved = Vec::new();
            for y in min.1..=max.1 {
                for z in min.2..=max.2 {
                    for x in min.0..=max.0 {
                        saved.push((x, y, z, block_at_dim(dim, x, y, z)));
                    }
                }
            }
            Self { dim, saved }
        }

        /// Every cell of the region set to air.
        fn clear(&self) {
            for &(x, y, z, _) in &self.saved {
                set_block_dim(self.dim, x, y, z, 0);
            }
        }

        fn set(&self, (x, y, z): (i32, i32, i32), state: u32) {
            set_block_dim(self.dim, x, y, z, state);
        }
    }

    #[cfg(megu_vanilla_data)]
    impl std::ops::Drop for BlockPatch {
        fn drop(&mut self) {
            for &(x, y, z, state) in self.saved.iter().rev() {
                set_block_dim(self.dim, x, y, z, state);
            }
        }
    }

    /// Whether the traveller's own hitbox at `pos` is clear of every block, read through
    /// the same `getBlockCollisions` port the search visits the world with: the property
    /// a nudge has to establish, independent of how the search reached it.
    #[cfg(megu_vanilla_data)]
    fn hitbox_is_clear(dim: DimId, pos: (f64, f64, f64), dimensions: (f64, f64)) -> bool {
        let (width, height) = dimensions;
        let hitbox: PortalBox = (
            [pos.0 - width / 2.0, pos.1, pos.2 - width / 2.0],
            [pos.0 + width / 2.0, pos.1 + height, pos.2 + width / 2.0],
        );
        portal_block_collision_boxes(dim, hitbox).is_empty()
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn portal_collision_free_search_keeps_an_unobstructed_landing() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let dim = DimId::Overworld;
        let at = (31_300, 90, 31_300);
        let patch = BlockPatch::new(
            dim,
            (at.0 - 5, at.1 - 2, at.2 - 5),
            (at.0 + 5, at.1 + 5, at.2 + 5),
        );
        patch.clear();
        let landing = (f64::from(at.0) + 0.5, f64::from(at.1), f64::from(at.2) + 0.5);
        assert!(
            hitbox_is_clear(dim, landing, PLAYER_ENTITY_DIMENSIONS),
            "the fixture must leave the exit clear"
        );
        let arrived = portal_find_collision_free_position(dim, landing, PLAYER_ENTITY_DIMENSIONS);
        // The search moves the position up by `height / 2` to centre the probe and back
        // down again, so a clear landing answers the position it was given.
        for (got, want) in [
            (arrived.0, landing.0),
            (arrived.1, landing.1),
            (arrived.2, landing.2),
        ] {
            assert!(
                (got - want).abs() < 1.0e-9,
                "a clear landing must stay put: {arrived:?} vs {landing:?}"
            );
        }
    }

    /// The obstruction arm against real block shapes. A bottom slab under the traveller
    /// covers the probe's centre while the top of the probe is still free, so vanilla
    /// lifts the landing onto the slab's top face — one move no larger than
    /// `SAFE_TRAVEL_MAX_VERTICAL_DELTA`. A full cube filled over the feet leaves no clear
    /// point at all, and an oversized traveller is not searched for: both keep the
    /// candidate position, vanilla's `Optional.orElse(pos)` and its early `return pos`.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn portal_collision_free_search_nudges_an_obstructed_landing() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let reg = crate::block_registry::breg().unwrap();
        let dim = DimId::Overworld;
        let at = (31_340, 90, 31_340);
        let patch = BlockPatch::new(
            dim,
            (at.0 - 5, at.1 - 2, at.2 - 5),
            (at.0 + 5, at.1 + 5, at.2 + 5),
        );
        let landing = (f64::from(at.0) + 0.5, f64::from(at.1), f64::from(at.2) + 0.5);

        patch.clear();
        let props = jparse(br#"{"type":"bottom"}"#).unwrap();
        let slab = reg.state_of("minecraft:stone_slab", Some(&props));
        assert!(
            !reg.is_collision_shape_full_block(slab),
            "the fixture must be a partial block, not a full cube"
        );
        patch.set(at, slab);
        // The face the traveller has to be lifted onto, read from the same collision
        // boxes the search subtracts rather than restated here.
        let top = reg
            .collision_boxes(slab)
            .map(|(_, max)| max[1])
            .fold(f64::MIN, f64::max);
        assert!((0.0..1.0).contains(&top), "the slab top is {top}");
        assert!(
            !hitbox_is_clear(dim, landing, PLAYER_ENTITY_DIMENSIONS),
            "the slab must obstruct the candidate landing"
        );
        let nudged = portal_find_collision_free_position(dim, landing, PLAYER_ENTITY_DIMENSIONS);
        assert!(
            (nudged.0 - landing.0).abs() < 1.0e-9 && (nudged.2 - landing.2).abs() < 1.0e-9,
            "the nearest clear spot is straight up: {nudged:?}"
        );
        let rise = nudged.1 - landing.1;
        assert!(
            (rise - top).abs() < 1.0e-9,
            "the traveller stands on the slab's top face at {top}, not {rise} above the candidate"
        );
        assert!(rise > 0.0, "the slab lifts the traveller, it does not drop them");
        assert!(
            rise <= SAFE_TRAVEL_MAX_VERTICAL_DELTA,
            "the move stays inside the vertical search delta: {rise}"
        );
        assert!(
            hitbox_is_clear(dim, nudged, PLAYER_ENTITY_DIMENSIONS),
            "the nudged landing must be clear: {nudged:?}"
        );

        // A single full cube over the feet has no clear point inside the probe either: the
        // probe's 1.0E-6 inflation is finer than vanilla's voxel grid, so the sliver above
        // the block is not a position vanilla answers with.
        patch.clear();
        let stone = reg.state_of("minecraft:stone", None);
        patch.set(at, stone);
        assert_eq!(
            portal_find_collision_free_position(dim, landing, PLAYER_ENTITY_DIMENSIONS),
            landing,
            "a filled exit keeps the candidate instead of a sliver"
        );

        // Wider than `SAFE_TRAVEL_MAX_ENTITY_XY`, so the search never runs — even here,
        // where the slab still obstructs the same cell.
        patch.clear();
        patch.set(at, slab);
        assert_eq!(
            portal_find_collision_free_position(
                dim,
                landing,
                (
                    f64::from(SAFE_TRAVEL_MAX_ENTITY_XY) + 0.5,
                    PLAYER_ENTITY_DIMENSIONS.1,
                ),
            ),
            landing
        );
    }
}

#[cfg(test)]
mod update_recipes_wire_tests {
    use super::*;

    /// One recipe file body through the production encoder and back through
    /// the test codec (`rbs_read_recipe_entry` pins the same wire shape the
    /// 1.21.1 client decodes).
    fn decode_entry(id: &str, body: &str) -> RbsRecipeEntry {
        let (serializer, payload) = rbs_encode_recipe(body).expect("recipe encodes");
        let mut wire = Vec::new();
        write_str(&mut wire, id);
        write_varint(&mut wire, i64::from(serializer));
        wire.extend_from_slice(&payload);
        let mut b: &[u8] = &wire;
        rbs_read_recipe_entry(&mut b).expect("wire decodes")
    }

    #[test]
    fn shaped_recipes_encode_group_category_pattern_result_and_notification() {
        let entry = decode_entry(
            "test:gemforge",
            r###"{"type":"minecraft:crafting_shaped","group":"test",
                "category":"equipment","pattern":["##"," #"],
                "key":{"#":{"item":"minecraft:diamond_block"}},
                "result":{"id":"minecraft:emerald","count":4},
                "show_notification":false}"###,
        );
        let RbsRecipe::Shaped {
            group,
            category,
            width,
            height,
            ingredients,
            result,
            show_notification,
        } = entry.recipe
        else {
            panic!("expected shaped, got {:?}", entry.recipe);
        };
        assert_eq!(group, "test");
        assert_eq!((category, width, height), (2, 2, 2));
        assert_eq!(ingredients.len(), 4);
        // Row-major: "##"/" #" leaves the bottom-left cell empty.
        assert!(ingredients[2].is_empty());
        let diamond = name_to_item("minecraft:diamond_block").unwrap() as i32;
        assert_eq!(ingredients[0][0].item_id, diamond);
        assert_eq!(result.item_id, name_to_item("minecraft:emerald").unwrap() as i32);
        assert_eq!(result.count, 4);
        assert!(!show_notification);
    }

    #[test]
    fn shapeless_recipes_encode_the_ingredient_list_without_a_notification_byte() {
        let entry = decode_entry(
            "test:blend",
            r#"{"type":"minecraft:crafting_shapeless","category":"building",
                "ingredients":[{"item":"minecraft:coal"},{"item":"minecraft:stick"}],
                "result":{"id":"minecraft:torch","count":4}}"#,
        );
        let RbsRecipe::Shapeless {
            category,
            ingredients,
            result,
            ..
        } = entry.recipe
        else {
            panic!("expected shapeless, got {:?}", entry.recipe);
        };
        assert_eq!(category, 0);
        assert_eq!(ingredients.len(), 2);
        assert_eq!(result.count, 4);
        // The shapeless codec carries no notification byte: if one were
        // written, `rbs_read_recipe_entry` would leave it unread and the
        // remainder check in `update_recipes_entries_covers_*` would fail.
    }

    #[test]
    fn cooking_recipes_encode_experience_and_cooking_time() {
        for (kind, expected) in [
            ("smelting", 15),
            ("blasting", 16),
            ("smoking", 17),
            ("campfire_cooking", 18),
        ] {
            let body = format!(
                r#"{{"type":"minecraft:{kind}","category":"food",
                    "ingredient":{{"item":"minecraft:beef"}},
                    "result":{{"id":"minecraft:cooked_beef","count":1}},
                    "experience":0.35,"cookingtime":100}}"#
            );
            let (serializer, _) = rbs_encode_recipe(&body).unwrap();
            assert_eq!(serializer, expected, "{kind}");
            let entry = decode_entry(&format!("test:{kind}"), &body);
            let recipe = match entry.recipe {
                RbsRecipe::Smelting(r)
                | RbsRecipe::Blasting(r)
                | RbsRecipe::Smoking(r)
                | RbsRecipe::CampfireCooking(r) => r,
                other => panic!("expected cooking recipe, got {other:?}"),
            };
            assert_eq!(recipe.category, 0);
            assert!((recipe.experience - 0.35).abs() < f32::EPSILON);
            assert_eq!(recipe.cooking_time, 100);
        }
    }

    #[test]
    fn stonecutting_and_smithing_recipes_encode_their_payloads() {
        let stone = decode_entry(
            "test:cut",
            r#"{"type":"minecraft:stonecutting","group":"test",
                "ingredient":{"item":"minecraft:stone"},
                "result":{"id":"minecraft:stone_bricks","count":1}}"#,
        );
        let RbsRecipe::Stonecutting { result, .. } = stone.recipe else {
            panic!("expected stonecutting, got {:?}", stone.recipe);
        };
        assert_eq!(
            result.item_id,
            name_to_item("minecraft:stone_bricks").unwrap() as i32
        );

        let transform = decode_entry(
            "test:upgrade",
            r#"{"type":"minecraft:smithing_transform",
                "template":{"item":"minecraft:netherite_upgrade_smithing_template"},
                "base":{"item":"minecraft:diamond_chestplate"},
                "addition":{"item":"minecraft:netherite_ingot"},
                "result":{"id":"minecraft:netherite_chestplate"}}"#,
        );
        assert!(matches!(transform.recipe, RbsRecipe::SmithingTransform { .. }));

        let trim = decode_entry(
            "test:trim",
            r#"{"type":"minecraft:smithing_trim",
                "template":{"item":"minecraft:netherite_upgrade_smithing_template"},
                "base":{"item":"minecraft:diamond_chestplate"},
                "addition":{"item":"minecraft:amethyst_shard"}}"#,
        );
        assert!(matches!(trim.recipe, RbsRecipe::SmithingTrim { .. }));
    }

    #[test]
    fn special_recipes_encode_the_lone_category_payload() {
        let entry = decode_entry(
            "test:clone",
            r#"{"type":"minecraft:crafting_special_bookcloning","category":"misc"}"#,
        );
        assert!(matches!(
            entry.recipe,
            RbsRecipe::Special {
                serializer_id: 3,
                category: 3
            }
        ));
        // An unmodelled type is refused rather than mis-encoded.
        assert!(rbs_encode_recipe(r#"{"type":"minecraft:not_a_recipe"}"#).is_none());
        // A missing result fails the same files vanilla's codec rejects.
        assert!(rbs_encode_recipe(
            r##"{"type":"minecraft:crafting_shaped","pattern":["#"],"key":{"#":{"item":"minecraft:stone"}}}"##
        )
        .is_none());
    }

    #[test]
    fn shaped_recipe_pattern_shrinks_blank_margins_like_vanilla() {
        // Vanilla `ShapedRecipePattern.shrink` trims leading/trailing all-space
        // rows and columns (`minecraft:mace` `[" I ", " B "]` -> 1x2,
        // `minecraft:spyglass` `[" # ", " X ", " X "]` -> 1x3).
        let (ser, payload) = rbs_encode_recipe(
            r##"{"type":"minecraft:crafting_shaped","category":"equipment","pattern":["   "," # "," X "," X ","   "],"key":{"#":{"item":"minecraft:amethyst_shard"},"X":{"item":"minecraft:copper_ingot"}},"result":{"id":"minecraft:spyglass","count":1}}"##,
        )
        .expect("padded shaped recipe encodes");
        assert_eq!(ser, 0);
        let mut b: &[u8] = &payload;
        let _group = rbs_read_str(&mut b).expect("group");
        let _category = read_varint(&mut b).expect("category");
        let width = read_varint(&mut b).expect("width");
        let height = read_varint(&mut b).expect("height");
        assert_eq!((width, height), (1, 3));
    }

    #[test]
    fn recipe_ids_come_from_the_datapack_path() {
        assert_eq!(
            rbs_recipe_id("data/minecraft/recipe/foo/bar.json").as_deref(),
            Some("minecraft:foo/bar")
        );
        assert_eq!(
            rbs_recipe_id("data/rectest/recipes/blend.json").as_deref(),
            Some("rectest:blend")
        );
        assert!(rbs_recipe_id("data/minecraft/tags/block/stone.json").is_none());
        assert!(rbs_recipe_id("data/minecraft/recipe/notjson.txt").is_none());
    }

    #[test]
    fn update_recipes_entries_covers_crafting_and_cooking_datapack_recipes() {
        let entries = update_recipes_entries();
        // `datapacks/rectest` ships one of each family the packet must carry.
        for (id, serializer) in [
            ("rectest:gemforge", 0),
            ("rectest:woodglass", 0),
            ("rectest:blend", 1),
            ("rectest:basaltmelt", 15),
        ] {
            assert_eq!(
                entries.get(id).map(|(s, _)| *s),
                Some(serializer),
                "missing {id} in 0x77 entries"
            );
        }
        // The whole packet decodes entry-by-entry through the test codec.
        let wire = encode_update_recipes_wire(&entries);
        let mut b: &[u8] = &wire;
        let count = read_varint(&mut b).expect("count");
        assert_eq!(count, entries.len() as i64);
        for _ in 0..count {
            assert!(rbs_read_recipe_entry(&mut b).is_some());
        }
        assert!(b.is_empty(), "every entry consumed exactly");
    }

    #[test]
    fn datapack_recipe_file_entries_scopes_to_recipe_directories() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let files = datapack_recipe_file_entries(std::path::Path::new("datapacks/rectest"));
        assert!(files.iter().any(|(path, _)| path == "data/rectest/recipe/blend.json"));
        assert!(files.iter().all(|(path, _)| {
            path.starts_with("data/rectest/recipe/") || path.starts_with("data/rectest/recipes/")
        }));
    }
}

#[cfg(test)]
mod custom_biome_registry_0x07_tests {
    use super::*;

    /// Decode one `build_registry_data_payloads` payload into
    /// `(registry_name, [(id, entry_wire_bytes)])`, where each entry's wire
    /// bytes are the `has_nbt` flag followed by the network NBT.
    fn decode_payload(payload: &[u8]) -> (String, Vec<(String, Vec<u8>)>) {
        let mut body = payload;
        let name = registry_wire_name(&mut body).unwrap().to_string();
        let count = read_protocol_i32(&mut body).unwrap();
        assert!(count >= 0);
        let mut entries = Vec::new();
        for _ in 0..count {
            let id = registry_wire_name(&mut body).unwrap().to_string();
            assert_eq!(body[0], 1, "every synced entry carries NBT");
            let mut rest = &body[1..];
            let start = rest;
            nbt::read_network_nbt(&mut rest).unwrap();
            let nbt_len = start.len() - rest.len();
            entries.push((id, body[..1 + nbt_len].to_vec()));
            body = &body[1 + nbt_len..];
        }
        assert!(body.is_empty(), "trailing bytes in registry payload");
        (name, entries)
    }

    fn entry_nbt(wire: &[u8]) -> nbt::Tag {
        let mut input = &wire[1..];
        nbt::read_network_nbt(&mut input).unwrap()
    }

    fn compound<'a>(tag: &'a nbt::Tag, what: &str) -> &'a std::collections::BTreeMap<nbt::NbtString, nbt::Tag> {
        let nbt::Tag::Compound(fields) = tag else {
            panic!("{what} must be an NBT compound");
        };
        fields
    }

    const PLAINS: &[u8] = br#"{
        "has_precipitation": false, "temperature": 0.8, "downfall": 0.4,
        "effects": {"fog_color": 1, "water_color": 2, "water_fog_color": 3, "sky_color": 4}
    }"#;

    /// A Terralith-style custom-namespace biome: full climate and effects
    /// plus every worldgen-only field the network codec must strip.
    const TERRALITH_BIOME: &[u8] = br#"{
        "has_precipitation": true, "temperature": 0.7, "downfall": 0.8,
        "effects": {
            "sky_color": 8103167, "fog_color": 12638463,
            "water_color": 4159204, "water_fog_color": 329011,
            "grass_color": 8901234, "foliage_color": 5678901
        },
        "carvers": {"air": ["minecraft:cave"]},
        "features": [["minecraft:lake_lava"]],
        "spawn_costs": {"monster": {"energy_budget": 0.5, "charge": 1.0}},
        "spawners": {"monster": {"type": "minecraft:zombie", "weight": 100}},
        "creature_spawn_probability": 0.01
    }"#;

    #[test]
    fn custom_namespace_biome_encodes_full_climate_and_effects_nbt() {
        let vanilla = [("data/minecraft/worldgen/biome/plains.json", PLAINS)];
        let terralith = [(
            "data/terralith/worldgen/biome/alpha_island.json",
            TERRALITH_BIOME,
        )];
        // The vanilla-only baseline is the bit-identical reference: adding a
        // custom pack must not change a single vanilla entry's wire bytes.
        let baseline = build_registry_data_payloads([vanilla]).unwrap();
        let payloads =
            build_registry_data_payloads([vanilla, terralith]).unwrap();
        assert_eq!(payloads.len(), 1, "only the biome registry is populated");

        let (name, entries) = decode_payload(&payloads[0]);
        assert_eq!(name, "minecraft:worldgen/biome");
        assert_eq!(entries.len(), 2);
        let ids: Vec<&str> = entries.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["terralith:alpha_island", "minecraft:plains"]);
        assert_eq!(
            ids.iter().collect::<std::collections::HashSet<_>>().len(),
            ids.len(),
            "zero duplicate registry ids"
        );

        // The custom entry keeps the full vanilla 1.21.1 network compound:
        // climate scalars plus the effects block, worldgen fields stripped.
        let tag = entry_nbt(&entries[0].1);
        let fields = compound(&tag, "custom biome");
        assert_eq!(
            fields
                .keys()
                .map(|k| k.to_utf8().unwrap())
                .collect::<Vec<_>>(),
            ["downfall", "effects", "has_precipitation", "temperature"]
        );
        assert_eq!(
            fields.get(&nbt::NbtString::text("has_precipitation")),
            Some(&nbt::Tag::Byte(1))
        );
        assert_eq!(
            fields.get(&nbt::NbtString::text("temperature")),
            Some(&nbt::Tag::Double(0.7_f64.to_bits()))
        );
        assert_eq!(
            fields.get(&nbt::NbtString::text("downfall")),
            Some(&nbt::Tag::Double(0.8_f64.to_bits()))
        );
        let effects = compound(
            fields.get(&nbt::NbtString::text("effects")).unwrap(),
            "biome effects",
        );
        for (key, value) in [
            ("sky_color", 8103167),
            ("fog_color", 12638463),
            ("water_color", 4159204),
            ("water_fog_color", 329011),
            ("grass_color", 8901234),
            ("foliage_color", 5678901),
        ] {
            assert_eq!(
                effects.get(&nbt::NbtString::text(key)),
                Some(&nbt::Tag::Int(value)),
                "effects.{key}"
            );
        }

        // The vanilla plains entry is byte-identical to the baseline build.
        let (_, baseline_entries) = decode_payload(&baseline[0]);
        assert_eq!(baseline_entries.len(), 1);
        assert_eq!(entries[1].0, "minecraft:plains");
        assert_eq!(entries[1].1, baseline_entries[0].1);
    }

    #[test]
    fn custom_biome_overlay_appends_to_registry_preserving_vanilla_entries() {
        let vanilla = [("data/minecraft/worldgen/biome/plains.json", PLAINS)];
        let terralith = [(
            "data/terralith/worldgen/biome/alpha_island.json",
            TERRALITH_BIOME,
        )];
        let baseline = build_registry_data_payloads([vanilla]).unwrap();
        let overlays =
            build_registry_data_payloads([vanilla, terralith]).unwrap();

        // A captured-stream stand-in: one 0x07 packet holding only the
        // vanilla biome registry, exactly what `merge_registry_overlays`
        // rewrites in place.
        let mut packet = vec![0x07u8];
        packet.extend_from_slice(&baseline[0]);
        let mut config = vec![(0x07i64, packet)];
        merge_registry_overlays(&mut config, &overlays).unwrap();

        let (_, merged) = config_registry_header(&config[0].1).unwrap();
        let entries = registry_wire_entries(merged).unwrap();
        let (_, baseline_entries) = decode_payload(&baseline[0]);
        assert_eq!(entries.len(), baseline_entries.len() + 1);
        // Vanilla entries keep their positions and their exact wire bytes;
        // the custom biome is appended after them.
        for (merged_entry, (base_id, base_wire)) in
            entries.iter().zip(baseline_entries.iter())
        {
            assert_eq!(merged_entry.0, base_id.as_str());
            assert_eq!(merged_entry.1, base_wire.as_slice());
        }
        assert_eq!(entries.last().unwrap().0, "terralith:alpha_island");
        // And the appended entry decodes to the same NBT the builder emitted.
        let (_, overlay_entries) = decode_payload(&overlays[0]);
        let custom = overlay_entries
            .iter()
            .find(|(id, _)| id.as_str() == "terralith:alpha_island")
            .unwrap();
        assert_eq!(entries.last().unwrap().1, custom.1.as_slice());
    }
}

/// Lane VP-2: the item-use seams for `BottleItem` (water source → water
/// bottle), `SpawnEggItem` (`custom_name` + `minecraft:entity_data`) and
/// `MobBucketItem`/`Bucketable` (`bucket_entity_data` capture and release).
#[cfg(all(test, megu_vanilla_data))]
mod vp2_item_use_entity_component_tests {
    use super::*;

    const CELL: BlockPos = (2, 70, 1);

    /// One `use_item_on` (0x38) body: hand, clicked block, face, cursor, the
    /// inside-block flag and the sequence the ack echoes.
    fn use_item_on_body(hand: i64, pos: BlockPos, face: i64, seq: i64) -> Vec<u8> {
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

    fn use_on(me: &Arc<Client>, held_slot: i16, pos: BlockPos, face: i64) {
        let body = use_item_on_body(0, pos, face, 7);
        let now = Instant::now();
        let mut retry = false;
        let mut keepalive = connection_limits::KeepaliveState::new(now);
        let mut sent_at = None;
        let mut view = 8;
        let mut throttle = connection_limits::ChatThrottle::new(now);
        let mut guard = ingress_guard::MovementFloodGuard::new();
        let mut held = held_slot;
        let mut cx = PlayPacketContext {
            me,
            retry_chunks: &mut retry,
            keepalive: &mut keepalive,
            keepalive_sent_at: &mut sent_at,
            view: &mut view,
            held_slot: &mut held,
            chat_throttle: &mut throttle,
            move_guard: &mut guard,
        };
        play_c2s_world_interaction(&mut cx, 0x38, &body);
    }

    /// The client plus its socket peer, which must stay alive for the packets
    /// the use path writes.
    fn fixture(eid: i32) -> (Arc<Client>, TcpStream) {
        let (client, peer) = crate::effect_tests::client_pair_with_eid(eid);
        *client.pos.lock().unwrap_or_else(|e| e.into_inner()) = (
            CELL.0 as f64 + 0.5,
            CELL.1 as f64,
            CELL.2 as f64 + 0.5,
            0.0,
            0.0,
            true,
        );
        (Arc::new(client), peer)
    }

    fn held(me: &Arc<Client>, slot: i16) -> Stack {
        me.inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&slot)
            .cloned()
            .unwrap_or((0, 0, Vec::new()))
    }

    fn inventory_stacks(me: &Arc<Client>) -> Vec<Stack> {
        me.inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect()
    }

    /// `BottleItem.use`: a glass bottle on a `minecraft:water` source becomes
    /// a `minecraft:potion` whose `potion_contents` is the full
    /// `[1, 0, 0, 0]` payload, and one bottle is consumed
    /// (`ItemUtils.createFilledResult`).
    #[test]
    fn glass_bottle_on_a_water_source_fills_a_water_bottle() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let (me, _peer) = fixture(42_431);
        let slot = held_player_menu_slot(0);
        let water = name_to_state("water").expect("water block state");
        let previous = block_at(CELL.0, CELL.1, CELL.2);
        set_block(CELL.0, CELL.1, CELL.2, water);

        me.inv.lock().unwrap_or_else(|e| e.into_inner()).insert(
            slot,
            (
                name_to_item("glass_bottle").expect("glass bottle"),
                2,
                Vec::new(),
            ),
        );
        use_on(&me, 0, CELL, 1);

        let potion = name_to_item("potion").expect("potion item");
        let filled = inventory_stacks(&me)
            .into_iter()
            .find(|stack| stack.0 == potion)
            .expect("a water bottle entered the inventory");
        assert_eq!(held(&me, slot).1, 1, "one glass bottle was consumed");
        assert_eq!(
            comp_get(&filled.2, COMP_POTION_CONTENTS),
            Some(&[1u8, 0, 0, 0][..]),
            "PotionContents.createItemStack(POTION, WATER)"
        );
        assert!(
            live_potion_contents(&filled).is_some_and(|contents| {
                contents.kind == Some(PotionKind::Water) && contents.custom_effects.is_empty()
            }),
            "the filled bottle decodes to water contents"
        );

        // A flowing cell is not a source (`Fluid.SOURCE_ONLY` + FluidTags.WATER);
        // the liquid block's `level` property is what makes it flowing.
        let flowing = crate::block_registry::breg()
            .map(|reg| reg.with_prop(water, "level", "4"))
            .expect("block registry");
        assert_eq!(
            crate::block_registry::breg().map(|reg| reg.fluid_name(flowing)),
            Some("minecraft:flowing_water")
        );
        set_block(CELL.0, CELL.1, CELL.2, flowing);
        let bottles_before = inventory_stacks(&me)
            .into_iter()
            .filter(|stack| stack.0 == potion)
            .count();
        use_on(&me, 0, CELL, 1);
        assert_eq!(
            inventory_stacks(&me)
                .into_iter()
                .filter(|stack| stack.0 == potion)
                .count(),
            bottles_before,
            "a flowing water block must not fill a bottle"
        );

        set_block(CELL.0, CELL.1, CELL.2, previous);
        me.inv.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// With infinite materials the empty bottle stays in the hand and the
    /// water bottle joins the inventory (`createFilledResult`'s creative arm).
    #[test]
    fn creative_bottle_fill_keeps_the_glass_bottle() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let (me, _peer) = fixture(42_432);
        *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 1;
        let slot = held_player_menu_slot(0);
        let water = name_to_state("water").expect("water block state");
        let previous = block_at(CELL.0, CELL.1, CELL.2);
        set_block(CELL.0, CELL.1, CELL.2, water);
        let bottle = name_to_item("glass_bottle").expect("glass bottle");
        me.inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(slot, (bottle, 1, Vec::new()));

        use_on(&me, 0, CELL, 1);
        assert_eq!(held(&me, slot).0, bottle, "creative keeps the bottle");
        assert!(
            inventory_stacks(&me)
                .iter()
                .any(|stack| stack.0 == name_to_item("potion").unwrap()),
            "and gains the water bottle"
        );

        set_block(CELL.0, CELL.1, CELL.2, previous);
        me.inv.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// `SpawnEggItem.useOn` + `EntityType.spawn(level, stack, ...)`: the egg's
    /// entity spawns in the face-adjacent cell (the clicked block collides),
    /// `minecraft:custom_name` and `minecraft:entity_data` land on the live mob
    /// (`CustomName` merged last, like `updateCustomEntityTag`), and one egg is
    /// consumed.
    #[test]
    fn spawn_egg_applies_custom_name_and_entity_data() {
        use crate::nbt::{NbtString, Tag};
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let (me, _peer) = fixture(42_433);
        let slot = held_player_menu_slot(0);
        let stone = name_to_state("stone").expect("stone state");
        let previous = block_at(CELL.0, CELL.1, CELL.2);
        set_block(CELL.0, CELL.1, CELL.2, stone);

        let mut fields = std::collections::BTreeMap::new();
        fields.insert(
            NbtString::text("CustomName"),
            Tag::String(NbtString::text("Bessie")),
        );
        fields.insert(NbtString::text("Health"), Tag::Float(7.0f32.to_bits()));
        fields.insert(NbtString::text("NoAI"), Tag::Byte(1));
        fields.insert(NbtString::text("Silent"), Tag::Byte(1));
        fields.insert(NbtString::text("Age"), Tag::Int(-24_000));
        let entity_data = crate::nbt::write_network_nbt(&Tag::Compound(fields)).unwrap();
        // `DataComponents.CUSTOM_NAME` is a serialized text component; a plain
        // NBT string is the literal-text form `setCustomName` reads.
        let custom_name = nbt_string("Egg Name");

        let egg = name_to_item("cow_spawn_egg").expect("cow spawn egg");
        me.inv.lock().unwrap_or_else(|e| e.into_inner()).insert(
            slot,
            (
                egg,
                2,
                vec![
                    (COMP_CUSTOM_NAME, custom_name),
                    (COMP_ENTITY_DATA, entity_data),
                ],
            ),
        );
        let before: HashSet<i32> = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|mob| mob.eid)
            .collect();

        use_on(&me, 0, CELL, 1);

        let spawned = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|mob| {
                !before.contains(&mob.eid) && mob.etype == name_to_etype("minecraft:cow").unwrap()
            })
            .cloned()
            .expect("the egg spawned a cow");
        assert_eq!(held(&me, slot).1, 1, "one egg consumed");
        let (x, y, z, ..) = *spawned.pos.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(
            (x.floor() as i32, y.floor() as i32, z.floor() as i32),
            (CELL.0, CELL.1 + 1, CELL.2)
        );
        assert_eq!(
            *spawned.hp.lock().unwrap_or_else(|e| e.into_inner()),
            7.0,
            "entity_data Health wins over the type default"
        );
        assert_eq!(
            mob_custom_names()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&spawned.eid)
                .map(String::as_str),
            Some("Bessie"),
            "entity_data CustomName merges last"
        );
        assert_eq!(
            live_mob_ages()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&spawned.eid)
                .copied(),
            Some(-24_000),
            "entity_data Age makes the newborn a baby"
        );

        set_block(CELL.0, CELL.1, CELL.2, previous);
        me.inv.lock().unwrap_or_else(|e| e.into_inner()).clear();
        remove_live_mob(spawned.eid);
    }

    /// `Bucketable.interactWithBucket` with a `water_bucket`, then
    /// `MobBucketItem.use`: the captured mob's `bucket_entity_data` (Health,
    /// plus the class variant) and `custom_name` come back on the released mob,
    /// which is also flagged as bucket-spawned (`Bucketable.requiresCustomPersistence`).
    #[test]
    fn mob_bucket_capture_and_release_round_trip_bucket_entity_data() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let (me, _peer) = fixture(42_434);
        let slot = held_player_menu_slot(0);
        let water = name_to_state("water").expect("water block state");
        let previous = block_at(CELL.0, CELL.1, CELL.2);
        set_block(CELL.0, CELL.1, CELL.2, water);

        let axolotl_type = name_to_etype("minecraft:axolotl").expect("axolotl");
        let mob = insert_live_mob_entity(
            axolotl_type,
            DimId::Overworld,
            (
                CELL.0 as f64 + 0.5,
                CELL.1 as f64,
                CELL.2 as f64 + 0.5,
                0.0,
                0.0,
            ),
            4.0,
            None,
        )
        .expect("mob cap allows one axolotl");
        live_mob_ages()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(mob.eid, -12_000);
        set_mob_variant(&mob, |rolls| rolls.axolotl_variant = Some(2));

        me.inv.lock().unwrap_or_else(|e| e.into_inner()).insert(
            slot,
            (
                name_to_item("water_bucket").expect("water bucket"),
                1,
                Vec::new(),
            ),
        );
        assert!(
            leash_name_tag_interact(&me, mob.eid, slot),
            "a water bucket on a bucketable mob captures it"
        );
        assert!(
            mobs()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .all(|live| live.eid != mob.eid),
            "Bucketable.interactWithBucket discards the mob"
        );
        let bucket = held(&me, slot);
        assert_eq!(bucket.0, name_to_item("axolotl_bucket").unwrap());
        let captured = item_entity_data(&bucket, COMP_BUCKET_ENTITY_DATA)
            .expect("bucket_entity_data component");
        assert_eq!(nbt_int_val(captured.get("Variant").unwrap()), Some(2));
        assert_eq!(nbt_int_val(captured.get("Age").unwrap()), Some(-12_000));
        match captured.get("Health") {
            Some(crate::nbt::Tag::Float(bits)) => assert_eq!(f32::from_bits(*bits), 4.0),
            other => panic!("bucket Health must be a float, got {other:?}"),
        }

        // Release: `MobBucketItem.useOn` (0x38) returns PASS; release resolves
        // through `BucketItem.use` (0x39 -> `try_use_bucket_air`) with POV raycast.
        let floor_below = block_at(CELL.0, CELL.1 - 1, CELL.2);
        let stone = name_to_state("stone").expect("stone block state");
        set_block(CELL.0, CELL.1 - 1, CELL.2, stone);
        me.pos.lock().unwrap_or_else(|e| e.into_inner()).4 = 90.0;
        let before: HashSet<i32> = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|live| live.eid)
            .collect();
        use_on(&me, 0, CELL, 1);
        assert_eq!(
            held(&me, slot).0,
            bucket.0,
            "MobBucketItem.useOn (0x38) returns PASS without emptying the bucket"
        );
        assert!(
            try_use_bucket_air(&me, slot, bucket.0),
            "BucketItem.use (0x39) empties the mob bucket via POV raycast"
        );
        assert_eq!(
            held(&me, slot).0,
            name_to_item("bucket").expect("empty bucket"),
            "BucketItem.use returns the empty bucket"
        );
        let released = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|live| !before.contains(&live.eid) && live.etype == axolotl_type)
            .cloned()
            .expect("the bucket released an axolotl");
        assert_eq!(
            *released.hp.lock().unwrap_or_else(|e| e.into_inner()),
            4.0,
            "Bucketable.loadDefaultDataFromBucketTag restores Health"
        );
        assert_eq!(
            mob_meta_rolls_for(&released).axolotl_variant,
            Some(2),
            "Axolotl.loadFromBucketTag restores Variant"
        );
        assert_eq!(
            live_mob_ages()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&released.eid)
                .copied(),
            Some(-12_000),
            "Axolotl.loadFromBucketTag restores Age"
        );
        assert!(
            live_despawn_exempt(&released),
            "MobSpawnType.BUCKET sets fromBucket, so the mob never despawns"
        );

        set_block(CELL.0, CELL.1, CELL.2, previous);
        set_block(CELL.0, CELL.1 - 1, CELL.2, floor_below);
        me.inv.lock().unwrap_or_else(|e| e.into_inner()).clear();
        clear_mob_persistence_state(released.eid);
        remove_live_mob(released.eid);
    }
}

// ---------------- gamemaster block-editor packets (C2S 0x33 / 0x34) --------
//
// `ServerboundSetJigsawBlockPacket` and `ServerboundSetStructureBlockPacket`
// are the two block-editor writes a creative operator makes. Every expectation
// below comes from the pinned 1.21.1 server jar: the packet decode constructors
// (`ahz`, `aia`) for the wire order and the clamps, and
// `ServerGamePacketListenerImpl` (`aru`) method 1546 / 1771 for the gate, the
// `instanceof` arm and the `sendBlockUpdated(pos, state, state, 3)` fanout.

#[cfg(all(test, megu_vanilla_data))]
mod gamemaster_editor_packet_tests {
    use super::*;
    use std::io::Read;

    /// Two far cells over generated air, sixteen blocks apart so the jigsaw and
    /// structure fixtures never share a chunk.
    const JIGSAW_CELL: BlockPos = (30_400, 80, 30_400);
    const STRUCTURE_CELL: BlockPos = (30_400, 80, 30_416);

    /// The process globals these tests replace, put back on drop so a failure
    /// cannot leak an operator or an edited block entity into the next test.
    struct EditorWorld {
        clients: Vec<Arc<Client>>,
        ops: OpsRegistry,
        block_entities: BlockEntityStore,
    }

    impl EditorWorld {
        fn take() -> Self {
            let ops = ops_registry().lock().unwrap_or_else(|e| e.into_inner()).clone();
            let clients =
                std::mem::take(&mut *clients().lock().unwrap_or_else(|e| e.into_inner()));
            let block_entities = std::mem::take(
                &mut *unified_block_entities().lock().unwrap_or_else(|e| e.into_inner()),
            );
            Self {
                clients,
                ops,
                block_entities,
            }
        }
    }

    impl std::ops::Drop for EditorWorld {
        fn drop(&mut self) {
            *clients().lock().unwrap_or_else(|e| e.into_inner()) =
                std::mem::take(&mut self.clients);
            *ops_registry().lock().unwrap_or_else(|e| e.into_inner()) = self.ops.clone();
            *unified_block_entities().lock().unwrap_or_else(|e| e.into_inner()) =
                std::mem::take(&mut self.block_entities);
        }
    }

    fn block_state(name: &str) -> u32 {
        if matches!(name, "air" | "minecraft:air") {
            return 0;
        }
        let state = breg().map_or(0, |reg| reg.state_of(name, None));
        let state = if state != 0 {
            state
        } else {
            name_to_state(name).unwrap_or(0)
        };
        assert_ne!(state, 0, "{name} must be in the block registry");
        state
    }

    /// One player standing on `cell`, with that cell's chunk loaded and a peer
    /// socket the notify frames can be drained from.
    fn editor_player(
        name: &str,
        eid: i32,
        gamemode: u8,
        operator: bool,
        cell: BlockPos,
    ) -> (Arc<Client>, std::net::TcpStream) {
        let (mut client, peer) = crate::effect_tests::client_pair();
        client.eid = eid;
        client.name = name.to_string();
        client.uuid = [0x60u8; 16];
        *client.gm.lock().unwrap_or_else(|e| e.into_inner()) = gamemode;
        *client.dim.lock().unwrap_or_else(|e| e.into_inner()) = DimId::Overworld;
        *client.pos.lock().unwrap_or_else(|e| e.into_inner()) = (
            f64::from(cell.0) + 0.5,
            f64::from(cell.1),
            f64::from(cell.2) + 0.5,
            0.0,
            0.0,
            true,
        );
        client
            .chunks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert((cell.0 >> 4, cell.2 >> 4));
        if operator {
            ops_registry()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set(name, 4, false);
        }
        let me = Arc::new(client);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Arc::clone(&me));
        (me, peer)
    }

    /// Every frame the server wrote to the peer so far.
    fn drain_frames(peer: &mut std::net::TcpStream) -> Vec<(i64, Vec<u8>)> {
        peer.set_read_timeout(Some(Duration::from_millis(50))).ok();
        let mut pending = Vec::new();
        let mut buf = [0u8; 8192];
        while let Ok(n) = peer.read(&mut buf) {
            if n == 0 {
                break;
            }
            pending.extend_from_slice(&buf[..n]);
        }
        let mut out = Vec::new();
        let mut s = &pending[..];
        while !s.is_empty() {
            let Some(len) = read_varint(&mut s) else { break };
            let Ok(len) = usize::try_from(len) else { break };
            if s.len() < len {
                break;
            }
            let mut frame = &s[..len];
            s = &s[len..];
            if let Some(id) = read_varint(&mut frame) {
                out.push((id, frame.to_vec()));
            }
        }
        out
    }

    /// The body `ServerboundSetJigsawBlockPacket::new(FriendlyByteBuf)` reads:
    /// packed position, `name`, `target`, `pool`, `finalState`, `joint`, then
    /// `selectionPriority` and `placementPriority`.
    #[allow(clippy::too_many_arguments)]
    fn jigsaw_body(
        pos: BlockPos,
        name: &str,
        target: &str,
        pool: &str,
        final_state: &str,
        joint: &str,
        selection_priority: i64,
        placement_priority: i64,
    ) -> Vec<u8> {
        let mut body = Vec::new();
        write_pos(&mut body, pos.0, pos.1, pos.2);
        for text in [name, target, pool, final_state, joint] {
            write_str(&mut body, text);
        }
        write_varint(&mut body, selection_priority);
        write_varint(&mut body, placement_priority);
        body
    }

    /// The body `ServerboundSetStructureBlockPacket::new(FriendlyByteBuf)`
    /// reads: position, `UpdateType`, `StructureMode`, name, the three offset
    /// bytes, the three size bytes, `Mirror`, `Rotation`, metadata, integrity,
    /// seed and the flags byte.
    #[allow(clippy::too_many_arguments)]
    fn structure_body(
        pos: BlockPos,
        action: i64,
        mode: i64,
        name: &str,
        offset: [i8; 3],
        size: [i8; 3],
        mirror: i64,
        rotation: i64,
        data: &str,
        integrity: f32,
        seed: i64,
        flags: u8,
    ) -> Vec<u8> {
        let mut body = Vec::new();
        write_pos(&mut body, pos.0, pos.1, pos.2);
        write_varint(&mut body, action);
        write_varint(&mut body, mode);
        write_str(&mut body, name);
        for byte in offset {
            body.push(byte as u8);
        }
        for byte in size {
            body.push(byte as u8);
        }
        write_varint(&mut body, mirror);
        write_varint(&mut body, rotation);
        write_str(&mut body, data);
        body.extend_from_slice(&integrity.to_be_bytes());
        // `writeVarLong`: the seed is a signed 64-bit code, not a VarInt.
        megu_core::varint::write_varlong_i64(seed, &mut body);
        body.push(flags);
        body
    }

    /// `handleSetJigsawBlock`: an operator in creative writes the seven
    /// `JigsawBlockEntity` fields into the block entity at the packet position,
    /// and the chunk's viewers get the `sendBlockUpdated(pos, state, state, 3)`
    /// echo.
    #[test]
    fn jigsaw_edit_lands_on_the_block_entity_and_notifies_the_chunk() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _world = EditorWorld::take();
        let previous = block_at_dim(DimId::Overworld, JIGSAW_CELL.0, JIGSAW_CELL.1, JIGSAW_CELL.2);
        set_block(
            JIGSAW_CELL.0,
            JIGSAW_CELL.1,
            JIGSAW_CELL.2,
            block_state("jigsaw"),
        );
        let (me, mut peer) = editor_player("VP6JigsawOp", 42660, 1, true, JIGSAW_CELL);
        assert!(
            sender_gamemaster_permitted(&me),
            "OP>=2 plus creative is canUseGameMasterBlocks"
        );

        let body = jigsaw_body(
            JIGSAW_CELL,
            "minecraft:village/plains/houses",
            "minecraft:bottom",
            "minecraft:village/plains/houses",
            "minecraft:oak_planks",
            "rollable",
            3,
            9,
        );
        let (pos, update) = decode_set_jigsaw_block(&body).expect("packet decodes");
        assert_eq!(pos, JIGSAW_CELL);
        assert!(apply_set_jigsaw_block(DimId::Overworld, pos, update));

        let (_, tag) = live_block_entity_snapshot((DimId::Overworld, pos.0, pos.1, pos.2))
            .expect("the edit is the cell's live block-entity state");
        let record = JigsawBlock::from_nbt(&tag);
        assert_eq!(record.name, "minecraft:village/plains/houses");
        assert_eq!(record.target, "minecraft:bottom");
        assert_eq!(record.pool, "minecraft:village/plains/houses");
        assert_eq!(record.final_state, "minecraft:oak_planks");
        assert_eq!(
            record.joint, "ROLLABLE",
            "rollable is JointType ordinal 0, saved as toString()"
        );
        assert_eq!(record.selection_priority, 3);
        assert_eq!(record.placement_priority, 9);

        let frames = drain_frames(&mut peer);
        let echoes: Vec<Vec<u8>> = frames
            .into_iter()
            .filter(|entry| entry.0 == 0x09)
            .map(|(_, body)| body)
            .collect();
        assert_eq!(echoes.len(), 1, "one block-update echo");
        let mut frame = &echoes[0][..];
        assert_eq!(
            decode_block_pos(frame),
            Some(JIGSAW_CELL),
            "the echo names the edited cell"
        );
        frame = &frame[8..];
        assert_eq!(
            read_varint(&mut frame),
            Some(i64::from(block_at_dim(
                DimId::Overworld,
                JIGSAW_CELL.0,
                JIGSAW_CELL.1,
                JIGSAW_CELL.2
            ))),
            "sendBlockUpdated echoes the cell's state"
        );

        set_block(
            JIGSAW_CELL.0,
            JIGSAW_CELL.1,
            JIGSAW_CELL.2,
            previous,
        );
    }

    /// `handleSetStructureBlock`: the same gate and echo over the
    /// `StructureBlockEntity` fields, with the decode-side bounds vanilla
    /// applies — an offset past `±MAX_OFFSET`, a size past `MAX_SIZE` or an
    /// integrity past `1.0` is pulled into range, never refused.
    #[test]
    fn structure_edit_clamps_the_box_and_lands_on_the_block_entity() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _world = EditorWorld::take();
        let previous = block_at_dim(
            DimId::Overworld,
            STRUCTURE_CELL.0,
            STRUCTURE_CELL.1,
            STRUCTURE_CELL.2,
        );
        set_block(
            STRUCTURE_CELL.0,
            STRUCTURE_CELL.1,
            STRUCTURE_CELL.2,
            block_state("structure_block"),
        );
        let (me, mut peer) = editor_player("VP6StructureOp", 42661, 1, true, STRUCTURE_CELL);
        assert!(sender_gamemaster_permitted(&me));

        let body = structure_body(
            STRUCTURE_CELL,
            1, // SaveArea
            0, // Save
            "megu:probe",
            [100, -100, 7],
            [100, -1, 5],
            1, // LeftRight (`Mirror.values()[1] == LEFT_RIGHT`)
            2, // Clockwise180
            "author=megu",
            2.5,
            -7,
            0x07,
        );
        let (pos, update) = decode_set_structure_block(&body).expect("packet decodes");
        assert_eq!(pos, STRUCTURE_CELL);
        assert_eq!(
            update.offset, (48, -48, 7),
            "Mth.clamp(byte, -MAX_OFFSET, MAX_OFFSET)"
        );
        assert_eq!(update.size, (48, 0, 5), "Mth.clamp(byte, 0, MAX_SIZE)");
        assert_eq!(update.integrity, 1.0, "Mth.clamp(float, 0.0, 1.0)");
        assert_eq!(update.seed, -7, "signed VarLong");
        assert_eq!((update.action, update.mode), (1, 0));
        assert_eq!(update.flags, 0x07);
        assert!(apply_set_structure_block(DimId::Overworld, pos, update));

        let (_, tag) = live_block_entity_snapshot((DimId::Overworld, pos.0, pos.1, pos.2))
            .expect("the edit is the cell's live block-entity state");
        let record = StructureBlock::from_nbt(&tag);
        assert_eq!(record.offset, (48, -48, 7));
        assert_eq!(record.size, (48, 0, 5));
        assert_eq!(record.name, "megu:probe");
        assert_eq!(record.metadata, "author=megu");
        assert_eq!(
            (record.mirror.as_str(), record.rotation.as_str()),
            ("LEFT_RIGHT", "CLOCKWISE_180"),
            "mirror ordinal 1 and rotation ordinal 2 in saveAdditional spellings"
        );
        assert_eq!(record.mode, "SAVE", "StructureMode ordinal 0");
        assert!(
            record.ignore_entities && record.show_air && record.show_bounding_box,
            "flags 0x07 sets ignoreEntities, showAir and showBoundingBox"
        );
        assert!((record.integrity - 1.0).abs() < f32::EPSILON);
        assert_eq!(record.seed, -7);

        let frames = drain_frames(&mut peer);
        assert_eq!(
            frames.iter().filter(|entry| entry.0 == 0x09).count(),
            1,
            "one block-update echo"
        );

        set_block(
            STRUCTURE_CELL.0,
            STRUCTURE_CELL.1,
            STRUCTURE_CELL.2,
            previous,
        );
    }

    /// The `instanceof` arm: the same packet aimed at a cell whose block entity
    /// is not the one the packet edits changes nothing and notifies nobody.
    #[test]
    fn editor_edits_are_refused_on_a_cell_without_that_block_entity() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _world = EditorWorld::take();
        let stone = block_state("stone");
        for cell in [JIGSAW_CELL, STRUCTURE_CELL] {
            set_block(cell.0, cell.1, cell.2, stone);
        }
        // A creative operator: the only thing that refuses these edits is the
        // block-entity type of the cell.
        let (me, mut peer) = editor_player("VP6RefusedOp", 42662, 1, true, JIGSAW_CELL);
        assert!(sender_gamemaster_permitted(&me));

        let jigsaw = jigsaw_body(
            JIGSAW_CELL,
            "minecraft:empty",
            "minecraft:bottom",
            "minecraft:empty",
            "minecraft:air",
            "aligned",
            0,
            0,
        );
        let (pos, update) = decode_set_jigsaw_block(&jigsaw).expect("decodes");
        assert!(
            !apply_set_jigsaw_block(DimId::Overworld, pos, update),
            "stone carries no JigsawBlockEntity"
        );
        let structure = structure_body(
            STRUCTURE_CELL,
            0,
            0,
            "megu:probe",
            [0, 0, 0],
            [1, 1, 1],
            0,
            0,
            "",
            1.0,
            0,
            0,
        );
        let (pos, update) = decode_set_structure_block(&structure).expect("decodes");
        assert!(
            !apply_set_structure_block(DimId::Overworld, pos, update),
            "stone carries no StructureBlockEntity"
        );
        assert!(
            live_block_entity_snapshot((
                DimId::Overworld,
                JIGSAW_CELL.0,
                JIGSAW_CELL.1,
                JIGSAW_CELL.2
            ))
            .is_none()
        );
        assert!(
            live_block_entity_snapshot((
                DimId::Overworld,
                STRUCTURE_CELL.0,
                STRUCTURE_CELL.1,
                STRUCTURE_CELL.2
            ))
            .is_none()
        );
        assert!(
            drain_frames(&mut peer).iter().all(|entry| entry.0 != 0x09),
            "a refused edit notifies nobody"
        );
    }

    /// `Player.canUseGameMasterBlocks` is `hasPermissions(2) &&
    /// gameMode.isCreative()`: neither half alone opens the editor.
    #[test]
    fn editor_edits_require_an_operator_in_creative() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _world = EditorWorld::take();
        let (plain, _peer) = editor_player("VP6Plain", 42663, 1, false, JIGSAW_CELL);
        assert!(
            !sender_gamemaster_permitted(&plain),
            "creative without OP>=2 is refused"
        );
        let (survival, _peer) = editor_player("VP6SurvivalOp", 42664, 0, true, JIGSAW_CELL);
        assert!(
            !sender_gamemaster_permitted(&survival),
            "an operator in survival is refused"
        );
        let (editor, _peer) = editor_player("VP6CreativeOp", 42665, 1, true, JIGSAW_CELL);
        assert!(sender_gamemaster_permitted(&editor));
        let (spectator, _peer) = editor_player("VP6SpectatorOp", 42666, 3, true, JIGSAW_CELL);
        assert!(
            !sender_gamemaster_permitted(&spectator),
            "creative-only: spectator is gamemode 3"
        );
    }

    /// `SAVE_AREA` writes a Vanilla 1.21.1 gzipped structure `.nbt` under
    /// `<world>/generated/<ns>/structures/<name>.nbt` (skipping `structure_void`),
    /// and `LOAD_AREA` stamps it back with rotation/mirror and `0x09` block updates.
    #[test]
    fn structure_block_save_and_load_roundtrip_with_rotation() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _world = EditorWorld::take();
        let save_cell = (STRUCTURE_CELL.0, STRUCTURE_CELL.1, STRUCTURE_CELL.2);
        let load_cell = (STRUCTURE_CELL.0 + 12, STRUCTURE_CELL.1, STRUCTURE_CELL.2);
        set_block(save_cell.0, save_cell.1, save_cell.2, block_state("structure_block"));
        set_block(load_cell.0, load_cell.1, load_cell.2, block_state("structure_block"));

        let gold = block_state("gold_block");
        let diamond = block_state("diamond_block");
        let svoid = block_state("structure_void");
        let air = block_state("air");
        // Build a 2x1x1 pattern at save_cell + (0, 1, 0): [gold, diamond], plus a structure_void cell.
        set_block(save_cell.0, save_cell.1 + 1, save_cell.2, gold);
        set_block(save_cell.0 + 1, save_cell.1 + 1, save_cell.2, diamond);
        set_block(save_cell.0, save_cell.1 + 2, save_cell.2, svoid);
        set_block(save_cell.0 + 1, save_cell.1 + 2, save_cell.2, air);

        let save_body = structure_body(
            save_cell,
            1, // SAVE_AREA
            0, // SAVE
            "megu:w60_roundtrip",
            [0, 1, 0],
            [2, 2, 1],
            0, // NONE
            0, // NONE
            "",
            1.0,
            0,
            0x05,
        );
        let (pos, update) = decode_set_structure_block(&save_body).expect("save packet decodes");
        assert!(apply_set_structure_block(DimId::Overworld, pos, update));

        let saved_file = structure_template_disk_path("megu", "w60_roundtrip");
        assert!(saved_file.is_file(), "SAVE_AREA must write generated .nbt");

        // Pre-fill load destination with stone to verify structure_void does NOT overwrite it.
        let stone = block_state("stone");
        set_block(load_cell.0, load_cell.1 + 1, load_cell.2, air);
        set_block(load_cell.0, load_cell.1 + 1, load_cell.2 + 1, air);
        set_block(load_cell.0, load_cell.1 + 2, load_cell.2, stone);

        let (_me, mut peer) = editor_player("W60StructLoad", 42670, 1, true, load_cell);
        let load_body = structure_body(
            load_cell,
            2, // LOAD_AREA
            1, // LOAD
            "megu:w60_roundtrip",
            [0, 1, 0],
            [0, 0, 0],
            0, // NONE
            1, // CLOCKWISE_90: (x, z) -> (-z, x), so (1, 0) lands at (0, 1)
            "",
            1.0,
            0,
            0x05,
        );
        let (lpos, lupdate) = decode_set_structure_block(&load_body).expect("load packet decodes");
        assert!(apply_set_structure_block(DimId::Overworld, lpos, lupdate));

        assert_eq!(block_at_dim(DimId::Overworld, load_cell.0, load_cell.1 + 1, load_cell.2), gold);
        assert_eq!(
            block_at_dim(DimId::Overworld, load_cell.0, load_cell.1 + 1, load_cell.2 + 1),
            diamond
        );
        assert_eq!(
            block_at_dim(DimId::Overworld, load_cell.0, load_cell.1 + 2, load_cell.2),
            stone,
            "structure_void in saved template must not overwrite existing destination block"
        );
        let (_, tag) = live_block_entity_snapshot((DimId::Overworld, load_cell.0, load_cell.1, load_cell.2))
            .expect("load block entity");
        assert_eq!(StructureBlock::from_nbt(&tag).size, (2, 2, 1));

        let frames = drain_frames(&mut peer);
        assert!(
            frames.iter().any(|(id, _)| *id == 0x07),
            "LOAD_AREA must broadcast S2C_BLOCK_ENTITY_DATA with template size"
        );
        assert!(
            frames.iter().filter(|(id, _)| *id == 0x09).count() >= 3,
            "LOAD_AREA must broadcast block updates for placed blocks"
        );
        let _ = std::fs::remove_file(&saved_file);
    }

    /// `SCAN_AREA` computes `posX/Y/Z` and `sizeX/Y/Z` from matching `CORNER`
    /// structure blocks within ±80 blocks and broadcasts `S2C_BLOCK_ENTITY_DATA` (`0x07`).
    #[test]
    fn structure_block_scan_area_detects_corners_and_broadcasts_0x07() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _world = EditorWorld::take();
        let origin = (STRUCTURE_CELL.0, STRUCTURE_CELL.1, STRUCTURE_CELL.2);
        let c1 = (origin.0 + 2, origin.1, origin.2 + 2);
        let c2 = (origin.0 + 7, origin.1 + 4, origin.2 + 6);
        let far = (origin.0 + 95, origin.1, origin.2); // outside ±80 range

        for cell in [origin, c1, c2, far] {
            set_block(cell.0, cell.1, cell.2, block_state("structure_block"));
        }
        for corner in [c1, c2, far] {
            let corner_body = structure_body(
                corner,
                0, // UPDATE_DATA
                2, // CORNER
                "megu:scan_box",
                [0, 0, 0],
                [0, 0, 0],
                0,
                0,
                "",
                1.0,
                0,
                0,
            );
            let (p, u) = decode_set_structure_block(&corner_body).expect("corner decodes");
            assert!(apply_set_structure_block(DimId::Overworld, p, u));
        }

        let (_me, mut peer) = editor_player("W60StructScan", 42671, 1, true, origin);
        let scan_body = structure_body(
            origin,
            3, // SCAN_AREA
            0, // SAVE
            "megu:scan_box",
            [0, 1, 0],
            [0, 0, 0],
            0,
            0,
            "",
            1.0,
            0,
            0x04,
        );
        let (pos, update) = decode_set_structure_block(&scan_body).expect("scan decodes");
        assert!(apply_set_structure_block(DimId::Overworld, pos, update));

        let (_, tag) = live_block_entity_snapshot((DimId::Overworld, origin.0, origin.1, origin.2))
            .expect("scanned block entity");
        let sb = StructureBlock::from_nbt(&tag);
        assert_eq!(sb.offset, (3, 1, 3), "min corner + 1 relative to origin");
        assert_eq!(sb.size, (4, 3, 3), "max - min - 1 interior box, ignoring far corner");

        let frames = drain_frames(&mut peer);
        assert!(
            frames.iter().any(|(id, _)| *id == 0x07),
            "SCAN_AREA must broadcast S2C_BLOCK_ENTITY_DATA (0x07)"
        );
    }

    /// `C2S_JIGSAW_GENERATE` (`0x17`) clamps `levels`, ignores non-jigsaw cells, and
    /// refuses path traversal in structure names.
    #[test]
    fn jigsaw_generate_and_structure_id_validation() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _world = EditorWorld::take();

        assert!(structure_block_parse_id("megu:house/roof_1").is_some());
        assert_eq!(
            structure_block_parse_id("simple_box"),
            Some(("minecraft".to_owned(), "simple_box".to_owned()))
        );
        assert!(structure_block_parse_id("../escape").is_none());
        assert!(structure_block_parse_id("megu:a/../b").is_none());
        assert!(structure_block_parse_id("megu:/leading").is_none());
        assert!(structure_block_parse_id("").is_none());

        // Non-jigsaw cell places 0 blocks.
        set_block(JIGSAW_CELL.0, JIGSAW_CELL.1, JIGSAW_CELL.2, block_state("stone"));
        assert_eq!(apply_jigsaw_generate(DimId::Overworld, JIGSAW_CELL, 99, false), 0);
        let recorded = jigsaw_generate_requests()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(DimId::Overworld, JIGSAW_CELL.0, JIGSAW_CELL.1, JIGSAW_CELL.2))
            .copied();
        assert_eq!(recorded, Some((20, false)), "levels clamped to 0..=20");
    }
}

