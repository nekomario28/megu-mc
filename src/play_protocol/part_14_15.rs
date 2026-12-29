// SPDX-License-Identifier: LGPL-3.0-or-later

// === Consolidated from play_protocol_part_14.rs ===

/// Every enabled datapack's recipe files as `(entry-path, body)` in the same
/// order `reload_datapacks` feeds `read_entry`: the vanilla JAR base pack
/// first when `datapacks/vanilla` is absent, then the enabled packs in
/// `datapack_order` rank.
fn update_recipe_files() -> Vec<(String, String)> {
    let base = std::path::Path::new(DATAPACK_DIRECTORY);
    let disabled = disabled_datapacks()
        .lock_unpoison()
        .clone();
    let mut sources = datapack_sources(base);
    {
        let order = datapack_order()
            .lock_unpoison();
        let rank: HashMap<&str, usize> = order
            .iter()
            .enumerate()
            .map(|(i, name)| (name.as_str(), i))
            .collect();
        sources.sort_by_key(|(name, _, _)| {
            rank.get(name.as_str()).copied().unwrap_or(usize::MAX)
        });
    }
    let mut files = Vec::new();
    if !base.join("vanilla").is_dir() {
        if let Some(data) = vanilla_jar_data() {
            for path in data.list_prefix("minecraft/recipe") {
                if let Some(body) = data
                    .read_data_entry(path)
                    .and_then(|bytes| std::str::from_utf8(bytes).ok())
                {
                    files.push((format!("data/{path}"), body.to_owned()));
                }
            }
        }
    }
    for (name, path, zip) in sources {
        if disabled.contains(&name) {
            continue;
        }
        if zip {
            if let Some(entries) = zip_datapack_file_entries(&path) {
                for (entry_path, body) in entries {
                    if rbs_recipe_id(&entry_path).is_none() {
                        continue;
                    }
                    if let Ok(body) = std::str::from_utf8(&body) {
                        files.push((entry_path, body.to_owned()));
                    }
                }
            }
        } else {
            files.extend(datapack_recipe_file_entries(&path));
        }
    }
    files
}

/// The server's recipe universe as 0x77 `RecipeHolder` entries: `(id,
/// serializer, payload)` sorted by id, later datapack files winning per id.
/// Empty when no datapack source carries recipes (a minimal unit-test tree).
fn update_recipes_entries() -> std::collections::BTreeMap<String, (i32, Vec<u8>)> {
    let mut entries = std::collections::BTreeMap::new();
    for (path, body) in update_recipe_files() {
        let Some(id) = rbs_recipe_id(&path) else {
            continue;
        };
        if let Some((serializer, payload)) = rbs_encode_recipe(&body) {
            entries.insert(id, (serializer, payload));
        }
    }
    entries
}

/// S2C 0x77 `ClientboundUpdateRecipesPacket` payload: VarInt count, then per
/// entry the id, the `minecraft:recipe_serializer` registry id, and that
/// serializer's payload bytes.
fn encode_update_recipes_wire(
    entries: &std::collections::BTreeMap<String, (i32, Vec<u8>)>,
) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint(&mut out, entries.len() as i64);
    for (id, (serializer, payload)) in entries {
        write_str(&mut out, id);
        write_varint(&mut out, i64::from(*serializer));
        out.extend_from_slice(payload);
    }
    out
}

/// The 0x77 body, rebuilt only when a datapack publish bumps
/// `CONTENT_REVISION` — the file walk + JSON parse runs once per reload, not
/// once per join.
fn update_recipes_body() -> Vec<u8> {
    let revision = CONTENT_REVISION.load(Ordering::Acquire);
    let mut cache = server_stores_root().update_recipes_cache.lock_unpoison();
    if cache.0 != revision {
        cache.1 = encode_update_recipes_wire(&update_recipes_entries());
        cache.0 = revision;
    }
    cache.1.clone()
}

/// One placeable crafting recipe out of the loaded recipe set, in the shape
/// `ServerPlaceRecipe` needs: a trimmed shaped pattern or a shapeless
/// ingredient sequence, both expressed as wire `Ingredient`s (an alternative
/// list of item ids, tags already expanded by `rbs_tag_stacks`).
///
/// Nothing here enumerates recipes. The set is the same
/// `data/<ns>/(recipe|recipes)/**/*.json` walk the `0x77` recipe packet is
/// built from (`update_recipe_files`), so a recipe the client can see in the
/// recipe book is by construction one the server can lay out.
#[derive(Clone)]
struct PlaceableRecipe {
    /// Trimmed pattern width; `0` for a shapeless recipe.
    width: usize,
    /// Trimmed pattern height; `0` for a shapeless recipe.
    height: usize,
    /// `width * height` row-major trimmed cells; `None` is an empty cell.
    cells: Vec<Option<RbsIngredient>>,
    /// A shapeless recipe's ingredients in JSON order.
    ingredients: Vec<RbsIngredient>,
}

impl PlaceableRecipe {
    /// `(window slot, ingredient)` for a `dim`x`dim` craft grid, or `None` when
    /// the recipe does not fit it.
    ///
    /// Vanilla trims a shaped pattern to its occupied bounding box
    /// (`ShapedRecipePattern.shrink`) and lays the trimmed pattern at the grid
    /// origin, which is the slot numbering the craft grid already uses
    /// (`row * dim + column + 1`). A shapeless recipe fills the grid row-major
    /// in ingredient order.
    fn placement(&self, dim: usize) -> Option<Vec<(i16, &RbsIngredient)>> {
        if !self.ingredients.is_empty() {
            if self.ingredients.len() > dim * dim {
                return None;
            }
            return Some(
                self.ingredients
                    .iter()
                    .enumerate()
                    .map(|(i, ingredient)| (((i / dim) * dim + i % dim + 1) as i16, ingredient))
                    .collect(),
            );
        }
        if self.width == 0 || self.width > dim || self.height > dim {
            return None;
        }
        Some(
            self.cells
                .iter()
                .enumerate()
                .filter_map(|(i, cell)| {
                    cell.as_ref().map(|ingredient| {
                        (((i / self.width) * dim + i % self.width + 1) as i16, ingredient)
                    })
                })
                .collect(),
        )
    }
}

/// One recipe file as a [`PlaceableRecipe`], or `None` for a recipe that is not
/// a craft-grid recipe (cooking, stonecutting, smithing, special) or whose
/// pattern is malformed. A pattern cell whose char has no `key` entry and an
/// ingredient whose tag/item does not resolve both drop the recipe, the verdict
/// vanilla's codec reaches on the same file.
fn placeable_recipe_from_json(json: &J) -> Option<PlaceableRecipe> {
    let r#type = dp_bare_id(json.get("type").map_or("", J::str));
    if r#type == "crafting_shapeless" {
        let list = json.get("ingredients").and_then(J::as_arr)?;
        if list.is_empty() || list.len() > 9 {
            return None;
        }
        let ingredients = list.iter().map(rbs_json_ingredient).collect::<Vec<_>>();
        // An ingredient with no alternatives can never be satisfied: vanilla
        // fails the file's codec, so the recipe never enters the manager.
        if ingredients.iter().any(|ingredient| ingredient.is_empty()) {
            return None;
        }
        return Some(PlaceableRecipe {
            width: 0,
            height: 0,
            cells: Vec::new(),
            ingredients,
        });
    }
    if r#type != "crafting_shaped" {
        return None;
    }
    // `pattern` is a list of row strings; the codec also takes one bare string
    // as a single row.
    let rows: Vec<&str> = match json.get("pattern") {
        Some(J::Str(row)) => vec![row.as_str()],
        Some(J::Arr(list))
            if !list.is_empty() && list.iter().all(|row| matches!(row, J::Str(_))) =>
        {
            list.iter().map(J::str).collect()
        }
        _ => return None,
    };
    let width = rows.iter().map(|row| row.chars().count()).max()?;
    if width == 0 || width > 8 || rows.len() > 8 {
        return None;
    }
    let mut keys: HashMap<char, &J> = HashMap::new();
    if let Some(J::Obj(pairs)) = json.get("key") {
        for (k, v) in pairs {
            let mut chars = k.chars();
            if let (Some(c), None) = (chars.next(), chars.next()) {
                keys.insert(c, v);
            }
        }
    }
    let mut cells: Vec<Option<RbsIngredient>> = Vec::with_capacity(width * rows.len());
    for row in &rows {
        let chars: Vec<char> = row.chars().collect();
        for x in 0..width {
            let ch = chars.get(x).copied().unwrap_or(' ');
            cells.push(if ch == ' ' {
                None
            } else {
                let ingredient = rbs_json_ingredient(keys.get(&ch)?);
                // An empty alternative list is an ingredient that matches
                // nothing; vanilla's `Ingredient.CODEC` refuses it, so the
                // recipe never reaches the manager.
                if ingredient.is_empty() {
                    return None;
                }
                Some(ingredient)
            });
        }
    }
    // `ShapedRecipePattern.shrink`: drop the empty rows and columns around the
    // occupied bounding box, so a pattern drawn offset in the file still lands
    // at the grid origin.
    let (mut min_x, mut max_x) = (width, 0usize);
    let (mut min_y, mut max_y) = (rows.len(), 0usize);
    for (i, cell) in cells.iter().enumerate() {
        if cell.is_some() {
            let (x, y) = (i % width, i / width);
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
        }
    }
    if max_x < min_x || max_y < min_y {
        return None;
    }
    let (trim_w, trim_h) = (max_x - min_x + 1, max_y - min_y + 1);
    let mut trimmed = Vec::with_capacity(trim_w * trim_h);
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            trimmed.push(cells[y * width + x].clone());
        }
    }
    Some(PlaceableRecipe {
        width: trim_w,
        height: trim_h,
        cells: trimmed,
        ingredients: Vec::new(),
    })
}

/// Every placeable craft-grid recipe the loaded datapack set publishes, keyed by
/// recipe id. Rebuilt only when a datapack publish bumps `CONTENT_REVISION`, the
/// same cache edge `update_recipes_body` uses.
fn placeable_recipe(id: &str) -> Option<PlaceableRecipe> {
    const MAX_PLACEABLE_RECIPES: usize = 16_384;
    let revision = CONTENT_REVISION.load(Ordering::Acquire);
    let mut cache = server_stores_root().placeable_recipes_cache.lock_unpoison();
    if cache.0 != revision {
        let mut recipes = HashMap::new();
        for (path, body) in update_recipe_files() {
            if recipes.len() >= MAX_PLACEABLE_RECIPES {
                break;
            }
            let Some(id) = rbs_recipe_id(&path) else {
                continue;
            };
            let Some(json) = jparse(body.as_bytes()) else {
                continue;
            };
            if let Some(recipe) = placeable_recipe_from_json(&json) {
                recipes.insert(id, recipe);
            }
        }
        cache.1 = recipes;
        cache.0 = revision;
    }
    cache.1.get(id).cloned()
}

/// `Ingredient.test(item)`: any alternative stack in the wire ingredient names
/// the item. Tags were expanded to member stacks at pack-load time.
fn place_ingredient_accepts(ingredient: &RbsIngredient, item: i64) -> bool {
    ingredient
        .iter()
        .any(|slot| i64::from(slot.item_id) == item)
}

