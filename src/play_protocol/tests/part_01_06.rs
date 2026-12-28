// SPDX-License-Identifier: LGPL-3.0-or-later

// === Consolidated from play_protocol_tests_part_01.rs ===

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
            .map(|client| *client.dim_guard())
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
        *me.inv_guard() = SlotMap::from_iter([(
            held_player_menu_slot(slot),
            (name_to_item(item).unwrap(), 2, comps),
        )]);
    }

    /// Install a `#tag -> members` row in the legacy item-tag mirror the
    /// datapack loader keeps in step with, returning the row it replaced so the
    /// test restores the process-wide store on the way out.
    fn install_item_tag(tag: &str, members: &[&str]) -> Option<Vec<String>> {
        item_tags()
            .lock_unpoison()
            .insert(tag.to_string(), members.iter().map(|m| (*m).to_string()).collect())
    }

    fn restore_item_tag(tag: &str, previous: Option<Vec<String>>) {
        let mut tags = item_tags().lock_unpoison();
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
        me.inv_guard()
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
        let mut grid = SlotMap::from_iter([(0i16, (water, 1, Vec::new()))]);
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
        me.gm.set(1);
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
            .remove(&me.eid);
        hold(&me, 0, "apple", Vec::new());
        use_item(&me, 0, 0, 2);
        assert!(started(me.eid), "an unmatched item still runs the vanilla use");
        // Clearing the registry returns the vanilla use for the registered item.
        clear_mod_block_lifecycle_hooks();
        item_use_start_ticks()
            .remove(&me.eid);
        hold(&me, 0, "snowball", Vec::new());
        use_item(&me, 0, 0, 3);
        assert!(started(me.eid), "vanilla use is back");
        item_use_start_ticks()
            .remove(&me.eid);
    }
}


// === Consolidated from play_protocol_tests_part_02.rs ===

#[cfg(test)]
mod config_client_information_tests {
    use super::*;

    /// One configuration `0x00` body in vanilla field order: `str locale`,
    /// `u8 viewDistance`, `V chatVisibility`, `bool colors`, `u8 skinParts`,
    /// `V mainHand`, `bool textFiltering`, `bool allowsListing`.
    #[allow(clippy::too_many_arguments)]
    fn body(
        locale: &str,
        view: i8,
        chat: i64,
        colors: bool,
        skin: u8,
        hand: i64,
        filtering: bool,
        listing: bool,
    ) -> Vec<u8> {
        let mut p = Vec::new();
        write_varint(&mut p, locale.len() as i64);
        p.extend_from_slice(locale.as_bytes());
        p.push(view as u8);
        write_varint(&mut p, chat);
        p.push(u8::from(colors));
        p.push(skin);
        write_varint(&mut p, hand);
        p.push(u8::from(filtering));
        p.push(u8::from(listing));
        p
    }

    /// `ConfigLink` keeps the whole announced record, and the seed installs it in
    /// the play-phase store under this connection's entity id — the two halves of
    /// "a client that joined with chat HIDDEN is honoured from tick 0".
    #[test]
    fn configuration_client_information_is_carried_into_the_play_store() {
        let mut link = ConfigLink::new(8);
        assert!(link.client_information.is_none(), "nothing announced yet");
        let wire = body("ja_jp", 12, 2, false, 0x45, 0, true, false);
        assert_eq!(record_config_client_information(&mut link, &wire), Some(12));
        assert_eq!(link.client_view, 12);
        let record = link
            .client_information
            .clone()
            .expect("the full record is stored next to the view distance");
        assert_eq!(record.locale, "ja_jp");
        assert_eq!(record.view_distance, 12);
        assert_eq!(record.chat_visibility, ChatVisibility::Hidden);
        assert!(!record.chat_colors);
        assert_eq!(record.model_customisation, 0x45);
        assert_eq!(record.main_hand, MainHand::Left);
        assert!(record.enable_text_filtering);
        assert!(!record.allows_listing);

        link.seed_play_client_information(947_001);
        let stored = client_information_table()
            .get(&947_001)
            .cloned();
        assert_eq!(stored.as_ref(), Some(&record));
        player_sessions().disconnect(947_001);
        assert!(client_information_table()
            .get(&947_001)
            .is_none());

        // A body the validator rejects stores nothing and is not silently
        // accepted: the caller disconnects.
        let mut rejected = ConfigLink::new(8);
        let bad = body("en_us", 8, 3, true, 0x7f, 1, false, true);
        assert_eq!(record_config_client_information(&mut rejected, &bad), None);
        assert!(rejected.client_information.is_none());
        assert_eq!(rejected.client_view, 8, "the previous view distance stands");

        // A link that never announced seeds nothing.
        ConfigLink::new(8).seed_play_client_information(947_002);
        assert!(client_information_table()
            .get(&947_002)
            .is_none());
    }
}


