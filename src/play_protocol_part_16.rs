// SPDX-License-Identifier: LGPL-3.0-or-later

/// `useItemOn`/`useWithoutItem` handlers for the block families whose vanilla
/// click is a state flip, a harvest, a prime, or a teleport — dispatched by
/// the registry block name so no numeric state-id range is ever consulted.
/// Each arm mirrors the pinned 1.21.1 `Block.use*` bytecode (jar sha1
/// a8ae1f986e20…, mappings `server.txt`); returns true when the click was
/// consumed (SUCCESS/CONSUME/sidedSuccess), false when vanilla answers PASS
/// or SKIP_DEFAULT_BLOCK_INTERACTION and the placement/item path must run.
fn try_use_block_family(
    me: &Arc<Client>,
    dim: DimId,
    (x, y, z): BlockPos,
    clicked: u32,
    held_slot: i16,
    face: usize,
) -> bool {
    let Some(reg) = breg() else {
        return false;
    };
    let name = reg.name_of(clicked);
    let held_item = me
        .inv
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&held_player_menu_slot(held_slot))
        .map(|stack| stack.0)
        .unwrap_or(0);
    let held_name = item_to_name(held_item);
    let gm = *me.gm.lock().unwrap_or_else(|e| e.into_inner());
    let creative = gm == 1;
    let may_build = gm == 0 || gm == 1;
    let cx = f64::from(x) + 0.5;
    let cy = f64::from(y) + 0.5;
    let cz = f64::from(z) + 0.5;
    let powered = |st: u32| reg.get_prop(st, "powered").as_deref() == Some("true");
    // `LeverBlock.useWithoutItem`: flip `powered` and click; the signal update
    // itself belongs to the redstone lane.
    if name == "minecraft:lever" {
        let was_powered = powered(clicked);
        let next = reg.with_prop(clicked, "powered", if was_powered { "false" } else { "true" });
        if next != clicked && set_block_if_dim(dim, x, y, z, next, Some(clicked)) {
            note_block_update_dim(dim, x, y, z, next);
        }
        // `LeverBlock.useWithoutItem` -> `gameEvent(powered ? BLOCK_ACTIVATE :
        // BLOCK_DEACTIVATE, pos, player)`.
        emit_game_event(
            dim,
            if was_powered {
                "block_deactivate"
            } else {
                "block_activate"
            },
            x,
            y,
            z,
        );
        play_world_sound(dim, "block.lever.click", SOUND_SOURCE_BLOCKS, cx, cy, cz, 0.5, 0.5);
        return true;
    }
    // `ButtonBlock.useWithoutItem`: an already-powered button CONSUMEs; a free
    // one presses (`powered=true`), clicks its `BlockSetType` sound, and
    // schedules the `ticksToStayPressed` release through the block-tick queue.
    // `Blocks` builds wood-type buttons with 30 ticks (`dga.a(dtr)`) and the
    // stone button with 20 (`dga.b()`); every other `*_button` shares the 30.
    if name.ends_with("_button") {
        if powered(clicked) {
            return true;
        }
        let next = reg.with_prop(clicked, "powered", "true");
        if next != clicked && set_block_if_dim(dim, x, y, z, next, Some(clicked)) {
            note_block_update_dim(dim, x, y, z, next);
        }
        // `ButtonBlock.useWithoutItem` -> `gameEvent(BLOCK_ACTIVATE, pos,
        // player)`; the `ticksToStayPressed` release is the matching
        // BLOCK_DEACTIVATE, emitted from the button-tick owner.
        emit_game_event(dim, "block_activate", x, y, z);
        // `ButtonBlock.playSound`: reads `BlockSetType.buttonClickOn()` from
        // the pinned block-behaviour facts rather than a hardcoded wood table.
        if let Some(click) = block_behaviour_facts()
            .and_then(|facts| facts.block(name))
            .and_then(|fact| fact.open_sound)
        {
            play_world_sound(dim, click, SOUND_SOURCE_BLOCKS, cx, cy, cz, 1.0, 1.0);
        }
        schedule_button_release(dim, x, y, z, next, if name == "minecraft:stone_button" { 20 } else { 30 });
        return true;
    }
    // `DaylightDetectorBlock.useWithoutItem`: `mayBuild` gate, then cycle
    // `inverted` (client answers SUCCESS before touching the state).
    if name == "minecraft:daylight_detector" {
        if me.is_spectator() {
            return false;
        }
        let inverted = reg.get_prop(clicked, "inverted").as_deref() == Some("true");
        let next = reg.with_prop(clicked, "inverted", if inverted { "false" } else { "true" });
        if next != clicked && set_block_if_dim(dim, x, y, z, next, Some(clicked)) {
            note_block_update_dim(dim, x, y, z, block_at_dim(dim, x, y, z));
        }
        play_world_sound(dim, "block.daylight_detector.toggle", SOUND_SOURCE_BLOCKS, cx, cy, cz, 1.0, 1.0);
        return true;
    }
    // `ComparatorBlock.useWithoutItem`: `mayBuild` gate (Survival & Creative),
    // cycling `mode` (compare <-> subtract) with the click pitch flipped on subtract.
    if name == "minecraft:comparator" {
        if !may_build {
            return false;
        }
        let mode = reg.get_prop(clicked, "mode").unwrap_or_default();
        let next_mode = if mode == "subtract" { "compare" } else { "subtract" };
        let next = reg.with_prop(clicked, "mode", next_mode);
        if next != clicked && set_block_if_dim(dim, x, y, z, next, Some(clicked)) {
            note_block_update_dim(dim, x, y, z, block_at_dim(dim, x, y, z));
        }
        play_world_sound(
            dim,
            "block.comparator.click",
            SOUND_SOURCE_BLOCKS,
            cx,
            cy,
            cz,
            0.3,
            if next_mode == "subtract" { 0.55 } else { 0.5 },
        );
        return true;
    }
    // `RepeaterBlock.useWithoutItem`: `mayBuild` gate (Survival & Creative),
    // cycling `delay` 1->4->1.
    if name == "minecraft:repeater" {
        if !may_build {
            return false;
        }
        let delay = reg.get_prop(clicked, "delay").unwrap_or_default();
        let delay: u8 = delay.parse().unwrap_or(1);
        let next = reg.with_prop(clicked, "delay", &((delay % 4) + 1).to_string());
        if next != clicked && set_block_if_dim(dim, x, y, z, next, Some(clicked)) {
            note_block_update_dim(dim, x, y, z, next);
        }
        return true;
    }
    // `LightBlock.useWithoutItem`: `player.canUseGameMasterBlocks()` cycles
    // `level` 15->0->1..., and that gate is `hasPermissions(2) && isCreative()`
    // — not the permission half alone, so a survival operator PASSes here.
    if name == "minecraft:light" {
        if !sender_gamemaster_permitted(me) {
            return false;
        }
        let level = reg.get_prop(clicked, "level").unwrap_or_default();
        let level: u8 = level.parse().unwrap_or(0);
        let next = reg.with_prop(clicked, "level", &((level + 1) % 16).to_string());
        if next != clicked && set_block_if_dim(dim, x, y, z, next, Some(clicked)) {
            note_block_update_dim(dim, x, y, z, next);
        }
        return true;
    }
    // `FenceGateBlock.useWithoutItem`: toggles `open`; when opening from
    // behind, swings `facing` to match `player.getDirection()`.
    if name.ends_with("_fence_gate") {
        let is_open = reg.get_prop(clicked, "open").as_deref() == Some("true");
        let facing = reg.get_prop(clicked, "facing").unwrap_or_default();
        let mut next = clicked;
        if is_open {
            next = reg.with_prop(next, "open", "false");
        } else {
            let player_dir = player_facing_name(me);
            let player_opposite = match player_dir {
                "north" => "south",
                "south" => "north",
                "east" => "west",
                "west" => "east",
                _ => "",
            };
            if facing == player_opposite {
                next = reg.with_prop(next, "facing", player_dir);
            }
            next = reg.with_prop(next, "open", "true");
        }
        let now_open = reg.get_prop(next, "open").as_deref() == Some("true");
        if next != clicked && set_block_if_dim(dim, x, y, z, next, Some(clicked)) {
            note_block_update_dim(dim, x, y, z, next);
        }
        // `FenceGateBlock.useWithoutItem` -> `gameEvent(open ? BLOCK_OPEN :
        // BLOCK_CLOSE, pos, player)`.
        emit_game_event(
            dim,
            if now_open { "block_open" } else { "block_close" },
            x,
            y,
            z,
        );
        play_world_sound(
            dim,
            if now_open { "block.fence_gate.open" } else { "block.fence_gate.close" },
            SOUND_SOURCE_BLOCKS,
            cx,
            cy,
            cz,
            1.0,
            0.9 + use_random(dim, x, y, z, 0xF3_11) as f32 / u64::MAX as f32 * 0.1,
        );
        return true;
    }
    // `SweetBerryBushBlock`: `useItemOn` lets bone meal through on immature
    // bushes (SKIP_DEFAULT -> the bonemeal path owns growth); `useWithoutItem`
    // picks 1+nextInt(2) berries (+1 at age 3) and drops the bush to age 1.
    if name == "minecraft:sweet_berry_bush" {
        let age = reg
            .get_prop(clicked, "age")
            .and_then(|v| v.parse::<u8>().ok())
            .unwrap_or(0);
        if held_name == Some("bone_meal") && age != 3 {
            return false;
        }
        if age <= 1 {
            return false;
        }
        if let Some(berries) = name_to_item("sweet_berries") {
            let count = (1 + (use_random(dim, x, y, z, 0x5EED) % 2) + u64::from(age == 3)) as u8;
            drop_live_stack_dim(dim, (cx, cy, cz), (berries, count, Vec::new()));
        }
        play_world_sound(
            dim,
            "block.sweet_berry_bush.pick_berries",
            SOUND_SOURCE_BLOCKS,
            cx,
            cy,
            cz,
            1.0,
            0.8 + (use_random(dim, x, y, z, 0xBEE7) % 1000) as f32 / 1000.0 * 0.4,
        );
        let next = reg.with_prop(clicked, "age", "1");
        if next != clicked && set_block_if_dim(dim, x, y, z, next, Some(clicked)) {
            note_block_update_dim(dim, x, y, z, next);
        }
        return true;
    }
    // `BeehiveBlock.useItemOn`: at `honey_level >= 5`, `shears` drops 3
    // honeycomb, resets `honey_level=0`, and damages shears; `glass_bottle`
    // fills into `honey_bottle` and resets `honey_level=0`.
    if name == "minecraft:beehive" || name == "minecraft:bee_nest" {
        let honey_level = reg
            .get_prop(clicked, "honey_level")
            .and_then(|v| v.parse::<u8>().ok())
            .unwrap_or(0);
        if honey_level >= 5 {
            if held_name == Some("shears") {
                {
                    let mut store = lock_world_block_entities();
                    if let Some(VanillaBlockEntity::Beehive(hive)) =
                        store.get_mut(&(dim, x, y, z))
                    {
                        hive.honey_level = hive.honey_level.max(honey_level);
                    }
                }
                let _ = interact_world_block_entity(dim, (x, y, z), Some("shears"), None);
                let next = reg.with_prop(clicked, "honey_level", "0");
                if next != clicked && set_block_if_dim(dim, x, y, z, next, Some(clicked)) {
                    note_block_update_dim(dim, x, y, z, next);
                }
                play_world_sound(
                    dim,
                    "block.beehive.shear",
                    SOUND_SOURCE_BLOCKS,
                    cx,
                    cy,
                    cz,
                    1.0,
                    1.0,
                );
                if let Some(honeycomb) = name_to_item("honeycomb") {
                    drop_live_stack_dim(dim, (cx, cy, cz), (honeycomb, 3, Vec::new()));
                }
                if !creative {
                    let slot = held_player_menu_slot(held_slot);
                    damage_inv_slot(me, slot);
                    inventory_slot_resync(me, slot);
                }
                return true;
            }
            if held_name == Some("glass_bottle") {
                {
                    let mut store = lock_world_block_entities();
                    if let Some(VanillaBlockEntity::Beehive(hive)) =
                        store.get_mut(&(dim, x, y, z))
                    {
                        hive.honey_level = hive.honey_level.max(honey_level);
                    }
                }
                let _ = interact_world_block_entity(dim, (x, y, z), Some("glass_bottle"), None);
                let next = reg.with_prop(clicked, "honey_level", "0");
                if next != clicked && set_block_if_dim(dim, x, y, z, next, Some(clicked)) {
                    note_block_update_dim(dim, x, y, z, next);
                }
                play_world_sound(
                    dim,
                    "item.bottle.fill",
                    SOUND_SOURCE_BLOCKS,
                    cx,
                    cy,
                    cz,
                    1.0,
                    1.0,
                );
                if !creative {
                    if let Some(honey_bottle) = name_to_item("honey_bottle") {
                        let slot = held_player_menu_slot(held_slot);
                        let mut overflow: Option<Stack> = None;
                        {
                            let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
                            let cur = inv.get(&slot).cloned().unwrap_or_default();
                            if cur.1 <= 1 {
                                inv.insert(slot, (honey_bottle, 1, Vec::new()));
                            } else {
                                inv.insert(slot, (cur.0, cur.1 - 1, cur.2));
                                let mut filled = (honey_bottle, 1, Vec::new());
                                pickup_into_inventory(&mut inv, slot, false, &mut filled);
                                if filled.1 > 0 {
                                    overflow = Some(filled);
                                }
                            }
                        }
                        if let Some(rest) = overflow {
                            give_stack_or_drop(me, rest);
                        }
                        inventory_slot_resync(me, slot);
                    }
                }
                return true;
            }
        }
    }
    // `PumpkinBlock.useItemOn`: shears carve the pumpkin into
    // `carved_pumpkin[facing]` and kick out 4 pumpkin seeds. A top/bottom hit
    // faces the player instead of the clicked face.
    if name == "minecraft:pumpkin" && held_name == Some("shears") {
        let facing_name = match face {
            2 => "north",
            3 => "south",
            4 => "west",
            5 => "east",
            _ => {
                let dir = player_facing_name(me);
                match dir {
                    "north" => "south",
                    "south" => "north",
                    "east" => "west",
                    "west" => "east",
                    _ => dir,
                }
            }
        };
        let carved_base = reg.state_of("minecraft:carved_pumpkin", None);
        let carved = if carved_base != 0 {
            reg.with_prop(carved_base, "facing", facing_name)
        } else {
            0
        };
        play_world_sound(dim, "block.pumpkin.carve", SOUND_SOURCE_BLOCKS, cx, cy, cz, 1.0, 1.0);
        if carved != 0 && set_block_if_dim(dim, x, y, z, carved, Some(clicked)) {
            note_block_update_dim(dim, x, y, z, carved);
        }
        if let Some(seeds) = name_to_item("pumpkin_seeds") {
            let sy = f64::from(y) + 0.1;
            let (sx, sz) = match facing_name {
                "north" => (cx, cz - 0.65),
                "south" => (cx, cz + 0.65),
                "west" => (cx - 0.65, cz),
                "east" => (cx + 0.65, cz),
                _ => (cx, cz),
            };
            drop_spawn_in_dim(
                dim,
                DropSpawn {
                    x: sx,
                    y: sy,
                    z: sz,
                    item: seeds,
                    cnt: 4,
                    comps: Vec::new(),
                    age: 0,
                    target: None,
                    thrower: None,
                },
            );
        }
        // `ItemStack.hurtAndBreak(1, ...)`: durability, not consumption —
        // creative's instabuild skips the damage entirely.
        if !creative {
            let slot = held_player_menu_slot(held_slot);
            damage_inv_slot(me, slot);
            inventory_slot_resync(me, slot);
        }
        return true;
    }
    // `TntBlock.useItemOn`: flint and steel or a fire charge primes the block —
    // `TntBlock.prime` spawns the `PrimedTnt` entity server-side, the block
    // becomes air, and the held item is damaged (steel) or consumed (charge).
    if name == "minecraft:tnt" && matches!(held_name, Some("flint_and_steel") | Some("fire_charge")) {
        if !can_player_modify_block(dim, x, z, &me.name, client_permission_level(me)) {
            return true;
        }
        set_block_dim(dim, x, y, z, 0);
        note_block_update_dim(dim, x, y, z, 0);
        let eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
        primed().lock().unwrap_or_else(|e| e.into_inner()).push(Primed {
            eid,
            x: cx,
            y: f64::from(y) + 0.5,
            z: cz,
            left: server_ticks(TNT_FUSE_GT) as i32,
        });
        play_world_sound(dim, "entity.tnt.primed", SOUND_SOURCE_BLOCKS, cx, cy, cz, 1.0, 1.0);
        // `TntBlock.prime` -> `gameEvent(GameEvent.PRIME_FUSE, pos)`.
        emit_game_event(dim, "prime_fuse", x, y, z);
        if held_name == Some("fire_charge") {
            consume_one_held_item(me, held_slot);
        } else if !creative {
            let slot = held_player_menu_slot(held_slot);
            damage_inv_slot(me, slot);
            inventory_slot_resync(me, slot);
        }
        return true;
    }
    // `RedStoneOreBlock.useItemOn`: any non-BlockItem activates the ore (lit
    // state + particles); a held BlockItem that can place returns
    // SKIP_DEFAULT so the placement path claims the click.
    if matches!(
        name,
        "minecraft:redstone_ore" | "minecraft:deepslate_redstone_ore" | "minecraft:lit_redstone_ore"
    ) {
        let block_item = held_item != 0
            && held_name.is_some_and(|item| name_to_state(item).is_some());
        if block_item {
            return false;
        }
        if reg.get_prop(clicked, "lit").as_deref() != Some("true") {
            let lit = reg.with_prop(clicked, "lit", "true");
            if lit != clicked && set_block_if_dim(dim, x, y, z, lit, Some(clicked)) {
                note_block_update_dim(dim, x, y, z, lit);
            }
        }
        return true;
    }
    // `CandleBlock.useItemOn` / `CandleCakeBlock.useItemOn`: empty hand + lit
    // extinguishes the candle for players who may build (survival or creative).
    let candle_like = name.ends_with("candle") || name.ends_with("candle_cake");
    if candle_like
        && held_item == 0
        && (!name.ends_with("candle_cake") || face == 1)
        && reg.get_prop(clicked, "lit").as_deref() == Some("true")
    {
        let next = reg.with_prop(clicked, "lit", "false");
        if next != clicked && set_block_if_dim(dim, x, y, z, next, Some(clicked)) {
            note_block_update_dim(dim, x, y, z, next);
        }
        return true;
    }
    // `CaveVinesBlock`/`CaveVinesPlantBlock.useWithoutItem` ->
    // `CaveVines.use`: a vine carrying `berries` drops glow berries and clears
    // the prop.
    if name == "minecraft:cave_vines" || name == "minecraft:cave_vines_plant" {
        if reg.get_prop(clicked, "berries").as_deref() != Some("true") {
            return false;
        }
        if let Some(berries) = name_to_item("glow_berries") {
            drop_live_stack_dim(dim, (cx, cy, cz), (berries, 1, Vec::new()));
        }
        play_world_sound(dim, "block.cave_vines.pick_berries", SOUND_SOURCE_BLOCKS, cx, cy, cz, 1.0, 1.0);
        let next = reg.with_prop(clicked, "berries", "false");
        if next != clicked && set_block_if_dim(dim, x, y, z, next, Some(clicked)) {
            note_block_update_dim(dim, x, y, z, next);
        }
        return true;
    }
    // `MovingPistonBlock.useWithoutItem`: a leftover moving-piston cell is
    // removed outright only while its `PistonMovingBlockEntity` is already
    // gone (`level.getBlockEntity(pos) == null`); a live flight record keeps
    // the cell — vanilla returns PASS and the click falls through.
    if name == "minecraft:moving_piston" && !moving_piston_be_present(dim, RsPos(x, y, z)) {
        set_block_dim(dim, x, y, z, 0);
        note_block_update_dim(dim, x, y, z, 0);
        return true;
    }
    // `DragonEggBlock.useWithoutItem`: teleport the egg to a random air cell
    // within ±15 x/z and ±7 y of the click, inside the world border; the scan
    // gives up after 1000 tries exactly like `DragonEggBlock.teleport`.
    if name == "minecraft:dragon_egg" {
        for attempt in 0..1000u64 {
            let rx = (use_random(dim, x, y, z, 0xD161 ^ attempt) % 31) as i32 - 15;
            let ry = (use_random(dim, x, y, z, 0xE66 ^ (attempt.wrapping_mul(0x9E37))) % 15) as i32 - 7;
            let rz = (use_random(dim, x, y, z, 0x691 ^ (attempt.wrapping_mul(0x517C))) % 31) as i32 - 15;
            let (tx, ty, tz) = (x + rx, y + ry, z + rz);
            if !(MIN_Y..MIN_Y + 384).contains(&ty) || block_at_dim(dim, tx, ty, tz) != 0 {
                continue;
            }
            set_block_dim(dim, tx, ty, tz, clicked);
            note_block_update_dim(dim, tx, ty, tz, clicked);
            set_block_dim(dim, x, y, z, 0);
            note_block_update_dim(dim, x, y, z, 0);
            play_world_sound(dim, "block.dragon_egg.teleport", SOUND_SOURCE_BLOCKS, cx, cy, cz, 1.0, 1.0);
            break;
        }
        return true;
    }
    // `RedStoneWireBlock.useWithoutItem`: `mayBuild` gate; an isolated wire
    // toggles between dot (all four sides `none`) and cross (all four `side`)
    // and notifies neighbors. Any partially connected wire returns PASS.
    if name == "minecraft:redstone_wire" {
        if !may_build {
            return false;
        }
        let sides = ["north", "south", "east", "west"];
        let is_dot = sides
            .iter()
            .all(|side| reg.get_prop(clicked, side).as_deref() == Some("none"));
        let is_cross = sides
            .iter()
            .all(|side| reg.get_prop(clicked, side).as_deref() == Some("side"));
        if !is_dot && !is_cross {
            return false;
        }
        let target_mode = if is_dot { "side" } else { "none" };
        let mut next = clicked;
        for side in sides {
            next = reg.with_prop(next, side, target_mode);
        }
        if next != clicked && set_block_if_dim(dim, x, y, z, next, Some(clicked)) {
            note_block_update_dim(dim, x, y, z, next);
        }
        return true;
    }
    // `JigsawBlock.useWithoutItem` / `StructureBlock.useWithoutItem`:
    // `player.canUseGameMasterBlocks()` requires Creative mode and OP level 2+.
    // Returning `true` acknowledges the client-side editor screen (saved via
    // `set_jigsaw_block` / `jigsaw_generate` / `set_structure_block`); non-OP
    // or non-creative clicks return PASS.
    if name == "minecraft:jigsaw" || name == "minecraft:structure_block" {
        return creative && client_permission_level(me) >= 2;
    }
    // `FletchingTableBlock.useWithoutItem`: explicitly overrides
    // `CraftingTableBlock` to return `InteractionResult.PASS` (no UI).
    if name == "minecraft:fletching_table" {
        return false;
    }
    // `BeehiveBlock.useItemOn`: shears or a glass bottle at honey level 5 run
    // the harvest inside `interact_world_block_entity_for` (honeycomb drops,
    // honey-level reset, and the non-sedated bee anger `CampfireBlock.
    // isSmokeyPos` gates).
    if name == "minecraft:beehive" || name == "minecraft:bee_nest" {
        let actor = (held_item != 0)
            .then(|| held_name.map(|item| format!("minecraft:{item}")))
            .flatten();
        if interact_world_block_entity(dim, (x, y, z), actor.as_deref(), None).is_some() {
            return true;
        }
    }
    false
}