/// Pick one matching ingredient stack strictly from player inventory slots
/// `9..=44` (never equipped armor `5..=8` or offhand `45`). When the target
/// crafting slot already holds a stack, the pulled stack must match both item
/// id and data components so `PlaceRecipe` cannot transmute items or duplicate
/// custom components.
fn place_recipe_pick_slot(
    inv: &SlotMap,
    existing: Option<&Stack>,
    ingredient: &RbsIngredient,
) -> Option<(i16, i64, Comps)> {
    inv.iter()
        .find(|(&islot, st)| {
            (9..=44).contains(&islot)
                && st.1 > 0
                && place_ingredient_accepts(ingredient, st.0)
                && existing.is_none_or(|ex| st.0 == ex.0 && st.2 == ex.2)
        })
        .map(|(&islot, st)| (islot, st.0, st.2.clone()))
}

/// `ServerGamePacketListenerImpl.handlePlaceRecipe`: the client asks the server
/// to lay an unlocked recipe out over its craft grid, one or (`makeAll`) as
/// many sets as the inventory feeds. Unknown or locked recipes are ignored the
/// same way vanilla's `ServerRecipeBook.contains` check drops them.
fn place_live_recipe(me: &Arc<Client>, place: &PlaceRecipe) {
    let grid_is_3x3 = if place.window_id == 0 {
        false
    } else if place.window_id == 3 && me.open_table.get() {
        true
    } else {
        return;
    };
    // `ServerPlaceRecipe.recipeClicked` resolves the recipe through the loaded
    // `RecipeManager.byKey`, never a list in code.
    let Some(recipe) = placeable_recipe(&place.recipe_id) else {
        return;
    };
    // `GameRules.RULE_DO_LIMITED_CRAFTING`: the unlock check only gates the
    // ghost-placement when the gamerule is on — off means every recipe the
    // server knows may lay out, matching `ServerRecipeBook` semantics.
    let unlocked = recipe_books()
        .lock_unpoison()
        .get(&me.uuid)
        .is_some_and(|book| book.is_unlocked(&place.recipe_id));
    if !eval_limited_crafting_allowed(do_limited_crafting_enabled(), unlocked) {
        return;
    }
    let dim = if grid_is_3x3 { 3usize } else { 2 };
    // `canCraftInDimensions`: the trimmed pattern (or the shapeless ingredient
    // count) has to fit the grid the player actually has open.
    let Some(wants) = recipe.placement(dim) else {
        return;
    };
    let repeats = if place.make_all { 64 } else { 1 };
    let mut placed = false;
    {
        let mut inv = me.inv_guard();
        let mut menus = me.menus.lock_unpoison();
        let grid = if grid_is_3x3 {
            &mut menus.craft9
        } else {
            &mut menus.craft
        };
        for _ in 0..repeats {
            // Commit-or-nothing one repeat: try the whole pattern on copies so
            // a half-empty inventory never leaves a partial row in the grid.
            let mut try_inv = inv.clone();
            let mut try_grid = grid.clone();
            let mut fits = true;
            for (slot, ingredient) in &wants {
                let existing = try_grid.get(slot).filter(|st| st.1 > 0).cloned();
                let takes = existing.as_ref().is_none_or(|st| {
                    place_ingredient_accepts(ingredient, st.0)
                        && i64::from(st.1) < item_stack_max(st.0, &st.2)
                });
                let pick = if takes {
                    place_recipe_pick_slot(&try_inv, existing.as_ref(), ingredient)
                } else {
                    None
                };
                let Some((islot, item, comps)) = pick else {
                    fits = false;
                    break;
                };
                let Some(st) = try_inv.get_mut(&islot) else {
                    fits = false;
                    break;
                };
                st.1 -= 1;
                if st.1 == 0 {
                    try_inv.remove(&islot);
                }
                let cur = try_grid.entry(*slot).or_insert((item, 0, comps));
                cur.1 += 1;
            }
            if !fits {
                break;
            }
            *inv = try_inv;
            *grid = try_grid;
            placed = true;
        }
        if !placed {
            return;
        }
    }
    // Mirror the click handler's post-change echoes: the recipe result, the
    // grid slots and the inventory slots the ingredients came from.
    let (grid, inv) = (
        {
            let menus = me.menus.lock_unpoison();
            if grid_is_3x3 {
                menus.craft9.clone()
            } else {
                menus.craft.clone()
            }
        },
        me.inv_guard().clone(),
    );
    let result = if grid_is_3x3 {
        craft3_result(&grid)
    } else {
        craft_result(&grid)
    }
    .unwrap_or((0, 0, Vec::new()));
    let wid = place.window_id as u8;
    let mut sock = me.sock.lock_unpoison();
    // vanilla `ServerPlaceRecipe.recipeClicked`: once the recipe resolves the
    // server confirms it back to the requester as a ghost-recipe overlay on
    // the same window, then the container echoes below resync the slots.
    let _ = send_packet(
        &mut sock,
        0x37,
        encode_play_place_ghost_recipe(wid, &place.recipe_id).1,
    );
    let mut echo = |slot: i16, st: &Stack| {
        let mut p = vec![wid];
        write_varint(&mut p, i64::from(inv_state_next(me)));
        p.extend_from_slice(&slot.to_be_bytes());
        p.extend_from_slice(&slot_wire(st));
        let _ = send_packet(&mut sock, 0x15, p);
    };
    echo(0, &result);
    let grid_len = if grid_is_3x3 { 9 } else { 4 };
    for slot in 1..=grid_len {
        echo(
            slot,
            &grid.get(&slot).cloned().unwrap_or((0, 0, Vec::new())),
        );
    }
    // window slot -> inventory key: window 0's inventory cells share the map's
    // indices; the 3x3 table offsets them by one column of craft slots.
    let offset = if grid_is_3x3 { 1 } else { 0 };
    for slot in 9..=44i16 {
        let st = inv.get(&slot).cloned().unwrap_or((0, 0, Vec::new()));
        echo(slot + offset, &st);
    }
}


// === Consolidated from play_protocol_part_15.rs ===

fn end_dragon_fight_controller() -> &'static Mutex<Option<EndDragonFightController>> {
    &server_stores_root().end_dragon_fight_controller
}

fn end_dragon_fight_live_seen() -> &'static AtomicBool {
    static SEEN: OnceLock<AtomicBool> = OnceLock::new();
    SEEN.get_or_init(|| AtomicBool::new(false))
}

fn persist_end_dragon_fight(fight: &EndDragonFightController) {
    let old = end_dragon_fight_save();
    let dragon_uuid = mobs()
        .lock_unpoison()
        .iter()
        .find(|mob| mob.dim == DimId::End && etype_is(mob.etype, "ender_dragon"))
        .map(|mob| mob.uuid)
        .or(old.as_ref().and_then(|save| save.dragon_uuid));
    let previously_killed = old.as_ref().is_some_and(|save| save.previously_killed)
        || !fight.dragon_alive();
    set_end_dragon_fight_save(Some(EndDragonFightSave {
        dragon_killed: !fight.dragon_alive(),
        previously_killed,
        dragon_uuid,
        exit_portal_origin: Some((0, live_dragon_portal_y(DimId::End), 0)),
        crystals_alive: fight.active_pillar_crystals().len().min(u8::MAX as usize) as u8,
    }));
}

fn live_end_dragon_fight_controller(
) -> std::sync::MutexGuard<'static, Option<EndDragonFightController>> {
    let mut slot = end_dragon_fight_controller().lock_unpoison();
    if slot.is_none() {
        let portal_y = live_dragon_portal_y(DimId::End);
        let seed = WORLD_SEED.load(Ordering::Relaxed);
        *slot = Some(match end_dragon_fight_save() {
            Some(save) => EndDragonFightController::restored(
                seed,
                portal_y,
                save.dragon_killed,
                save.previously_killed,
            ),
            None => EndDragonFightController::new(seed, portal_y),
        });
    } else if let Some(fight) = slot.as_mut() {
        fight.set_portal_y(live_dragon_portal_y(DimId::End));
    }
    slot
}

fn spawn_end_crystal_entity(dim: DimId, position: [f64; 3]) -> bool {
    let exists = mobs().lock_unpoison().iter().any(|mob| {
        if mob.dim != dim || !etype_is(mob.etype, "end_crystal") {
            return false;
        }
        let (x, y, z, ..) = *mob.pos.lock_unpoison();
        (x - position[0]).powi(2) + (y - position[1]).powi(2) + (z - position[2]).powi(2) < 1.0
    });
    !exists && insert_live_mob(30, dim, (position[0], position[1], position[2], 0.0, 0.0), 1.0, None)
}

fn apply_end_dragon_fight_events(events: Vec<EndDragonFightEvent>) {
    for event in events {
        match event {
            EndDragonFightEvent::SpawnDragon { position, .. } => {
                let exists = mobs().lock_unpoison().iter().any(|mob| {
                    mob.dim == DimId::End && etype_is(mob.etype, "ender_dragon")
                        && *mob.hp.lock_unpoison() > 0.0
                });
                if !exists {
                    insert_live_mob(31, DimId::End, (position[0], position[1], position[2], 0.0, 0.0), 200.0, None);
                }
            }
            EndDragonFightEvent::MaterializeCrystal { position } => {
                spawn_end_crystal_entity(DimId::End, position);
            }
            EndDragonFightEvent::CloseExitPortal => {
                // The live exit portal owner already rebuilds the portal on
                // dragon death. Closing it during the ritual only requires
                // removing active portal cells in the podium footprint.
                let y = live_dragon_portal_y(DimId::End);
                for dx in -2..=2 {
                    for dz in -2..=2 {
                        let st = block_at_dim(DimId::End, dx, y, dz);
                        if is_end_portal_state(st) {
                            set_block_dim(DimId::End, dx, y, dz, 0);
                            note_block_update_dim(DimId::End, dx, y, dz, 0);
                        }
                    }
                }
            }
            EndDragonFightEvent::CrystalBeam { .. } | EndDragonFightEvent::BeamAt { .. } => {
                // Beam rendering is client cosmetic; the crystal ownership and
                // respawn sequence are authoritative in the controller events.
            }
        }
    }
}

/// Activate the End-owned fight when the first player arrives. Initialization
/// is synchronized with `EndDragonFightSave`: a killed dragon stays dead until
/// the four-crystal ritual, while a live/restored fight materializes missing
/// entities rather than duplicating them.
fn live_end_dragon_fight_arrival() {
    let events = {
        let mut slot = live_end_dragon_fight_controller();
        let Some(fight) = slot.as_mut() else { return };
        let mut events = fight.ensure_dragon_fight_initialized();
        events.extend(fight.materialize_end_pillar_crystals());
        events
    };
    apply_end_dragon_fight_events(events);
    let slot = live_end_dragon_fight_controller();
    if let Some(fight) = slot.as_ref() {
        persist_end_dragon_fight(fight);
    }
}

