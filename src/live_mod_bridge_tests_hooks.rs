// SPDX-License-Identifier: LGPL-3.0-or-later

/// The universal entity-interaction registry: the idle gate, the bounded
/// capacities, tag members declared by a mod, selector/tool matching, and the
/// `Pass`/`Consume`/`Cancel`/`ModifyDamage` answers the loader callbacks
/// produce.
#[cfg(test)]
mod live_mod_entity_interact_tests {
    use super::*;
    use crate::animal_interaction_tests::{held_client, test_mob};

    /// Restores the process-wide registry, so one test's rules can never reach
    /// another test's vanilla path.
    struct RegistryScope;

    impl std::ops::Drop for RegistryScope {
        fn drop(&mut self) {
            clear_mod_entity_interact_registry();
        }
    }

    fn registry_scope() -> RegistryScope {
        clear_mod_entity_interact_registry();
        RegistryScope
    }

    fn custom_event(hook_id: &str) -> ModEntityInteractOutcome {
        ModEntityInteractOutcome::CustomEvent {
            hook_id: hook_id.to_string(),
            consume_item: false,
        }
    }

    fn spawn_test_mob(eid: i32, name: &str) -> Arc<Mob> {
        let mob = test_mob(eid, name_to_etype(name).unwrap(), DimId::Overworld);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Arc::clone(&mob));
        mob
    }

    fn forget_mobs(eids: &[i32]) {
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|mob| !eids.contains(&mob.eid));
    }

    #[test]
    fn idle_gate_is_zero_without_rules_and_follows_the_registration_lifecycle() {
        let _guard = world_guard();
        let _scope = registry_scope();
        assert_eq!(
            mod_entity_interact_pending(),
            0,
            "no registration: the vanilla path is one relaxed load away from returning"
        );
        let rule = ModEntityInteractRule {
            target: ModEntitySelector::Entity("minecraft:sheep".into()),
            tool: ModToolMatcher::ShearTool,
            outcome: custom_event("mymod:on_shear"),
        };
        assert!(register_mod_entity_interact_rule(rule.clone()));
        assert_eq!(mod_entity_interact_pending() & 0xFFFF_FFFF, 1, "rules in the low word");
        assert_eq!(mod_entity_interact_pending() >> 32, 0, "no hook yet");
        assert!(register_mod_entity_interact_interceptor(
            ModEntityInteractInterceptor {
                target: ModEntitySelector::Entity("minecraft:cow".into()),
                hook_id: "mymod:on_interact".into(),
                verdict: ModInteractVerdict::Pass,
            }
        ));
        assert_eq!(mod_entity_interact_pending() >> 32, 1, "hooks in the high word");
        assert!(register_mod_entity_attack_hook(ModEntityAttackHook {
            target: ModEntitySelector::Entity("minecraft:cow".into()),
            hook_id: "mymod:on_attack".into(),
            verdict: ModAttackVerdict::ModifyDamage(0.5),
        }));
        assert_eq!(mod_entity_interact_pending() >> 32, 2);
        // Unregistering one rule republishes the gate, and clearing everything
        // returns the server to the zero-cost path.
        assert!(unregister_mod_entity_interact_rule(&rule));
        assert!(!unregister_mod_entity_interact_rule(&rule), "already gone");
        assert_eq!(mod_entity_interact_pending() & 0xFFFF_FFFF, 0);
        clear_mod_entity_interact_registry();
        assert_eq!(mod_entity_interact_pending(), 0);
    }

    #[test]
    fn every_registry_family_stops_at_its_declared_bound() {
        let _guard = world_guard();
        let _scope = registry_scope();
        for index in 0..MAX_MOD_ENTITY_INTERACT_RULES {
            assert!(
                register_mod_entity_interact_rule(ModEntityInteractRule {
                    target: ModEntitySelector::Entity(format!("mymod:mob_{index}")),
                    tool: ModToolMatcher::Any,
                    outcome: custom_event("mymod:any"),
                }),
                "rule {index} fits"
            );
        }
        assert!(
            !register_mod_entity_interact_rule(ModEntityInteractRule {
                target: ModEntitySelector::Entity("mymod:mob_overflow".into()),
                tool: ModToolMatcher::Any,
                outcome: custom_event("mymod:any"),
            }),
            "the rule bound holds"
        );
        for index in 0..MAX_MOD_ENTITY_HOOKS {
            assert!(register_mod_entity_interact_interceptor(
                ModEntityInteractInterceptor {
                    target: ModEntitySelector::Entity(format!("mymod:hook_{index}")),
                    hook_id: "mymod:interact".into(),
                    verdict: ModInteractVerdict::Pass,
                }
            ));
        }
        assert!(
            !register_mod_entity_attack_hook(ModEntityAttackHook {
                target: ModEntitySelector::Entity("mymod:hook_overflow".into()),
                hook_id: "mymod:attack".into(),
                verdict: ModAttackVerdict::Pass,
            }),
            "interceptors and attack hooks share one bound"
        );
        let members: Vec<String> = (0..=MAX_MOD_ENTITY_TAG_MEMBERS)
            .map(|index| format!("mymod:entity_{index}"))
            .collect();
        let borrowed: Vec<&str> = members.iter().map(String::as_str).collect();
        assert_eq!(
            register_mod_entity_tag_members("c:huge", &borrowed),
            MAX_MOD_ENTITY_TAG_MEMBERS,
            "the tag member table is bounded"
        );
    }

    #[test]
    fn a_mod_declared_entity_tag_reaches_the_live_entity_types() {
        let _guard = world_guard();
        let _scope = registry_scope();
        let sheep = spawn_test_mob(940_001, "sheep");
        let cow = spawn_test_mob(940_002, "cow");
        assert_eq!(
            register_mod_entity_tag_members("#c:shearable", &["minecraft:sheep"]),
            1
        );
        assert!(mod_entity_in_tag(sheep.etype, "#c:shearable"));
        assert!(
            !mod_entity_in_tag(cow.etype, "#c:shearable"),
            "an undeclared type is not a member"
        );
        assert!(mod_entity_selector_matches(
            sheep.etype,
            &ModEntitySelector::Tag("c:shearable".into())
        ));
        // The id form answers bare and namespaced, and never another type.
        assert!(mod_entity_selector_matches(
            sheep.etype,
            &ModEntitySelector::Entity("sheep".into())
        ));
        assert!(mod_entity_selector_matches(
            cow.etype,
            &ModEntitySelector::Entity("minecraft:cow".into())
        ));
        assert!(!mod_entity_selector_matches(
            cow.etype,
            &ModEntitySelector::Entity("minecraft:sheep".into())
        ));
        forget_mobs(&[sheep.eid, cow.eid]);
    }

    #[test]
    fn rule_matching_needs_both_the_entity_and_the_held_tool() {
        let _guard = world_guard();
        let _scope = registry_scope();
        let slot = held_player_menu_slot(0);
        let me = held_client(941_001, slot, name_to_item("flint").unwrap(), 1);
        let sheep = spawn_test_mob(941_002, "sheep");
        assert!(
            !live_mod_match_entity_interact_rule(&me, sheep.eid, slot),
            "nothing is registered"
        );
        // Entity matches, tool does not.
        assert!(register_mod_entity_interact_rule(ModEntityInteractRule {
            target: ModEntitySelector::Entity("minecraft:sheep".into()),
            tool: ModToolMatcher::Item("minecraft:shears".into()),
            outcome: custom_event("mymod:on_shear"),
        }));
        assert!(!live_mod_match_entity_interact_rule(&me, sheep.eid, slot));
        assert_eq!(mod_entity_interact_hook_fires("mymod:on_shear"), 0);
        // Tool matches, entity does not.
        clear_mod_entity_interact_registry();
        assert!(register_mod_entity_interact_rule(ModEntityInteractRule {
            target: ModEntitySelector::Entity("minecraft:cow".into()),
            tool: ModToolMatcher::Any,
            outcome: custom_event("mymod:on_shear"),
        }));
        assert!(!live_mod_match_entity_interact_rule(&me, sheep.eid, slot));
        // Both match: the rule fires and records its dispatch.
        assert!(register_mod_entity_interact_rule(ModEntityInteractRule {
            target: ModEntitySelector::Entity("minecraft:sheep".into()),
            tool: ModToolMatcher::Any,
            outcome: custom_event("mymod:on_shear"),
        }));
        assert!(live_mod_match_entity_interact_rule(&me, sheep.eid, slot));
        assert_eq!(mod_entity_interact_hook_fires("mymod:on_shear"), 1);
        forget_mobs(&[sheep.eid]);
    }

    #[test]
    fn interceptors_answer_pass_consume_cancel_and_attack_hooks_scale_damage() {
        let _guard = world_guard();
        let _scope = registry_scope();
        let sheep = spawn_test_mob(942_001, "sheep");
        assert_eq!(
            live_mod_dispatch_entity_interact_pre(sheep.eid),
            LIVE_ENTITY_INTERACT_PASS
        );
        assert_eq!(
            live_mod_dispatch_entity_attack_pre(sheep.eid),
            LIVE_ENTITY_ATTACK_PASS
        );
        for (verdict, expected) in [
            (ModInteractVerdict::Consume, LIVE_ENTITY_INTERACT_CONSUME),
            (ModInteractVerdict::Cancel, LIVE_ENTITY_INTERACT_CANCEL),
            (ModInteractVerdict::Pass, LIVE_ENTITY_INTERACT_PASS),
        ] {
            clear_mod_entity_interact_registry();
            assert!(register_mod_entity_interact_interceptor(
                ModEntityInteractInterceptor {
                    target: ModEntitySelector::Tag("#c:milkable".into()),
                    hook_id: "mymod:interact".into(),
                    verdict,
                }
            ));
            register_mod_entity_tag_members("c:milkable", &["minecraft:sheep"]);
            assert_eq!(
                live_mod_dispatch_entity_interact_pre(sheep.eid),
                expected,
                "{verdict:?} answers its verdict word through a tag selector"
            );
            assert_eq!(mod_entity_interact_hook_fires("mymod:interact"), 1);
        }
        // Attack hooks: the same selector, the damage answer per verdict.
        clear_mod_entity_interact_registry();
        assert!(register_mod_entity_attack_hook(ModEntityAttackHook {
            target: ModEntitySelector::Entity("minecraft:sheep".into()),
            hook_id: "mymod:attack".into(),
            verdict: ModAttackVerdict::Pass,
        }));
        assert_eq!(live_mod_entity_attack_damage_pre(sheep.etype, 8.0), Some(8.0));
        clear_mod_entity_interact_registry();
        assert!(register_mod_entity_attack_hook(ModEntityAttackHook {
            target: ModEntitySelector::Entity("minecraft:sheep".into()),
            hook_id: "mymod:attack".into(),
            verdict: ModAttackVerdict::ModifyDamage(0.5),
        }));
        assert_eq!(
            live_mod_dispatch_entity_attack_pre(sheep.eid),
            LIVE_ENTITY_ATTACK_PASS,
            "a rescaling hook still leaves the hit alive"
        );
        assert_eq!(live_mod_entity_attack_damage_pre(sheep.etype, 8.0), Some(4.0));
        clear_mod_entity_interact_registry();
        assert!(register_mod_entity_attack_hook(ModEntityAttackHook {
            target: ModEntitySelector::Entity("minecraft:sheep".into()),
            hook_id: "mymod:attack".into(),
            verdict: ModAttackVerdict::Cancel,
        }));
        assert_eq!(
            live_mod_dispatch_entity_attack_pre(sheep.eid),
            LIVE_ENTITY_ATTACK_CANCEL
        );
        assert_eq!(live_mod_entity_attack_damage_pre(sheep.etype, 8.0), None);
        // An unrelated entity keeps vanilla damage.
        assert_eq!(live_mod_entity_attack_damage_pre(name_to_etype("cow").unwrap(), 8.0), Some(8.0));
        forget_mobs(&[sheep.eid]);
    }
}

