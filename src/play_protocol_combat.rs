// ---------- animal interactions ----------
//
// `Sheep.shear`, `Cow`/`MushroomCow`/`Goat` `mobInteract` and
// `MushroomCow.shear` — the four vanilla right-click paths that turn a held
// item into a world or inventory result. Every item and entity type is named
// through the registries (`name_to_item`/`name_to_etype`) so no bare id appears
// in the matching code, and every drop lands in the mob's own dimension.

/// `MushroomCow.shear`'s drop loop: five mushrooms per shear.
const MOOSHROOM_SHEAR_DROPS: u32 = 5;

/// `Animal.setInLove` writes `600` game ticks of love. `mob_live_tick` counts
/// the same timer down once per game tick, so the constant is in game ticks.
const ANIMAL_LOVE_TICKS: i32 = 600;

/// `AgeableMob.getSpeedUpSecondsWhenFeeding(-age)` expressed in ticks:
/// `(int)((float)(age / 20) * 0.1F)` seconds is one tenth of a baby's remaining
/// growth, truncated exactly where the `i2f` / `fmul` / `f2i` chain truncates,
/// and `AgeableMob.ageUp` then multiplies the seconds by 20.
fn feeding_age_up_ticks(remaining_age: i32) -> i32 {
    ((remaining_age / 20) as f32 * 0.1) as i32 * 20
}

/// The items these interactions produce, resolved once from the registry table.
struct AnimalItems {
    /// `Items.MILK_BUCKET` — the result of milking a cow, mooshroom or goat.
    milk_bucket: i64,
    /// `Items.MUSHROOM_STEW` — the result of a bowl on a mooshroom.
    mushroom_stew: i64,
    red_mushroom: i64,
    brown_mushroom: i64,
    /// `white_wool` is the sheep default colour; the other fifteen resolve the
    /// same way through [`sheep_wool_item`].
    white_wool: i64,
}

fn animal_items() -> &'static AnimalItems {
    static ITEMS: OnceLock<AnimalItems> = OnceLock::new();
    ITEMS.get_or_init(|| AnimalItems {
        milk_bucket: name_to_item("milk_bucket").unwrap_or(-1),
        mushroom_stew: name_to_item("mushroom_stew").unwrap_or(-2),
        red_mushroom: name_to_item("red_mushroom").unwrap_or(-3),
        brown_mushroom: name_to_item("brown_mushroom").unwrap_or(-4),
        white_wool: name_to_item("white_wool").unwrap_or(-5),
    })
}

/// `ItemStack.is(registryName)` for an id already resolved off the held stack.
fn held_is(held: i64, name: &str) -> bool {
    held > 0 && name_to_item(name) == Some(held)
}

/// The common mod/datapack shear tags, in probe order: the cross-loader `c:`
/// tag, its Fabric spelling, and the legacy loader tag a NeoForge-era mod still
/// ships.
const MOD_SHEAR_TOOL_TAGS: [&str; 4] = [
    "c:tools/shear",
    "c:shears",
    "fabric:shears",
    "forge:shears",
];

/// `true` when `item` is a member of the item tag `tag`, through the datapack
/// `item` category, the legacy mirror the loader keeps in step with it, the
/// vanilla smithing-tag fallbacks, the merged cross-mod index a scanned mod
/// JAR fills, or the pinned vanilla `tags/item` file itself. Each source is
/// asked with its own guard, so no two global locks are ever held together
/// here. The pinned file is only consulted when neither loaded store defines
/// the tag at all — a pack-resolved tag is never widened by it.
fn item_in_tag(item: i64, tag: &str) -> bool {
    if item <= 0 {
        return false;
    }
    let canonical = canonical_resource_id(tag);
    let (packed, packed_known) = {
        let registry = datapack_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let map = registry.tags.get("item");
        (
            map.is_some_and(|map| dp_item_tag_match(map, &canonical, item)),
            map.is_some_and(|map| map.contains_key(&canonical)),
        )
    };
    let (mirrored, mirror_known) = {
        let legacy = item_tags().lock().unwrap_or_else(|e| e.into_inner());
        (
            dp_item_tag_match(&legacy, &canonical, item),
            legacy.contains_key(&canonical) || legacy.contains_key(dp_bare_id(&canonical)),
        )
    };
    packed
        || mirrored
        || vanilla_item_tag_fallback(&canonical, item)
        || live_mod_item_in_tag(item, &canonical)
        || (!(packed_known || mirror_known) && pinned_item_tag_contains(&canonical, item))
}

/// The `#minecraft:<kind>_food` item tag `Animal.mobInteract`'s `isFood` reads
/// for a species: the entity's own registry path plus `_food`, except
/// `MushroomCow`, which keeps `Cow.isFood` (`cow_food`) — a class-inheritance
/// fact from the pinned jar. The feed arm and the mount gate share this one
/// derivation so a species cannot drift between them.
fn animal_food_tag(etype: i64) -> Option<String> {
    let name = entity_spec_by_id(etype)?.name;
    let kind = name.strip_prefix("minecraft:").unwrap_or(name);
    Some(match kind {
        "mooshroom" => "cow_food".to_owned(),
        other => format!("{other}_food"),
    })
}

/// The pinned vanilla `data/<ns>/tags/item/<name>.json` file — the same bytes
/// the enabled vanilla pack would have loaded — for a tag no pack and no
/// legacy row defines (a boot before `reload_datapacks`, or a headless test).
/// Vanilla's own `TagManager` likewise always carries the built-in pack.
fn pinned_item_tag_contains(canonical: &str, item: i64) -> bool {
    let Some(name) = item_to_name(item) else {
        return false;
    };
    pinned_tag_contains("tags/item", canonical, &dp_norm_id(name))
}

/// `Sheep.shear`'s and `IShearable`'s tool test: the vanilla shears, or any
/// item a common mod/datapack shear tag names — so modded shears shear a
/// vanilla sheep out of the box.
fn is_shear_tool(held: i64) -> bool {
    held > 0
        && (held_is(held, "shears")
            || MOD_SHEAR_TOOL_TAGS
                .iter()
                .any(|tag| item_in_tag(held, tag)))
}

/// `mobInteract`'s empty-bucket branch: the vanilla bucket, or a mod item a
/// common empty-bucket tag names.
fn is_empty_bucket_tool(held: i64) -> bool {
    held > 0 && (held_is(held, "bucket") || item_in_tag(held, "c:buckets/empty"))
}

/// `MushroomCow.mobInteract`'s bowl branch: the vanilla bowl, or a mod item a
/// common bowl tag names.
fn is_bowl_tool(held: i64) -> bool {
    held > 0 && (held_is(held, "bowl") || item_in_tag(held, "c:bowls"))
}

/// An entity type id by registry name, `-1` when the registry has no such row —
/// a value no live `Mob.etype` can hold.
fn animal_etype(name: &str) -> i64 {
    name_to_etype(name).unwrap_or(-1)
}

/// `Cow`, `MushroomCow` and `Goat` answer an empty bucket; `Pig` does not.
fn milkable_etypes() -> [i64; 3] {
    [
        animal_etype("cow"),
        animal_etype("mooshroom"),
        animal_etype("goat"),
    ]
}

/// The mob's feet position.
fn mob_xyz(mob: &Mob) -> (f64, f64, f64) {
    let p = mob.pos.lock().unwrap_or_else(|e| e.into_inner());
    (p.0, p.1, p.2)
}

/// `Panda.mobInteract`'s food else-branch (`cft.b` offsets 135-235): while
/// not sitting or lying, `sit()` marks the panda (flags byte 22, bit 0x08),
/// the eat counter (index 19) starts at 1, the mob's main hand takes one of
/// the food stack — a previously held item is `spawnAtLocation`ed unless the
/// player is secondary-using — and `usePlayerItem` consumes one.
/// `Panda.handleEating` (`live_utility_mob_tick`) finishes the snack. The
/// `isScared` (thunder) FAIL and `isOnBack` stand-up precedents are states
/// this live model does not carry.
fn live_panda_eat_snack(me: &Client, mob: &Mob, held_it: i64, hand_slot: i16) {
    let flags = {
        let mut states = live_native_utility_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let panda = match states
            .entry(mob.eid)
            .or_insert_with(|| NativeUtilityState::Panda(PandaState::default()))
        {
            NativeUtilityState::Panda(panda) => panda,
            _ => return,
        };
        // Server-side FAIL while already sitting (`x()` at `cft.b:146`).
        if panda.sitting() {
            return;
        }
        panda.flags |= PANDA_FLAG_SITTING;
        panda.eat_counter = 1;
        panda.flags
    };
    // The main-hand swap (`a(bsy.a)`/`a(bsy.a, cuq)`): a held stack is
    // `spawnAtLocation`ed first unless the player is sneaking.
    let sneaking = *me.sneaking.lock().unwrap_or_else(|e| e.into_inner());
    let (old, equip_packet) = {
        let mut equipment = mob_equipment().lock().unwrap_or_else(|e| e.into_inner());
        let eq = equipment.entry(mob.eid).or_insert_with(|| {
            default_mob_equipment("panda", DIFFICULTY.load(Ordering::Relaxed), 0)
        });
        let old = eq.get(EquipmentSlot::MainHand).clone();
        eq.set(EquipmentSlot::MainHand, (held_it, 1, Vec::new()));
        (old, encode_set_equipment(mob.eid, eq))
    };
    broadcast_seen(mob.eid, move |_| (0x5b, equip_packet.clone()));
    if old.1 > 0 && !sneaking {
        let (mx, my, mz) = mob_xyz(mob);
        drop_spawn_scattered(
            mob.dim,
            mx,
            my + 0.5,
            mz,
            old.0,
            old.1,
            old.2,
            0,
            None,
            None,
        );
    }
    let flags_packet = encode_set_entity_data_checked(
        mob.eid,
        &[MetaEntry::new(22, MetaValue::Byte(flags))],
    );
    broadcast_seen(mob.eid, move |_| (0x58, flags_packet.clone()));
    let counter_packet = encode_set_entity_data_checked(
        mob.eid,
        &[MetaEntry::new(19, MetaValue::Int(1))],
    );
    broadcast_seen(mob.eid, move |_| (0x58, counter_packet.clone()));
    consume_one_item(me, hand_slot);
}

/// `Sheep.getColor()`'s wool item: the sheep's dye id selects one of the
/// sixteen vanilla `<colour>_wool` items, white when no colour was recorded.
fn sheep_wool_item(eid: i32) -> i64 {
    let color = sheep_wool_color(eid);
    let name = megu_core::dye_and_items::DyeColor::by_id(color)
        .unwrap_or(megu_core::dye_and_items::DyeColor::White);
    name_to_item(&format!("{}_wool", name.name())).unwrap_or(animal_items().white_wool)
}

/// `DyeItem.interactLivingEntity` on `Sheep`: `setColor` writes
/// `DATA_WOOL_ID` (index 17 — dye id in the low nibble, sheared bit `0x10`)
/// for every tracker and consumes one dye. Works on sheared sheep too, like
/// vanilla.
fn sheep_dye_interact(me: &Arc<Client>, target: i32, slot: i16) -> bool {
    if *me.gm.lock().unwrap_or_else(|e| e.into_inner()) == 3
        || !me
            .seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&target)
    {
        return false;
    }
    let is_sheep = mobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|m| m.eid == target && m.etype == animal_etype("sheep"));
    if !is_sheep {
        return false;
    }
    let item = me
        .inv
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&slot)
        .map(|stack| stack.0)
        .unwrap_or(0);
    let Some(color) = pet_dye_color(item) else {
        return false;
    };
    w1_wool_colors()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(target, color);
    broadcast_sheep_wool(target);
    consume_one_item(me, slot);
    true
}

/// `Creeper.mobInteract` with flint and steel: `ignite()` sets
/// `DATA_IS_IGNITED` (the fuse then grows without a target) and the held
/// item takes one durability point. Vanilla plays `entity.creeper.primed`.
fn creeper_flint_ignite_interact(me: &Arc<Client>, target: i32, slot: i16) -> bool {
    if *me.gm.lock().unwrap_or_else(|e| e.into_inner()) == 3
        || !me
            .seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&target)
    {
        return false;
    }
    let is_creeper = mobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|m| m.eid == target && etype_is(m.etype, "creeper"));
    if !is_creeper {
        return false;
    }
    let held_flint = me
        .inv
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&slot)
        .is_some_and(|stack| item_to_name(stack.0) == Some("flint_and_steel"));
    if !held_flint {
        return false;
    }
    ignite_creeper(target);
    if *me.gm.lock().unwrap_or_else(|e| e.into_inner()) != 1 {
        damage_inv_slot(me, slot);
        inventory_slot_resync(me, slot);
    }
    let (x, y, z, ..) = mobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|m| m.eid == target)
        .map(|m| *m.pos.lock().unwrap_or_else(|e| e.into_inner()))
        .unwrap_or((0.0, 0.0, 0.0, 0.0, 0.0));
    let sound_dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
    play_world_sound(
        sound_dim,
        "entity.creeper.primed",
        SOUND_SOURCE_NEUTRAL,
        x,
        y,
        z,
        1.0,
        0.5,
    );
    true
}

/// `ItemFrame.interact` (`cja.a(cmx, bqq)`): an occupied frame rotates on any
/// hand (`setRotation(F() + 1)`, stored `% 8`); an empty frame takes the held
/// stack as a `copyWithCount(1)` (`setItem`) and shrinks the hand by one. A
/// tracked `filled_map` is refused (`MapItem.getSavedData` non-null) so the
/// map keeps its own use.
fn frame_interact(me: &Arc<Client>, target: i32, hand_slot: i16) -> bool {
    if *me.gm.lock().unwrap_or_else(|e| e.into_inner()) == 3 {
        return false;
    }
    let mut gen = generated_content()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(fi) = gen.frames.iter().position(|f| f.eid == target) else {
        drop(gen);
        return summoned_frame_interact(me, target, hand_slot);
    };
    let held = me
        .inv
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&hand_slot)
        .cloned();
    let held_empty = held.as_ref().is_none_or(|s| s.0 <= 0 || s.1 == 0);
    if gen.frames[fi].item().is_some() {
        let rot = (gen.frames[fi].rotation() + 1).rem_euclid(8);
        frame_set_field(
            &mut gen.frames[fi],
            "ItemRotation",
            crate::nbt::Tag::Byte(rot as i8),
        );
        let dim = gen.frames[fi].dim();
        let pos = gen.frames[fi].pos().unwrap_or([0.0; 3]);
        drop(gen);
        broadcast_frame_rotation(target, rot);
        wake_comparator_output_signal(
            dim,
            (
                pos[0].floor() as i32,
                pos[1].floor() as i32,
                pos[2].floor() as i32,
            ),
        );
        play_world_sound(
            dim,
            "entity.item_frame.rotate",
            SOUND_SOURCE_NEUTRAL,
            pos[0],
            pos[1],
            pos[2],
            1.0,
            1.0,
        );
        return true;
    }
    let Some(stack) = held.filter(|_| !held_empty) else {
        // Empty hand on an empty frame: vanilla answers SUCCESS, nothing moves.
        return true;
    };
    if item_to_name(stack.0) == Some("filled_map")
        && comp_varint(&stack.2, COMP_MAP_ID).is_some()
    {
        return true;
    }
    // `setItem` stores `itemstack.copyWithCount(1)` — components included.
    let stored: Stack = (stack.0, 1, stack.2.clone());
    let Some(nbt) = stack_to_nbt(0, &stored) else {
        return true;
    };
    frame_set_field(&mut gen.frames[fi], "Item", nbt);
    frame_set_field(&mut gen.frames[fi], "ItemRotation", crate::nbt::Tag::Byte(0));
    let dim = gen.frames[fi].dim();
    let pos = gen.frames[fi].pos().unwrap_or([0.0; 3]);
    drop(gen);
    consume_one_item(me, hand_slot);
    broadcast_frame_item(target, Some(&stored));
    wake_comparator_output_signal(
        dim,
        (
            pos[0].floor() as i32,
            pos[1].floor() as i32,
            pos[2].floor() as i32,
        ),
    );
    play_world_sound(
        dim,
        "entity.item_frame.add_item",
        SOUND_SOURCE_NEUTRAL,
        pos[0],
        pos[1],
        pos[2],
        1.0,
        1.0,
    );
    true
}

/// Same `ItemFrame.interact` path for live `/summon`ed `minecraft:item_frame`
/// and `minecraft:glow_item_frame` entities stored in `mobs()` + `data_entity_extras`.
fn summoned_frame_interact(me: &Arc<Client>, target: i32, hand_slot: i16) -> bool {
    let frame_mob = {
        let ms = mobs().lock().unwrap_or_else(|e| e.into_inner());
        ms.iter()
            .find(|m| {
                m.eid == target
                    && entity_spec_by_id(m.etype).is_some_and(|spec| {
                        matches!(spec.name, "minecraft:item_frame" | "minecraft:glow_item_frame")
                    })
            })
            .cloned()
    };
    let Some(mob) = frame_mob else {
        return false;
    };
    let dim = mob.dim;
    let (px, py, pz, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
    let held = me
        .inv
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&hand_slot)
        .cloned();
    let held_empty = held.as_ref().is_none_or(|s| s.0 <= 0 || s.1 == 0);
    let key = format!("e:{target}");
    let (has_item, cur_rot) = {
        let extras = data_entity_extras()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let root = extras.get(&key);
        let has_item = root
            .and_then(|t| t.get("Item"))
            .is_some_and(|t| matches!(t, ExecTag::Compound(m) if !m.is_empty()));
        let rot = root
            .and_then(|t| t.get("ItemRotation"))
            .and_then(|t| match t {
                ExecTag::Byte(b) => Some(i32::from(*b)),
                ExecTag::Int(i) => Some(*i),
                _ => None,
            })
            .unwrap_or(0);
        (has_item, rot)
    };
    if has_item {
        let rot = (cur_rot + 1).rem_euclid(8);
        {
            let mut extras = data_entity_extras()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut root = extras
                .remove(&key)
                .unwrap_or_else(|| ExecTag::Compound(std::collections::BTreeMap::new()));
            if let ExecTag::Compound(fields) = &mut root {
                fields.insert(
                    crate::nbt::NbtString::text("ItemRotation"),
                    ExecTag::Byte(rot as i8),
                );
            }
            extras.insert(key, root);
        }
        broadcast_frame_rotation(target, rot);
        wake_comparator_output_signal(dim, (px.floor() as i32, py.floor() as i32, pz.floor() as i32));
        play_world_sound(
            dim,
            "entity.item_frame.rotate",
            SOUND_SOURCE_NEUTRAL,
            px,
            py,
            pz,
            1.0,
            1.0,
        );
        return true;
    }
    let Some(stack) = held.filter(|_| !held_empty) else {
        return true;
    };
    if item_to_name(stack.0) == Some("filled_map")
        && comp_varint(&stack.2, COMP_MAP_ID).is_some()
    {
        return true;
    }
    let stored: Stack = (stack.0, 1, stack.2.clone());
    let Some(item_nbt) = data_item_nbt(Some(&stored)) else {
        return true;
    };
    {
        let mut extras = data_entity_extras()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut root = extras
            .remove(&key)
            .unwrap_or_else(|| ExecTag::Compound(std::collections::BTreeMap::new()));
        if let ExecTag::Compound(fields) = &mut root {
            fields.insert(crate::nbt::NbtString::text("Item"), item_nbt);
            fields.insert(
                crate::nbt::NbtString::text("ItemRotation"),
                ExecTag::Byte(0),
            );
        }
        extras.insert(key, root);
    }
    consume_one_item(me, hand_slot);
    broadcast_frame_item(target, Some(&stored));
    wake_comparator_output_signal(dim, (px.floor() as i32, py.floor() as i32, pz.floor() as i32));
    play_world_sound(
        dim,
        "entity.item_frame.add_item",
        SOUND_SOURCE_NEUTRAL,
        px,
        py,
        pz,
        1.0,
        1.0,
    );
    true
}