/// `FlowerPotBlock.POTTED_BY_CONTENT` read through the registry. Vanilla builds
/// that map from `Blocks.registerFlowerPotPlant(content, potted, ...)`, where
/// `potted` is spelled `potted_<content stem>` — with the two azalea bushes the
/// only `potted_<stem>_bush` entries. Probing the blockstates the jar ships
/// keeps the table from drifting away from the registry; a plant the registry
/// has no potted form for simply does not pot.
fn potted_state_for_item(reg: &crate::block_registry::BReg, item: i64) -> Option<u32> {
    let stem = item_to_name(item)?;
    for candidate in [
        format!("minecraft:potted_{stem}"),
        format!("minecraft:potted_{stem}_bush"),
    ] {
        let state = reg.state_of(&candidate, None);
        if state != 0 && reg.name_of(state) == candidate.as_str() {
            return Some(state);
        }
    }
    None
}

/// The inverse of [`potted_state_for_item`]: the plant item a `potted_*` block
/// holds. `POTTED_BY_CONTENT` is not injective by name alone (`potted_azalea_bush`
/// holds `azalea`), so each candidate is round-tripped through the forward probe
/// before it is accepted.
fn unpotted_plant_item(reg: &crate::block_registry::BReg, state: u32) -> Option<i64> {
    let name = reg.name_of(state);
    let stem = name.strip_prefix("minecraft:potted_")?;
    let base = stem.strip_suffix("_bush").unwrap_or(stem);
    [stem, base].into_iter().find_map(|candidate| {
        let item = name_to_item(candidate)?;
        (potted_state_for_item(reg, item) == Some(state)).then_some(item)
    })
}