// === Consolidated from play_protocol_tests_part_03.rs ===

#[cfg(test)]
mod sent_chunks_bound_tests {
    use super::*;

    #[test]
    fn sent_chunk_set_is_explicitly_bounded_by_the_window() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // The bounding-box side extends one chunk past the nominal radius.
        assert_eq!(sent_chunks_bound(0), 9);
        assert_eq!(sent_chunks_bound(2), 49);
        assert_eq!(sent_chunks_bound(32), 67 * 67);
        // A set flooded far past the window prunes back to the bound: first
        // the exact `leaving` pass the stream runs, then the explicit
        // retain invariant — the result never exceeds one bounding box.
        let window = ChunkWindow {
            center: (0, 0),
            radius: 2,
        };
        let mut sent: std::collections::HashSet<(i32, i32)> = std::collections::HashSet::new();
        for x in -60..60 {
            for z in -60..60 {
                sent.insert((x, z));
            }
        }
        assert!(sent.len() > sent_chunks_bound(window.radius));
        for c in window.leaving(None, &sent) {
            sent.remove(&c);
        }
        if sent.len() > sent_chunks_bound(window.radius) {
            sent.retain(|&c| window.contains(c));
        }
        assert!(sent.len() <= sent_chunks_bound(window.radius));
        assert!(sent.iter().all(|&c| window.contains(c)));
    }
}

#[cfg(test)]
mod chunk_sock_tests {
    use super::*;

    fn socket_pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let client = TcpStream::connect(listener.local_addr().expect("addr")).expect("connect");
        let (server, _) = listener.accept().expect("accept");
        (client, server)
    }

    /// The W12 close-detection contract: the chunk pump's ticket waits re-probe
    /// the peer through `ChunkSock`, so an orderly close must surface as
    /// `peer_socket_open == false` while an open quiet peer stays `true`.
    #[test]
    fn peer_socket_open_tracks_peer_close() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let (client, server) = socket_pair();
        // Keep the probe itself bounded: a quiet open peer answers
        // WouldBlock/TimedOut, which still counts as alive.
        client.set_read_timeout(Some(Duration::from_millis(50))).ok();
        let sock = Mutex::new(client);
        let mut csock = ChunkSock::Locked(&sock);
        assert!(peer_socket_open(&mut csock), "open peer must probe alive");
        server.shutdown(std::net::Shutdown::Both).ok();
        for _ in 0..100 {
            if !peer_socket_open(&mut csock) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("peer close was not observed through ChunkSock::Locked");
    }

    #[test]
    fn chunk_sock_raw_borrows_the_stream() {
        let (client, _server) = socket_pair();
        client.set_read_timeout(Some(Duration::from_millis(50))).ok();
        let mut raw = client;
        let mut csock = ChunkSock::Raw(&mut raw);
        assert!(peer_socket_open(&mut csock));
    }
}


// === Consolidated from play_protocol_tests_part_04.rs ===

#[cfg(test)]
mod chunk_warm_delivery_tests {
    use super::*;