/// The universal block/item lifecycle registry: the per-seam `ExtGate` idle
/// state, the bounded capacities, the selector vocabulary, the
/// `(priority, registration_index)` order around `VANILLA_PRIORITY`, and the
/// `DataMap<CraftRemainderEntry>` remainder table.
#[cfg(test)]
mod live_mod_block_lifecycle_tests {
    use super::*;
    use megu_core::ext_gate::{ExtSeam, VANILLA_PRIORITY};

    /// The seams this section owns, in the order the dispatch points use them.
    #[cfg(megu_vanilla_data)]
    const LIFECYCLE_SEAMS: [ExtSeam; 5] = [
        ExtSeam::BlockBreak,
        ExtSeam::BlockPlace,
        ExtSeam::BlockUse,
        ExtSeam::ItemUse,
        ExtSeam::RecipeMatch,
    ];

    /// Restores the process-wide registry, so one test's hooks can never reach
    /// another test's vanilla path.
    struct RegistryScope;

    impl std::ops::Drop for RegistryScope {
        fn drop(&mut self) {
            clear_mod_block_lifecycle_hooks();
        }
    }

    fn registry_scope() -> RegistryScope {
        clear_mod_block_lifecycle_hooks();
        RegistryScope
    }

    /// Install a tag row in a legacy tag store, returning the row it replaced so
    /// the test can restore the process-wide store on the way out.
    fn install_tag(
        store: &'static Mutex<HashMap<String, Vec<String>>>,
        tag: &str,
        members: &[&str],
    ) -> Option<Vec<String>> {
        store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(tag.to_string(), members.iter().map(|m| (*m).to_string()).collect())
    }