/// `FlowerPotBlock.useItemOn` followed by `useWithoutItem`, in the order
/// `ServerPlayerGameMode.useItemOn` runs them (`PASS_TO_DEFAULT_BLOCK_INTERACTION`
/// falls through to the empty-hand handler). Returns true when the click was
/// consumed:
///   * an empty pot takes the held plant and becomes its `potted_*` block;
///   * an occupied pot hands its plant back and reverts to `Blocks.FLOWER_POT`,
///     unless the held item is itself pottable — vanilla answers that with
///     `CONSUME` and leaves the pot alone;
///   * anything else is left to the caller's placement path.
fn try_use_flower_pot(
    me: &Arc<Client>,
    dim: DimId,
    (x, y, z): BlockPos,
    state: u32,
    held_slot: i16,
    held_item: i64,
) -> bool {
    let Some(reg) = breg() else {
        return false;
    };
    let name = reg.name_of(state);
    let pottable = potted_state_for_item(reg, held_item);
    if name == "minecraft:flower_pot" {
        let Some(potted) = pottable else {
            return false;
        };
        if !can_player_modify_block(dim, x, z, &me.name, client_permission_level(me)) {
            return true;
        }
        if !set_block_if_dim(dim, x, y, z, potted, Some(state)) {
            return true;
        }
        note_block_update_dim(dim, x, y, z, potted);
        consume_one_held_item(me, held_slot);
        return true;
    }
    if !name.starts_with("minecraft:potted_") {
        return false;
    }
    // `useItemOn` already answered a pottable item with `CONSUME`; the pot keeps
    // what it holds.
    if pottable.is_some() {
        return true;
    }
    let Some(plant) = unpotted_plant_item(reg, state) else {
        return false;
    };
    if !can_player_modify_block(dim, x, z, &me.name, client_permission_level(me)) {
        return true;
    }
    let empty = reg.state_of("minecraft:flower_pot", None);
    if !set_block_if_dim(dim, x, y, z, empty, Some(state)) {
        return true;
    }
    note_block_update_dim(dim, x, y, z, empty);
    // `if (!player.addItem(stack)) player.drop(stack, false)`: the plant goes to
    // the inventory and only reaches the ground when it does not fit, in the
    // player's own dimension.
    player_give_or_drop_dim(me, (plant, 1, Vec::new()));
    true
}

