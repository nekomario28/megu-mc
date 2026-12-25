// SPDX-License-Identifier: LGPL-3.0-or-later

/// The wire-level test seams: the packed-position reader, the interest and chunk
/// broadcast drivers the fan-out oracles call, and the disconnect teardown entry
/// point. Each one is a thin front door to a production function, so they are
/// collected in one `cfg(test)` module instead of forking their own builds.
#[cfg(test)]
mod play_wire_test_support {
    use super::*;

    pub(crate) fn read_pos(b: &[u8]) -> (i32, i32, i32) {
        decode_block_pos(b).expect("packed block position")
    }

    pub(crate) fn sync_entity_interest(client: &Client, entities: &[TrackedSpawn]) {
        let index = InterestChunkIndex::new(entities);
        sync_entity_interest_indexed(client, entities, &index);
    }

    // entity-scoped broadcast: only clients currently tracking <eid> —
    // the tightest possible audience for per-entity update packets.
    // chunk-scoped broadcast: only clients currently holding the chunk —
    // block updates to an unloaded chunk would create phantom state.
    /// The test-facing chunk broadcast has no dimension argument, so the audience's
    /// own dimension is the dimension the call means: an empty audience emits
    /// nothing, and a mixed one keeps the same-dimension rejection production's
    /// [`broadcast_chunk_dim`] applies instead of an ambient Overworld.
    pub(crate) fn broadcast_chunk_in<F: Fn(&Client) -> (i64, Vec<u8>)>(
        audience: &[Arc<Client>],
        cx: i32,
        cz: i32,
        mk: F,
    ) {
        if let Some(dim) = audience
            .first()
            .map(|client| *client.dim.lock().unwrap_or_else(|e| e.into_inner()))
        {
            broadcast_chunk_dim_in(dim, audience, cx, cz, mk);
        }
    }

    /// The whole `ServerPlayer.disconnect` teardown for one registered client:
    /// owned projectiles, dropped-item flush, menu close, inventory/position
    /// persistence, open-window release, the client list and every per-eid
    /// session map, mount/lead detach, then the destroy and tab-list-remove
    /// broadcasts. Runs exactly once per connection through
    /// `ConnectionCleanupGuard`; `forget_live_client` covers the residual client
    /// list/maps when a panic interrupted it partway.
    pub(crate) fn disconnect_cleanup(me_cleanup: &Arc<Client>, peer: &str) {
        disconnect_cleanup_with_login(me_cleanup, peer, &mut None);
    }
}

/// The vanilla-data test seams: the respawn-stand resolver, the sign-text
/// sanitizer and the gamerule guard. Their oracles need the catalog-backed
/// registries, so they carry that gate in one module rather than one item at a
/// time.
#[cfg(all(test, megu_vanilla_data))]
mod play_vanilla_test_support {
    use super::*;

    /// `ServerPlayer.findRespawnAndUseSpawnBlock`: resolve the stored target against
    /// the block that is really there.
    ///
    /// The branch order is vanilla's — anchor, bed, forced fallback — and a branch
    /// that matches but finds no stand cell yields `None` instead of falling through
    /// to the next one, because vanilla's `Optional::map` on a matched block decides
    /// the respawn already. `None` is `Optional.empty()`: the caller respawns at the
    /// world spawn and sends `NO_RESPAWN_BLOCK_AVAILABLE`.
    pub(crate) fn resolve_respawn_stand(target: &SpawnTarget) -> Option<RespawnStand> {
        resolve_respawn_stand_for(target, 0)
    }

