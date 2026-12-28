// SPDX-License-Identifier: LGPL-3.0-or-later

// === Consolidated from play_protocol_part_18.rs ===

fn handle_inner(s: TcpStream, live_eid: Arc<AtomicI32>) {
    let Some(preplay) = negotiate_preplay_session(s) else {
        return;
    };
    let Some(session) = enter_play_session(preplay, live_eid) else {
        return;
    };
    run_play_session(session);
}


// === Consolidated from play_protocol_part_19.rs ===

fn disconnect_cleanup_with_login(
    me_cleanup: &Arc<Client>,
    peer: &str,
    login: &mut Option<connection_limits::LoginGuard>,
) {
    // Publish a coherent logout snapshot before removing the client from the
    // online list. The final snapshot below still refines cursor/menu death
    // cleanup, but a shutdown capture that fits between removal and that later
    // refinement must never fall back to the previous login's stale state.
    let preliminary_inventory = me_cleanup
        .inv_guard()
        .clone();
    save_live_player_snapshot(me_cleanup, client_dim_pos(me_cleanup), &preliminary_inventory);
    // EOF ends the live session immediately. Do this before item, menu and
    // persistence work so status/login admission stops counting a dead socket.
    let mut cls = clients().lock_unpoison();
    cls.retain(|c| c.eid != me_cleanup.eid);
    let last_client_left = cls.is_empty();
    drop(cls);
    // Flush any queued Disconnect frame and close the TCP socket immediately
    // so peers observe EOF right away instead of waiting for world autosave.
    me_cleanup.close_play_writer();
    // The sent-chunk set is only meaningful while the connection is live:
    // drop it explicitly so a lingering `Client` Arc in a reader's snapshot
    // cannot retain the bounding-box of chunk keys past disconnect.
    me_cleanup
        .chunks_state.lock_unpoison().chunks.clear();
    {
        eprintln!("[spine] {} left (from {})", me_cleanup.name, peer);
        {
            // remove owned projectile/bobber entities
            let mut fb = bobbers().lock_unpoison();
            let gone_b: Vec<i32> = fb
                .iter()
                .filter(|b| b.owner == me_cleanup.eid)
                .map(|b| b.eid)
                .collect();
            fb.retain(|b| b.owner != me_cleanup.eid);
            let mut pq = pearls().lock_unpoison();
            let gone_p: Vec<i32> = pq
                .iter()
                .filter(|p| p.owner == me_cleanup.eid)
                .map(|p| p.eid)
                .collect();
            pq.retain(|p| p.owner != me_cleanup.eid);
            for eid in gone_b.iter().chain(gone_p.iter()) {
                broadcast_seen_destroy(*eid);
            }
        }
        drop_player_items_on_death(me_cleanup);
        close_live_menu(me_cleanup, false, false);
        {
            // vanilla containerMenu.removed: cursor and crafting grid
            // are placed back into the inventory (the
            // overflow falls on the ground as item entities)
            let mut back: Vec<Stack> = Vec::new();
            let cur = std::mem::take(&mut *me_cleanup.cursor_guard());
            if cur.1 > 0 {
                back.push(cur);
            }
            {
                let mut menus = me_cleanup.menus.lock_unpoison();
                for (_, st) in std::mem::take(&mut menus.craft)
                    .into_iter()
                    .chain(std::mem::take(&mut menus.craft9))
                {
                    if st.1 > 0 {
                        back.push(st);
                    }
                }
            }
            let mut inv = me_cleanup.inv_guard();
            let mut to_drop: Vec<Stack> = Vec::new();
            for st in back {
                // merge into matching stacks first, then first empty slot
                let mut left = st.1 as i64;
                let cap = item_stack_max(st.0, &st.2);
                for v in inv.values_mut() {
                    if left <= 0 {
                        break;
                    }
                    if v.0 == st.0 && v.2 == st.2 && (v.1 as i64) < cap {
                        let t = (cap - v.1 as i64).min(left);
                        v.1 += t as u8;
                        left -= t;
                    }
                }
                while left > 0 {
                    if let Some(sl) = (9..=44).chain(player_hotbar_menu_slots()).find(|sl| !inv.contains_key(sl)) {
                        let t = left.min(cap) as u8;
                        inv.insert(sl, (st.0, t, st.2.clone()));
                        left -= t as i64;
                    } else {
                        to_drop.push((st.0, left.min(cap) as u8, st.2.clone()));
                        left -= cap.min(left);
                    }
                }
            }
            if !to_drop.is_empty() {
                let dim = *me_cleanup.dim_guard();
                let (px, py, pz, ..) = *me_cleanup.pos_guard();
                for st in to_drop {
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
                            thrower: None,
                        },
                        dim,
                    );
                }
            }
            me_cleanup.menus.lock_unpoison().drag = (-1, Vec::new());
            let inventory_snapshot = inv.clone();
            drop(inv);
            inv_store()
                .lock_unpoison()
                .insert(me_cleanup.name.clone(), inventory_snapshot.clone());
            // A logout persists the dimension the player was actually in, so the next
            // login's 0x2b Join Game and first chunk window resume in that world.
            let record = client_dim_pos(me_cleanup);
            pos_store().lock_unpoison().insert(me_cleanup.name.clone(), record);
            save_live_player_snapshot(me_cleanup, record, &inventory_snapshot);
            // The working copy now lives in `saved_players`; drop the
            // UUID-keyed ender-chest entry or every unique joiner accretes one
            // forever. Rejoin reinserts it from the save (login path).
            entity_containers()
                .lock_unpoison()
                .remove(&EntityContainerKey::EnderChest(me_cleanup.uuid));
        }
        // The player snapshot is now durable in memory/on disk. Let a fast
        // reconnect load it while the remaining world and tracker cleanup runs.
        // Keeping the reservation through the save prevents stale-state races.
        drop(login.take());
        // vanilla `ServerPlayer.disconnect` -> `containerMenu.removed` -> stopOpen:
        // the leaving viewer stops counting before it leaves the client list. The window
        // is read into a local first: `if let Some(open) = *mutex.lock_unpoison()` holds
        // the lock for the whole body, and the body locks it again to clear it.
        if let Some((open, anchor)) = client_open_window_and_anchor(me_cleanup) {
            let audience = client_snapshot();
            let mut before_audience = audience.clone();
            before_audience.push(Arc::clone(me_cleanup));
            let cdim = *me_cleanup.dim_guard();
            let halves = client_window_halves_dim(open, anchor, cdim);
            let before = chest_opener_snapshot_dim(&before_audience, &halves);
            me_cleanup.menus.lock_unpoison().open_chest = None;
            me_cleanup.menus.lock_unpoison().chest_sync = None;
            sync_chest_openers_dim(&audience, &before);
        }
        #[cfg(feature = "neoforge-events")]
        if java_compat::NEOFORGE.get().is_some() {
            let _ = neoforge_event(
                me_cleanup,
                java_compat::S1Event::PlayerLogout(me_cleanup.eid, me_cleanup.name.clone()),
            );
        }
        me_cleanup.actions.lock_unpoison().sleeping = None;
        forget_per_eid_state(me_cleanup.eid);
        // `Entity.remove` on the leaving player: they step out of any vehicle
        // and the vehicle's trackers get the updated SetPassengers.
        live_mount_forget(me_cleanup.eid);
        // A leaving holder drops every lead it held: detach the tethers at the
        // mobs (`0x59(target, -1)` + lead item), the same way mob death does.
        menu_state_clear_client(me_cleanup.eid);
        detach_tethers_involving(me_cleanup.eid, None);
        // vanilla culls the destroy to this entity's trackers
        broadcast_seen_destroy(me_cleanup.eid);
        let p = player_info_remove_pkt(&[me_cleanup.uuid]);
        for viewer in client_snapshot() {
            let _ = send_packet(
                &mut viewer.sock.lock_unpoison(),
                0x3d,
                p.clone(),
            );
        }
        // The last online client list is empty: the snapshot above is the
        // world's final live state, and an idle server's periodic autosave
        // may never run again (the liveness floor counts online clients).
        // Flush through the same gated path as the periodic pass — after the
        // `clients()` lock was released, so snapshot+write never holds it
        // across disk I/O.
        if last_client_left {
            autosave_world();
        }
    }
}