/// `BellBlock.isProperHit`: only a side hit below the bell's lip rings it, and
/// the attachment decides which horizontal axis counts. `y_offset` is the hit
/// point's height inside the clicked cell (`BlockHitResult.getLocation().y - pos.getY()`).
fn bell_hit_is_proper(state: u32, face: usize, y_offset: f64) -> bool {
    let Some(reg) = breg() else {
        return false;
    };
    // `Direction.Axis.Y`: DOWN and UP are 3D data values 0 and 1. The `0.8124F`
    // lip is widened from the float constant the jar compiles to.
    if face < 2 || y_offset > f64::from(0.8124_f32) {
        return false;
    }
    let Some(facing) = reg
        .get_prop(state, "facing")
        .and_then(|value| facing_3d_index(&value))
    else {
        return false;
    };
    // NORTH/SOUTH are the Z axis and WEST/EAST the X axis, so the pair index is
    // the 3D data value halved.
    let axis = |index: usize| index / 2;
    match reg.get_prop(state, "attachment").unwrap_or_default().as_str() {
        "floor" => axis(facing) == axis(face),
        "single_wall" | "double_wall" => axis(facing) != axis(face),
        "ceiling" => true,
        _ => false,
    }
}

/// `BellBlock.useWithoutItem` -> `onHit(..., true)` -> `attemptToRing`: the ring
/// is a block event (`id` 1, `param` = the hit direction's 3D data value), the
/// `block.bell.use` sound at 2.0/1.0 on `SoundSource.BLOCKS`, and the raider
/// highlight. Returns true when the click was consumed.
fn try_ring_bell(
    dim: DimId,
    pos: BlockPos,
    state: u32,
    face: usize,
    y_offset: f64,
) -> bool {
    if breg().is_none_or(|reg| reg.name_of(state) != "minecraft:bell") {
        return false;
    }
    if !bell_hit_is_proper(state, face, y_offset) {
        return false;
    }
    let (x, y, z) = pos;
    // `Level.blockEvent` is per-level, so the event never reaches another
    // dimension.
    broadcast_block_event_dim(&client_snapshot(), dim, pos, 1, face as u8);
    play_world_sound(
        dim,
        "block.bell.use",
        SOUND_SOURCE_BLOCKS,
        f64::from(x) + 0.5,
        f64::from(y) + 0.5,
        f64::from(z) + 0.5,
        2.0,
        1.0,
    );
    // `BellBlockEntity.applyGlow` selects raiders around the bell and stamps the
    // heard-bell memory the raid lane already mirrors as a 60-tick glow.
    bell_ring_dim(dim, pos);
    live_apply_bell_glowing(dim, pos, TICK.load(Ordering::Relaxed));
    true
}