    /// Remove legacy formatting sequences and C0/C1 controls before any sign text
    /// reaches persistent state or a block-entity broadcast. Retain normal Unicode.
    pub(crate) fn sanitize_sign_line(input: &str) -> String {
        let mut clean = String::with_capacity(input.len());
        let mut chars = input.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '§' {
                // A legacy formatting code consists of the section sign and one
                // colour/style byte. Removing both avoids retaining stray "4red".
                if chars.peek().is_some_and(|next| next.is_ascii_hexdigit()
                    || matches!(next.to_ascii_lowercase(), 'k'..='o' | 'r' | 'x')) {
                    chars.next();
                }
                continue;
            }
            if !matches!(ch as u32, 0..=0x1f | 0x7f..=0x9f) {
                clean.push(ch);
            }
        }
        clean
    }

    /// Restores an `AtomicU8`-backed gamerule (`doTileDrops`, ...) on every exit
    /// path. `Rules` only covers the `command_gamerules` map; rules with a live
    /// runtime atomic must be swapped through this guard so a panicking test
    /// cannot leak the override into later tests.
    pub(crate) struct AtomicRuleGuard {
        atomic: &'static AtomicU8,
        old: u8,
    }

    impl AtomicRuleGuard {
        pub(crate) fn store(atomic: &'static AtomicU8, value: u8) -> Self {
            AtomicRuleGuard {
                atomic,
                old: atomic.swap(value, Ordering::Relaxed),
            }
        }
    }

    impl std::ops::Drop for AtomicRuleGuard {
        fn drop(&mut self) {
            self.atomic.store(self.old, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod crafting_remainder_tests {
    use super::*;

    #[test]
    fn vanilla_1211_craft_remainder_is_the_exact_five_item_table() {
        let _guard = crate::world_guard();
        let bucket = name_to_item("bucket").unwrap();
        let glass_bottle = name_to_item("glass_bottle").unwrap();
        for name in ["water_bucket", "lava_bucket", "milk_bucket"] {
            let item = name_to_item(name).unwrap();
            assert_eq!(
                crafting_remainder(item),
                Some((bucket, 1, Vec::new())),
                "{name} returns a bucket"
            );
        }
        for name in ["honey_bottle", "dragon_breath"] {
            let item = name_to_item(name).unwrap();
            assert_eq!(
                crafting_remainder(item),
                Some((glass_bottle, 1, Vec::new())),
                "{name} returns a glass bottle"
            );
        }
        // Mob buckets, powder snow and the bucket itself have no remainder.
        for name in [
            "powder_snow_bucket",
            "pufferfish_bucket",
            "salmon_bucket",
            "cod_bucket",
            "tropical_fish_bucket",
            "axolotl_bucket",
            "tadpole_bucket",
            "bucket",
        ] {
            let item = name_to_item(name).unwrap();
            assert_eq!(crafting_remainder(item), None, "{name} has no remainder");
        }
        assert_eq!(crafting_remainder(-1), None);
    }
}

/// The mod lifecycle seams at the wire: the crafting-remainder table, the
/// `block_dig` break veto, the `use_item_on` place/use vetoes and the
/// `use_item` veto. Every test also pins the vanilla path that returns once the
/// registry is cleared, so a hook can never be the reason a vanilla behaviour
/// regressed unnoticed.
#[cfg(test)]
mod mod_lifecycle_wire_tests {
    use super::*;
    use megu_core::ext_gate::VANILLA_PRIORITY;

    /// Restores the process-wide hook registry, so one test's hooks can never
    /// reach another test's vanilla path.
    struct HookScope;

    impl std::ops::Drop for HookScope {
        fn drop(&mut self) {
            clear_mod_block_lifecycle_hooks();
        }
    }

    fn hook_scope() -> HookScope {
        clear_mod_block_lifecycle_hooks();
        HookScope
    }

    /// The packet context's owned borrow targets, so every helper below builds
    /// the same `0x24`/`0x38`/`0x39` context without repeating six bindings.
    /// Shared with the sign-placement tests in `p5c_live_tests`, which drive the
    /// same world-interaction handler.
    pub(crate) struct ContextState {
        retry_chunks: bool,
        keepalive: connection_limits::KeepaliveState,
        keepalive_sent_at: Option<Instant>,
        view: i32,
        held_slot: i16,
        chat_throttle: connection_limits::ChatThrottle,
        move_guard: ingress_guard::MovementFloodGuard,
    }

    impl ContextState {
        pub(crate) fn new(held_slot: i16) -> Self {
            let now = Instant::now();
            Self {
                retry_chunks: false,
                keepalive: connection_limits::KeepaliveState::new(now),
                keepalive_sent_at: None,
                view: 8,
                held_slot,
                chat_throttle: connection_limits::ChatThrottle::new(now),
                move_guard: ingress_guard::MovementFloodGuard::new(),
            }
        }

        pub(crate) fn context<'a>(&'a mut self, me: &'a Arc<Client>) -> PlayPacketContext<'a> {
            PlayPacketContext {
                me,
                retry_chunks: &mut self.retry_chunks,
                keepalive: &mut self.keepalive,
                keepalive_sent_at: &mut self.keepalive_sent_at,
                view: &mut self.view,
                held_slot: &mut self.held_slot,
                chat_throttle: &mut self.chat_throttle,
                move_guard: &mut self.move_guard,
            }
        }
    }

    /// One `block_dig` (`0x24`) body: status, position, the face byte and the
    /// sequence the ack must echo.
    #[cfg(megu_vanilla_data)]
    pub(crate) fn dig(me: &Arc<Client>, held_slot: i16, status: i64, pos: (i32, i32, i32), seq: i64) {
        let mut packet = Vec::new();
        write_varint(&mut packet, status);
        write_pos(&mut packet, pos.0, pos.1, pos.2);
        packet.push(1);
        write_varint(&mut packet, seq);
        let mut state = ContextState::new(held_slot);
        let mut cx = state.context(me);
        let _ = play_c2s_world_interaction(&mut cx, 0x24, &packet);
    }

    /// One `use_item_on` (`0x38`) body: hand, clicked block, face, cursor, inside
    /// flag and sequence.
    #[cfg(megu_vanilla_data)]
    pub(crate) fn use_on(me: &Arc<Client>, held_slot: i16, pos: (i32, i32, i32), face: i64) {
        let mut packet = Vec::new();
        write_varint(&mut packet, 0);
        write_pos(&mut packet, pos.0, pos.1, pos.2);
        write_varint(&mut packet, face);
        for axis in [0.5f32, 0.5, 0.5] {
            packet.extend_from_slice(&axis.to_be_bytes());
        }
        packet.push(0);
        write_varint(&mut packet, 7);
        let mut state = ContextState::new(held_slot);
        let mut cx = state.context(me);
        let _ = play_c2s_world_interaction(&mut cx, 0x38, &packet);
    }

    /// One `use_item` (`0x39`) body: hand and sequence.
    fn use_item(me: &Arc<Client>, held_slot: i16, hand: i64, seq: i64) {
        let mut body = Vec::new();
        write_varint(&mut body, hand);
        write_varint(&mut body, seq);
        let mut state = ContextState::new(held_slot);
        let mut cx = state.context(me);
        let _ = play_c2s_use_item_for_hand(&mut cx, &body);
    }

    fn hold(me: &Client, slot: i16, item: &str, comps: Comps) {
        *me.inv.lock().unwrap_or_else(|e| e.into_inner()) = HashMap::from([(
            held_player_menu_slot(slot),
            (name_to_item(item).unwrap(), 2, comps),
        )]);
    }

    /// Install a `#tag -> members` row in the legacy item-tag mirror the
    /// datapack loader keeps in step with, returning the row it replaced so the
    /// test restores the process-wide store on the way out.
    fn install_item_tag(tag: &str, members: &[&str]) -> Option<Vec<String>> {
        item_tags()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(tag.to_string(), members.iter().map(|m| (*m).to_string()).collect())
    }

    fn restore_item_tag(tag: &str, previous: Option<Vec<String>>) {
        let mut tags = item_tags().lock().unwrap_or_else(|e| e.into_inner());
        match previous {
            Some(members) => {
                tags.insert(tag.to_string(), members);
            }
            None => {
                tags.remove(tag);
            }
        }
    }

    fn held_count(me: &Client, slot: i16) -> Option<u8> {
        me.inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&held_player_menu_slot(slot))
            .map(|stack| stack.1)
    }

    #[test]
    fn vanilla_craft_remainders_survive_a_mod_row_and_a_reload() {
        let _guard = crate::world_guard();
        let _scope = hook_scope();
        let bucket = name_to_item("bucket").unwrap();
        let glass_bottle = name_to_item("glass_bottle").unwrap();
        let water = name_to_item("water_bucket").unwrap();
        let honey = name_to_item("honey_bottle").unwrap();
        let mut grid = HashMap::from([(0i16, (water, 1, Vec::new()))]);
        // The vanilla row decides while the mod lane is parked.
        assert_eq!(crafting_remainder(water), Some((bucket, 1, Vec::new())));
        assert_eq!(
            consume_crafting_grid(&mut grid, 0..=8),
            Vec::new(),
            "one consumed bucket leaves one bucket behind"
        );
        assert_eq!(grid.get(&0).cloned(), Some((bucket, 1, Vec::new())));
        // A mod row answers first, and only for the key it names.
        assert!(register_mod_crafting_remainder(ModCraftingRemainderRule {
            target: "minecraft:water_bucket".into(),
            remainder: "minecraft:glass_bottle".into(),
            priority: VANILLA_PRIORITY - 1,
        }));
        assert_eq!(crafting_remainder(water), Some((glass_bottle, 1, Vec::new())));
        assert_eq!(
            crafting_remainder(honey),
            Some((glass_bottle, 1, Vec::new())),
            "an untouched vanilla row keeps its own remainder"
        );
        // A `#tag` row reaches every member of the tag.
        let previous_tag = install_item_tag("mymod:bottles", &["honey_bottle", "dragon_breath"]);
        assert!(register_mod_crafting_remainder(ModCraftingRemainderRule {
            target: "#mymod:bottles".into(),
            remainder: "minecraft:bucket".into(),
            priority: VANILLA_PRIORITY - 2,
        }));
        assert_eq!(
            crafting_remainder(honey),
            Some((bucket, 1, Vec::new())),
            "the tag row outranks the vanilla table"
        );
        // A reload restores exactly the five vanilla mappings.
        clear_mod_block_lifecycle_hooks();
        assert_eq!(crafting_remainder(water), Some((bucket, 1, Vec::new())));
        assert_eq!(crafting_remainder(honey), Some((glass_bottle, 1, Vec::new())));
        restore_item_tag("mymod:bottles", previous_tag);
    }

    #[test]
    fn a_self_remainder_row_wears_the_input_instead_of_replacing_it() {
        let _guard = crate::world_guard();
        let _scope = hook_scope();
        let honey = name_to_item("honey_bottle").unwrap();
        let glass_bottle = name_to_item("glass_bottle").unwrap();
        let mut comps = Vec::new();
        comp_set_varint(&mut comps, COMP_MAX_DAMAGE, 3);
        comp_set_varint(&mut comps, COMP_DAMAGE, 1);
        let stack = (honey, 1, comps);
        // Vanilla: a fresh glass bottle replaces the drink.
        assert_eq!(
            crafting_remainder_stack(&stack),
            Some((glass_bottle, 1, Vec::new()))
        );
        // A row that names the input keeps it and spends one durability point.
        assert!(register_mod_crafting_remainder(ModCraftingRemainderRule {
            target: "minecraft:honey_bottle".into(),
            remainder: "minecraft:honey_bottle".into(),
            priority: VANILLA_PRIORITY - 1,
        }));
        let worn = crafting_remainder_stack(&stack).expect("the input survives");
        assert_eq!(worn.0, honey);
        assert_eq!(worn.1, 1);
        assert_eq!(comp_varint(&worn.2, COMP_DAMAGE), Some(2));
        // The durability point that breaks the item leaves nothing behind.
        let mut broken = Vec::new();
        comp_set_varint(&mut broken, COMP_MAX_DAMAGE, 3);
        comp_set_varint(&mut broken, COMP_DAMAGE, 2);
        assert_eq!(crafting_remainder_stack(&(honey, 1, broken)), None);
        clear_mod_crafting_remainders();
        assert_eq!(
            crafting_remainder_stack(&stack),
            Some((glass_bottle, 1, Vec::new())),
            "a reload restores the vanilla replacement"
        );
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn a_break_hook_cancel_keeps_the_block_until_the_registry_clears() {
        let _guard = crate::world_guard();
        let _scope = hook_scope();
        let (me, _peer) = crate::effect_tests::client_pair();
        let me = Arc::new(me);
        // Creative `START_DESTROY_BLOCK` is the insta-mine path: the first
        // packet breaks the block, so nothing here depends on dig timing.
        *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 1;
        let cell = (0, 70, 1);
        let stone = name_to_state("stone").unwrap();
        let previous = block_at(cell.0, cell.1, cell.2);
        set_block(cell.0, cell.1, cell.2, stone);
        assert!(register_mod_block_break_hook(
            VANILLA_PRIORITY,
            ModBlockBreakHook {
                target: ModHookSelector::Block("minecraft:stone".into()),
                hook_id: "mymod:no_break".into(),
                verdict: ModHookVerdict::Cancel,
            }
        ));
        assert!(register_mod_block_break_post_hook(
            VANILLA_PRIORITY,
            ModBlockBreakPostHook {
                target: ModHookSelector::Any,
                hook_id: "mymod:after_break".into(),
            }
        ));
        dig(&me, 0, 0, cell, 1);
        assert_eq!(block_at(cell.0, cell.1, cell.2), stone, "the cancel keeps the block");
        assert_eq!(mod_block_lifecycle_hook_fires("mymod:no_break"), 1);
        assert_eq!(
            mod_block_lifecycle_hook_fires("mymod:after_break"),
            0,
            "no world write means no post-break observation"
        );
        // Clearing the registry returns the vanilla break.
        clear_mod_block_lifecycle_hooks();
        dig(&me, 0, 0, cell, 2);
        assert_ne!(block_at(cell.0, cell.1, cell.2), stone, "vanilla break is back");
        set_block(cell.0, cell.1, cell.2, previous);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn a_place_hook_cancel_keeps_the_target_empty() {
        let _guard = crate::world_guard();
        let _scope = hook_scope();
        let (me, _peer) = crate::effect_tests::client_pair();
        let me = Arc::new(me);
        let floor = (0, 70, 1);
        let target = (0, 71, 1);
        let stone = name_to_state("stone").unwrap();
        let floor_before = block_at(floor.0, floor.1, floor.2);
        let target_before = block_at(target.0, target.1, target.2);
        set_block_dim(DimId::Overworld, target.0, target.1, target.2, 0);
        set_block(floor.0, floor.1, floor.2, stone);
        hold(&me, 0, "stone", Vec::new());
        assert!(register_mod_block_place_hook(
            VANILLA_PRIORITY,
            ModBlockPlaceHook {
                target: ModHookSelector::Any,
                hook_id: "mymod:no_place".into(),
                verdict: ModHookVerdict::Cancel,
            }
        ));
        use_on(&me, 0, floor, 1);
        assert_eq!(block_at(target.0, target.1, target.2), 0, "the cancel places nothing");
        assert_eq!(held_count(&me, 0), Some(2), "a cancelled place costs no item");
        assert_eq!(mod_block_lifecycle_hook_fires("mymod:no_place"), 1);
        // Clearing the registry returns the vanilla placement.
        clear_mod_block_lifecycle_hooks();
        use_on(&me, 0, floor, 1);
        assert_ne!(block_at(target.0, target.1, target.2), 0, "vanilla placement is back");
        assert_eq!(held_count(&me, 0), Some(1), "the vanilla place costs one item");
        set_block_dim(DimId::Overworld, target.0, target.1, target.2, target_before);
        set_block(floor.0, floor.1, floor.2, floor_before);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn a_block_use_hook_answers_before_every_vanilla_use_family() {
        let _guard = crate::world_guard();
        let _scope = hook_scope();
        let (me, _peer) = crate::effect_tests::client_pair();
        let me = Arc::new(me);
        let floor = (0, 70, 1);
        let target = (0, 71, 1);
        let stone = name_to_state("stone").unwrap();
        let floor_before = block_at(floor.0, floor.1, floor.2);
        let target_before = block_at(target.0, target.1, target.2);
        set_block_dim(DimId::Overworld, target.0, target.1, target.2, 0);
        set_block(floor.0, floor.1, floor.2, stone);
        hold(&me, 0, "stone", Vec::new());
        for (verdict, hook_id) in [
            (ModHookVerdict::Consume, "mymod:consume_use"),
            (ModHookVerdict::Cancel, "mymod:cancel_use"),
        ] {
            clear_mod_block_lifecycle_hooks();
            set_block_dim(DimId::Overworld, target.0, target.1, target.2, 0);
            hold(&me, 0, "stone", Vec::new());
            assert!(register_mod_block_use_hook(
                VANILLA_PRIORITY,
                ModBlockUseHook {
                    target: ModHookSelector::Block("minecraft:stone".into()),
                    hook_id: hook_id.into(),
                    verdict,
                }
            ));
            use_on(&me, 0, floor, 1);
            assert_eq!(
                block_at(target.0, target.1, target.2),
                0,
                "{verdict:?} keeps the vanilla placement family out of the click"
            );
            assert_eq!(held_count(&me, 0), Some(2), "{verdict:?} costs no item");
            assert_eq!(mod_block_lifecycle_hook_fires(hook_id), 1);
        }
        // Clearing the registry returns the vanilla dispatch.
        clear_mod_block_lifecycle_hooks();
        set_block_dim(DimId::Overworld, target.0, target.1, target.2, 0);
        hold(&me, 0, "stone", Vec::new());
        use_on(&me, 0, floor, 1);
        assert_ne!(block_at(target.0, target.1, target.2), 0, "vanilla use is back");
        set_block_dim(DimId::Overworld, target.0, target.1, target.2, target_before);
        set_block(floor.0, floor.1, floor.2, floor_before);
    }

    #[test]
    fn an_item_use_hook_stops_the_vanilla_use_before_it_starts() {
        let _guard = crate::world_guard();
        let _scope = hook_scope();
        let (me, _peer) = crate::effect_tests::client_pair();
        let me = Arc::new(me);
        hold(&me, 0, "snowball", Vec::new());
        let started = |eid: i32| {
            item_use_start_ticks()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&eid)
        };
        assert!(register_mod_item_use_hook(
            VANILLA_PRIORITY,
            ModItemUseHook {
                target: ModHookSelector::Item("minecraft:snowball".into()),
                hook_id: "mymod:no_use".into(),
                verdict: ModHookVerdict::Cancel,
            }
        ));
        use_item(&me, 0, 0, 1);
        assert!(!started(me.eid), "a cancelled use never reaches the vanilla body");
        assert_eq!(held_count(&me, 0), Some(2), "a cancelled use keeps the stack");
        assert_eq!(mod_block_lifecycle_hook_fires("mymod:no_use"), 1);
        // An unrelated item keeps the vanilla path.
        // An unrelated item keeps the vanilla path.
        item_use_start_ticks()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&me.eid);
        hold(&me, 0, "apple", Vec::new());
        use_item(&me, 0, 0, 2);
        assert!(started(me.eid), "an unmatched item still runs the vanilla use");
        // Clearing the registry returns the vanilla use for the registered item.
        clear_mod_block_lifecycle_hooks();
        item_use_start_ticks()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&me.eid);
        hold(&me, 0, "snowball", Vec::new());
        use_item(&me, 0, 0, 3);
        assert!(started(me.eid), "vanilla use is back");
        item_use_start_ticks()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&me.eid);
    }
}