/// The `server-icon.png` favicon for the status reply, loaded once at first
/// ping. An absent or invalid icon is simply omitted — a bad file must never
/// take down a status answer.
fn status_favicon() -> Option<&'static str> {
    static FAVICON: OnceLock<Option<String>> = OnceLock::new();
    FAVICON
        .get_or_init(|| {
            match load_server_icon_favicon(std::path::Path::new("server-icon.png")) {
                Ok(icon) => icon,
                Err(why) => {
                    eprintln!("[spine] {why}");
                    None
                }
            }
        })
        .as_deref()
}

fn status_version_mismatch(s: &mut TcpStream, reason: &str, deadline: Instant) {
    if !matches!(read_packet(s, deadline), Some((0, _))) {
        return;
    }
    // Status has no disconnect packet; report the incompatibility in the
    // server-list description using the normal status response shape.
    let json = format!("{{\"version\":{{\"name\":\"1.21.1\",\"protocol\":767}},\"players\":{{\"max\":0,\"online\":0}},\"description\":{{\"text\":\"{reason}\"}}}}");
    let mut pl = Vec::new();
    write_str(&mut pl, &json);
    let _ = send_packet(s, 0, pl);
    if let Some((1, ping)) = read_packet(s, deadline) {
        let _ = send_packet(s, 1, ping);
    }
}

// A panic in a connection handler must not leak a permanently reserved slot.
struct ConnectionSlot<'a>(&'a AtomicUsize);
impl std::ops::Drop for ConnectionSlot<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}
static IP_CONNS: connection_limits::IpConnections = connection_limits::IpConnections::new();
static LOGINS: connection_limits::LoginRegistry = connection_limits::LoginRegistry::new();

// ---------------- Live pet interact: collar dyes + parrot + wolf armor ----------------
// Wolf/cat tame + sitting already ride `live_mob_interact`; this front half
// covers what it does not know: vanilla dyes on a player-owned collar, the
// parrot (whose `mobInteract` is its own model in `ParrotState`), and the wolf's
// weapon-less body-armor arm. Parrot tame/sit state lives directly in
// `live_mob_states()` (`MobBehaviorState::Parrot`), shared with entity
// metadata, `/data`, `execute on owner`, and `live_parrot_utility_step`.

// `Parrot.mobInteract`'s tame roll is `random.nextInt(10) == 0`; vanilla sends
// entity event 7 on a tame and 6 on a plain feed.
const PARROT_TAMED_EVENT: u8 = 7;
const PARROT_FED_EVENT: u8 = 6;
/// `Parrot.mobInteract` cookie branch: `MobEffects.POISON` for 900 ticks
/// (`new MobEffectInstance(MobEffects.POISON, 900)`) before the
/// `Float.MAX_VALUE` hit.
const PARROT_POISON_TICKS: i32 = 900;

/// Vanilla dye order resolved from the item registry (`DyeColor::from_item`):
/// `white_dye` (0) .. `black_dye` (15).
fn pet_dye_color(item: i64) -> Option<u8> {
    dye_color_value_for_item(item).map(|color| color.id())
}

/// The `ParrotState` view of a parrot's mirrored tame/sit record. `ParrotState`
/// is the authority for `mobInteract`; the mirror keeps the shoulder goal fed
/// from the same facts. A live parrot has no `flying` observation in this
/// server, so the view is always grounded — the same assumption the live tick's
/// shoulder goal makes.
fn parrot_state_view(pet: &PetBehavior) -> ParrotState {
    let mut parrot = ParrotState::new(0);
    parrot.tamed = pet.owner.is_some();
    parrot.owner = pet.owner;
    parrot.sitting_ordered = pet.sitting;
    parrot
}

fn consume_one_item(client: &Client, slot: i16) {
    if client.gm.get() == 1 {
        return;
    }
    let mut inv = client.inv_guard();
    if let Some(stack) = inv.get_mut(&slot) {
        stack.1 -= 1;
        if stack.1 == 0 {
            inv.remove(&slot);
        }
    }
    let updated = inv.get(&slot).cloned().unwrap_or((0, 0, Vec::new()));
    drop(inv);
    resync_slot(client, 0, slot, &updated);
}

enum PetInteract {
    Collar { etype: i64, color: u8 },
    /// `Parrot.mobInteract` fed the parrot one seed/pod; `tamed_now` is the
    /// `nextInt(10) == 0` roll, which vanilla reports as entity event 7 (6 for
    /// a plain feed).
    ParrotFed { tamed_now: bool, sitting: bool },
    Sitting(bool),
    /// `Wolf.mobInteract` put a `wolf_armor` stack in the body slot.
    WolfArmored,
}