/// Advance the respawn ritual and reconcile the durable killed flag with the
/// live dragon entity. The combat behavior owns damage/death rewards; this
/// controller owns fight state, crystal inventory and respawn sequencing.
fn live_end_dragon_fight_tick() {
    let end_present = client_snapshot().iter().any(|c| *c.dim_guard() == DimId::End);
    if !end_present && end_dragon_fight_controller().lock_unpoison().is_none() {
        return;
    }
    let dragon = mobs()
        .lock_unpoison()
        .iter()
        .find(|mob| {
            mob.dim == DimId::End && etype_is(mob.etype, "ender_dragon")
                && *mob.hp.lock_unpoison() > 0.0
        })
        .cloned();
    if dragon.is_some() {
        end_dragon_fight_live_seen().store(true, Ordering::Relaxed);
    }
    let dragon_pos = dragon.as_ref().map(|mob| {
        let (x, y, z, ..) = *mob.pos.lock_unpoison();
        [x, y, z]
    });
    let mut killed_reward = None;
    let events = {
        let mut slot = live_end_dragon_fight_controller();
        let Some(fight) = slot.as_mut() else { return };
        if fight.dragon_alive() && dragon.is_none() && end_dragon_fight_live_seen().swap(false, Ordering::Relaxed) {
            killed_reward = Some(fight.on_dragon_killed());
        }
        fight.tick(dragon_pos.unwrap_or([0.0, 128.0, 0.0]))
    };
    if let Some(reward) = killed_reward {
        materialize_end_exit_portal_rewards(reward.dragon_egg.is_some(), reward.xp);
        if let Some(fight) = live_end_dragon_fight_controller().as_ref() {
            persist_end_dragon_fight(fight);
        }
    }
    apply_end_dragon_fight_events(events);
}

/// Upper bound for transient use-item sessions; normal entries are consumed
/// on release and swept on disconnect, so this is only a panic/leak backstop.
const MAX_ITEM_USE_STARTS: usize = 4096;


/// Mark the authoritative server tick at which a use-item packet started.
/// Food, drinks, bows and crossbows measure their use duration by this tick
/// count rather than wall time, so lag or a changed tick cadence cannot make
/// a 32-tick use complete early.
fn note_item_use_start(me: &Client) {
    let mut starts = item_use_start_ticks();
    if starts.len() >= MAX_ITEM_USE_STARTS && !starts.contains_key(&me.eid) {
        if let Some(stale) = starts.keys().next().copied() {
            starts.remove(&stale);
        }
    }
    starts.insert(me.eid, TICK_IDX.load(Ordering::Relaxed));
}

fn take_item_use_ticks(me: &Client) -> Option<u64> {
    let start = item_use_start_ticks()
        .remove(&me.eid)?;
    Some(TICK_IDX.load(Ordering::Relaxed).saturating_sub(start))
}

/// `LivingEntity.hasEffect(MobEffects.LEVITATION)` for a live player. Effect
/// instances store the zero-based internal id, so the registry name is resolved
/// once instead of restating the number at every gate.
fn player_has_levitation(me: &Client) -> bool {
    let Some(internal) =
        effects::effect_registry_id("levitation").and_then(effects::effect_internal_id)
    else {
        return false;
    };
    me.effs
        .lock_unpoison()
        .iter()
        .any(|effect| effect.id == internal)
}

/// Whether the player's equipment and environment still permit gliding —
/// vanilla `Player.canGlide`: an Elytra worn in the chest slot whose durability
/// is not spent (`ElytraItem.isFlyEnabled` is `damage < max_damage - 1`), a body
/// that is out of water, no `MobEffects.LEVITATION`, and airborne.
///
/// The stopping half of [`can_start_fall_flying`] needs the same answer, so
/// `Entity.stopFallFlying` shares it: water, Levitation and a spent Elytra end
/// a glide that is already up.
fn can_glide(me: &Client) -> bool {
    let chest = me
        .inv_guard()
        .get(&6)
        .cloned()
        .unwrap_or((0, 0, Vec::new()));
    if item_to_name(chest.0) != Some("elytra") || chest.1 == 0 {
        return false;
    }
    let max_damage = comp_varint(&chest.2, COMP_MAX_DAMAGE)
        .or_else(|| armor_max_damage(chest.0))
        .unwrap_or(432);
    // `ItemStack.nextDamageWillBreak` is `damage + 1 >= max_damage`, so the
    // last damage value an Elytra still flies at is `max_damage - 2`: one point
    // short of breaking (431 of 432) is already spent.
    if comp_varint(&chest.2, COMP_DAMAGE).unwrap_or(0) >= max_damage.saturating_sub(1) {
        return false;
    }
    let (px, py, pz, on_ground) = {
        let p = me.pos_guard();
        (p.0, p.1, p.2, p.5)
    };
    if on_ground {
        return false;
    }
    // `isInWater` is the entity's bounding box, not its eyes: a player standing
    // in a shallow pool with their head clear cannot glide off the surface.
    let dim = *me.dim_guard();
    if aabb_in_water_dim(dim, player_bounding_box(px, py, pz, false, false)) {
        return false;
    }
    !player_has_levitation(me)
}

/// Whether action 8 may start fall-flying: vanilla's
/// `Player.tryToStartFallFlying` gate — not already gliding, and `canGlide`.
fn can_start_fall_flying(me: &Client) -> bool {
    if me.fall_fly.get() {
        return false;
    }
    can_glide(me)
}

/// Dispatch a player-caused vibration to every `can_summon` shrieker in the
/// vanilla pickup box. Sneak movement is passed through and rejected by the
/// shrieker owner, keeping the silence rule in one authoritative place.
fn dispatch_player_shrieker_vibration(me: &Client, at: (f64, f64, f64)) {
    if *me.dim_guard() != DimId::Overworld {
        return;
    }
    let (bx, by, bz) = (at.0.floor() as i32, at.1.floor() as i32, at.2.floor() as i32);
    // Cheap presence check before the positional scan: no summon-capable
    // shrieker means no vibration can be relevant in this pickup box.
    if !can_summon_shrieker_near(DimId::Overworld, bx, by, bz) {
        return;
    }
    let sneaking = me.sneaking.get();
    let now_tick = TICK.load(Ordering::Relaxed);
    for dx in -8i32..=8 {
        for dy in -4i32..=4 {
            for dz in -8i32..=8 {
                let pos = (bx + dx, by + dy, bz + dz);
                on_sculk_shrieker_vibration(me.uuid, pos, sneaking, now_tick);
            }
        }
    }
}