/// `ItemFrame.hurt` (`cja.a(brk, float)`): while the frame holds a stack and
/// the hit is not the creative bypass, the item pops off as an entity, the
/// `Item` tag clears and `DATA_ITEM` broadcasts the empty stack — the frame
/// itself survives. Otherwise the normal `Entity.hurt` path runs: the frame
/// breaks and its stack spills like `dropAllDeathLoot` (`dB`).
fn item_frame_attack(target: i32, creative: bool) -> bool {
    enum Outcome {
        Pop {
            dim: DimId,
            pos: [f64; 3],
            stack: Stack,
        },
        Break {
            dim: DimId,
            pos: [f64; 3],
            stack: Option<Stack>,
        },
    }
    let outcome = with_save_guard(|| {
        let mut gen = generated_content()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let fi = gen.frames.iter().position(|f| f.eid == target)?;
        let frame = gen.frames[fi].clone();
        let stack = frame_item_stack(&frame);
        let pos = frame.pos().unwrap_or([0.0; 3]);
        let dim = frame.dim();
        match (stack, creative) {
            (Some(stack), false) => {
                if let crate::nbt::Tag::Compound(fields) = &mut gen.frames[fi].data {
                    fields.remove(&crate::nbt::NbtString::text("Item"));
                }
                Some(Outcome::Pop { dim, pos, stack })
            }
            (stack, _) => {
                gen.frames.remove(fi);
                Some(Outcome::Break { dim, pos, stack })
            }
        }
    });
    let Some(outcome) = outcome else {
        return false;
    };
    match outcome {
        Outcome::Pop { dim, pos, stack } => {
            if gr_do_entity_drops() {
                spawn_frame_drop(dim, pos, &stack);
            }
            broadcast_frame_item(target, None);
            wake_comparator_output_signal(
                dim,
                (
                    pos[0].floor() as i32,
                    pos[1].floor() as i32,
                    pos[2].floor() as i32,
                ),
            );
            play_world_sound(
                dim,
                "entity.item_frame.remove_item",
                SOUND_SOURCE_NEUTRAL,
                pos[0],
                pos[1],
                pos[2],
                1.0,
                1.0,
            );
        }
        Outcome::Break { dim, pos, stack } => {
            if !creative && gr_do_entity_drops() {
                if let Some(s) = &stack {
                    spawn_frame_drop(dim, pos, s);
                }
            }
            broadcast_seen_destroy(target);
            wake_comparator_output_signal(
                dim,
                (
                    pos[0].floor() as i32,
                    pos[1].floor() as i32,
                    pos[2].floor() as i32,
                ),
            );
            play_world_sound(
                dim,
                "entity.item_frame.break",
                SOUND_SOURCE_NEUTRAL,
                pos[0],
                pos[1],
                pos[2],
                1.0,
                1.0,
            );
        }
    }
    true
}

/// Spawn the popped/framed stack as an item entity, mirroring the drop half
/// of `break_generated_cart`.
fn spawn_frame_drop(dim: DimId, pos: [f64; 3], stack: &Stack) {
    let drop = Drop {
        eid: NEXT_EID.fetch_add(1, Ordering::SeqCst),
        x: pos[0],
        y: pos[1] + 0.1,
        z: pos[2],
        item: stack.0,
        cnt: stack.1,
        comps: stack.2.clone(),
        age: 0,
        target: None,
        thrower: None,
    }
    .world_scatter(dim);
    spawn_drop_in_dim(drop, dim);
}

/// `MushroomCow.Variant.BROWN` — the `DATA_TYPE` string `thunderHit` and
/// breeding write; `is_mooshroom_brown` is the synced-data store.
fn mooshroom_is_brown(mob: &Mob) -> bool {
    is_mooshroom_brown(mob.eid)
}

/// The mushroom a sheared mooshroom gives up (`MushroomCow.shear` drops the
/// block item of its `Variant`'s block).
fn mooshroom_mushroom_item(mob: &Mob) -> i64 {
    let items = animal_items();
    if mooshroom_is_brown(mob) {
        items.brown_mushroom
    } else {
        items.red_mushroom
    }
}

fn play_c2s_arm_animation(cx: &mut PlayPacketContext<'_>, mut b: &[u8]) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    let animation = match read_varint(&mut b) {
        Some(0) => 0,
        Some(1) => 3,
        _ => return PlayPacketControl::Skip,
    };
    broadcast_seen(me.eid, |_c| {
        (0x03, {
            let mut p = Vec::new();
            write_varint(&mut p, me.eid as i64);
            p.push(animation);
            p
        })
    });
    PlayPacketControl::Handled
}

fn play_c2s_use_item(cx: &mut PlayPacketContext<'_>, b: &[u8]) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    let held_slot = *cx.held_slot;
    // use_item: ack + eat + bow draw
    let mut sl = b;
    let _h = read_varint(&mut sl);
    let seq = read_varint(&mut sl).unwrap_or(0);
    // vanilla `WrittenBookItem.use` → `openItemGui` sends
    // `ClientboundOpenBookPacket` for the used hand.
    let held_item = {
        let inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
        let slot = if _h == Some(1) {
            45
        } else {
            held_player_menu_slot(held_slot)
        };
        inv.get(&slot).map(|v| v.0).unwrap_or(0)
    };
    if held_item == name_to_item("written_book").unwrap_or(-1) {
        if let Some((_, pl)) = encode_play_open_book(_h.unwrap_or(0) as u8) {
            let _ = send_packet(
                &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                0x32,
                pl,
            );
        }
    }
    if !try_use_ender_eye(&me, held_slot, seq) {
        note_item_use_start(&me);
        air_use_item(&me, held_slot, seq, _h, false);
    }
    PlayPacketControl::Handled
}

/// Vanilla 1.21.1 `AbstractHorse.handleEating` / `Llama.handleEating`
/// `(heal, temper, love_food)` parameters for an equine food item. Tag
/// membership (`#minecraft:horse_food` / `#minecraft:llama_food`) is checked
/// first by the caller.
fn equine_food_params(kind: EquineKind, item_name: &str) -> Option<(f32, i32, bool)> {
    let bare = item_name.strip_prefix("minecraft:").unwrap_or(item_name);
    if kind == EquineKind::Llama {
        return match bare {
            "wheat" => Some((2.0, 3, false)),
            "hay_block" => Some((10.0, 6, true)),
            _ => None,
        };
    }
    match bare {
        "wheat" => Some((2.0, 3, false)),
        "sugar" => Some((1.0, 3, false)),
        "hay_block" => Some((20.0, 0, false)),
        "apple" => Some((3.0, 3, false)),
        "golden_carrot" => Some((4.0, 5, true)),
        "golden_apple" | "enchanted_golden_apple" => Some((10.0, 10, true)),
        _ => None,
    }
}

/// Vanilla `AbstractHorse.mobInteract` (`chi.b`) feeding branch: runs before
/// mounting when the player holds a `#minecraft:horse_food` / `#minecraft:llama_food`
/// stack, healing the equine, raising temper when untamed, consuming one item
/// outside Creative, and syncing health metadata (`0x58`).
fn try_feed_equine(me: &Arc<Client>, target: i32, hand_slot: i16) -> bool {
    if me.is_spectator() {
        return false;
    }
    let dim = *lk(&me.dim);
    let Some(mob) = ({
        let ms = mobs().lock().unwrap_or_else(|e| e.into_inner());
        ms.iter().find(|m| m.eid == target && m.dim == dim).cloned()
    }) else {
        return false;
    };
    let Some(kind) = equine_kind_of(mob.etype) else {
        return false;
    };
    let held_item = {
        let inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
        inv.get(&hand_slot).map_or(0, |st| st.0)
    };
    if held_item <= 0 {
        return false;
    }
    let tag = if kind == EquineKind::Llama {
        "llama_food"
    } else {
        "horse_food"
    };
    if !item_in_tag(held_item, tag) {
        return false;
    }
    let Some(item_name) = item_to_name(held_item) else {
        return false;
    };
    let Some((heal, temper_delta, love_food)) = equine_food_params(kind, item_name) else {
        return false;
    };
    let max_hp = {
        let states = live_native_utility_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match states.get(&target) {
            Some(NativeUtilityState::Equine(eq)) => eq.max_health,
            _ => entity_spec_by_id(mob.etype).map_or(30.0, |spec| spec.max_health),
        }
    };
    let mut used = false;
    let mut healed_hp: Option<f32> = None;
    {
        let mut hp = mob.hp.lock().unwrap_or_else(|e| e.into_inner());
        if *hp > 0.0 && *hp < max_hp && heal > 0.0 {
            *hp = (*hp + heal).min(max_hp);
            healed_hp = Some(*hp);
            used = true;
        }
    }
    let tamed = {
        let mut states = live_native_utility_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let state = states
            .entry(target)
            .or_insert_with(|| NativeUtilityState::Equine(EquineState::new(kind)));
        if let NativeUtilityState::Equine(eq) = state {
            if let Some(hp) = healed_hp {
                eq.health = hp;
            }
            if temper_delta > 0 && (used || !eq.tamed) && eq.temper < eq.kind.max_temper() {
                eq.modify_temper(temper_delta);
                used = true;
            }
            eq.tamed
        } else {
            false
        }
    };
    if love_food && tamed {
        let mut love = mob.love.lock().unwrap_or_else(|e| e.into_inner());
        if *love == 0 {
            *love = ANIMAL_LOVE_TICKS;
            used = true;
            drop(love);
            broadcast_seen(target, |_| (0x1f, entity_event_pkt(target, 18)));
        }
    }
    if !used {
        return false;
    }
    if *me.gm.lock().unwrap_or_else(|e| e.into_inner()) != 1 {
        {
            let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((item, count, comps)) = inv.get(&hand_slot).cloned() {
                if count > 1 {
                    inv.insert(hand_slot, (item, count - 1, comps));
                } else {
                    inv.remove(&hand_slot);
                }
            }
        }
        inventory_slot_resync(me, hand_slot);
    }
    if let Some(hp_after) = healed_hp {
        let meta = mob_health_metadata(target, hp_after);
        broadcast_seen_packet(target, 0x58, &meta);
    }
    true
}

fn play_c2s_use_entity_interact(
    me: &Arc<Client>,
    target: i32,
    hand_slot: i16,
) -> PlayPacketControl {
    // Universal mod gate. A registered `UseEntityCallback` /
    // `PlayerInteractEvent.EntityInteract` interceptor answers before any
    // vanilla path runs, and a registered rule may implement this entity's
    // right-click outright (modded shearing, milking, stewing, bottles). Both
    // are one relaxed atomic load when no mod registered anything.
    let verdict = live_mod_dispatch_entity_interact_pre(target);
    if verdict == LIVE_ENTITY_INTERACT_CANCEL || verdict == LIVE_ENTITY_INTERACT_CONSUME {
        return PlayPacketControl::Skip;
    }
    if live_mod_match_entity_interact_rule(me, target, hand_slot) {
        return PlayPacketControl::Skip;
    }
    let dim = *lk(&me.dim);
    let sneaking = *lk(&me.sneaking);
    let cart_target: Option<([u8; 16], &'static str)> = generated_content()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .carts
        .iter()
        .find(|c| c.eid == target && c.dim() == dim)
        .and_then(|c| c.uuid().ok())
        .map(|uuid| (uuid, "Minecart with Chest"))
        .or_else(|| {
            mobs()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .find(|m| m.eid == target && m.dim == dim)
                .and_then(|m| {
                    let (_, title, requires_sneak) = container_vehicle_menu_of(m.etype)?;
                    (!requires_sneak || sneaking).then_some((m.uuid, title))
                })
        });
    if let Some((uuid, title)) = cart_target {
        if *me.gm.lock().unwrap_or_else(|e| e.into_inner()) != 3 {
            unpack_cart_loot_if_needed(uuid);
            let key = ContainerKey::Cart(uuid);
            let (audience, before) =
                if let Some((prev, prev_anchor)) = client_open_window_and_anchor(me) {
                    let aud = client_snapshot();
                    let cdim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
                    let halves = client_window_halves_dim(prev, prev_anchor, cdim);
                    let snap = chest_opener_snapshot_dim(&aud, &halves);
                    (aud, snap)
                } else {
                    (Vec::new(), Vec::new())
                };
            close_live_menu(me, false, true);
            let inv = me.inv.lock().unwrap_or_else(|e| e.into_inner()).clone();
            open_chest_for_client(me, (key, None), None, &inv, title);
            if !before.is_empty() {
                sync_chest_openers_dim(&audience, &before);
            }
        }
        return PlayPacketControl::Skip;
    }
    // `ItemFrame.interact` (`cja.a(cmx, bqq)`): rotate an occupied frame, or
    // frame the held stack in an empty one.
    if frame_interact(me, target, hand_slot) {
        return PlayPacketControl::Skip;
    }
    // `LeashFenceKnotEntity.interact` runs `LeadItem.bindPlayerMobs`:
    // every mob leashed to this player re-anchors onto the knot.
    if let Some(&(kdim, kpos)) = leash_knots()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&target)
    {
        if kdim == *me.dim.lock().unwrap_or_else(|e| e.into_inner()) {
            hitch_player_tethers(me.eid, kdim, kpos);
        }
        return PlayPacketControl::Skip;
    }
    // `LeadItem`/`NameTagItem` `mobInteract`: leash toggle and
    // custom-name application before the pet paths.
    if leash_name_tag_interact(me, target, hand_slot) {
        return PlayPacketControl::Skip;
    }
    if pet_collar_or_parrot_interact(me, target, hand_slot) {
        return PlayPacketControl::Skip;
    }
    if sheep_dye_interact(me, target, hand_slot) {
        return PlayPacketControl::Skip;
    }
    // `Creeper.mobInteract` with flint and steel ignites the fuse.
    if creeper_flint_ignite_interact(me, target, hand_slot) {
        return PlayPacketControl::Skip;
    }
    // `IronGolem`/`SnowGolem`/`Allay` `mobInteract` — ingot
    // repair, pumpkin shear, and the allay's sample give/take
    // ride the same lane as the pet paths.
    if utility_mob_interact(me, target, hand_slot) {
        return PlayPacketControl::Skip;
    }
    if live_mob_interact(me, target, hand_slot) {
        return PlayPacketControl::Skip;
    }
    // `MinecartFurnace.interact` with coal/charcoal fuels and pushes the cart.
    if furnace_minecart_interact(me, target, hand_slot) {
        return PlayPacketControl::Skip;
    }
    // `SaddleItem.interactLivingEntity` equips a saddle on an unsaddled pig or strider.
    if saddle_mob_interact(me, target, hand_slot) {
        return PlayPacketControl::Skip;
    }
    // `AbstractHorse.mobInteract`: feeding an equine food item heals/tempers
    // before the rideable-mount branch so wheat does not mount a damaged horse.
    if try_feed_equine(me, target, hand_slot) {
        return PlayPacketControl::Skip;
    }
    // `AbstractHorse.mobInteract`: sneak+interact on a tamed equine (horse,
    // donkey, mule, llama, trader_llama) opens the horse inventory screen
    // (`S2C_HORSE_SCREEN_OPEN`, 0x23) instead of mounting.
    if sneaking && *me.gm.lock().unwrap_or_else(|e| e.into_inner()) != 3 {
        let is_tamed_equine = {
            let ms = mobs().lock().unwrap_or_else(|e| e.into_inner());
            ms.iter()
                .find(|m| m.eid == target && m.dim == dim)
                .is_some_and(|m| equine_kind_of(m.etype).is_some())
        } && live_equine_tamed(target);
        if is_tamed_equine {
            open_horse_screen_for_entity(me, target);
            return PlayPacketControl::Skip;
        }
    }
    // Boats, minecarts and the rideable mobs: `interact` on a
    // free seat starts the ride and updates every tracker with
    // the new SetPassengers list.
    if try_mount_vehicle(me, target, hand_slot) {
        return PlayPacketControl::Skip;
    }
    // Interact with merchants, or use the held item on an animal.
    let merchant_types = [name_to_etype("villager"), name_to_etype("wandering_trader")];
    let merchant = mobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|m| m.eid == target && merchant_types.contains(&Some(m.etype)))
        .cloned();
    let is_merchant = merchant.is_some();
    let held_it = me
        .inv
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&hand_slot)
        .cloned()
        .unwrap_or((0, 0, Vec::new()))
        .0;
    let target_mob = mobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|m| m.eid == target)
        .cloned();
    if is_shear_tool(held_it) && !is_merchant {
        if let Some(mob) = target_mob.as_ref() {
            // `Sheep.shear`: refuse while already sheared, play the shear sound,
            // then `1 + nextInt(3)` drops of the sheep's own wool colour in the
            // sheep's dimension.
            if mob.etype == animal_etype("sheep") {
                let already_sheared = sheared()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains(&target);
                if !already_sheared {
                    sheared()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(target);
                    // `Sheep.setSheared` dirties `DATA_WOOL_ID` (index 17):
                    // the sheared bit flips for every tracker.
                    broadcast_sheep_wool(target);
                    // `Sheep.shear` plays `entity.sheep.shear` via
                    // `playSound` on the sheep — entity-attached, in
                    // the `players` source, for every tracker.
                    broadcast_entity_sound(
                        target,
                        "minecraft:entity.sheep.shear",
                        SOUND_SOURCE_PLAYERS,
                    );
                    let (mx, my, mz) = mob_xyz(mob);
                    let wool = sheep_wool_item(target);
                    let drops = 1 + world_rng::next_below(3);
                    for _ in 0..drops {
                        drop_spawn_scattered(
                            mob.dim,
                            mx,
                            my + 0.5,
                            mz,
                            wool,
                            1,
                            Vec::new(),
                            0,
                            None,
                            None,
                        );
                    }
                    // `Sheep.mobInteract`: `itemstack.hurtAndBreak(1, player, ...)`
                    // damages shears by 1 outside creative and syncs the slot.
                    if *me.gm.lock().unwrap_or_else(|e| e.into_inner()) != 1 {
                        damage_inv_slot(me, hand_slot);
                        inventory_slot_resync(me, hand_slot);
                    }
                    return PlayPacketControl::Skip;
                }
            }
            // `MushroomCow.mobInteract` with shears: the mooshroom sound, five
            // mushrooms at `y + 1` in its own dimension, one shears point, and
            // the mooshroom becomes a cow (`MushroomCow.shear` converts).
            if mob.etype == animal_etype("mooshroom") {
                broadcast_entity_sound(
                    target,
                    "minecraft:entity.mooshroom.shear",
                    SOUND_SOURCE_PLAYERS,
                );
                let (mx, my, mz) = mob_xyz(mob);
                let mushroom = mooshroom_mushroom_item(mob);
                for _ in 0..MOOSHROOM_SHEAR_DROPS {
                    drop_spawn_scattered(
                        mob.dim,
                        mx,
                        my + 1.0,
                        mz,
                        mushroom,
                        1,
                        Vec::new(),
                        0,
                        None,
                        None,
                    );
                }
                damage_inv_slot(me, hand_slot);
                inventory_slot_resync(me, hand_slot);
                convert_live_mob(mob, mob.dim, animal_etype("cow"));
                return PlayPacketControl::Skip;
            }
        }
    }
    if is_bowl_tool(held_it) && !is_merchant {
        // `MushroomCow.mobInteract` with a bowl: one bowl becomes a mushroom
        // stew. The flower-fed suspicious-stew effects live in entity data this
        // runtime does not track, so every mooshroom answers plain stew.
        if target_mob
            .as_ref()
            .is_some_and(|mob| mob.etype == animal_etype("mooshroom"))
        {
            broadcast_entity_sound(
                target,
                "minecraft:entity.mooshroom.milk",
                SOUND_SOURCE_NEUTRAL,
            );
            let k = hand_slot;
            let count = {
                let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                let count = inv.get(&k).map(|v| v.1).unwrap_or(0);
                if count <= 1 {
                    inv.insert(k, (animal_items().mushroom_stew, 1, Vec::new()));
                } else {
                    inv.insert(k, (held_it, count - 1, Vec::new()));
                }
                count
            };
            inventory_slot_resync(me, k);
            if count > 1 {
                player_give_or_drop_dim(me, (animal_items().mushroom_stew, 1, Vec::new()));
            }
            return PlayPacketControl::Skip;
        }
    }
    if is_empty_bucket_tool(held_it) && !is_merchant {
        // `Cow`/`MushroomCow`/`Goat` `mobInteract` with an empty bucket: the
        // hand's bucket becomes a milk bucket. Pigs answer nothing.
        let milkable = target_mob.as_ref().is_some_and(|mob| {
            milkable_etypes().contains(&mob.etype)
        });
        if milkable {
            let k = hand_slot;
            let c = {
                let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                let c = inv.get(&k).map(|v| v.1).unwrap_or(0);
                if c <= 1 {
                    inv.insert(k, (animal_items().milk_bucket, 1, Vec::new()));
                } else {
                    inv.insert(k, (held_it, c - 1, Vec::new()));
                }
                c
            };
            inventory_slot_resync(me, k);
            if c > 1 {
                player_give_or_drop_dim(me, (animal_items().milk_bucket, 1, Vec::new()));
            }
            return PlayPacketControl::Skip;
        }
    }
    if let Some(mob) = target_mob.as_ref() {
        if *me.gm.lock().unwrap_or_else(|e| e.into_inner()) != 3 && !is_merchant {
            // `Ocelot.mobInteract` (`cfs.b`): while the ocelot is untrusted
            // (`!x()`), a `#minecraft:ocelot_food` stack inside
            // `distanceToSqr < 9.0` is consumed and `nextInt(3) == 0` earns
            // trust — entity event 41 then, 40 on the miss. A trusting ocelot
            // falls through to the `Animal` feed arm exactly like vanilla's
            // `super.mobInteract` call.
            if mob.etype == animal_etype("ocelot")
                && item_in_tag(held_it, "ocelot_food")
                && !live_ocelot_trusting(target)
            {
                let (mx, my, mz) = mob_xyz(mob);
                let p = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
                let (dx, dy, dz) = (p.0 - mx, p.1 - my, p.2 - mz);
                if dx * dx + dy * dy + dz * dz < 9.0 {
                    consume_one_item(me, hand_slot);
                    let trusted = world_rng::next_below(3) == 0;
                    if trusted {
                        live_ocelot_set_trusting(target);
                    }
                    let event: i8 = if trusted { 41 } else { 40 };
                    broadcast_seen(target, move |_| {
                        (0x1f, entity_event_pkt(target, event))
                    });
                    return PlayPacketControl::Skip;
                }
            }
            // `Dolphin.mobInteract` (`cfm.b`): a non-empty `#minecraft:fishes`
            // stack is consumed for `setGotFish(true)` plus the
            // `entity.dolphin.eat` sound.
            if mob.etype == animal_etype("dolphin")
                && held_it > 0
                && item_in_tag(held_it, "fishes")
            {
                consume_one_item(me, hand_slot);
                live_dolphin_got_fish(target);
                broadcast_entity_sound(
                    target,
                    "minecraft:entity.dolphin.eat",
                    SOUND_SOURCE_NEUTRAL,
                );
                return PlayPacketControl::Skip;
            }
            // `Armadillo.mobInteract` (`cgn.b`): a brush on an adult is
            // `brushOffScute` — one `armadillo_scute` spawned at the mob, the
            // `entity.armadillo.brush` sound, and `hurtAndBreak(16)` on the
            // brush. A baby refuses (`brushOffScute` answers `isBaby`) and a
            // scared armadillo PASSes — this model carries no scare timer, so
            // the fall-through is the `Animal` feed arm below.
            if mob.etype == animal_etype("armadillo") && held_is(held_it, "brush") {
                let baby = live_mob_ages()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&target)
                    .is_some_and(|age| *age < 0);
                if !baby {
                    let (mx, my, mz) = mob_xyz(mob);
                    if let Some(scute) = name_to_item("armadillo_scute") {
                        drop_spawn_scattered(
                            mob.dim,
                            mx,
                            my + 0.5,
                            mz,
                            scute,
                            1,
                            Vec::new(),
                            0,
                            None,
                            None,
                        );
                    }
                    broadcast_entity_sound(
                        target,
                        "minecraft:entity.armadillo.brush",
                        SOUND_SOURCE_NEUTRAL,
                    );
                    // `ItemStack.hurtAndBreak(16, player, hand)`: sixteen
                    // durability points through the unbreaking sink —
                    // `instabuild` (creative) is exempt.
                    if *me.gm.lock().unwrap_or_else(|e| e.into_inner()) != 1 {
                        for _ in 0..16 {
                            if damage_inv_slot(me, hand_slot) {
                                break;
                            }
                        }
                        inventory_slot_resync(me, hand_slot);
                    }
                    return PlayPacketControl::Skip;
                }
            }
            // `Animal.mobInteract` (`cfe.b`) `isFood` arm: the held stack's
            // membership in the species' `#minecraft:<kind>_food` item tag
            // gates feeding — the datapack tag files carry the content, never
            // a transcribed food list. `MushroomCow` keeps `Cow.isFood`
            // (`cow_food`), a class-inheritance fact from the pinned jar.
            let kind = entity_spec_by_id(mob.etype).map(|spec| {
                spec.name.strip_prefix("minecraft:").unwrap_or(spec.name)
            });
            // The `AbstractHorse` family feeds through `handleEating`
            // (`chi.a(Lcmx;Lcuq;)Z`), not `Animal`'s arm: per-item
            // heal/age-up-seconds/temper constants plus `setInLove` on the
            // golden foods only. Those values are bytecode constants with no
            // datapack source yet — the `#[cfg(test)]` `EquineState::feed`
            // model in `mob_behaviors.rs` carries them — so equines skip this
            // arm instead of entering love on plain wheat. `SkeletonHorse`/
            // `ZombieHorse.mobInteract` additionally FAIL while `!isTamed`
            // (`cho.b`/`chs.b`); the live gate sits in `try_mount_vehicle`.
            if let Some(kind) = kind {
                if equine_kind_of(mob.etype).is_none() {
                    // `isFood(stack)`: the species' `#minecraft:<kind>_food`
                    // tag — the one derivation `try_mount_vehicle`'s mount gate
                    // reads too.
                    if animal_food_tag(mob.etype).is_some_and(|tag| item_in_tag(held_it, &tag)) {
                        // `getAge() == 0 && canFallInLove()` enters love;
                        // `isBaby()` `ageUp`s by
                        // `getSpeedUpSecondsWhenFeeding(-age)`. `canFallInLove`
                        // is `inLove <= 0` — an animal already in love passes
                        // the interaction before the item is consumed, which
                        // also makes the client's INTERACT_AT + INTERACT pair
                        // idempotent.
                        let mut consumed = false;
                        let mut can_breed_age = true;
                        {
                            let mut ages = live_mob_ages()
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            if let Some(age) = ages.get_mut(&mob.eid) {
                                if *age < 0 {
                                    *age += feeding_age_up_ticks(-*age);
                                    consumed = true;
                                } else if *age > 0 {
                                    can_breed_age = false;
                                }
                            }
                        }
                        if !consumed && can_breed_age {
                            let mut love =
                                mob.love.lock().unwrap_or_else(|e| e.into_inner());
                            // `Turtle.canFallInLove` adds `&& !hasEgg()` on top of
                            // the vanilla `AnimalMob.canFallInLove` zero-love gate.
                            if *love == 0
                                && (!etype_is(mob.etype, "turtle")
                                    || turtle_can_fall_in_love(mob.eid))
                            {
                                *love = ANIMAL_LOVE_TICKS;
                                consumed = true;
                                // `setInLove` → `broadcastEntityEvent(18)`:
                                // the heart burst over the fed animal.
                                broadcast_seen(target, |_| {
                                    (0x1f, entity_event_pkt(target, 18))
                                });
                            }
                        }
                        if consumed {
                            // The species tails `mobInteract` adds on top of
                            // the `Animal` arm.
                            match kind {
                                // `Hoglin.mobInteract` (`clh.b`): a hoglin
                                // that ate gets `setPersistenceRequired()`
                                // (`fR`) — fed hoglins never despawn.
                                "hoglin" => update_mob_persistence_flags(
                                    target,
                                    |flags| flags.persistence_required = true,
                                ),
                                // `Sniffer.mobInteract` (`chv.b`): on a
                                // consumed food stack the world plays
                                // `entity.sniffer.eat` at the mob.
                                "sniffer" => broadcast_entity_sound(
                                    target,
                                    "minecraft:entity.sniffer.eat",
                                    SOUND_SOURCE_NEUTRAL,
                                ),
                                // `Strider.mobInteract` (`ckq.b`): on a
                                // consumed food stack the world plays
                                // `entity.strider.eat` at the mob.
                                "strider" => broadcast_entity_sound(
                                    target,
                                    "minecraft:entity.strider.eat",
                                    SOUND_SOURCE_NEUTRAL,
                                ),
                                _ => {}
                            }
                            consume_one_item(me, hand_slot);
                            return PlayPacketControl::Skip;
                        }
                        // `Panda.mobInteract`'s eat arm (`cft.b`): a fed panda
                        // that is not a baby and cannot fall in love still
                        // takes the bamboo — the panda sits, the eat counter
                        // starts and the stack moves to its main hand.
                        if kind == "panda" {
                            live_panda_eat_snack(me, mob, held_it, hand_slot);
                            return PlayPacketControl::Skip;
                        }
                    }
                }
            }
        }
    }
    if let Some(merchant) = merchant {
        open_live_merchant(me, &merchant);
        return PlayPacketControl::Skip;
    }
    PlayPacketControl::Handled
}