/// C2S `megu:subworld_helm_v1` — one 29-byte `SubWorldHelmInput` applied to the
/// addressed live airship through the Create-offload bridge. Returns `true`
/// when the payload was on the helm channel (consumed — malformed frames too,
/// so a bad packet never falls through to the mod-payload handler), `false`
/// for every other channel.
#[cfg(feature = "create-offload")]
fn aeronautics_helm_payload_c2s(client: &Client, body: &[u8]) -> bool {
    let mut sl = body;
    let Some(len) = read_protocol_i32(&mut sl).and_then(|n| usize::try_from(n).ok()) else {
        return false;
    };
    if len > sl.len() {
        return false;
    }
    let (channel, payload) = sl.split_at(len);
    if channel != b"megu:subworld_helm_v1" {
        return false;
    }
    match SubWorldHelmInput::decode(payload) {
        Ok(input) => {
            if let Err(error) = aeronautics_bridge_apply_helm_input(client.eid as u32, &input) {
                eprintln!("[aero] helm input from {}: {error}", client.name);
            }
        }
        Err(error) => eprintln!("[aero] bad helm frame from {}: {error}", client.name),
    }
    true
}

/// S2C 0x58 EntityData carrying a living mob's `DATA_HEALTH_ID` — entity data
/// index 9, `Float` serializer — after the allay/golem interactions move `hp`.
/// Index 8 is `LIVING_ENTITY_FLAGS`, a `Byte`; a health float written there
/// leaves the client's health bar stale and misreads the following bytes.
fn mob_health_metadata(eid: i32, hp: f32) -> Vec<u8> {
    encode_set_entity_data_checked(
        eid,
        &[MetaEntry::new(META_INDEX_HEALTH, MetaValue::Float(hp))],
    )
}

/// Consume exactly one of the stack in inventory `slot` and echo the slot back
/// to the owner — the same container 0x15 resync the bucket path uses.
fn consume_held_one(me: &Arc<Client>, slot: i16) {
    {
        let mut inv = me.inv_guard();
        if let Some((item, count, comps)) = inv.get(&slot).cloned() {
            if count > 1 {
                inv.insert(slot, (item, count - 1, comps));
            } else {
                inv.remove(&slot);
            }
        }
    }
    held_slot_resync(me);
}

/// `ItemUtils.createFilledResult`: with infinite materials (creative) the
/// input stack stays in the hand and the result joins the inventory;
/// otherwise one input is consumed and the emptied slot takes the result. A
/// still-stacked input keeps the remainder and merges the result through the
/// normal pickup path (dropping whatever does not fit).
fn fill_held_result(me: &Client, menu_slot: i16, result: Stack) {
    if me.gm.get() == 1 {
        player_give_or_drop_dim(me, result);
        return;
    }
    let mut emptied = false;
    {
        let mut inv = me.inv_guard();
        if let Some((item, count, comps)) = inv.get(&menu_slot).cloned() {
            if count > 1 {
                inv.insert(menu_slot, (item, count - 1, comps));
            } else {
                inv.insert(menu_slot, result.clone());
                emptied = true;
            }
        }
    }
    inventory_slot_resync(me, menu_slot);
    if !emptied {
        player_give_or_drop_dim(me, result);
    }
}

/// `BottleItem.use`'s water arm: a glass bottle on a `minecraft:water`
/// *source* becomes a water bottle — `minecraft:potion` carrying
/// `PotionContents.createItemStack(Items.POTION, Potions.WATER)`
/// (`[1, 0, 0, 0]`) — through `ItemUtils.createFilledResult`. The fluid name is
/// the source check: flowing cells keep `minecraft:flowing_water`, and the
/// vanilla ray trace is `Fluid.SOURCE_ONLY`.
fn try_fill_water_bottle(me: &Arc<Client>, dim: DimId, pos: BlockPos, held_slot: i16) -> bool {
    let Some(reg) = crate::block_registry::breg() else {
        return false;
    };
    if reg.fluid_name(block_at_dim(dim, pos.0, pos.1, pos.2)) != "minecraft:water" {
        return false;
    }
    let menu_slot = held_player_menu_slot(held_slot);
    let Some((item, _, _)) = me
        .inv_guard()
        .get(&menu_slot)
        .cloned()
    else {
        return false;
    };
    let (Some(bottle), Some(potion)) = (cached_item_id!("glass_bottle"), cached_item_id!("potion")) else {
        return false;
    };
    if item != bottle {
        return false;
    }
    fill_held_result(
        me,
        menu_slot,
        (
            potion,
            1,
            vec![(COMP_POTION_CONTENTS, water_bottle_contents())],
        ),
    );
    true
}

/// Push a mob's current main hand to every tracker: the live
/// `EntityEquipment` row gets the sample the mob now holds (empty after a
/// take) and the 0x5b SetEquipment broadcast rebuilds the hand client-side.
fn sync_mob_main_hand(target: i32, spec_name: &str, stack: Stack) {
    let packet = {
        let mut sides = entity_sides();
        let EntitySideStore {
            equipment,
            wolf_body_armor,
            ..
        } = &mut *sides;
        let eq = equipment.entry(target).or_insert_with(|| {
            default_mob_equipment(spec_name, DIFFICULTY.load(Ordering::Relaxed), 0)
        });
        eq.set(EquipmentSlot::MainHand, stack);
        let body_armor = wolf_body_armor.get(&target).filter(|st| st.1 > 0);
        encode_set_equipment_with_body(target, eq, body_armor)
    };
    broadcast_seen_packet(target, 0x5b, &packet);
}

fn sync_allay_equipment(target: i32, stack: Stack) {
    sync_mob_main_hand(target, "allay", stack);
}

/// `Panda` `handleEating` completion clears the bamboo the panda was
/// holding (`cft.gG` → `setItemSlot(MAINHAND, EMPTY)`); the interact arm sets
/// it when the snack starts.
fn sync_panda_equipment(target: i32, stack: Stack) {
    sync_mob_main_hand(target, "panda", stack);
}

