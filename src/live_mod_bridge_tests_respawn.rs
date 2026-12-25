// SPDX-License-Identifier: LGPL-3.0-or-later

#[cfg(test)]
mod live_mod_respawn_tests {
    use super::*;
    use megu_core::ext_gate::ExtSeam;
    #[cfg(megu_vanilla_data)]
    use megu_core::ext_gate::VANILLA_PRIORITY;
    use megu_core::world_cycle::{HorizontalFacing, RespawnBlockRole, StandUpSafety};
    #[cfg(megu_vanilla_data)]
    use megu_core::world_cycle::StandUpOffset;

    /// Restores the process-wide registry, so one test's rows can never reach
    /// another test's vanilla path.
    struct RespawnScope;

    impl std::ops::Drop for RespawnScope {
        fn drop(&mut self) {
            clear_mod_respawn_hooks();
        }
    }

    fn respawn_scope() -> RespawnScope {
        clear_mod_respawn_hooks();
        RespawnScope
    }

    /// Install a block tag row, returning the row it replaced so the test can
    /// restore the process-wide store on the way out.
    #[cfg(megu_vanilla_data)]
    fn install_tag(tag: &str, members: &[&str]) -> Option<Vec<String>> {
        block_tags()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                tag.to_string(),
                members.iter().map(|m| (*m).to_string()).collect(),
            )
    }

    #[cfg(megu_vanilla_data)]
    fn restore_tag(tag: &str, previous: Option<Vec<String>>) {
        let mut tags = block_tags().lock().unwrap_or_else(|e| e.into_inner());
        match previous {
            Some(members) => {
                tags.insert(tag.to_string(), members);
            }
            None => {
                tags.remove(tag);
            }
        }
    }

    #[cfg(megu_vanilla_data)]
    fn role_rule(target: &str, role: RespawnBlockRole, priority: i32) -> ModRespawnBlockRoleRule {
        ModRespawnBlockRoleRule {
            target: target.to_string(),
            role,
            source: None,
            priority,
        }
    }

    fn point(dim: DimId, pos: (i32, i32, i32), yaw: f32) -> LiveRespawnPosition {
        LiveRespawnPosition { dim, pos, yaw }
    }

    #[test]
    fn idle_respawn_seams_are_parked_and_every_entry_point_answers_without_a_hook() {
        let _guard = world_guard();
        let _scope = respawn_scope();
        for seam in [ExtSeam::RespawnPoint, ExtSeam::Respawn] {
            assert!(
                !MOD_LIFECYCLE_SEAMS.is_armed(seam),
                "{seam} is parked on an unmodded server"
            );
        }
        let derived = point(DimId::Overworld, (8, 70, 8), 90.0);
        let block = ModRespawnBlock {
            state: 0,
            id: "minecraft:stone",
            tags: &[],
        };
        // One relaxed load answers None, and one answers the caller's own point.
        assert_eq!(live_mod_respawn_role_for("minecraft:stone", &[]), None);
        assert_eq!(live_mod_respawn_block_role(0), None);
        assert_eq!(
            live_mod_dispatch_respawn_point(DimId::Overworld, block, derived, 42),
            Some(derived)
        );
        assert_eq!(
            live_mod_dispatch_respawn(DimId::Nether, block, derived, 42),
            derived
        );
        assert_eq!(
            live_mod_resolve_respawn_point(
                DimId::Overworld,
                block,
                HorizontalFacing::North,
                0.0,
                false,
                42,
                |_| Some((0, 0, 0)),
            ),
            None,
            "no role keeps the caller on its own path"
        );
        // Nothing was recorded, because nothing was dispatched.
        assert_eq!(mod_respawn_registration_counts(), (0, 0, 0, 0));
        assert_eq!(mod_respawn_last_dispatch(), None);
        assert_eq!(mod_respawn_last_point(), None);
        assert_eq!(mod_respawn_last_respawn(), None);
        assert_eq!(mod_respawn_hook_fires("mymod:any"), 0);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn respawn_block_roles_register_by_id_and_tag_through_one_data_map() {
        let _guard = world_guard();
        let _scope = respawn_scope();
        let stone = name_to_state("stone").unwrap();
        let custom = RespawnBlockRole::custom(vec![StandUpOffset::new(0, 1, 0)]);
        assert_eq!(live_mod_respawn_role_for("minecraft:stone", &[]), None);
        assert!(register_mod_respawn_block_role(role_rule(
            "minecraft:stone",
            custom.clone(),
            VANILLA_PRIORITY,
        )));
        assert!(
            MOD_LIFECYCLE_SEAMS.is_armed(ExtSeam::RespawnPoint),
            "a data row arms the seam with no hook behind it"
        );
        assert_eq!(
            live_mod_respawn_role_for("minecraft:stone", &[]),
            Some(custom.clone())
        );
        assert_eq!(
            live_mod_respawn_role_for("minecraft:dirt", &[]),
            None,
            "a direct row reaches only the block it names"
        );
        assert_eq!(mod_respawn_registration_counts(), (1, 0, 0, 0));
        // A lower-priority tag row wins over the direct row, and the tag is
        // spelled with the `#` a datapack writes.
        let previous = install_tag("mymod:stone_like", &["stone"]);
        assert!(register_mod_respawn_block_role(role_rule(
            "#mymod:stone_like",
            RespawnBlockRole::bed(),
            VANILLA_PRIORITY - 1,
        )));
        assert_eq!(
            live_mod_respawn_role_for("minecraft:stone", &["#mymod:stone_like"]),
            Some(RespawnBlockRole::bed())
        );
        assert_eq!(mod_respawn_registration_counts(), (1, 1, 0, 0));
        // The state-keyed convenience resolves the same row through the tags it
        // collects itself. A build whose block registry cannot name the state
        // answers None instead, which is the caller's own path.
        if mod_block_state_name(stone).is_some() {
            assert_eq!(
                live_mod_respawn_block_role(stone),
                Some(RespawnBlockRole::bed())
            );
        }
        // One datapack's rows go away without touching anyone else's.
        assert!(register_mod_respawn_block_role(ModRespawnBlockRoleRule {
            target: "minecraft:dirt".into(),
            role: RespawnBlockRole::custom(vec![StandUpOffset::new(0, 0, 0)]),
            source: Some("mymod".into()),
            priority: VANILLA_PRIORITY,
        }));
        assert_eq!(clear_mod_respawn_block_roles_from("mymod"), 1);
        assert_eq!(live_mod_respawn_role_for("minecraft:dirt", &[]), None);
        assert!(live_mod_respawn_role_for("minecraft:stone", &[]).is_some());
        // A blank target fails closed and leaves the seam as it was.
        assert!(!register_mod_respawn_block_role(role_rule(
            "   ",
            custom.clone(),
            VANILLA_PRIORITY,
        )));
        assert!(MOD_LIFECYCLE_SEAMS.is_armed(ExtSeam::RespawnPoint));
        // The whole table goes away and the seam parks again.
        clear_mod_respawn_block_roles();
        assert!(!MOD_LIFECYCLE_SEAMS.is_armed(ExtSeam::RespawnPoint));
        assert_eq!(
            live_mod_respawn_role_for("minecraft:stone", &["#mymod:stone_like"]),
            None
        );
        assert_eq!(mod_respawn_registration_counts(), (0, 0, 0, 0));
        restore_tag("mymod:stone_like", previous);
    }

    #[test]
    fn the_role_search_walks_the_safe_pass_before_the_dangerous_fallback() {
        let _guard = world_guard();
        let _scope = respawn_scope();
        // The anchor role walks twenty-five candidates safe-only, then the same
        // twenty-five again allowing dangerous blocks.
        let anchor = RespawnBlockRole::respawn_anchor();
        let mut passes = Vec::new();
        let found = live_mod_respawn_stand_up_position(
            &anchor,
            DimId::Nether,
            HorizontalFacing::North,
            180.0,
            false,
            |step| {
                passes.push(step.safety);
                if step.safety == StandUpSafety::AllowDangerous {
                    Some((1, 2, 3))
                } else {
                    None
                }
            },
        );
        assert_eq!(found, Some(point(DimId::Nether, (1, 2, 3), 180.0)));
        assert_eq!(passes.len(), 26, "twenty-five safe probes, then one more");
        assert!(passes[..25]
            .iter()
            .all(|safety| *safety == StandUpSafety::SafeOnly));
        assert_eq!(passes[25], StandUpSafety::AllowDangerous);
        // A bed answers its first safe candidate, so no dangerous probe runs and
        // the dimension and yaw carry through.
        let bed = RespawnBlockRole::bed();
        let mut probes = 0usize;
        let bed_point = live_mod_respawn_stand_up_position(
            &bed,
            DimId::Overworld,
            HorizontalFacing::East,
            0.0,
            false,
            |step| {
                probes += 1;
                assert_eq!(step.safety, StandUpSafety::SafeOnly);
                Some((step.offset.dx, step.offset.dy, step.offset.dz))
            },
        )
        .unwrap();
        assert_eq!(probes, 1);
        assert_eq!(bed_point.dim, DimId::Overworld);
        assert_eq!(bed_point.yaw, 0.0);
        // Nowhere to stand is None, not a panic and not a fallback point.
        assert_eq!(
            live_mod_respawn_stand_up_position(
                &anchor,
                DimId::Nether,
                HorizontalFacing::South,
                0.0,
                false,
                |_| None,
            ),
            None
        );
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn respawn_point_hooks_keep_deny_and_replace_in_priority_order() {
        let _guard = world_guard();
        let _scope = respawn_scope();
        let stone = name_to_state("stone").unwrap();
        let block = ModRespawnBlock {
            state: stone,
            id: "minecraft:stone",
            tags: &[],
        };
        let derived = point(DimId::Overworld, (4, 64, 4), 0.0);
        let replaced = point(DimId::Overworld, (9, 65, 9), 45.0);
        let dispatch = || live_mod_dispatch_respawn_point(DimId::Overworld, block, derived, 7);
        // The replace hook is registered first, so registration order cannot be
        // what decides the answer.
        assert!(register_mod_respawn_point_hook(
            VANILLA_PRIORITY + 1,
            ModRespawnPointHook {
                target: ModHookSelector::Any,
                hook_id: "mymod:after_vanilla".into(),
                verdict: ModRespawnPointVerdict::Replace(replaced),
            }
        ));
        assert!(register_mod_respawn_point_hook(
            VANILLA_PRIORITY - 1,
            ModRespawnPointHook {
                target: ModHookSelector::Any,
                hook_id: "mymod:before_vanilla".into(),
                verdict: ModRespawnPointVerdict::Keep,
            }
        ));
        assert!(MOD_LIFECYCLE_SEAMS.is_armed(ExtSeam::RespawnPoint));
        assert_eq!(dispatch(), Some(replaced));
        assert_eq!(mod_respawn_hook_fires("mymod:before_vanilla"), 1);
        assert_eq!(mod_respawn_hook_fires("mymod:after_vanilla"), 1);
        assert_eq!(mod_respawn_last_point(), Some(replaced));
        // A refusal above Vanilla wins over the replacement below it.
        assert!(register_mod_respawn_point_hook(
            VANILLA_PRIORITY + 2,
            ModRespawnPointHook {
                target: ModHookSelector::Any,
                hook_id: "mymod:deny".into(),
                verdict: ModRespawnPointVerdict::Deny,
            }
        ));
        assert_eq!(dispatch(), None);
        assert_eq!(mod_respawn_last_point(), None);
        // A selector that names another block never sees this one, and an item
        // selector is refused outright by a block-keyed seam.
        clear_mod_respawn_hooks();
        assert!(register_mod_respawn_point_hook(
            VANILLA_PRIORITY,
            ModRespawnPointHook {
                target: ModHookSelector::Block("minecraft:dirt".into()),
                hook_id: "mymod:dirt_only".into(),
                verdict: ModRespawnPointVerdict::Deny,
            }
        ));
        assert_eq!(dispatch(), Some(derived));
        assert_eq!(mod_respawn_hook_fires("mymod:dirt_only"), 0);
        assert!(!register_mod_respawn_point_hook(
            VANILLA_PRIORITY,
            ModRespawnPointHook {
                target: ModHookSelector::Item("minecraft:stone".into()),
                hook_id: "mymod:wrong_vocabulary".into(),
                verdict: ModRespawnPointVerdict::Deny,
            }
        ));
        assert_eq!(mod_respawn_registration_counts(), (0, 0, 1, 0));
        assert_eq!(
            mod_respawn_last_dispatch(),
            Some(LiveModHookContext {
                dim: DimId::Overworld,
                pos: derived.pos,
                block_state: stone,
                held_item: 0,
                hand: 0,
                player_eid: 7,
            })
        );
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn the_composed_entry_point_runs_the_role_search_then_the_point_hook() {
        let _guard = world_guard();
        let _scope = respawn_scope();
        let stone = name_to_state("stone").unwrap();
        let block = ModRespawnBlock {
            state: stone,
            id: "minecraft:stone",
            tags: &[],
        };
        assert!(register_mod_respawn_block_role(role_rule(
            "minecraft:stone",
            RespawnBlockRole::respawn_anchor(),
            VANILLA_PRIORITY,
        )));
        let found = live_mod_resolve_respawn_point(
            DimId::Nether,
            block,
            HorizontalFacing::West,
            90.0,
            false,
            5,
            |step| {
                if step.safety == StandUpSafety::AllowDangerous {
                    Some((2, 70, 2))
                } else {
                    None
                }
            },
        );
        assert_eq!(found, Some(point(DimId::Nether, (2, 70, 2), 90.0)));
        assert_eq!(
            mod_respawn_last_point(),
            Some(point(DimId::Nether, (2, 70, 2), 90.0))
        );
        // A hook below Vanilla refuses the point the search found, so the caller
        // falls back to the world spawn.
        assert!(register_mod_respawn_point_hook(
            VANILLA_PRIORITY - 1,
            ModRespawnPointHook {
                target: ModHookSelector::Any,
                hook_id: "mymod:refuse".into(),
                verdict: ModRespawnPointVerdict::Deny,
            }
        ));
        assert_eq!(
            live_mod_resolve_respawn_point(
                DimId::Nether,
                block,
                HorizontalFacing::West,
                90.0,
                false,
                5,
                |_| Some((3, 71, 3)),
            ),
            None
        );
        assert_eq!(mod_respawn_hook_fires("mymod:refuse"), 1);
        assert_eq!(mod_respawn_last_point(), None);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn respawn_hooks_observe_move_and_a_reload_parks_every_seam() {
        let _guard = world_guard();
        let _scope = respawn_scope();
        let stone = name_to_state("stone").unwrap();
        let block = ModRespawnBlock {
            state: stone,
            id: "minecraft:stone",
            tags: &[],
        };
        let resolved = point(DimId::End, (0, 50, 0), 10.0);
        assert_eq!(
            live_mod_dispatch_respawn(DimId::End, block, resolved, 7),
            resolved
        );
        assert!(register_mod_respawn_hook(
            VANILLA_PRIORITY,
            ModRespawnHook {
                target: ModHookSelector::Any,
                hook_id: "mymod:observe".into(),
                verdict: ModRespawnVerdict::Keep,
            }
        ));
        assert!(MOD_LIFECYCLE_SEAMS.is_armed(ExtSeam::Respawn));
        assert!(
            !MOD_LIFECYCLE_SEAMS.is_armed(ExtSeam::RespawnPoint),
            "a respawn hook does not arm the point seam"
        );
        assert_eq!(
            live_mod_dispatch_respawn(DimId::End, block, resolved, 7),
            resolved
        );
        assert_eq!(mod_respawn_hook_fires("mymod:observe"), 1);
        assert_eq!(mod_respawn_last_respawn(), Some(resolved));
        // A later hook moves the landing and keeps the caller's dimension.
        assert!(register_mod_respawn_hook(
            VANILLA_PRIORITY + 1,
            ModRespawnHook {
                target: ModHookSelector::Any,
                hook_id: "mymod:move".into(),
                verdict: ModRespawnVerdict::Move {
                    x: 1,
                    y: 51,
                    z: 2,
                    yaw: 30.0,
                },
            }
        ));
        let moved = live_mod_dispatch_respawn(DimId::End, block, resolved, 7);
        assert_eq!(moved, point(DimId::End, (1, 51, 2), 30.0));
        assert_eq!(mod_respawn_last_respawn(), Some(moved));
        assert_eq!(
            mod_respawn_last_dispatch(),
            Some(LiveModHookContext {
                dim: DimId::End,
                pos: resolved.pos,
                block_state: stone,
                held_item: 0,
                hand: 0,
                player_eid: 7,
            })
        );
        // A reload drops every row, every hook and the ledger, and parks both
        // seams, so the vanilla path is back to one load.
        clear_mod_respawn_hooks();
        assert!(!MOD_LIFECYCLE_SEAMS.is_armed(ExtSeam::RespawnPoint));
        assert!(!MOD_LIFECYCLE_SEAMS.is_armed(ExtSeam::Respawn));
        assert_eq!(mod_respawn_hook_fires("mymod:observe"), 0);
        assert_eq!(mod_respawn_hook_fires("mymod:move"), 0);
        assert_eq!(mod_respawn_last_dispatch(), None);
        assert_eq!(mod_respawn_last_respawn(), None);
        assert_eq!(
            live_mod_dispatch_respawn(DimId::End, block, resolved, 7),
            resolved
        );
    }
}

/// Registry roster, census wire and mod load order: the three contracts the
/// NeoForge bridge shares with `net.megu.neoforge.RegistryRoster`,
/// `Bootstrap.registrationCensusEncoded()` and the dependency admission graph.
#[cfg(all(test, feature = "mod-suite"))]
mod live_mod_registry_and_load_order_tests {
    use super::*;
    use mod_adapter_core::ecosystem_compat::{ModDependency, ModLoaderKind, PlannedMod};

    fn planned(mod_id: &str, jar_name: &str, dependencies: Vec<ModDependency>) -> PlannedMod {
        PlannedMod {
            jar_name: jar_name.to_string(),
            mod_id: mod_id.to_string(),
            declared_mod_ids: vec![mod_id.to_string()],
            embedded_mod_ids: Vec::new(),
            loader: ModLoaderKind::NeoForge,
            version: "1.0.0".to_string(),
            environment: ModEnvironment::Both,
            declared_mc_range: None,
            mixin_configs: Vec::new(),
            entrypoints: Vec::new(),
            dependencies,
            nested_candidates: Vec::new(),
            loader_manifests: Vec::new(),
        }
    }

    fn edge(
        target: &str,
        ordering: ModDependencyOrdering,
        required: bool,
    ) -> ModDependency {
        let mut dependency = ModDependency::new(target, None, required);
        dependency.ordering = ordering;
        dependency
    }

    fn client_edge(target: &str, ordering: ModDependencyOrdering) -> ModDependency {
        let mut dependency = edge(target, ordering, false);
        dependency.side = ModEnvironment::Client;
        dependency
    }

    /// The roster services every registry the NeoForge adapter closes, exactly
    /// once each, in an order that respects vanilla's two registration
    /// dependencies.
    #[cfg(feature = "neoforge-events")]
    #[test]
    fn live_mod_bridge_registration_roster_covers_every_serviced_registry() {
        let keys: BTreeSet<&str> = LIVE_MOD_REGISTRATION_ROSTER
            .iter()
            .map(|registry| registry.key)
            .collect();
        assert_eq!(
            keys.len(),
            LIVE_MOD_REGISTRATION_ROSTER.len(),
            "roster repeats a registry"
        );
        assert_eq!(keys.len(), 14);
        for expected in [
            "minecraft:block",
            "minecraft:item",
            "minecraft:block_entity_type",
            "minecraft:entity_type",
            "minecraft:fluid",
            "minecraft:menu",
            "minecraft:sound_event",
            "minecraft:particle_type",
            "minecraft:recipe_type",
            "minecraft:recipe_serializer",
            "minecraft:creative_mode_tab",
            "minecraft:data_component_type",
            "minecraft:mob_effect",
            "minecraft:potion",
        ] {
            assert!(keys.contains(expected), "roster lost {expected}");
        }
        // Only the two Megu owns an id space for are S2-numbered.
        let numbered: Vec<&str> = LIVE_MOD_REGISTRATION_ROSTER
            .iter()
            .filter(|registry| registry.id_space)
            .map(|registry| registry.key)
            .collect();
        assert_eq!(numbered, ["minecraft:block", "minecraft:item"]);
        // Vanilla bootstrap dependencies, not preference: an item factory
        // resolves its deferred block, and a potion references its effects.
        let position = |key: &str| {
            LIVE_MOD_REGISTRATION_ROSTER
                .iter()
                .position(|registry| registry.key == key)
                .unwrap_or_else(|| panic!("{key} is not serviced"))
        };
        assert!(position("minecraft:block") < position("minecraft:item"));
        assert!(position("minecraft:block") < position("minecraft:block_entity_type"));
        assert!(position("minecraft:mob_effect") < position("minecraft:potion"));
    }

    /// `(registry, name)` pairs distributed over the roster's own posting order.
    /// A fixture built from this can never name a registry the producer does
    /// not service, so a census test cannot pass on a roster the adapter lacks.
    #[cfg(feature = "neoforge-events")]
    fn census_sections(names: &[(&str, &str)]) -> Vec<(&'static str, Vec<String>)> {
        LIVE_MOD_REGISTRATION_ROSTER
            .iter()
            .map(|registry| {
                (
                    registry.key,
                    names
                        .iter()
                        .filter(|(key, _)| *key == registry.key)
                        .map(|(_, name)| (*name).to_string())
                        .collect(),
                )
            })
            .collect()
    }

    /// Render an SR1 census exactly as `Bootstrap.freezeRegistries` freezes it:
    /// one `R` record per serviced registry in the roster's posting order, each
    /// immediately followed by that registry's own `E` records, then `end`.
    ///
    /// The producer interleaves the two record kinds because it closes one
    /// registry before opening the next; the decoder therefore reads an `E`
    /// record against the registry that is open on that line. A fixture that
    /// grouped every `R` ahead of the entries would describe a wire no adapter
    /// emits, and would fail the decoder's open-registry check instead of
    /// exercising the round trip.
    #[cfg(feature = "neoforge-events")]
    fn census_wire(sections: &[(&'static str, Vec<String>)]) -> String {
        let mut wire = String::from("SR1\n");
        for (registry, names) in sections {
            wire.push_str(&format!("R\t{registry}\n"));
            for name in names {
                wire.push_str(&format!("E\t{registry}\t{name}\n"));
            }
        }
        wire.push_str("end");
        wire
    }

    /// The SR1 census decodes into the adapter's posting order and rejects every
    /// shape a divergent adapter could publish.
    #[cfg(feature = "neoforge-events")]
    #[test]
    fn live_mod_bridge_registration_census_round_trips_and_fails_closed() {
        let sections = census_sections(&[
            ("minecraft:block", "first:stone"),
            ("minecraft:block", "first:zeta"),
            ("minecraft:sound_event", "first:ping"),
        ]);
        let wire = census_wire(&sections);
        let census = live_mod_registration_census_from_wire(&wire).expect("census rejected");
        assert_eq!(census.registry_count(), LIVE_MOD_REGISTRATION_ROSTER.len());
        assert_eq!(census.entry_count(), 3);
        assert_eq!(
            census.entries_for("minecraft:block").to_vec(),
            vec!["first:stone".to_string(), "first:zeta".to_string()]
        );
        assert_eq!(
            census.entries_for("minecraft:sound_event").to_vec(),
            vec!["first:ping".to_string()]
        );
        assert!(census.entries_for("minecraft:potion").is_empty());
        // An empty but complete census is the zero-mod boot: every registry
        // opens and closes with nothing registered under it.
        let empty = live_mod_registration_census_from_wire(&census_wire(&census_sections(&[])))
            .expect("empty census rejected");
        assert_eq!(empty.entry_count(), 0);

        let mut reordered = sections.clone();
        reordered.swap(0, 1);
        let mut partial = sections.clone();
        partial.retain(|(registry, _)| *registry != "minecraft:potion");
        let mut unknown = sections.clone();
        unknown.last_mut().expect("roster ends with a registry").0 = "minecraft:jukebox_song";
        let unsorted = census_wire(&census_sections(&[
            ("minecraft:block", "first:zeta"),
            ("minecraft:block", "first:stone"),
            ("minecraft:sound_event", "first:ping"),
        ]));
        let vanilla_name = wire.replacen("first:stone", "minecraft:stone", 1);
        // An `E` record posted after the last registry closed names a registry
        // that is not open at that line, which is what a reordered or
        // prematurely-posted adapter registration looks like.
        let detached = wire.replacen("end", "E\tminecraft:block\tfirst:late\nend", 1);
        // A census whose records simply stop: no `end` terminator, so the
        // decoder has no proof the adapter finished posting and cannot tell a
        // truncated roster from a complete one.
        let unterminated = wire
            .strip_suffix("end")
            .expect("census wire ends with the terminator")
            .trim_end_matches('\n')
            .to_string();
        for (label, malformed, expected) in [
            ("header", wire.replacen("SR1", "S2", 1), "invalid SR1"),
            (
                "reordered",
                census_wire(&reordered),
                "out of canonical order",
            ),
            ("partial", census_wire(&partial), "closed 13 of 14"),
            ("unknown", census_wire(&unknown), "out of canonical order"),
            ("unsorted", unsorted, "duplicate or out-of-order"),
            (
                "vanilla namespace",
                vanilla_name,
                "invalid dynamic registry name",
            ),
            ("detached", detached, "not open"),
            ("open", unterminated, "missing SR1"),
            ("trailing", format!("{wire}\nextra"), "trailing records"),
        ] {
            let error = live_mod_registration_census_from_wire(&malformed)
                .expect_err(&format!("{label} census accepted"));
            assert!(
                error.contains(expected),
                "{label} census failed with {error:?}, expected {expected:?}"
            );
        }
    }

    /// Load order is dependency-first over `BEFORE` / `AFTER` / solver-`REQUIRED`
    /// edges, ties break on the mod id, and a real cycle keeps a deterministic
    /// tail instead of stalling.
    #[test]
    fn live_mod_bridge_load_order_is_dependency_first_and_tie_broken_by_mod_id() {
        let plan = DualLoaderPlan {
            unified_mods: vec![
                // Jar names sort against the dependency order on purpose: a
                // file name must never decide which mod loads first.
                planned("alpha", "z-alpha.jar", Vec::new()),
                planned(
                    "beta",
                    "a-beta.jar",
                    vec![edge("alpha", ModDependencyOrdering::Before, false)],
                ),
                planned(
                    "gamma",
                    "m-gamma.jar",
                    vec![edge("beta", ModDependencyOrdering::None, true)],
                ),
                planned(
                    "delta",
                    "a-delta.jar",
                    vec![edge("alpha", ModDependencyOrdering::After, false)],
                ),
                // Independent pair: the tie-break is the mod id, not the JAR.
                planned("zulu", "0-zulu.jar", Vec::new()),
                planned("alfa", "9-alfa.jar", Vec::new()),
                // A real cycle: members keep a sorted, deterministic tail.
                planned(
                    "yankee",
                    "c-yankee.jar",
                    vec![edge("xray", ModDependencyOrdering::None, true)],
                ),
                planned(
                    "xray",
                    "d-xray.jar",
                    vec![edge("yankee", ModDependencyOrdering::None, true)],
                ),
            ],
            ..DualLoaderPlan::default()
        };
        assert_eq!(
            live_mod_mod_load_order(&plan),
            [
                "alfa", "delta", "alpha", "beta", "gamma", "zulu", "xray", "yankee"
            ]
            .iter()
            .map(|id| (*id).to_string())
            .collect::<Vec<_>>()
        );
        // An `after` edge is a reverse edge: the declaring mod loads first.
        let reversed = DualLoaderPlan {
            unified_mods: vec![
                planned(
                    "first",
                    "b-first.jar",
                    vec![edge("second", ModDependencyOrdering::After, false)],
                ),
                planned("second", "a-second.jar", Vec::new()),
            ],
            ..DualLoaderPlan::default()
        };
        assert_eq!(
            live_mod_mod_load_order(&reversed),
            ["first".to_string(), "second".to_string()]
        );
        // A client-side edge never orders a dedicated server: the two mods stay
        // independent and the tie-break decides.
        let ignored = DualLoaderPlan {
            unified_mods: vec![
                planned(
                    "client_peer",
                    "a-client.jar",
                    vec![client_edge("server_peer", ModDependencyOrdering::Before)],
                ),
                planned("server_peer", "z-server.jar", Vec::new()),
            ],
            ..DualLoaderPlan::default()
        };
        assert_eq!(
            live_mod_mod_load_order(&ignored),
            ["client_peer".to_string(), "server_peer".to_string()]
        );
        // Adoption rank pairs each row with its load-order slot, so the report
        // follows the dependency order too.
        let positions: BTreeMap<String, usize> = ["alfa", "delta", "alpha", "beta"]
            .iter()
            .enumerate()
            .map(|(index, id)| ((*id).to_string(), index))
            .collect();
        assert_eq!(
            live_mod_adoption_rank(None, "z-unknown.jar", &positions),
            (positions.len(), "z-unknown".to_string())
        );
        assert!(
            live_mod_adoption_rank(None, "alfa.jar", &positions)
                < live_mod_adoption_rank(None, "0-delta.jar", &positions)
        );
    }
}

/// The two Rust->JVM dispatch seams the NeoForge adapter mounts on the tick and
/// in front of the hurt pipeline. Both must be free when no adapter is mounted:
/// a vanilla server pays no JNI crossing and never loses a hit.
#[cfg(all(test, feature = "mod-suite", feature = "neoforge-events"))]
mod live_mod_neoforge_dispatch_seam_tests {
    use super::*;

    /// Owner-thread dispatch can only exist once an adapter is mounted, which
    /// no unit test does; the seam then answers with its documented no-op shape
    /// rather than blocking on a JVM that is not there.
    #[test]
    fn live_mod_bridge_tick_and_damage_seams_defer_to_an_unmounted_adapter() {
        let _guard = crate::world_guard();
        assert!(
            java_compat::NEOFORGE.get().is_none(),
            "another test mounted the NeoForge runtime; this seam test needs it unmounted"
        );
        assert!(!live_mod_dispatch_server_tick(true));
        assert!(!live_mod_dispatch_server_tick(false));
        assert_eq!(live_mod_dispatch_neoforge_living_damage_pre(7.0), Some(7.0));
        assert_eq!(live_mod_entity_damage_pre(7.0), Some(7.0));
        // No adapter means no census: the read answers None instead of
        // inventing a roster or panicking on the absent JVM.
        assert!(live_mod_install_registration_census().is_none());
    }
}

/// The wire relays this bridge now owns end to end: the configuration-phase
/// NeoForge handshake, the play-session magic teardown and the per-tick orbital
/// transition drain. Every test pins both halves of the contract — the wired
/// path executes, and the idle path (default build, vanilla peer, empty queue)
/// costs nothing and emits nothing.
#[cfg(test)]
mod live_wire_relay_tests {
    use super::*;

    /// A default build registers no mod channels of its own, so the
    /// configuration-phase payload table is empty here and the frozen-registry
    /// trio declared by `play_protocol_session.rs` is the whole negotiation
    /// surface.
    #[cfg(not(feature = "mod-suite"))]
    #[test]
    fn default_build_registers_no_mod_payload_channels() {
        assert!(live_mod_loader_payload_registrations().is_empty());
        // The teardown and drain relays are paired no-ops in the same way.
        assert!(!live_mod_magic_forget_player([0x11; 16]));
        live_mod_orbital_step();
    }

    /// The play-session teardown relay removes the caster state exactly once,
    /// including for a UUID that never cast.
    #[cfg(feature = "mod-suite")]
    #[test]
    fn magic_forget_player_drops_registered_state_once() {
        let _guard = crate::world_guard();
        let uuid = [0x5a; 16];
        *live_magic_state().lock().unwrap_or_else(|e| e.into_inner()) = LiveMagicState::default();
        live_mod_magic_set_attributes(uuid, lmb_magic::MagicAttributes::default())
            .expect("a caster entry is created on demand");

        assert!(live_mod_magic_forget_player(uuid));
        assert!(
            !live_mod_magic_forget_player(uuid),
            "disconnect cleanup is idempotent for a UUID that holds nothing"
        );
        assert!(live_magic_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .players
            .is_empty());
    }

    /// A fired orbital transition is drained by the tick relay: the queue is
    /// empty afterwards, so fired crossings can never accumulate in memory.
    #[cfg(feature = "create-offload")]
    #[test]
    fn orbital_step_drains_fired_transitions() {
        use create_adapter::addon_profile::{createaeronautics_profile, create_registry_with_addons};
        use create_adapter::aeronautics::RigidBodySubWorld;
        use create_adapter::blockstates::DEFAULT_BASE_STATE_ID;
        use create_adapter::orbital::{OrbitalTransitionRule, OrbitalTrigger};

        let _guard = crate::world_guard();
        // The rule table has no unregister and lives in the process-wide
        // offload bridge, so this test flies a ship in a slot no other test
        // names: its own rule can then never fire another test's ship, and no
        // Overworld rule can fire this one.
        let test_dim = DimId::from_raw(0x7ff0_0001);
        let addon = createaeronautics_profile();
        let registry =
            create_registry_with_addons(DEFAULT_BASE_STATE_ID, std::slice::from_ref(&addon))
                .expect("the aeronautics addon registers");
        let canonical = |id: &str| {
            registry
                .encode_canonical(registry.default_state(id).expect("a declared block"))
                .expect("a canonical name")
                .to_string()
        };
        let hull = [
            ([0, 0, 0], canonical("createaeronautics:airship_assembler")),
            ([0, 1, 0], canonical("createaeronautics:balloon_envelope")),
        ]
        .into_iter()
        .collect::<BTreeMap<[i32; 3], String>>();
        let ship = RigidBodySubWorld::assemble(
            0x0b17,
            test_dim.raw(),
            hull,
            &registry,
            Some(&addon),
            100.0,
        )
        .expect("a two-block hull assembles");

        let fired = {
            let mut bridge = mod_offload_bridge()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            bridge.offload.register_orbital_rule(OrbitalTransitionRule::new(
                "test-relay",
                test_dim.raw(),
                OrbitalTrigger::AscendCeiling { ceiling_y: -1000.0 },
                DimId::End.raw(),
            ));
            bridge
                .offload
                .register_orbital_ship(ship)
                .expect("the ship registers once");
            // `step_orbital_ships_at` queues every fired crossing for the wire
            // layer; the relay under test is that consumer.
            bridge.offload.step_orbital_ships(0.05).len()
        };
        assert_eq!(fired, 1, "the rule fires on the first stepped tick");

        live_mod_orbital_step();
        assert!(
            live_take_orbital_transitions().is_empty(),
            "the tick relay drains the crossings the router queued"
        );
        live_mod_orbital_step();
        assert!(
            live_take_orbital_transitions().is_empty(),
            "an idle tick drains nothing and leaves the queue empty"
        );
        mod_offload_bridge()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .offload
            .unregister_orbital_ship(0x0b17);
    }
}

#[cfg(test)]
mod w22_mod_s2_s4_bridge_tests {
    use super::*;

    #[test]
    fn zero_mod_unified_dispatch_fast_paths_are_noop() {
        let _guard = crate::world_guard();
        live_mod_dispatch_server_tick_pre(42);
        live_mod_dispatch_server_tick_post(42);
        assert_eq!(
            live_mod_dispatch_living_damage_pre(DimId::Overworld, 7, "player_attack", 6.5),
            Some(6.5)
        );
        assert!(!live_mod_dispatch_custom_payload(
            7,
            "example:sync",
            b"hello"
        ));
        assert!(live_mod_config_registry_sync_packets().is_empty());
        assert!(!live_mod_dispatch_server_chat(7, "hello"));
        assert_eq!(
            live_mod_dispatch_block_break_pre(DimId::Overworld, 0, 64, 0, 1, 0, 7),
            LIVE_HOOK_PASS
        );
        assert_eq!(
            live_mod_dispatch_block_place_pre(DimId::Overworld, 0, 64, 0, 1, 0, 7),
            LIVE_HOOK_PASS
        );
    }

    #[cfg(feature = "neoforge-events")]
    #[test]
    fn neoforge_zero_mod_atomic_probes_and_registry_encoder() {
        let _guard = crate::world_guard();
        assert!(!java_compat::has_callbacks());
        assert!(!java_compat::has_registry_entries());
        let empty = match landing_types::ModRegistrySnapshot::from_wire("S2\nend") {
            Ok(snap) => snap,
            Err(err) => panic!("empty snapshot wire must parse: {err}"),
        };
        let empty_packets = match java_compat::encode_config_registry_sync_packets(&empty) {
            Ok(packets) => packets,
            Err(err) => panic!("empty snapshot encode must succeed: {err}"),
        };
        assert!(empty_packets.is_empty());

        let populated = match landing_types::ModRegistrySnapshot::from_wire(
            "S2\nminecraft:block\t26684\tw22:custom_ore\nminecraft:item\t1333\tw22:custom_ingot\nend",
        ) {
            Ok(snap) => snap,
            Err(err) => panic!("populated snapshot wire must parse: {err}"),
        };
        let packets = match java_compat::encode_config_registry_sync_packets(&populated) {
            Ok(packets) => packets,
            Err(err) => panic!("populated snapshot encode must succeed: {err}"),
        };
        assert_eq!(packets.len(), 2);
        assert_eq!(packets[0][0], 0x07);
        assert_eq!(packets[1][0], 0x07);
    }
}