fn try_open_storage(me: &Client, (dim, x, y, z): DimBlockPos, clicked: u32) -> bool {
    let (window, anchor, title) = if let Some(kind) = container_kind(clicked) {
        let window = chest_window_for_player(dim, x, y, z);
        // A shulker box opens only when its lid would have room to swing: vanilla
        // gates the menu on `ShulkerBoxBlock.canOpen` but still consumes the
        // click, which is what returning `true` without a window does here.
        if (kind == "Chest" && chest_window_blocked_dim(dim, window))
            || (kind == "Shulker Box" && !shulker_box_can_open(dim, (x, y, z), clicked))
            || (me.is_spectator() && window_has_pending_loot(window))
        {
            return true;
        }
        (window, None, kind)
    } else if ender_chest_named(clicked) {
        if is_blocked_chest_by_block_dim(dim, (x, y, z)) {
            return true;
        }
        ((ender_container_key(&me.uuid), None), Some((x, y, z)), "Ender Chest")
    } else {
        return false;
    };
    if !can_player_open_container(
        dim, x, z, &uuid_text(&me.uuid), &me.name, client_permission_level(me) >= 4,
    ) {
        return true;
    }

    let audience = client_snapshot();
    let mut halves = client_window_halves_dim(window, anchor, dim);
    let previous = client_open_window_and_anchor(me);
    // A container replaced by another one closes first, and vanilla's
    // `AbstractContainerMenu.removed` emits `CONTAINER_CLOSE` for the block the
    // replaced menu was anchored to.
    if previous.is_some() {
        emit_game_event(dim, "container_close", x, y, z);
    }
    if let Some((previous, previous_anchor)) = previous {
        for half in client_window_halves_dim(previous, previous_anchor, dim) {
            if !halves.contains(&half) {
                halves.push(half);
            }
        }
    }
    let before = chest_opener_snapshot_dim(&audience, &halves);
    close_live_menu(me, false, true);
    let inv = me.inv.lock().unwrap_or_else(|e| e.into_inner()).clone();
    open_chest_for_client(me, window, anchor, &inv, title);
    sync_chest_openers_dim(&audience, &before);
    // `ChestBlock`/`BarrelBlock`/`ShulkerBoxBlock.useWithoutItem` ->
    // `gameEvent(GameEvent.CONTAINER_OPEN, pos, player)`.
    emit_game_event(dim, "container_open", x, y, z);
    true
}