/// `Mob.mobInteract` for the utility mobs: iron golem ingot repair, snow golem
/// pumpkin shear, bogged shearing and allay sample give/take.
/// `villager_raid_interact_mob` decides the trio outcomes; this applies the
/// inventory and wire consequences — held-stack consume/damage plus the slot
/// echo, the interaction sound, the health metadata a healed golem owes
/// watchers, and the equipment packet an allay's hand needs. Returns `true`
/// when the click was consumed.
fn utility_mob_interact(me: &Arc<Client>, target: i32, slot: i16) -> bool {
    if me.gm.get() == 3 {
        return false;
    }
    let held: Option<Stack> = me
        .inv_guard()
        .get(&slot)
        .cloned();
    let held_name = held
        .as_ref()
        .and_then(|st| item_to_name(st.0))
        .unwrap_or("air");
    let mob = mobs()
        .lock_unpoison().get(target)
        .cloned();
    let Some(kind) = mob
        .as_ref()
        .and_then(|m| entity_spec_by_id(m.etype))
        .map(|spec| spec.name.strip_prefix("minecraft:").unwrap_or(spec.name))
    else {
        return false;
    };
    // `Bogged.mobInteract` with shears (`Shearable.shear`): the data-driven
    // `minecraft:shearing/bogged` table rolls the mushroom drops,
    // `set_bogged_sheared` writes `DATA_SHEARED` (entity data index 16)
    // itself, the shear sound plays entity-attached, and the shears take one
    // durability point outside creative.
    if kind == "bogged" && is_shear_tool(held.as_ref().map(|st| st.0).unwrap_or(0)) {
        let Some(mob) = mob else { return false };
        let Some(stacks) = shear_bogged(&mob) else { return false };
        let (mx, my, mz) = mob_xyz(&mob);
        for (item, count, comps) in stacks {
            drop_spawn_scattered(mob.dim, mx, my + 0.5, mz, item, count, comps, 0, None, None);
        }
        broadcast_entity_sound(target, "minecraft:entity.bogged.shear", SOUND_SOURCE_PLAYERS);
        if me.gm.get() != 1 {
            damage_inv_slot(me, slot);
            inventory_slot_resync(me, slot);
        }
        return true;
    }
    let dim = *me.dim_guard();
    let Some(outcome) = villager_raid_interact_mob(dim, target, kind, held_name, me.eid) else {
        return false;
    };
    match outcome {
        MobInteractOutcome::IronGolemRepaired { hp_after } => {
            consume_held_one(me, slot);
            broadcast_entity_sound(target, "minecraft:entity.iron_golem.repair", 6);
            let meta = mob_health_metadata(target, hp_after);
            broadcast_seen_packet(target, 0x58, &meta);
        }
        MobInteractOutcome::SnowGolemSheared => {
            if me.gm.get() != 1 {
                damage_inv_slot(me, slot);
                inventory_slot_resync(me, slot);
            }
            broadcast_entity_sound(target, "minecraft:entity.snow_golem.shear", 6);
            // `SnowGolem.DATA_PUMPKIN_ID` — entity data index 16, `Byte`. The
            // shear dropped it, so watchers see the bare golem.
            let meta = encode_set_entity_data_checked(
                target,
                &[MetaEntry::new(
                    META_INDEX_SNOW_GOLEM_PUMPKIN,
                    MetaValue::Byte(0),
                )],
            );
            broadcast_seen_packet(target, 0x58, &meta);
        }
        MobInteractOutcome::AllayItemGiven => {
            let sample = held
                .map(|(item, _, comps)| (item, 1, comps))
                .unwrap_or((0, 0, Vec::new()));
            consume_held_one(me, slot);
            broadcast_entity_sound(target, "minecraft:entity.allay.item_given", 6);
            sync_allay_equipment(target, sample);
        }
        MobInteractOutcome::AllayItemTaken(stack) => {
            me.inv_guard()
                .insert(slot, stack);
            held_slot_resync(me);
            broadcast_entity_sound(target, "minecraft:entity.allay.item_taken", 6);
            sync_allay_equipment(target, (0, 0, Vec::new()));
        }
    }
    true
}


// === Consolidated from play_protocol_part_20.rs ===

/// `minecraft:wolf` in the 1.21.1 entity-type registry; the other dyed collar
/// in this path belongs to a cat.
const WOLF_ENTITY_TYPE: i64 = 122;

/// The dyed-collar metadata a pet owes its watchers:
/// `Wolf.DATA_COLLAR_COLOR` (index 20) or `Cat.DATA_COLLAR_COLOR` (index 22),
/// both `Int`. The two fields are siblings in the class tree but not in the
/// index space — a cat's collar is neither the wolf's `20` nor its own boolean
/// `RELAX_STATE_ONE` at `21`.
fn pet_collar_metadata(eid: i32, etype: i64, color: u8) -> Vec<u8> {
    let index = if etype == WOLF_ENTITY_TYPE {
        META_INDEX_WOLF_COLLAR
    } else {
        META_INDEX_CAT_COLLAR
    };
    encode_set_entity_data_checked(
        eid,
        &[MetaEntry::new(index, MetaValue::Int(i32::from(color)))],
    )
}

/// `TamableAnimal.DATA_FLAGS_ID` — entity data index 17, `Byte` — the
/// sitting/tame bit field every tracker reads back.
fn tamable_flags_metadata(eid: i32, flags: u8) -> Vec<u8> {
    encode_set_entity_data_checked(
        eid,
        &[MetaEntry::new(
            META_INDEX_TAMABLE_FLAGS,
            MetaValue::Byte(flags),
        )],
    )
}

