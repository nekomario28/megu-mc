/// Cancel any active item use (shield blocking, eating, bow/crossbow/trident
/// draw, and their tick/hand tracking) when the player switches hotbar slots,
/// matching vanilla `ServerGamePacketListenerImpl::handleSetCarriedItem`.
fn cancel_active_item_use(me: &Client) {
    *me.blocking.lock().unwrap_or_else(|e| e.into_inner()) = false;
    me.eat_start.lock().unwrap_or_else(|e| e.into_inner()).take();
    me.bow_draw.lock().unwrap_or_else(|e| e.into_inner()).take();
    item_use_start_ticks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&me.eid);
    let _ = stop_active_item_use(me);
}

fn play_c2s_held_item_slot(cx: &mut PlayPacketContext<'_>, b: &[u8]) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    let mut held_slot = *cx.held_slot;
    // held_item_slot: i16 — `EntityEquipment.setChanged` for the
    // new main hand is emitted by the loop-head equipment diff.
    if let Ok(raw) = <[u8; 2]>::try_from(b) {
        let next_slot = i16::from_be_bytes(raw);
        if (0..=8).contains(&next_slot) {
            if next_slot != held_slot {
                cancel_active_item_use(&me);
            }
            held_slot = next_slot;
            *me.held.lock().unwrap_or_else(|e| e.into_inner()) = held_slot;
            sync_main_hand_attack_ticker(&me);
            // `MapItem.inventoryTick` needs no help here: the per-tick pass in
            // `map_inventory_tick` already tracks the map in this slot, and the
            // selection change only decides which slot it reads next tick.
        }
    }
    *cx.held_slot = held_slot;
    PlayPacketControl::Handled
}

fn play_c2s_pick_item(cx: &mut PlayPacketContext<'_>, b: &[u8]) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    if me.is_spectator() || *me.hp.lock().unwrap_or_else(|e| e.into_inner()) <= 0.0 {
        return PlayPacketControl::Handled;
    }
    let mut held_slot = *cx.held_slot;
    let prev_held = held_slot;
    // ServerboundPickItemPacket: one VarInt `slot` — an
    // `Inventory.items` index the client already resolved
    // (0..=8 hotbar, 9..=35 main inventory). The server runs
    // `Inventory.pickSlot`; out-of-range values drop fail-closed.
    let mut sl = b;
    if let Some(slot) = read_varint(&mut sl) {
        pick_item(&me, &mut held_slot, slot);
        if held_slot != prev_held {
            cancel_active_item_use(&me);
        }
        sync_main_hand_attack_ticker(&me);
    }
    *cx.held_slot = held_slot;
    PlayPacketControl::Handled
}

fn play_c2s_recipe_book_change_settings(
    cx: &mut PlayPacketContext<'_>,
    b: &[u8],
) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    // ServerboundRecipeBookChangeSettingsPacket
    let mut sl = b;
    if let Some(s) = decode_recipe_book_change_settings(&mut sl) {
        recipe_books()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(me.uuid)
            .or_default()
            .apply_book_settings(s.book_type, s.book_open, s.filter_active);
    }
    PlayPacketControl::Handled
}

fn play_c2s_recipe_book_seen_recipe(cx: &mut PlayPacketContext<'_>, b: &[u8]) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    // ServerboundRecipeBookSeenRecipePacket
    let mut sl = b;
    if let Some(id) = decode_recipe_book_seen_recipe(&mut sl) {
        recipe_books()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(me.uuid)
            .or_default()
            .seen_recipe(&id);
    }
    PlayPacketControl::Handled
}

fn play_c2s_place_recipe(cx: &mut PlayPacketContext<'_>, b: &[u8]) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    // ServerboundPlaceRecipePacket
    let mut sl = b;
    if let Some(place) = decode_place_recipe(&mut sl) {
        place_live_recipe(&me, &place);
    }
    PlayPacketControl::Handled
}

/// `ServerGamePacketListenerImpl.r`: the creative negative-slot drop budget —
/// a 200-tick credit that each drop charges 20 against and that decays 1 per
/// tick, so a burst of ten drops is followed by roughly one per twenty ticks.
/// Vanilla keeps the counter on the listener, so the map is keyed by entity id and the
/// decay clock is the monotonic server tick index, never wall time.
static CREATIVE_DROP_STATE: std::sync::OnceLock<Mutex<HashMap<i32, (i32, u64)>>> =
    std::sync::OnceLock::new();
const CREATIVE_DROP_PLAYERS: usize = 256;
/// A stored budget cannot outlive its decay: the largest charge is below 256
/// ticks, so an entry unseen for longer is already back at zero credit used.
const CREATIVE_DROP_IDLE_TICKS: u64 = 256;
fn creative_drop_throttle_allows(eid: i32) -> bool {
    let now = TICK_IDX.load(Ordering::Relaxed);
    let mut states = CREATIVE_DROP_STATE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if states.len() > CREATIVE_DROP_PLAYERS {
        states.retain(|_, (_, last)| now.saturating_sub(*last) <= CREATIVE_DROP_IDLE_TICKS);
    }
    let st = states.entry(eid).or_insert((0, now));
    let elapsed = now.saturating_sub(st.1).min(i32::MAX as u64) as i32;
    st.0 = st.0.saturating_sub(elapsed);
    st.1 = now;
    if st.0 < 200 {
        st.0 += 20;
        true
    } else {
        false
    }
}

fn play_c2s_set_creative_slot(cx: &mut PlayPacketContext<'_>, b: &[u8]) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    // set_creative_slot: slot i16 + slot data (alive creative only)
    if b.len() >= 3
        && *me.gm.lock().unwrap_or_else(|e| e.into_inner()) == 1
        && *me.hp.lock().unwrap_or_else(|e| e.into_inner()) > 0.0
    {
        let Some((slot, mut st)) = slot_read_wire(b) else {
            return PlayPacketControl::Skip;
        };
        // `handleSetCreativeModeSlot`: negative slots drop the stack under a
        // throttle instead of storing; slots 0 and 46+ are rejected; a stack
        // over its max stack size is voided, never clamped.
        let negative = slot < 0;
        if slot >= 0 && !creative_inventory_slot(slot) {
            return PlayPacketControl::Skip;
        }
        // fail-closed bomb guard: a stack whose added components
        // exceed the wire bound is dropped before it can be
        // stored, echoed, or re-broadcast through drops/pickups
        if !creative_slot_acceptable(&st) {
            return PlayPacketControl::Skip;
        }
        let count_ok = st.1 == 0 || i64::from(st.1) <= item_stack_max(st.0, &st.2);
        if !count_ok {
            return PlayPacketControl::Skip;
        }
        // MEGA-W2 §3.1: `ac_sanitize_creative_item` clamps the
        // count for everyone and strips dangerous NBT-bearing
        // components (command/spawner/spawn data, attribute
        // modifiers) from non-operator submissions — run BEFORE the
        // negative-slot drop path so dropped items are sanitized too.
        ac_sanitize_creative_item(&mut st, client_permission_level(&me));
        if negative {
            if st.1 > 0 && creative_drop_throttle_allows(me.eid) {
                let dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
                let (px, py, pz, ..) = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
                drop_live_stack_dim(dim, (px, py + 1.3, pz), st);
            }
            return PlayPacketControl::Handled;
        }
        // Menu slots 1-4 are the 2x2 crafting grid, which lives in `me.craft`,
        // not the flat `me.inv` map every other slot uses.
        if (1..=4).contains(&slot) {
            let mut grid = me.craft.lock().unwrap_or_else(|e| e.into_inner());
            if st.1 > 0 {
                grid.insert(slot, st.clone());
            } else {
                grid.remove(&slot);
            }
        } else {
            let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
            if st.1 > 0 {
                inv.insert(slot, st.clone());
            } else {
                inv.remove(&slot);
            }
        }
        {
            let iv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
            *me.armor_pts.lock().unwrap_or_else(|e| e.into_inner()) = armor_pts_of(&iv);
        }
        // echo container set_slot (0x15): window 0 echoes carry the
        // shared inventory counter (`incrementStateId`), not 0.
        let mut p = vec![0u8];
        write_varint(&mut p, i64::from(inv_state_next(&me)));
        p.extend_from_slice(&slot.to_be_bytes());
        p.extend_from_slice(&slot_wire(&st));
        let _ = send_packet(
            &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
            0x15,
            p,
        );
    }
    PlayPacketControl::Handled
}

fn play_c2s_container_button_click(cx: &mut PlayPacketContext<'_>, b: &[u8]) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    let mut payload = b;
    if let (Some(window), Some(button)) = (
        read_protocol_i32(&mut payload),
        read_protocol_i32(&mut payload),
    ) {
        if payload.is_empty() {
            with_save_guard(|| live_enchant_button(&me, window, button));
        }
    }
    PlayPacketControl::Handled
}

fn play_c2s_anvil_rename(cx: &mut PlayPacketContext<'_>, b: &[u8]) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    let mut payload = b;
    if let Some(length) = read_protocol_i32(&mut payload) {
        if (0..=150).contains(&length) && payload.len() == length as usize {
            if let Ok(name) = std::str::from_utf8(payload) {
                with_save_guard(|| live_anvil_rename(&me, name));
            }
        }
    }
    PlayPacketControl::Handled
}

fn play_c2s_select_trade(cx: &mut PlayPacketContext<'_>, b: &[u8]) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    if let Some(index) = decode_select_trade(b) {
        with_save_guard(|| live_select_trade(&me, index));
    }
    PlayPacketControl::Handled
}

fn play_c2s_set_beacon_effect(cx: &mut PlayPacketContext<'_>, b: &[u8]) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    // set_beacon_effect: Optional<varint> primary, Optional<varint>
    // secondary — mob-effect registry ids, not BeaconEffect ordinals.
    let mut sl = b;
    let opt = |sl: &mut &[u8]| -> Option<Option<i64>> {
        match *sl.first()? {
            0 => {
                *sl = &sl[1..];
                Some(None)
            }
            1 => {
                *sl = &sl[1..];
                read_varint(sl).map(Some)
            }
            _ => None,
        }
    };
    let Some(primary) = opt(&mut sl) else {
        return PlayPacketControl::Skip;
    };
    let Some(secondary) = opt(&mut sl) else {
        return PlayPacketControl::Skip;
    };
    let primary = primary.and_then(beacon_effect_from_wire);
    let secondary = secondary.and_then(beacon_effect_from_wire);
    let dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((bdim, bx, by, bz)) = live_beacon_anchor(&me, dim) {
        let (applied, resync_held) = with_save_guard(|| {
            if let Some(confirmed) =
                live_confirm_beacon_menu(&me, (bdim, bx, by, bz), primary, secondary)
            {
                return (confirmed, false);
            }
            let Some(reg) = crate::block_registry::breg() else {
                return (false, false);
            };
            let state = block_at_dim(bdim, bx, by, bz);
            let mut store = live_block_entities()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let Some(LiveBlockEntity::Beacon(beacon)) = store.at(reg, (bdim, bx, by, bz), state)
            else {
                return (false, false);
            };
            let held_slot =
                held_player_menu_slot(*me.held.lock().unwrap_or_else(|e| e.into_inner()));
            let stack = me
                .inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&held_slot)
                .cloned()
                .unwrap_or_default();
            let mut payment = BlockEntityItem::from_stack(&stack);
            if !beacon.confirm(primary, secondary, &mut payment) {
                return (false, false);
            }
            map_take(
                &mut me.inv.lock().unwrap_or_else(|e| e.into_inner()),
                held_slot,
                1,
            );
            (true, true)
        });
        if applied {
            // The beacon's changed state is the confirmation: the
            // updated block-entity data goes out to every holder of
            // its chunk, matching sendBlockUpdated.
            if let Some((_, tag)) = live_block_entity_snapshot((bdim, bx, by, bz)) {
                if let Ok(nbt) = crate::nbt::write_network_nbt(&tag) {
                    let state = block_at_dim(bdim, bx, by, bz);
                    // The type id comes from the same pinned
                    // `block_entity_facts` table the chunk packet reads. A pack
                    // without that row cannot name the type, and guessing a
                    // registry id would make the client construct the wrong
                    // block entity: fail closed and say which link is missing
                    // instead of shipping a literal.
                    let type_id = crate::block_registry::block_entity_facts()
                        .and_then(|facts| facts.state_entry(state))
                        .map(|(type_id, _)| type_id);
                    let Some(ty) = type_id else {
                        eprintln!(
                            "megu: beacon block update at {bx} {by} {bz} dropped: the pinned \
                             block-entity facts table has no type row for block state {state} \
                             (regenerate it with tools/block_entity_facts_from_jar.py)"
                        );
                        return PlayPacketControl::Handled;
                    };
                    let mut pkt = Vec::new();
                    write_pos(&mut pkt, bx, by, bz);
                    write_varint(&mut pkt, i64::from(ty));
                    pkt.extend_from_slice(&nbt);
                    broadcast_chunk_dim_packet(bdim, bx >> 4, bz >> 4, 0x07, &pkt);
                    if resync_held {
                        held_slot_resync(&me);
                    }
                }
            }
        }
    }
    PlayPacketControl::Handled
}

fn play_c2s_close_window(cx: &mut PlayPacketContext<'_>, b: &[u8]) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    if let Some(id) = live_menu_id(&me) {
        if b == [id] {
            close_live_menu_id(&me, Some(id), false, true);
        }
        return PlayPacketControl::Skip;
    }
    if b.first().is_some_and(|&id| id >= 4) {
        return PlayPacketControl::Skip;
    }
    // close_window
    // `AbstractContainerMenu.removed` -> `Container.stopOpen`: the opener
    // counters drop and each half that moved broadcasts its BlockEvent.
    let chest_window = client_open_window_and_anchor(&me);
    if let Some((open, anchor)) = chest_window {
        let audience = client_snapshot();
        let cdim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
        let halves = client_window_halves_dim(open, anchor, cdim);
        let before = chest_opener_snapshot_dim(&audience, &halves);
        *me.open_chest.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *me.chest_sync.lock().unwrap_or_else(|e| e.into_inner()) = None;
        sync_chest_openers_dim(&audience, &before);
    }
    *me.open_chest.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *me.chest_sync.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *me.open_furnace.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *me.open_table.lock().unwrap_or_else(|e| e.into_inner()) = false;
    beacon_menu_anchors()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&me.eid);
    {
        // vanilla containerMenu.removed: the carried stack is
        // thrown into the world, crafting grid goes back to inv
        let cur = std::mem::take(&mut *me.cursor.lock().unwrap_or_else(|e| e.into_inner()));
        if cur.1 > 0 {
            let dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
            let (px, py, pz, ..) = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
            spawn_drop_in_dim(
                Drop {
                    eid: NEXT_EID.fetch_add(1, Ordering::SeqCst),
                    x: px,
                    y: py + 1.3,
                    z: pz,
                    item: cur.0,
                    cnt: cur.1,
                    comps: cur.2,
                    age: -(server_ticks(40) as i32), // pickup delay: 2s already elapsed,
                    target: None,
                    thrower: None,
                },
                dim,
            );
        }
        let mut leftovers = Vec::new();
        {
            let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
            for g in [&me.craft, &me.craft9] {
                leftovers.extend(return_crafting_grid_to_inventory(
                    &mut inv,
                    &mut g.lock().unwrap_or_else(|e| e.into_inner()),
                ));
            }
        }
        return_live_inputs(&me, leftovers);
        *me.drag.lock().unwrap_or_else(|e| e.into_inner()) = (-1, Vec::new());
    }
    PlayPacketControl::Handled
}