/// One decoded `ServerboundInteractPacket` (`0x16 interact`).
///
/// Vanilla writes `V entityId`, `V action` (`ahd$b` ordinals: 0 INTERACT,
/// 1 ATTACK, 2 INTERACT_AT), that action's own payload (`ahd$a.write`), then
/// **one** trailing `bool usingSecondaryAction` for every action
/// (`ahd.a(vw)`: `vw.c(id)`, `vw.a(action.getType())`, `action.write(buf)`,
/// `vw.a(usingSecondaryAction)`):
///
/// | action | payload after the action VarInt |
/// |---|---|
/// | 0 INTERACT | `V hand` (`ahd$d`) |
/// | 1 ATTACK | nothing (`ahd$b.a(vw)` returns the shared instance) |
/// | 2 INTERACT_AT | `f32 x`, `f32 y`, `f32 z` then `V hand` (`ahd$e`) |
///
/// The `f32` triple is the crosshair's **world** hit point (the client builds it
/// from `EntityHitResult.getLocation()` and `ahd$e.a(vw)` writes it as three
/// floats), and it is what `Entity.interactAt`/`Mob.interact` receive — dropping
/// it makes every interact-at behave like a centre-of-hitbox click.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ServerboundInteract {
    /// Action 0: right-click the entity with `hand` (0 main, 1 off hand).
    Interact {
        target: i32,
        hand: u8,
        using_secondary_action: bool,
    },
    /// Action 1: attack the entity.
    Attack {
        target: i32,
        using_secondary_action: bool,
    },
    /// Action 2: right-click the entity at the crosshair's world hit point.
    InteractAt {
        target: i32,
        at: [f32; 3],
        hand: u8,
        using_secondary_action: bool,
    },
}