/// Vanilla-style crop bone meal: age-bearing crops use their species' own
/// growth increment (2..=5 for `CropBlock`/`StemBlock`, `/3` for beetroots,
/// +1 for torchflower/cocoa/sweet berries, and the double-half pitcher crop)
/// and saplings advance their `stage` property. Returns false when the target
/// is not growable or is already mature, so the caller does not consume the
/// bone meal for a no-op click.
fn try_bonemeal_growth(dim: DimId, x: i32, y: i32, z: i32) -> bool {
    let Some(reg) = crate::block_registry::breg() else { return false };
    let state = block_at_dim(dim, x, y, z);
    let name = reg.name_of(state);
    // `BambooSaplingBlock.performBonemeal`: convert shoot into a 2-tall bamboo
    // stalk when air is above.
    if name == "minecraft:bamboo_sapling" {
        if !reg.is_air(block_at_dim(dim, x, y + 1, z)) {
            return false;
        }
        let base_bamboo = reg.state_of("minecraft:bamboo", None);
        if base_bamboo == 0 {
            return false;
        }
        let top_bamboo = reg.with_prop(base_bamboo, "leaves", "small");
        if !set_block_if_dim(dim, x, y, z, base_bamboo, Some(state)) {
            return false;
        }
        note_block_update_dim(dim, x, y, z, base_bamboo);
        set_block_dim(dim, x, y + 1, z, top_bamboo);
        note_block_update_dim(dim, x, y + 1, z, top_bamboo);
        return true;
    }
    // `BambooStalkBlock.performBonemeal`: walk to the top of the stalk and
    // grow 1..=2 blocks upward up to Vanilla's 16-block cap.
    if name == "minecraft:bamboo" {
        let mut above = 0i32;
        while above < 16 && reg.name_of(block_at_dim(dim, x, y + above + 1, z)) == "minecraft:bamboo"
        {
            above += 1;
        }
        let mut below = 0i32;
        while below < 16 && reg.name_of(block_at_dim(dim, x, y - below - 1, z)) == "minecraft:bamboo"
        {
            below += 1;
        }
        let total = above + below + 1;
        if total >= 16 {
            return false;
        }
        let top_y = y + above;
        if !reg.is_air(block_at_dim(dim, x, top_y + 1, z)) {
            return false;
        }
        let base_bamboo = reg.state_of("minecraft:bamboo", None);
        if base_bamboo == 0 {
            return false;
        }
        let steps = (1 + (world_rng::next_u64() % 2) as i32).min(16 - total);
        let mut grew = false;
        for step in 0..steps {
            let next_y = top_y + 1 + step;
            if !reg.is_air(block_at_dim(dim, x, next_y, z)) {
                break;
            }
            let next_height = total + 1 + step;
            let leaves = if next_height >= 3 {
                "large"
            } else {
                "small"
            };
            let mut new_top = reg.with_prop(base_bamboo, "leaves", leaves);
            if next_height >= 3 {
                new_top = reg.with_prop(new_top, "age", "1");
            }
            set_block_dim(dim, x, next_y, z, new_top);
            note_block_update_dim(dim, x, next_y, z, new_top);
            grew = true;
        }
        return grew;
    }
    if let Some(age) = reg.get_prop(state, "age").and_then(|value| value.parse::<u8>().ok()) {
        if let Some(handled) = bonemeal_grow_aged_block(reg, dim, x, y, z, state, name, age) {
            return handled;
        }
        return false;
    }
    if name.ends_with("_sapling") && sapling_tree_blocks(name).is_some() {
        let stage = reg.get_prop(state, "stage").and_then(|value| value.parse::<u8>().ok()).unwrap_or(0);
        if stage == 0 {
            let new_state = reg.with_prop(state, "stage", "1");
            if !set_block_if_dim(dim, x, y, z, new_state, Some(state)) {
                return false;
            }
            note_block_update_dim(dim, x, y, z, new_state);
            return true;
        }
        let headroom = (2..=5).all(|dy| reg.is_air(block_at_dim(dim, x, y + dy, z)));
        if !headroom {
            return false;
        }
        grow_sapling_tree(reg, dim, x, y, z, name);
        return true;
    }
    // `GrassBlock.isValidBonemealTarget` / `performBonemeal`: requires air
    // directly above, then walks outward across nearby `grass_block` cells
    // placing `short_grass` and occasional flowers (`dandelion`/`poppy`).
    if name == "minecraft:grass_block" && reg.is_air(block_at_dim(dim, x, y + 1, z)) {
        let short_grass = reg.state_of("minecraft:short_grass", None);
        if short_grass == 0 {
            return false;
        }
        let dandelion = reg.state_of("minecraft:dandelion", None);
        let poppy = reg.state_of("minecraft:poppy", None);
        for i in 0..128usize {
            let (mut bx, mut by, mut bz) = (x, y + 1, z);
            let mut valid = true;
            for _ in 0..(i / 16) {
                let r = world_rng::next_u64();
                bx += (r % 3) as i32 - 1;
                let dy_a = ((r >> 4) % 3) as i32 - 1;
                let dy_b = ((r >> 8) % 3) as i32;
                by += (dy_a * dy_b) / 2;
                bz += ((r >> 12) % 3) as i32 - 1;
                if reg.name_of(block_at_dim(dim, bx, by - 1, bz)) != "minecraft:grass_block" {
                    valid = false;
                    break;
                }
            }
            if !valid {
                continue;
            }
            let cur = block_at_dim(dim, bx, by, bz);
            if !reg.is_air(cur)
                || reg.name_of(block_at_dim(dim, bx, by - 1, bz)) != "minecraft:grass_block"
            {
                continue;
            }
            let roll = world_rng::next_u64() % 8;
            let plant = if roll == 0 && dandelion != 0 {
                dandelion
            } else if roll == 1 && poppy != 0 {
                poppy
            } else {
                short_grass
            };
            if set_block_if_dim(dim, bx, by, bz, plant, Some(cur)) {
                note_block_update_dim(dim, bx, by, bz, plant);
            }
        }
        return true;
    }
    // `MossBlock.isValidBonemealTarget` / `performBonemeal`
    // (`minecraft:moss_patch_bonemeal`): requires air directly above, spreads
    // `minecraft:moss_block` onto nearby `#minecraft:moss_replaceable` surface
    // blocks, and sprinkles moss vegetation (`short_grass`, `moss_carpet`,
    // `tall_grass`, `azalea`, `flowering_azalea`).
    if name == "minecraft:moss_block" && reg.is_air(block_at_dim(dim, x, y + 1, z)) {
        let moss = reg.state_of("minecraft:moss_block", None);
        if moss == 0 {
            return false;
        }
        let short_grass = reg.state_of("minecraft:short_grass", None);
        let moss_carpet = reg.state_of("minecraft:moss_carpet", None);
        let tall_grass_lo = reg.state_of("minecraft:tall_grass", None);
        let tall_grass_hi = if tall_grass_lo != 0 {
            reg.with_prop(tall_grass_lo, "half", "upper")
        } else {
            0
        };
        let azalea = reg.state_of("minecraft:azalea", None);
        let flowering_azalea = reg.state_of("minecraft:flowering_azalea", None);
        let rx = 1 + world_rng::next_below(3) as i32;
        let rz = 1 + world_rng::next_below(3) as i32;
        for dx in -rx..=rx {
            for dz in -rz..=rz {
                let is_x_edge = dx.abs() == rx;
                let is_z_edge = dz.abs() == rz;
                if is_x_edge && is_z_edge {
                    continue;
                }
                if (is_x_edge || is_z_edge) && world_rng::next_below(100) >= 75 {
                    continue;
                }
                let bx = x + dx;
                let bz = z + dz;
                // Search vertically for the surface cell with air directly above.
                let mut surface_y = None;
                for dy in (-5..=1).rev() {
                    let cy = y + dy;
                    let cur = block_at_dim(dim, bx, cy, bz);
                    if !reg.is_air(cur) && reg.is_air(block_at_dim(dim, bx, cy + 1, bz)) {
                        surface_y = Some((cy, cur));
                        break;
                    }
                }
                let Some((sy, cur)) = surface_y else {
                    continue;
                };
                let is_moss = if reg.name_of(cur) == "minecraft:moss_block" {
                    true
                } else if reg.in_tag(cur, "minecraft:moss_replaceable") {
                    if set_block_if_dim(dim, bx, sy, bz, moss, Some(cur)) {
                        note_block_update_dim(dim, bx, sy, bz, moss);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if !is_moss || world_rng::next_below(100) >= 60 {
                    continue;
                }
                let above_y = sy + 1;
                let above = block_at_dim(dim, bx, above_y, bz);
                if !reg.is_air(above) {
                    continue;
                }
                // Weighted `minecraft:moss_vegetation` (total weight 96):
                // short_grass 50, moss_carpet 25, tall_grass 10, azalea 7, flowering_azalea 4.
                let roll = world_rng::next_below(96);
                if roll < 50 && short_grass != 0 {
                    if set_block_if_dim(dim, bx, above_y, bz, short_grass, Some(above)) {
                        note_block_update_dim(dim, bx, above_y, bz, short_grass);
                    }
                } else if roll < 75 && moss_carpet != 0 {
                    if set_block_if_dim(dim, bx, above_y, bz, moss_carpet, Some(above)) {
                        note_block_update_dim(dim, bx, above_y, bz, moss_carpet);
                    }
                } else if roll < 85
                    && tall_grass_lo != 0
                    && tall_grass_hi != 0
                    && reg.is_air(block_at_dim(dim, bx, above_y + 1, bz))
                {
                    let above2 = block_at_dim(dim, bx, above_y + 1, bz);
                    if set_block_if_dim(dim, bx, above_y, bz, tall_grass_lo, Some(above)) {
                        note_block_update_dim(dim, bx, above_y, bz, tall_grass_lo);
                        if set_block_if_dim(dim, bx, above_y + 1, bz, tall_grass_hi, Some(above2)) {
                            note_block_update_dim(dim, bx, above_y + 1, bz, tall_grass_hi);
                        }
                    }
                } else if roll < 92 && azalea != 0 {
                    if set_block_if_dim(dim, bx, above_y, bz, azalea, Some(above)) {
                        note_block_update_dim(dim, bx, above_y, bz, azalea);
                    }
                } else if flowering_azalea != 0
                    && set_block_if_dim(dim, bx, above_y, bz, flowering_azalea, Some(above))
                {
                    note_block_update_dim(dim, bx, above_y, bz, flowering_azalea);
                }
            }
        }
        return true;
    }
    // `AzaleaBlock.isValidBonemealTarget` / `isBonemealSuccess` (45%) /
    // `performBonemeal` (`minecraft:azalea_tree`): rooted dirt below, bending
    // oak-log trunk, and random-spread azalea/flowering-azalea leaves canopy.
    if matches!(name, "minecraft:azalea" | "minecraft:flowering_azalea")
        && reg.is_air(block_at_dim(dim, x, y + 1, z))
    {
        if world_rng::next_below(100) >= 45 {
            return true;
        }
        let headroom = (1..=4).all(|dy| reg.is_air(block_at_dim(dim, x, y + dy, z)));
        if !headroom {
            return true;
        }
        let log = reg.state_of("minecraft:oak_log", None);
        let mut azalea_leaves = reg.state_of("minecraft:azalea_leaves", None);
        let mut flowering_leaves = reg.state_of("minecraft:flowering_azalea_leaves", None);
        for leaves in [&mut azalea_leaves, &mut flowering_leaves] {
            if *leaves != 0 {
                if reg.get_prop(*leaves, "persistent").is_some() {
                    *leaves = reg.with_prop(*leaves, "persistent", "false");
                }
                if reg.get_prop(*leaves, "distance").is_some() {
                    *leaves = reg.with_prop(*leaves, "distance", "1");
                }
            }
        }
        if log == 0 || azalea_leaves == 0 {
            return false;
        }
        let rooted_dirt = reg.state_of("minecraft:rooted_dirt", None);
        let below = block_at_dim(dim, x, y - 1, z);
        if rooted_dirt != 0
            && (reg.in_tag(below, "minecraft:dirt") || reg.in_tag(below, "minecraft:moss_replaceable"))
            && set_block_if_dim(dim, x, y - 1, z, rooted_dirt, Some(below))
        {
            note_block_update_dim(dim, x, y - 1, z, rooted_dirt);
        }
        let set_tree_block = |bx: i32, by: i32, bz: i32, st: u32| {
            let cur = block_at_dim(dim, bx, by, bz);
            if reg.is_air(cur) || (bx == x && by == y && bz == z) {
                set_block_dim(dim, bx, by, bz, st);
                note_block_update_dim(dim, bx, by, bz, st);
            }
        };
        let height = 4 + world_rng::next_below(3) as i32;
        for dy in 0..height {
            set_tree_block(x, y + dy, z, log);
        }
        let (bdx, bdz) = [(1, 0), (-1, 0), (0, 1), (0, -1)][world_rng::next_below(4) as usize];
        let bend_len = 1 + world_rng::next_below(2) as i32;
        for step in 1..=bend_len {
            set_tree_block(x + bdx * step, y + height - 1, z + bdz * step, log);
        }
        let anchor_x = x + bdx * bend_len;
        let anchor_y = y + height - 1;
        let anchor_z = z + bdz * bend_len;
        for _ in 0..50 {
            let lx = anchor_x + world_rng::next_below(4) as i32 - world_rng::next_below(4) as i32;
            let ly = anchor_y + world_rng::next_below(2) as i32 - world_rng::next_below(2) as i32;
            let lz = anchor_z + world_rng::next_below(4) as i32 - world_rng::next_below(4) as i32;
            let leaf = if flowering_leaves != 0 && world_rng::next_below(4) == 0 {
                flowering_leaves
            } else {
                azalea_leaves
            };
            set_tree_block(lx, ly, lz, leaf);
        }
        return true;
    }
    false
}

// ---------------------------------------------------------------------------
// Decoration placement: armor stands and hanging entities
//
// `ArmorStandItem.useOn` and `HangingEntityItem.useOn` (with its
// `ItemFrameItem`/`PaintingItem` subclasses) place an *entity*, so they never
// reach `item_to_state`: before this path existed a right-click with any of the
// four items fell through to the block table, placed nothing, played nothing
// and kept the stack. Each kind owns its clearance rule, its placement sound
// and its one-item cost, all taken from the pinned 1.21.1 bytecode.
// ---------------------------------------------------------------------------

/// `minecraft:armor_stand` (`EntityType` id 3).
const ARMOR_STAND_ENTITY_TYPE: i64 = 3;
/// `minecraft:painting` (`EntityType` id 73).
const PAINTING_ENTITY_TYPE: i64 = 73;

/// The four `use_item_on` items that place an entity instead of a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DecorationItem {
    ArmorStand,
    ItemFrame,
    GlowItemFrame,
    Painting,
}

impl DecorationItem {
    /// `item_to_name` -> the item class whose `useOn` this path implements.
    fn from_item_name(name: &str) -> Option<Self> {
        Some(match name {
            "armor_stand" => Self::ArmorStand,
            "item_frame" => Self::ItemFrame,
            "glow_item_frame" => Self::GlowItemFrame,
            "painting" => Self::Painting,
            _ => return None,
        })
    }

    /// `ItemFrame.getPlaceSound` (`entity.item_frame.place`) /
    /// `GlowItemFrame.getPlaceSound` (`entity.glow_item_frame.place`); both play
    /// through `Entity.playSound`, i.e. `SoundSource.NEUTRAL`, 1.0/1.0.
    fn frame_place_sound(self) -> &'static str {
        if self == Self::GlowItemFrame {
            "entity.glow_item_frame.place"
        } else {
            "entity.item_frame.place"
        }
    }

    fn glow(self) -> bool {
        self == Self::GlowItemFrame
    }
}