    /// The post-`Uncached` state the warm pass must not retire: emitters are
    /// recorded (neighbour light reads them) but no frame was cached, so the
    /// column still owes the sender a build probe.
    #[test]
    fn uncached_resolution_rearms_the_column_for_a_frame_rebuild() {
        let mut warm_state = HashMap::new();
        let mut gen = GenSources::new();
        let c = (4, -7);
        let emitters = vec![((1, 2, 3), 15u8)];
        let outcome = FrameOutcome::Uncached {
            packet: vec![0x27],
            own_emitters: emitters.clone(),
        };
        harvest_warm_outcome(&mut warm_state, &mut gen, DimId::Overworld, c, &outcome, 100);
        assert_eq!(gen.get(&c), Some(&emitters));
        let entry = warm_state
            .get(&c)
            .expect("an uncached frame still owes the sender a build");
        assert!(entry.ticket.is_none());
        assert_eq!(entry.attempted, Some(100));
        // Emitters alone must not satisfy the probe gate: inside the retry
        // cadence the column defers, past it the cache is probed again —
        // the arm the old `gen`-skip defeated.
        assert!(!warm_probe_due(warm_state.get(&c), 100 + WARM_RETRY_TICKS - 1));
        assert!(warm_probe_due(warm_state.get(&c), 100 + WARM_RETRY_TICKS));
    }

    #[test]
    fn cached_resolution_leaves_no_rebuild_debt() {
        let mut warm_state = HashMap::new();
        let mut gen = GenSources::new();
        harvest_warm_outcome(
            &mut warm_state,
            &mut gen,
            DimId::Overworld,
            (1, 2),
            &FrameOutcome::Cached {
                frame: Arc::from([]),
                own_emitters: Vec::new(),
                compression: None,
            },
            7,
        );
        assert!(warm_state.is_empty());
        assert_eq!(gen.get(&(1, 2)), Some(&Vec::new()));
        // A declined or failed build resolves `None` and is filtered by the
        // caller before this helper; with no entry the next pass probes
        // fresh — the column is owed a verification, never assumed resolved.
        assert!(warm_probe_due(None, 8));
    }

    /// The eviction-before-first-send guard, at the state-machine level: a
    /// warm column must ALWAYS have a scheduled re-validation — a live ticket
    /// or a `WARM_RETRY_TICKS` recheck — unless it has left the warm set.
    /// `gen` emitters are recorded on hits and builds and outlive the cache
    /// entry, so they are never consulted: the old gate read
    /// `emitters_known == true` as "the lookup hit, resolved" and skipped the
    /// probe forever, which is exactly how a `ChunkPacketCache` eviction
    /// stranded a gen-covered column in `pendingChunks`.
    #[test]
    fn every_warm_state_keeps_a_scheduled_revalidation() {
        // A verified cache Hit leaves the recheck tombstone: deferred inside
        // the cadence, due past it — the probe that would notice an
        // eviction.
        let mut warm_state = HashMap::new();
        let c = (3, -9);
        rearm_warm_recheck(&mut warm_state, DimId::Overworld, c, 100);
        let entry = warm_state.get(&c).expect("a hit still owes re-validation");
        assert!(entry.ticket.is_none());
        assert!(!warm_probe_due(Some(entry), 100 + WARM_RETRY_TICKS - 1));
        assert!(warm_probe_due(Some(entry), 100 + WARM_RETRY_TICKS));

        // The re-probe misses (the frame was evicted): the Miss arm queues a
        // build, and a declined pool leaves the same recheck tombstone — the
        // debt persists until a frame actually lands.
        warm_state.insert(
            c,
            ChunkWarmEntry {
                dim: DimId::Overworld,
                attempted: Some(110),
                ticket: None,
                gen_ticket: None,
                ready: None,
            },
        );
        assert!(!warm_probe_due(warm_state.get(&c), 110 + WARM_RETRY_TICKS - 1));
        assert!(warm_probe_due(warm_state.get(&c), 110 + WARM_RETRY_TICKS));

        // A gen-only entry (never frame-probed yet) is due immediately even at tick 0.
        let unprobed = ChunkWarmEntry {
            dim: DimId::Overworld,
            attempted: None,
            ticket: None,
            gen_ticket: None,
            ready: None,
        };
        assert!(warm_probe_due(Some(&unprobed), 0));

        // No record at all — first sight, post-retain re-entry, or the tick
        // after a `Cached`/failed harvest — is always due, emitters or not.
        // Under the old gate `warm_probe_due(None, true, _)` returned false
        // and the column never probed again.
        assert!(warm_probe_due(None, 0));
        assert!(warm_probe_due(None, u64::MAX));

        // An in-flight ticket always defers. The job's generation tag is
        // deliberately stale so the worker declines before touching the
        // world — the ticket only has to exist, not produce a frame.
        let ticket = chunk_frame_pool()
            .request(
                (DimId::Overworld, i32::MAX, i32::MAX, false, u64::MAX),
                FrameJob {
                    plan: ChunkFramePlan {
                        key: (DimId::Overworld, i32::MAX, i32::MAX, false),
                        generation: u64::MAX,
                        revision: 0,
                        entities: Vec::new(),
                    },
                    gen: GenSources::new(),
                    compression: None,
                    gen_ticket: None,
                },
            )
            .expect("the delivery pool accepts within its cap");
        let inflight = ChunkWarmEntry {
            dim: DimId::Overworld,
            attempted: Some(0),
            ticket: Some(ticket),
            gen_ticket: None,
            ready: None,
        };
        assert!(!warm_probe_due(Some(&inflight), u64::MAX));
    }
}

