// SPDX-License-Identifier: LGPL-3.0-or-later

// === Consolidated from live_mod_bridge_tests_a.rs ===

// ===========================================================================
// Tests
// ===========================================================================

/// Default-build contract: every live hook is present and a pure no-op, so
/// call sites in `main.rs`/`play_protocol.rs` never need `#[cfg]` of their
/// own.
#[cfg(all(test, not(feature = "mod-suite")))]
mod wire_mods_stub_tests {
    use super::*;

    #[test]
    fn wire_mods_stubs_compile_and_noop() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        live_mod_suite_boot();
        assert!(default_build_stubs::live_mod_custom_payload_frame("megu:magic_v1", b"MAG1")
            .is_empty());
        assert_eq!(default_build_stubs::live_mod_magic_tick_player([1; 16]), None);
        assert!(!default_build_stubs::live_mod_magic_remove_player([1; 16]));
        assert_eq!(
            default_build_stubs::live_mod_magic_absorb_damage([1; 16], 3.0),
            3.0
        );
        let verdict = default_build_stubs::live_check_progression_barrier(
            "minecraft:overworld",
            "minecraft:plains",
            &BTreeSet::new(),
            false,
        );
        assert_eq!(verdict, LiveProgressionVerdict::Allowed);
        assert_eq!(LIVE_MOD_S2C_CUSTOM_PAYLOAD_ID, 0x19);
    }

    #[test]
    fn wire_mods_progression_verdict_mirror_shape() {
        let locked = LiveProgressionVerdict::Locked {
            rule_id: "gate:test".to_string(),
            missing_advancements: vec!["minecraft:story/root".to_string()],
            block_break_blocked: true,
            block_place_blocked: false,
            effects: vec![("minecraft:darkness".to_string(), 200, 0)],
            periodic_damage: Some((1.0, 40)),
        };
        let LiveProgressionVerdict::Locked {
            rule_id,
            block_break_blocked,
            periodic_damage,
            ..
        } = locked
        else {
            panic!("locked verdict lost its payload");
        };
        assert_eq!(rule_id, "gate:test");
        assert!(block_break_blocked);
        assert_eq!(periodic_damage, Some((1.0, 40)));
    }
}

#[cfg(all(test, feature = "mod-suite"))]
mod live_mod_bridge_magic_tests {
    use super::*;

    pub(super) fn reset_magic() {
        *live_magic_state().lock_unpoison() = LiveMagicState::default();
    }

    fn snapshot(uuid: [u8; 16]) -> lmb_magic::MagicSyncState {
        live_magic_state()
            .lock_unpoison()
            .players
            .get(&uuid)
            .expect("registered player")
            .snapshot()
    }

    fn spell(id: &str, cast: lmb_magic::SpellCastState) -> lmb_magic::SpellDefinition {
        lmb_magic::SpellDefinition {
            id: id.into(),
            mana_cost: 10.0,
            base_cooldown_ticks: 4,
            cast,
            interrupt_on_damage: false,
            interrupt_on_move: false,
            steps: vec![lmb_magic::SpellNode {
                form: lmb_magic::SpellForm::SelfCast,
                effects: vec![lmb_magic::SpellEffect::Heal { base_amount: 5.0 }],
            }],
        }
    }

    fn decode_custom_frame(frame: &[u8]) -> (String, &[u8]) {
        let mut rest = frame;
        let declared_len = read_varint(&mut rest).expect("frame length");
        assert_eq!(declared_len as usize, rest.len());
        assert_eq!(read_varint(&mut rest), Some(0x19));
        let channel_len = read_varint(&mut rest).expect("channel length") as usize;
        let channel = std::str::from_utf8(&rest[..channel_len])
            .expect("utf-8 channel")
            .to_owned();
        (channel, &rest[channel_len..])
    }