struct MeleeAttackCalc {
    kind: i64,
    charge: f32,
    critical: bool,
    base: f32,
    enchant_bonus: f32,
    mace_fall: f32,
    smash_bonus: f32,
    /// `(float)getAttributeValue(Attributes.SWEEPING_DAMAGE_RATIO)` — the sweep
    /// multiplier vanilla reads at attack time, resolved from the attribute
    /// stack (`player_sweeping_damage_ratio`) rather than recomputed from an
    /// enchantment level.
    sweep_ratio: f32,
}

/// Vanilla `Player.attack` (`cmx`) sound selection (PLAYERS source, 16-block
/// floor): blocked -> nodamage; sprinting+charged -> knockback; sword sweep ->
/// sweep; else crit / strong (>0.9 charge) / weak. Silent on zero damage.
fn play_melee_attack_sound(
    me: &Arc<Client>,
    charge: f32,
    critical: bool,
    kind: i64,
    on_ground: bool,
    blocked: bool,
    dealt: bool,
) {
    if !dealt {
        return;
    }
    let (px, py, pz, ..) = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
    let dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
    let sprinting = *me.sprinting.lock().unwrap_or_else(|e| e.into_inner());
    let play = |name: &'static str| {
        play_world_sound(dim, name, SOUND_SOURCE_PLAYERS, px, py, pz, 1.0, 1.0);
    };
    if blocked {
        play("entity.player.attack.nodamage");
        return;
    }
    if sprinting && charge > 0.9 {
        play("entity.player.attack.knockback");
    }
    let (move_delta, move_speed) = player_sweep_motion(me);
    if kind == 0
        && sweeping_attack_gate_moved(charge, on_ground, sprinting, critical, move_delta, move_speed)
    {
        play("entity.player.attack.sweep");
    } else if critical {
        play("entity.player.attack.crit");
    } else {
        play(if charge > 0.9 {
            "entity.player.attack.strong"
        } else {
            "entity.player.attack.weak"
        });
    }
}

fn melee_effect_attack_bonus(me: &Client) -> f32 {
    let ef = lk(&me.effs);
    let strength = ef
        .iter()
        .find(|e| e.id == 4)
        .map(|e| e.amp + 1)
        .unwrap_or(0) as f32
        * 3.0;
    let weakness = ef
        .iter()
        .find(|e| e.id == 17)
        .map(|e| e.amp + 1)
        .unwrap_or(0) as f32
        * -4.0;
    strength + weakness
}

fn player_sweep_motion(me: &Client) -> (f64, f64) {
    let (px, _, pz, ..) = *lk(&me.pos); let (lx, _, lz) = *lk(&me.lastp);
    (((px - lx).powi(2) + (pz - lz).powi(2)).sqrt(), attr_of(&format!("p:{}", me.name), "generic.movement_speed"))
}
fn sweep_knockback_packet(eid: i32, attacker: [f64; 3], target: [f64; 3], resist: f64) -> Option<Vec<u8>> {
    let (mut kx, mut kz) = (target[0] - attacker[0], target[2] - attacker[2]);
    let kl = (kx * kx + kz * kz).sqrt().max(0.01);
    let scale = (1.0 - resist.clamp(0.0, 1.0)).max(0.0);
    if scale <= 0.0 { return None; }
    kx /= kl; kz /= kl;
    Some(velocity_pkt(eid, (kx * 3200.0 * scale) as i16, (2800.0 * scale) as i16, (kz * 3200.0 * scale) as i16))
}
fn sweep_allied_player_mob(me: &Client, m: &Mob) -> bool {
    p3b_team_of(&me.name).is_some_and(|team| p3b_team_of(&uuid_text(&m.uuid)).as_deref() == Some(team.as_str()))
}
fn sweep_marker_mob(m: &Mob) -> bool {
    etype_is(m.etype, "armor_stand") && with_entity_key(m.eid, |key| {
        data_entity_extras().lock().unwrap_or_else(|e| e.into_inner())
            .get(key).and_then(|t| t.get("Marker")).and_then(data_nbt_f64).is_some_and(|v| v != 0.0)
    })
}
fn player_melee_critical(me: &Client, charge: f32) -> bool {
    let (px, py, pz, _, _, grounded) = *lk(&me.pos);
    let dim = *lk(&me.dim);
    let (bx, by, bz) = (px.floor() as i32, py.floor() as i32, pz.floor() as i32);
    let reg = crate::block_registry::breg();
    let in_water = reg.is_some_and(|r| {
        r.has_water(block_at_dim(dim, bx, by, bz))
            || r.has_water(block_at_dim(dim, bx, by + 1, bz))
    });
    let climbing = reg.is_some_and(|r| {
        [
            block_at_dim(dim, bx, by, bz),
            block_at_dim(dim, bx, by + 1, bz),
        ]
        .into_iter()
        .any(|state| r.in_tag(state, "minecraft:climbable"))
    });
    let blind = lk(&me.effs).iter().any(|effect| effect.id == 14);
    let on_ground = grounded || ac_server_supported(dim, (px, py, pz));
    let falling = landing::player_fall_distance(me) > 0.0;
    melee_critical_allowed(
        charge,
        on_ground,
        falling,
        *lk(&me.fall_fly),
        *lk(&me.sprinting),
        in_water,
        climbing,
        blind,
    ) && vehicle_of(me.eid).is_none()
}

fn melee_attack_calc(me: &Arc<Client>, held: &Stack, target_etype: Option<i64>) -> MeleeAttackCalc {
    let kind = vanilla_tool_kind(held.0);
    let charge = melee_charge(me, held.0);
    let mace_fall = mace_attack_fall(me, held.0);
    let smash_bonus = mace_smash_damage_bonus(mace_fall, enchant_level(&held.2, 6) as i32);
    let sharp = vanilla_sharpness_damage(enchant_level(&held.2, 32));
    // Smite / Bane of Arthropods / Impaling: the same type-gated
    // `EnchantmentHelper.modifyDamage` terms a thrown trident uses.
    let typed = target_etype.map_or(0.0, |etype| typed_damage_bonus(&held.2, etype));
    let attribute = attr_of(&format!("p:{}", me.name), "generic.attack_damage") as f32;
    // An explicit `attribute_modifiers` component replaces the item's vanilla
    // default modifier; otherwise the table supplies the item contribution.
    let item_contribution = if comp_get(&held.2, COMP_ATTRIBUTE_MODIFIERS).is_some() {
        0.0
    } else {
        vanilla_weapon_attack_damage(held.0) - 1.0
    };
    let base = (attribute + item_contribution + melee_effect_attack_bonus(me)).max(0.0);
    MeleeAttackCalc {
        kind,
        charge,
        critical: player_melee_critical(me, charge),
        base,
        enchant_bonus: sharp + typed,
        mace_fall,
        smash_bonus,
        sweep_ratio: player_sweeping_damage_ratio(me),
    }
}

fn player_combat_box(x: f64, y: f64, z: f64) -> PlayerAabb {
    PlayerAabb {
        min: [x - 0.3, y, z - 0.3],
        max: [x + 0.3, y + 1.8, z + 0.3],
    }
}

struct MeleeSweepEnv<'a> {
    calc: &'a MeleeAttackCalc,
    held: &'a Stack,
    attacker_pos: [f64; 3],
    on_ground: bool,
    sprinting: bool,
    target_box: PlayerAabb,
    horizontal_delta: f64,
    movement_speed: f64,
}

/// Vanilla `Player.attack` sweep hit:
/// `(1 + sweep_ratio * scaled_base + sharpness + typed_bonus) * charge`.
fn melee_sweep_damage(
    env: &MeleeSweepEnv<'_>, candidate_box: PlayerAabb, typed_bonus: f32,
) -> Option<f32> {
    let calc = env.calc;
    if !sweeping_attack_gate_moved(
        calc.charge, env.on_ground, env.sprinting, calc.critical,
        env.horizontal_delta, env.movement_speed,
    ) {
        return None;
    }
    let scaled_base = calc.base * (0.2 + 0.8 * calc.charge * calc.charge) + calc.smash_bonus;
    let probe = sweeping_attack(
        calc.charge, env.on_ground, env.sprinting, calc.critical,
        env.attacker_pos, env.target_box, candidate_box, scaled_base,
        enchant_level(&env.held.2, 36) as i32,
    );
    if !probe.eligible { return None; }
    let sharp = vanilla_sharpness_damage(enchant_level(&env.held.2, 32));
    Some((1.0 + calc.sweep_ratio * scaled_base + sharp + typed_bonus) * calc.charge)
}

fn mob_is_invulnerable(eid: i32) -> bool {
    data_entity_extras()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&format!("e:{eid}"))
        .and_then(|t| t.get("Invulnerable"))
        .is_some_and(|t| match t {
            ExecTag::Byte(b) => *b != 0,
            ExecTag::Int(i) => *i != 0,
            _ => false,
        })
}

fn sweep_mobs_for_melee(
    me: &Arc<Client>,
    env: &MeleeSweepEnv<'_>,
    dim: DimId,
    primary_eid: i32,
    mobs: &[Arc<Mob>],
    dead: &mut Vec<(i32, i64, f64, f64, f64)>,
    swept: &mut Vec<i32>,
) {
    for other in mobs
        .iter()
        .filter(|other| other.eid != primary_eid && other.dim == dim)
    {
        if sweep_allied_player_mob(me, other) || sweep_marker_mob(other) { continue; }
        let (ox, oy, oz, ..) = *other.pos.lock().unwrap_or_else(|e| e.into_inner());
        let (ow, oh) = entity_dimensions_1211(other.etype);
        let candidate = PlayerAabb {
            min: [ox - f64::from(ow) / 2.0, oy, oz - f64::from(ow) / 2.0],
            max: [ox + f64::from(ow) / 2.0, oy + f64::from(oh), oz + f64::from(ow) / 2.0],
        };
        let typed = typed_damage_bonus(&env.held.2, other.etype);
        let Some(raw) = melee_sweep_damage(env, candidate, typed) else { continue; };
        if let Some(kb) = sweep_knockback_packet(
            other.eid, env.attacker_pos, [ox, oy, oz],
            attr_of(&format!("e:{}", other.eid), "generic.knockback_resistance"),
        ) {
            broadcast_seen_packet(other.eid, 0x5a, &kb);
        }
        if *me.gm.lock().unwrap_or_else(|e| e.into_inner()) != 1 && mob_is_invulnerable(other.eid) {
            continue;
        }
        if !live_mob_hit_allowed(other, me.eid, BossHit::Other, MobLootDirect::Attacker) {
            continue;
        }
        let Some(accepted) = mob_melee_hurt_gate(other, raw) else {
            continue;
        };
        let accepted = live_wolf_armor_absorb(other, "player_attack", accepted);
        let damage = mob_melee_mitigate(other, accepted, 0);
        let source = DamageSource::new("player_attack")
            .with_cause(me.eid)
            .with_direct(me.eid);
        let Some(next_hp) =
            apply_mob_damage(other, damage, &source, None, MobDeathMode::Defer)
        else {
            continue;
        };
        if next_hp <= 0.0 {
            dead.push((other.eid, other.etype, ox, oy, oz));
        }
        swept.push(other.eid);
    }
}

fn sweep_players_for_melee(
    me: &Arc<Client>,
    env: &MeleeSweepEnv<'_>,
    dim: DimId,
    primary_eid: i32,
) {
    // The swept hits land in `dim`, so this is the dimension whose per-world
    // `pvp` row decides them (`[[worlds]] pvp = false` cancels only there).
    if !effective_pvp_enabled(dim.dimension_id()) {
        return;
    }
    let attacker_team = p3b_team_of(&me.name);
    for other in client_snapshot() {
        if other.eid == me.eid
            || other.eid == primary_eid
            || *lk(&other.dim) != dim
            || !matches!(*lk(&other.gm), 0 | 2)
            || *lk(&other.hp) <= 0.0
            || (attacker_team.is_some() && attacker_team == p3b_team_of(&other.name))
        {
            continue;
        }
        let (ox, oy, oz, ..) = *lk(&other.pos);
        let Some(raw) = melee_sweep_damage(env, player_combat_box(ox, oy, oz), 0.0) else {
            continue;
        };
        if let Some(kb) = sweep_knockback_packet(
            other.eid, env.attacker_pos, [ox, oy, oz], knockback_resist_of(&other),
        ) {
            if let Ok(mut w) = other.sock.lock() { let _ = send_packet(&mut w, 0x5a, kb); }
        }
        let shield = player_melee_shield_block(me, &other, env.calc, raw);
        if shield.blocked {
            damage_shield_attempts(&other, shield.durability_attempts);
            if shield.disable_ticks.is_some() {
                apply_shield_disable(&other);
            }
            let odim = *lk(&other.dim);
            play_world_sound(odim, "item.shield.block", SOUND_SOURCE_PLAYERS, ox, oy, oz, 1.0, 0.9);
            continue;
        }
        let Some((accepted, _)) = damage_after_invulnerability(&other, raw) else {
            continue;
        };
        let source = DamageSource::new("player_attack").with_cause(me.eid);
        player_hurt_apply(&other, accepted, &source, Some(raw));
    }
}