/// `Direction.get2DDataValue() * 90`: the yaw a hanging entity's spawn packet
/// carries (`south` 0, `west` 90, `north` 180, `east` 270), the same angle
/// `frame_yaw` writes for a generated frame.
fn hanging_spawn_yaw(face: usize) -> f32 {
    match face {
        2 => 180.0, // north
        4 => 90.0,  // west
        5 => 270.0, // east
        _ => 0.0,   // south, and the vertical faces a frame may hang on
    }
}

/// The inverse of [`hanging_spawn_yaw`] restricted to the horizontal faces, as
/// `Direction.get3DDataValue()` — the object data
/// `HangingEntity.getAddEntityPacket` hands `ClientboundAddEntityPacket`.
fn hanging_object_data(yaw: f32) -> i64 {
    match yaw.round() as i64 {
        90 => 4,   // west
        180 => 2,  // north
        270 => 5,  // east
        _ => 3,    // south
    }
}

/// `Direction.getClockWise()` on the horizontal plane, as the `(dx, dz)` unit
/// vector a painting's width runs along.
fn hanging_right_axis(face: usize) -> (i32, i32) {
    match face {
        2 => (1, 0),  // north -> east
        4 => (0, -1), // west -> north
        5 => (0, 1),  // east -> south
        _ => (-1, 0), // south -> west
    }
}

/// `Mth.wrapDegrees`: fold an angle into `[-180, 180)`.
fn decoration_wrap_degrees(angle: f32) -> f32 {
    let wrapped = angle % 360.0;
    if wrapped >= 180.0 {
        wrapped - 360.0
    } else if wrapped < -180.0 {
        wrapped + 360.0
    } else {
        wrapped
    }
}

/// `ArmorStandItem.useOn`:
/// `Mth.floor((Mth.wrapDegrees(rot - 180.0F) + 22.5F) / 45.0F) * 45.0F`, so a
/// placed stand faces the player on one of the eight compass headings.
fn armor_stand_spawn_yaw(rotation: f32) -> f32 {
    ((decoration_wrap_degrees(rotation - 180.0) + 22.5) / 45.0).floor() * 45.0
}

/// `BlockPlaceContext.getClickedPos()`: a replaceable clicked block (tall
/// grass, snow, air) is the placement cell itself, otherwise the placement lands
/// in the face-adjacent cell.
fn decoration_target(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    clicked: (i32, i32, i32),
    face: usize,
) -> (i32, i32, i32) {
    if reg.is_replaceable(block_at_dim(dim, clicked.0, clicked.1, clicked.2)) {
        return clicked;
    }
    let (dx, dy, dz) = FACE_OFF[face];
    (clicked.0 + dx, clicked.1 + dy, clicked.2 + dz)
}

/// `HangingEntity.survives()`: the block behind the hanging face must answer
/// `isFaceSturdy(level, pos, this.getDirection())`.
fn hanging_support_sturdy(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    support: (i32, i32, i32),
    face: usize,
) -> bool {
    reg.is_face_sturdy(
        block_at_dim(dim, support.0, support.1, support.2),
        face as u8,
        crate::block_registry::Support::Full,
    )
}

/// `Painting.calculateBoundingBox`'s cell span on one axis: an odd painting is
/// centred on the anchor (`-1..=1` for 3), an even one starts half a block to
/// the right of centre (`-1..=2` for 4), because `offsetForPaintingSize` adds
/// `0.5` when the size is even.
fn painting_span(size: i32) -> (i32, i32) {
    let low = -(size / 2) + i32::from(size % 2 == 0);
    (low, size / 2)
}

/// `Painting.survives()` over the whole wall rectangle: every support cell the
/// variant covers must be sturdy toward the painting's own direction.
fn painting_wall_fits(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    clicked: (i32, i32, i32),
    face: usize,
    variant: &PaintingVariantSpec,
) -> bool {
    let (right_x, right_z) = hanging_right_axis(face);
    let (low_u, high_u) = painting_span(variant.width);
    let (low_v, high_v) = painting_span(variant.height);
    for du in low_u..=high_u {
        for dv in low_v..=high_v {
            let support = (
                clicked.0 + right_x * du,
                clicked.1 + dv,
                clicked.2 + right_z * du,
            );
            if !hanging_support_sturdy(reg, dim, support, face) {
                return false;
            }
        }
    }
    true
}

/// `Painting.offsetForPaintingSize`: `0.5` for an even size, `0` for an odd one.
fn painting_centre_offset(size: i32) -> f64 {
    if size % 2 == 0 {
        0.5
    } else {
        0.0
    }
}

/// `Painting.calculateBoundingBox`'s centre: the anchor cell's centre pulled
/// `0.46875` toward the wall, then shifted by `offsetForPaintingSize` on the two
/// axes the variant spans. The entity sits there (the box is a `0.0625` slab
/// centred on it) and that is where `Painting.playPlacementSound` plays.
fn painting_centre(
    anchor: (i32, i32, i32),
    face: usize,
    variant: &PaintingVariantSpec,
) -> (f64, f64, f64) {
    let (dx, _, dz) = FACE_OFF[face];
    let (right_x, right_z) = hanging_right_axis(face);
    let off_u = painting_centre_offset(variant.width);
    let off_v = painting_centre_offset(variant.height);
    (
        f64::from(anchor.0) + 0.5 + f64::from(right_x).mul_add(off_u, -f64::from(dx) * 0.46875),
        f64::from(anchor.1) + 0.5 + off_v,
        f64::from(anchor.2) + 0.5 + f64::from(right_z).mul_add(off_u, -f64::from(dz) * 0.46875),
    )
}

/// `ArmorStandItem.useOn`: face-down fails, the stand needs its 0.5 x 1.975 box
/// free (`level.noCollision`), it spawns on the target cell's floor and it plays
/// `entity.armor_stand.place` on `SoundSource.BLOCKS` at 0.75/0.8.
fn place_armor_stand(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    clicked: (i32, i32, i32),
    face: usize,
    rotation: f32,
) -> bool {
    if face == 0 {
        return false;
    }
    let Some(spec) = entity_spec_by_id(ARMOR_STAND_ENTITY_TYPE) else {
        return false;
    };
    let target = decoration_target(reg, dim, clicked, face);
    let cells = spec.height.ceil().max(1.0) as i32;
    for dy in 0..cells {
        if !reg.is_collision_empty(block_at_dim(dim, target.0, target.1 + dy, target.2)) {
            return false;
        }
    }
    let spawn_yaw = armor_stand_spawn_yaw(rotation);
    let box_pos = (
        f64::from(target.0) + 0.5,
        f64::from(target.1),
        f64::from(target.2) + 0.5,
    );
    if !insert_live_mob(
        ARMOR_STAND_ENTITY_TYPE,
        dim,
        (box_pos.0, box_pos.1, box_pos.2, spawn_yaw, 0.0),
        spec.max_health,
        None,
    ) {
        return false;
    }
    play_world_sound(
        dim,
        "entity.armor_stand.place",
        SOUND_SOURCE_BLOCKS,
        box_pos.0,
        box_pos.1,
        box_pos.2,
        0.75,
        0.8,
    );
    true
}

/// `HangingEntityItem.useOn` for `item_frame`/`glow_item_frame`: any face works
/// (frames hang on floors and ceilings), the frame cell must be collision-free
/// (`ItemFrame.survives` starts with `level.noCollision`) and the clicked block
/// must support a hanging entity on that face. The frame joins the generated
/// hanging-entity store, which already owns their save NBT and their spawn
/// packet.
fn place_item_frame(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    clicked: (i32, i32, i32),
    face: usize,
    kind: DecorationItem,
) -> bool {
    let (dx, dy, dz) = FACE_OFF[face];
    let target = (clicked.0 + dx, clicked.1 + dy, clicked.2 + dz);
    if !reg.is_collision_empty(block_at_dim(dim, target.0, target.1, target.2)) {
        return false;
    }
    if !hanging_support_sturdy(reg, dim, clicked, face) {
        return false;
    }
    let mut gen = generated_content()
        .lock_unpoison();
    if gen.frames.len() >= FRAME_CAP {
        return false;
    }
    let eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
    let mut uuid = [0u8; 16];
    uuid[12..].copy_from_slice(&eid.to_be_bytes());
    gen.frames.push(generated_content::Frame::new_in_dim(
        eid,
        uuid,
        target,
        kind.glow(),
        face as u8,
        None,
        dim,
    ));
    drop(gen);
    play_world_sound(
        dim,
        kind.frame_place_sound(),
        SOUND_SOURCE_NEUTRAL,
        f64::from(target.0) + 0.5,
        f64::from(target.1) + 0.5,
        f64::from(target.2) + 0.5,
        1.0,
        1.0,
    );
    true
}

/// `HangingEntityItem.useOn` for `painting`. `Painting.create` rejects the
/// variants whose rectangle the wall cannot hold, keeps only the largest
/// remaining area and then picks uniformly among those; the placement sound is
/// `entity.painting.place` at 1.0/1.0 on `SoundSource.NEUTRAL`.
fn place_painting(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    clicked: (i32, i32, i32),
    face: usize,
) -> bool {
    // `HangingEntityItem.mayPlace` / `ItemFrameItem.mayPlace`: a painting needs
    // a horizontal face, an item frame does not.
    if FACE_OFF[face].1 != 0 {
        return false;
    }
    let mut fitting: Vec<&'static PaintingVariantSpec> = Vec::new();
    for variant in painting_variants_1211() {
        if painting_wall_fits(reg, dim, clicked, face, variant) {
            fitting.push(variant);
        }
    }
    let Some(best) = fitting.iter().map(|variant| variant.area()).max() else {
        return false;
    };
    // `Util.getRandomSafe` over the largest fitting variants; the world RNG is
    // this server's own level randomness, which is what a placement has.
    let candidates: Vec<&'static PaintingVariantSpec> = fitting
        .into_iter()
        .filter(|variant| variant.area() == best)
        .collect();
    let draw = world_rng::next_below(candidates.len() as u32) as usize;
    let variant = candidates[draw.min(candidates.len() - 1)];
    let (dx, _, dz) = FACE_OFF[face];
    let anchor = (clicked.0 + dx, clicked.1, clicked.2 + dz);
    let position = painting_centre(anchor, face, variant);
    // A painting has no health in the registry; one point keeps the live-entity
    // pass from reaping it as a corpse before that pass skips the zero-health
    // types outright.
    let Some(mob) = insert_live_mob_entity(
        PAINTING_ENTITY_TYPE,
        dim,
        (position.0, position.1, position.2, hanging_spawn_yaw(face), 0.0),
        1.0,
        None,
    ) else {
        return false;
    };
    // `HangingEntity`'s `DATA_VARIANT` holder: the registry_data position of
    // the chosen `painting_variant`, sent in the spawn `set_entity_data`.
    if let Some(registry_id) = painting_variant_registry_id(variant.name) {
        note_painting_variant(mob.eid, registry_id);
    }
    play_world_sound(
        dim,
        "entity.painting.place",
        SOUND_SOURCE_NEUTRAL,
        position.0,
        position.1,
        position.2,
        1.0,
        1.0,
    );
    true
}