    fn restore_tag(
        store: &'static Mutex<HashMap<String, Vec<String>>>,
        tag: &str,
        previous: Option<Vec<String>>,
    ) {
        let mut tags = store.lock().unwrap_or_else(|e| e.into_inner());
        match previous {
            Some(members) => {
                tags.insert(tag.to_string(), members);
            }
            None => {
                tags.remove(tag);
            }
        }
    }

    fn break_hook(hook_id: &str, verdict: ModHookVerdict) -> ModBlockBreakHook {
        ModBlockBreakHook {
            target: ModHookSelector::Any,
            hook_id: hook_id.to_string(),
            verdict,
        }
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn idle_gate_is_parked_on_every_lifecycle_seam_and_follows_registration() {
        let _guard = world_guard();
        let _scope = registry_scope();
        let stone = name_to_state("stone").unwrap();
        let snowball = name_to_item("snowball").unwrap();
        for seam in LIFECYCLE_SEAMS {
            assert!(
                !MOD_LIFECYCLE_SEAMS.is_armed(seam),
                "{seam} is parked on an unmodded server"
            );
        }
        // Every dispatch point answers pass and allocates nothing.
        assert_eq!(
            live_mod_dispatch_block_break_pre(DimId::Overworld, 0, 70, 1, stone, 0, 42),
            LIVE_HOOK_PASS
        );
        assert_eq!(
            live_mod_dispatch_block_break_post(DimId::Overworld, 0, 70, 1, stone, 42),
            0
        );
        assert_eq!(
            live_mod_dispatch_block_place_pre(DimId::Overworld, 0, 71, 1, stone, 0, 42),
            LIVE_HOOK_PASS
        );
        assert_eq!(
            live_mod_dispatch_block_use_pre(DimId::Overworld, 0, 70, 1, stone, 0, 0, 42),
            LIVE_HOOK_PASS
        );
        assert_eq!(
            live_mod_dispatch_item_use_pre(DimId::Overworld, snowball, 0, 42),
            LIVE_HOOK_PASS
        );
        assert_eq!(live_mod_crafting_remainder(snowball), None);
        // One registration per family arms exactly its own seam.
        assert!(register_mod_block_break_hook(
            VANILLA_PRIORITY,
            break_hook("mymod:break", ModHookVerdict::Pass)
        ));
        assert!(MOD_LIFECYCLE_SEAMS.is_armed(ExtSeam::BlockBreak));
        assert!(register_mod_block_break_post_hook(
            VANILLA_PRIORITY,
            ModBlockBreakPostHook {
                target: ModHookSelector::Any,
                hook_id: "mymod:after_break".into(),
            }
        ));
        assert!(register_mod_block_place_hook(
            VANILLA_PRIORITY,
            ModBlockPlaceHook {
                target: ModHookSelector::Any,
                hook_id: "mymod:place".into(),
                verdict: ModHookVerdict::Pass,
            }
        ));
        assert!(register_mod_block_use_hook(
            VANILLA_PRIORITY,
            ModBlockUseHook {
                target: ModHookSelector::Any,
                hook_id: "mymod:use".into(),
                verdict: ModHookVerdict::Pass,
            }
        ));
        assert!(register_mod_item_use_hook(
            VANILLA_PRIORITY,
            ModItemUseHook {
                target: ModHookSelector::Any,
                hook_id: "mymod:item_use".into(),
                verdict: ModHookVerdict::Pass,
            }
        ));
        assert!(register_mod_crafting_remainder(ModCraftingRemainderRule {
            target: "minecraft:honey_bottle".into(),
            remainder: "minecraft:glass_bottle".into(),
            priority: VANILLA_PRIORITY,
        }));
        for seam in LIFECYCLE_SEAMS {
            assert!(MOD_LIFECYCLE_SEAMS.is_armed(seam), "{seam} is armed");
        }
        // A reload parks every seam again.
        clear_mod_block_lifecycle_hooks();
        for seam in LIFECYCLE_SEAMS {
            assert!(
                !MOD_LIFECYCLE_SEAMS.is_armed(seam),
                "{seam} parks when the last hook goes away"
            );
        }
    }

    #[test]
    fn every_hook_family_stops_at_its_bound_and_refuses_the_other_vocabulary() {
        let _guard = world_guard();
        let _scope = registry_scope();
        // A block seam cannot answer an item selector, and a refused
        // registration leaves the seam parked.
        assert!(!register_mod_block_break_hook(
            0,
            ModBlockBreakHook {
                target: ModHookSelector::Item("minecraft:stone".into()),
                hook_id: "mymod:wrong".into(),
                verdict: ModHookVerdict::Cancel,
            }
        ));
        assert!(!register_mod_block_use_hook(
            0,
            ModBlockUseHook {
                target: ModHookSelector::Item("minecraft:stone".into()),
                hook_id: "mymod:wrong".into(),
                verdict: ModHookVerdict::Cancel,
            }
        ));
        assert!(!register_mod_item_use_hook(
            0,
            ModItemUseHook {
                target: ModHookSelector::Block("minecraft:stone".into()),
                hook_id: "mymod:wrong".into(),
                verdict: ModHookVerdict::Cancel,
            }
        ));
        assert_eq!(MOD_LIFECYCLE_SEAMS.armed_count(), 0, "nothing armed by a refusal");
        // A remainder row fails closed on a malformed key.
        assert!(!register_mod_crafting_remainder(ModCraftingRemainderRule {
            target: "Not An Id".into(),
            remainder: "minecraft:bucket".into(),
            priority: VANILLA_PRIORITY,
        }));
        assert_eq!(MOD_LIFECYCLE_SEAMS.armed_count(), 0);
        for index in 0..MAX_MOD_BLOCK_LIFECYCLE_HOOKS {
            assert!(
                register_mod_block_break_hook(
                    0,
                    break_hook(&format!("mymod:break_{index}"), ModHookVerdict::Pass)
                ),
                "break hook {index} fits"
            );
        }
        assert!(
            !register_mod_block_break_hook(0, break_hook("mymod:overflow", ModHookVerdict::Pass)),
            "the break family is bounded"
        );
        // Post-break observers are their own family, with their own bound.
        for index in 0..MAX_MOD_BLOCK_LIFECYCLE_HOOKS {
            assert!(register_mod_block_break_post_hook(
                0,
                ModBlockBreakPostHook {
                    target: ModHookSelector::Any,
                    hook_id: format!("mymod:after_{index}"),
                }
            ));
        }
        assert!(!register_mod_block_break_post_hook(
            0,
            ModBlockBreakPostHook {
                target: ModHookSelector::Any,
                hook_id: "mymod:after_overflow".into(),
            }
        ));
        // Place, use and item-use families each keep their own bound.
        for index in 0..MAX_MOD_BLOCK_LIFECYCLE_HOOKS {
            assert!(register_mod_block_place_hook(
                0,
                ModBlockPlaceHook {
                    target: ModHookSelector::Any,
                    hook_id: format!("mymod:place_{index}"),
                    verdict: ModHookVerdict::Pass,
                }
            ));
            assert!(register_mod_block_use_hook(
                0,
                ModBlockUseHook {
                    target: ModHookSelector::Any,
                    hook_id: format!("mymod:use_{index}"),
                    verdict: ModHookVerdict::Pass,
                }
            ));
            assert!(register_mod_item_use_hook(
                0,
                ModItemUseHook {
                    target: ModHookSelector::Any,
                    hook_id: format!("mymod:item_{index}"),
                    verdict: ModHookVerdict::Pass,
                }
            ));
        }
        assert!(!register_mod_block_place_hook(
            0,
            ModBlockPlaceHook {
                target: ModHookSelector::Any,
                hook_id: "mymod:place_overflow".into(),
                verdict: ModHookVerdict::Pass,
            }
        ));
        assert!(!register_mod_block_use_hook(
            0,
            ModBlockUseHook {
                target: ModHookSelector::Any,
                hook_id: "mymod:use_overflow".into(),
                verdict: ModHookVerdict::Pass,
            }
        ));
        assert!(!register_mod_item_use_hook(
            0,
            ModItemUseHook {
                target: ModHookSelector::Any,
                hook_id: "mymod:item_overflow".into(),
                verdict: ModHookVerdict::Pass,
            }
        ));
        clear_mod_block_lifecycle_hooks();
        assert_eq!(MOD_LIFECYCLE_SEAMS.armed_count(), 0);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn selector_vocabulary_matches_blocks_items_tags_and_namespaces() {
        let _guard = world_guard();
        let stone = name_to_state("stone").unwrap();
        let dirt = name_to_state("dirt").unwrap();
        let snowball = name_to_item("snowball").unwrap();
        let apple = name_to_item("apple").unwrap();
        assert!(mod_block_selector_matches(stone, &ModHookSelector::Any));
        assert!(mod_block_selector_matches(
            stone,
            &ModHookSelector::Block("minecraft:stone".into())
        ));
        assert!(mod_block_selector_matches(
            stone,
            &ModHookSelector::Block("stone".into())
        ));
        assert!(!mod_block_selector_matches(
            dirt,
            &ModHookSelector::Block("minecraft:stone".into())
        ));
        // A datapack tag row reaches its members through the mirrored store.
        let previous = install_tag(block_tags(), "mymod:bundle", &["stone"]);
        assert!(mod_block_selector_matches(
            stone,
            &ModHookSelector::Tag("#mymod:bundle".into())
        ));
        assert!(!mod_block_selector_matches(
            dirt,
            &ModHookSelector::Tag("#mymod:bundle".into())
        ));
        restore_tag(block_tags(), "mymod:bundle", previous);
        // Items answer by id, by tag and by namespace; the default namespace of
        // an unqualified vanilla name is `minecraft`.
        assert!(mod_item_selector_matches(snowball, &ModHookSelector::Any));
        assert!(mod_item_selector_matches(
            snowball,
            &ModHookSelector::Item("minecraft:snowball".into())
        ));
        assert!(mod_item_selector_matches(
            snowball,
            &ModHookSelector::Item("snowball".into())
        ));
        assert!(!mod_item_selector_matches(
            apple,
            &ModHookSelector::Item("minecraft:snowball".into())
        ));
        assert!(mod_item_selector_matches(
            snowball,
            &ModHookSelector::Namespace("minecraft".into())
        ));
        assert!(!mod_item_selector_matches(
            snowball,
            &ModHookSelector::Namespace("mymod".into())
        ));
        let previous = install_tag(item_tags(), "mymod:throwables", &["snowball"]);
        assert!(mod_item_selector_matches(
            snowball,
            &ModHookSelector::Tag("#mymod:throwables".into())
        ));
        assert!(!mod_item_selector_matches(
            apple,
            &ModHookSelector::Tag("#mymod:throwables".into())
        ));
        restore_tag(item_tags(), "mymod:throwables", previous);
        // An empty hand and a zero item id match nothing but `Any`.
        assert!(!mod_item_selector_matches(
            0,
            &ModHookSelector::Item("minecraft:snowball".into())
        ));
        assert!(!mod_item_selector_matches(
            0,
            &ModHookSelector::Tag("#mymod:throwables".into())
        ));
        // The wrong vocabulary for the seam never matches.
        assert!(!mod_block_selector_matches(
            stone,
            &ModHookSelector::Item("minecraft:stone".into())
        ));
        assert!(!mod_item_selector_matches(
            snowball,
            &ModHookSelector::Block("minecraft:snowball".into())
        ));
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn priority_orders_below_vanilla_first_whatever_the_load_order() {
        let _guard = world_guard();
        let _scope = registry_scope();
        let stone = name_to_state("stone").unwrap();
        let dispatch = || {
            live_mod_dispatch_block_break_pre(DimId::Overworld, 0, 70, 1, stone, 0, 42)
        };
        // The after-Vanilla hook is registered first, so registration order
        // cannot be what puts the before-Vanilla hook in front.
        assert!(register_mod_block_break_hook(
            VANILLA_PRIORITY + 1,
            break_hook("mymod:after_vanilla", ModHookVerdict::Pass)
        ));
        assert!(register_mod_block_break_hook(
            VANILLA_PRIORITY - 1,
            break_hook("mymod:before_vanilla", ModHookVerdict::Cancel)
        ));
        assert_eq!(dispatch(), LIVE_HOOK_CANCEL);
        assert_eq!(mod_block_lifecycle_hook_fires("mymod:before_vanilla"), 1);
        assert_eq!(
            mod_block_lifecycle_hook_fires("mymod:after_vanilla"),
            0,
            "a hook after Vanilla only sees a break nobody refused"
        );
        // Equal priorities fall back to registration order.
        clear_mod_block_lifecycle_hooks();
        assert!(register_mod_block_break_hook(
            VANILLA_PRIORITY,
            break_hook("mymod:first", ModHookVerdict::Cancel)
        ));
        assert!(register_mod_block_break_hook(
            VANILLA_PRIORITY,
            break_hook("mymod:second", ModHookVerdict::Pass)
        ));
        assert_eq!(dispatch(), LIVE_HOOK_CANCEL);
        assert_eq!(mod_block_lifecycle_hook_fires("mymod:first"), 1);
        assert_eq!(mod_block_lifecycle_hook_fires("mymod:second"), 0);
        // The same order answers the place seam, which shares the vocabulary.
        clear_mod_block_lifecycle_hooks();
        assert!(register_mod_block_place_hook(
            VANILLA_PRIORITY + 100,
            ModBlockPlaceHook {
                target: ModHookSelector::Any,
                hook_id: "mymod:place_after".into(),
                verdict: ModHookVerdict::Pass,
            }
        ));
        assert!(register_mod_block_place_hook(
            VANILLA_PRIORITY - 100,
            ModBlockPlaceHook {
                target: ModHookSelector::Any,
                hook_id: "mymod:place_before".into(),
                verdict: ModHookVerdict::Cancel,
            }
        ));
        assert_eq!(
            live_mod_dispatch_block_place_pre(DimId::Overworld, 0, 71, 1, stone, 0, 42),
            LIVE_HOOK_CANCEL
        );
        assert_eq!(mod_block_lifecycle_hook_fires("mymod:place_before"), 1);
        clear_mod_block_lifecycle_hooks();
    }

    #[test]
    fn crafting_remainder_table_resolves_by_item_by_tag_and_by_self() {
        let _guard = world_guard();
        let _scope = registry_scope();
        let bucket = name_to_item("bucket").unwrap();
        let glass_bottle = name_to_item("glass_bottle").unwrap();
        let water = name_to_item("water_bucket").unwrap();
        let honey = name_to_item("honey_bottle").unwrap();
        let dragon = name_to_item("dragon_breath").unwrap();
        assert_eq!(
            live_mod_crafting_remainder(water),
            None,
            "nothing registered: one relaxed load answers None"
        );
        assert!(register_mod_crafting_remainder(ModCraftingRemainderRule {
            target: "minecraft:water_bucket".into(),
            remainder: "minecraft:bucket".into(),
            priority: VANILLA_PRIORITY,
        }));
        assert_eq!(
            live_mod_crafting_remainder(water),
            Some(LiveCraftRemainder::Replace(bucket))
        );
        assert_eq!(
            live_mod_crafting_remainder(honey),
            None,
            "a direct row reaches only the item it names"
        );
        // A `#tag` row reaches exactly the tag's members.
        let previous = install_tag(
            item_tags(),
            "mymod:bottles",
            &["honey_bottle", "dragon_breath"],
        );
        assert!(register_mod_crafting_remainder(ModCraftingRemainderRule {
            target: "#mymod:bottles".into(),
            remainder: "minecraft:glass_bottle".into(),
            priority: VANILLA_PRIORITY,
        }));
        assert_eq!(
            live_mod_crafting_remainder(honey),
            Some(LiveCraftRemainder::Replace(glass_bottle))
        );
        assert_eq!(
            live_mod_crafting_remainder(dragon),
            Some(LiveCraftRemainder::Replace(glass_bottle))
        );
        assert_eq!(
            live_mod_crafting_remainder(water),
            Some(LiveCraftRemainder::Replace(bucket)),
            "the direct row still wins over a tag row"
        );
        // A row that names the input itself means "wear it, do not replace it".
        assert!(register_mod_crafting_remainder(ModCraftingRemainderRule {
            target: "minecraft:water_bucket".into(),
            remainder: "minecraft:water_bucket".into(),
            priority: VANILLA_PRIORITY - 1,
        }));
        assert_eq!(
            live_mod_crafting_remainder(water),
            Some(LiveCraftRemainder::Damage)
        );
        // A row for an item the registry cannot name fails closed.
        assert_eq!(live_mod_crafting_remainder(-1), None);
        assert_eq!(live_mod_crafting_remainder(0), None);
        // A reload empties the table and parks the seam.
        clear_mod_crafting_remainders();
        assert!(!MOD_LIFECYCLE_SEAMS.is_armed(ExtSeam::RecipeMatch));
        assert_eq!(live_mod_crafting_remainder(water), None);
        assert_eq!(live_mod_crafting_remainder(honey), None);
        restore_tag(item_tags(), "mymod:bottles", previous);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn fire_counters_and_the_recorded_payload_name_the_seam() {
        let _guard = world_guard();
        let _scope = registry_scope();
        let stone = name_to_state("stone").unwrap();
        let snowball = name_to_item("snowball").unwrap();
        let apple = name_to_item("apple").unwrap();
        assert_eq!(mod_block_lifecycle_last_dispatch(), None);
        assert!(register_mod_block_break_hook(
            VANILLA_PRIORITY,
            break_hook("mymod:observe_break", ModHookVerdict::Pass)
        ));
        assert_eq!(
            live_mod_dispatch_block_break_pre(DimId::Nether, 1, 64, -3, stone, 777, 99),
            LIVE_HOOK_PASS
        );
        assert_eq!(mod_block_lifecycle_hook_fires("mymod:observe_break"), 1);
        assert_eq!(
            mod_block_lifecycle_last_dispatch(),
            Some(LiveModHookContext {
                dim: DimId::Nether,
                pos: (1, 64, -3),
                block_state: stone,
                held_item: 777,
                hand: 0,
                player_eid: 99,
            })
        );
        // A post observer reports how many hooks saw the write.
        assert!(register_mod_block_break_post_hook(
            VANILLA_PRIORITY,
            ModBlockBreakPostHook {
                target: ModHookSelector::Any,
                hook_id: "mymod:after_break".into(),
            }
        ));
        assert_eq!(
            live_mod_dispatch_block_break_post(DimId::Overworld, 0, 70, 1, stone, 42),
            1
        );
        assert_eq!(mod_block_lifecycle_hook_fires("mymod:after_break"), 1);
        // The use seams answer their own verdict words.
        assert!(register_mod_block_use_hook(
            VANILLA_PRIORITY,
            ModBlockUseHook {
                target: ModHookSelector::Any,
                hook_id: "mymod:consume_click".into(),
                verdict: ModHookVerdict::Consume,
            }
        ));
        assert_eq!(
            live_mod_dispatch_block_use_pre(DimId::Overworld, 0, 70, 1, stone, 0, 1, 42),
            LIVE_HOOK_CONSUME
        );
        assert!(register_mod_item_use_hook(
            VANILLA_PRIORITY,
            ModItemUseHook {
                target: ModHookSelector::Item("minecraft:snowball".into()),
                hook_id: "mymod:cancel_use".into(),
                verdict: ModHookVerdict::Cancel,
            }
        ));
        assert_eq!(
            live_mod_dispatch_item_use_pre(DimId::Overworld, snowball, 0, 42),
            LIVE_HOOK_CANCEL
        );
        assert_eq!(
            live_mod_dispatch_item_use_pre(DimId::Overworld, apple, 0, 42),
            LIVE_HOOK_PASS,
            "an unmatched stack keeps the vanilla use"
        );
        // A reload resets the ledger and the payload.
        clear_mod_block_lifecycle_hooks();
        assert_eq!(mod_block_lifecycle_hook_fires("mymod:observe_break"), 0);
        assert_eq!(mod_block_lifecycle_hook_fires("mymod:cancel_use"), 0);
        assert_eq!(mod_block_lifecycle_last_dispatch(), None);
    }
}