    #[test]
    fn live_mod_bridge_mana_regen_and_sync_deltas() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        reset_magic();
        let uuid = [1; 16];
        live_mod_magic_set_attributes(
            uuid,
            lmb_magic::MagicAttributes {
                max_mana: 50.0,
                regen_per_tick: 3.0,
                ..lmb_magic::MagicAttributes::default()
            },
        )
        .unwrap();
        {
            let mut state = live_magic_state().lock_unpoison();
            state
                .players
                .get_mut(&uuid)
                .unwrap()
                .caster
                .mana
                .set_current(43.0);
        }
        let first = live_mod_magic_tick_player(uuid).unwrap();
        assert_eq!(first.mana_delta, 3.0);
        let (channel, body) = decode_custom_frame(first.frame.as_ref().unwrap());
        assert_eq!(channel, lmb_magic::MAGIC_CHANNEL);
        assert_eq!(lmb_magic::decode_magic_sync(body).unwrap().mana, 46.0);
        assert_eq!(live_mod_magic_tick_player(uuid).unwrap().mana_delta, 3.0);
        assert_eq!(live_mod_magic_tick_player(uuid).unwrap().mana_delta, 1.0);
        let stable = live_mod_magic_tick_player(uuid).unwrap();
        assert_eq!(stable.mana_delta, 0.0);
        assert!(stable.frame.is_none());
        reset_magic();
    }

    #[test]
    fn live_mod_bridge_spell_cast_cooldown_and_silence() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        reset_magic();
        let uuid = [2; 16];
        let mut expensive = spell("test:expensive", lmb_magic::SpellCastState::Instant);
        expensive.mana_cost = 101.0;
        assert_eq!(
            live_mod_magic_cast(uuid, &expensive).unwrap_err(),
            LiveMagicError::Cast(lmb_magic::CastError::InsufficientMana {
                needed: 101.0,
                available: 100.0,
            })
        );
        assert_eq!(snapshot(uuid).mana, 100.0);
        let timed = spell("test:cast", lmb_magic::SpellCastState::cast_time(2));
        assert!(live_mod_magic_cast(uuid, &timed).unwrap().events.is_empty());
        assert!(live_mod_magic_tick_player(uuid)
            .unwrap()
            .cast_events
            .is_empty());
        let completed = live_mod_magic_tick_player(uuid).unwrap();
        assert_eq!(
            completed.cast_events,
            vec![lmb_magic::CastEvent::Completed {
                spell_id: timed.id.clone()
            }]
        );
        assert_eq!(completed.spell_plans.len(), 1);
        assert!(completed.execution_errors.is_empty());
        assert!(completed.cooldowns_changed);
        assert_eq!(
            live_mod_magic_cast(uuid, &timed).unwrap_err(),
            LiveMagicError::Cast(lmb_magic::CastError::OnCooldown { remaining_ticks: 4 })
        );
        for _ in 0..4 {
            live_mod_magic_tick_player(uuid);
        }
        live_mod_magic_register_status(lmb_magic::StatusEffectDefinition {
            id: "test:silence".into(),
            silenced: true,
            ..lmb_magic::StatusEffectDefinition::default()
        })
        .unwrap();
        live_mod_magic_apply_status(uuid, "test:silence", 0, 2).unwrap();
        assert_eq!(
            live_mod_magic_cast(uuid, &timed).unwrap_err(),
            LiveMagicError::Silenced
        );
        live_mod_magic_tick_player(uuid);
        assert_eq!(
            live_mod_magic_cast(uuid, &timed).unwrap_err(),
            LiveMagicError::Silenced
        );
        assert_eq!(
            live_mod_magic_tick_player(uuid).unwrap().statuses.expired,
            vec!["test:silence"]
        );
        assert!(live_mod_magic_cast(uuid, &timed).is_ok());
        reset_magic();
    }

    #[test]
    fn live_mod_bridge_channel_pulse_and_out_of_mana() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        reset_magic();
        let uuid = [3; 16];
        live_mod_magic_set_attributes(
            uuid,
            lmb_magic::MagicAttributes {
                max_mana: 7.0,
                ..lmb_magic::MagicAttributes::default()
            },
        )
        .unwrap();
        let mut spell = spell(
            "test:channel",
            lmb_magic::SpellCastState::channeled(2, 4, 3.0),
        );
        spell.mana_cost = 2.0;
        live_mod_magic_cast(uuid, &spell).unwrap();
        live_mod_magic_tick_player(uuid);
        let pulse = live_mod_magic_tick_player(uuid).unwrap();
        assert_eq!(
            pulse.cast_events,
            vec![lmb_magic::CastEvent::Pulse {
                spell_id: spell.id.clone()
            }]
        );
        assert_eq!(pulse.mana_delta, -3.0);
        live_mod_magic_tick_player(uuid);
        let stopped = live_mod_magic_tick_player(uuid).unwrap();
        assert_eq!(
            stopped.cast_events,
            vec![lmb_magic::CastEvent::Interrupted {
                spell_id: spell.id,
                reason: lmb_magic::InterruptReason::OutOfMana,
            }]
        );
        assert!(stopped.spell_plans.is_empty());
        assert_eq!(snapshot(uuid).mana, 2.0);

        let sufficient_uuid = [7; 16];
        let mut success = self::spell(
            "test:successful_channel",
            lmb_magic::SpellCastState::channeled(2, 4, 3.0),
        );
        success.mana_cost = 2.0;
        live_mod_magic_cast(sufficient_uuid, &success).unwrap();
        for _ in 0..3 {
            live_mod_magic_tick_player(sufficient_uuid);
        }
        let finished = live_mod_magic_tick_player(sufficient_uuid).unwrap();
        assert_eq!(
            finished.cast_events,
            vec![
                lmb_magic::CastEvent::Pulse {
                    spell_id: success.id.clone()
                },
                lmb_magic::CastEvent::Completed {
                    spell_id: success.id.clone()
                },
            ]
        );
        assert_eq!(finished.spell_plans.len(), 1);
        assert_eq!(snapshot(sufficient_uuid).cooldowns[&success.id], 4);
        reset_magic();
    }

    #[test]
    fn live_mod_bridge_status_dot_hot_shield_and_cc() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        reset_magic();
        let uuid = [4; 16];
        for status in [
            lmb_magic::StatusEffectDefinition {
                id: "test:burn".into(),
                max_amplifier: 1,
                pulse_interval_ticks: 2,
                damage_per_pulse: 2.0,
                ..lmb_magic::StatusEffectDefinition::default()
            },
            lmb_magic::StatusEffectDefinition {
                id: "test:mend".into(),
                pulse_interval_ticks: 1,
                heal_per_pulse: 1.5,
                ..lmb_magic::StatusEffectDefinition::default()
            },
            lmb_magic::StatusEffectDefinition {
                id: "test:ward".into(),
                absorption_per_level: 4.0,
                rooted: true,
                ..lmb_magic::StatusEffectDefinition::default()
            },
        ] {
            live_mod_magic_register_status(status).unwrap();
        }
        live_mod_magic_apply_status(uuid, "test:burn", 1, 4).unwrap();
        live_mod_magic_apply_status(uuid, "test:mend", 0, 4).unwrap();
        live_mod_magic_apply_status(uuid, "test:ward", 0, 4).unwrap();
        let first = live_mod_magic_tick_player(uuid).unwrap();
        assert_eq!(first.statuses.damage, 0.0);
        assert_eq!(first.statuses.healing, 1.5);
        assert_eq!(snapshot(uuid).statuses.len(), 3);
        assert!(first.crowd_control.rooted);
        assert_eq!(live_mod_magic_absorb_damage(uuid, 3.0), 0.0);
        assert_eq!(
            live_magic_state()
                .lock_unpoison()
                .players
                .get(&uuid)
                .unwrap()
                .effects
                .total_absorption(),
            1.0
        );
        let second = live_mod_magic_tick_player(uuid).unwrap();
        assert_eq!(second.statuses.damage, 4.0);
        assert_eq!(second.statuses.healing, 1.5);
        let decoded =
            lmb_magic::decode_magic_sync(decode_custom_frame(second.frame.as_ref().unwrap()).1)
                .unwrap();
        assert_eq!(
            decoded
                .statuses
                .iter()
                .find(|s| s.id == "test:ward")
                .unwrap()
                .absorption_remaining,
            1.0
        );
        live_mod_magic_tick_player(uuid);
        let expired = live_mod_magic_tick_player(uuid).unwrap();
        assert_eq!(expired.statuses.expired.len(), 3);
        assert!(!expired.crowd_control.rooted);
        assert!(snapshot(uuid).statuses.is_empty());
        reset_magic();
    }

    #[test]
    fn live_mod_bridge_mag1_and_motion_vfx_anim_wire_frames() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        reset_magic();
        let uuid = [5; 16];
        let instant = spell("test:instant", lmb_magic::SpellCastState::Instant);
        assert_eq!(
            live_mod_magic_cast(uuid, &instant)
                .unwrap()
                .spell_plans
                .len(),
            1
        );
        let frame = live_mod_magic_tick_player(uuid).unwrap().frame.unwrap();
        let (channel, payload) = decode_custom_frame(&frame);
        assert_eq!(channel, "megu:magic_v1");
        assert!(payload.starts_with(b"MAG1"));
        let decoded = lmb_magic::decode_magic_sync(payload).expect("MAG1 decode");
        assert_eq!(decoded, snapshot(uuid));
        assert_eq!(lmb_magic::encode_magic_sync(&decoded).unwrap(), payload);
        assert_eq!(decoded.mana, 90.0);
        assert_eq!(decoded.cooldowns["test:instant"], 3);
        for channel in ["megu:vfx_v1", "megu:anim_v1", "megu:motion_v1"] {
            let frame = live_mod_custom_payload_frame(channel, b"\0\x01\xff");
            let (actual_channel, body) = decode_custom_frame(&frame);
            assert_eq!(actual_channel, channel);
            assert_eq!(body, b"\0\x01\xff");
        }
        reset_magic();
    }

    #[test]
    fn live_mod_bridge_disconnect_cleanup_and_player_limit() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        reset_magic();
        let uuid = [6; 16];
        live_mod_magic_set_attributes(uuid, lmb_magic::MagicAttributes::default()).unwrap();
        assert!(live_mod_magic_remove_player(uuid));
        assert!(!live_mod_magic_remove_player(uuid));
        assert!(live_mod_magic_tick_player(uuid).is_none());
        for value in 0..LIVE_MAGIC_MAX_PLAYERS {
            live_mod_magic_set_attributes(
                (value as u128).to_be_bytes(),
                lmb_magic::MagicAttributes::default(),
            )
            .unwrap();
        }
        assert_eq!(
            live_mod_magic_cast(
                [255; 16],
                &spell("test:cap", lmb_magic::SpellCastState::Instant)
            )
            .unwrap_err(),
            LiveMagicError::PlayerLimit
        );
        assert!(live_mod_magic_remove_player([0; 16]));
        assert!(live_mod_magic_cast(
            [255; 16],
            &spell("test:cap", lmb_magic::SpellCastState::Instant)
        )
        .is_ok());
        reset_magic();
    }
}