/// The shield gate for one melee hit, evaluated **before** the invulnerability
/// differential the way vanilla `LivingEntity.hurt` does: the raw hit pays the
/// shield durability (`hurtCurrentlyUsedShield`), `blockUsingShield` runs, and
/// only then is the amount zeroed for the hurt window.
fn player_melee_shield_block(
    me: &Client,
    victim: &Arc<Client>,
    calc: &MeleeAttackCalc,
    damage: f32,
) -> ShieldBlock {
    let miss = ShieldBlock {
        blocked: false,
        durability_attempts: 0,
        disable_ticks: None,
    };
    // Vanilla's shield branch is `amount > 0.0F && isDamageSourceBlocked(...)`,
    // so a zero-damage swing neither wears nor disables the shield.
    if damage <= 0.0 || !client_is_blocking(victim) {
        return miss;
    }
    let (ax, ay, az, ..) = *lk(&me.pos);
    let mut ctx = shield_hit_ctx(victim, [ax, ay, az], damage);
    // `LivingEntity.canDisableShield` is `getWeaponItem().getItem() instanceof
    // AxeItem`: a main-hand axe always disables, so no roll is drawn here.
    ctx.attacker_can_disable = calc.kind == 3;
    evaluate_shield_block(&ctx)
}

fn play_c2s_use_entity_attack(me: &Arc<Client>, target: i32, held_slot: i16) -> PlayPacketControl {
    if me.is_spectator() || *lk(&me.hp) <= 0.0 || target == me.eid {
        return PlayPacketControl::Skip;
    }
    // `Player.attack(Entity)` owns no item-use state: a swing leaves a raised
    // shield, a drawn bow and an eaten bite exactly as the client shows them.
    // Cancelling them belongs to `RELEASE_USE_ITEM`, a hotbar slot change and
    // item-use completion (`LivingEntity.stopUsingItem` callers), so clearing
    // them here desynced the server's shield/eat state from the client.
    // Universal mod gate: a registered `AttackEntityCallback` /
    // `AttackEntityEvent` hook may cancel the hit before any damage is
    // computed. One relaxed atomic load when no mod registered anything.
    if live_mod_dispatch_entity_attack_pre(target) == LIVE_ENTITY_ATTACK_CANCEL {
        return PlayPacketControl::Skip;
    }
    let attacker_dim = *lk(&me.dim);
    // attack
    // `LeashFenceKnotEntity.hurt`: the knot breaks and every
    // tether it anchored detaches with its lead.
    let leash_same_dim = leash_knots()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&target)
        .map(|&(kdim, _)| kdim == attacker_dim);
    if let Some(same_dim) = leash_same_dim {
        if same_dim {
            break_leash_knot(target);
        }
        return PlayPacketControl::Skip;
    }
    // `Player.attack` on a large fireball: melee contact does
    // no damage; it reflects the projectile along the player's
    // look vector and transfers ownership to that player.
    let reflected_fireball = {
        let mut projectiles = live_mob_projectiles()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        projectiles.iter_mut().find_map(|projectile| {
            if projectile.eid != target || projectile.kind != MobProjectileKind::GhastFireball {
                return None;
            }
            let speed = mob_behavior_dot(projectile.velocity, projectile.velocity)
                .sqrt()
                .max(0.5);
            let (_, _, _, yaw, pitch, _) = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
            let yr = f64::from(yaw).to_radians();
            let pr = f64::from(pitch).to_radians();
            projectile.velocity = [
                -yr.sin() * pr.cos() * speed,
                -pr.sin() * speed,
                yr.cos() * pr.cos() * speed,
            ];
            projectile.owner = me.eid;
            Some(projectile.velocity)
        })
    };
    if let Some([vx, vy, vz]) = reflected_fireball {
        let packet = velocity_pkt(
            target,
            (vx * 8000.0) as i16,
            (vy * 8000.0) as i16,
            (vz * 8000.0) as i16,
        );
        broadcast_seen_packet(target, 0x5a, &packet);
        return PlayPacketControl::Skip;
    }
    let mut dead: Vec<(i32, i64, f64, f64, f64)> = Vec::new();
    let mut swept: Vec<i32> = Vec::new();
    // PvP: target may be another player
    if target != me.eid {
        let gm = *me.gm.lock().unwrap_or_else(|e| e.into_inner());
        let cart_dim = generated_content()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .carts
            .iter()
            .find(|c| c.eid == target)
            .map(generated_content::Cart::dim);
        if let Some(cdim) = cart_dim {
            if cdim == attacker_dim && gm != 3 {
                break_generated_cart(target, gm != 1);
            }
            return PlayPacketControl::Skip;
        }
        // `ItemFrame.hurt`: pop the framed stack or break the frame.
        if item_frame_attack(target, gm == 1) {
            return PlayPacketControl::Skip;
        }
        let mut found: Option<(i32, String, f32, f32, bool)> = None;
        {
            // LOCK ORDER: snapshot, never hold clients() while
            // broadcasting or touching per-client locks
            // (self-deadlock: broadcast re-locks clients()).
            let vic: Option<Arc<Client>> = {
                clients()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .iter()
                    .find(|c| c.eid == target)
                    .cloned()
            };
            if let Some(v) = vic.as_ref() {
                let victim_dim = *lk(&v.dim);
                if attacker_dim != victim_dim || *lk(&v.hp) <= 0.0 {
                    return PlayPacketControl::Skip;
                }
                if matches!(*v.gm.lock().unwrap_or_else(|e| e.into_inner()), 1 | 3) {
                } else if !effective_pvp_enabled(attacker_dim.dimension_id())
                    || player_spawn_invulnerable(v, damage_type_flags("player_attack"))
                {
                    // `pvp=false` (globally, or for this managed world's own
                    // `[[worlds]] pvp` row): a player's melee against another
                    // player does nothing, the same way Vanilla's
                    // `Player.attack` returns early on `!isPvpAllowed`.
                    // Likewise Vanilla `ServerPlayer.hurt` rejects damage
                    // before opening the hurt window while `spawnInvulnerableTime > 0`.
                    return PlayPacketControl::Skip;
                } else {
                    // Vanilla `Player.attack`: resolve the weapon and attack_damage
                    // attribute into the base, keep enchantment damage separate,
                    // scale/crit the base only, then add the scaled enchantment bonus.
                    let held = {
                        let i2 = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                        i2.get(&held_player_menu_slot(held_slot))
                            .cloned()
                            .unwrap_or((0, 0, Vec::new()))
                    };
                    let calc = melee_attack_calc(me, &held, None);
                    let raw = if calc.smash_bonus == 0.0 {
                        melee_hit_damage(calc.base, calc.enchant_bonus, calc.charge, calc.critical)
                    } else {
                        melee_hit_damage_with_bonus(
                            calc.base,
                            calc.enchant_bonus,
                            calc.charge,
                            calc.critical,
                            calc.smash_bonus,
                        )
                    };
                    // Vanilla `LivingEntity.hurt` resolves the shield first:
                    // `hurtCurrentlyUsedShield` charges the block off the raw
                    // hit and `blockUsingShield` arms the axe disable, and only
                    // then is the amount zeroed for the differential — so a
                    // blocked hit neither refreshes the 20-tick window nor
                    // seeds `lastHurt` with the unblocked damage.
                    let shield = player_melee_shield_block(me, v, &calc, raw);
                    if shield.blocked {
                        damage_shield_attempts(v, shield.durability_attempts);
                        let vdim = *lk(&v.dim);
                        let (vx, vy, vz, ..) = *lk(&v.pos);
                        play_world_sound(
                            vdim,
                            "item.shield.block",
                            SOUND_SOURCE_PLAYERS,
                            vx,
                            vy,
                            vz,
                            1.0,
                            0.9,
                        );
                    }
                    if shield.disable_ticks.is_some() {
                        apply_shield_disable(v);
                    }
                    let vb = shield.blocked;
                    let landed = if vb { 0.0 } else { raw };
                    let Some((dmg, _starts_hurt_window)) = damage_after_invulnerability(v, landed)
                    else {
                        return PlayPacketControl::Skip;
                    };
                    if !vb {
                        combat_note_damage(v);
                    }
                    *me.walk_acc.lock().unwrap_or_else(|e| e.into_inner()) += 0.1;
                    if *lk(&v.hp) <= 0.0 {
                        return PlayPacketControl::Skip;
                    }
                    let hh = if vb {
                        *lk(&v.hp)
                    } else {
                        let taken = dmg_after_breach(v, dmg, 0, enchant_level(&held.2, 4));
                        let source = DamageSource::new("player_attack")
                            .with_cause(me.eid)
                            .with_direct(me.eid);
                        player_hurt_apply_mitigated(v, taken, &source, Some(dmg))
                    };
                    if !vb {
                        // Fire Aspect adds four seconds of independent burn
                        // time per level; `Entity.igniteForTicks` (`bsr.g`)
                        // never shortens a longer existing burn.
                        let fa = enchant_level(&held.2, 10);
                        if fa > 0 {
                            let became_on_fire = {
                                let mut timers = player_fire_ticks()
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner());
                                let was_off = timers.get(&v.eid).copied().unwrap_or(0) <= 0;
                                note_player_fire_ticks(
                                    &mut timers,
                                    v.eid,
                                    fire_aspect_duration_ticks(fa),
                                );
                                was_off
                            };
                            if became_on_fire {
                                sync_entity_fire_flag(v.eid, true);
                            }
                        }
                        if dmg > 0.0 {
                            let (x, y, z, ..) = *v.pos.lock().unwrap_or_else(|e| e.into_inner());
                            queue_mace_smash(me, &held, calc.mace_fall, v.eid, [x, y, z]);
                        }
                    }
                    // Swords sweep nearby mobs/players after an unblocked hit.
                    if !vb && calc.kind == 0 {
                        let (px, py, pz, _, _, grounded) = *lk(&me.pos);
                        let (vx, vy, vz, ..) = *lk(&v.pos);
                        let (move_delta, move_speed) = player_sweep_motion(me);
                        let env = MeleeSweepEnv {
                            calc: &calc, held: &held, attacker_pos: [px, py, pz],
                            on_ground: grounded, sprinting: *lk(&me.sprinting),
                            target_box: player_combat_box(vx, vy, vz),
                            horizontal_delta: move_delta, movement_speed: move_speed,
                        };
                        let mob_snapshot: Vec<Arc<Mob>> = lk(mobs()).iter().cloned().collect();
                        sweep_mobs_for_melee(
                            me,
                            &env,
                            victim_dim,
                            v.eid,
                            &mob_snapshot,
                            &mut dead,
                            &mut swept,
                        );
                        sweep_players_for_melee(me, &env, victim_dim, v.eid);
                    }
                    if damage_held(me) {
                        let (pxx, pyy, pzz, ..) = {
                            let p = me.pos.lock().unwrap_or_else(|e| e.into_inner());
                            *p
                        };
                        let sound_dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
                        play_world_sound(
                            sound_dim,
                            "entity.item.break",
                            SOUND_SOURCE_PLAYERS,
                            pxx,
                            pyy,
                            pzz,
                            1.0,
                            1.0,
                        );
                    }
                    held_slot_resync(me);
                    let (pp, vp) = (
                        {
                            let p = me.pos.lock().unwrap_or_else(|e| e.into_inner());
                            *p
                        },
                        {
                            let p = v.pos.lock().unwrap_or_else(|e| e.into_inner());
                            *p
                        },
                    );
                    // vanilla LivingEntity.hurt → indicateDamage (`btn.a`
                    // offsets 642..655): skipped when blocked by shield (`vb`).
                    let hurt_yaw = {
                        let dx = pp.0 - vp.0;
                        let dz = pp.2 - vp.2;
                        (dz.atan2(dx) * 57.2957763671875 - f64::from(vp.3)) as f32
                    };
                    if !vb {
                        if let Ok(mut w) = v.sock.lock() {
                            let hurt_pkt = hurt_anim_yaw(v.eid, hurt_yaw);
                            let _ = send_packet(&mut w, 0x24, hurt_pkt);
                        }
                    }
                    let kb_resist = knockback_resist_of(v);
                    let sprint_hit = !vb && *lk(&me.sprinting) && calc.charge > 0.9;
                    let attack_kb = attr_of(&format!("p:{}", me.name), "generic.attack_knockback") as f64;
                    let total_f17 = if vb { 0.0 } else {
                        attack_kb + enchant_level(&held.2, 17).max(0) as f64
                            + if sprint_hit { 1.0 } else { 0.0 }
                    };
                    if total_f17 > 0.0 { *lk(&me.sprinting) = false; }
                    let kb = vanilla_knockback_with_resist(&vp, &pp, 0.5 * total_f17, kb_resist);
                    if kb != (0, 0, 0) {
                        let vel = velocity_pkt(v.eid, kb.0, kb.1, kb.2);
                        if let Ok(mut w) = v.sock.lock() {
                            let _ = send_packet(&mut w, 0x5a, vel);
                        }
                    }
                    // `cmx` attack sounds ride the attacker at (1, 1); the
                    // shield-blocked hit is vanilla's nodamage early path.
                    let (_, _, _, _, _, attack_grounded) = *lk(&me.pos);
                    play_melee_attack_sound(
                        me,
                        calc.charge,
                        calc.critical,
                        calc.kind,
                        attack_grounded,
                        vb,
                        raw > 0.0,
                    );
                    found = Some((v.eid, v.name.clone(), hh, hurt_yaw, vb));
                }
            }
        }
        if let Some((veid, vname, hh, hurt_yaw, blocked)) = found {
            if !blocked {
                let hurt_pkt = hurt_anim_yaw(veid, hurt_yaw);
                broadcast_seen_ex_packet(veid, veid, 0x24, &hurt_pkt);
            }
            if hh <= 0.0 {
                let victim = {
                    clients()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .iter()
                        .find(|c| c.eid == veid)
                        .cloned()
                };
                if let Some(victim) = &victim {
                    drop_player_items_on_death(victim);
                }
                if GR_SHOW_DEATH_MESSAGES.load(Ordering::Relaxed) != 0 {
                    // Vanilla `player_attack`: the `.item`
                    // variant only when the killer's held
                    // item carries a custom name.
                    let weapon = {
                        let i2 = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                        i2.get(&held_player_menu_slot(held_slot))
                            .and_then(|st| renamed_custom_name(&st.2))
                    };
                    let message = format_vanilla_death_message(
                        &vname,
                        "player_attack",
                        Some(me.name.as_str()),
                        weapon.as_deref(),
                    );
                    let line = system_chat(&message);
                    broadcast_packet(-1, 0x6c, &line);
                    // vanilla `ServerPlayer.die`: under
                    // showDeathMessages the combat tracker's
                    // death message also rides
                    // `player_combat_kill` to the dying client.
                    if let Some(victim) = &victim {
                        let _ = send_packet(
                            &mut victim.sock.lock().unwrap_or_else(|e| e.into_inner()),
                            0x3c,
                            encode_play_player_combat_kill(veid, &message).1,
                        );
                    }
                }
            }
            return PlayPacketControl::Skip;
        }
    }
    {
        // Snapshot the world list instead of holding `mobs()` across the hit:
        // the loot capture the hurt gate now runs takes `clients()`/inventory/
        // effects and re-probes `mobs()` for a mob attacker, so keeping the
        // guard here would add a `mobs -> clients` acquisition edge and can
        // self-lock. Every other hit site already snapshots first.
        let ms: Vec<Arc<Mob>> = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect();
        if let Some(m) = ms.iter().find(|m| m.eid == target) {
            if m.dim != *me.dim.lock().unwrap_or_else(|e| e.into_inner()) {
                return PlayPacketControl::Skip;
            }
            if *me.gm.lock().unwrap_or_else(|e| e.into_inner()) != 1 && mob_is_invulnerable(m.eid) {
                return PlayPacketControl::Skip;
            }
            let fresh = true;
            if !live_mob_hit_allowed(m, me.eid, BossHit::Other, MobLootDirect::Attacker) {
                return PlayPacketControl::Skip;
            }
            if fresh {
                *me.walk_acc.lock().unwrap_or_else(|e| e.into_inner()) += 0.1;
                let held = {
                    let i2 = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                    i2.get(&held_player_menu_slot(held_slot))
                        .cloned()
                        .unwrap_or((0, 0, Vec::new()))
                };
                let calc = melee_attack_calc(me, &held, Some(m.etype));
                let kind = calc.kind;
                let (px, py, pz, _, _, grounded) =
                    *me.pos.lock().unwrap_or_else(|e| e.into_inner());
                let dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
                // Registered multi-part layouts (mod
                // colossals): the melee ray is tested
                // against the part AABBs and the struck
                // part's damage multiplier scales the hit —
                // `1.0` for every ordinary mob.
                let (mx2, my2, mz2, ..) = *m.pos.lock().unwrap_or_else(|e| e.into_inner());
                let (_ew, eh2) = entity_dimensions_1211(m.etype);
                let dir = [
                    mx2 - px,
                    (my2 + f64::from(eh2) / 2.0) - (py + 1.62),
                    mz2 - pz,
                ];
                let ray_len = (dir[0].powi(2) + dir[1].powi(2) + dir[2].powi(2)).sqrt();
                let colossal_scale = if ray_len > 1e-6 {
                    live_colossal_attack_scale(
                        [px, py + 1.62, pz],
                        [dir[0] / ray_len, dir[1] / ray_len, dir[2] / ray_len],
                        ray_len + 1.0,
                        m,
                    )
                } else {
                    1.0
                };
                let h = m.hp.lock().unwrap_or_else(|e| e.into_inner());
                let raw_damage = if calc.smash_bonus == 0.0 {
                    melee_hit_damage(calc.base, calc.enchant_bonus, calc.charge, calc.critical)
                } else {
                    melee_hit_damage_with_bonus(
                        calc.base,
                        calc.enchant_bonus,
                        calc.charge,
                        calc.critical,
                        calc.smash_bonus,
                    )
                } * colossal_scale;
                // Universal mod gate: a matching `AttackEntityEvent` hook may
                // rescale (`ModifyDamage`) or cancel the damage this hit would
                // apply, before any of it reaches the mob's health. The hook
                // takes the entity type because the world mob list is already
                // held here.
                let Some(raw_damage) = live_mod_entity_attack_damage_pre(m.etype, raw_damage) else {
                    return PlayPacketControl::Skip;
                };
                let Some(accepted_damage) = mob_melee_hurt_gate(m, raw_damage) else {
                    return PlayPacketControl::Skip;
                };
                // `Wolf.actuallyHurt`: the body armor stack eats the hit and the
                // wolf keeps its health, but `hurt` still reported a landed hit,
                // so the hurt animation, knockback and durability sweep below
                // still run.
                let after_armor = live_wolf_armor_absorb(m, "player_attack", accepted_damage);
                let armor_absorbed = accepted_damage > 0.0 && after_armor == 0.0;
                let damage = if entity_spec_by_id(m.etype)
                    .is_some_and(|spec| spec.name == "minecraft:end_crystal")
                {
                    (*h).max(1.0)
                } else {
                    let after_part = if etype_is(m.etype, "ender_dragon") {
                        dragon_part_damage(
                            dragon_combat_part_for_attacker(m, Some(me.eid)),
                            after_armor,
                        )
                    } else {
                        after_armor
                    };
                    mob_melee_mitigate(
                        m,
                        after_part,
                        enchant_level(&held.2, 4),
                    )
                };
                drop(h);
                if damage <= 0.0 && !armor_absorbed {
                    return PlayPacketControl::Skip;
                }
                let source = DamageSource::new("player_attack")
                    .with_cause(me.eid)
                    .with_direct(me.eid);
                if damage > 0.0 {
                    let Some(_) =
                        apply_mob_damage(m, damage, &source, None, MobDeathMode::Defer)
                    else {
                        return PlayPacketControl::Skip;
                    };
                } else {
                    if *m.hp.lock().unwrap_or_else(|e| e.into_inner()) <= 0.0 {
                        return PlayPacketControl::Skip;
                    }
                    execute_note_last_attacker(m.eid, me.eid);
                    mob_hurt_sound(m);
                }
                // Vanilla `Thorns` on defender's worn armor: reflect 1..=4
                // thorns damage back to a non-creative/spectator melee attacker.
                if !me.is_creative() && !me.is_spectator() {
                    let thorns_level: i64 = mob_equipment()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&m.eid)
                        .map(|eq| {
                            [
                                EquipmentSlot::Feet,
                                EquipmentSlot::Legs,
                                EquipmentSlot::Chest,
                                EquipmentSlot::Head,
                            ]
                            .into_iter()
                            .map(|slot| enchant_level(&eq.get(slot).2, 38))
                            .sum()
                        })
                        .unwrap_or(0);
                    if thorns_level > 0
                        && world_rng::next_u64() % 100 < (thorns_level * 15) as u64
                    {
                        let thorns_dmg = (1 + world_rng::next_u64() % 4) as f32;
                        let thorns_src = DamageSource::new("thorns")
                            .with_cause(m.eid)
                            .with_direct(m.eid);
                        let _ = player_hurt_apply(me, thorns_dmg, &thorns_src, Some(thorns_dmg));
                    }
                    // Vanilla `Guardian.hurt`: while spikes are extended
                    // (`!isMoving`), direct melee attackers take 2 thorns damage.
                    if etype_any(m.etype, &["guardian", "elder_guardian"]) {
                        let spikes_extended = !w1_live_mob_ai()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .get(&m.eid)
                            .is_some_and(|ai| matches!(ai, W1LiveMobAi::Guardian(g) if g.moving));
                        let spike_dmg = guardian_spikes_reflect_damage(spikes_extended, true);
                        if spike_dmg > 0.0 {
                            let spike_src = DamageSource::new("thorns")
                                .with_cause(m.eid)
                                .with_direct(m.eid);
                            let _ = player_hurt_apply(me, spike_dmg, &spike_src, Some(spike_dmg));
                        }
                    }
                }
                queue_mace_smash(me, &held, calc.mace_fall, m.eid, [mx2, my2, mz2]);
                // Vanilla swords sweep even without Sweeping Edge.
                if kind == 0 {
                    let (mx, my, mz, ..) = *m.pos.lock().unwrap_or_else(|e| e.into_inner());
                    let (width, height) = entity_dimensions_1211(m.etype);
                    let target_box = PlayerAabb {
                        min: [mx - f64::from(width) / 2.0, my, mz - f64::from(width) / 2.0],
                        max: [
                            mx + f64::from(width) / 2.0,
                            my + f64::from(height),
                            mz + f64::from(width) / 2.0,
                        ],
                    };
                    let (move_delta, move_speed) = player_sweep_motion(me);
                    let env = MeleeSweepEnv {
                        calc: &calc, held: &held, attacker_pos: [px, py, pz],
                        on_ground: grounded, sprinting: *me.sprinting.lock().unwrap_or_else(|e| e.into_inner()),
                        target_box, horizontal_delta: move_delta, movement_speed: move_speed,
                    };
                    sweep_mobs_for_melee(me, &env, dim, m.eid, &ms[..], &mut dead, &mut swept);
                    sweep_players_for_melee(me, &env, dim, m.eid);
                }
                // Fire Aspect adds four seconds of independent burn time per
                // level; `Entity.igniteForTicks` (`bsr.g` offsets 0..13) never
                // shortens a longer existing burn.
                let fa = enchant_level(&held.2, 10);
                if fa > 0 && !mob_fire_immune(m.etype) {
                    let became_on_fire = {
                        let mut ft = m.fire_ticks.lock().unwrap_or_else(|e| e.into_inner());
                        let was_off = *ft <= 0;
                        *ft = (*ft).max(fire_aspect_duration_ticks(fa));
                        was_off
                    };
                    if became_on_fire {
                        sync_entity_fire_flag(m.eid, true);
                    }
                }
                if damage_held(me) {
                    let (pxx, pyy, pzz, ..) = {
                        let p = me.pos.lock().unwrap_or_else(|e| e.into_inner());
                        *p
                    };
                    let sound_dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
                    play_world_sound(
                        sound_dim,
                        "entity.item.break",
                        SOUND_SOURCE_PLAYERS,
                        pxx,
                        pyy,
                        pzz,
                        1.0,
                        1.0,
                    );
                }
                held_slot_resync(me);
                // `cmx` attack sounds: placed before the sprint reset below so
                // `isSprinting` still reflects the hit, matching vanilla's
                // attack-time read.
                play_melee_attack_sound(
                    me,
                    calc.charge,
                    calc.critical,
                    calc.kind,
                    grounded,
                    false,
                    accepted_damage > 0.0,
                );
                let hp_now = *m.hp.lock().unwrap_or_else(|e| e.into_inner());
                if hp_now <= 0.0 {
                    let (mx, my, mz, ..) = {
                        let p = m.pos.lock().unwrap_or_else(|e| e.into_inner());
                        *p
                    };
                    dead.push((m.eid, m.etype, mx, my, mz));
                }
                let health_meta = mob_health_metadata(m.eid, hp_now.max(0.0));
                broadcast_seen_packet(m.eid, 0x58, &health_meta);
                let dmg_source = DamageSource::new("player_attack").with_cause(me.eid);
                if let Some(body) = damage_event_packet(m.eid, &dmg_source) {
                    broadcast_seen_packet(m.eid, 0x1a, &body);
                }
                let ha = hurt_anim(m.eid);
                let _ = send_packet(
                    &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                    0x24,
                    ha.clone(),
                );
                broadcast_seen_ex_packet(me.eid, me.eid, 0x24, &ha);
                // knockback away from attacker
                let (pp, mp) = (
                    {
                        let p = me.pos.lock().unwrap_or_else(|e| e.into_inner());
                        *p
                    },
                    {
                        let p = m.pos.lock().unwrap_or_else(|e| e.into_inner());
                        *p
                    },
                );
                let (mut kx, mut kz) = (mp.0 - pp.0, mp.2 - pp.2);
                let kl = (kx * kx + kz * kz).sqrt().max(0.01);
                kx /= kl;
                kz /= kl;
                let sprint_hit = *me.sprinting.lock().unwrap_or_else(|e| e.into_inner())
                    && calc.charge > 0.9;
                let kb_level = enchant_level(&held.2, 17) as f64;
                let total_f17 = attr_of(&format!("p:{}", me.name), "generic.attack_knockback") as f64
                    + kb_level + if sprint_hit { 1.0 } else { 0.0 };
                if total_f17 > 0.0 {
                    *me.sprinting.lock().unwrap_or_else(|e| e.into_inner()) = false;
                }
                // Respect `generic.knockback_resistance` and sweep horizontal
                // displacement against solid blocks so mobs never teleport through walls.
                let kb_res = attr_of(&format!("e:{}", m.eid), "generic.knockback_resistance")
                    .clamp(0.0, 1.0);
                let kb_scale = (1.0 - kb_res).max(0.0);
                if kb_scale > 0.0 {
                    let kb_extra = 0.5 * total_f17;
                    let kb_horiz = (0.4 + kb_extra) * 8000.0 * kb_scale;
                    let kb_vert = (2800.0 + if kb_extra > 0.0 { 800.0 } else { 0.0 }) * kb_scale;
                    let vp = velocity_pkt(
                        m.eid,
                        (kx * kb_horiz).clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16,
                        kb_vert.clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16,
                        (kz * kb_horiz).clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16,
                    );
                    broadcast_seen_packet(m.eid, 0x5a, &vp);
                    let kbs = (0.6
                        + 1.5 * kb_level
                        + if sprint_hit { 1.0 } else { 0.0 })
                        * kb_scale;
                    let foot_y = mp.1.floor() as i32;
                    let steps = ((kbs / 0.25).ceil() as usize).max(1);
                    let mut nx = mp.0;
                    let mut nz = mp.2;
                    for step in 1..=steps {
                        let frac = step as f64 / steps as f64;
                        let cx = mp.0 + kx * kbs * frac;
                        let cz = mp.2 + kz * kbs * frac;
                        let bx = cx.floor() as i32;
                        let bz = cz.floor() as i32;
                        let blocked = breg().is_some_and(|reg| {
                            reg.is_solid_render(block_at_dim(m.dim, bx, foot_y, bz))
                                || reg.is_solid_render(block_at_dim(m.dim, bx, foot_y + 1, bz))
                        });
                        if blocked {
                            break;
                        }
                        nx = cx;
                        nz = cz;
                    }
                    if (nx - mp.0).abs() > 1e-6 || (nz - mp.2).abs() > 1e-6 {
                        {
                            let mut p = m.pos.lock().unwrap_or_else(|e| e.into_inner());
                            p.0 = nx;
                            p.2 = nz;
                        }
                        let tp = entity_teleport(m.eid, nx, mp.1, nz, mp.3, mp.4, true);
                        broadcast_seen_packet(m.eid, 0x70, &tp);
                    }
                }
            }
        }
    }
    for target_eid in swept {
        broadcast_seen(target_eid, |_c| (0x24, hurt_anim(target_eid)));
        mob_hurt_sound_eid(target_eid);
    }
    for (deid, etype, mx, my, mz) in dead {
        adv_event(&me.name, "player_killed_entity", Some(etype));
        stat_increment(me, StatCategory::Killed, etype as i32, 1);
        let mn = match etype {
            124 => "Zombie",
            22 => "Cow",
            23 => "Creeper",
            91 => "Skeleton",
            19 => "Chicken",
            77 => "Pig",
            87 => "Sheep",
            100 => "Spider",
            _ => "mob",
        };
        if GR_SHOW_DEATH_MESSAGES.load(Ordering::Relaxed) != 0 {
            let line = system_chat(&format!("{} was slain by {}", mn, me.name));
            broadcast_packet(-1, 0x6c, &line);
        }
        // Snapshot the loot-facing entity state before `remove_live_mob` drops
        // the per-eid registries (`sheared`, the synched-data memo) it reads.
        let mut facts = mob_loot_facts(deid, false);
        let Some((mob, state)) = remove_live_mob(deid) else {
            continue;
        };
        facts.burning = *mob.fire_ticks.lock().unwrap_or_else(|e| e.into_inner()) > 0;
        facts.size = mob_state_size(&state);
        // `EndCrystal.hurt`: a melee kill detonates the crystal at power 6.0
        // (`Interaction.BLOCK`, no fire), matching `kill_mob_with_credit`.
        if entity_spec_by_id(etype).is_some_and(|spec| spec.name == "minecraft:end_crystal") {
            explode_level(&ExplosionSpec::new(
                mob.dim,
                [mx, my, mz],
                6.0,
                ExplosionInteraction::Block,
                DamageSource::new("player_explosion").with_cause(me.eid),
            ));
        }
        // `AbstractMinecart.destroy`: breaking a minecart drops the cart item
        // (unless the attacker is in Creative) and spills any stored container
        // contents when `doEntityDrops` is enabled.
        if let Some(cart_name) = entity_spec_by_id(etype)
            .map(|spec| spec.name)
            .filter(|name| {
                matches!(
                    *name,
                    "minecraft:minecart"
                        | "minecraft:chest_minecart"
                        | "minecraft:hopper_minecart"
                        | "minecraft:furnace_minecart"
                        | "minecraft:tnt_minecart"
                )
            })
        {
            let spilled: Vec<Stack> = entity_containers()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&EntityContainerKey::Cart(mob.uuid))
                .map(|slots| {
                    slots
                        .into_values()
                        .filter(|(it, cnt, _)| *it > 0 && *cnt > 0)
                        .collect()
                })
                .unwrap_or_default();
            if gr_do_entity_drops() {
                if !me.is_creative() {
                    if let Some(cart_item) =
                        name_to_item(cart_name.trim_start_matches("minecraft:"))
                    {
                        drop_spawn_in_dim(
                            mob.dim,
                            DropSpawn {
                                x: mx,
                                y: my + 0.1,
                                z: mz,
                                item: cart_item,
                                cnt: 1,
                                comps: Vec::new(),
                                age: 0,
                                target: None,
                                thrower: None,
                            },
                        );
                    }
                }
                for (item, cnt, comps) in spilled {
                    drop_spawn_in_dim(
                        mob.dim,
                        DropSpawn {
                            x: mx,
                            y: my + 0.1,
                            z: mz,
                            item,
                            cnt,
                            comps,
                            age: 0,
                            target: None,
                            thrower: None,
                        },
                    );
                }
            }
        }
        live_mob_death(&mob, state, [mx, my, mz]);
        broadcast_seen_destroy(deid);
        // A dead vehicle drops its riders, a dead rider leaves
        // its seat, and the mob's equipment record dies with it.
        live_mount_forget(deid);
        mob_equipment()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&deid);
        // The vanilla table owns looting (`enchanted_count_increase`,
        // `random_chance_with_enchanted_bonus`) through the attacker context the
        // hurt gate recorded, so this path adds no parallel +0..level count.
        mob_death_drops(
            deid,
            mob.dim,
            etype,
            [mx, my, mz],
            facts,
            MobLootCredit::KillingHit,
        );
        let xp = mob_xp(etype);
        if !notify_sculk_catalyst_mob_death(mob.dim, [mx, my, mz], xp) {
            xp_spawn_dim(mob.dim, mx, my, mz, xp);
        }
        // spawn streams via interest_tick
    }
    PlayPacketControl::Handled
}