/// Route one `use_item_on` click to the decoration item's placement. `item` is
/// the held stack id and `block_use` the `ServerPlayerGameMode` gate: a
/// secondary use on an interactive block consumes the click before the item.
fn try_place_decoration(
    me: &Arc<Client>,
    dim: DimId,
    clicked: (i32, i32, i32),
    face: usize,
    held_slot: i16,
    item: i64,
    block_use: bool,
) -> bool {
    if !block_use {
        return false;
    }
    let Some(kind) = item_to_name(item).and_then(DecorationItem::from_item_name) else {
        return false;
    };
    let Some(reg) = crate::block_registry::breg() else {
        return false;
    };
    let placed = match kind {
        DecorationItem::ArmorStand => {
            let rotation = me.pos_guard().3;
            place_armor_stand(reg, dim, clicked, face, rotation)
        }
        DecorationItem::ItemFrame | DecorationItem::GlowItemFrame => {
            place_item_frame(reg, dim, clicked, face, kind)
        }
        DecorationItem::Painting => place_painting(reg, dim, clicked, face),
    };
    if !placed {
        return false;
    }
    // `ArmorStandItem`/`HangingEntityItem` finish with `stack.shrink(1)` unless
    // the player is in creative, which `consume_one_held_item` already models.
    consume_one_held_item(me, held_slot);
    true
}

/// Slot echoes buffered for one `with_inventory_resync` frame:
/// `(resyncing entity id, [(window-0 slot, stack)])`.
type Window0SyncedSlots = Option<(i32, Vec<(i16, Stack)>)>;

thread_local! {
    /// Tracks window-0 `0x15` slot echoes emitted inside `with_inventory_resync`
    /// so the post-handler diff never duplicates an already-emitted slot update.
    /// Scoped strictly to one call frame (`SyncGuard` restores on drop) and
    /// bounded by the 46 window-0 slots.
    static WINDOW0_SYNCED: std::cell::RefCell<Window0SyncedSlots> =
        const { std::cell::RefCell::new(None) };
}

fn send_window0_slot(me: &Client, slot: i16, stack: &Stack) {
    let mut packet = vec![0u8];
    write_varint(&mut packet, i64::from(inv_state_next(me)));
    packet.extend_from_slice(&slot.to_be_bytes());
    packet.extend_from_slice(&slot_wire(stack));
    if let Ok(mut sock) = me.sock.lock() {
        let _ = send_packet(&mut sock, 0x15, packet);
    }
    WINDOW0_SYNCED.with(|cell| {
        if let Some((eid, entries)) = cell.borrow_mut().as_mut() {
            if *eid == me.eid {
                if let Some((_, existing)) = entries.iter_mut().find(|(s, _)| *s == slot) {
                    *existing = stack.clone();
                } else {
                    entries.push((slot, stack.clone()));
                }
            }
        }
    });
}

/// Consume one item from the active hotbar hand in survival-like modes and
/// echo the hand slot. Returns false when the hand is already empty.
fn consume_one_held_item(me: &Client, held_slot: i16) -> bool {
    if me.gm.get() == 1 {
        return true;
    }
    let key = held_player_menu_slot(held_slot);
    let mut inv = me.inv_guard();
    let Some((item, count, comps)) = inv.get(&key).cloned() else { return false };
    if count == 0 { return false; }
    if count == 1 {
        inv.remove(&key);
    } else {
        inv.insert(key, (item, count - 1, comps));
    }
    let stack = inv.get(&key).cloned().unwrap_or((0, 0, Vec::new()));
    drop(inv);
    send_window0_slot(me, key, &stack);
    true
}

/// Send one window-0 slot echo for every inventory slot whose value changed.
fn sync_inventory_changes(me: &Client, before: &SlotMap, after: &SlotMap) {
    let slots: std::collections::BTreeSet<i16> = before.keys().chain(after.keys()).copied().collect();
    for slot in slots {
        if before.get(&slot) == after.get(&slot) {
            continue;
        }
        let stack = after.get(&slot).cloned().unwrap_or((0, 0, Vec::new()));
        send_window0_slot(me, slot, &stack);
    }
}

/// Snapshot `me.inv` around an interaction handler and echo every changed slot
/// via `S2C_CONTAINER_SET_SLOT (0x15)` that was not already echoed with its
/// final stack during `f`, so no exit branch can leave ghost items or emit
/// duplicate slot echoes.
fn with_inventory_resync<R>(me: &Client, f: impl FnOnce() -> R) -> R {
    struct SyncGuard(Option<(i32, Vec<(i16, Stack)>)>);
    impl std::ops::Drop for SyncGuard {
        fn drop(&mut self) {
            WINDOW0_SYNCED.with(|cell| {
                *cell.borrow_mut() = self.0.take();
            });
        }
    }
    let before = me.inv_guard().clone();
    let prev = WINDOW0_SYNCED.with(|cell| cell.borrow_mut().replace((me.eid, Vec::new())));
    let guard = SyncGuard(prev);
    let out = f();
    let echoed = WINDOW0_SYNCED.with(|cell| {
        cell.borrow_mut()
            .take()
            .map(|(_, entries)| entries)
            .unwrap_or_default()
    });
    drop(guard);
    let after = me.inv_guard().clone();
    let slots: std::collections::BTreeSet<i16> = before.keys().chain(after.keys()).copied().collect();
    for slot in slots {
        if before.get(&slot) == after.get(&slot) {
            continue;
        }
        let stack = after.get(&slot).cloned().unwrap_or((0, 0, Vec::new()));
        if echoed
            .iter()
            .find(|(s, _)| *s == slot)
            .is_some_and(|(_, st)| st == &stack)
        {
            continue;
        }
        send_window0_slot(me, slot, &stack);
    }
    out
}

/// Vanilla `Inventory.add` followed by the dimension-correct overflow drop at
/// the player's feet. Returns the inventory snapshot after the attempt.
fn player_give_or_drop_dim(me: &Client, mut stack: Stack) {
    let dim = *me.dim_guard();
    let selected = me.held.get();
    let creative = me.gm.get() == 1;
    let before = me.inv_guard().clone();
    {
        let mut inv = me.inv_guard();
        pickup_into_inventory(&mut inv, held_player_menu_slot(selected), creative, &mut stack);
    }
    let after = me.inv_guard().clone();
    sync_inventory_changes(me, &before, &after);
    if stack.1 > 0 {
        let (x, y, z, ..) = *me.pos_guard();
        drop_live_stack_dim(dim, (x, y + 1.3, z), stack);
    }
}

/// Persist regenerated enchantment seeds through the save_v2 player-extra
/// lane. Menu clicks mutate the live connection seed in menus_and_items.rs;
/// this ownership-safe bridge snapshots the current value for connected
/// players without changing that sibling-owned file.
fn persist_live_enchantment_seeds() {
    let sessions = player_mechanism_sessions();
    for client in client_snapshot() {
        let Some(session) = sessions.get(&client.eid) else { continue };
        let seed = *session.menus.enchantment_seed.lock_unpoison();
        if saved_player_enchantment_seed(&client.uuid) != Some(seed) {
            set_saved_player_enchantment_seed(client.uuid, Some(seed));
        }
    }
}

/// Entry point for one accepted socket (`main` spawns one thread per call).
/// The whole connection body runs inside `run_isolated_connection`: a panic in
/// any packet handler becomes one logged, counted disconnect — the listener
/// and every other client keep running — instead of taking the process down.
fn handle(s: TcpStream) {
    let label = s
        .peer_addr()
        .map_or_else(|_| "unknown".to_string(), |a| a.to_string());
    // The play eid this connection registers, shared with the panic cleanup so
    // a mid-session panic still unregisters the client and its mount state.
    let live_eid = Arc::new(AtomicI32::new(-1));
    let cleanup_eid = Arc::clone(&live_eid);
    let _ = run_isolated_connection(
        &label,
        move || handle_inner(s, live_eid),
        move || {
            let eid = cleanup_eid.load(Ordering::SeqCst);
            if eid >= 0 {
                forget_live_client(eid);
            }
        },
    );
}

/// The play-state part of a connection's teardown when the handler panics
/// mid-session: unregister the client from the online list, sweep every
/// per-eid session map and detach it from the mount graph like the normal
/// disconnect path does. Each step is idempotent, so running it after the
/// `Drop` guard's own teardown (or after a partial teardown) is safe.
fn forget_live_client(eid: i32) {
    clients().lock_unpoison().remove_by_eid(eid);
    live_mount_forget(eid);
    forget_per_eid_state(eid);
}

/// Every per-eid session map entry a disconnecting client may have left: the
/// authenticated mark, the lod_v1 budget and all the play-state maps. Shared
/// by `disconnect_cleanup` and the panic path so neither leaves a ghost.
fn forget_per_eid_state(eid: i32) {
    execute_clear_last_attacker(eid);
    authenticated_players()
        .remove(&eid);
    lod_v1_forget(eid);
    // The connection's `megu:*` capability set and its seamless-portal
    // proximity session die with it, so a reconnecting eid never inherits
    // either.
    client_megu_channels_forget(eid);
    portal_proximity_forget(eid);
    elytra_glide_ticks().remove(&eid);
    player_mechanism_sessions().remove(&eid);
    item_use_start_ticks().remove(&eid);
    death_drop_marks().remove(&eid);
    water_touch_states().remove(&eid);
    beacon_menu_anchors().remove(&eid);
    // PARITY-58-C2S: per-connection packet state dies with the connection.
    chat_ack_offsets().remove(&eid);
    client_cookies().lock_unpoison().remove(&eid);
    pending_cookie_requests()
        .remove(&eid);
    player_last_xp_levels()
        .remove(&eid);
    // Map colour/decoration drain state dies with the connection.
    map_holders()
        .lock_unpoison()
        .retain(|holder, _| holder.0 != eid);
    debug_sample_subscribers().remove(&eid);
    last_client_pongs().remove(&eid);
    client_abilities_flying().remove(&eid);
    seen_advancement_state().lock_unpoison().remove(&eid);
    combat_sessions().remove(&eid);
    reconfigure_acked().remove(&eid);
    reconfigure_pending()
        .remove(&eid);
    // A disconnecting player drops both sides of `ServerPlayer.camera`: the
    // entry naming their own view and any spectator still watching them.
    {
        let mut cams = spectator_cameras();
        cams.remove(&eid);
        cams.retain(|_, target| *target != eid);
    }
}

/// The disconnect teardown, run once by `ConnectionCleanupGuard`'s `Drop`:
/// whether the connection loop ends cleanly or unwinds through a panic, the
/// guard's scope ending runs the whole sequence — item merge-back, the
/// inventory/position save, open-window release, client-list removal, the
/// per-eid sweep, mount/lead detach and the destroy/info broadcasts. The
/// steps are individually idempotent so a partial run followed by
/// `forget_live_client`'s sweep can never strand state.
struct ConnectionCleanupGuard {
    client: Option<Arc<Client>>,
    peer: String,
    login: Option<connection_limits::LoginGuard>,
}

impl ConnectionCleanupGuard {
    /// Arm the guard the moment the client joins the online list: from then on
    /// the end of the handler's scope — clean exit or panic unwind alike —
    /// runs `disconnect_cleanup` exactly once.
    fn new(
        client: Arc<Client>,
        peer: &str,
        login: connection_limits::LoginGuard,
    ) -> Self {
        Self {
            client: Some(client),
            peer: peer.to_owned(),
            login: Some(login),
        }
    }
}

