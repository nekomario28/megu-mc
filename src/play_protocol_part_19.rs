// SPDX-License-Identifier: LGPL-3.0-or-later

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
        .inv
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    save_live_player_snapshot(me_cleanup, client_dim_pos(me_cleanup), &preliminary_inventory);
    // EOF ends the live session immediately. Do this before item, menu and
    // persistence work so status/login admission stops counting a dead socket.
    let mut cls = clients().lock().unwrap_or_else(|e| e.into_inner());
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
        .chunks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    {
        eprintln!("[spine] {} left (from {})", me_cleanup.name, peer);
        {
            // remove owned projectile/bobber entities
            let mut fb = bobbers().lock().unwrap_or_else(|e| e.into_inner());
            let gone_b: Vec<i32> = fb
                .iter()
                .filter(|b| b.owner == me_cleanup.eid)
                .map(|b| b.eid)
                .collect();
            fb.retain(|b| b.owner != me_cleanup.eid);
            let mut pq = pearls().lock().unwrap_or_else(|e| e.into_inner());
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
            let cur = std::mem::take(&mut *me_cleanup.cursor.lock().unwrap_or_else(|e| e.into_inner()));
            if cur.1 > 0 {
                back.push(cur);
            }
            for g in [&me_cleanup.craft, &me_cleanup.craft9] {
                for (_, st) in std::mem::take(&mut *g.lock().unwrap_or_else(|e| e.into_inner())) {
                    if st.1 > 0 {
                        back.push(st);
                    }
                }
            }
            let mut inv = me_cleanup.inv.lock().unwrap_or_else(|e| e.into_inner());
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
                let dim = *me_cleanup.dim.lock().unwrap_or_else(|e| e.into_inner());
                let (px, py, pz, ..) = *me_cleanup.pos.lock().unwrap_or_else(|e| e.into_inner());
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
            *me_cleanup.drag.lock().unwrap_or_else(|e| e.into_inner()) = (-1, Vec::new());
            let inventory_snapshot = inv.clone();
            drop(inv);
            inv_store()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(me_cleanup.name.clone(), inventory_snapshot.clone());
            // A logout persists the dimension the player was actually in, so the next
            // login's 0x2b Join Game and first chunk window resume in that world.
            let record = client_dim_pos(me_cleanup);
            pos_store().lock().unwrap_or_else(|e| e.into_inner()).insert(me_cleanup.name.clone(), record);
            save_live_player_snapshot(me_cleanup, record, &inventory_snapshot);
            // The working copy now lives in `saved_players`; drop the
            // UUID-keyed ender-chest entry or every unique joiner accretes one
            // forever. Rejoin reinserts it from the save (login path).
            entity_containers()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&EntityContainerKey::EnderChest(me_cleanup.uuid));
        }
        // The player snapshot is now durable in memory/on disk. Let a fast
        // reconnect load it while the remaining world and tracker cleanup runs.
        // Keeping the reservation through the save prevents stale-state races.
        drop(login.take());
        // vanilla `ServerPlayer.disconnect` -> `containerMenu.removed` -> stopOpen:
        // the leaving viewer stops counting before it leaves the client list. The window
        // is read into a local first: `if let Some(open) = *mutex.lock().unwrap_or_else(|e| e.into_inner())` holds
        // the lock for the whole body, and the body locks it again to clear it.
        if let Some((open, anchor)) = client_open_window_and_anchor(me_cleanup) {
            let audience = client_snapshot();
            let mut before_audience = audience.clone();
            before_audience.push(Arc::clone(me_cleanup));
            let cdim = *me_cleanup.dim.lock().unwrap_or_else(|e| e.into_inner());
            let halves = client_window_halves_dim(open, anchor, cdim);
            let before = chest_opener_snapshot_dim(&before_audience, &halves);
            *me_cleanup.open_chest.lock().unwrap_or_else(|e| e.into_inner()) = None;
            *me_cleanup.chest_sync.lock().unwrap_or_else(|e| e.into_inner()) = None;
            sync_chest_openers_dim(&audience, &before);
        }
        #[cfg(feature = "neoforge-events")]
        if java_compat::NEOFORGE.get().is_some() {
            let _ = neoforge_event(
                me_cleanup,
                java_compat::S1Event::PlayerLogout(me_cleanup.eid, me_cleanup.name.clone()),
            );
        }
        *me_cleanup.sleeping.lock().unwrap_or_else(|e| e.into_inner()) = None;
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
                &mut viewer.sock.lock().unwrap_or_else(|e| e.into_inner()),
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
    if *client.gm.lock().unwrap_or_else(|e| e.into_inner()) == 1 {
        return;
    }
    let mut inv = client.inv.lock().unwrap_or_else(|e| e.into_inner());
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
        let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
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
    if *me.gm.lock().unwrap_or_else(|e| e.into_inner()) == 1 {
        player_give_or_drop_dim(me, result);
        return;
    }
    let mut emptied = false;
    {
        let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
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
        .inv
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&menu_slot)
        .cloned()
    else {
        return false;
    };
    let (Some(bottle), Some(potion)) = (name_to_item("glass_bottle"), name_to_item("potion")) else {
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
        let mut equipment = mob_equipment().lock().unwrap_or_else(|e| e.into_inner());
        let eq = equipment.entry(target).or_insert_with(|| {
            default_mob_equipment(spec_name, DIFFICULTY.load(Ordering::Relaxed), 0)
        });
        eq.set(EquipmentSlot::MainHand, stack);
        encode_set_equipment(target, eq)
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
    if *me.gm.lock().unwrap_or_else(|e| e.into_inner()) == 3 {
        return false;
    }
    let held: Option<Stack> = me
        .inv
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&slot)
        .cloned();
    let held_name = held
        .as_ref()
        .and_then(|st| item_to_name(st.0))
        .unwrap_or("air");
    let mob = mobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|m| m.eid == target)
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
        if *me.gm.lock().unwrap_or_else(|e| e.into_inner()) != 1 {
            damage_inv_slot(me, slot);
            inventory_slot_resync(me, slot);
        }
        return true;
    }
    let dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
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
            if *me.gm.lock().unwrap_or_else(|e| e.into_inner()) != 1 {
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
            me.inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(slot, stack);
            held_slot_resync(me);
            broadcast_entity_sound(target, "minecraft:entity.allay.item_taken", 6);
            sync_allay_equipment(target, (0, 0, Vec::new()));
        }
    }
    true
}