/// The container half's row count when `open` is a Shulker Box block's window, the
/// only menu whose container slots refuse nested shulker boxes.
///
/// `ShulkerBoxBlock.use` opens `ShulkerBoxMenu`; this port opens it on the chest
/// window (id 1: 27 container slots above the 36 inventory slots), so the block
/// behind the window key is what says which menu is on screen. A double chest key
/// names two halves and is never a shulker box, and any other window answers `None`.
fn open_shulker_window_rows(open: (ContainerKey, Option<ContainerKey>)) -> Option<i16> {
    let (ContainerKey::Block((dim, x, y, z)), None) = open else {
        return None;
    };
    breg()?
        .name_of(block_at_dim(dim, x, y, z))
        .ends_with("shulker_box")
        .then_some(27)
}

/// Vanilla 1.21.1 `AbstractFurnaceMenu.stillValid` -> `Container.stillValidBlockEntity`
/// (`Player.canInteractWithBlock(pos, 4.0)`): same dimension, block is still a
/// furnace/blast_furnace/smoker in the block registry, and within reach.
fn furnace_still_valid(c: &Client, fp: DimBlockPos) -> bool {
    if *c.dim.lock().unwrap_or_else(|e| e.into_inner()) != fp.0 {
        return false;
    }
    let block_ok = breg().is_some_and(|reg| {
        furnace_kind_name(reg.name_of(block_at_dim(fp.0, fp.1, fp.2, fp.3))).is_some()
    });
    block_ok && can_interact_with_block(c, (fp.1, fp.2, fp.3), 4.0)
}

/// Close a client's open furnace window (id 2) cleanly by clearing server state
/// and emitting `ClientboundContainerClosePacket` (`0x12`).
fn close_furnace_window(c: &Client) {
    *c.open_furnace.lock().unwrap_or_else(|e| e.into_inner()) = None;
    if let Ok(mut sock) = c.sock.lock() {
        let _ = send_packet(&mut sock, 0x12, vec![2u8]);
    }
}

/// Broadcast furnace slot and property updates to every other live viewer of
/// `fp`, and close any viewer whose open menu no longer passes `stillValid`.
fn sync_furnace_viewers(
    fp: DimBlockPos,
    exclude_eid: i32,
    slots: &[Stack; 3],
    props: (i32, i32, i32, i32),
) {
    for viewer in client_snapshot() {
        if *viewer.open_furnace.lock().unwrap_or_else(|e| e.into_inner()) != Some(fp) {
            continue;
        }
        if !furnace_still_valid(&viewer, fp) {
            close_furnace_window(&viewer);
            continue;
        }
        if viewer.eid == exclude_eid {
            continue;
        }
        for (wsl, st) in slots.iter().enumerate() {
            resync_slot(&viewer, 2, wsl as i16, st);
        }
        send_furnace_progress(&viewer, props.0, props.1, props.2, props.3);
    }
}

fn play_c2s_window_click_mode0(
    me: &Arc<Client>,
    slot: i16,
    btn: u8,
    click_tail: &[u8],
) -> PlayPacketControl {
    // `doClick`'s PICKUP arm only accepts buttons 0 and 1; any other button
    // makes the whole click a no-op before any slot is touched.
    if btn > 1 {
        return PlayPacketControl::Handled;
    }
    let chest_pos = *me.open_chest.lock().unwrap_or_else(|e| e.into_inner());
    let shulker_rows = chest_pos.and_then(open_shulker_window_rows);
    if let Some((cp, cp2)) = chest_pos {
        if !window_live_for(me, (cp, cp2)) {
            invalidate_client_chest_window(&client_snapshot(), me, (cp, cp2));
            return PlayPacketControl::Skip;
        }
        // chest window: single 0-26 chest,27-62 inv | double 0-26 A,27-53 B,54-89 inv
        let rows = if cp2.is_some() { 54i16 } else { 27i16 };
        let mut all = chests().lock().unwrap_or_else(|e| e.into_inner());
        let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
        let mut cur = me.cursor.lock().unwrap_or_else(|e| e.into_inner());
        if slot == -999 {
            if cur.1 > 0 {
                // vanilla: left-click outside = throw whole stack, right-click = one
                let n = if btn == 1 { 1 } else { cur.1 };
                let it = cur.clone();
                if n >= cur.1 {
                    *cur = (0, 0, Vec::new());
                } else {
                    cur.1 -= n;
                }
                let dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
                let (px, py, pz, ..) = {
                    let p = me.pos.lock().unwrap_or_else(|e| e.into_inner());
                    *p
                };
                let d = Drop {
                    eid: NEXT_EID.fetch_add(1, Ordering::SeqCst),
                    x: px,
                    y: py + 1.3,
                    z: pz,
                    item: it.0,
                    cnt: n,
                    comps: it.2.clone(),
                    age: 0,
                    target: None,
                    thrower: Some(me.uuid),
                };
                let cursor = cur.clone();
                drop(cur);
                drop(inv);
                drop(all);
                spawn_drop_in_dim(d, dim);
                resync_slot(me, 255, -1, &cursor);
                return PlayPacketControl::Skip;
            }
        } else if slot >= 0 && slot < rows + 36 {
            let (gslot, gmap): (i16, &mut HashMap<i16, Stack>) = if slot < 27 {
                (slot, all.entry(cp).or_default())
            } else if slot < rows {
                let Some(partner) = cp2 else {
                    return PlayPacketControl::Skip;
                };
                (slot - 27, all.entry(partner).or_default())
            } else {
                (slot - rows + 9, &mut inv)
            };
            // `ShulkerBoxSlot.mayPlace`: a shulker box container refuses shulker box
            // block items, so a click that would carry one in is a no-op — vanilla
            // leaves the slot and the carried stack alone and the client resyncs.
            if shulker_rows.is_some_and(|shulker| slot < shulker)
                && cur.1 > 0
                && !shulker_menu_slot_accepts(cur.0)
            {
                let st = gmap.get(&gslot).cloned().unwrap_or_default();
                let cursor = cur.clone();
                drop(all);
                drop(inv);
                drop(cur);
                send_chest_slot(me, slot, &st);
                resync_slot(me, 255, -1, &cursor);
                return PlayPacketControl::Skip;
            }
            click_slot(gmap, &mut cur, gslot, btn as i8);
            let st = gmap.get(&gslot).cloned().unwrap_or_default();
            let cursor = cur.clone();
            drop(all);
            drop(inv);
            drop(cur);
            send_chest_slot(me, slot, &st);
            resync_slot(me, 255, -1, &cursor);
            return PlayPacketControl::Skip;
        }
        if slot == -999 {
            let cursor = cur.clone();
            drop(cur);
            drop(inv);
            drop(all);
            resync_slot(me, 255, -1, &cursor);
        }
        return PlayPacketControl::Skip;
    }
    let furnace_pos = *me.open_furnace.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(fp) = furnace_pos {
        if client_snapshot().iter().any(|c| c.eid == me.eid) && !furnace_still_valid(me, fp) {
            close_furnace_window(me);
            return PlayPacketControl::Skip;
        }
        let mut fs = furnaces().lock().unwrap_or_else(|e| e.into_inner());
        let f = fs.entry(fp).or_insert_with(Furnace::empty);
        let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
        let mut cur = me.cursor.lock().unwrap_or_else(|e| e.into_inner());
        let mut furnace_taken: Option<(i64, u8)> = None;
        if slot == -999 {
            if cur.1 > 0 {
                // vanilla: left-click outside = throw whole stack, right-click = one
                let n = if btn == 1 { 1 } else { cur.1 };
                let it = cur.clone();
                if n >= cur.1 {
                    *cur = (0, 0, Vec::new());
                } else {
                    cur.1 -= n;
                }
                let dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
                let (px, py, pz, ..) = {
                    let p = me.pos.lock().unwrap_or_else(|e| e.into_inner());
                    *p
                };
                let d = Drop {
                    eid: NEXT_EID.fetch_add(1, Ordering::SeqCst),
                    x: px,
                    y: py + 1.3,
                    z: pz,
                    item: it.0,
                    cnt: n,
                    comps: it.2.clone(),
                    age: 0,
                    target: None,
                    thrower: Some(me.uuid),
                };
                let cursor = cur.clone();
                drop(cur);
                drop(inv);
                drop(fs);
                spawn_drop_in_dim(d, dim);
                resync_slot(me, 255, -1, &cursor);
                return PlayPacketControl::Skip;
            }
        } else if (0..39).contains(&slot) {
            if slot == 2 {
                // output (`FurnaceResultSlot`, `mayPlace` false): whole stack on
                // left-click with an empty cursor, `(count+1)/2` on right-click,
                // top-up to the item max when the cursor already holds it.
                let take = if btn > 1 || f.output.1 == 0 {
                    0
                } else if cur.1 == 0 {
                    if btn == 0 {
                        f.output.1
                    } else {
                        f.output.1.div_ceil(2)
                    }
                } else if cur.0 == f.output.0 && cur.2 == f.output.2 {
                    f.output.1.min(
                        (item_stack_max(f.output.0, &f.output.2) - i64::from(cur.1)).max(0)
                            as u8,
                    )
                } else {
                    0
                };
                if take > 0 {
                    let (out_item, out_comps) = (f.output.0, f.output.2.clone());
                    f.output.1 -= take;
                    if f.output.1 == 0 {
                        f.output = (0, 0, Vec::new());
                    }
                    f.dirty = true;
                    *cur = (out_item, cur.1 + take, out_comps);
                    // `FurnaceResultSlot.onTake` awards the stored xp once per
                    // take, however many items left the slot.
                    let (px, py, pz, ..) = {
                        let p = me.pos.lock().unwrap_or_else(|e| e.into_inner());
                        *p
                    };
                    furnace_xp_pop(f, px, py, pz);
                    furnace_taken = Some((out_item, take));
                }
            } else if slot == 0 || slot == 1 {
                let m = if slot == 0 { &mut f.input } else { &mut f.fuel };
                let sv = if m.1 == 0 { None } else { Some(m.clone()) };
                let cv = cur.clone();
                // `FurnaceFuelSlot`: `mayPlace` = `isFuel || stack == Items.BUCKET`
                // and `getMaxStackSize` caps the empty bucket at one. The input
                // slot is a plain `Slot` — anything fits at the item max.
                let fuel_slot = slot == 1;
                let may_place = |st: &Stack| {
                    !fuel_slot
                        || st.1 == 0
                        || fuel_ticks(st.0) > 0
                        || st.0 == name_to_item("bucket").unwrap_or(-1)
                };
                let slot_cap = |st: &Stack| -> u8 {
                    if fuel_slot && st.0 == name_to_item("bucket").unwrap_or(-1) {
                        1
                    } else {
                        item_stack_max(st.0, &st.2).min(64) as u8
                    }
                };
                if !may_place(&cv) {
                    // A refused placement is a vanilla no-op: slot and cursor
                    // both stay put.
                } else if btn == 0 {
                    if cv.1 == 0 {
                        if let Some(s) = sv {
                            *cur = s;
                            *m = (0, 0, Vec::new());
                        }
                    } else {
                        let cap = slot_cap(&cv);
                        match sv {
                            None => {
                                let t = cv.1.min(cap);
                                *m = (cv.0, t, cv.2.clone());
                                *cur = if t >= cv.1 {
                                    (0, 0, Vec::new())
                                } else {
                                    (cv.0, cv.1 - t, cv.2)
                                };
                            }
                            Some((si, sc, _cc)) => {
                                if si == cv.0 && _cc == cv.2 {
                                    // Same item: merge up to the slot cap and
                                    // keep the overflow on the cursor.
                                    let room =
                                        (i64::from(slot_cap(&cv)) - i64::from(sc)).max(0) as u8;
                                    let t = cv.1.min(room);
                                    *m = (si, sc + t, _cc);
                                    *cur = if t >= cv.1 {
                                        (0, 0, Vec::new())
                                    } else {
                                        (cv.0, cv.1 - t, cv.2)
                                    };
                                } else if cv.1 <= cap {
                                    // Vanilla swaps only when the carried stack
                                    // fits the slot max; an oversized different
                                    // stack is a no-op.
                                    *m = cv;
                                    *cur = (si, sc, _cc);
                                }
                            }
                        }
                    }
                } else if btn == 1 {
                    if cv.1 == 0 {
                        if let Some((si, sc, _cc)) = sv {
                            let take = sc - sc / 2;
                            *cur = (si, take, _cc.clone());
                            if sc - take == 0 {
                                *m = (0, 0, Vec::new());
                            } else {
                                *m = (si, sc - take, _cc);
                            }
                        }
                    } else {
                        match sv {
                            None => {
                                let placed = 1.min(slot_cap(&cv));
                                if placed > 0 {
                                    *m = (cv.0, placed, cv.2.clone());
                                    *cur = if cv.1 > placed {
                                        (cv.0, cv.1 - placed, cv.2)
                                    } else {
                                        (0, 0, Vec::new())
                                    };
                                }
                            }
                            Some((si, sc, _cc)) => {
                                if si == cv.0
                                    && _cc == cv.2
                                    && sc < slot_cap(&cv)
                                {
                                    *m = (si, sc + 1, _cc);
                                    *cur = if cv.1 > 1 {
                                        (cv.0, cv.1 - 1, cv.2)
                                    } else {
                                        (0, 0, Vec::new())
                                    };
                                }
                            }
                        }
                    }
                }
                f.dirty = true;
                if slot == 0 {
                    f.progress = 0;
                    f.cook_total = furnace_total_ticks(fp, f.input.0);
                }
            } else {
                let islot = slot + 6;
                click_slot(&mut inv, &mut cur, islot, btn as i8);
                *me.armor_pts.lock().unwrap_or_else(|e| e.into_inner()) = armor_pts_of(&inv);
            }
        }
        // Snapshot the changed slots and properties before acquiring the socket mutex.
        let slots = [f.input.clone(), f.fuel.clone(), f.output.clone()];
        let props = (f.burn_left, f.lit_duration, f.progress, f.cook_total);
        let player_slot = (3..39).contains(&slot).then(|| {
            (
                slot,
                inv.get(&(slot + 6)).cloned().unwrap_or((0, 0, Vec::new())),
            )
        });
        let cursor = cur.clone();
        drop(cur);
        drop(inv);
        drop(fs);
        if (0..39).contains(&slot) {
            let mut sock = me.sock.lock().unwrap_or_else(|e| e.into_inner());
            for (wsl, st) in slots.iter().enumerate() {
                let mut p = vec![2u8];
                write_varint(&mut p, i64::from(inv_state_next(me)));
                p.extend_from_slice(&(wsl as i16).to_be_bytes());
                p.extend_from_slice(&slot_wire(st));
                let _ = send_packet(&mut sock, 0x15, p);
            }
            if let Some((slot, st)) = player_slot {
                let mut p = vec![2u8];
                write_varint(&mut p, i64::from(inv_state_next(me)));
                p.extend_from_slice(&slot.to_be_bytes());
                p.extend_from_slice(&slot_wire(&st));
                let _ = send_packet(&mut sock, 0x15, p);
            }
        }
        if slot == -999 || (0..39).contains(&slot) {
            resync_slot(me, 255, -1, &cursor);
        }
        if (0..3).contains(&slot) {
            sync_furnace_viewers(fp, me.eid, &slots, props);
        }
        wake_furnace_at(fp.0, fp.1, fp.2, fp.3);
        if let Some((item, count)) = furnace_taken {
            crafted_take_stats_and_unlock(me, item, count);
            crafted_take_triggers(me);
        }
        return PlayPacketControl::Skip;
    }
    if *me.open_table.lock().unwrap_or_else(|e| e.into_inner()) {
        if slot != -999 && !(0..=45).contains(&slot) {
            return PlayPacketControl::Skip;
        }
        let mut grid = me.craft9.lock().unwrap_or_else(|e| e.into_inner());
        let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
        let mut cur = me.cursor.lock().unwrap_or_else(|e| e.into_inner());
        let mut crafted_take: Option<(i64, u8)> = None;
        if slot == -999 {
            if cur.1 > 0 {
                let n = if btn == 1 { 1 } else { cur.1 };
                let it = cur.clone();
                if n >= cur.1 {
                    *cur = (0, 0, Vec::new());
                } else {
                    cur.1 -= n;
                }
                let dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
                let (px, py, pz, ..) = {
                    let p = me.pos.lock().unwrap_or_else(|e| e.into_inner());
                    *p
                };
                let d = Drop {
                    eid: NEXT_EID.fetch_add(1, Ordering::SeqCst),
                    x: px,
                    y: py + 1.3,
                    z: pz,
                    item: it.0,
                    cnt: n,
                    comps: it.2.clone(),
                    age: 0,
                    target: None,
                    thrower: Some(me.uuid),
                };
                drop(cur);
                drop(grid);
                drop(inv);
                spawn_drop_in_dim(d, dim);
                // spawn streams via interest_tick
                // drop meta streams via interest_tick
                return PlayPacketControl::Skip;
            }
        } else if slot == 0 {
            if let Some((ri, rc, _rc)) = craft3_result(&grid) {
                // ResultSlot (`mayPlace` false): an empty cursor takes the whole
                // result on left-click or `(count+1)/2` on right-click; a cursor
                // holding the same item tops up to its max on either button.
                // Every take fires `onTake` once — one recipe consumed.
                let take = if btn > 1 {
                    0
                } else if cur.1 == 0 {
                    if btn == 0 {
                        rc
                    } else {
                        rc.div_ceil(2)
                    }
                } else if cur.0 == ri && cur.2 == _rc {
                    rc.min(
                        (item_stack_max(ri, &_rc) - i64::from(cur.1)).max(0) as u8,
                    )
                } else {
                    0
                };
                if take > 0 {
                    let overflow = consume_crafting_grid(&mut grid, 1..=9);
                    let selected = *me.held.lock().unwrap_or_else(|e| e.into_inner());
                    let dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
                    let (px, py, pz, ..) = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
                    for mut remainder in overflow {
                        pickup_into_inventory(&mut inv, selected, false, &mut remainder);
                        if remainder.1 > 0 {
                            drop_live_stack_dim(dim, (px, py + 1.3, pz), remainder);
                        }
                    }
                    *cur = (ri, cur.1 + take, _rc.clone());
                    crafted_take = Some((ri, take));
                }
            }
        } else if (1..=9).contains(&slot) {
            click_slot(&mut grid, &mut cur, slot, btn as i8);
        } else if (10..=45).contains(&slot) {
            click_slot(&mut inv, &mut cur, slot - 1, btn as i8);
            *me.armor_pts.lock().unwrap_or_else(|e| e.into_inner()) = armor_pts_of(&inv);
        }
        // echo changed slot + result
        let (it, c, _ce) = if slot == 0 {
            (0, 0, Vec::new())
        } else if (1..=9).contains(&slot) {
            grid.get(&slot).cloned().unwrap_or((0, 0, Vec::new()))
        } else if slot >= 10 {
            inv.get(&(slot - 1)).cloned().unwrap_or((0, 0, Vec::new()))
        } else {
            (0, 0, Vec::new())
        };
        let out = craft3_result(&grid).unwrap_or((0, 0, Vec::new()));
        let grid_snapshot = (slot == 0).then(|| grid.clone());
        drop(grid);
        drop(inv);
        drop(cur);
        if slot >= 0 {
            let mut p = vec![3u8];
            write_varint(&mut p, i64::from(inv_state_next(me)));
            p.extend_from_slice(&slot.to_be_bytes());
            p.extend_from_slice(&slot_wire(&(it, c, _ce)));
            let _ = send_packet(
                &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                0x15,
                p,
            );
        }
        let mut p0 = vec![3u8];
        write_varint(&mut p0, i64::from(inv_state_next(me)));
        p0.extend_from_slice(&0i16.to_be_bytes());
        p0.extend_from_slice(&slot_wire(&out));
        let _ = send_packet(
            &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
            0x15,
            p0,
        );
        if let Some(grid) = grid_snapshot {
            for grid_slot in 1..=9i16 {
                let mut p = vec![3u8];
                write_varint(&mut p, i64::from(inv_state_next(me)));
                p.extend_from_slice(&grid_slot.to_be_bytes());
                p.extend_from_slice(&slot_wire(
                    &grid.get(&grid_slot).cloned().unwrap_or_default(),
                ));
                let _ = send_packet(
                    &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                    0x15,
                    p,
                );
            }
        }
        if let Some((item, count)) = crafted_take {
            crafted_take_stats_and_unlock(me, item, count);
            crafted_take_triggers(me);
        }
        return PlayPacketControl::Skip;
    }
    // Window 0 (player inventory + 2x2 craft grid). Vanilla's
    // post-click broadcast emits only the slots whose content
    // changed, in menu order (result, grid, armor, inventory,
    // offhand), then the carried stack when it differs from the
    // stack the client acknowledged in this click.
    let pre_grid = me.craft.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let pre_inv = me.inv.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let pre_result = craft_result(&pre_grid).unwrap_or((0, 0, Vec::new()));
    let mut crafted_take_2x2: Option<(i64, u8)> = None;
    if slot == -999 {
        let cur = {
            let c = me.cursor.lock().unwrap_or_else(|e| e.into_inner());
            c.clone()
        };
        if cur.1 > 0 {
            let n = if btn == 1 { 1 } else { cur.1 };
            if n >= cur.1 {
                *me.cursor.lock().unwrap_or_else(|e| e.into_inner()) = (0, 0, Vec::new());
            } else {
                me.cursor.lock().unwrap_or_else(|e| e.into_inner()).1 -= n;
            }
            let dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
            let (px, py, pz, ..) = {
                let p = me.pos.lock().unwrap_or_else(|e| e.into_inner());
                *p
            };
            let d = Drop {
                eid: NEXT_EID.fetch_add(1, Ordering::SeqCst),
                x: px,
                y: py + 1.3,
                z: pz,
                item: cur.0,
                cnt: n,
                comps: cur.2.clone(),
                age: 0,
                target: None,
                thrower: Some(me.uuid),
            };
            spawn_drop_in_dim(d, dim);
        }
    } else if slot == 0 {
        // craft output: take result, consume one of each ingredient
        let mut cur = me.cursor.lock().unwrap_or_else(|e| e.into_inner());
        let mut grid = me.craft.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((ri, rc, _rc)) = craft_result(&grid) {
            // Same ResultSlot take rules as the 3x3 table: whole stack on
            // left-click with an empty cursor, `(count+1)/2` on right-click,
            // top-up to the item max when the cursor already holds the result.
            let take = if btn > 1 {
                0
            } else if cur.1 == 0 {
                if btn == 0 {
                    rc
                } else {
                    rc.div_ceil(2)
                }
            } else if cur.0 == ri && cur.2 == _rc {
                rc.min(
                    (item_stack_max(ri, &_rc) - i64::from(cur.1)).max(0) as u8,
                )
            } else {
                0
            };
            if take > 0 {
                let overflow = consume_crafting_grid(&mut grid, 1..=4);
                drop(grid);
                return_live_inputs(me, overflow);
                *cur = (ri, cur.1 + take, _rc.clone());
                crafted_take_2x2 = Some((ri, take));
            }
        }
    } else if (1..=4).contains(&slot) {
        let mut grid = me.craft.lock().unwrap_or_else(|e| e.into_inner());
        let mut cur = me.cursor.lock().unwrap_or_else(|e| e.into_inner());
        click_slot(&mut grid, &mut cur, slot, btn as i8);
    } else if (5..=8).contains(&slot) || slot == 45 {
        // armor + offhand: vanilla restricts armor
        // slots to their matching piece type
        let armor_slot_ok = |it: i64, sl: i16| -> bool {
            if it == 0 {
                return true;
            }
            let n = |x: &str| name_to_item(x).unwrap_or(-1);
            match sl {
                5 => {
                    it == n("leather_helmet")
                        || it == n("golden_helmet")
                        || it == n("chainmail_helmet")
                        || it == n("iron_helmet")
                        || it == n("diamond_helmet")
                        || it == n("netherite_helmet")
                        || it == n("turtle_helmet")
                }
                6 => {
                    it == n("leather_chestplate")
                        || it == n("golden_chestplate")
                        || it == n("chainmail_chestplate")
                        || it == n("iron_chestplate")
                        || it == n("diamond_chestplate")
                        || it == n("netherite_chestplate")
                        || it == n("elytra")
                }
                7 => {
                    it == n("leather_leggings")
                        || it == n("golden_leggings")
                        || it == n("chainmail_leggings")
                        || it == n("iron_leggings")
                        || it == n("diamond_leggings")
                        || it == n("netherite_leggings")
                }
                8 => {
                    it == n("leather_boots")
                        || it == n("golden_boots")
                        || it == n("chainmail_boots")
                        || it == n("iron_boots")
                        || it == n("diamond_boots")
                        || it == n("netherite_boots")
                }
                _ => true,
            }
        };
        let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
        let mut cur = me.cursor.lock().unwrap_or_else(|e| e.into_inner());
        if cur.1 > 0 && armor_slot_ok(cur.0, slot) || cur.1 == 0 {
            click_slot(&mut inv, &mut cur, slot, btn as i8);
            *me.armor_pts.lock().unwrap_or_else(|e| e.into_inner()) = armor_pts_of(&inv);
        }
    } else if (9..=44).contains(&slot) {
        let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
        let mut cur = me.cursor.lock().unwrap_or_else(|e| e.into_inner());
        click_slot(&mut inv, &mut cur, slot, btn as i8);
        *me.armor_pts.lock().unwrap_or_else(|e| e.into_inner()) = armor_pts_of(&inv);
    }
    let post_grid = me.craft.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let post_inv = me.inv.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let post_cur = me.cursor.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let post_result = craft_result(&post_grid).unwrap_or((0, 0, Vec::new()));
    let carried = click_carried_stack(click_tail);
    let mut sock = me.sock.lock().unwrap_or_else(|e| e.into_inner());
    if post_result != pre_result {
        let mut p = vec![0u8];
        write_varint(&mut p, i64::from(inv_state_next(me)));
        p.extend_from_slice(&0i16.to_be_bytes());
        p.extend_from_slice(&slot_wire(&post_result));
        let _ = send_packet(&mut sock, 0x15, p);
    }
    for i in 1..=4i16 {
        let now = post_grid.get(&i).cloned().unwrap_or((0, 0, Vec::new()));
        let was = pre_grid.get(&i).cloned().unwrap_or((0, 0, Vec::new()));
        if now != was {
            let mut p = vec![0u8];
            write_varint(&mut p, i64::from(inv_state_next(me)));
            p.extend_from_slice(&i.to_be_bytes());
            p.extend_from_slice(&slot_wire(&now));
            let _ = send_packet(&mut sock, 0x15, p);
        }
    }
    for i in 5..=45i16 {
        let now = post_inv.get(&i).cloned().unwrap_or((0, 0, Vec::new()));
        let was = pre_inv.get(&i).cloned().unwrap_or((0, 0, Vec::new()));
        if now != was {
            let mut p = vec![0u8];
            write_varint(&mut p, i64::from(inv_state_next(me)));
            p.extend_from_slice(&i.to_be_bytes());
            p.extend_from_slice(&slot_wire(&now));
            let _ = send_packet(&mut sock, 0x15, p);
        }
    }
    let cursor_differs = match carried {
        Some(st) => st != post_cur,
        None => post_cur.1 > 0,
    };
    if cursor_differs {
        let mut p = vec![0xFFu8];
        write_varint(&mut p, i64::from(inv_state_next(me)));
        p.extend_from_slice(&(-1i16).to_be_bytes());
        p.extend_from_slice(&slot_wire(&post_cur));
        let _ = send_packet(&mut sock, 0x15, p);
    }
    drop(sock);
    if let Some((item, count)) = crafted_take_2x2 {
        crafted_take_stats_and_unlock(me, item, count);
        crafted_take_triggers(me);
    }
    PlayPacketControl::Handled
}