impl std::ops::Drop for ConnectionCleanupGuard {
    fn drop(&mut self) {
        let Some(client) = self.client.take() else {
            return;
        };
        if std::thread::panicking() {
            // Mid-unwind a second panic would abort the process: run the
            // teardown under its own isolation and let `forget_live_client`'s
            // residual sweep in `handle` cover anything it could not finish.
            let peer = self.peer.clone();
            let cleanup_client = Arc::clone(&client);
            let login = &mut self.login;
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                disconnect_cleanup_with_login(&cleanup_client, &peer, login);
            }));
        } else {
            disconnect_cleanup_with_login(&client, &self.peer, &mut self.login);
        }
        client.close_play_writer();
    }
}

/// `AxeItem`/`HoeItem`/`ShovelItem`/`HoneycombItem.useOn`: strip, scrape,
/// wax-off, till, flatten, campfire extinguish and copper waxing all reduce
/// to the jar-extracted [`megu_core::dye_and_items::tool_block_transform`]
/// table plus the shared block-write/sound/damage mechanics — no per-pair
/// literals live here. `WaxSign` is owned earlier by `use_sign_item`, and the
/// shears/flint rows belong to their own arms, so only the swap and
/// extinguish results are applied. `place` is the handler's gated write
/// (mod veto, claim check, adventure predicate, block audit).
fn try_tool_block_use(
    me: &Arc<Client>,
    dim: DimId,
    pos: BlockPos,
    face: i64,
    held_slot: i16,
    seq: i64,
    place: &dyn Fn(BlockPos, u32) -> bool,
) -> bool {
    use megu_core::dye_and_items::{tool_block_transform, ToolAction};
    let menu_slot = held_player_menu_slot(held_slot);
    let stack = me
        .inv_guard()
        .get(&menu_slot)
        .cloned();
    let Some((item, _, _)) = stack else {
        return false;
    };
    let Some(item_name) = item_to_name(item) else {
        return false;
    };
    let Some(reg) = block_registry::breg() else {
        return false;
    };
    let clicked = block_at_dim(dim, pos.0, pos.1, pos.2);
    let Some(result) = tool_block_transform(item_name, reg.name_of(clicked)) else {
        return false;
    };
    // Vanilla `ShovelItem.useOn` and `HoeItem.onlyIfAirAbove` reject `Direction.DOWN` (face 0).
    if face == 0
        && matches!(
            result.action,
            ToolAction::Flatten | ToolAction::ExtinguishCampfire | ToolAction::Till
        )
    {
        return false;
    }
    let sound = match result.action {
        ToolAction::Strip => "item.axe.strip",
        ToolAction::ScrapeCopper => "item.axe.scrape",
        ToolAction::UnwaxCopper => "item.axe.wax_off",
        ToolAction::Till => "item.hoe.till",
        ToolAction::Flatten => "item.shovel.flatten",
        ToolAction::ExtinguishCampfire => "block.fire.extinguish",
        ToolAction::WaxCopper => "item.honeycomb.wax_on",
        _ => return false,
    };
    // Vanilla's `onlyIfAirAbove` gate (till/flatten): the transform applies
    // only with air in the cell above the clicked block. A denied transform
    // still consumes the click, as `useOn` PASS -> `use` PASS does.
    if result.requires_air_above {
        let above = block_at_dim(dim, pos.0, pos.1 + 1, pos.2);
        if !reg.is_air(above) {
            let _ = send_packet(
                &mut me.sock.lock_unpoison(),
                0x05,
                ack(seq),
            );
            return true;
        }
    }
    let new_state = if result.action == ToolAction::ExtinguishCampfire {
        reg.with_prop(clicked, "lit", "false")
    } else {
        let Some(name) = result.result_block else {
            return false;
        };
        let Some(mut st) = name_to_state(name) else {
            return false;
        };
        // Carry the properties both states share: `axis` on stripped
        // logs/stems/hyphae and `waterlogged` on copper and the path family.
        if let (Some(old_props), Some(new_props)) =
            (reg.properties_of(clicked), reg.properties_of(st))
        {
            let kept: std::collections::HashSet<&str> =
                new_props.iter().map(|(key, _)| key.as_str()).collect();
            for (key, value) in old_props {
                if kept.contains(key.as_str()) {
                    st = reg.with_prop(st, &key, &value);
                }
            }
        }
        st
    };
    if !place(pos, new_state) {
        let _ = send_packet(
            &mut me.sock.lock_unpoison(),
            0x05,
            ack(seq),
        );
        return true;
    }
    if let Some(drop) = result.bonus_drop {
        drop_live_stack_dim(
            dim,
            (
                pos.0 as f64 + 0.5,
                pos.1 as f64 + 1.0,
                pos.2 as f64 + 0.5,
            ),
            (name_to_item(drop).unwrap_or(0), 1, Vec::new()),
        );
    }
    play_world_sound(
        dim,
        sound,
        SOUND_SOURCE_BLOCKS,
        pos.0 as f64 + 0.5,
        pos.1 as f64 + 0.5,
        pos.2 as f64 + 0.5,
        1.0,
        1.0,
    );
    // `HoneycombItem.useOn`: consumes 1 honeycomb in survival; axe/hoe/shovel
    // transforms use `hurtAndBreak(1, ...)`. Creative takes neither.
    if me.gm.get() != 1 {
        if result.action == ToolAction::WaxCopper {
            consume_one_item(me, menu_slot);
        } else {
            damage_inv_slot(me, menu_slot);
            inventory_slot_resync(me, menu_slot);
        }
    }
    let _ = send_packet(
        &mut me.sock.lock_unpoison(),
        0x05,
        ack(seq),
    );
    true
}

fn use_air_item_from_hand(me: &Arc<Client>, hotbar: i16, hand: i64, seq: i64) {
    if me.is_spectator() {
        let _ = send_packet(&mut me.sock.lock_unpoison(), 0x05, ack(seq));
        return;
    }
    let held = if hand == 1 { OFFHAND_USE_INDEX } else { hotbar };
    if !try_use_ender_eye(me, held, seq) {
        note_item_use_start(me);
        air_use_item(me, hotbar, seq, Some(hand), false);
    }
}

fn play_c2s_use_item_for_hand(cx: &mut PlayPacketContext<'_>, body: &[u8]) -> PlayPacketControl {
    let me = Arc::clone(cx.me);
    with_inventory_resync(&me, || play_c2s_use_item_for_hand_inner(cx, body))
}

fn play_c2s_use_item_for_hand_inner(
    cx: &mut PlayPacketContext<'_>,
    body: &[u8],
) -> PlayPacketControl {
    let mut rest = body;
    let Some(hand @ (0 | 1)) = read_varint(&mut rest) else {
        return PlayPacketControl::Skip;
    };
    let seq = read_varint(&mut rest).unwrap_or(0);
    if !cx.me.is_spectator() {
        // Universal item-use seam: `UseItemCallback` /
        // `PlayerInteractEvent.RightClickItem` as one verdict word, checked
        // before either hand's vanilla body (the main hand's lives in
        // `play_c2s_use_item`). An unmodded server pays one relaxed gate load
        // and dispatches nothing; `Consume` and `Cancel` both mean the client
        // gets the sequence acked without a vanilla use.
        let dim = *cx.me.dim_guard();
        let slot = if hand == 1 { OFFHAND_MENU_SLOT } else { held_player_menu_slot(*cx.held_slot) };
        let held_item = cx
            .me
            .inv_guard()
            .get(&slot)
            .map_or(0, |stack| stack.0);
        if live_mod_dispatch_item_use_pre(dim, held_item, u8::try_from(hand).unwrap_or(0), cx.me.eid)
            != LIVE_HOOK_PASS
        {
            let _ = send_packet(&mut cx.me.sock.lock_unpoison(), 0x05, ack(seq));
            return PlayPacketControl::Handled;
        }
    }
    if hand == 0 && !cx.me.is_spectator() {
        return play_c2s_use_item(cx, body);
    }
    if !cx.me.is_spectator() {
        let item = cx.me.inv_guard()
            .get(&OFFHAND_MENU_SLOT).map(|stack| stack.0);
        if item.is_some_and(|item| item_to_name(item) == Some("written_book")) {
            if let Some((id, payload)) = encode_play_open_book(hand as u8) {
                let _ = send_packet(&mut cx.me.sock.lock_unpoison(), id, payload);
            }
        }
    }
    use_air_item_from_hand(cx.me, *cx.held_slot, hand, seq);
    PlayPacketControl::Handled
}

fn skip_block_use(me: &Client, hotbar: i16) -> bool {
    if !me.sneaking.get() {
        return false;
    }
    let inv = me.inv_guard();
    [held_player_menu_slot(hotbar), OFFHAND_MENU_SLOT]
        .iter()
        .any(|slot| inv.get(slot).is_some_and(|stack| stack.0 != 0 && stack.1 > 0))
}

// ---------- container lids, cake, flower pots and bells ----------
//
// Verified with `javap -p -c` against the pinned 1.21.1 jar (obfuscated names
// from `/tmp/client_mappings.txt`):
//   dmy.a(dtc,dcw,jd,drr)   ShulkerBoxBlock.canOpen
//   ckj.a(FLji;FF)Lewx;      Shulker.getProgressDeltaAabb
//   drr.a(I,cuq,ji)Z         ShulkerBoxBlockEntity.canPlaceItemThroughFace
//   cro.a(cuq)Z              ShulkerBoxSlot.mayPlace
//   dgk.a(dcx,jd,dtc,cmx)    CakeBlock.eat
//   dgo.a(dtc,dcw,jd,cmx,ewy) CandleCakeBlock.useWithoutItem
//   djb.a(cuq,dtc,dcw,jd,cmx,bqq,ewy) FlowerPotBlock.useItemOn
//   djb.a(dtc,dcw,jd,cmx,ewy) FlowerPotBlock.useWithoutItem
//   dfu.a(dcw,dtc,ewy,cmx,Z) BellBlock.onHit
//   dfu.a(bsr,dcw,jd,ji)Z    BellBlock.attemptToRing
//   dfu.a(dtc,ji,D)Z         BellBlock.isProperHit

/// `Direction.get3DDataValue()` for a 1.21.1 `facing` property value. The order
/// is the same one [`FACE_OFF`] and the protocol's face field use.
fn facing_3d_index(facing: &str) -> Option<usize> {
    match facing {
        "down" => Some(0),
        "up" => Some(1),
        "north" => Some(2),
        "south" => Some(3),
        "west" => Some(4),
        "east" => Some(5),
        _ => None,
    }
}