fn play_c2s_use_entity(cx: &mut PlayPacketContext<'_>, b: &[u8]) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    with_inventory_resync(&me, || play_c2s_use_entity_inner(cx, b))
}

fn play_c2s_use_entity_inner(cx: &mut PlayPacketContext<'_>, b: &[u8]) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    let held_slot = *cx.held_slot;
    // `ServerboundInteractPacket` (`0x16`): `V entityId`, `V action`, that
    // action's own payload, then the packet's one trailing `usingSecondaryAction`.
    // `decode_serverbound_interact` is the single implementation of that layout,
    // so a truncated frame is rejected here instead of being read as a 2-byte
    // "attack", and INTERACT_AT's hit point is decoded rather than skipped by a
    // magic `get(12..)`.
    let Some(interact) = decode_serverbound_interact(b) else {
        return PlayPacketControl::Skip;
    };
    // `ServerGamePacketListenerImpl.handleInteract` applies
    // `player.setShiftKeyDown(packet.isUsingSecondaryAction())` before the
    // dispatch, so `isSecondaryUseActive()` answers this packet's own flag for the
    // whole interaction (a sneaking right-click bypasses block/item use). Megu's
    // sneak flag is that state; it is restored afterwards because the pose every
    // other player sees is driven by the next `player_command`, which is vanilla's
    // correction channel too.
    let previous_sneaking = {
        let mut sneaking = lk(&me.sneaking);
        let previous = *sneaking;
        *sneaking = interact.using_secondary_action();
        previous
    };
    let control = play_c2s_use_entity_action(&me, held_slot, interact);
    *lk(&me.sneaking) = previous_sneaking;
    control
}

/// Vanilla 1.21.1 `Player.DIMENSIONS` height for a pose: `0.6` when elytra
/// flying, swimming, or forced to crawl under a 1-block ceiling; `1.5` when
/// sneaking (or forced to crouch under a 1.5-block ceiling); `1.8` standing.
fn player_hitbox_height_for_pose(
    sneaking: bool,
    fall_fly: bool,
    swimming: bool,
    fits_standing: bool,
    fits_crouching: bool,
) -> f64 {
    if fall_fly || swimming {
        0.6
    } else if sneaking && fits_crouching {
        1.5
    } else if fits_standing {
        1.8
    } else if fits_crouching {
        1.5
    } else {
        0.6
    }
}

/// Posture-aware bounding-box height for a target [`Client`] at `(x, y, z)`.
fn client_hitbox_height(v: &Client, dim: DimId, x: f64, y: f64, z: f64) -> f64 {
    let sneaking = *v.sneaking.lock().unwrap_or_else(|e| e.into_inner());
    let fall_fly = *v.fall_fly.lock().unwrap_or_else(|e| e.into_inner());
    let sprinting = *v.sprinting.lock().unwrap_or_else(|e| e.into_inner());
    let swimming =
        sprinting && aabb_in_water_dim(dim, player_bounding_box(x, y, z, false, false));
    let fits_standing = player_pose_fits(dim, x, y, z, 1.8);
    let fits_crouching = player_pose_fits(dim, x, y, z, 1.5);
    player_hitbox_height_for_pose(sneaking, fall_fly, swimming, fits_standing, fits_crouching)
}

fn play_c2s_use_entity_action(
    me: &Arc<Client>,
    held_slot: i16,
    interact: ServerboundInteract,
) -> PlayPacketControl {
    let me = Arc::clone(me);
    let target = interact.target();
    if me.is_spectator() || *lk(&me.hp) <= 0.0 || target == me.eid {
        return PlayPacketControl::Skip;
    }
    let at = interact.hit_offset();
    let attack = interact.action_ordinal() == 1;
    // Vanilla `Player.canInteractWithEntity(entity.getBoundingBox(), 1.0)`:
    // attribute-aware `player.entity_interaction_range` (3.0 survival / 5.0 creative)
    // + 1.0 server latency tolerance measured against the target's AABB.
    {
        let (px, py, pz, ..) = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
        let vt: Option<Arc<Client>> = {
            clients()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .find(|c| c.eid == target)
                .cloned()
        };
        let dim = *lk(&me.dim);
        if vt.as_ref().is_some_and(|v| *lk(&v.dim) != dim) {
            return PlayPacketControl::Skip;
        }
        // `(tx, ty, tz, half_w, height)` in world coordinates.
        let tp = vt
            .map(|v| {
                let p = *v.pos.lock().unwrap_or_else(|e| e.into_inner());
                let height = client_hitbox_height(&v, dim, p.0, p.1, p.2);
                (p.0, p.1, p.2, 0.3_f64, height)
            })
            .or_else(|| {
                let ms = mobs().lock().unwrap_or_else(|e| e.into_inner());
                ms.iter().find(|m| m.eid == target && m.dim == dim).map(|m| {
                    let p = *m.pos.lock().unwrap_or_else(|e| e.into_inner());
                    let (w, h) = entity_dimensions_1211(m.etype);
                    (p.0, p.1, p.2, f64::from(w) * 0.5, f64::from(h))
                })
            })
            .or_else(|| {
                let gen = generated_content()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                gen.carts
                    .iter()
                    .find(|c| c.eid == target && c.dim() == dim)
                    .and_then(|c| c.pos().ok())
                    .map(|p| (p[0], p[1], p[2], 0.49_f64, 0.7_f64))
                    .or_else(|| {
                        gen.frames
                            .iter()
                            .find(|f| f.eid == target && f.dim() == dim)
                            .and_then(|f| f.pos().ok())
                            .map(|p| (p[0], p[1] - 0.375, p[2], 0.375_f64, 0.75_f64))
                    })
            })
            .or_else(|| {
                leash_knots()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&target)
                    .filter(|&&(kdim, _)| kdim == dim)
                    .map(|&(_, p)| {
                        (
                            p.0 as f64 + 0.5,
                            p.1 as f64 + 0.25,
                            p.2 as f64 + 0.5,
                            0.25_f64,
                            0.5_f64,
                        )
                    })
            });
        let Some((tx, ty, tz, half_w, height)) = tp else {
            return PlayPacketControl::Skip;
        };
        let eye_y = client_eye_y(&me, dim, px, py, pz);
        let base_range = attr_of(&format!("p:{}", me.name), "player.entity_interaction_range");
        let range = if *lk(&me.gm) == 1 {
            base_range.max(5.0)
        } else {
            base_range
        }
        .clamp(0.0, 64.0);
        let max_reach = range + 1.0;
        let dx = (tx - half_w - px).max(0.0).max(px - (tx + half_w));
        let dy = (ty - eye_y).max(0.0).max(eye_y - (ty + height));
        let dz = (tz - half_w - pz).max(0.0).max(pz - (tz + half_w));
        if dx * dx + dy * dy + dz * dz > max_reach * max_reach {
            return PlayPacketControl::Skip;
        }
        // In 1.21.1 `ServerboundInteractPacket` `INTERACT_AT`, `at` is
        // entity-relative (`hitPos - entity.position()`). Validate local bounds
        // against entity dimensions, then check world-space eye-to-point reach.
        if let Some([ax, ay, az]) = at {
            if !ax.is_finite() || !ay.is_finite() || !az.is_finite() {
                return PlayPacketControl::Skip;
            }
            let (ax, ay, az) = (f64::from(ax), f64::from(ay), f64::from(az));
            let local_margin = 0.5;
            if ax.abs() > half_w + local_margin
                || az.abs() > half_w + local_margin
                || ay < -local_margin
                || ay > height + local_margin
            {
                return PlayPacketControl::Skip;
            }
            let (dx, dy, dz) = (tx + ax - px, ty + ay - eye_y, tz + az - pz);
            if dx * dx + dy * dy + dz * dz > max_reach * max_reach {
                return PlayPacketControl::Skip;
            }
        }
        if attack {
            let target_center = [tx, ty + height * 0.5, tz];
            if !ac_check_attack(&me, dim, target_center, target) {
                return PlayPacketControl::Skip;
            }
            // Persistent claims: damaging an entity inside a
            // claim needs the entity-attack permission.
            if !can_player_damage_entity(
                dim,
                tx.floor() as i32,
                tz.floor() as i32,
                &uuid_text(&me.uuid),
                &me.name,
                client_permission_level(&me) >= 4,
            ) {
                return PlayPacketControl::Skip;
            }
        }
        if !attack {
            // Persistent claims: interacting with an entity
            // inside a claim needs the entity-interact
            // permission.
            if !can_player_interact_entity(
                dim,
                tx.floor() as i32,
                tz.floor() as i32,
                &uuid_text(&me.uuid),
                &me.name,
                client_permission_level(&me) >= 4,
            ) {
                return PlayPacketControl::Skip;
            }
        }
    }
    // The action's own payload already carried the hand ordinal, so the packet's
    // `InteractionHand` selects the equipment slot instead of the old skip-then-
    // reparse: 0 main hand (the held menu slot), 1 off hand (45).
    let Some(hand) = interact.hand() else {
        return play_c2s_use_entity_attack(&me, target, held_slot);
    };
    let slot = match hand {
        0 => held_player_menu_slot(held_slot),
        1 => 45,
        _ => return PlayPacketControl::Skip,
    };
    if armor_stand_interact(&me, target, slot, at) {
        return PlayPacketControl::Skip;
    }
    play_c2s_use_entity_interact(&me, target, slot)
}