fn swap_inventory_slots(inv: &mut HashMap<i16, Stack>, a: i16, b: i16) {
    if a == b {
        return;
    }
    let first = inv.remove(&a);
    let second = inv.remove(&b);
    inv.extend(second.filter(|s| s.1 > 0).map(|s| (a, s)));
    inv.extend(first.filter(|s| s.1 > 0).map(|s| (b, s)));
}

fn play_c2s_window_click_mode2(me: &Arc<Client>, slot: i16, btn: u8) -> PlayPacketControl {
    let Some(hand_slot) = inventory_swap_slot(btn as i8) else {
        return PlayPacketControl::Skip;
    };
    let chest_pos = *me.open_chest.lock().unwrap_or_else(|e| e.into_inner());
    let shulker_rows = chest_pos.and_then(open_shulker_window_rows);
    if let Some(window @ (first, second)) = chest_pos {
        if !window_live_for(me, window) {
            invalidate_client_chest_window(&client_snapshot(), me, window);
            return PlayPacketControl::Skip;
        }
        let rows = if second.is_some() { 54 } else { 27 };
        if !(0..rows + 36).contains(&slot) {
            return PlayPacketControl::Skip;
        }
        let mut all = chests().lock().unwrap_or_else(|e| e.into_inner());
        let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
        // `AbstractContainerMenu.swapSlot`: a destination slot that refuses the
        // carried stack leaves both sides alone, which is what a shulker box
        // swapped into its own container does here.
        if shulker_rows.is_some_and(|shulker| slot < shulker)
            && inv
                .get(&hand_slot)
                .is_some_and(|st| st.1 > 0 && !shulker_menu_slot_accepts(st.0))
        {
            let (pos, index) = if slot < 27 {
                (first, slot)
            } else {
                (
                    second.expect("double chest's second half"),
                    slot - 27,
                )
            };
            let clicked = all
                .entry(pos)
                .or_default()
                .get(&index)
                .cloned()
                .unwrap_or_default();
            let hand = inv.get(&hand_slot).cloned().unwrap_or_default();
            drop(inv);
            drop(all);
            resync_slot(me, 1, slot, &clicked);
            if hand_slot == OFFHAND_MENU_SLOT {
                resync_slot(me, 0, hand_slot, &hand);
            } else if slot != rows + hand_slot - 9 {
                resync_slot(me, 1, rows + hand_slot - 9, &hand);
            }
            return PlayPacketControl::Handled;
        }
        let clicked = if slot < rows {
            let (pos, index) = if slot < 27 {
                (first, slot)
            } else {
                (second.expect("double chest's second half"), slot - 27)
            };
            let chest = all.entry(pos).or_default();
            let hand = inv.remove(&hand_slot).unwrap_or_default();
            if let Some(stack) = chest.remove(&index).filter(|s| s.1 > 0) {
                inv.insert(hand_slot, stack);
            }
            if hand.1 > 0 {
                chest.insert(index, hand.clone());
            }
            hand
        } else {
            let index = slot - rows + 9;
            swap_inventory_slots(&mut inv, index, hand_slot);
            inv.get(&index).cloned().unwrap_or_default()
        };
        let hand = inv.get(&hand_slot).cloned().unwrap_or_default();
        drop(inv);
        drop(all);
        resync_slot(me, 1, slot, &clicked);
        if hand_slot == OFFHAND_MENU_SLOT {
            resync_slot(me, 0, hand_slot, &hand);
        } else if slot != rows + hand_slot - 9 {
            resync_slot(me, 1, rows + hand_slot - 9, &hand);
        }
        return PlayPacketControl::Handled;
    }

    let furnace_pos = *me.open_furnace.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(fp) = furnace_pos {
        if client_snapshot().iter().any(|c| c.eid == me.eid) && !furnace_still_valid(me, fp) {
            close_furnace_window(me);
            return PlayPacketControl::Skip;
        }
        if !(0..39).contains(&slot) {
            return PlayPacketControl::Skip;
        }
        let mut fs = furnaces().lock().unwrap_or_else(|e| e.into_inner());
        let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
        let mut furnace_swap_taken: Option<(i64, u8)> = None;
        let clicked = if slot >= 3 {
            let index = slot + 6;
            swap_inventory_slots(&mut inv, index, hand_slot);
            inv.get(&index).cloned().unwrap_or_default()
        } else {
            let furnace = fs.entry(fp).or_insert_with(Furnace::empty);
            let hand = inv.get(&hand_slot).cloned().unwrap_or_default();
            let target = match slot {
                0 => &mut furnace.input,
                1 => &mut furnace.fuel,
                _ => &mut furnace.output,
            };
            let can_swap = match slot {
                1 => hand.1 == 0 || fuel_ticks(hand.0) > 0 || (hand.1 == 1 && hand.0 == 908),
                2 => hand.1 == 0,
                _ => true,
            };
            if can_swap {
                if target.1 > 0 {
                    inv.insert(hand_slot, target.clone());
                } else {
                    inv.remove(&hand_slot);
                }
                *target = hand;
                let clicked = target.clone();
                furnace.dirty = true;
                if slot == 2 && inv.contains_key(&hand_slot) {
                    let (x, y, z, ..) = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
                    furnace_xp_pop(furnace, x, y, z);
                    if let Some(st) = inv.get(&hand_slot) {
                        furnace_swap_taken = Some((st.0, st.1));
                    }
                }
                clicked
            } else {
                target.clone()
            }
        };
        let hand = inv.get(&hand_slot).cloned().unwrap_or_default();
        let sync_snap = (slot < 3).then(|| {
            let f = fs.get(&fp);
            let slots = [
                f.map(|f| f.input.clone()).unwrap_or_default(),
                f.map(|f| f.fuel.clone()).unwrap_or_default(),
                f.map(|f| f.output.clone()).unwrap_or_default(),
            ];
            let props = f.map_or((0, 0, 0, 0), |f| {
                (f.burn_left, f.lit_duration, f.progress, f.cook_total)
            });
            (slots, props)
        });
        drop(inv);
        drop(fs);
        resync_slot(me, 2, slot, &clicked);
        if hand_slot == OFFHAND_MENU_SLOT {
            resync_slot(me, 0, hand_slot, &hand);
        } else if slot != hand_slot - 6 {
            resync_slot(me, 2, hand_slot - 6, &hand);
        }
        if let Some((slots, props)) = sync_snap {
            sync_furnace_viewers(fp, me.eid, &slots, props);
        }
        wake_furnace_at(fp.0, fp.1, fp.2, fp.3);
        if let Some((item, count)) = furnace_swap_taken {
            crafted_take_stats_and_unlock(me, item, count);
            crafted_take_triggers(me);
        }
        return PlayPacketControl::Handled;
    }

    // Window 0 slots that accept either hand without a placement restriction.
    if ((9..=44).contains(&slot) || slot == OFFHAND_MENU_SLOT) && slot != hand_slot {
        let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
        swap_inventory_slots(&mut inv, slot, hand_slot);
        let clicked = inv.get(&slot).cloned().unwrap_or_default();
        let hand = inv.get(&hand_slot).cloned().unwrap_or_default();
        drop(inv);
        resync_slot(me, 0, slot, &clicked);
        resync_slot(me, 0, hand_slot, &hand);
    }
    PlayPacketControl::Handled
}