fn pet_collar_or_parrot_interact(client: &Client, target: i32, slot: i16) -> bool {
    if client.gm.get() == 3
        || !client
            .seen
            .lock_unpoison()
            .contains(&target)
    {
        return false;
    }
    let mob = mobs()
        .lock_unpoison()
        .iter()
        .find(|m| m.eid == target && etype_any(m.etype, &["cat", "parrot", "wolf"]))
        .cloned();
    let Some(mob) = mob else { return false };
    let item = client
        .inv_guard()
        .get(&slot)
        .map(|stack| stack.0)
        .unwrap_or(0);
    let mut effect = None;
    let mut consume = false;
    let mut poisoned = false;
    if etype_is(mob.etype, "parrot") {
        // `Parrot.mobInteract`, decided by `ParrotState::mob_interact`: the six
        // `#minecraft:parrot_food` members feed and roll `nextInt(10) == 0`, a
        // cookie is `#minecraft:parrot_poisonous_food` and is fatal, and any
        // other item on a grounded parrot owned by the clicker toggles the sit
        // order. Matching by item name — not by registry id — is what keeps a
        // mod's own item from impersonating vanilla seed ids.
        let held_name = item_to_name(item).unwrap_or("air");
        let mut states = live_mob_states();
        let state = states
            .entry(target)
            .or_insert_with(|| LiveMobState::new(mob.etype));
        if !matches!(state.behavior, Some(MobBehaviorState::Parrot(_))) {
            state.behavior = Some(MobBehaviorState::Parrot(PetBehavior::new(PetKind::Parrot)));
        }
        if let Some(MobBehaviorState::Parrot(pet)) = &mut state.behavior {
            let mut parrot = parrot_state_view(pet);
            match parrot.mob_interact(client.uuid, held_name, world_rng::next_below(10)) {
                ParrotInteract::Ate { tamed_now } => {
                    consume = true;
                    pet.owner = parrot.owner;
                    pet.sitting = parrot.sitting_ordered;
                    if tamed_now {
                        pet.hp = *mob.hp.lock_unpoison();
                    }
                    effect = Some(PetInteract::ParrotFed {
                        tamed_now,
                        sitting: parrot.sitting_ordered,
                    });
                }
                ParrotInteract::Sat { sitting } => {
                    pet.owner = parrot.owner;
                    pet.sitting = sitting;
                    effect = Some(PetInteract::Sitting(sitting));
                }
                ParrotInteract::Poisoned => {
                    consume = true;
                    poisoned = true;
                }
                ParrotInteract::Pass => {}
            }
        }
    } else if mob.etype == WOLF_ENTITY_TYPE && Some(item) == cached_item_id!("wolf_armor") {
        // `Wolf.mobInteract`'s body-armor arm: a tamed wolf owned by the
        // clicker, wearing no body armor and not a baby, takes one
        // `wolf_armor` into `EquipmentSlot.BODY`.
        let owns = {
            let mut states = live_mob_states();
            let state = states
                .entry(target)
                .or_insert_with(|| LiveMobState::new(mob.etype));
            matches!(
                &state.behavior,
                Some(MobBehaviorState::Wolf(pet)) if pet.owner == Some(client.uuid)
            )
        };
        let wearing = wolf_body_armor()
            .contains_key(&target);
        let baby = live_mob_ages()
            .get(&target)
            .is_some_and(|age| *age < 0);
        if owns && !wearing && !baby {
            wolf_body_armor()
                .insert(target, (item, 1, Vec::new()));
            consume = true;
            effect = Some(PetInteract::WolfArmored);
        }
    } else if mob.etype == WOLF_ENTITY_TYPE && is_shear_tool(item) {
        let owns = {
            let states = live_mob_states();
            states.get(&target).is_some_and(|state| {
                matches!(
                    &state.behavior,
                    Some(MobBehaviorState::Wolf(pet)) if pet.owner == Some(client.uuid)
                )
            })
        };
        if owns {
            let removed = wolf_body_armor()
                .remove(&target)
                .or_else(|| {
                    let mut ex = data_entity_extras();
                    let Some(ExecTag::Compound(fields)) = ex.get_entity_mut(target) else {
                        return None;
                    };
                    let tag = fields.remove(&NbtString::text("body_armor_item"))?;
                    let id = tag
                        .get("id")
                        .and_then(ExecTag::string)
                        .and_then(|s| s.to_utf8().ok())
                        .and_then(|s| name_to_item(&s))?;
                    Some((id, 1, Vec::new()))
                });
            if let Some(ExecTag::Compound(fields)) = data_entity_extras()
                .get_mut(&format!("e:{target}"))
            {
                fields.remove(&NbtString::text("body_armor_item"));
            }
            if let Some(armor_stack) = removed {
                let (mx, my, mz) = mob_xyz(&mob);
                drop_spawn_scattered(
                    mob.dim,
                    mx,
                    my + 0.5,
                    mz,
                    armor_stack.0,
                    armor_stack.1.max(1),
                    armor_stack.2,
                    0,
                    None,
                    None,
                );
                let stripped = wolf_body_armor_packet(target, &(0, 0, Vec::new()));
                broadcast_seen_packet(target, 0x5b, &stripped);
                broadcast_entity_sound(
                    target,
                    "minecraft:item.armor.unequip_wolf",
                    SOUND_SOURCE_NEUTRAL,
                );
                if client.gm.get() != 1 {
                    damage_inv_slot(client, slot);
                    inventory_slot_resync(client, slot);
                }
                return true;
            }
        }
    } else if let Some(color) = pet_dye_color(item) {
        let mut states = live_mob_states();
        let state = states
            .entry(target)
            .or_insert_with(|| LiveMobState::new(mob.etype));
        if let Some(MobBehaviorState::Wolf(pet) | MobBehaviorState::Cat(pet)) =
            &mut state.behavior
        {
            if pet.dye_collar(client.uuid, color) {
                consume = true;
                effect = Some(PetInteract::Collar {
                    etype: mob.etype,
                    color,
                });
            }
        }
    }
    if !consume && effect.is_none() {
        return false;
    }
    if consume {
        consume_one_item(client, slot);
    }
    match effect {
        Some(PetInteract::Collar { etype, color }) => {
            let meta = pet_collar_metadata(target, etype, color);
            broadcast_seen_packet(target, 0x58, &meta);
        }
        Some(PetInteract::ParrotFed { tamed_now, sitting }) => {
            let flags = u8::from(sitting) | (u8::from(tamed_now) << 2);
            let meta = tamable_flags_metadata(target, flags);
            broadcast_seen_packet(target, 0x58, &meta);
            let mut packet = target.to_be_bytes().to_vec();
            packet.push(if tamed_now {
                PARROT_TAMED_EVENT
            } else {
                PARROT_FED_EVENT
            });
            broadcast_seen_packet(target, 0x1f, &packet);
            if tamed_now {
                adv_event(&client.name, "tame_animal", Some(mob.etype));
            }
        }
        Some(PetInteract::Sitting(sitting)) => {
            let flags = u8::from(sitting) | 4;
            let meta = tamable_flags_metadata(target, flags);
            broadcast_seen_packet(target, 0x58, &meta);
        }
        Some(PetInteract::WolfArmored) => {
            let stack = wolf_body_armor()
                .get(&target)
                .cloned()
                .unwrap_or((0, 0, Vec::new()));
            let armored = wolf_body_armor_packet(target, &stack);
            broadcast_seen_packet(target, 0x5b, &armored);
        }
        None => {}
    }
    if poisoned {
        // `Parrot.mobInteract`'s cookie branch: poison first, then the
        // `Float.MAX_VALUE` `playerAttack` hit — always fatal here, and a
        // player kill, so the loot and XP path is `kill_mob`.
        if let Some(poison) = name_to_effect("poison") {
            mob_effects()
                .entry(target)
                .or_default()
                .push(Eff {
                    id: poison,
                    amp: 0,
                    left: PARROT_POISON_TICKS,
                });
        }
        // The cookie hit is a `playerAttack` from the clicker, so the death roll
        // must see that player as its attacker (looting, `killed_by_player`).
        record_mob_loot_attacker(target, client.eid, MobLootDirect::Attacker);
        let (x, y, z, ..) = *mob.pos.lock_unpoison();
        kill_mob(target, mob.etype, x, y, z);
    }
    true
}

/// The renamed stack's `minecraft:custom_name` component decoded to text. The
/// component payload is an NBT string tag — `[8][u16 len][modified UTF-8]` —
/// the same layout `anvil_hover_name` reads.
fn renamed_custom_name(comps: &Comps) -> Option<String> {
    let [8, hi, lo, text @ ..] = comp_get(comps, COMP_CUSTOM_NAME)? else {
        return None;
    };
    let text = text.get(..usize::from(u16::from_be_bytes([*hi, *lo])))?;
    let name = String::from_utf8_lossy(text).into_owned();
    (!name.is_empty()).then_some(name)
}