/// The eviction guard end to end: a warm `Hit` leaves the recheck tombstone,
/// a real `ChunkPacketCache` LRU eviction then re-arms a pool build on the
/// retry cadence, and the rebuilt frame resolves the way `select_batch`'s
/// cache-only lookup needs it — the column is never left gen-covered but
/// uncached. Runs the production `warm_chunk_frames` against a client
/// fixture and the shared cache, not a helper simulation.
#[cfg(all(test, megu_vanilla_data))]
mod chunk_warm_eviction_tests {
    use super::*;

    #[test]
    fn evicted_unsent_frame_rearms_and_rebuilds_instead_of_stranding() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        crate::test_support::require_vanilla_data();
        let _guard = WORLD_TEST_LOCK.lock_unpoison();
        let _gen_guard = crate::worldgen::lock_gen_for_tests();
        assert!(worldgen::init(0, crate::name_to_state), "overworld");
        let dim = DimId::Overworld;
        clear_chunk_caches_for_tests();
        chunk_packet_cache()
            .lock_unpoison()
            .clear();

        // The warm halo of the window's only unsent column: `(0, 0)` unsent,
        // its eight neighbours already delivered.
        let columns = [
            (-1, -1),
            (-1, 0),
            (-1, 1),
            (0, -1),
            (0, 0),
            (0, 1),
            (1, -1),
            (1, 0),
            (1, 1),
        ];
        let target = (0i32, 0i32);

        // Reach the state the warm pass converges to — every halo column's
        // frame cached under the revision the client's fully-covered `gen`
        // implies — by driving the same inline build `run_frame_job`
        // performs, synchronously. Unsettled live light makes `map_chunk_sig`
        // read neighbour emitters, so revisions move while coverage grows;
        // looping until a probe pass sees all Hits is the convergence the
        // async warm loop reaches over several ticks.
        let mut seed_gen = GenSources::new();
        for _ in 0..20 {
            let mut probe = seed_gen.clone();
            let mut all_hit = true;
            for &(cx, cz) in &columns {
                all_hit &= matches!(
                    chunk_frame_lookup(None, &mut probe, dim, cx, cz, false),
                    ChunkFrameLookup::Hit(_)
                );
            }
            if all_hit {
                break;
            }
            for &(cx, cz) in &columns {
                let _ = cached_chunk_frame(None, &mut seed_gen, dim, cx, cz, false);
            }
        }
        {
            let mut probe = seed_gen.clone();
            for &(cx, cz) in &columns {
                assert!(
                    matches!(
                        chunk_frame_lookup(None, &mut probe, dim, cx, cz, false),
                        ChunkFrameLookup::Hit(_)
                    ),
                    "warm column ({cx}, {cz}) must be cached at the covered revision"
                );
            }
        }