fn play_c2s_crafting_table_click(me: &Arc<Client>, slot: i16, button: u8, mode: i64) {
    if !(0..=45).contains(&slot) {
        return;
    }
    let mut grid = me.craft9.lock().unwrap_or_else(|e| e.into_inner());
    let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
    let before = inv.clone();
    let mut outgoing = Vec::new();
    let mut crafted_takes: Vec<(i64, u8)> = Vec::new();
    match (mode, slot) {
        (1, 0) => {
            let (drops, takes) = quick_move_crafting_result_with_takes(
                &mut inv,
                &mut grid,
                1..=9,
                craft3_result,
                *me.held.lock().unwrap_or_else(|e| e.into_inner()),
            );
            outgoing.extend(drops);
            crafted_takes.extend(takes);
        }
        (1, 1..=9) => {
            if let Some(mut stack) = map_take(&mut grid, slot, u8::MAX) {
                // `CraftingMenu.quickMoveStack` grid -> player is one
                // `moveItemStackTo(10, 46, false)` pass, retried by `doClick`.
                stack = move_to_slots_retry(&mut inv, 9..=44, stack);
                if stack.1 > 0 {
                    grid.insert(slot, stack);
                }
            }
        }
        (1, 10..=45) => {
            let index = slot - 1;
            if let Some(mut stack) = map_take(&mut inv, index, u8::MAX) {
                // `CraftingMenu.quickMoveStack`: every inventory slot first
                // tries the crafting grid; only a full refusal falls through
                // to the hotbar/main swap, and `doClick` retries the whole
                // `quickMoveStack` while the slot keeps the same item.
                loop {
                    let before = stack.1;
                    let remainder = move_to_slots(&mut grid, 1..=9, stack);
                    stack = if remainder.1 == before {
                        if slot <= 36 {
                            move_to_slots(&mut inv, 36..=44, remainder)
                        } else {
                            move_to_slots(&mut inv, 9..=35, remainder)
                        }
                    } else {
                        remainder
                    };
                    if stack.1 == 0 || stack.1 == before {
                        break;
                    }
                }
                if stack.1 > 0 {
                    inv.insert(index, stack);
                }
            }
        }
        (2, _) => {
            let Some(hand) = inventory_swap_slot(button as i8) else {
                return;
            };
            match slot {
                0 if inv.get(&hand).is_none_or(|stack| stack.1 == 0) => {
                    if let Some(result) = craft3_result(&grid) {
                        crafted_takes.push((result.0, result.1));
                        inv.insert(hand, result);
                        // `ResultSlot.onTake` remainders join the inventory
                        // first and only drop what does not fit.
                        let selected = *me.held.lock().unwrap_or_else(|e| e.into_inner());
                        for mut remainder in consume_crafting_grid(&mut grid, 1..=9) {
                            pickup_into_inventory(&mut inv, selected, false, &mut remainder);
                            if remainder.1 > 0 {
                                outgoing.push(remainder);
                            }
                        }
                    }
                }
                1..=9 => {
                    let held = map_take(&mut inv, hand, u8::MAX);
                    if let Some(stack) = map_take(&mut grid, slot, u8::MAX) {
                        inv.insert(hand, stack);
                    }
                    if let Some(stack) = held {
                        grid.insert(slot, stack);
                    }
                }
                10..=45 => swap_inventory_slots(&mut inv, slot - 1, hand),
                _ => {}
            }
        }
        // THROW requires an empty carried stack and reads `button == 0` as
        // one item, anything else as the whole stack.
        (4, 0) if me.cursor.lock().unwrap_or_else(|e| e.into_inner()).1 == 0 => {
            if let Some(result) = craft3_result(&grid) {
                let n = if button == 0 { 1.min(result.1) } else { result.1 };
                crafted_takes.push((result.0, n));
                outgoing.push((result.0, n, result.2.clone()));
                let selected = *me.held.lock().unwrap_or_else(|e| e.into_inner());
                for mut remainder in consume_crafting_grid(&mut grid, 1..=9) {
                    pickup_into_inventory(&mut inv, selected, false, &mut remainder);
                    if remainder.1 > 0 {
                        outgoing.push(remainder);
                    }
                }
            }
        }
        (4, _) if me.cursor.lock().unwrap_or_else(|e| e.into_inner()).1 == 0 => {
            let (slots, index) = if slot <= 9 { (&mut *grid, slot) } else { (&mut *inv, slot - 1) };
            outgoing.extend(map_take(slots, index, if button == 0 { 1 } else { u8::MAX }));
        }
        _ => return,
    }
    let changed: Vec<_> = (9..=OFFHAND_MENU_SLOT)
        .filter(|index| before.get(index) != inv.get(index))
        .map(|index| (index, inv.get(&index).cloned().unwrap_or_default()))
        .collect();
    drop(inv);
    drop(grid);
    if !outgoing.is_empty() {
        let (dim, x, y, z, ..) = client_dim_pos(me);
        for stack in outgoing {
            drop_live_stack_dim(dim, (x, y + 1.3, z), stack);
        }
    }
    for (index, stack) in changed {
        resync_slot(me, 0, index, &stack);
    }
    resend_container_content(me, 3);
    if !crafted_takes.is_empty() {
        for (item, count) in crafted_takes {
            crafted_take_stats_and_unlock(me, item, count);
        }
        crafted_take_triggers(me);
    }
}

/// One `PICKUP_ALL` pass over an ordered slot list: fills the cursor from
/// every stack matching it (`isSameItemSameComponents`). `full_pass` is
/// `doClick`'s second sweep, which also drains stacks that were already full
/// on the first pass.
fn pickup_all_pass_map(
    map: &mut HashMap<i16, Stack>,
    keys: &[i16],
    cursor: &mut Stack,
    cap: i64,
    full_pass: bool,
) -> bool {
    let mut changed = false;
    for &key in keys {
        if i64::from(cursor.1) >= cap {
            break;
        }
        let Some(slot) = map.get_mut(&key) else {
            continue;
        };
        if slot.1 == 0 || slot.0 != cursor.0 || slot.2 != cursor.2 {
            continue;
        }
        let room = cap - i64::from(cursor.1);
        if !full_pass && i64::from(slot.1) >= stack_max_of(slot) {
            continue;
        }
        let take = slot.1.min(room.min(i64::from(u8::MAX)) as u8);
        if take == 0 {
            continue;
        }
        cursor.1 += take;
        slot.1 -= take;
        changed = true;
        if slot.1 == 0 {
            map.remove(&key);
        }
    }
    changed
}

fn pickup_all_pass_stack(slot: &mut Stack, cursor: &mut Stack, cap: i64, full_pass: bool) -> bool {
    if slot.1 == 0 || cursor.1 == 0 || slot.0 != cursor.0 || slot.2 != cursor.2 {
        return false;
    }
    let room = cap - i64::from(cursor.1);
    if room <= 0 || (!full_pass && i64::from(slot.1) >= stack_max_of(slot)) {
        return false;
    }
    let take = slot.1.min(room.min(i64::from(u8::MAX)) as u8);
    if take == 0 {
        return false;
    }
    cursor.1 += take;
    slot.1 -= take;
    if slot.1 == 0 {
        *slot = (0, 0, Vec::new());
    }
    true
}

fn play_c2s_window_click_mode6(
    me: &Arc<Client>,
    creative: bool,
    slot: i16,
    button: u8,
) -> PlayPacketControl {
    // `doClick`'s PICKUP_ALL arm: gathers only while the carried stack is
    // non-empty AND the clicked slot is empty or unpickable; every slot this
    // server exposes is pickable, so an occupied click is a no-op. `button ==
    // 0` walks the menu slots forward, anything else walks them backward, and
    // each direction runs two passes — partial stacks first, then full ones.
    let chest_pos = *me.open_chest.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((cp, cp2)) = chest_pos {
        if !window_live_for(me, (cp, cp2)) {
            invalidate_client_chest_window(&client_snapshot(), me, (cp, cp2));
            return PlayPacketControl::Skip;
        }
    }
    let furnace_pos = *me.open_furnace.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(fp) = furnace_pos {
        if client_snapshot().iter().any(|c| c.eid == me.eid) && !furnace_still_valid(me, fp) {
            close_furnace_window(me);
            return PlayPacketControl::Skip;
        }
    }
    let table_open = *me.open_table.lock().unwrap_or_else(|e| e.into_inner());
    let forward = button == 0;

    let mut cur = me.cursor.lock().unwrap_or_else(|e| e.into_inner());
    if cur.1 == 0 {
        return PlayPacketControl::Handled;
    }
    let cap = item_stack_max(cur.0, &cur.2);

    // Resolve the clicked slot; an occupied pickable slot suppresses the
    // gather entirely.
    let clicked_occupied = {
        let inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
        let grid = me.craft.lock().unwrap_or_else(|e| e.into_inner());
        let grid9 = me.craft9.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((cp, cp2)) = chest_pos {
            let rows = if cp2.is_some() { 54i16 } else { 27i16 };
            if !(0..rows + 36).contains(&slot) {
                true
            } else if slot < rows {
                let (key, index) = if slot < 27 {
                    (cp, slot)
                } else if let Some(partner) = cp2 {
                    (partner, slot - 27)
                } else {
                    return PlayPacketControl::Skip;
                };
                chests()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&key)
                    .and_then(|m| m.get(&index))
                    .is_some_and(|st| st.1 > 0)
            } else {
                inv.get(&(slot - rows + 9)).is_some_and(|st| st.1 > 0)
            }
        } else if let Some(fp) = furnace_pos {
            if !(0..39).contains(&slot) {
                true
            } else if slot < 3 {
                furnaces()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&fp)
                    .map(|f| match slot {
                        0 => f.input.1,
                        1 => f.fuel.1,
                        _ => f.output.1,
                    })
                    .unwrap_or(0)
                    > 0
            } else {
                inv.get(&(slot + 6)).is_some_and(|st| st.1 > 0)
            }
        } else if table_open {
            if !(0..=45).contains(&slot) {
                true
            } else if slot == 0 {
                craft3_result(&grid9).is_some()
            } else if (1..=9).contains(&slot) {
                grid9.get(&slot).is_some_and(|st| st.1 > 0)
            } else {
                inv.get(&(slot - 1)).is_some_and(|st| st.1 > 0)
            }
        } else {
            if slot == 0 {
                craft_result(&grid).is_some()
            } else if (1..=4).contains(&slot) {
                grid.get(&slot).is_some_and(|st| st.1 > 0)
            } else if (5..=8).contains(&slot) || (9..=44).contains(&slot) || slot == 45 {
                inv.get(&slot).is_some_and(|st| st.1 > 0)
            } else {
                true
            }
        }
    };
    if clicked_occupied {
        drop(cur);
        return PlayPacketControl::Handled;
    }

    let gather = |cur: &mut Stack| {
        for pass in 0..2 {
            if i64::from(cur.1) >= cap {
                break;
            }
            let full_pass = pass == 1;
            if let Some((cp, cp2)) = chest_pos {
                let mut all = chests().lock().unwrap_or_else(|e| e.into_inner());
                let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                let positions: Vec<_> = [cp].into_iter().chain(cp2).collect();
                if forward {
                    for pos in &positions {
                        let m = all.entry(*pos).or_default();
                        // `doClick` walks `menu.slots` in index order; the
                        // chest map is a HashMap, so sort the keys back into
                        // slot order or the gather order is arbitrary.
                        let mut keys: Vec<i16> = m.keys().copied().collect();
                        keys.sort_unstable();
                        pickup_all_pass_map(m, &keys, cur, cap, full_pass);
                    }
                    let keys: Vec<i16> = (9..=44).collect();
                    pickup_all_pass_map(&mut inv, &keys, cur, cap, full_pass);
                } else {
                    // Backward walks the whole slot list in reverse: player
                    // inventory first, then the container halves.
                    let keys: Vec<i16> = (9..=44).rev().collect();
                    pickup_all_pass_map(&mut inv, &keys, cur, cap, full_pass);
                    for pos in positions.iter().rev() {
                        let m = all.entry(*pos).or_default();
                        let mut keys: Vec<i16> = m.keys().copied().collect();
                        keys.sort_unstable_by(|a, b| b.cmp(a));
                        pickup_all_pass_map(m, &keys, cur, cap, full_pass);
                    }
                }
            } else if let Some(fp) = furnace_pos {
                let mut fs = furnaces().lock().unwrap_or_else(|e| e.into_inner());
                let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(f) = fs.get_mut(&fp) {
                    let out_before = f.output.1;
                    pickup_all_pass_stack(&mut f.input, cur, cap, full_pass);
                    pickup_all_pass_stack(&mut f.fuel, cur, cap, full_pass);
                    pickup_all_pass_stack(&mut f.output, cur, cap, full_pass);
                    // `FurnaceResultSlot.onTake` fires per `safeTake`: the
                    // stored xp pops once the output actually gave items.
                    if f.output.1 < out_before {
                        let (px, py, pz, ..) = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
                        furnace_xp_pop(f, px, py, pz);
                    }
                }
                let keys: Vec<i16> = if forward {
                    (9..=44).collect()
                } else {
                    (9..=44).rev().collect()
                };
                pickup_all_pass_map(&mut inv, &keys, cur, cap, full_pass);
            } else if table_open {
                let mut grid9 = me.craft9.lock().unwrap_or_else(|e| e.into_inner());
                let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                let keys: Vec<i16> = if forward {
                    (1..=9).collect()
                } else {
                    (1..=9).rev().collect()
                };
                pickup_all_pass_map(&mut grid9, &keys, cur, cap, full_pass);
                let keys: Vec<i16> = if forward {
                    (9..=44).collect()
                } else {
                    (9..=44).rev().collect()
                };
                pickup_all_pass_map(&mut inv, &keys, cur, cap, full_pass);
            } else {
                let mut grid = me.craft.lock().unwrap_or_else(|e| e.into_inner());
                let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                let craft_keys: Vec<i16> = if forward {
                    (1..=4).collect()
                } else {
                    (1..=4).rev().collect()
                };
                pickup_all_pass_map(&mut grid, &craft_keys, cur, cap, full_pass);
                // Vanilla order: craft grid, armor, main inventory, hotbar,
                // offhand — `doClick` walks the whole slot list.
                let inv_keys: Vec<i16> = if forward {
                    [5, 6, 7, 8]
                        .into_iter()
                        .chain(9..=35)
                        .chain(36..=44)
                        .chain([45])
                        .collect()
                } else {
                    [45].into_iter()
                        .chain((36..=44).rev())
                        .chain((9..=35).rev())
                        .chain((5..=8).rev())
                        .collect()
                };
                let allowed: Vec<i16> = inv_keys
                    .into_iter()
                    .filter(|k| {
                        !matches!(*k, 5..=8) || !armor_removal_blocked(*k, inv.get(k), creative)
                    })
                    .collect();
                pickup_all_pass_map(&mut inv, &allowed, cur, cap, full_pass);
            }
        }
    };
    gather(&mut cur);
    let cp2 = cur.clone();
    drop(cur);
    // cursor echo (window slot -1) + whole-inventory refresh is cheapest
    let mut pc = vec![0u8];
    write_varint(&mut pc, i64::from(inv_state_next(me)));
    pc.extend_from_slice(&(-1i16).to_be_bytes());
    pc.extend_from_slice(&slot_wire(&cp2));
    if let Ok(mut w) = me.sock.lock() {
        let _ = send_packet(&mut w, 0x15, pc);
    }
    if let Some(fp) = furnace_pos {
        let (slots, props) = {
            let fs = furnaces().lock().unwrap_or_else(|e| e.into_inner());
            let f = fs.get(&fp);
            (
                [
                    f.map(|f| f.input.clone()).unwrap_or_default(),
                    f.map(|f| f.fuel.clone()).unwrap_or_default(),
                    f.map(|f| f.output.clone()).unwrap_or_default(),
                ],
                f.map_or((0, 0, 0, 0), |f| {
                    (f.burn_left, f.lit_duration, f.progress, f.cook_total)
                }),
            )
        };
        sync_furnace_viewers(fp, me.eid, &slots, props);
        wake_furnace_at(fp.0, fp.1, fp.2, fp.3);
    }
    PlayPacketControl::Handled
}