/// `Bucketable.interactWithBucket` (`cfg.a(cmx, bqq, T)`): a `water_bucket`
/// right-click on a live bucketable mob builds the mob's own bucket
/// (`getBucketItemStack()` + `saveToBucketTag`, i.e. `minecraft:custom_name` and
/// `minecraft:bucket_entity_data`), swaps the held water bucket for it through
/// `ItemUtils.createFilledResult`, and discards the mob. Vanilla checks only
/// `stack.getItem() == Items.WATER_BUCKET` and `entity.isAlive()`; the mob's
/// `*_bucket` item is what fixes the bucketable membership.
fn mob_bucket_capture_interact(client: &Client, target: i32, slot: i16) -> bool {
    if client.gm.get() == 3 {
        return false;
    }
    let held = client
        .inv_guard()
        .get(&slot)
        .map(|stack| stack.0);
    if held != cached_item_id!("water_bucket") {
        return false;
    }
    let mob = mobs()
        .lock_unpoison().get(target)
        .cloned();
    let Some(mob) = mob else { return false };
    if *mob.hp.lock_unpoison() <= 0.0 {
        return false;
    }
    let Some(bucket) = mob_bucket_stack(&mob) else {
        return false;
    };
    fill_held_result(client, slot, bucket);
    // `Bucketable.interactWithBucket` ends with `entity.discard()`.
    if remove_live_mob(target).is_some() {
        live_mount_forget(target);
        mob_equipment().remove(&target);
        broadcast_seen_destroy(target);
    }
    true
}

/// `ServerLevel.addFreshEntity` immediate spawn broadcast for newly spawned
/// mobs (e.g. `/summon`, dispensed boats) so nearby trackers receive
/// `S2C_ADD_ENTITY` + initial metadata synchronously without waiting for the
/// next `interest_tick` sweep.
fn broadcast_live_mob_spawn_to_dim(mob: &Arc<Mob>) {
    let clients = client_snapshot();
    if clients.is_empty() {
        return;
    }
    let (mx, _, mz, ..) = *mob.pos.lock_unpoison();
    let range = entity_tracking_range(mob.etype);
    let chunk = (spatial_chunk_coord(mx), spatial_chunk_coord(mz));
    let packets = if mob.etype == PAINTING_ENTITY_TYPE {
        vec![
            (0x01, spawn_live_painting(mob)),
            (0x58, mob_spawn_meta_packet(mob)),
        ]
    } else {
        let mut pkts = live_mob_spawn_packets(mob);
        if let Some(equipment) = mob_equipment_packet(mob) {
            pkts.push((0x5b, equipment));
        }
        pkts
    };
    for client in clients {
        let (cdim, px, _, pz, _, _) = client_dim_pos(&client);
        if cdim != mob.dim {
            continue;
        }
        let view = client.view.get();
        let in_range = {
            let chunks = client.chunks_guard();
            !chunks.is_empty()
                && chunks.contains(&chunk)
                && entity_in_tracking_range((px, pz), (mx, mz), range, view)
        };
        if !in_range {
            continue;
        }
        let newly_seen = client
            .seen
            .lock_unpoison()
            .insert(mob.eid);
        if !newly_seen {
            continue;
        }
        if let Ok(mut sock) = client.sock.lock() {
            for (pid, body) in &packets {
                let _ = send_packet(&mut sock, *pid, body.clone());
            }
        }
    }
}

/// `LeadItem`/`NameTagItem` `mobInteract`, plus the `Bucketable` capture arm
/// that shares this first `mobInteract` seam. Vanilla
/// `Mob.checkAndHandleImportantInteractions` detaches a mob leashed to the
/// clicking player on any right-click (including an empty hand, emitting
/// `0x59(mob, -1)` and dropping the lead outside creative). Otherwise a lead
/// attaches (`0x59(mob, player)` + one lead consumed outside creative) or
/// detaches an existing tether, and a renamed `name_tag` writes the mob's
/// custom name (metadata slots 2 and 3) and consumes one tag outside creative.
fn leash_name_tag_interact(client: &Client, target: i32, slot: i16) -> bool {
    let gm = client.gm.get();
    if gm == 3 {
        return false;
    }
    if mob_bucket_capture_interact(client, target, slot) {
        return true;
    }
    let mob = mobs()
        .lock_unpoison().get(target)
        .cloned();
    let Some(mob) = mob else { return false };
    let held_by_player = entity_tethers()
        .get(&target)
        .is_some_and(|tether| tether.anchor == TetherAnchor::Entity(client.eid));
    if held_by_player {
        let drop_pos = if gm == 1 {
            None
        } else {
            let (x, y, z, ..) = *mob.pos.lock_unpoison();
            Some((x, y, z))
        };
        detach_tether(target, drop_pos);
        return true;
    }
    let (item, comps) = client
        .inv_guard()
        .get(&slot)
        .map(|stack| (stack.0, stack.2.clone()))
        .unwrap_or((0, Vec::new()));
    if Some(item) == cached_item_id!("lead") {
        if entity_tethers()
            .contains_key(&target)
        {
            let (x, y, z, ..) = *mob.pos.lock_unpoison();
            detach_tether(target, Some((x, y, z)));
        } else {
            attach_tether(vanilla_lead_tether(
                target,
                TetherAnchor::Entity(client.eid),
            ));
            consume_one_item(client, slot);
        }
        return true;
    }
    if Some(item) == cached_item_id!("name_tag") {
        let Some(name) = renamed_custom_name(&comps) else {
            return false;
        };
        mob_custom_names()
            .insert(target, name.clone());
        mark_mob_named_persistent(target);
        if let ExecTag::Compound(fields) = data_entity_extras()
            .entry_entity_or_insert_with(target, || ExecTag::Compound(std::collections::BTreeMap::new()))
        {
            fields.insert(NbtString::text("PersistenceRequired"), ExecTag::Byte(1));
        }
        broadcast_mob_custom_name(target, &name);
        consume_one_item(client, slot);
        return true;
    }
    false
}

/// Vanilla `TamableAnimal` follow teleport: a standing tamed pet more than 12
/// blocks out (`dist_sq > 144.0`) reseats on the nearest safe, solid floor next
/// to its owner. Sitting pets never teleport, and a landing only counts when
/// the block below is solid while the two blocks at foot and head height are
/// not.
fn pet_follow_teleport_step(
    owner_dim: DimId,
    owner_pos: (f64, f64, f64),
    pet_pos: (f64, f64, f64),
    sitting: bool,
    mut is_solid_floor: impl FnMut(DimId, i32, i32, i32) -> bool,
) -> Option<(f64, f64, f64)> {
    if sitting {
        return None;
    }
    let (dx, dy, dz) = (
        owner_pos.0 - pet_pos.0,
        owner_pos.1 - pet_pos.1,
        owner_pos.2 - pet_pos.2,
    );
    if dx * dx + dy * dy + dz * dz <= 144.0 {
        return None;
    }
    let (ox, oy, oz) = (
        owner_pos.0.floor() as i32,
        owner_pos.1.floor() as i32,
        owner_pos.2.floor() as i32,
    );
    for dy in -1..=1i32 {
        for dx in -3..=3i32 {
            for dz in -3..=3i32 {
                let (bx, by, bz) = (ox + dx, oy + dy, oz + dz);
                if is_solid_floor(owner_dim, bx, by - 1, bz)
                    && !is_solid_floor(owner_dim, bx, by, bz)
                    && !is_solid_floor(owner_dim, bx, by + 1, bz)
                {
                    return Some((bx as f64 + 0.5, by as f64, bz as f64 + 0.5));
                }
            }
        }
    }
    None
}

