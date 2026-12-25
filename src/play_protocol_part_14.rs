// SPDX-License-Identifier: LGPL-3.0-or-later

/// Every enabled datapack's recipe files as `(entry-path, body)` in the same
/// order `reload_datapacks` feeds `read_entry`: the vanilla JAR base pack
/// first when `datapacks/vanilla` is absent, then the enabled packs in
/// `datapack_order` rank.
fn update_recipe_files() -> Vec<(String, String)> {
    let base = std::path::Path::new(DATAPACK_DIRECTORY);
    let disabled = disabled_datapacks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let mut sources = datapack_sources(base);
    {
        let order = datapack_order()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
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
    static CACHE: OnceLock<Mutex<(u64, Vec<u8>)>> = OnceLock::new();
    let revision = CONTENT_REVISION.load(Ordering::Acquire);
    let mut cache = CACHE
        .get_or_init(|| Mutex::new((u64::MAX, Vec::new())))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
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
    static CACHE: OnceLock<Mutex<(u64, HashMap<String, PlaceableRecipe>)>> = OnceLock::new();
    let revision = CONTENT_REVISION.load(Ordering::Acquire);
    let mut cache = CACHE
        .get_or_init(|| Mutex::new((u64::MAX, HashMap::new())))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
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
    inv: &HashMap<i16, Stack>,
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
    } else if place.window_id == 3 && *me.open_table.lock().unwrap_or_else(|e| e.into_inner()) {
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
        .lock()
        .unwrap_or_else(|e| e.into_inner())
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
        let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
        let mut grid = if grid_is_3x3 {
            me.craft9.lock().unwrap_or_else(|e| e.into_inner())
        } else {
            me.craft.lock().unwrap_or_else(|e| e.into_inner())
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
        if grid_is_3x3 {
            me.craft9.lock().unwrap_or_else(|e| e.into_inner()).clone()
        } else {
            me.craft.lock().unwrap_or_else(|e| e.into_inner()).clone()
        },
        me.inv.lock().unwrap_or_else(|e| e.into_inner()).clone(),
    );
    let result = if grid_is_3x3 {
        craft3_result(&grid)
    } else {
        craft_result(&grid)
    }
    .unwrap_or((0, 0, Vec::new()));
    let wid = place.window_id as u8;
    let mut sock = me.sock.lock().unwrap_or_else(|e| e.into_inner());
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