fn play_c2s_window_click_mode14(
    me: &Arc<Client>,
    slot: i16,
    btn: u8,
    mode: i64,
) -> PlayPacketControl {
    // vanilla click modes: 4=throw hovered slot (btn 0=one,
    // 1=whole stack); 1=shift-move between regions
    let chest_pos = *me.open_chest.lock().unwrap_or_else(|e| e.into_inner());
    let shulker_rows = chest_pos.and_then(open_shulker_window_rows);
    if let Some((cp, cp2)) = chest_pos {
        if !window_live_for(me, (cp, cp2)) {
            invalidate_client_chest_window(&client_snapshot(), me, (cp, cp2));
            return PlayPacketControl::Skip;
        }
    }
    let furnace_pos = *me.open_furnace.lock().unwrap_or_else(|e| e.into_inner());
    let dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
    let (px, py, pz, ..) = {
        let p = me.pos.lock().unwrap_or_else(|e| e.into_inner());
        *p
    };
    macro_rules! throw {
        ($st:expr) => {{
            let st: Stack = $st;
            if st.1 > 0 {
                spawn_drop_in_dim(
                    Drop {
                        eid: NEXT_EID.fetch_add(1, Ordering::SeqCst),
                        x: px,
                        y: py + 1.3,
                        z: pz,
                        item: st.0,
                        cnt: st.1,
                        comps: st.2,
                        age: 0,
                        target: None,
                        thrower: Some(me.uuid),
                    },
                    dim,
                );
            }
        }};
    }
    if let Some((cp, cp2)) = chest_pos {
        // window slots: 0..rows chest | rows..rows+36 inv(key=slot-rows+9)
        let rows = if cp2.is_some() { 54i16 } else { 27i16 };
        let mut all = chests().lock().unwrap_or_else(|e| e.into_inner());
        let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
        // `doClick`'s THROW arm requires an empty carried stack; a cursor-held
        // stack makes the whole click a no-op.
        let cursor_empty = me.cursor.lock().unwrap_or_else(|e| e.into_inner()).1 == 0;
        if slot >= 0 && slot < rows + 36 && (mode != 4 || cursor_empty) {
            let in_cont = slot < rows;
            if mode == 4 {
                // `button == 0` throws one, anything else throws the stack.
                let n = if btn == 0 { 1 } else { 255 };
                let got = if in_cont {
                    let (pos, gslot) = if slot < 27 {
                        (cp, slot)
                    } else if let Some(partner) = cp2 {
                        (partner, slot - 27)
                    } else {
                        return PlayPacketControl::Skip;
                    };
                    map_take(all.entry(pos).or_default(), gslot, n)
                } else {
                    map_take(&mut inv, slot - rows + 9, n)
                };
                if let Some(st) = got {
                    throw!(st);
                }
            } else {
                let get_slot = |index,
                                all: &HashMap<ContainerKey, HashMap<i16, Stack>>,
                                inv: &HashMap<i16, Stack>| {
                    if index >= rows {
                        inv.get(&(index - rows + 9)).cloned().unwrap_or_default()
                    } else {
                        let (key, index) = if index < 27 {
                            (cp, index)
                        } else if let Some(partner) = cp2 {
                            (partner, index - 27)
                        } else {
                            return Stack::default();
                        };
                        all.get(&key)
                            .and_then(|map| map.get(&index))
                            .cloned()
                            .unwrap_or_default()
                    }
                };
                // `ShulkerBoxMenu.quickMoveStack` from the inventory half cannot land
                // in the container half: every container slot refuses a shulker box,
                // so the shift-click leaves both sides untouched.
                if slot >= rows
                    && shulker_rows.is_some()
                    && inv
                        .get(&(slot - rows + 9))
                        .is_some_and(|st| st.1 > 0 && !shulker_menu_slot_accepts(st.0))
                {
                    let st = inv.get(&(slot - rows + 9)).cloned().unwrap_or_default();
                    drop(inv);
                    drop(all);
                    resync_slot(me, 1, slot, &st);
                    return PlayPacketControl::Skip;
                }
                let before: Vec<_> = (0..rows + 36).map(|i| get_slot(i, &all, &inv)).collect();
                quick_move_chest(&mut all, &mut inv, cp, cp2, slot);
                let changed: Vec<_> = (0..rows + 36)
                    .zip(before)
                    .filter_map(|(i, old)| {
                        let stack = get_slot(i, &all, &inv);
                        (i == slot || old != stack).then_some((i, stack))
                    })
                    .collect();
                drop(inv);
                drop(all);
                for (index, stack) in changed {
                    resync_slot(me, 1, index, &stack);
                }
                return PlayPacketControl::Skip;
            }
            // resync touched slot + inventory/chest echo kept cheap
            let cur_st = if in_cont {
                let (pos, gslot) = if slot < 27 {
                    (cp, slot)
                } else if let Some(partner) = cp2 {
                    (partner, slot - 27)
                } else {
                    return PlayPacketControl::Skip;
                };
                all.get(&pos)
                    .and_then(|m| m.get(&gslot))
                    .cloned()
                    .unwrap_or((0, 0, Vec::new()))
            } else {
                inv.get(&(slot - rows + 9))
                    .cloned()
                    .unwrap_or((0, 0, Vec::new()))
            };
            resync_slot(me, 1, slot, &cur_st);
        }
        return PlayPacketControl::Skip;
    }
    if let Some(fp) = furnace_pos {
        if client_snapshot().iter().any(|c| c.eid == me.eid) && !furnace_still_valid(me, fp) {
            close_furnace_window(me);
            return PlayPacketControl::Skip;
        }
        // window: 0 input,1 fuel,2 output | 3..38 inv(key=slot+6)
        let mut furnace_taken_shift: Option<(i64, u8)> = None;
        let mut fs = furnaces().lock().unwrap_or_else(|e| e.into_inner());
        let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
        let cursor_empty = me.cursor.lock().unwrap_or_else(|e| e.into_inner()).1 == 0;
        if (0..39).contains(&slot) && (mode != 4 || cursor_empty) {
            if mode == 4 {
                if slot >= 3 {
                    if let Some(st) = map_take(&mut inv, slot + 6, if btn == 0 { 1 } else { 255 }) {
                        throw!(st);
                    }
                } else {
                    let f = fs.entry(fp).or_insert(Furnace {
                        input: (0, 0, Vec::new()),
                        fuel: (0, 0, Vec::new()),
                        output: (0, 0, Vec::new()),
                        burn_left: 0,
                        lit_duration: 0,
                        cook_total: 0,
                        progress: 0,
                        dirty: false,
                        xp: 0.0,
                        recipe_cache: CachedLookup::default(),
                        fuel_cache: CachedLookup::default(),
                    });
                    let m = if slot == 0 {
                        &mut f.input
                    } else if slot == 1 {
                        &mut f.fuel
                    } else {
                        &mut f.output
                    };
                    let n = if btn == 0 { 1.min(m.1) } else { m.1 };
                    if n > 0 {
                        let st = (m.0, n, m.2.clone());
                        m.1 -= n;
                        if m.1 == 0 {
                            *m = (0, 0, Vec::new());
                        }
                        f.dirty = true;
                        if slot == 2 {
                            let (px, py, pz, ..) = {
                                let p = me.pos.lock().unwrap_or_else(|e| e.into_inner());
                                *p
                            };
                            furnace_xp_pop(f, px, py, pz);
                            furnace_taken_shift = Some((st.0, st.1));
                        }
                        throw!(st);
                    }
                }
            } else if slot == 2 {
                // shift-take output into inventory
                let f = fs.entry(fp).or_insert(Furnace {
                    input: (0, 0, Vec::new()),
                    fuel: (0, 0, Vec::new()),
                    output: (0, 0, Vec::new()),
                    burn_left: 0,
                    lit_duration: 0,
                    cook_total: 0,
                    progress: 0,
                    dirty: false,
                    xp: 0.0,
                    recipe_cache: CachedLookup::default(),
                    fuel_cache: CachedLookup::default(),
                });
                if f.output.1 > 0 {
                    let st = std::mem::take(&mut f.output);
                    f.dirty = true;
                    // `AbstractFurnaceMenu.quickMoveStack` slot 2:
                    // `moveItemStackTo(stack, 3, 39, true)` — the player slots
                    // scanned in reverse, hotbar first — retried by `doClick`.
                    let out_item = st.0;
                    let total = st.1;
                    let rem = move_to_slots_retry(&mut inv, (9..=44).rev(), st);
                    let rem_count = rem.1;
                    let moved = rem_count < total;
                    if rem_count > 0 {
                        if let Some(f2) = fs.get_mut(&fp) {
                            f2.output = rem;
                        }
                    }
                    // `FurnaceResultSlot.onTake` pops the stored xp only when
                    // the move actually took something.
                    if moved {
                        let (px, py, pz, ..) = {
                            let p = me.pos.lock().unwrap_or_else(|e| e.into_inner());
                            *p
                        };
                        if let Some(f2) = fs.get_mut(&fp) {
                            furnace_xp_pop(f2, px, py, pz);
                        }
                        furnace_taken_shift = Some((out_item, total - rem_count));
                    }
                }
            } else if slot <= 1 {
                // shift input/fuel -> inv
                let f = fs.entry(fp).or_insert(Furnace {
                    input: (0, 0, Vec::new()),
                    fuel: (0, 0, Vec::new()),
                    output: (0, 0, Vec::new()),
                    burn_left: 0,
                    lit_duration: 0,
                    cook_total: 0,
                    progress: 0,
                    dirty: false,
                    xp: 0.0,
                    recipe_cache: CachedLookup::default(),
                    fuel_cache: CachedLookup::default(),
                });
                let m = if slot == 0 { &mut f.input } else { &mut f.fuel };
                if m.1 > 0 {
                    let st = std::mem::take(m);
                    f.dirty = true;
                    // `AbstractFurnaceMenu.quickMoveStack` slots 0/1:
                    // `moveItemStackTo(stack, 3, 39, false)` — main inventory
                    // first — retried by `doClick`.
                    let rem = move_to_slots_retry(&mut inv, 9..=44, st);
                    if rem.1 > 0 {
                        if let Some(f2) = fs.get_mut(&fp) {
                            if slot == 0 {
                                f2.input = rem
                            } else {
                                f2.fuel = rem
                            }
                        }
                    }
                }
            } else {
                // shift inv -> furnace input/fuel by type; a stack that is
                // neither smeltable nor fuel swaps main<->hotbar instead, per
                // `AbstractFurnaceMenu.quickMoveStack`'s trailing arms.
                if let Some(st) = inv.get(&(slot + 6)).cloned() {
                    let key = slot + 6;
                    let f = fs.entry(fp).or_insert(Furnace {
                        input: (0, 0, Vec::new()),
                        fuel: (0, 0, Vec::new()),
                        output: (0, 0, Vec::new()),
                        burn_left: 0,
                        lit_duration: 0,
                        cook_total: 0,
                        progress: 0,
                        dirty: false,
                        xp: 0.0,
                        recipe_cache: CachedLookup::default(),
                        fuel_cache: CachedLookup::default(),
                    });
                    let kind = furnace_kind_at(fp.0, fp.1, fp.2, fp.3);
                    let dst: i16 = if cooking_result(kind.recipe_kind(), st.0).is_some() {
                        0
                    } else if fuel_ticks(st.0) > 0 {
                        1
                    } else {
                        -1
                    };
                    if dst >= 0 {
                        let m = if dst == 0 { &mut f.input } else { &mut f.fuel };
                        // `FurnaceFuelSlot.getMaxStackSize` caps an empty
                        // bucket at one even though the item max is 16.
                        let slot_cap = if dst == 1 && st.0 == name_to_item("bucket").unwrap_or(-1) {
                            1
                        } else {
                            item_stack_max(st.0, &st.2).min(255) as u8
                        };
                        let fits = m.1 == 0
                            || (m.0 == st.0 && m.2 == st.2 && (m.1 as i64) < i64::from(slot_cap));
                        if fits {
                            inv.remove(&key);
                            let t = if m.1 == 0 {
                                slot_cap.min(st.1)
                            } else {
                                (slot_cap - m.1).min(st.1)
                            };
                            if m.1 == 0 {
                                *m = (st.0, t, st.2.clone());
                            } else {
                                m.1 += t;
                            }
                            f.dirty = true;
                            if dst == 0 {
                                f.progress = 0;
                                f.cook_total = furnace_total_ticks(fp, f.input.0);
                            }
                            if t < st.1 {
                                inv.insert(key, (st.0, st.1 - t, st.2));
                            }
                        }
                    } else {
                        inv.remove(&key);
                        let other: std::ops::RangeInclusive<i16> = if (9..=35).contains(&key) {
                            36..=44
                        } else {
                            9..=35
                        };
                        // The trailing `moveItemStackTo` arm is retried by
                        // `doClick` like every other quick-move pass.
                        let rem = move_to_slots_retry(&mut inv, other, st);
                        if rem.1 > 0 {
                            inv.insert(key, rem);
                        }
                    }
                }
            }
            let cur_st = if slot >= 3 {
                inv.get(&(slot + 6)).cloned().unwrap_or((0, 0, Vec::new()))
            } else if let Some(f2) = fs.get(&fp) {
                match slot {
                    0 => f2.input.clone(),
                    1 => f2.fuel.clone(),
                    _ => f2.output.clone(),
                }
            } else {
                (0, 0, Vec::new())
            };
            let slots = [
                fs.get(&fp).map(|f| f.input.clone()).unwrap_or_default(),
                fs.get(&fp).map(|f| f.fuel.clone()).unwrap_or_default(),
                fs.get(&fp).map(|f| f.output.clone()).unwrap_or_default(),
            ];
            let props = fs.get(&fp).map_or((0, 0, 0, 0), |f| {
                (f.burn_left, f.lit_duration, f.progress, f.cook_total)
            });
            drop(inv);
            drop(fs);
            resync_slot(me, 2, slot, &cur_st);
            sync_furnace_viewers(fp, me.eid, &slots, props);
            wake_furnace_at(fp.0, fp.1, fp.2, fp.3);
        }
        if let Some((item, count)) = furnace_taken_shift {
            crafted_take_stats_and_unlock(me, item, count);
            crafted_take_triggers(me);
        }
        return PlayPacketControl::Skip;
    }
    // inventory window: 5-8 armor | 45 offhand | 1-4 craft | 9-44 inv
    if !(0..=45).contains(&slot) {
        return PlayPacketControl::Handled;
    }
    let mut crafted_takes_2x2: Vec<(i64, u8)> = Vec::new();
    {
        let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
        let mut grid = me.craft.lock().unwrap_or_else(|e| e.into_inner());
        let cursor_empty = me.cursor.lock().unwrap_or_else(|e| e.into_inner()).1 == 0;
        if mode == 4 && !cursor_empty {
            // THROW with a carried stack is a vanilla no-op; fall through to
            // the resync below with nothing changed.
        } else if mode == 4 {
            let got = if slot == 0 {
                // THROW on the 2x2 result slot is vanilla too: `safeTake`
                // runs `ResultSlot.onTake`, which consumes the grid once and
                // routes remainders through the inventory first.
                if let Some(result) = craft_result(&grid) {
                    let n = if btn == 0 { 1.min(result.1) } else { result.1 };
                    crafted_takes_2x2.push((result.0, n));
                    let (px, py, pz, ..) = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
                    drop_live_stack_dim(dim, (px, py + 1.3, pz), (result.0, n, result.2.clone()));
                    let selected = *me.held.lock().unwrap_or_else(|e| e.into_inner());
                    for mut remainder in consume_crafting_grid(&mut grid, 1..=4) {
                        pickup_into_inventory(&mut inv, selected, false, &mut remainder);
                        if remainder.1 > 0 {
                            drop_live_stack_dim(dim, (px, py + 1.3, pz), remainder);
                        }
                    }
                }
                None
            } else if (5..=8).contains(&slot) || (9..=44).contains(&slot) || slot == 45 {
                map_take(&mut inv, slot, if btn == 0 { 1 } else { 255 })
            } else if (1..=4).contains(&slot) {
                map_take(&mut grid, slot, if btn == 0 { 1 } else { 255 })
            } else {
                None
            };
            if let Some(st) = got {
                throw!(st);
            }
            resync_slot(
                me,
                0,
                slot,
                &inv.get(&slot).cloned().unwrap_or((0, 0, Vec::new())),
            );
        } else if slot == 0 {
            let selected = *me.held.lock().unwrap_or_else(|e| e.into_inner());
            let (overflow, takes) = quick_move_crafting_result_with_takes(
                &mut inv,
                &mut grid,
                1..=4,
                craft_result,
                selected,
            );
            crafted_takes_2x2.extend(takes);
            let (px, py, pz, ..) = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
            for remainder in overflow {
                drop_live_stack_dim(dim, (px, py + 1.3, pz), remainder);
            }
        } else if (9..=35).contains(&slot) {
            // shift from main inv: armor equips, else -> hotbar
            if let Some(st) = inv.get(&slot).cloned() {
                let asl = armor_slot_for(st.0);
                if asl >= 0 && !inv.contains_key(&asl) {
                    inv.remove(&slot);
                    resync_slot(me, 0, asl, &st);
                    inv.insert(asl, st);
                } else {
                    inv.remove(&slot);
                    // `InventoryMenu.quickMoveStack` main -> hotbar is
                    // `moveItemStackTo(36, 45, false)`, retried by `doClick`.
                    let rem = move_to_slots_retry(&mut inv, player_hotbar_menu_slots(), st);
                    if rem.1 > 0 {
                        inv.insert(slot, rem);
                    }
                }
            }
        } else if hotbar_slot_from_menu(slot).is_some() {
            // `InventoryMenu.quickMoveStack` tries the equipment slot before
            // the hotbar -> main swap.
            if let Some(st) = inv.get(&slot).cloned() {
                let asl = armor_slot_for(st.0);
                if asl >= 0 && !inv.contains_key(&asl) {
                    inv.remove(&slot);
                    resync_slot(me, 0, asl, &st);
                    inv.insert(asl, st);
                } else {
                    inv.remove(&slot);
                    // hotbar -> main is `moveItemStackTo(9, 36, false)`.
                    let rem = move_to_slots_retry(&mut inv, 9..=35, st);
                    if rem.1 > 0 {
                        inv.insert(slot, rem);
                    }
                }
            }
        } else if slot == 45 {
            // offhand shift-click: same equipment-slot probe, then
            // `moveItemStackTo(9, 45, false)` over the whole player range.
            if let Some(st) = inv.get(&slot).cloned() {
                let asl = armor_slot_for(st.0);
                if asl >= 0 && !inv.contains_key(&asl) {
                    inv.remove(&slot);
                    resync_slot(me, 0, asl, &st);
                    inv.insert(asl, st);
                } else {
                    inv.remove(&slot);
                    let rem = move_to_slots_retry(&mut inv, 9..=44, st);
                    if rem.1 > 0 {
                        inv.insert(slot, rem);
                    }
                }
            }
        } else if (5..=8).contains(&slot) {
            // unequip into inventory: `moveItemStackTo(9, 45, false)`.
            if let Some(st) = inv.get(&slot).cloned() {
                inv.remove(&slot);
                let rem = move_to_slots_retry(&mut inv, 9..=44, st);
                if rem.1 > 0 {
                    inv.insert(slot, rem);
                }
            }
        } else if (1..=4).contains(&slot) {
            if let Some(st) = grid.get(&slot).cloned() {
                grid.remove(&slot);
                // craft grid -> player is `moveItemStackTo(9, 45, false)`.
                let rem = move_to_slots_retry(&mut inv, 9..=44, st);
                if rem.1 > 0 {
                    grid.insert(slot, rem);
                }
            }
        }
        *me.armor_pts.lock().unwrap_or_else(|e| e.into_inner()) = armor_pts_of(&inv);
        drop(grid);
        drop(inv);
        if !crafted_takes_2x2.is_empty() {
            for (item, count) in crafted_takes_2x2 {
                crafted_take_stats_and_unlock(me, item, count);
            }
            crafted_take_triggers(me);
        }
        if slot == 0 {
            let grid = me.craft.lock().unwrap_or_else(|e| e.into_inner()).clone();
            resync_slot(me, 0, 0, &craft_result(&grid).unwrap_or_default());
            for craft_slot in 1..=4i16 {
                resync_slot(
                    me,
                    0,
                    craft_slot,
                    &grid.get(&craft_slot).cloned().unwrap_or_default(),
                );
            }
            let inventory = me.inv.lock().unwrap_or_else(|e| e.into_inner()).clone();
            for inventory_slot in 5..=45i16 {
                resync_slot(
                    me,
                    0,
                    inventory_slot,
                    &inventory.get(&inventory_slot).cloned().unwrap_or_default(),
                );
            }
            let cursor = me.cursor.lock().unwrap_or_else(|e| e.into_inner()).clone();
            resync_slot(me, 0, -1, &cursor);
        } else {
            resync_slot(me, 0, slot, &{
                let i2 = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                i2.get(&slot).cloned().unwrap_or((0, 0, Vec::new()))
            });
        }
        // armor/offhand moves need armor slot echo too
        if (5..=8).contains(&slot) || slot == 45 || mode == 1 {
            for asl in 5..=8i16 {
                let st2 = me
                    .inv
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&asl)
                    .cloned()
                    .unwrap_or((0, 0, Vec::new()));
                resync_slot(me, 0, asl, &st2);
            }
        }
    }
    PlayPacketControl::Handled
}