// ---------------- Lane P8a: dimension-scoped interact helpers ----------------
// The legacy interact helpers in `menus_and_items.rs` read `block_at` and key
// containers with `ContainerKey::ow` — Overworld only. These variants thread
// the interacting player's dimension through every world read and container
// key, so a chest clicked in the Nether resolves Nether blocks and Nether
// storage.

/// `chest_window_halves` that keeps each half's dimension from its key.
fn chest_window_halves_dim(open: (ContainerKey, Option<ContainerKey>)) -> Vec<DimBlockPos> {
    let mut out: Vec<DimBlockPos> = Vec::new();
    for key in [Some(open.0), open.1].into_iter().flatten() {
        if let ContainerKey::Block((dim, x, y, z)) = key {
            if !out.contains(&(dim, x, y, z)) {
                out.push((dim, x, y, z));
            }
        }
    }
    out
}
/// `client_window_halves` keeping dimensions: an ender window exposes only its
/// anchor half, which lives in the clicking client's dimension.
fn client_window_halves_dim(
    open: (ContainerKey, Option<ContainerKey>),
    anchor: Option<BlockPos>,
    client_dim: DimId,
) -> Vec<DimBlockPos> {
    if matches!(open, (ContainerKey::EnderChest(_), None)) {
        return anchor
            .into_iter()
            .map(|p| (client_dim, p.0, p.1, p.2))
            .collect();
    }
    chest_window_halves_dim(open)
}
/// `ChestBlock.isBlockedChestByBlock` in `dim`: true when `pos.above()` is a
/// redstone conductor in that dimension.
fn is_blocked_chest_by_block_dim(dim: DimId, pos: BlockPos) -> bool {
    if dim == DimId::Overworld {
        return is_blocked_chest_by_block(pos);
    }
    let above = block_at_dim(dim, pos.0, pos.1 + 1, pos.2);
    breg().is_some_and(|reg| reg.is_redstone_conductor(above))
}
/// `ChestBlock.isChestBlockedAt` in `dim`.
fn is_chest_blocked_at_dim(dim: DimId, pos: BlockPos) -> bool {
    is_blocked_chest_by_block_dim(dim, pos) || is_cat_sitting_on_chest(pos)
}
/// `ChestBlock.getMenuProvider` in `dim`: a single chest is blocked when its
/// cell is, a double chest when EITHER half is.
fn chest_window_blocked_dim(dim: DimId, open: (ContainerKey, Option<ContainerKey>)) -> bool {
    if dim == DimId::Overworld {
        return chest_window_blocked(open);
    }
    chest_window_halves(open)
        .into_iter()
        .any(|pos| is_chest_blocked_at_dim(dim, pos))
}
/// `half_openers` in `dim`: openers whose window carries this dimensioned block
/// key, plus the ender-chest anchor match.
fn half_openers_dim(dim: DimId, audience: &[Arc<Client>], pos: BlockPos) -> u32 {
    let key = ContainerKey::Block((dim, pos.0, pos.1, pos.2));
    audience
        .iter()
        .filter(|c| {
            if c.is_spectator() {
                return false;
            }
            let Ok(menus) = c.menus.lock() else {
                return false;
            };
            let Some((a, b)) = menus.open_chest else {
                return false;
            };
            if a == key || b == Some(key) {
                return true;
            }
            if matches!(a, ContainerKey::EnderChest(_)) && b.is_none() {
                let anchor = menus
                    .chest_sync
                    .as_ref()
                    .filter(|st| st.window == (a, b))
                    .and_then(|st| st.anchor);
                drop(menus);
                // An ender window only opens the block in the client's own
                // dimension: same coordinates elsewhere are a different chest.
                if *c.dim_guard() != dim {
                    return false;
                }
                return anchor == Some(pos);
            }
            false
        })
        .count() as u32
}
/// `chest_opener_snapshot` over dimensioned halves: the count of every half
/// before a window change, so the change can be diffed rather than assumed.
fn chest_opener_snapshot_dim(
    audience: &[Arc<Client>],
    halves: &[DimBlockPos],
) -> Vec<(DimBlockPos, u32)> {
    halves
        .iter()
        .map(|&(d, x, y, z)| ((d, x, y, z), half_openers_dim(d, audience, (x, y, z))))
        .collect()
}
/// The `Level.blockEvent` fanout for one dimension: `Level.blockEvent` is
/// per-level, so a chest's opener-count event never reaches clients in another
/// dimension even when their coordinates are within earshot.
fn broadcast_block_event_dim(
    audience: &[Arc<Client>],
    dim: DimId,
    pos: BlockPos,
    action: u8,
    param: u8,
) {
    let block_id =
        breg().and_then(|reg| reg.block_id_of(block_at_dim(dim, pos.0, pos.1, pos.2)));
    broadcast_block_event_dim_block(audience, dim, pos, action, param, block_id);
}