/// `Shulker.getProgressDeltaAabb(float, Direction, float, float)`: the unit cube
/// grown along `step` by the larger progress, then contracted back from the far
/// side by the smaller one. `AABB.expandTowards` only moves the side an offset
/// points at and `AABB.contract` only pulls the opposite side in, so each axis
/// is decided by the sign of its own offset.
fn shulker_progress_delta_aabb(
    max_lid_open: f32,
    step: [i32; 3],
    from_progress: f32,
    to_progress: f32,
) -> ([f64; 3], [f64; 3]) {
    let size = f64::from(max_lid_open);
    // `Math.max(from, to)` / `Math.min(from, to)`.
    let grown = f64::from(from_progress.max(to_progress));
    let shrunk = f64::from(from_progress.min(to_progress));
    let mut min = [0.0f64; 3];
    let mut max = [size; 3];
    for (axis, side) in step.iter().enumerate() {
        let grow = f64::from(*side) * grown * size;
        if grow < 0.0 {
            min[axis] += grow;
        } else if grow > 0.0 {
            max[axis] += grow;
        }
        let shrink = -f64::from(*side) * (1.0 + shrunk) * size;
        if shrink < 0.0 {
            min[axis] -= shrink;
        } else if shrink > 0.0 {
            max[axis] -= shrink;
        }
    }
    (min, max)
}

/// `ShulkerBoxBlock.canOpen` for a box in the `CLOSED` animation status, the
/// only status this server models: `level.noCollision` over the lid-opening box
/// `Shulker.getProgressDeltaAabb(1.0F, facing, 0.0F, 0.5F).move(pos).deflate(1.0E-6)`.
/// A half-open lid short-circuits to `true` in vanilla and never reaches here.
fn shulker_lid_unobstructed(dim: DimId, (x, y, z): BlockPos, facing: usize) -> bool {
    let (dx, dy, dz) = FACE_OFF[facing];
    let (min, max) = shulker_progress_delta_aabb(1.0, [dx, dy, dz], 0.0, 0.5);
    // `AABB.move(BlockPos)` then `AABB.deflate(1.0E-6D)`, which pulls each face
    // in by the epsilon instead of scaling the box.
    const EPSILON: f64 = 1.0e-6;
    let lo = [
        f64::from(x) + min[0] + EPSILON,
        f64::from(y) + min[1] + EPSILON,
        f64::from(z) + min[2] + EPSILON,
    ];
    let hi = [
        f64::from(x) + max[0] - EPSILON,
        f64::from(y) + max[1] - EPSILON,
        f64::from(z) + max[2] - EPSILON,
    ];
    // Every read is in the box's own dimension: `Level.noCollision` is a
    // per-level query and the shulker never consults the Overworld.
    !any_block_collision_box_dim(dim, lo, hi)
}

/// [`shulker_lid_unobstructed`] with the box's `facing` property resolved
/// through the registry. A state that names no direction cannot be a shulker
/// box, so it answers `true` and leaves the decision to the caller's own gate.
fn shulker_box_can_open(dim: DimId, pos: BlockPos, state: u32) -> bool {
    let Some(reg) = breg() else {
        return true;
    };
    let Some(facing) = reg.get_prop(state, "facing") else {
        return true;
    };
    match facing_3d_index(&facing) {
        Some(index) => shulker_lid_unobstructed(dim, pos, index),
        None => true,
    }
}

// `ShulkerBoxSlot.mayPlace` -> `Item.canFitInsideContainerItems`, overridden by
// `BlockItem` to `!(block instanceof ShulkerBoxBlock)`;
// `ShulkerBoxBlockEntity.canPlaceItemThroughFace` asks the same question the
// other way round (`!(Block.byItem(stack.getItem()) instanceof ShulkerBoxBlock)`).
// Both vanilla gates therefore reduce to one rule: a shulker box container takes
// any item except a shulker box block item. The slot-put, shift-click and
// `QuickMove` call sites are all in `play_protocol_inventory.rs`
// (`play_c2s_window_click*`) and the live-menu click is in `menus_and_items.rs`;
// every one of them asks [`shulker_menu_slot_accepts`] before it moves a stack
// into an open container.

/// The one rule both vanilla gates share: a Shulker Box container accepts every
/// item except a shulker box block item, so a box can never be nested.
fn shulker_menu_slot_accepts(item: i64) -> bool {
    !shulker_box_item(item)
}

/// `CakeBlock.MAX_BITES`: slices are `bites` 0..=6, and eating the slice at 6
/// removes the block instead of advancing the property.
const CAKE_MAX_BITES: u8 = 6;
/// `CakeBlock.eat`'s `FoodData.eat(2, 0.1F)`: `+2` food and, because `eat` adds
/// `food * saturationModifier * 2.0F`, `2 * 0.1 * 2 = 0.4` saturation.
const CAKE_SLICE_FOOD: i32 = 2;
const CAKE_SLICE_SATURATION: f32 = 0.4;

/// `Player.canEat(false)`: `abilities.invulnerable || foodData.needsFood()`.
/// Creative is the only invulnerable mode that reaches this path — a spectator
/// never gets past the interaction gate above — and `needsFood` is `food < 20`.
fn player_can_eat(me: &Client) -> bool {
    me.gm.get() == 1
        || me.hunger_guard().food < 20
}

/// The `minecraft:cake` state carrying `bites`. `CandleCakeBlock.useWithoutItem`
/// feeds `CakeBlock.eat` a fresh `Blocks.CAKE.defaultBlockState()`, so a candle
/// cake always lands on `cake[bites=1]` rather than on a candle-cake state.
fn cake_state_with_bites(reg: &crate::block_registry::BReg, bites: u8) -> u32 {
    let base = reg.state_of("minecraft:cake", None);
    reg.with_prop(base, "bites", &bites.to_string())
}

/// `true` for `minecraft:candle_cake` and each dyed `*_candle_cake`.
fn candle_cake_named(name: &str) -> bool {
    name == "minecraft:candle_cake" || name.ends_with("_candle_cake")
}

/// `CakeBlock.useItemOn`: placing any `*candle` onto an uneaten `cake[bites=0]`
/// converts the block in place into the matching `minecraft:*candle_cake[lit=false]`
/// resolved directly from the block registry, plays `block.cake.add_candle`,
/// and consumes one candle in non-creative mode.
fn try_place_candle_on_cake(
    me: &Arc<Client>,
    dim: DimId,
    pos: BlockPos,
    clicked: u32,
    held_slot: i16,
) -> bool {
    let Some(reg) = breg() else {
        return false;
    };
    if reg.name_of(clicked) != "minecraft:cake"
        || reg.get_prop(clicked, "bites").as_deref() != Some("0")
    {
        return false;
    }
    let held_item = me
        .inv_guard()
        .get(&held_player_menu_slot(held_slot))
        .map(|stack| stack.0)
        .unwrap_or(0);
    let Some(held_name) = item_to_name(held_item) else {
        return false;
    };
    if held_name != "candle" && !held_name.ends_with("_candle") {
        return false;
    }
    let cake_name = format!("minecraft:{held_name}_cake");
    if !candle_cake_named(&cake_name) {
        return false;
    }
    let base = reg.state_of(&cake_name, None);
    if base == 0 {
        return false;
    }
    let (x, y, z) = pos;
    if !can_player_modify_block(dim, x, z, &me.name, client_permission_level(me)) {
        return true;
    }
    let next = reg.with_prop(base, "lit", "false");
    if set_block_if_dim(dim, x, y, z, next, Some(clicked)) {
        note_block_update_dim(dim, x, y, z, next);
        play_world_sound(
            dim,
            "block.cake.add_candle",
            SOUND_SOURCE_BLOCKS,
            f64::from(x) + 0.5,
            f64::from(y) + 0.5,
            f64::from(z) + 0.5,
            1.0,
            1.0,
        );
        consume_one_held_item(me, held_slot);
    }
    true
}

/// `CakeBlock.useWithoutItem` -> `CakeBlock.eat`, plus the candle that
/// `CandleCakeBlock.useWithoutItem` removes after a successful slice. Returns
/// true when the click was consumed, including the `canEat` rejection that
/// vanilla answers with `PASS` but which must not fall through to placement.
fn try_eat_cake(me: &Arc<Client>, dim: DimId, pos: BlockPos, state: u32) -> bool {
    let Some(reg) = breg() else {
        return false;
    };
    let name = reg.name_of(state);
    let candle_cake = candle_cake_named(name);
    if !candle_cake && name != "minecraft:cake" {
        return false;
    }
    let bites = if candle_cake {
        0
    } else {
        reg.get_prop(state, "bites")
            .and_then(|value| value.parse::<u8>().ok())
            .unwrap_or(0)
    };
    if !player_can_eat(me) {
        return false;
    }
    let (x, y, z) = pos;
    if !can_player_modify_block(dim, x, z, &me.name, client_permission_level(me)) {
        return true;
    }
    // `FoodData.eat(int, float)` raises food first and caps saturation at the
    // resulting food level. Food is locked before saturation everywhere else in
    // the tick, and this path keeps that order.
    {
        let mut hunger = me.hunger_guard();
        hunger.food = (hunger.food + CAKE_SLICE_FOOD).min(20);
        hunger.sat = (hunger.sat + CAKE_SLICE_SATURATION).min(hunger.food as f32);
    }
    let pkt = me.health_pkt();
    {
        let mut sock = me.sock.lock_unpoison();
        let _ = send_packet(&mut sock, 0x5d, pkt);
    }
    let next = if bites < CAKE_MAX_BITES {
        cake_state_with_bites(reg, bites + 1)
    } else {
        0
    };
    if !set_block_if_dim(dim, x, y, z, next, Some(state)) {
        return true;
    }
    note_block_update_dim(dim, x, y, z, next);
    if candle_cake {
        // `CandleCakeBlock.eat` calls `dropResources(state, level, pos)`,
        // spawning the candle as a world item entity with default pickup delay.
        if let Some(candle) = name.strip_suffix("_cake").and_then(name_to_item) {
            drop_spawn_in_dim(
                dim,
                DropSpawn {
                    x: f64::from(x) + 0.5,
                    y: f64::from(y) + 0.5,
                    z: f64::from(z) + 0.5,
                    item: candle,
                    cnt: 1,
                    comps: Vec::new(),
                    age: 0,
                    target: None,
                    thrower: None,
                },
            );
        }
    }
    true
}

/// Deterministic per-position randomness for use-path drops and the dragon
/// egg teleport scan. Vanilla draws from `Level.random`; the use path has no
/// RNG stream, so a mix of the cell and the game tick stands in — the values
/// only pick *which* valid offset/size, never whether the interaction lands.
fn use_random(dim: DimId, x: i32, y: i32, z: i32, salt: u64) -> u64 {
    let seed = (x as u64)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (y as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
        ^ (z as u64).wrapping_mul(0x1656_67B1_9E37_79F9)
        ^ salt
        ^ u64::from(dim.raw()) << 56
        ^ (TICK.load(Ordering::Relaxed)) << 17;
    crate::generation_math::fastutil_mix64(seed)
}

/// `Player.getDirection()` horizontal facing as a block-state direction name,
/// from the yaw carried in `Client.pos`. `Direction.fromYRot` maps
/// `floor(yaw * 4 / 360 + 0.5) & 3` onto south/west/north/east.
fn player_facing_name(me: &Client) -> &'static str {
    let yaw = me
        .pos_guard()
        .3;
    ["south", "west", "north", "east"]
        [(yaw.rem_euclid(360.0) * 4.0 / 360.0 + 0.5).floor() as usize & 3]
}

include!("survival_block_parity.rs");