impl ServerboundInteract {
    /// `ahd.a(aqu)`'s entity id — the interaction's target.
    pub(crate) fn target(&self) -> i32 {
        match *self {
            Self::Interact { target, .. }
            | Self::Attack { target, .. }
            | Self::InteractAt { target, .. } => target,
        }
    }

    /// `ahd$b`'s action ordinal: 0 INTERACT, 1 ATTACK, 2 INTERACT_AT.
    pub(crate) fn action_ordinal(&self) -> u8 {
        match self {
            Self::Interact { .. } => 0,
            Self::Attack { .. } => 1,
            Self::InteractAt { .. } => 2,
        }
    }

    /// `ahd.b()` — the packet's trailing `usingSecondaryAction`, which
    /// `ServerGamePacketListenerImpl.handleInteract` applies as
    /// `player.setShiftKeyDown(...)` before the dispatch.
    pub(crate) fn using_secondary_action(&self) -> bool {
        match *self {
            Self::Interact {
                using_secondary_action,
                ..
            }
            | Self::Attack {
                using_secondary_action,
                ..
            }
            | Self::InteractAt {
                using_secondary_action,
                ..
            } => using_secondary_action,
        }
    }

    /// `InteractionHand` ordinal, for the two actions whose payload carries one.
    pub(crate) fn hand(&self) -> Option<u8> {
        match *self {
            Self::Interact { hand, .. } | Self::InteractAt { hand, .. } => Some(hand),
            Self::Attack { .. } => None,
        }
    }