        let (client, _peer) = crate::effect_tests::client_pair();
        client.chunks_state.lock_unpoison().gen_sources = seed_gen;
        {
            let mut sent = client.chunks_guard();
            for &(cx, cz) in &columns {
                if (cx, cz) != target {
                    sent.insert((cx, cz));
                }
            }
        }
        let window = ChunkWindow::at(0.0, 0.0, 0);

        // Pass one: every warm column Hits — and each Hit must leave a
        // recheck tombstone, not retire the column. Emitters stay recorded:
        // the column is gen-covered while its frame is only *currently*
        // cached, which is exactly what the old gate mistook for resolved.
        warm_chunk_frames(
            &client,
            dim,
            window,
            false,
            true,
            (0.0, 0.0),
            &mut megu_core::coords::CoordSet::default(),
        );
        {
            let warm = client.chunk_warm_guard();
            let entry = warm
                .get(&target)
                .expect("a verified hit still owes re-validation");
            assert!(entry.ticket.is_none(), "a hit arms no build");
        }
        assert!(
            client
                .chunks_state.lock_unpoison().gen_sources.contains_key(&target),
            "the hit keeps the emitters the eviction will outlive"
        );

        // Evict for real: fill the shared cache past capacity with
        // foreign-dimension filler so the LRU drops every warm frame — the
        // same pressure other clients' builds exert in production.
        let generation = current_gen_seq();
        {
            let mut cache = chunk_packet_cache()
                .lock_unpoison();
            for i in 0..connection_limits::CHUNK_PACKET_CACHE_CAP {
                cache.insert(
                    generation,
                    (DimId::End, 10_000 + i as i32, 0, false),
                    0,
                    Vec::new(),
                    vec![0u8; 8],
                );
            }
            // The fillers landed under the live generation — a generation
            // bump would have cleared the map wholesale instead, which is a
            // different mechanism than the LRU eviction under test.
            assert!(
                cache
                    .frame(generation, (DimId::End, 10_000, 0, false), 0, None)
                    .is_some(),
                "filler frames must share the live generation"
            );
        }
        // The stranded precondition, asserted: `gen` still records the
        // column's emitters while the shared cache no longer holds the
        // frame — `select_batch`'s Hit-only resolve would Miss forever
        // without the re-arm.
        {
            let mut gen = client.gen_sources_guard();
            assert!(gen.contains_key(&target), "the column stays gen-covered");
            assert!(
                matches!(
                    chunk_frame_lookup(None, &mut gen, dim, target.0, target.1, false),
                    ChunkFrameLookup::Miss(_)
                ),
                "the eviction must actually drop the frame"
            );
        }

        // Past the recheck cadence the warm pass must notice the eviction:
        // the probe misses and a rebuild is queued — the arm the old
        // gen-skip defeated. The neighbours re-arm alongside; only the
        // target's resolution is asserted.
        TICK_IDX.fetch_add(WARM_RETRY_TICKS + 1, Ordering::Relaxed);
        warm_chunk_frames(
            &client,
            dim,
            window,
            false,
            true,
            (0.0, 0.0),
            &mut megu_core::coords::CoordSet::default(),
        );
        let ticket = {
            let warm = client.chunk_warm_guard();
            warm.get(&target)
                .and_then(|e| e.ticket.clone())
                .expect("an evicted frame re-arms a build on the retry cadence")
        };
        let outcome = ticket
            .wait_timeout(Duration::from_secs(60))
            .expect("the rebuild resolves")
            .expect("the rebuild succeeds");
        assert!(
            matches!(&*outcome, FrameOutcome::Cached { .. }),
            "a static world rebuilds cacheable"
        );