// === Consolidated from live_mod_bridge_tests_hooks.rs ===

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
            .lock_unpoison()
            .push(Arc::clone(&mob));
        mob
    }

    fn forget_mobs(eids: &[i32]) {
        mobs()
            .lock_unpoison()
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
            .lock_unpoison()
            .insert(tag.to_string(), members.iter().map(|m| (*m).to_string()).collect())
    }

    fn restore_tag(
        store: &'static Mutex<HashMap<String, Vec<String>>>,
        tag: &str,
        previous: Option<Vec<String>>,
    ) {
        let mut tags = store.lock_unpoison();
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

// === Consolidated from live_mod_bridge_tests_respawn.rs ===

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
            .lock_unpoison()
            .insert(
                tag.to_string(),
                members.iter().map(|m| (*m).to_string()).collect(),
            )
    }

    #[cfg(megu_vanilla_data)]
    fn restore_tag(tag: &str, previous: Option<Vec<String>>) {
        let mut tags = block_tags().lock_unpoison();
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
        *live_magic_state().lock_unpoison() = LiveMagicState::default();
        live_mod_magic_set_attributes(uuid, lmb_magic::MagicAttributes::default())
            .expect("a caster entry is created on demand");

        assert!(live_mod_magic_forget_player(uuid));
        assert!(
            !live_mod_magic_forget_player(uuid),
            "disconnect cleanup is idempotent for a UUID that holds nothing"
        );
        assert!(live_magic_state()
            .lock_unpoison()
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
                .lock_unpoison();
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
            .lock_unpoison()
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
