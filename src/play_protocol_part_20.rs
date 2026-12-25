// SPDX-License-Identifier: LGPL-3.0-or-later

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
    if *client.gm.lock().unwrap_or_else(|e| e.into_inner()) == 3
        || !client
            .seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&target)
    {
        return false;
    }
    let mob = mobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|m| m.eid == target && etype_any(m.etype, &["cat", "parrot", "wolf"]))
        .cloned();
    let Some(mob) = mob else { return false };
    let item = client
        .inv
        .lock()
        .unwrap_or_else(|e| e.into_inner())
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
        let mut states = live_mob_states().lock().unwrap_or_else(|e| e.into_inner());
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
                        pet.hp = *mob.hp.lock().unwrap_or_else(|e| e.into_inner());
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
    } else if mob.etype == WOLF_ENTITY_TYPE && Some(item) == name_to_item("wolf_armor") {
        // `Wolf.mobInteract`'s body-armor arm: a tamed wolf owned by the
        // clicker, wearing no body armor and not a baby, takes one
        // `wolf_armor` into `EquipmentSlot.BODY`.
        let owns = {
            let mut states = live_mob_states().lock().unwrap_or_else(|e| e.into_inner());
            let state = states
                .entry(target)
                .or_insert_with(|| LiveMobState::new(mob.etype));
            matches!(
                &state.behavior,
                Some(MobBehaviorState::Wolf(pet)) if pet.owner == Some(client.uuid)
            )
        };
        let wearing = wolf_body_armor()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&target);
        let baby = live_mob_ages()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&target)
            .is_some_and(|age| *age < 0);
        if owns && !wearing && !baby {
            wolf_body_armor()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(target, (item, 1, Vec::new()));
            consume = true;
            effect = Some(PetInteract::WolfArmored);
        }
    } else if mob.etype == WOLF_ENTITY_TYPE && is_shear_tool(item) {
        let owns = {
            let states = live_mob_states().lock().unwrap_or_else(|e| e.into_inner());
            states.get(&target).is_some_and(|state| {
                matches!(
                    &state.behavior,
                    Some(MobBehaviorState::Wolf(pet)) if pet.owner == Some(client.uuid)
                )
            })
        };
        if owns {
            let removed = wolf_body_armor()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&target)
                .or_else(|| {
                    let mut ex = data_entity_extras().lock().unwrap_or_else(|e| e.into_inner());
                    let Some(ExecTag::Compound(fields)) = ex.get_mut(&format!("e:{target}")) else {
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
                .lock()
                .unwrap_or_else(|e| e.into_inner())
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
                if *client.gm.lock().unwrap_or_else(|e| e.into_inner()) != 1 {
                    damage_inv_slot(client, slot);
                    inventory_slot_resync(client, slot);
                }
                return true;
            }
        }
    } else if let Some(color) = pet_dye_color(item) {
        let mut states = live_mob_states().lock().unwrap_or_else(|e| e.into_inner());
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
                .lock()
                .unwrap_or_else(|e| e.into_inner())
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
                .lock()
                .unwrap_or_else(|e| e.into_inner())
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
        let (x, y, z, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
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
    if *client.gm.lock().unwrap_or_else(|e| e.into_inner()) == 3 {
        return false;
    }
    let held = client
        .inv
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&slot)
        .map(|stack| stack.0);
    if held != name_to_item("water_bucket") {
        return false;
    }
    let mob = mobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|mob| mob.eid == target)
        .cloned();
    let Some(mob) = mob else { return false };
    if *mob.hp.lock().unwrap_or_else(|e| e.into_inner()) <= 0.0 {
        return false;
    }
    let Some(bucket) = mob_bucket_stack(&mob) else {
        return false;
    };
    fill_held_result(client, slot, bucket);
    // `Bucketable.interactWithBucket` ends with `entity.discard()`.
    if remove_live_mob(target).is_some() {
        live_mount_forget(target);
        lk(mob_equipment()).remove(&target);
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
    let (mx, _, mz, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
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
        let view = *client.view.lock().unwrap_or_else(|e| e.into_inner());
        let in_range = {
            let chunks = client.chunks.lock().unwrap_or_else(|e| e.into_inner());
            !chunks.is_empty()
                && chunks.contains(&chunk)
                && entity_in_tracking_range((px, pz), (mx, mz), range, view)
        };
        if !in_range {
            continue;
        }
        let newly_seen = client
            .seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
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
    let gm = *client.gm.lock().unwrap_or_else(|e| e.into_inner());
    if gm == 3 {
        return false;
    }
    if mob_bucket_capture_interact(client, target, slot) {
        return true;
    }
    let mob = mobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|m| m.eid == target)
        .cloned();
    let Some(mob) = mob else { return false };
    let held_by_player = entity_tethers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&target)
        .is_some_and(|tether| tether.anchor == TetherAnchor::Entity(client.eid));
    if held_by_player {
        let drop_pos = if gm == 1 {
            None
        } else {
            let (x, y, z, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
            Some((x, y, z))
        };
        detach_tether(target, drop_pos);
        return true;
    }
    let (item, comps) = client
        .inv
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&slot)
        .map(|stack| (stack.0, stack.2.clone()))
        .unwrap_or((0, Vec::new()));
    if Some(item) == name_to_item("lead") {
        if entity_tethers()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&target)
        {
            let (x, y, z, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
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
    if Some(item) == name_to_item("name_tag") {
        let Some(name) = renamed_custom_name(&comps) else {
            return false;
        };
        mob_custom_names()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(target, name.clone());
        mark_mob_named_persistent(target);
        if let ExecTag::Compound(fields) = data_entity_extras()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(format!("e:{target}"))
            .or_insert_with(|| ExecTag::Compound(std::collections::BTreeMap::new()))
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
            if !is_ender_key((x, y, z)) && !out.contains(&(dim, x, y, z)) {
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
    if matches!(open, (ContainerKey::Block(ek), None) if is_ender_key((ek.1, ek.2, ek.3))) {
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
            let open = match c.open_chest.lock() {
                Ok(g) => *g,
                Err(_) => return false,
            };
            let Some((a, b)) = open else {
                return false;
            };
            if a == key || b == Some(key) {
                return true;
            }
            if matches!(a, ContainerKey::Block(ek) if is_ender_key((ek.1, ek.2, ek.3))) && b.is_none() {
                // An ender window only opens the block in the client's own
                // dimension: same coordinates elsewhere are a different chest.
                if *c.dim.lock().unwrap_or_else(|e| e.into_inner()) != dim {
                    return false;
                }
                return c
                    .chest_sync
                    .lock()
                    .ok()
                    .and_then(|s| {
                        s.as_ref()
                            .filter(|st| st.window == (a, b))
                            .and_then(|st| st.anchor)
                    })
                    == Some(pos);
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
            if *c.dim.lock().unwrap_or_else(|e| e.into_inner()) != dim {
                return false;
            }
            let at = *c.pos.lock().unwrap_or_else(|e| e.into_inner());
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
            if *c.dim.lock().unwrap_or_else(|e| e.into_inner()) != dim {
                return false;
            }
            if c.chunks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&chunk)
            {
                return true;
            }
            let at = *c.pos.lock().unwrap_or_else(|e| e.into_inner());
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