        // The next pass harvests the ticket and re-verifies: the frame is
        // back in the shared cache, so the sender's cache-only resolve hits
        // — the column is no longer pending forever.
        warm_chunk_frames(
            &client,
            dim,
            window,
            false,
            true,
            (0.0, 0.0),
            &mut megu_core::coords::CoordSet::default(),
        );
        {
            let mut gen = client.gen_sources_guard();
            assert!(
                matches!(
                    chunk_frame_lookup(None, &mut gen, dim, target.0, target.1, false),
                    ChunkFrameLookup::Hit(_)
                ),
                "the rebuilt frame resolves — the column is not stranded pending"
            );
        }
        {
            let warm = client.chunk_warm_guard();
            let entry = warm
                .get(&target)
                .expect("the re-verified column keeps its recheck");
            assert!(entry.ticket.is_none());
        }
    }
}


// === Consolidated from play_protocol_tests_part_05.rs ===

/// The admission and bounded-wait contract of `sendNextChunks`, driven through
/// the production pass instead of a helper simulation: a column inside the
/// player's window is admitted because the *column* exists for this client, and
/// a column the sender still cannot deliver is reported and forced rather than
/// silently withheld.
#[cfg(all(test, megu_vanilla_data))]
#[path = "chunk_delivery_admission_tests.rs"]
mod chunk_delivery_admission_tests;


// === Consolidated from play_protocol_tests_part_06.rs ===

#[cfg(test)]
mod spawn_info_dim_tests {
    use super::*;

    /// The four single-byte flags after the seed: gamemode, previous gamemode,
    /// isDebug, isFlat.
    fn flag_bytes(info: &[u8]) -> [u8; 4] {
        let mut b = info;
        let _dim_type = read_varint(&mut b);
        let name_len = read_varint(&mut b).expect("dimension name length") as usize;
        b = &b[name_len..];
        b = &b[8..]; // seed
        [b[0], b[1], b[2], b[3]]
    }

    /// Vanilla sends `BiomeManager.obfuscateSeed(seed)`; the live 1.21.1 server
    /// answers 293737985876514017 for level seed 12345.
    #[test]
    fn spawn_info_carries_the_obfuscated_level_seed() {
        let _world = crate::world_guard();
        let prev = WORLD_SEED.swap(12345, Ordering::Relaxed);
        let info = spawn_info_dim(DimId::Overworld, 0);
        WORLD_SEED.store(prev, Ordering::Relaxed);
        let mut b = &info[..];
        let _dim_type = read_varint(&mut b);
        let name_len = read_varint(&mut b).expect("dimension name length") as usize;
        b = &b[name_len..];
        let hashed = i64::from_be_bytes(b[..8].try_into().expect("seed bytes"));
        assert_eq!(hashed, 293737985876514017);
    }

    #[test]
    fn spawn_info_is_flat_only_for_flat_generators() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        for dim in DimId::all_registered() {
            assert_eq!(
                flag_bytes(&spawn_info_dim(dim, 0)),
                [0, 255, 0, 0],
                "{dim:?}: normal worlds must not claim isFlat"
            );
        }
    }

    /// `CommonPlayerSpawnInfo.isFlat` is the level-data flag
    /// (`WorldData.isFlatWorld`), so a `minecraft:flat` overworld preset flips
    /// it for every dimension's spawn info — the byte the official server sent
    /// `true` for in the `level-type=minecraft\:flat` evidence.
    #[test]
    fn spawn_info_is_flat_follows_the_overworld_preset() {
        let _world = crate::world_guard();
        let gen = worldgen::OverworldGenerator::Flat(worldgen::FlatOverworld {
            layers: vec![(1, 4)],
            layer_blocks: vec!["minecraft:bedrock".to_string()],
            biome: "minecraft:plains".to_string(),
            biome_id: 0,
            lakes: false,
            features: false,
            structure_overrides: vec![],
        });
        assert!(worldgen::init_overworld(1, crate::name_to_state, gen));
        for dim in DimId::all_registered() {
            assert_eq!(
                flag_bytes(&spawn_info_dim(dim, 0)),
                [0, 255, 0, 1],
                "{dim:?}: a flat overworld reports isFlat on every dimension"
            );
        }
        worldgen::reset_dimension_registry();
    }
}