fn play_c2s_window_click(cx: &mut PlayPacketContext<'_>, b: &[u8]) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    let Some((&wid, mut sl)) = b.split_first() else {
        return PlayPacketControl::Skip;
    };
    let Some(click_state_id) = read_protocol_i32(&mut sl) else {
        return PlayPacketControl::Skip;
    };
    if sl.len() >= 4 {
        let Some(slot_bytes) = sl.get(..2).and_then(|s| <[u8; 2]>::try_from(s).ok()) else {
            return PlayPacketControl::Skip;
        };
        let slot = i16::from_be_bytes(slot_bytes);
        let btn = sl[2];
        sl = &sl[3..];
        let Some(mode) = read_protocol_i32(&mut sl).map(i64::from) else {
            return PlayPacketControl::Skip;
        };
        let click_tail = sl;
        if me.is_spectator() || *me.hp.lock().unwrap_or_else(|e| e.into_inner()) <= 0.0 {
            resend_container_content(&me, wid);
            return PlayPacketControl::Skip;
        }
        if let Some(active) = live_menu_id(&me) {
            if wid == active {
                // Vanilla never rejects on a stale stateId: it
                // pushes the authoritative contents first, then
                // processes the click anyway.
                let _ = live_menu_connection(&me).is_some_and(|conn| {
                    let mut session = conn.active.lock().unwrap_or_else(|e| e.into_inner());
                    match session.as_mut() {
                        Some(s) if s.id == wid && s.state_id != click_state_id => {
                            sync_live_menu(&me, s, false);
                            true
                        }
                        _ => false,
                    }
                });
                let anvil_before = if slot == 2 {
                    live_menu_connection(&me).and_then(|conn| {
                        let session = conn.active.lock().unwrap_or_else(|e| e.into_inner());
                        match session.as_ref() {
                            Some(s) if s.id == wid => match &s.menu {
                                LiveMenu::Anvil(menu) if menu.left.1 > 0 => {
                                    Some((menu.left.1, menu.right.1))
                                }
                                _ => None,
                            },
                            _ => None,
                        }
                    })
                } else {
                    None
                };
                with_save_guard(|| live_menu_click(&me, wid, slot, btn as i8, mode));
                if let Some((before_left, before_right)) = anvil_before {
                    let consumed = live_menu_connection(&me).is_some_and(|conn| {
                        let session = conn.active.lock().unwrap_or_else(|e| e.into_inner());
                        match session.as_ref() {
                            Some(s) if s.id == wid => match &s.menu {
                                LiveMenu::Anvil(menu) => {
                                    menu.left.1 < before_left || menu.right.1 < before_right
                                }
                                _ => false,
                            },
                            _ => true,
                        }
                    });
                    if consumed {
                        let dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
                        let (px, py, pz, ..) = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
                        play_world_sound(
                            dim,
                            "block.anvil.use",
                            SOUND_SOURCE_BLOCKS,
                            px,
                            py,
                            pz,
                            1.0,
                            1.0,
                        );
                    }
                }
            }
            return PlayPacketControl::Skip;
        }
        let active = if me
            .open_chest
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
        {
            1
        } else if me
            .open_furnace
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
        {
            2
        } else if *me.open_table.lock().unwrap_or_else(|e| e.into_inner()) {
            3
        } else {
            0
        };
        if wid != active {
            return PlayPacketControl::Skip;
        }
        // Vanilla never rejects on a stale stateId (verified
        // in 1.21.1 ServerGamePacketListenerImpl.
        // handleContainerClick bytecode): the click applies
        // unconditionally; the flag only selects
        // broadcastFullState over broadcastChanges. We push
        // the authoritative SetContainerContent snapshot with
        // a fresh id first, then process the click anyway.
        if container_state_stale(&me, wid, click_state_id) {
            resend_container_content(&me, wid);
        }
        let creative = *me.gm.lock().unwrap_or_else(|e| e.into_inner()) == 1;
        if wid == 0 && (5..=8).contains(&slot) && matches!(mode, 0 | 1 | 4) {
            let stack = me
                .inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&slot)
                .cloned();
            if armor_removal_blocked(slot, stack.as_ref(), creative) {
                if let Some(blocked) = stack.as_ref() {
                    resync_slot(&me, 0, slot, blocked);
                }
                let cursor = me.cursor.lock().unwrap_or_else(|e| e.into_inner()).clone();
                resync_slot(&me, 0, -1, &cursor);
                return PlayPacketControl::Skip;
            }
        }
        if wid == 3 && matches!(mode, 1 | 2 | 4) {
            play_c2s_crafting_table_click(&me, slot, btn, mode);
            return PlayPacketControl::Handled;
        }
        if mode == 0 {
            return play_c2s_window_click_mode0(&me, slot, btn, click_tail);
        } else if mode == 2 {
            return play_c2s_window_click_mode2(&me, slot, btn);
        } else if mode == 3 {
            return play_c2s_window_click_mode3(&me, wid, creative, slot);
        } else if mode == 6 {
            return play_c2s_window_click_mode6(&me, creative, slot, btn);
        } else if mode == 5 {
            // QUICK_CRAFT: `getQuickcraftType(button) = button >> 2 & 3`, so
            // 0/1/2 start a left/right/clone drag and each header group walks
            // `getQuickcraftHeader(button) = button & 3` (start/continue/end).
            if matches!(btn, 8..=10) {
                return play_c2s_window_click_mode5_clone(&me, wid, creative, slot, btn);
            }
            // drag-paint: btn 0/4 start (left/right), 1/5 add slot, 2/6 end
            if wid == 3 && matches!(btn, 1 | 5) && !(1..=45).contains(&slot) {
                return PlayPacketControl::Skip;
            }
            drag_paint_click(&me, slot, btn as i32);
            if wid == 3 && matches!(btn, 2 | 6) {
                resend_container_content(&me, 3);
            }
        } else if mode == 4 || mode == 1 {
            return play_c2s_window_click_mode14(&me, slot, btn, mode);
        }
    }
    PlayPacketControl::Handled
}