    /// The crosshair's world hit point, `Some` only for INTERACT_AT — the value
    /// `Entity.interactAt` receives and the centre-of-hitbox approximation threw
    /// away.
    pub(crate) fn hit_offset(&self) -> Option<[f32; 3]> {
        match *self {
            Self::InteractAt { at, .. } => Some(at),
            _ => None,
        }
    }
}

/// Decodes `0x16 interact` in vanilla field order. `None` for a truncated frame,
/// an action ordinal outside `ahd$b`'s three values, a hand ordinal outside
/// `InteractionHand`'s two, or trailing bytes — the shapes the vanilla decoder
/// rejects before `handleInteract` runs.
///
/// Owning seam: `play_c2s_use_entity` in `src/play_protocol_combat.rs` is the
/// handler and calls this as the single decoder for the layout, so the reach
/// gate, the equipment slot and the interaction itself all read one parse.
pub(crate) fn decode_serverbound_interact(b: &[u8]) -> Option<ServerboundInteract> {
    let mut sl = b;
    let target = i32::try_from(read_varint(&mut sl)?).ok()?;
    let action = read_varint(&mut sl)?;
    // `ahd$b` ordinal selects the action's own payload (`ahd$a.write`); attack
    // carries none.
    let (hand, at) = match action {
        0 => (Some(interaction_hand(&mut sl)?), None),
        1 => (None, None),
        2 => {
            let (hit, tail) = sl.split_first_chunk::<12>()?;
            let x = [hit[0], hit[1], hit[2], hit[3]];
            let y = [hit[4], hit[5], hit[6], hit[7]];
            let z = [hit[8], hit[9], hit[10], hit[11]];
            let at = [
                f32::from_be_bytes(x),
                f32::from_be_bytes(y),
                f32::from_be_bytes(z),
            ];
            sl = tail;
            (Some(interaction_hand(&mut sl)?), Some(at))
        }
        _ => return None,
    };
    // `vw.a(usingSecondaryAction)` trails every action: exactly one byte, and
    // the packet ends there.
    let [flag] = sl else {
        return None;
    };
    let using_secondary_action = *flag != 0;
    Some(match (action, at) {
        (2, Some(at)) => ServerboundInteract::InteractAt {
            target,
            at,
            hand: hand?,
            using_secondary_action,
        },
        (1, _) => ServerboundInteract::Attack {
            target,
            using_secondary_action,
        },
        _ => ServerboundInteract::Interact {
            target,
            hand: hand?,
            using_secondary_action,
        },
    })
}

/// `vw.b(InteractionHand.class)`: the hand enum's VarInt ordinal, 0 main / 1 off.
fn interaction_hand(sl: &mut &[u8]) -> Option<u8> {
    let hand = u8::try_from(read_varint(sl)?).ok()?;
    (hand <= 1).then_some(hand)
}