/// `broadcast_block_event_dim` with the block id supplied by the caller —
/// `PistonBaseBlock`'s retraction event fires while its cell already reads
/// `moving_piston`, but vanilla's packet names the piston block itself.
fn broadcast_block_event_dim_block(
    audience: &[Arc<Client>],
    dim: DimId,
    pos: BlockPos,
    action: u8,
    param: u8,
    block: Option<i32>,
) {
    let Some(block) = block else {
        return;
    };
    let mut body = Vec::with_capacity(12);
    write_pos(&mut body, pos.0, pos.1, pos.2);
    body.push(action);
    body.push(param);
    write_varint(&mut body, i64::from(block));
    fanout_in(
        audience,
        |c| {
            if *c.dim_guard() != dim {
                return false;
            }
            let at = *c.pos_guard();
            let (dx, dy, dz) = (
                at.0 - f64::from(pos.0),
                at.1 - f64::from(pos.1),
                at.2 - f64::from(pos.2),
            );
            dx * dx + dy * dy + dz * dz <= 64.0 * 64.0
        },
        |_| (0x08, body.clone()),
    );
}
/// The `0x09` block-update fanout for one dimension, the counterpart of
/// `broadcast_block_event_dim` for the barrel `open` toggle.
fn broadcast_block_update_dim(audience: &[Arc<Client>], dim: DimId, pos: BlockPos, state: u32) {
    let mut body = Vec::with_capacity(12);
    write_pos(&mut body, pos.0, pos.1, pos.2);
    write_varint(&mut body, i64::from(state));
    let chunk = (pos.0 >> 4, pos.2 >> 4);
    fanout_in(
        audience,
        |c| {
            if *c.dim_guard() != dim {
                return false;
            }
            if c.chunks_state.lock_unpoison().chunks.contains(&chunk)
            {
                return true;
            }
            let at = *c.pos_guard();
            let (dx, dy, dz) = (
                at.0 - f64::from(pos.0),
                at.1 - f64::from(pos.1),
                at.2 - f64::from(pos.2),
            );
            dx * dx + dy * dy + dz * dz <= 64.0 * 64.0
        },
        |_| (0x09, body.clone()),
    );
}
/// `sync_chest_openers` over dimensioned halves: each half's block reads and
/// `openedBy` writes stay inside the half's own dimension.
fn sync_chest_openers_dim(audience: &[Arc<Client>], before: &[(DimBlockPos, u32)]) {
    let mut sound_emitted = false;
    for &((dim, x, y, z), previous) in before {
        let pos = (x, y, z);
        let now = half_openers_dim(dim, audience, pos);
        if now != previous {
            let st = block_at_dim(dim, x, y, z);
            let block_name = breg().map(|reg| reg.name_of(st)).unwrap_or("");
            let transition = (previous == 0) != (now == 0);
            if let Some(reg) = breg().filter(|reg| reg.name_of(st) == "minecraft:barrel") {
                if transition {
                    let next = reg.with_prop(st, "open", if now > 0 { "true" } else { "false" });
                    if next != st {
                        set_block_dim(dim, x, y, z, next);
                        broadcast_block_update_dim(audience, dim, pos, next);
                    }
                }
            } else {
                // vanilla writes the count with `writeByte`: the wire field is a byte.
                broadcast_block_event_dim(audience, dim, pos, 1, now as u8);
            }
            if block_name == "minecraft:trapped_chest" {
                set_trapped_chest_power_dim(dim, pos, now.min(15) as u8);
                with_save_guard(|| {
                    with_redstone_origins(|| {
                        run_redstone_pass(dim, RsPos(x, y, z), None);
                        if y > dim.min_y() {
                            run_redstone_pass(dim, RsPos(x, y - 1, z), None);
                        }
                    });
                });
            }
            if transition && !sound_emitted {
                let opening = now > 0;
                if let Some(sound_name) = block_behaviour_facts()
                    .and_then(|facts| facts.block(block_name))
                    .and_then(|fact| if opening { fact.open_sound } else { fact.close_sound })
                {
                    play_world_sound(
                        dim,
                        sound_name,
                        SOUND_SOURCE_BLOCKS,
                        f64::from(x) + 0.5,
                        f64::from(y) + 0.5,
                        f64::from(z) + 0.5,
                        0.5,
                        0.95,
                    );
                    sound_emitted = true;
                }
            }
        }
    }
}
/// `chest_window` in `dim`: the Overworld keeps the legacy helper, other
/// dimensions resolve through the dimension-aware twin.
fn chest_window_for_player(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
) -> (ContainerKey, Option<ContainerKey>) {
    if dim == DimId::Overworld {
        chest_window(x, y, z)
    } else {
        chest_window_dim(dim, x, y, z)
    }
}
/// `ChestBlock.candidatePartnerFacing` in `dim`.
fn chest_candidate_partner_facing_dim(dim: DimId, pos: BlockPos, name: &str) -> Option<HFace> {
    if dim == DimId::Overworld {
        return chest_candidate_partner_facing(pos, name);
    }
    let st = block_at_dim(dim, pos.0, pos.1, pos.2);
    if breg()?.name_of(st) != name {
        return None;
    }
    if chest_type(st)? != "single" {
        return None;
    }
    chest_facing(st)
}
/// `ChestBlock.getStateForPlacement` in `dim`: the same facing and pairing
/// rules, but every neighbour read lands in the placing player's dimension.
fn chest_placement_state_dim(
    dim: DimId,
    name: &str,
    pos: BlockPos,
    yaw: f32,
    sneaking: bool,
    face: u8,
) -> u32 {
    if dim == DimId::Overworld {
        return chest_placement_state(name, pos, yaw, sneaking, face);
    }
    let Some(reg) = breg() else { return 0 };
    let mut facing = HFace::from_yaw(yaw).opposite();
    let mut kind = "single";
    // Sneaking against a horizontal face claims that side: only the clicked
    // block may become the partner, and only when its facing is on the other axis.
    if sneaking {
        if let Some(clicked) = HFace::from_face(face) {
            let back = clicked.opposite();
            let (bx, bz) = back.step();
            let behind = (pos.0 + bx, pos.1, pos.2 + bz);
            if let Some(candidate) = chest_candidate_partner_facing_dim(dim, behind, name) {
                if candidate.axis() != clicked.axis() {
                    facing = candidate;
                    kind = if candidate.counter_clock_wise() == back {
                        "right"
                    } else {
                        "left"
                    };
                }
            }
        }
    }
    // Otherwise the pair axis is perpendicular to facing: clockwise is LEFT,
    // then counter-clockwise is RIGHT (vanilla order, first match wins).
    if kind == "single" && !sneaking {
        let (cx, cz) = facing.clock_wise().step();
        let clockwise = (pos.0 + cx, pos.1, pos.2 + cz);
        if chest_candidate_partner_facing_dim(dim, clockwise, name) == Some(facing) {
            kind = "left";
        } else {
            let (cx, cz) = facing.counter_clock_wise().step();
            let counter = (pos.0 + cx, pos.1, pos.2 + cz);
            if chest_candidate_partner_facing_dim(dim, counter, name) == Some(facing) {
                kind = "right";
            }
        }
    }
    let waterlogged =
        reg.fluid_name(block_at_dim(dim, pos.0, pos.1, pos.2)) == "minecraft:water";
    let st = reg.state_of(name, None);
    let st = reg.with_prop(st, "facing", facing.name());
    let st = reg.with_prop(st, "type", kind);
    reg.with_prop(st, "waterlogged", if waterlogged { "true" } else { "false" })
}
/// `ServerboundResourcePackPacket` statuses that end the connection when the
/// pack is required (`handleResourcePack` disconnects on Declined,
/// FailedDownload, InvalidUrl and FailedReload). Optional packs — and
/// successful or progress statuses — never disconnect.
fn resource_pack_status_disconnects(status: Option<i64>) -> bool {
    resource_pack_required() && matches!(status, Some(1 | 2 | 5 | 6))
}