/// Read-only view of the stack in one slot of the currently open legacy window:
/// `AbstractContainerMenu.slots.get(index).getItem()`. `None` when `slot` is
/// outside the open window's slot table, which is the range the vanilla packet
/// listener drops before `doClick` ever runs.
///
/// The layout is the same table [`play_c2s_window_click_mode0`] and
/// [`play_c2s_window_click_mode2`] mutate — chest rows then the 36 inventory
/// slots, furnace input/fuel/output then 36, the 3x3 table's result/9-cell
/// grid/36, and the player inventory's result/4-cell grid/armor/27+9/offhand —
/// expressed once here as a read because a click type that only *reads* a slot
/// (vanilla `CLONE`) and the clone quick-craft share it.
fn open_window_slot_stack(me: &Client, slot: i16) -> Option<Stack> {
    let empty = || (0, 0, Vec::new());
    if let Some((first, second)) = *me.open_chest.lock().unwrap_or_else(|e| e.into_inner()) {
        let rows = if second.is_some() { 54i16 } else { 27i16 };
        if !(0..rows + 36).contains(&slot) {
            return None;
        }
        if slot >= rows {
            return Some(
                me.inv
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&(slot - rows + 9))
                    .cloned()
                    .unwrap_or_else(empty),
            );
        }
        let (key, index) = if slot < 27 {
            (first, slot)
        } else {
            (second?, slot - 27)
        };
        return Some(
            chests()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&key)
                .and_then(|slots| slots.get(&index))
                .cloned()
                .unwrap_or_else(empty),
        );
    }
    if let Some(fp) = *me.open_furnace.lock().unwrap_or_else(|e| e.into_inner()) {
        if !(0..39).contains(&slot) {
            return None;
        }
        if slot >= 3 {
            return Some(
                me.inv
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&(slot + 6))
                    .cloned()
                    .unwrap_or_else(empty),
            );
        }
        let furnaces = furnaces().lock().unwrap_or_else(|e| e.into_inner());
        return Some(match furnaces.get(&fp) {
            Some(furnace) => match slot {
                0 => furnace.input.clone(),
                1 => furnace.fuel.clone(),
                _ => furnace.output.clone(),
            },
            None => empty(),
        });
    }
    if *me.open_table.lock().unwrap_or_else(|e| e.into_inner()) {
        if !(0..=45).contains(&slot) {
            return None;
        }
        if slot == 0 {
            let grid = me.craft9.lock().unwrap_or_else(|e| e.into_inner());
            return Some(craft3_result(&grid).unwrap_or_else(empty));
        }
        if slot <= 9 {
            return Some(
                me.craft9
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&slot)
                    .cloned()
                    .unwrap_or_else(empty),
            );
        }
        return Some(
            me.inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&(slot - 1))
                .cloned()
                .unwrap_or_else(empty),
        );
    }
    // Window 0: the player inventory menu (result, 2x2 grid, armor, 27+9, offhand).
    if !(0..=45).contains(&slot) {
        return None;
    }
    if slot == 0 {
        let grid = me.craft.lock().unwrap_or_else(|e| e.into_inner());
        return Some(craft_result(&grid).unwrap_or_else(empty));
    }
    if slot <= 4 {
        return Some(
            me.craft
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&slot)
                .cloned()
                .unwrap_or_else(empty),
        );
    }
    Some(
        me.inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&slot)
            .cloned()
            .unwrap_or_else(empty),
    )
}

/// `doClick`'s `CLONE` arm — `cpu.java` CLONE guard, vanilla src 456-462:
///
/// ```java
/// } else if (clickType == ClickType.CLONE && player.hasInfiniteMaterials()
///         && this.getCarried().isEmpty() && slotIndex >= 0) {
///     Slot slot = this.slots.get(slotIndex);
///     if (slot.hasItem()) {
///         ItemStack stack = slot.getItem();
///         this.setCarried(stack.copyWithCount(stack.getMaxStackSize()));
///     }
/// }
/// ```
///
/// The clicked slot is only read; nothing else in the menu moves. Every
/// rejection (survival, a carried stack, an empty or out-of-range slot) is a
/// vanilla no-op, but a client that predicted the copy would keep the ghost
/// forever, so both paths end with the authoritative full-content broadcast
/// (fresh stateId, every slot, the carried stack).
fn play_c2s_window_click_mode3(
    me: &Arc<Client>,
    wid: u8,
    creative: bool,
    slot: i16,
) -> PlayPacketControl {
    let carried_empty = me.cursor.lock().unwrap_or_else(|e| e.into_inner()).1 == 0;
    let source = if creative && carried_empty && slot >= 0 {
        open_window_slot_stack(me, slot).filter(|st| st.1 > 0)
    } else {
        None
    };
    if let Some(stack) = source {
        // `copyWithCount(stack.getMaxStackSize())`, not the slot's own count.
        let count = item_stack_max(stack.0, &stack.2).clamp(1, 99) as u8;
        *me.cursor.lock().unwrap_or_else(|e| e.into_inner()) = (stack.0, count, stack.2);
    } else if !creative {
        // A vanilla client only sends `CLONE` while `hasInfiniteMaterials()`
        // (`fot`'s pick-item gate), so a survival `CLONE` is a broken or
        // crafted client rather than a normal path — say so instead of
        // silently absorbing it.
        eprintln!(
            "megu: rejected CLONE click on window {wid} slot {slot}: player {} is not in \
             creative mode",
            me.name
        );
    }
    resend_container_content(me, wid);
    PlayPacketControl::Handled
}

/// `getQuickcraftMask(QUICKCRAFT_HEADER_START, QUICKCRAFT_TYPE_CLONE)` —
/// `status & 3 | (type & 3) << 2` with status 0 and type 2. The CONTINUE and
/// END headers are this value plus 1 and 2.
const QUICKCRAFT_CLONE_START: i32 = 8;

/// The clone quick-craft (`getQuickcraftType(button) == 2`, buttons 8/9/10).
///
/// `AbstractContainerMenu.isValidQuickcraftType` accepts type 2 only while the
/// player `hasInfiniteMaterials()`, and the START header is refused while the
/// carried stack is empty; both reset the state machine without touching a
/// slot. The CONTINUE header collects painted slots (the clone type is exempt
/// from the `carried.count > slots` cap), and the END header distributes.
fn play_c2s_window_click_mode5_clone(
    me: &Arc<Client>,
    wid: u8,
    creative: bool,
    slot: i16,
    button: u8,
) -> PlayPacketControl {
    if !creative {
        // `isValidQuickcraftType(2, player)` is false: the vanilla state
        // machine resets and no slot is ever collected.
        *me.drag.lock().unwrap_or_else(|e| e.into_inner()) = (-1, Vec::new());
        return PlayPacketControl::Handled;
    }
    let carried = me.cursor.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let slot_valid = (button & 3) != 1 || open_window_slot_stack(me, slot).is_some();
    let mut drag = me.drag.lock().unwrap_or_else(|e| e.into_inner());
    let mut painted = None;
    match button & 3 {
        // QUICKCRAFT_HEADER_START
        0 => {
            if carried.1 == 0 {
                *drag = (-1, Vec::new());
            } else {
                *drag = (i32::from(button), Vec::new());
            }
        }
        // QUICKCRAFT_HEADER_CONTINUE
        1 => {
            if drag.0 == QUICKCRAFT_CLONE_START && slot_valid && !drag.1.contains(&slot) {
                drag.1.push(slot);
            }
        }
        // QUICKCRAFT_HEADER_END — clear the state before touching slots, so a
        // rejected slot can never leave the machine armed.
        _ => {
            painted = Some(std::mem::take(&mut drag.1));
            *drag = (-1, Vec::new());
        }
    }
    drop(drag);
    if let Some(painted) = painted {
        clone_drag_end(me, wid, &painted, &carried);
    }
    PlayPacketControl::Handled
}

/// `AbstractContainerMenu`'s clone quick-craft END branch.
///
/// The per-slot amount is `getQuickCraftPlaceCount(slots, QUICKCRAFT_TYPE_CLONE,
/// carried)`, which returns `carried.getMaxStackSize()`, and the END loop
/// charges the carried count that same amount per slot and stores the
/// remainder back on the cursor — so the cursor is empty once a slot has been
/// filled. A single painted slot is not distributed at all: vanilla re-dispatches
/// `doClick(slot, QUICKCRAFT_TYPE_CLONE, ClickType.PICKUP)` and the `PICKUP` arm
/// rejects button 2.
fn clone_drag_end(me: &Client, wid: u8, painted: &[i16], carried: &Stack) {
    if carried.1 == 0 || painted.len() < 2 {
        return;
    }
    // `ShulkerBoxSlot.mayPlace`: a shulker box container refuses shulker box
    // block items, so those cells never take the clone.
    let shulker_rows = (*me.open_chest.lock().unwrap_or_else(|e| e.into_inner()))
        .and_then(open_shulker_window_rows);
    let place = item_stack_max(carried.0, &carried.2).clamp(1, 99) as u8;
    let mut remaining = i64::from(carried.1);
    for &window_slot in painted {
        if shulker_rows.is_some_and(|rows| window_slot < rows)
            && !shulker_menu_slot_accepts(carried.0)
        {
            continue;
        }
        let Some(existing) = open_window_slot_stack(me, window_slot) else {
            continue;
        };
        // `canItemQuickReplace(slot, carried, true)`: an empty slot, or the
        // same item with the same components.
        if existing.1 > 0 && (existing.0 != carried.0 || existing.2 != carried.2) {
            continue;
        }
        // The END loop stores `carried.copyWithCount(min(place + k, cap))`, so
        // the slot ends at the item cap and only the shortfall is placed.
        let added = place.saturating_sub(existing.1);
        if added == 0 {
            continue;
        }
        // The canonical painter writes the stack, resyncs the touched slot and
        // runs the container's wake-ups; its cursor argument only has to carry
        // the item identity and the amount being placed.
        let mut probe = (carried.0, added, carried.2.clone());
        paint_slot(me, window_slot, added, &mut probe);
        // Account from the store rather than from the request: a slot the
        // painter refuses (a shulker box container, an unpaintable window
        // slot) consumes nothing, exactly as vanilla's `slot.mayPlace(carried)`
        // guard does.
        let after = open_window_slot_stack(me, window_slot).map_or(existing.1, |st| st.1);
        remaining -= i64::from(after.saturating_sub(existing.1));
    }
    let cursor = if remaining > 0 {
        (carried.0, remaining.min(99) as u8, carried.2.clone())
    } else {
        (0, 0, Vec::new())
    };
    let changed = {
        let mut current = me.cursor.lock().unwrap_or_else(|e| e.into_inner());
        let changed = *current != cursor;
        *current = cursor.clone();
        changed
    };
    if changed {
        resync_slot(me, wid, -1, &cursor);
    }
}

fn play_c2s_container_slot_state_changed(
    cx: &mut PlayPacketContext<'_>,
    b: &[u8],
) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    // container_slot_state_changed: crafter slot toggles land on
    // the live Crafter block entity the menu anchors to.
    if let Some((slot_id, window_id, new_state)) = decode_container_slot_state(b) {
        c2s_apply_container_slot_state(&me, slot_id, window_id, new_state);
    }
    PlayPacketControl::Handled
}

#[cfg(all(test, megu_vanilla_data))]
mod shulker_nesting_click_tests {
    use super::*;

    /// `ShulkerBoxSlot.mayPlace` / `ShulkerBoxBlockEntity.canPlaceItemThroughFace`: a
    /// shulker box container never takes a shulker box. Every click mode that could
    /// carry one in — a slot put, a hotbar swap and a shift-click from the inventory
    /// half — leaves both sides untouched, while a plain item still lands.
    #[test]
    fn shulker_box_clicks_into_an_open_shulker_box_are_rejected() {
        let _guard = world_guard();
        let reg = breg().expect("block registry initialized");
        let (me, _peer) = crate::effect_tests::client_pair();
        let me = Arc::new(me);
        let dim = DimId::Overworld;
        let (x, y, z) = (31_320, 70, 31_320);
        set_block_dim(dim, x, y, z, reg.state_of("minecraft:shulker_box", None));
        let key = ContainerKey::Block((dim, x, y, z));
        *me.open_chest.lock().unwrap_or_else(|e| e.into_inner()) = Some((key, None));
        let shulker = (
            name_to_item("shulker_box").expect("shulker box item"),
            1,
            Vec::new(),
        );
        let stone = (name_to_item("stone").expect("stone item"), 5, Vec::new());
        let stored = |slot: i16| {
            chests()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&key)
                .and_then(|slots| slots.get(&slot))
                .cloned()
        };

        // Slot put: the cursor carries the shulker box into an empty container slot.
        *me.cursor.lock().unwrap_or_else(|e| e.into_inner()) = shulker.clone();
        assert_eq!(play_c2s_window_click_mode0(&me, 0, 0, &[]), PlayPacketControl::Skip);
        assert_eq!(
            me.cursor.lock().unwrap_or_else(|e| e.into_inner()).0,
            shulker.0,
            "a refused slot put leaves the carried stack on the cursor"
        );
        assert_eq!(stored(0), None, "the container slot stays empty");

        // Hotbar swap: hotbar slot 0 (inventory key 36) holds the shulker box.
        me.inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(36, shulker.clone());
        play_c2s_window_click_mode2(&me, 0, 0);
        assert!(
            me.inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&36)
                .is_some_and(|st| st.0 == shulker.0),
            "a refused hotbar swap keeps the shulker box in the hotbar"
        );
        assert_eq!(stored(0), None, "the container slot stays empty");

        // Shift-click from the inventory half: window slot 27 is inventory key 9.
        me.inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(9, shulker.clone());
        play_c2s_window_click_mode14(&me, 27, 0, 1);
        assert!(
            me.inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&9)
                .is_some_and(|st| st.0 == shulker.0),
            "a refused shift-click keeps the shulker box in the inventory"
        );
        assert_eq!(stored(0), None, "the container slot stays empty");

        // Control: the same click with a plain item is accepted, so the guard rejects
        // the nesting rather than the window.
        *me.cursor.lock().unwrap_or_else(|e| e.into_inner()) = stone.clone();
        play_c2s_window_click_mode0(&me, 0, 0, &[]);
        assert_eq!(
            stored(0),
            Some(stone),
            "a non-shulker item still moves into the container"
        );

        chests().lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
        set_block_dim(dim, x, y, z, 0);
    }
}

#[cfg(all(test, megu_vanilla_data))]
mod clone_click_tests {
    use super::*;

    fn pair(creative: bool) -> Arc<Client> {
        let (me, _peer) = crate::effect_tests::client_pair();
        *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = if creative { 1 } else { 0 };
        Arc::new(me)
    }

    fn stone(count: u8) -> Stack {
        (name_to_item("stone").expect("stone item"), count, Vec::new())
    }