/// Vanilla `ArmorStand.interactAt`: right-clicking an `armor_stand` with an
/// equippable armor piece equips it into the corresponding armor slot (or swaps
/// with the slot's existing item) and broadcasts `S2C_SET_EQUIPMENT` (`0x5B`);
/// an empty-hand click unequips the slot matching the clicked height zone.
fn armor_stand_interact(
    me: &Arc<Client>,
    target: i32,
    hand_slot: i16,
    hit_offset: Option<[f32; 3]>,
) -> bool {
    let dim = *lk(&me.dim);
    let is_stand = mobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|m| m.eid == target && m.dim == dim && etype_is(m.etype, "armor_stand"));
    if !is_stand {
        return false;
    }
    if me.is_spectator() {
        return true;
    }
    let creative = *lk(&me.gm) == 1;
    let held = me
        .inv
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&hand_slot)
        .cloned()
        .unwrap_or_default();

    let target_slot = if held.1 > 0 {
        match item_to_name(held.0).and_then(item_equipment_slot) {
            Some("head") => Some(EquipmentSlot::Head),
            Some("chest") => Some(EquipmentSlot::Chest),
            Some("legs") => Some(EquipmentSlot::Legs),
            Some("feet") => Some(EquipmentSlot::Feet),
            _ => None,
        }
    } else {
        // Empty-hand unequip based on Vanilla `ArmorStand.getClickedSlot(Vec3)`:
        // y >= 1.6 -> head, 0.9..1.6 -> chest, 0.4..0.9 -> legs, 0.1..0.4 -> feet.
        let y = hit_offset.map(|p| f64::from(p[1])).unwrap_or(1.0);
        if y >= 1.6 {
            Some(EquipmentSlot::Head)
        } else if y >= 0.9 {
            Some(EquipmentSlot::Chest)
        } else if y >= 0.4 {
            Some(EquipmentSlot::Legs)
        } else if y >= 0.1 {
            Some(EquipmentSlot::Feet)
        } else {
            None
        }
    };

    let Some(eq_slot) = target_slot else {
        return true;
    };

    let (prev_item, packet) = {
        let mut equipment = mob_equipment().lock().unwrap_or_else(|e| e.into_inner());
        let eq = equipment.entry(target).or_default();
        let before = eq.clone();
        let prev = eq.get(eq_slot).clone();
        if held.1 == 0 && prev.1 == 0 {
            return true;
        }
        let next = if held.1 > 0 {
            (held.0, 1u8, held.2.clone())
        } else {
            Stack::default()
        };
        eq.set(eq_slot, next);
        let pkt = encode_set_equipment_changes(target, &before, eq);
        (prev, pkt)
    };

    if held.1 > 0 {
        if !creative {
            let mut leftover_prev = None;
            {
                let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                if held.1 <= 1 {
                    if prev_item.1 > 0 {
                        inv.insert(hand_slot, prev_item);
                    } else {
                        inv.remove(&hand_slot);
                    }
                } else {
                    inv.insert(hand_slot, (held.0, held.1 - 1, held.2));
                    if prev_item.1 > 0 {
                        leftover_prev = Some(prev_item);
                    }
                }
            }
            inventory_slot_resync(me, hand_slot);
            if let Some(prev) = leftover_prev {
                player_give_or_drop_dim(me, prev);
            }
        }
    } else if prev_item.1 > 0 {
        {
            let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
            inv.insert(hand_slot, prev_item);
        }
        inventory_slot_resync(me, hand_slot);
    }

    if let Some(pkt) = packet {
        broadcast_seen(target, move |_| (0x5b, pkt.clone()));
    }
    true
}

#[cfg(test)]
mod melee_dimension_tests {
    use super::*;

    #[test]
    fn pvp_nether_attacker_cannot_damage_overworld_player_at_same_coordinates() {
        let _guard = world_guard();
        let (attacker, _a) = crate::effect_tests::client_pair();
        let (mut victim, _v) = crate::effect_tests::client_pair();
        victim.eid = 899_011;
        let attacker = Arc::new(attacker);
        let victim = Arc::new(victim);
        *lk(&attacker.dim) = DimId::Nether;
        lk(clients()).push(Arc::clone(&victim));
        let hp = *lk(&victim.hp);
        play_c2s_use_entity_attack(&attacker, victim.eid, 0);
        let cross_dim = (*lk(&victim.hp), *lk(&victim.invulnerable));
        *lk(&attacker.dim) = DimId::Overworld;
        play_c2s_use_entity_attack(&attacker, victim.eid, 0);
        lk(clients()).retain(|c| c.eid != victim.eid);
        assert_eq!(cross_dim, (hp, 0));
        assert!(*lk(&victim.hp) < hp);
    }

    #[test]
    fn v1211_pvp_knockback_respects_resistance_and_extra_knockback() {
        let vp = (0.0, 64.0, 0.0, 0.0f32, 0.0f32, true);
        let pp = (0.0, 64.0, -1.0, 0.0f32, 0.0f32, true);
        let bare = vanilla_knockback_with_resist(&vp, &pp, 0.0, 0.0);
        let netherite = vanilla_knockback_with_resist(&vp, &pp, 0.0, 0.4);
        let immune = vanilla_knockback_with_resist(&vp, &pp, 0.5, 1.0);
        let sprint = vanilla_knockback_with_resist(&vp, &pp, 0.5, 0.0);
        assert!(bare.2 > 0, "victim pushed along +Z away from attacker at -Z");
        assert!(
            netherite.2 > 0 && netherite.2 < bare.2,
            "0.4 knockback resistance scales knockback down"
        );
        assert_eq!(immune, (0, 0, 0), "1.0 knockback resistance cancels knockback");
        assert!(
            sprint.2 > bare.2,
            "sprint/Knockback extra impulse increases knockback along attacker yaw"
        );
    }

    #[test]
    fn spectator_dead_and_self_target_attacks_are_rejected() {
        let _guard = world_guard();
        let (attacker, _a) = crate::effect_tests::client_pair();
        let (mut victim, _v) = crate::effect_tests::client_pair();
        victim.eid = 899_021;
        let attacker = Arc::new(attacker);
        let victim = Arc::new(victim);
        lk(clients()).push(Arc::clone(&victim));
        let hp = *lk(&victim.hp);

        // Spectator attacker cannot damage victim.
        *lk(&attacker.gm) = 3;
        play_c2s_use_entity_action(
            &attacker,
            0,
            ServerboundInteract::Attack {
                target: victim.eid,
                using_secondary_action: false,
            },
        );
        assert_eq!(*lk(&victim.hp), hp);

        // Dead attacker cannot damage victim.
        *lk(&attacker.gm) = 0;
        *lk(&attacker.hp) = 0.0;
        play_c2s_use_entity_action(
            &attacker,
            0,
            ServerboundInteract::Attack {
                target: victim.eid,
                using_secondary_action: false,
            },
        );
        assert_eq!(*lk(&victim.hp), hp);

        // Self-target cannot damage self.
        *lk(&attacker.hp) = 20.0;
        play_c2s_use_entity_action(
            &attacker,
            0,
            ServerboundInteract::Attack {
                target: attacker.eid,
                using_secondary_action: false,
            },
        );
        assert_eq!(*lk(&attacker.hp), 20.0);

        // Dead PvP victim is skipped before applying damage or invulnerability.
        *lk(&victim.hp) = 0.0;
        *lk(&victim.invulnerable) = 0;
        play_c2s_use_entity_attack(&attacker, victim.eid, 0);
        assert_eq!(*lk(&victim.hp), 0.0);
        assert_eq!(*lk(&victim.invulnerable), 0);

        lk(clients()).retain(|c| c.eid != victim.eid);
    }

    /// Vanilla `Player.attack(Entity)` touches no item-use state: a swing leaves
    /// the shield raised, the bow drawn and the bite running until
    /// `RELEASE_USE_ITEM`, a hotbar slot change or item-use completion stops
    /// them. Clearing them on the attack desynced the shield/eat state the client
    /// still shows, so a punch cancelled a block the player never released.
    #[test]
    fn melee_attack_preserves_blocking_eating_and_bow_draw() {
        let _guard = world_guard();
        let (attacker, _a) = crate::effect_tests::client_pair();
        let (mut victim, _v) = crate::effect_tests::client_pair();
        victim.eid = 899_022;
        let attacker = Arc::new(attacker);
        let victim = Arc::new(victim);
        lk(clients()).push(Arc::clone(&victim));

        *lk(&attacker.blocking) = true;
        let eat = Instant::now();
        *lk(&attacker.eat_start) = Some(eat);
        let draw = Instant::now();
        *lk(&attacker.bow_draw) = Some(draw);

        play_c2s_use_entity_attack(&attacker, victim.eid, 0);

        assert!(
            *lk(&attacker.blocking),
            "the shield stays raised through a swing"
        );
        assert_eq!(
            *lk(&attacker.eat_start),
            Some(eat),
            "the bite keeps the tick it started on"
        );
        assert_eq!(
            *lk(&attacker.bow_draw),
            Some(draw),
            "the bow keeps the tick it started on"
        );

        lk(clients()).retain(|c| c.eid != victim.eid);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn v1211_pvp_fire_aspect_and_sweep_respect_shield_block_and_monotonic_burn() {
        let _guard = world_guard();
        crate::reload_datapacks(std::path::Path::new("datapacks"), None, false)
            .expect("vanilla datapack loads");
        let (mut attacker, _a) = crate::effect_tests::client_pair();
        let (mut victim, _v) = crate::effect_tests::client_pair();
        let (mut bystander, _b) = crate::effect_tests::client_pair();
        attacker.eid = 899_023;
        victim.eid = 899_024;
        bystander.eid = 899_025;
        let attacker = Arc::new(attacker);
        let victim = Arc::new(victim);
        let bystander = Arc::new(bystander);

        *lk(&attacker.pos) = (0.0, 64.0, -1.0, 0.0, 0.0, true);
        *lk(&attacker.lastp) = (0.0, 64.0, -1.0);
        *lk(&attacker.sprinting) = false;
        *lk(&attacker.last_melee) = Instant::now() - Duration::from_secs(10);
        lk(attack_tickers()).remove(&attacker.eid);

        // Victim faces attacker (-Z -> yaw 180 deg) with a raised shield in offhand.
        *lk(&victim.pos) = (0.0, 64.0, 0.0, 180.0, 0.0, true);
        *lk(&victim.blocking) = true;
        TICK_IDX.store(100, Ordering::Relaxed);
        note_item_use_start(&victim);
        TICK_IDX.store(105, Ordering::Relaxed);
        *lk(&bystander.pos) = (0.5, 64.0, 0.0, 0.0, 0.0, true);

        let mut sword_comps = Vec::new();
        comp_set(
            &mut sword_comps,
            COMP_ENCHANTMENTS,
            enchantments_data(&[(10, 1)], true),
        );
        lk(&attacker.inv).insert(
            36,
            (name_to_item("diamond_sword").unwrap(), 1, sword_comps),
        );
        lk(&victim.inv).insert(
            45,
            (name_to_item("shield").unwrap(), 1, Vec::new()),
        );
        lk(player_fire_ticks()).remove(&victim.eid);
        lk(clients()).push(Arc::clone(&victim));
        lk(clients()).push(Arc::clone(&bystander));

        // 1) Shield-blocked hit: no HP loss, no Fire Aspect ignition, no Sweeping Edge.
        play_c2s_use_entity_attack(&attacker, victim.eid, 0);
        assert_eq!(*lk(&victim.hp), 20.0, "shield block must negate damage");
        assert_eq!(
            lk(player_fire_ticks()).get(&victim.eid).copied().unwrap_or(0),
            0,
            "shield-blocked PvP hit must not ignite victim"
        );
        assert_eq!(
            *lk(&bystander.hp),
            20.0,
            "shield-blocked PvP hit must not trigger Sweeping Edge"
        );

        // 2) Unblocked hit: ignites victim with Fire Aspect I and sweeps bystander.
        *lk(&victim.blocking) = false;
        *lk(&victim.invulnerable) = 0;
        *lk(&attacker.last_melee) = Instant::now() - Duration::from_secs(10);
        lk(attack_tickers()).remove(&attacker.eid);
        play_c2s_use_entity_attack(&attacker, victim.eid, 0);
        assert!(*lk(&victim.hp) < 20.0, "unblocked hit must damage victim");
        assert_eq!(
            lk(player_fire_ticks()).get(&victim.eid).copied().unwrap_or(0),
            fire_aspect_duration_ticks(1),
            "unblocked PvP Fire Aspect I must ignite victim"
        );
        assert!(
            *lk(&bystander.hp) < 20.0,
            "unblocked PvP sword hit must sweep nearby player"
        );

        // 3) Monotonic burn: a Fire Aspect I hit must not shorten an existing longer burn.
        let longer_burn = fire_aspect_duration_ticks(2);
        lk(player_fire_ticks()).insert(victim.eid, longer_burn);
        *lk(&victim.hp) = 20.0;
        *lk(&victim.invulnerable) = 0;
        *lk(&attacker.last_melee) = Instant::now() - Duration::from_secs(10);
        lk(attack_tickers()).remove(&attacker.eid);
        play_c2s_use_entity_attack(&attacker, victim.eid, 0);
        assert_eq!(
            lk(player_fire_ticks()).get(&victim.eid).copied().unwrap_or(0),
            longer_burn,
            "Fire Aspect must never shorten a longer existing burn"
        );

        lk(player_fire_ticks()).remove(&victim.eid);
        lk(attack_tickers()).remove(&attacker.eid);
        lk(clients()).retain(|c| c.eid != victim.eid && c.eid != bystander.eid);
    }

    #[test]
    fn cross_dim_leash_knot_and_cart_cannot_be_broken() {
        let _guard = world_guard();
        let (attacker, _a) = crate::effect_tests::client_pair();
        let attacker = Arc::new(attacker);
        *lk(&attacker.dim) = DimId::Nether;

        let knot_eid = 899_031;
        lk(leash_knots()).insert(knot_eid, (DimId::Overworld, (0, 70, 0)));
        play_c2s_use_entity_attack(&attacker, knot_eid, 0);
        assert!(lk(leash_knots()).contains_key(&knot_eid));
        lk(leash_knots()).remove(&knot_eid);

        let cart_eid = 899_032;
        lk(generated_content()).carts.push(generated_content::Cart::new_in_dim(
            cart_eid,
            [7u8; 16],
            (0, 70, 0),
            0,
            DimId::Overworld,
        ));
        play_c2s_use_entity_attack(&attacker, cart_eid, 0);
        assert!(lk(generated_content()).carts.iter().any(|c| c.eid == cart_eid));
        lk(generated_content()).carts.retain(|c| c.eid != cart_eid);
    }

    #[test]
    fn flat_ground_packet_critical_is_rejected() {
        let _guard = world_guard();
        let (attacker, _a) = crate::effect_tests::client_pair();
        // Spoofed grounded=false with tiny micro-hop fall distance <= 0.0625.
        *lk(&attacker.pos) = (0.0, 70.0, 0.0, 0.0, 0.0, false);
        *lk(&attacker.fall_from) = 70.05;
        assert!(!player_melee_critical(&attacker, 1.0));
    }

    #[test]
    fn interact_at_uses_entity_relative_coords_and_validates_bounds() {
        let _guard = world_guard();
        let (me, _rx) = crate::effect_tests::client_pair();
        let me = Arc::new(me);
        *lk(&me.pos) = (1000.0, 64.0, -500.0, 0.0, 0.0, true);
        let cart_eid = 899_033;
        lk(generated_content()).carts.push(generated_content::Cart::new_in_dim(
            cart_eid,
            [9u8; 16],
            (1000, 64, -500),
            0,
            DimId::Overworld,
        ));

        // Non-finite or out-of-local-bounds offset is rejected.
        play_c2s_use_entity_action(
            &me,
            0,
            ServerboundInteract::InteractAt {
                target: cart_eid,
                at: [f32::NAN, 0.0, 0.0],
                hand: 0,
                using_secondary_action: false,
            },
        );
        assert!(lk(&me.open_chest).is_none());

        play_c2s_use_entity_action(
            &me,
            0,
            ServerboundInteract::InteractAt {
                target: cart_eid,
                at: [5.0, 0.0, 0.0],
                hand: 0,
                using_secondary_action: false,
            },
        );
        assert!(lk(&me.open_chest).is_none());

        // Valid entity-relative offset far from world origin is accepted.
        play_c2s_use_entity_action(
            &me,
            0,
            ServerboundInteract::InteractAt {
                target: cart_eid,
                at: [0.1, 0.3, -0.1],
                hand: 0,
                using_secondary_action: false,
            },
        );
        assert!(lk(&me.open_chest).is_some());

        lk(generated_content()).carts.retain(|c| c.eid != cart_eid);
    }

    #[test]
    fn summoned_chest_minecart_mob_opens_persisted_container() {
        let _guard = world_guard();
        let (me, _rx) = crate::effect_tests::client_pair();
        let me = Arc::new(me);
        *lk(&me.pos) = (1010.0, 64.0, -500.0, 0.0, 0.0, true);
        let etype = name_to_etype("chest_minecart").expect("chest_minecart etype");
        let cart = new_live_mob(etype, DimId::Overworld, (1010.5, 64.1, -500.5, 0.0, 0.0), 6.0, None);
        let cart_eid = cart.eid;
        let cart_uuid = cart.uuid;
        lk(mobs()).push(cart);

        play_c2s_use_entity_interact(&me, cart_eid, held_player_menu_slot(0));
        let key = ContainerKey::Cart(cart_uuid);
        assert_eq!(*lk(&me.open_chest), Some((key, None)));
        assert!(container_exists(key));
        assert!(chest_still_valid(&me, (key, None), None));

        close_live_menu(&me, false, true);
        lk(entity_containers()).remove(&EntityContainerKey::Cart(cart_uuid));
        lk(mobs()).retain(|m| m.eid != cart_eid);
    }
}

/// FIX-P0 animal interactions: the wool colour table, the milkable set, and the
/// three item-to-animal paths (`Sheep.shear`, `Cow`/`Goat`/`MushroomCow`
/// `mobInteract`, `MushroomCow.shear`). Every expected value comes from the
/// pinned 1.21.1 jar: `Sheep.shear` rolls `1 + nextInt(3)` wool drops, the shear
/// sound runs on `SoundSource.PLAYERS`, `MushroomCow.shear` drops five
/// mushrooms and converts the entity to a cow.
#[cfg(test)]
mod animal_interaction_tests {
    use super::*;

    pub(crate) fn test_mob(eid: i32, etype: i64, dim: DimId) -> Arc<Mob> {
        Arc::new(Mob {
            dim,
            eid,
            uuid: [eid as u8; 16],
            etype,
            pos: Mutex::new((0.5, 64.0, 0.5, 0.0, 0.0)),
            hp: Mutex::new(10.0),
            last_hit: Mutex::new(Instant::now() - Duration::from_secs(10)),
            hurt_at: Mutex::new(Instant::now() - Duration::from_secs(10)),
            last_hurt_tick: Mutex::new(None),
            fuse: Mutex::new(0),
            fire_ticks: Mutex::new(0),
            love: Mutex::new(0),
            air: Mutex::new(server_ticks(AIR_SUPPLY_GT) as i32),
            vel: Mutex::new([0.0; 3]),
        })
    }

    pub(crate) fn held_client(eid: i32, slot: i16, item: i64, count: u8) -> Arc<Client> {
        let (mut client, _sock) = crate::effect_tests::client_pair();
        client.eid = eid;
        let client = Arc::new(client);
        lk(&client.inv).insert(slot, (item, count, Vec::new()));
        *lk(&client.held) = 0;
        client
    }

    pub(crate) fn drop_eids() -> HashSet<i32> {
        drops()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|d| d.eid)
            .collect()
    }

    pub(crate) fn new_drops_of_item(before: &HashSet<i32>, item: i64) -> Vec<i32> {
        drops()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|d| !before.contains(&d.eid) && d.item == item)
            .map(|d| d.eid)
            .collect()
    }

    #[test]
    fn sheep_wool_item_follows_the_recorded_dye_colour() {
        let _guard = world_guard();
        for color in 0u8..16 {
            w1_wool_colors()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(920_900, color);
            let dye = megu_core::dye_and_items::DyeColor::by_id(color).unwrap();
            let want = name_to_item(&format!("{}_wool", dye.name())).unwrap();
            assert_eq!(sheep_wool_item(920_900), want, "dye {color}");
        }
        // No recorded colour is vanilla's sheep default, white.
        w1_wool_colors()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&920_900);
        assert_eq!(
            sheep_wool_item(920_900),
            name_to_item("white_wool").unwrap()
        );
    }

    #[test]
    fn milkable_entities_are_cow_mooshroom_and_goat_never_pig() {
        let cow = name_to_etype("cow").unwrap();
        let mooshroom = name_to_etype("mooshroom").unwrap();
        let goat = name_to_etype("goat").unwrap();
        let pig = name_to_etype("pig").unwrap();
        let sheep = name_to_etype("sheep").unwrap();
        assert_eq!(milkable_etypes(), [cow, mooshroom, goat]);
        assert!(
            !milkable_etypes().contains(&pig),
            "a pig is not milkable — the old [cow, pig] pair was the defect"
        );
        assert!(!milkable_etypes().contains(&sheep));
        for etype in milkable_etypes() {
            assert!(entity_spec_by_id(etype).is_some(), "resolved through the registry");
        }
    }

    #[test]
    fn sheep_shear_drops_one_to_three_coloured_wool_in_the_sheep_dimension() {
        let _guard = world_guard();
        let slot = held_player_menu_slot(0);
        let me = held_client(920_001, slot, name_to_item("shears").unwrap(), 1);
        let sheep = test_mob(920_010, name_to_etype("sheep").unwrap(), DimId::Nether);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(sheep.clone());
        w1_wool_colors()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(sheep.eid, 14); // red
        let red_wool = name_to_item("red_wool").unwrap();
        let before = drop_eids();
        let control = play_c2s_use_entity_interact(&me, sheep.eid, slot);
        let wool = new_drops_of_item(&before, red_wool);
        assert!(
            matches!(control, PlayPacketControl::Skip),
            "shearing is handled here"
        );
        assert!(
            (1..=3).contains(&wool.len()),
            "`1 + nextInt(3)` drops, got {}",
            wool.len()
        );
        for eid in &wool {
            assert_eq!(
                drop_dim_of(*eid),
                DimId::Nether,
                "wool lands in the sheep's dimension, never the Overworld"
            );
        }
        // A second right-click on the same sheep drops nothing.
        let before_again = drop_eids();
        let again = play_c2s_use_entity_interact(&me, sheep.eid, slot);
        assert!(matches!(again, PlayPacketControl::Handled));
        assert!(new_drops_of_item(&before_again, red_wool).is_empty());
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != sheep.eid);
        sheared()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&sheep.eid);
        w1_wool_colors()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&sheep.eid);
        drops()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|d| !wool.contains(&d.eid));
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn sheep_shear_damages_shears_in_survival_and_preserves_creative() {
        let _guard = world_guard();
        let slot = held_player_menu_slot(0);
        let shears = name_to_item("shears").unwrap();
        let me = held_client(920_051, slot, shears, 1);
        *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 0;
        let sheep = test_mob(920_052, name_to_etype("sheep").unwrap(), DimId::Overworld);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(sheep.clone());
        let before = drop_eids();

        let control = play_c2s_use_entity_interact(&me, sheep.eid, slot);
        assert!(matches!(control, PlayPacketControl::Skip));
        let survival_damage = me
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&slot)
            .and_then(|st| comp_varint(&st.2, COMP_DAMAGE))
            .unwrap_or(0);
        assert_eq!(
            survival_damage, 1,
            "survival sheep shear must apply 1 durability damage to shears"
        );

        // Reset sheared state and verify creative mode leaves shears untouched.
        sheared()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&sheep.eid);
        *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 1;
        let control_creative = play_c2s_use_entity_interact(&me, sheep.eid, slot);
        assert!(matches!(control_creative, PlayPacketControl::Skip));
        let creative_damage = me
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&slot)
            .and_then(|st| comp_varint(&st.2, COMP_DAMAGE))
            .unwrap_or(0);
        assert_eq!(
            creative_damage, 1,
            "creative sheep shear must not add extra durability damage"
        );

        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != sheep.eid);
        sheared()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&sheep.eid);
        drops()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|d| before.contains(&d.eid));
    }

    #[test]
    fn bucket_milks_cow_mooshroom_and_goat_but_never_a_pig() {
        let _guard = world_guard();
        let slot = held_player_menu_slot(0);
        let bucket = name_to_item("bucket").unwrap();
        let milk = name_to_item("milk_bucket").unwrap();
        for (i, name) in ["cow", "mooshroom", "goat"].into_iter().enumerate() {
            let me = held_client(920_100 + i as i32, slot, bucket, 1);
            let mob = test_mob(
                920_200 + i as i32,
                name_to_etype(name).unwrap(),
                DimId::Overworld,
            );
            mobs()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(mob.clone());
            let control = play_c2s_use_entity_interact(&me, mob.eid, slot);
            let hand = lk(&me.inv)
                .get(&slot)
                .cloned()
                .unwrap_or((0, 0, Vec::new()));
            mobs()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|m| m.eid != mob.eid);
            assert!(matches!(control, PlayPacketControl::Skip), "{name}");
            assert_eq!(hand.0, milk, "{name} answers a milk bucket");
            assert_eq!(hand.1, 1, "{name} leaves one milk bucket");
        }
        // A pig is not milkable: the bucket never leaves the hand.
        let me = held_client(920_300, slot, bucket, 1);
        let pig = test_mob(920_301, name_to_etype("pig").unwrap(), DimId::Overworld);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(pig.clone());
        let control = play_c2s_use_entity_interact(&me, pig.eid, slot);
        let hand = lk(&me.inv)
            .get(&slot)
            .cloned()
            .unwrap_or((0, 0, Vec::new()));
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != pig.eid);
        // `try_mount_vehicle` may handle a rideable pig before the milking
        // branch, so the invariant is that the empty bucket stays an empty
        // bucket and is never converted to milk.
        let _ = control;
        assert_eq!(hand.0, bucket, "a pig is not milkable");
        assert_eq!(hand.1, 1);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn bowl_fills_stew_and_shears_convert_a_mooshroom_to_a_cow() {
        let _guard = world_guard();
        let slot = held_player_menu_slot(0);
        let stew = name_to_item("mushroom_stew").unwrap();

        let me = held_client(920_400, slot, name_to_item("bowl").unwrap(), 1);
        let mooshroom = test_mob(
            920_401,
            name_to_etype("mooshroom").unwrap(),
            DimId::Overworld,
        );
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(mooshroom.clone());
        let control = play_c2s_use_entity_interact(&me, mooshroom.eid, slot);
        let hand = lk(&me.inv)
            .get(&slot)
            .cloned()
            .unwrap_or((0, 0, Vec::new()));
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != mooshroom.eid);
        assert!(matches!(control, PlayPacketControl::Skip));
        assert_eq!(hand.0, stew, "a bowl becomes mushroom stew");
        assert_eq!(hand.1, 1);

        let shears = name_to_item("shears").unwrap();
        let me = held_client(920_410, slot, shears, 1);
        let mooshroom = test_mob(920_411, name_to_etype("mooshroom").unwrap(), DimId::End);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(mooshroom.clone());
        let red = name_to_item("red_mushroom").unwrap();
        let before = drop_eids();
        let control = play_c2s_use_entity_interact(&me, mooshroom.eid, slot);
        let mushrooms = new_drops_of_item(&before, red);
        assert!(matches!(control, PlayPacketControl::Skip));
        assert_eq!(mushrooms.len(), 5, "MushroomCow.shear drops five mushrooms");
        for eid in &mushrooms {
            assert_eq!(drop_dim_of(*eid), DimId::End, "mushrooms stay in its dim");
        }
        let damage = lk(&me.inv)
            .get(&slot)
            .and_then(|stack| comp_varint(&stack.2, COMP_DAMAGE))
            .unwrap_or(0);
        assert_eq!(damage, 1, "one shears point per shear");
        let cow = name_to_etype("cow").unwrap();
        let live = mobs().lock().unwrap_or_else(|e| e.into_inner());
        assert!(
            live.iter().all(|m| m.eid != mooshroom.eid),
            "the mooshroom is replaced"
        );
        let converted: Vec<(i64, DimId, f64)> = live
            .iter()
            .filter(|m| m.etype == cow && m.dim == DimId::End)
            .map(|m| {
                let p = m.pos.lock().unwrap_or_else(|e| e.into_inner());
                (m.etype, m.dim, p.1)
            })
            .collect();
        drop(live);
        assert_eq!(converted.len(), 1, "a cow stands where the mooshroom was");
        assert!((converted[0].2 - 64.0).abs() < 1e-6, "the cow keeps the position");
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.etype != cow);
        drops()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|d| !mushrooms.contains(&d.eid));
    }

    /// Restores the process-wide mod entity registry when a test ends, so a
    /// registered rule or hook can never reach another test's vanilla path.
    struct ModEntityRegistryScope;

    impl std::ops::Drop for ModEntityRegistryScope {
        fn drop(&mut self) {
            clear_mod_entity_interact_registry();
        }
    }

    fn mod_entity_scope() -> ModEntityRegistryScope {
        clear_mod_entity_interact_registry();
        ModEntityRegistryScope
    }

    #[test]
    fn universal_entity_hooks_stay_idle_on_a_vanilla_server() {
        let _guard = world_guard();
        let _scope = mod_entity_scope();
        assert_eq!(
            mod_entity_interact_pending(),
            0,
            "no mod registered a rule or a hook: the gate is one relaxed load"
        );
        let slot = held_player_menu_slot(0);
        let me = held_client(930_001, slot, name_to_item("shears").unwrap(), 1);
        let sheep = test_mob(930_002, name_to_etype("sheep").unwrap(), DimId::Overworld);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(sheep.clone());
        assert_eq!(
            live_mod_dispatch_entity_interact_pre(sheep.eid),
            LIVE_ENTITY_INTERACT_PASS
        );
        assert_eq!(
            live_mod_dispatch_entity_attack_pre(sheep.eid),
            LIVE_ENTITY_ATTACK_PASS
        );
        assert_eq!(
            live_mod_entity_attack_damage_pre(sheep.etype, 4.0),
            Some(4.0),
            "an idle server applies the vanilla damage untouched"
        );
        assert!(
            !live_mod_match_entity_interact_rule(&me, sheep.eid, slot),
            "no rule answers"
        );
        // The vanilla shear path is untouched by the idle gate.
        w1_wool_colors()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(sheep.eid, 0);
        let before = drop_eids();
        let control = play_c2s_use_entity_interact(&me, sheep.eid, slot);
        let wool = new_drops_of_item(&before, name_to_item("white_wool").unwrap());
        assert!(matches!(control, PlayPacketControl::Skip));
        assert!(
            (1..=3).contains(&wool.len()),
            "vanilla `1 + nextInt(3)` wool drops, got {}",
            wool.len()
        );
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != sheep.eid);
        sheared()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&sheep.eid);
        w1_wool_colors()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&sheep.eid);
        drops()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|d| !wool.contains(&d.eid));
    }

    #[test]
    fn a_shear_tag_makes_a_mod_item_a_shear_tool_on_vanilla_animals() {
        let _guard = world_guard();
        let slot = held_player_menu_slot(0);
        // A mod or datapack shear tag naming an item the vanilla registry
        // already knows: the tag, not the item id, is what decides.
        let modded_shears = name_to_item("flint").unwrap();
        item_tags()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("c:tools/shear".to_string(), vec!["flint".to_string()]);
        assert!(is_shear_tool(modded_shears), "`#c:tools/shear` names it");
        assert!(!is_empty_bucket_tool(modded_shears));
        assert!(!is_bowl_tool(modded_shears));
        assert!(
            !is_shear_tool(name_to_item("dirt").unwrap()),
            "an untagged item is not a shear tool"
        );

        // A vanilla sheep answers the modded shears: `1 + nextInt(3)` wool of
        // the sheep's own colour, in the sheep's own dimension.
        let me = held_client(931_001, slot, modded_shears, 1);
        let sheep = test_mob(931_002, name_to_etype("sheep").unwrap(), DimId::Nether);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(sheep.clone());
        w1_wool_colors()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(sheep.eid, 11); // blue
        let before = drop_eids();
        let control = play_c2s_use_entity_interact(&me, sheep.eid, slot);
        let wool = new_drops_of_item(&before, name_to_item("blue_wool").unwrap());
        assert!(matches!(control, PlayPacketControl::Skip));
        assert!((1..=3).contains(&wool.len()), "got {}", wool.len());
        for eid in &wool {
            assert_eq!(drop_dim_of(*eid), DimId::Nether);
        }

        // A vanilla mooshroom answers them too: five mushrooms, then a cow.
        let me2 = held_client(931_010, slot, modded_shears, 1);
        let mooshroom = test_mob(931_011, name_to_etype("mooshroom").unwrap(), DimId::End);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(mooshroom.clone());
        let before = drop_eids();
        let control = play_c2s_use_entity_interact(&me2, mooshroom.eid, slot);
        let mushrooms = new_drops_of_item(&before, name_to_item("red_mushroom").unwrap());
        assert!(matches!(control, PlayPacketControl::Skip));
        assert_eq!(mushrooms.len(), 5, "MushroomCow.shear drops five mushrooms");
        for eid in &mushrooms {
            assert_eq!(drop_dim_of(*eid), DimId::End);
        }
        let cow = name_to_etype("cow").unwrap();
        assert!(
            mobs()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|m| m.etype == cow && m.dim == DimId::End),
            "MushroomCow.shear converts the mooshroom"
        );

        item_tags()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove("c:tools/shear");
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != sheep.eid && m.eid != mooshroom.eid && m.etype != cow);
        sheared()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&sheep.eid);
        w1_wool_colors()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&sheep.eid);
        drops()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|d| !wool.contains(&d.eid) && !mushrooms.contains(&d.eid));
    }

    #[test]
    fn a_registered_shear_rule_drops_in_the_entity_dimension_and_marks_sheared() {
        let _guard = world_guard();
        let _scope = mod_entity_scope();
        let slot = held_player_menu_slot(0);
        // A mod declares `#c:shearable` and answers with its own drop.
        assert_eq!(
            register_mod_entity_tag_members("#c:shearable", &["minecraft:sheep"]),
            1
        );
        assert!(register_mod_entity_interact_rule(ModEntityInteractRule {
            target: ModEntitySelector::Tag("#c:shearable".into()),
            tool: ModToolMatcher::ShearTool,
            outcome: ModEntityInteractOutcome::ShearDrops {
                drop_item: "minecraft:string".into(),
                min_count: 2,
                max_count: 2,
                convert_to_entity: None,
                damage_tool: false,
                mark_sheared: true,
                sound: Some("minecraft:entity.sheep.shear".into()),
            },
        }));
        let me = held_client(932_001, slot, name_to_item("shears").unwrap(), 1);
        let sheep = test_mob(932_002, name_to_etype("sheep").unwrap(), DimId::End);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(sheep.clone());
        let string = name_to_item("string").unwrap();
        let before = drop_eids();
        let control = play_c2s_use_entity_interact(&me, sheep.eid, slot);
        let dropped = new_drops_of_item(&before, string);
        assert!(matches!(control, PlayPacketControl::Skip));
        assert_eq!(
            dropped.len(),
            2,
            "the configured count, not the vanilla wool roll"
        );
        for eid in &dropped {
            assert_eq!(
                drop_dim_of(*eid),
                DimId::End,
                "the drops land in the entity's dimension, never the player's"
            );
        }
        assert!(
            sheared()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&sheep.eid),
            "`mark_sheared` marked the entity"
        );
        // Marked: the rule refuses on the next right-click and the vanilla
        // shear has nothing left to give.
        let before = drop_eids();
        play_c2s_use_entity_interact(&me, sheep.eid, slot);
        assert!(
            new_drops_of_item(&before, string).is_empty(),
            "a marked entity drops once"
        );
        assert!(
            new_drops_of_item(&before, name_to_item("white_wool").unwrap()).is_empty(),
            "and never falls through to the vanilla wool"
        );
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != sheep.eid);
        sheared()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&sheep.eid);
        drops()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|d| !dropped.contains(&d.eid));
    }

    #[test]
    fn a_registered_transform_rule_milks_its_entity_only() {
        let _guard = world_guard();
        let _scope = mod_entity_scope();
        let slot = held_player_menu_slot(0);
        assert_eq!(
            register_mod_entity_tag_members("c:milkable", &["minecraft:llama"]),
            1
        );
        assert!(register_mod_entity_interact_rule(ModEntityInteractRule {
            target: ModEntitySelector::Tag("#c:milkable".into()),
            tool: ModToolMatcher::EmptyBucket,
            outcome: ModEntityInteractOutcome::TransformHeldItem {
                output_item: "minecraft:milk_bucket".into(),
                sound: Some("minecraft:entity.cow.milk".into()),
            },
        }));
        let bucket = name_to_item("bucket").unwrap();
        let milk = name_to_item("milk_bucket").unwrap();
        // The declared entity answers the empty bucket.
        let me = held_client(934_001, slot, bucket, 1);
        let llama = test_mob(934_002, name_to_etype("llama").unwrap(), DimId::Overworld);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(llama.clone());
        let control = play_c2s_use_entity_interact(&me, llama.eid, slot);
        let hand = lk(&me.inv)
            .get(&slot)
            .cloned()
            .unwrap_or((0, 0, Vec::new()));
        assert!(matches!(control, PlayPacketControl::Skip), "the rule handled it");
        assert_eq!(hand.0, milk, "the bucket became a milk bucket");
        assert_eq!(hand.1, 1);
        // An entity outside the tag is untouched: pigs stay unmilkable.
        let pig_me = held_client(934_010, slot, bucket, 1);
        let pig = test_mob(934_011, name_to_etype("pig").unwrap(), DimId::Overworld);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(pig.clone());
        play_c2s_use_entity_interact(&pig_me, pig.eid, slot);
        let hand = lk(&pig_me.inv)
            .get(&slot)
            .cloned()
            .unwrap_or((0, 0, Vec::new()));
        assert_eq!(hand.0, bucket, "a pig is not milkable");
        assert_eq!(hand.1, 1);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != llama.eid && m.eid != pig.eid);
    }

    #[test]
    fn a_cancel_interceptor_blocks_vanilla_shearing_without_touching_the_mob() {
        let _guard = world_guard();
        let _scope = mod_entity_scope();
        let slot = held_player_menu_slot(0);
        assert!(register_mod_entity_interact_interceptor(
            ModEntityInteractInterceptor {
                target: ModEntitySelector::Entity("minecraft:sheep".into()),
                hook_id: "mymod:no_shearing".into(),
                verdict: ModInteractVerdict::Cancel,
            }
        ));
        let shears = name_to_item("shears").unwrap();
        let me = held_client(935_001, slot, shears, 1);
        let sheep = test_mob(935_002, name_to_etype("sheep").unwrap(), DimId::Overworld);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(sheep.clone());
        let before = drop_eids();
        let control = play_c2s_use_entity_interact(&me, sheep.eid, slot);
        assert!(
            matches!(control, PlayPacketControl::Skip),
            "the interceptor answered the right-click"
        );
        assert!(
            new_drops_of_item(&before, name_to_item("white_wool").unwrap()).is_empty(),
            "a cancelled interaction drops nothing"
        );
        assert!(
            !sheared()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&sheep.eid),
            "the mob was not modified"
        );
        let hand = lk(&me.inv)
            .get(&slot)
            .cloned()
            .unwrap_or((0, 0, Vec::new()));
        assert_eq!(hand.0, shears, "the tool was not swapped");
        assert_eq!(hand.1, 1, "and not consumed");
        assert_eq!(
            comp_varint(&hand.2, COMP_DAMAGE).unwrap_or(0),
            0,
            "and not damaged"
        );
        assert_eq!(mod_entity_interact_hook_fires("mymod:no_shearing"), 1);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != sheep.eid);
    }

    #[test]
    fn an_attack_cancel_hook_prevents_damage() {
        let _guard = world_guard();
        let _scope = mod_entity_scope();
        let slot = held_player_menu_slot(0);
        let cow_etype = name_to_etype("cow").unwrap();
        assert!(register_mod_entity_attack_hook(ModEntityAttackHook {
            target: ModEntitySelector::Entity("minecraft:cow".into()),
            hook_id: "mymod:no_cow_hits".into(),
            verdict: ModAttackVerdict::Cancel,
        }));
        let me = held_client(933_001, slot, name_to_item("diamond_sword").unwrap(), 1);
        let cow = test_mob(933_002, cow_etype, DimId::Overworld);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(cow.clone());
        let hp = *lk(&cow.hp);
        assert_eq!(
            live_mod_dispatch_entity_attack_pre(cow.eid),
            LIVE_ENTITY_ATTACK_CANCEL
        );
        assert_eq!(
            mod_entity_interact_hook_fires("mymod:no_cow_hits"),
            1,
            "direct pre-dispatch records one fire"
        );
        assert_eq!(
            live_mod_entity_attack_damage_pre(cow.etype, 8.0),
            None,
            "the hook cancels the computed damage too"
        );
        let control = play_c2s_use_entity_attack(&me, cow.eid, 0);
        assert!(matches!(control, PlayPacketControl::Skip));
        assert_eq!(*lk(&cow.hp), hp, "a cancelled attack deals no damage");
        assert_eq!(
            mod_entity_interact_hook_fires("mymod:no_cow_hits"),
            2,
            "play_c2s_use_entity_attack dispatches the hook once more"
        );
        // Without the hook the same hit lands, so the cancel is the only reason
        // the cow is still standing.
        clear_mod_entity_interact_registry();
        play_c2s_use_entity_attack(&me, cow.eid, 0);
        assert!(*lk(&cow.hp) < hp, "the unguarded hit lands");
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != cow.eid);
    }

    /// `Animal.setInLove` writes 600 game ticks of love. The live feed path wrote
    /// 80, so a fed animal lost its window 7.5x early and every breeding attempt
    /// the timer would have covered was refused.
    #[test]
    fn feeding_an_adult_writes_the_vanilla_love_window() {
        let _guard = world_guard();
        let slot = held_player_menu_slot(0);
        let wheat = name_to_item("wheat").unwrap();
        assert_eq!(wheat, 854, "the live feed arm names wheat by item id");
        let cow_etype = name_to_etype("cow").unwrap();
        assert_eq!(cow_etype, 22, "and the cow by entity type id");
        // `#minecraft:cow_food` membership — vanilla's `Cow.isFood` reads the
        // datapack tag, so the test installs the tag row the pack carries.
        let previous_food = install_tag(
            item_tags(),
            "minecraft:cow_food",
            &["minecraft:wheat"],
        );
        let me = held_client(934_001, slot, wheat, 2);
        let cow = test_mob(934_002, cow_etype, DimId::Overworld);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(cow.clone());
        assert_eq!(ANIMAL_LOVE_TICKS, 600, "Animal.setInLove's 600 game ticks");
        let control = play_c2s_use_entity_interact(&me, cow.eid, slot);
        assert!(matches!(control, PlayPacketControl::Skip));
        assert_eq!(*lk(&cow.love), ANIMAL_LOVE_TICKS, "600 game ticks of love");
        assert_eq!(
            lk(&me.inv).get(&slot).map(|hand| hand.1),
            Some(1),
            "the feed consumes exactly one item"
        );
        // `canFallInLove` refuses the second feed, so neither the timer nor the
        // hand moves — the client's INTERACT_AT + INTERACT pair stays idempotent.
        play_c2s_use_entity_interact(&me, cow.eid, slot);
        assert_eq!(*lk(&cow.love), ANIMAL_LOVE_TICKS);
        assert_eq!(lk(&me.inv).get(&slot).map(|hand| hand.1), Some(1));
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != cow.eid);
        restore_tag(item_tags(), "minecraft:cow_food", previous_food);
    }

    /// `AgeableMob.getSpeedUpSecondsWhenFeeding(-age)` is
    /// `(int)((float)(age / 20) * 0.1F)` seconds, which `ageUp` turns into ticks:
    /// a fed baby closes a tenth of its remaining growth and never enters love.
    #[test]
    fn feeding_a_baby_advances_a_tenth_of_its_remaining_growth() {
        let _guard = world_guard();
        let slot = held_player_menu_slot(0);
        let wheat = name_to_item("wheat").unwrap();
        let previous_food = install_tag(
            item_tags(),
            "minecraft:cow_food",
            &["minecraft:wheat"],
        );
        let me = held_client(934_003, slot, wheat, 4);
        let calf = test_mob(934_004, name_to_etype("cow").unwrap(), DimId::Overworld);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(calf.clone());
        live_mob_ages()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(calf.eid, MOB_BABY_START_AGE);
        let speed_up = feeding_age_up_ticks(-MOB_BABY_START_AGE);
        assert_eq!(speed_up, 2_400, "120 seconds of a newborn's -24000 ticks");
        let control = play_c2s_use_entity_interact(&me, calf.eid, slot);
        assert!(matches!(control, PlayPacketControl::Skip));
        let age = live_mob_ages()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&calf.eid)
            .copied();
        assert_eq!(
            age,
            Some(MOB_BABY_START_AGE + speed_up),
            "a feed shaves one tenth of the remaining growth"
        );
        assert_eq!(*lk(&calf.love), 0, "a baby does not enter love");
        assert_eq!(
            lk(&me.inv).get(&slot).map(|hand| hand.1),
            Some(3),
            "one item per feed"
        );
        // The next feed shaves a tenth of what is left, so the age climbs toward
        // zero without reaching it.
        play_c2s_use_entity_interact(&me, calf.eid, slot);
        let next = live_mob_ages()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&calf.eid)
            .copied()
            .unwrap_or(0);
        assert!(
            next > MOB_BABY_START_AGE + speed_up && next < 0,
            "a second feed moves the remaining age toward 0, got {next}"
        );
        live_mob_ages()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&calf.eid);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != calf.eid);
        restore_tag(item_tags(), "minecraft:cow_food", previous_food);
    }

    /// Install a tag row in a legacy tag store, returning the row it replaced
    /// so the test can restore the process-wide store on the way out.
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

    /// `Hoglin.mobInteract` (`clh.b`): a `#minecraft:hoglin_food` feed enters
    /// the `Animal` love arm and then calls `setPersistenceRequired` (`fR`) —
    /// a fed hoglin never despawns. A stack the tag refuses is not consumed.
    #[test]
    fn feeding_a_hoglin_marks_it_persistent() {
        let _guard = world_guard();
        let slot = held_player_menu_slot(0);
        let fungus = name_to_item("crimson_fungus").unwrap();
        let wheat = name_to_item("wheat").unwrap();
        let previous = install_tag(
            item_tags(),
            "minecraft:hoglin_food",
            &["minecraft:crimson_fungus"],
        );
        let me = held_client(935_001, slot, wheat, 2);
        let hoglin = test_mob(935_002, name_to_etype("hoglin").unwrap(), DimId::Overworld);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(hoglin.clone());
        // `#hoglin_food` is crimson fungus only — wheat is refused.
        let control = play_c2s_use_entity_interact(&me, hoglin.eid, slot);
        assert!(
            matches!(control, PlayPacketControl::Handled),
            "non-food passes through to Mob.mobInteract"
        );
        assert_eq!(*lk(&hoglin.love), 0);
        assert_eq!(lk(&me.inv).get(&slot).map(|hand| hand.1), Some(2));
        lk(&me.inv).insert(slot, (fungus, 2, Vec::new()));
        let control = play_c2s_use_entity_interact(&me, hoglin.eid, slot);
        assert!(matches!(control, PlayPacketControl::Skip));
        assert_eq!(*lk(&hoglin.love), ANIMAL_LOVE_TICKS);
        assert_eq!(lk(&me.inv).get(&slot).map(|hand| hand.1), Some(1));
        assert!(
            mob_persistence_flags()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&hoglin.eid)
                .is_some_and(|flags| flags.persistence_required),
            "`setPersistenceRequired` after the feed"
        );
        update_mob_persistence_flags(hoglin.eid, |flags| flags.persistence_required = false);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != hoglin.eid);
        restore_tag(item_tags(), "minecraft:hoglin_food", previous);
    }

    /// `Strider.mobInteract`/`Sniffer.mobInteract`: the generic `Animal` feed
    /// arm reaches both species through their datapack food tags
    /// (`strider_food`/`sniffer_food`), and the consumed stack plays the
    /// species eat sound on top of love.
    #[test]
    fn feeding_a_strider_enters_the_animal_love_window() {
        let _guard = world_guard();
        let slot = held_player_menu_slot(0);
        let fungus = name_to_item("warped_fungus").unwrap();
        let previous = install_tag(
            item_tags(),
            "minecraft:strider_food",
            &["minecraft:warped_fungus"],
        );
        let me = held_client(935_011, slot, fungus, 2);
        let strider = test_mob(935_012, name_to_etype("strider").unwrap(), DimId::Nether);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(strider.clone());
        let control = play_c2s_use_entity_interact(&me, strider.eid, slot);
        assert!(matches!(control, PlayPacketControl::Skip));
        assert_eq!(*lk(&strider.love), ANIMAL_LOVE_TICKS);
        assert_eq!(lk(&me.inv).get(&slot).map(|hand| hand.1), Some(1));
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != strider.eid);
        restore_tag(item_tags(), "minecraft:strider_food", previous);
    }

    /// `Ocelot.mobInteract` (`cfs.b`): the `distanceToSqr < 9.0` check gates
    /// only the `nextInt(3)` trust roll — an untrusted ocelot fed from farther
    /// out still runs `Animal.mobInteract` (event 129's `cfe.b` call) and
    /// enters love.
    #[test]
    fn an_ocelot_only_rolls_for_trust_inside_three_blocks() {
        let _guard = world_guard();
        let slot = held_player_menu_slot(0);
        let cod = name_to_item("cod").unwrap();
        let previous = install_tag(
            item_tags(),
            "minecraft:ocelot_food",
            &["minecraft:cod"],
        );
        let me = held_client(935_021, slot, cod, 2);
        let ocelot = test_mob(935_022, name_to_etype("ocelot").unwrap(), DimId::Overworld);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(ocelot.clone());
        // The fixture player stands at (0, 70, 0), the mob at (0.5, 64, 0.5) —
        // `distanceToSqr` 36.5 > 9.0: no trust roll, but the `Animal` fall-
        // through still feeds.
        let control = play_c2s_use_entity_interact(&me, ocelot.eid, slot);
        assert!(matches!(control, PlayPacketControl::Skip));
        assert_eq!(lk(&me.inv).get(&slot).map(|hand| hand.1), Some(1));
        assert!(!live_ocelot_trusting(ocelot.eid), "no trust roll past 9.0");
        assert_eq!(*lk(&ocelot.love), ANIMAL_LOVE_TICKS);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != ocelot.eid);
        // Inside three blocks the ocelot arm consumes the stack for the trust
        // roll instead — it never enters love on that path.
        let near = test_mob(935_023, name_to_etype("ocelot").unwrap(), DimId::Overworld);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(near.clone());
        *lk(&me.pos) = (1.0, 65.0, 0.5, 0.0, 0.0, true);
        let control = play_c2s_use_entity_interact(&me, near.eid, slot);
        assert!(matches!(control, PlayPacketControl::Skip));
        assert!(
            lk(&me.inv).get(&slot).is_none(),
            "the second stack slot emptied"
        );
        assert_eq!(*lk(&near.love), 0, "the trust roll never enters love");
        ocelot_trusting_eids()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&near.eid);
        update_mob_persistence_flags(near.eid, |flags| flags.persistence_required = false);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != near.eid);
        restore_tag(item_tags(), "minecraft:ocelot_food", previous);
    }

    /// `Dolphin.mobInteract` (`cfm.b`): a `#minecraft:fishes` stack is consumed
    /// for `setGotFish(true)` plus `entity.dolphin.eat`; a non-fish stack is
    /// refused.
    #[test]
    fn feeding_a_dolphin_fish_sets_got_fish() {
        let _guard = world_guard();
        let slot = held_player_menu_slot(0);
        let cod = name_to_item("cod").unwrap();
        let previous = install_tag(item_tags(), "minecraft:fishes", &["minecraft:cod"]);
        let me = held_client(935_031, slot, cod, 2);
        let dolphin = test_mob(935_032, name_to_etype("dolphin").unwrap(), DimId::Overworld);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(dolphin.clone());
        let control = play_c2s_use_entity_interact(&me, dolphin.eid, slot);
        assert!(matches!(control, PlayPacketControl::Skip));
        assert_eq!(lk(&me.inv).get(&slot).map(|hand| hand.1), Some(1));
        assert!(
            dolphin_got_fish_eids()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&dolphin.eid),
            "`setGotFish(true)` after the feed"
        );
        // A dolphin never enters love — `Animal.mobInteract` is not inherited.
        assert_eq!(*lk(&dolphin.love), 0);
        dolphin_got_fish_eids()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&dolphin.eid);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != dolphin.eid);
        restore_tag(item_tags(), "minecraft:fishes", previous);
    }

    /// `Armadillo.mobInteract` (`cgn.b`): a brush on an adult runs
    /// `brushOffScute` — one `armadillo_scute` drop plus sixteen durability
    /// points on the brush. A baby refuses (`brushOffScute` checks `isBaby`)
    /// and the click falls through to `Mob.mobInteract`.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn brushing_an_adult_armadillo_drops_a_scute() {
        let _guard = world_guard();
        let slot = held_player_menu_slot(0);
        let brush = name_to_item("brush").unwrap();
        let scute = name_to_item("armadillo_scute").unwrap();
        let me = held_client(935_041, slot, brush, 1);
        let armadillo = test_mob(935_042, name_to_etype("armadillo").unwrap(), DimId::Overworld);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(armadillo.clone());
        let before = drop_eids();
        let control = play_c2s_use_entity_interact(&me, armadillo.eid, slot);
        assert!(matches!(control, PlayPacketControl::Skip));
        let scutes = new_drops_of_item(&before, scute);
        assert_eq!(scutes.len(), 1, "`brushOffScute` spawns exactly one scute");
        // `hurtAndBreak(16)`: a plain brush takes the full sixteen points.
        let damage = lk(&me.inv)
            .get(&slot)
            .and_then(|stack| comp_varint(&stack.2, COMP_DAMAGE))
            .unwrap_or(0);
        assert_eq!(damage, 16, "the brush wears sixteen points");
        drops()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|d| !scutes.contains(&d.eid));
        // A baby armadillo refuses the brush — nothing drops, nothing wears.
        let baby = test_mob(935_043, name_to_etype("armadillo").unwrap(), DimId::Overworld);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(baby.clone());
        live_mob_ages()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(baby.eid, MOB_BABY_START_AGE);
        let before = drop_eids();
        let control = play_c2s_use_entity_interact(&me, baby.eid, slot);
        assert!(matches!(control, PlayPacketControl::Handled));
        assert!(new_drops_of_item(&before, scute).is_empty());
        live_mob_ages()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&baby.eid);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != armadillo.eid && m.eid != baby.eid);
    }

    /// `Panda.mobInteract` (`cft.b`): fed while the `Animal` arm cannot consume
    /// (already in love), the panda sits, the eat counter starts at 1 and one
    /// item moves to its main hand — `Panda.handleEating` (`live_utility_mob_tick`)
    /// ticks it down.
    #[test]
    fn a_panda_in_love_still_takes_the_bamboo() {
        let _guard = world_guard();
        let slot = held_player_menu_slot(0);
        let bamboo = name_to_item("bamboo").unwrap();
        let previous = install_tag(item_tags(), "minecraft:panda_food", &["minecraft:bamboo"]);
        let me = held_client(935_051, slot, bamboo, 3);
        let panda = test_mob(935_052, name_to_etype("panda").unwrap(), DimId::Overworld);
        *lk(&panda.love) = ANIMAL_LOVE_TICKS;
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(panda.clone());
        let control = play_c2s_use_entity_interact(&me, panda.eid, slot);
        assert!(matches!(control, PlayPacketControl::Skip));
        assert_eq!(lk(&me.inv).get(&slot).map(|hand| hand.1), Some(2));
        let (sitting, eating) = {
            let states = live_native_utility_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match states.get(&panda.eid) {
                Some(NativeUtilityState::Panda(panda)) => (panda.sitting(), panda.eat_counter),
                other => panic!("expected a Panda utility state, got {other:?}"),
            }
        };
        assert!(sitting, "the panda sits to eat");
        assert_eq!(eating, 1, "the eat counter starts at 1");
        let hand = mob_equipment()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&panda.eid)
            .map(|eq| eq.get(EquipmentSlot::MainHand).clone());
        assert_eq!(
            hand,
            Some((bamboo, 1, Vec::new())),
            "one bamboo moves to the panda's main hand"
        );
        mob_equipment()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&panda.eid);
        live_native_utility_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&panda.eid);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != panda.eid);
        restore_tag(item_tags(), "minecraft:panda_food", previous);
    }

    /// `SkeletonHorse`/`ZombieHorse.mobInteract` (`cho.b`/`chs.b`): while
    /// `!isTamed` the interaction is a vanilla `FAIL` — the player neither
    /// mounts nor feeds. The live gate sits in `try_mount_vehicle`.
    #[test]
    fn an_untamed_skeleton_horse_refuses_the_ride() {
        let _guard = world_guard();
        let me = held_client(935_061, held_player_menu_slot(0), 0, 0);
        let horse = test_mob(
            935_062,
            name_to_etype("skeleton_horse").unwrap(),
            DimId::Overworld,
        );
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(horse.clone());
        assert!(
            !try_mount_vehicle(&me, horse.eid, held_player_menu_slot(0)),
            "an untamed skeleton horse refuses the mount"
        );
        // `isTamed` — a tamed skeleton horse mounts like a plain horse.
        live_native_utility_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                horse.eid,
                NativeUtilityState::Equine(EquineState {
                    tamed: true,
                    ..EquineState::new(EquineKind::Horse)
                }),
            );
        assert!(
            try_mount_vehicle(&me, horse.eid, held_player_menu_slot(0)),
            "a tamed skeleton horse carries the rider"
        );
        let mut live = mounts().lock().unwrap_or_else(|e| e.into_inner());
        live.registry.dismount(me.eid);
        live.registry.kinds.remove(&horse.eid);
        live.registry.positions.remove(&horse.eid);
        live.registry.positions.remove(&me.eid);
        drop(live);
        live_native_utility_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&horse.eid);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != horse.eid);
    }

    #[test]
    fn player_hitbox_height_matches_vanilla_1_21_1_postures() {
        assert_eq!(player_hitbox_height_for_pose(false, false, false, true, true), 1.8);
        assert_eq!(player_hitbox_height_for_pose(true, false, false, true, true), 1.5);
        assert_eq!(player_hitbox_height_for_pose(false, true, false, true, true), 0.6);
        assert_eq!(player_hitbox_height_for_pose(false, false, true, true, true), 0.6);
        // Forced crouch under a 1.5-block ceiling and forced crawl under a 1-block ceiling.
        assert_eq!(player_hitbox_height_for_pose(false, false, false, false, true), 1.5);
        assert_eq!(player_hitbox_height_for_pose(false, false, false, false, false), 0.6);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn w55_creeper_flint_ignite_does_not_self_deadlock_on_client_dim() {
        let _guard = world_guard();
        let flint = name_to_item("minecraft:flint_and_steel").expect("flint_and_steel item");
        let slot = held_player_menu_slot(0);
        let me = held_client(955_001, slot, flint, 1);
        let creeper = test_mob(
            955_002,
            name_to_etype("minecraft:creeper").expect("creeper etype"),
            DimId::Overworld,
        );
        me.seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(creeper.eid);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(me.clone());
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(creeper.clone());

        // Must complete without self-deadlocking `me.dim` inside `play_world_sound`.
        assert!(creeper_flint_ignite_interact(&me, creeper.eid, slot));
        assert!(is_creeper_ignited(creeper.eid));

        forget_mob_meta(creeper.eid);
        mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.eid != creeper.eid);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|c| c.eid != me.eid);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn w55_summon_horse_tame_nbt_marks_equine_tamed() {
        let _guard = world_guard();
        let horse = test_mob(
            955_010,
            name_to_etype("minecraft:horse").expect("horse etype"),
            DimId::Overworld,
        );
        let mut fields = std::collections::BTreeMap::new();
        fields.insert(crate::nbt::NbtString::text("Tame"), ExecTag::Byte(1));
        summon_apply_mob_nbt(&horse, &ExecTag::Compound(fields));
        assert!(live_equine_tamed(horse.eid));

        live_native_utility_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&horse.eid);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn w55_powder_snow_bucket_placement_returns_empty_bucket_in_survival() {
        let _guard = world_guard();
        let reg = crate::block_registry::breg().expect("vanilla block registry");
        let ps_bucket = name_to_item("minecraft:powder_snow_bucket").expect("powder_snow_bucket");
        let empty_bucket = name_to_item("minecraft:bucket").expect("bucket");
        let slot = held_player_menu_slot(0);
        let me = held_client(955_020, slot, ps_bucket, 1);
        *me.gm.lock().unwrap_or_else(|e| e.into_inner()) = 0;
        *me.pos.lock().unwrap_or_else(|e| e.into_inner()) = (955.5, 64.0, 955.5, 0.0, 0.0, true);
        let stone = reg.state_of("minecraft:stone", None);
        let air = reg.state_of("minecraft:air", None);
        set_block_dim(DimId::Overworld, 955, 63, 953, stone);
        set_block_dim(DimId::Overworld, 955, 64, 953, air);

        let placed = try_live_block_placement(
            &me,
            (DimId::Overworld, 955, 63, 953),
            1,
            (0.5, 1.0, 0.5),
            0,
            ps_bucket,
            stone,
        );
        assert!(placed, "powder_snow_bucket must place powder_snow");
        assert_eq!(
            reg.name_of(block_at_dim(DimId::Overworld, 955, 64, 953)),
            "minecraft:powder_snow"
        );
        let held_after = me
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&slot)
            .cloned();
        assert_eq!(
            held_after,
            Some((empty_bucket, 1, Vec::new())),
            "survival placement must replace powder_snow_bucket with empty minecraft:bucket"
        );
        set_block_dim(DimId::Overworld, 955, 64, 953, air);
        set_block_dim(DimId::Overworld, 955, 63, 953, air);
    }
}