    fn cursor(me: &Client) -> Stack {
        me.cursor
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn set_cursor(me: &Client, stack: Stack) {
        *me.cursor.lock().unwrap_or_else(|e| e.into_inner()) = stack;
    }

    fn stored(me: &Client, slot: i16) -> Stack {
        me.inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&slot)
            .cloned()
            .unwrap_or((0, 0, Vec::new()))
    }

    fn put(me: &Client, slot: i16, stack: Stack) {
        me.inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(slot, stack);
    }

    /// `container_click` body: window id, stateId, slot, button, mode.
    fn click_body(window: u8, slot: i16, button: u8, mode: i32) -> Vec<u8> {
        let mut body = vec![window];
        write_varint(&mut body, 0);
        body.extend_from_slice(&slot.to_be_bytes());
        body.push(button);
        write_varint(&mut body, i64::from(mode));
        body
    }

    /// `doClick`'s CLONE arm end to end: the creative flag the dispatcher reads
    /// off `gm` lets the click copy the slot at `getMaxStackSize()` onto the
    /// cursor, and the authoritative full-content resync advances the state id.
    #[test]
    fn creative_middle_click_clones_a_full_stack_onto_the_cursor() {
        let _guard = crate::world_guard();
        let me = pair(true);
        put(&me, 36, stone(12));
        let state_before = me.inv_state_id.load(Ordering::Relaxed);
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
        let body = click_body(0, 36, 2, 3);
        assert_eq!(
            play_c2s_window_click(&mut cx, &body),
            PlayPacketControl::Handled
        );
        assert_eq!(cursor(&me), stone(64), "copied at getMaxStackSize()");
        assert_eq!(stored(&me, 36), stone(12), "the clicked slot is only read");
        assert_ne!(
            me.inv_state_id.load(Ordering::Relaxed),
            state_before,
            "the full-content resync ran, so an optimistic client is corrected"
        );
    }

    /// The same slot and button in survival is a vanilla no-op: no clone, no
    /// cursor, and the authoritative resync still closes the click.
    #[test]
    fn survival_middle_click_never_clones() {
        let _guard = crate::world_guard();
        let me = pair(false);
        put(&me, 36, stone(12));
        assert_eq!(
            play_c2s_window_click_mode3(&me, 0, false, 36),
            PlayPacketControl::Handled
        );
        assert_eq!(cursor(&me), (0, 0, Vec::new()));
        assert_eq!(stored(&me, 36), stone(12));
        // A divergent client cannot keep an optimistic copy either: the reject
        // path still broadcasts the authoritative contents.
        set_cursor(&me, stone(5));
        assert_eq!(
            play_c2s_window_click_mode3(&me, 0, false, 36),
            PlayPacketControl::Handled
        );
        assert_eq!(cursor(&me), stone(5), "a carried stack is never replaced");
    }

    /// `this.getCarried().isEmpty()` is part of the guard: a carried stack
    /// suppresses the clone even in creative.
    #[test]
    fn creative_middle_click_with_a_carried_stack_does_not_clone() {
        let _guard = crate::world_guard();
        let me = pair(true);
        put(&me, 36, stone(12));
        set_cursor(&me, stone(5));
        play_c2s_window_click_mode3(&me, 0, true, 36);
        assert_eq!(cursor(&me), stone(5));
        assert_eq!(stored(&me, 36), stone(12));
        // An empty clicked slot and an out-of-range slot are no-ops as well.
        set_cursor(&me, (0, 0, Vec::new()));
        play_c2s_window_click_mode3(&me, 0, true, 40);
        assert_eq!(cursor(&me), (0, 0, Vec::new()));
        play_c2s_window_click_mode3(&me, 0, true, 46);
        assert_eq!(cursor(&me), (0, 0, Vec::new()));
    }

    /// Clone quick-craft (`type 2`, buttons 8/9/10): every painted slot is
    /// filled to `getMaxStackSize()` and the carried stack is charged for it,
    /// which empties the cursor.
    #[test]
    fn creative_clone_drag_fills_each_painted_slot() {
        let _guard = crate::world_guard();
        let me = pair(true);
        put(&me, 36, stone(3));
        set_cursor(&me, stone(64));
        for (slot, button) in [(-999i16, 8u8), (36, 9), (37, 9)] {
            assert_eq!(
                play_c2s_window_click_mode5_clone(&me, 0, true, slot, button),
                PlayPacketControl::Handled
            );
        }
        assert_eq!(
            *me.drag.lock().unwrap_or_else(|e| e.into_inner()),
            (8, vec![36, 37]),
            "CONTINUE collects each painted slot once"
        );
        play_c2s_window_click_mode5_clone(&me, 0, true, -999, 10);
        assert_eq!(stored(&me, 36), stone(64), "topped up to the item cap");
        assert_eq!(stored(&me, 37), stone(64), "empty slot filled");
        assert_eq!(cursor(&me), (0, 0, Vec::new()), "the drag spends the carried stack");
        assert_eq!(
            *me.drag.lock().unwrap_or_else(|e| e.into_inner()),
            (-1, Vec::new()),
            "END resets the quick-craft state"
        );
    }

    /// `isValidQuickcraftType(2, player)` requires `hasInfiniteMaterials()`: a
    /// survival clone drag places nothing and leaves the cursor alone.
    #[test]
    fn survival_clone_drag_places_nothing() {
        let _guard = crate::world_guard();
        let me = pair(false);
        set_cursor(&me, stone(64));
        for (slot, button) in [(-999i16, 8u8), (36, 9), (37, 9), (-999, 10)] {
            play_c2s_window_click_mode5_clone(&me, 0, false, slot, button);
        }
        assert_eq!(stored(&me, 36), (0, 0, Vec::new()));
        assert_eq!(stored(&me, 37), (0, 0, Vec::new()));
        assert_eq!(cursor(&me), stone(64));
    }

    /// A single painted slot is vanilla's no-op: the END branch re-dispatches
    /// `doClick(slot, 2, PICKUP)` and the PICKUP arm rejects button 2.
    #[test]
    fn one_slot_clone_drag_places_nothing() {
        let _guard = crate::world_guard();
        let me = pair(true);
        set_cursor(&me, stone(64));
        for (slot, button) in [(-999i16, 8u8), (36, 9), (-999, 10)] {
            play_c2s_window_click_mode5_clone(&me, 0, true, slot, button);
        }
        assert_eq!(stored(&me, 36), (0, 0, Vec::new()));
        assert_eq!(cursor(&me), stone(64), "nothing was spent");
    }

    /// The carried stack is required to arm the gesture at all
    /// (`this.getCarried().isEmpty()` resets the quick-craft state machine).
    #[test]
    fn clone_drag_with_an_empty_cursor_arms_nothing() {
        let _guard = crate::world_guard();
        let me = pair(true);
        play_c2s_window_click_mode5_clone(&me, 0, true, -999, 8);
        assert_eq!(
            *me.drag.lock().unwrap_or_else(|e| e.into_inner()),
            (-1, Vec::new())
        );
        play_c2s_window_click_mode5_clone(&me, 0, true, 36, 9);
        assert_eq!(
            *me.drag.lock().unwrap_or_else(|e| e.into_inner()),
            (-1, Vec::new())
        );
    }
}

#[cfg(test)]
mod ac_hotbar_inventory_tests {
    use super::*;

    fn click_packet(window: u8, slot: i16, button: u8, mode: i32) -> Vec<u8> {
        let mut body = vec![window];
        write_varint(&mut body, 0);
        body.extend_from_slice(&slot.to_be_bytes());
        body.push(button);
        write_varint(&mut body, i64::from(mode));
        body
    }

    #[test]
    fn hotbar_switch_cancels_active_item_use_and_rejects_out_of_range_slot() {
        let _guard = crate::world_guard();
        let (me, _peer) = crate::effect_tests::client_pair();
        let me = Arc::new(me);
        let now = Instant::now();
        *me.held.lock().unwrap_or_else(|e| e.into_inner()) = 0;
        *me.blocking.lock().unwrap_or_else(|e| e.into_inner()) = true;
        *me.eat_start.lock().unwrap_or_else(|e| e.into_inner()) = Some(now);
        *me.bow_draw.lock().unwrap_or_else(|e| e.into_inner()) = Some(now);
        note_item_use_start(&me);
        start_active_item_use(&me, 0);

        let mut held_slot = 0i16;
        let mut retry_chunks = false;
        let mut keepalive = connection_limits::KeepaliveState::new(now);
        let mut keepalive_sent_at = None;
        let mut view = 2i32;
        let mut chat_throttle = connection_limits::ChatThrottle::new(now);
        let mut move_guard = ingress_guard::MovementFloodGuard::new();
        let mut cx = PlayPacketContext {
            me: &me,
            retry_chunks: &mut retry_chunks,
            keepalive: &mut keepalive,
            keepalive_sent_at: &mut keepalive_sent_at,
            view: &mut view,
            held_slot: &mut held_slot,
            chat_throttle: &mut chat_throttle,
            move_guard: &mut move_guard,
        };

        // Re-selecting the current slot preserves active item use (no vanilla false positive).
        play_c2s_held_item_slot(&mut cx, &0i16.to_be_bytes());
        assert_eq!(*cx.held_slot, 0);
        assert!(*me.blocking.lock().unwrap_or_else(|e| e.into_inner()));
        assert!(me.eat_start.lock().unwrap_or_else(|e| e.into_inner()).is_some());
        assert!(me.bow_draw.lock().unwrap_or_else(|e| e.into_inner()).is_some());

        // Out-of-range hotbar indices are dropped fail-closed, never clamped.
        for bad in [-1i16, 9, i16::MIN, i16::MAX] {
            play_c2s_held_item_slot(&mut cx, &bad.to_be_bytes());
            assert_eq!(*cx.held_slot, 0);
            assert_eq!(*me.held.lock().unwrap_or_else(|e| e.into_inner()), 0);
            assert!(*me.blocking.lock().unwrap_or_else(|e| e.into_inner()));
        }

        // Switching to a different valid hotbar slot cancels all active item use.
        play_c2s_held_item_slot(&mut cx, &2i16.to_be_bytes());
        assert_eq!(*cx.held_slot, 2);
        assert_eq!(*me.held.lock().unwrap_or_else(|e| e.into_inner()), 2);
        assert!(!*me.blocking.lock().unwrap_or_else(|e| e.into_inner()));
        assert!(me.eat_start.lock().unwrap_or_else(|e| e.into_inner()).is_none());
        assert!(me.bow_draw.lock().unwrap_or_else(|e| e.into_inner()).is_none());
        assert!(!item_use_start_ticks()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&me.eid));
        assert!(!use_item_hand_store()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&me.eid));
    }

    #[test]
    fn dead_and_spectator_players_cannot_swap_offhand_or_click_inventory() {
        let _guard = crate::world_guard();
        let (me, _peer) = crate::effect_tests::client_pair();
        let me = Arc::new(me);
        let main_stack: Stack = (1, 16, Vec::new());
        let offhand_stack: Stack = (2, 8, Vec::new());
        {
            let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
            inv.insert(36, main_stack.clone());
            inv.insert(OFFHAND_MENU_SLOT, offhand_stack.clone());
        }
        let now = Instant::now();
        let mut held_slot = 0i16;
        let mut retry_chunks = false;
        let mut keepalive = connection_limits::KeepaliveState::new(now);
        let mut keepalive_sent_at = None;
        let mut view = 2i32;
        let mut chat_throttle = connection_limits::ChatThrottle::new(now);
        let mut move_guard = ingress_guard::MovementFloodGuard::new();
        let mut cx = PlayPacketContext {
            me: &me,
            retry_chunks: &mut retry_chunks,
            keepalive: &mut keepalive,
            keepalive_sent_at: &mut keepalive_sent_at,
            view: &mut view,
            held_slot: &mut held_slot,
            chat_throttle: &mut chat_throttle,
            move_guard: &mut move_guard,
        };
        let swap_offhand = click_packet(0, 36, 40, 2);

        // Dead player: offhand swap rejected.
        *me.hp.lock().unwrap_or_else(|e| e.into_inner()) = 0.0;
        assert_eq!(
            play_c2s_window_click(&mut cx, &swap_offhand),
            PlayPacketControl::Skip
        );
        assert_eq!(
            me.inv.lock().unwrap_or_else(|e| e.into_inner()).get(&36),
            Some(&main_stack)
        );
        assert_eq!(
            me.inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&OFFHAND_MENU_SLOT),
            Some(&offhand_stack)
        );

        // Spectator: offhand swap rejected.
        *me.hp.lock().unwrap_or_else(|e| e.into_inner()) = 20.0;
        *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 3;
        assert_eq!(
            play_c2s_window_click(&mut cx, &swap_offhand),
            PlayPacketControl::Skip
        );
        assert_eq!(
            me.inv.lock().unwrap_or_else(|e| e.into_inner()).get(&36),
            Some(&main_stack)
        );

        // Alive survival player: offhand swap succeeds.
        *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 0;
        assert_eq!(
            play_c2s_window_click(&mut cx, &swap_offhand),
            PlayPacketControl::Handled
        );
        assert_eq!(
            me.inv.lock().unwrap_or_else(|e| e.into_inner()).get(&36),
            Some(&offhand_stack)
        );
        assert_eq!(
            me.inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&OFFHAND_MENU_SLOT),
            Some(&main_stack)
        );
    }

    #[test]
    fn creative_slot_rejects_non_creative_and_dead_players() {
        let _guard = crate::world_guard();
        let (me, _peer) = crate::effect_tests::client_pair();
        let me = Arc::new(me);
        let now = Instant::now();
        let mut held_slot = 0i16;
        let mut retry_chunks = false;
        let mut keepalive = connection_limits::KeepaliveState::new(now);
        let mut keepalive_sent_at = None;
        let mut view = 2i32;
        let mut chat_throttle = connection_limits::ChatThrottle::new(now);
        let mut move_guard = ingress_guard::MovementFloodGuard::new();
        let mut cx = PlayPacketContext {
            me: &me,
            retry_chunks: &mut retry_chunks,
            keepalive: &mut keepalive,
            keepalive_sent_at: &mut keepalive_sent_at,
            view: &mut view,
            held_slot: &mut held_slot,
            chat_throttle: &mut chat_throttle,
            move_guard: &mut move_guard,
        };
        let mut pkt = 36i16.to_be_bytes().to_vec();
        pkt.extend_from_slice(&slot_wire(&(1, 1, Vec::new())));

        // Survival cannot set creative slots.
        *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 0;
        play_c2s_set_creative_slot(&mut cx, &pkt);
        assert!(!me
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&36));

        // Dead creative player cannot set creative slots.
        *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 1;
        *me.hp.lock().unwrap_or_else(|e| e.into_inner()) = 0.0;
        play_c2s_set_creative_slot(&mut cx, &pkt);
        assert!(!me
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&36));
    }

    #[test]
    fn clone_drag_continue_ignores_out_of_range_slots() {
        let _guard = crate::world_guard();
        let (me, _peer) = crate::effect_tests::client_pair();
        let me = Arc::new(me);
        *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 1;
        *me.cursor.lock().unwrap_or_else(|e| e.into_inner()) = (1, 64, Vec::new());

        play_c2s_window_click_mode5_clone(&me, 0, true, -999, 8);
        for bad in [-5i16, 46, 1000] {
            play_c2s_window_click_mode5_clone(&me, 0, true, bad, 9);
        }
        assert!(
            me.drag
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .1
                .is_empty(),
            "out-of-range slots must not accumulate in clone drag state"
        );
        play_c2s_window_click_mode5_clone(&me, 0, true, 36, 9);
        assert_eq!(
            me.drag.lock().unwrap_or_else(|e| e.into_inner()).1,
            vec![36]
        );
    }
}
