// SPDX-License-Identifier: LGPL-3.0-or-later
fn anvil_saved_tick_nbt(
    id: &str,
    pos: (i32, i32, i32),
    delay_game_ticks: i64,
    priority: i8,
) -> AnvilNbt {
    let delay = if delay_game_ticks < i64::from(i32::MIN) {
        i32::MIN
    } else if delay_game_ticks > i64::from(i32::MAX) {
        i32::MAX
    } else {
        delay_game_ticks as i32
    };
    anvil_obj(&[
        ("i", anvil_s(id)),
        ("p", AnvilNbt::Int(i32::from(priority))),
        ("t", AnvilNbt::Int(delay)),
        ("x", AnvilNbt::Int(pos.0)),
        ("y", AnvilNbt::Int(pos.1)),
        ("z", AnvilNbt::Int(pos.2)),
    ])
}
fn anvil_tick_priority(value: i32) -> i8 { value.clamp(-3, 3) as i8 }
fn anvil_game_delay_from_due(due: i64, now_server: i64) -> i64 {
    due.saturating_sub(now_server).saturating_mul(i64::from(GAME_TICKS_PER_TICK))
}
fn anvil_server_delay_from_game_ticks(delay_game: i64) -> i64 {
    let per_tick = i64::from(GAME_TICKS_PER_TICK).max(1);
    if delay_game > 0 {
        (delay_game + per_tick - 1) / per_tick
    } else if delay_game < 0 {
        delay_game / per_tick
    } else {
        0
    }
}
static ANVIL_BLOCK_TICKS_AUTHORITATIVE: OnceLock<Mutex<HashSet<DimChunkKey>>> =
    OnceLock::new();
static ANVIL_FLUID_TICKS_AUTHORITATIVE: OnceLock<Mutex<HashSet<DimChunkKey>>> =
    OnceLock::new();
fn anvil_block_ticks_authoritative() -> &'static Mutex<HashSet<DimChunkKey>> {
    ANVIL_BLOCK_TICKS_AUTHORITATIVE.get_or_init(Mutex::default)
}
fn anvil_fluid_ticks_authoritative() -> &'static Mutex<HashSet<DimChunkKey>> {
    ANVIL_FLUID_TICKS_AUTHORITATIVE.get_or_init(Mutex::default)
}
fn anvil_live_block_ticks_for_chunk(dim: DimId, cx: i32, cz: i32) -> Vec<AnvilNbt> {
    if dim != DimId::Overworld {
        return Vec::new();
    }
    let Some(reg) = breg() else { return Vec::new() };
    let now = TICK_IDX.load(Ordering::Relaxed) as i64;
    let ticks = anvil_lock(block_ticks())
        .peek_due(i64::MAX, usize::MAX, |chunk| chunk == (cx, cz));
    ticks
        .into_iter()
        .map(|tick| {
            anvil_saved_tick_nbt(
                reg.name_of(tick.block),
                tick.pos,
                anvil_game_delay_from_due(tick.due, now),
                tick.priority,
            )
        })
        .collect()
}
fn anvil_fluid_tick_id(name: &str) -> Option<u32> {
    match name {
        "minecraft:water" => Some(0),
        "minecraft:flowing_water" => Some(1),
        "minecraft:lava" => Some(2),
        "minecraft:flowing_lava" => Some(3),
        _ => None,
    }
}
fn anvil_fluid_tick_name(block: u32) -> Option<&'static str> {
    match block {
        0 => Some("minecraft:water"),
        1 => Some("minecraft:flowing_water"),
        2 => Some("minecraft:lava"),
        3 => Some("minecraft:flowing_lava"),
        _ => None,
    }
}
fn anvil_has_fluid_owner(dim: DimId) -> bool {
    if dim == DimId::Overworld {
        GENERATED_FLUID_OWNER.get().is_some()
    } else {
        DIM_GENERATED_FLUID_OWNERS
            .get()
            .is_some_and(|owners| anvil_lock(owners).contains_key(&dim))
    }
}
fn anvil_live_fluid_ticks_for_chunk(dim: DimId, cx: i32, cz: i32) -> Vec<AnvilNbt> {
    if !anvil_has_fluid_owner(dim) {
        return Vec::new();
    }
    let now = TICK_IDX.load(Ordering::Relaxed) as i64;
    let ticks = with_fluid_owner(dim, |owner| {
        owner.queue.peek_due(i64::MAX, usize::MAX, |chunk| chunk == (cx, cz))
    });
    ticks
        .into_iter()
        .filter_map(|tick| {
            let name = anvil_fluid_tick_name(tick.block)?;
            Some(anvil_saved_tick_nbt(
                name,
                tick.pos,
                anvil_game_delay_from_due(tick.due, now),
                tick.priority,
            ))
        })
        .collect()
}
fn anvil_apply_chunk_ticks(
    dim: DimId,
    cx: i32,
    cz: i32,
    fields: &mut std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt>,
) {
    let block_key = crate::nbt::NbtString::text("block_ticks");
    let fluid_key = crate::nbt::NbtString::text("fluid_ticks");
    let has_block = fields.contains_key(&block_key);
    let has_fluid = fields.contains_key(&fluid_key);
    let live_block = anvil_live_block_ticks_for_chunk(dim, cx, cz);
    let auth_block = anvil_lock(anvil_block_ticks_authoritative()).contains(&(dim, cx, cz));
    if dim == DimId::Overworld {
        if !live_block.is_empty() || auth_block || !has_block {
            anvil_put(fields, "block_ticks", anvil_list(live_block));
        }
    } else if !has_block {
        anvil_put(fields, "block_ticks", anvil_list(Vec::new()));
    }
    let live_fluid = anvil_live_fluid_ticks_for_chunk(dim, cx, cz);
    let auth_fluid = anvil_lock(anvil_fluid_ticks_authoritative()).contains(&(dim, cx, cz));
    if !live_fluid.is_empty() || auth_fluid || !has_fluid {
        anvil_put(fields, "fluid_ticks", anvil_list(live_fluid));
    }
}
fn anvil_restore_chunk_scheduled_ticks(dim: DimId, cx: i32, cz: i32, root: &AnvilNbt) {
    let now = TICK_IDX.load(Ordering::Relaxed) as i64;
    if dim == DimId::Overworld {
        let mut restored = 0usize;
        if let (Some(reg), Some(list)) =
            (breg(), root.get("block_ticks").and_then(AnvilNbt::list))
        {
            let mut queue = anvil_lock(block_ticks());
            for entry in list {
                let (Some(id), Some(x), Some(y), Some(z), Some(delay)) = (
                    anvil_str(entry, "i"),
                    anvil_i32(entry, "x"),
                    anvil_i32(entry, "y"),
                    anvil_i32(entry, "z"),
                    anvil_i32(entry, "t"),
                ) else {
                    continue;
                };
                if (x >> 4, z >> 4) != (cx, cz) {
                    continue;
                }
                let Some(block) = reg.checked_state(&id, &[]) else { continue };
                let due = now.saturating_add(anvil_server_delay_from_game_ticks(i64::from(delay)));
                let sub_order = BLOCK_TICK_ORDER.fetch_add(1, Ordering::Relaxed);
                if queue.schedule(scheduled_ticks::ScheduledTick {
                    pos: (x, y, z),
                    block,
                    due,
                    priority: anvil_tick_priority(anvil_i32(entry, "p").unwrap_or(0)),
                    sub_order,
                }) {
                    restored += 1;
                }
            }
        }
        if restored > 0 {
            anvil_lock(anvil_block_ticks_authoritative()).insert((dim, cx, cz));
        }
    }
    let mut fluid_entries = Vec::new();
    if let Some(list) = root.get("fluid_ticks").and_then(AnvilNbt::list) {
        for entry in list {
            let Some(id) = anvil_str(entry, "i").and_then(|name| anvil_fluid_tick_id(&name))
            else {
                continue;
            };
            let (Some(x), Some(y), Some(z), Some(delay)) = (
                anvil_i32(entry, "x"),
                anvil_i32(entry, "y"),
                anvil_i32(entry, "z"),
                anvil_i32(entry, "t"),
            ) else {
                continue;
            };
            if (x >> 4, z >> 4) != (cx, cz) {
                continue;
            }
            fluid_entries.push((
                (x, y, z),
                id,
                anvil_server_delay_from_game_ticks(i64::from(delay)),
                anvil_tick_priority(anvil_i32(entry, "p").unwrap_or(0)),
            ));
        }
    }
    if !fluid_entries.is_empty() {
        with_fluid_owner(dim, |owner| {
            for (pos, block, delay, priority) in fluid_entries {
                owner.owned.insert(pos);
                let sub_order = owner.next_order;
                owner.next_order += 1;
                owner.queue.schedule(scheduled_ticks::ScheduledTick {
                    pos,
                    block,
                    due: now.saturating_add(delay),
                    priority,
                    sub_order,
                });
            }
        });
        anvil_lock(anvil_fluid_ticks_authoritative()).insert((dim, cx, cz));
    }
}
fn anvil_chunk_to_nbt(dim: DimId, chunk: &AnvilChunk, y_pos: i32) -> AnvilNbt {
    let sections: Vec<AnvilNbt> = chunk.sections.iter().map(anvil_section_to_nbt).collect();
    let mut root = anvil_obj(&[
        ("DataVersion", AnvilNbt::Int(chunk.data_version)),
        ("xPos", AnvilNbt::Int(chunk.cx)),
        ("zPos", AnvilNbt::Int(chunk.cz)),
        ("yPos", AnvilNbt::Int(y_pos)),
        (
            "Status",
            anvil_s(if chunk.status.is_empty() { "minecraft:full" } else { &chunk.status }),
        ),
        ("sections", anvil_list(sections)),
        ("block_entities", anvil_list(chunk.block_entities.clone())),
    ]);
    if let AnvilNbt::Compound(fields) = &mut root {
        let preserved =
            anvil_lock(anvil_chunk_preserved()).get(&(dim, chunk.cx, chunk.cz)).cloned();
        if let Some(extras) = preserved {
            for (key, value) in extras {
                fields.entry(key).or_insert(value);
            }
        }
        if let Some(heightmaps) = anvil_heightmaps(dim, &chunk.sections) {
            anvil_put(fields, "Heightmaps", heightmaps);
        }
        anvil_apply_chunk_ticks(dim, chunk.cx, chunk.cz, fields);
    }
    root
}
fn anvil_recipe_book_page_fields(cat: RecipeBookCategory) -> (&'static str, &'static str) {
    match cat {
        RecipeBookCategory::Crafting => ("isGuiOpen", "isFilteringCraftable"),
        RecipeBookCategory::Furnace => ("isFurnaceGuiOpen", "isFurnaceFilteringCraftable"),
        RecipeBookCategory::BlastFurnace => (
            "isBlastingFurnaceGuiOpen",
            "isBlastingFurnaceFilteringCraftable",
        ),
        RecipeBookCategory::Smoker => ("isSmokerGuiOpen", "isSmokerFilteringCraftable"),
    }
}
fn anvil_recipe_book_nbt(book: &PlayerRecipeBook) -> AnvilNbt {
    let mut pairs: Vec<(&str, AnvilNbt)> = Vec::new();
    for cat in RecipeBookCategory::ALL {
        let (open_key, filter_key) = anvil_recipe_book_page_fields(cat);
        let page = book.settings.pages[cat.id() as usize];
        pairs.push((open_key, AnvilNbt::Byte(i8::from(page.gui_open))));
        pairs.push((filter_key, AnvilNbt::Byte(i8::from(page.filtering_craftable))));
    }
    pairs.push((
        "recipes",
        anvil_list(book.unlocked.iter().map(|id| anvil_s(id)).collect()),
    ));
    pairs.push((
        "toBeDisplayed",
        anvil_list(book.displayed.iter().map(|id| anvil_s(id)).collect()),
    ));
    anvil_obj(&pairs)
}
fn anvil_recipe_book_has_schema(tag: &AnvilNbt) -> bool {
    matches!(tag, AnvilNbt::Compound(_))
        && (tag.get("recipes").is_some() || tag.get("toBeDisplayed").is_some())
}
fn anvil_recipe_book_string_list(tag: &AnvilNbt, key: &str) -> Vec<String> {
    tag.get(key)
        .and_then(AnvilNbt::list)
        .map(|list| list.iter().filter_map(anvil_str_of).collect())
        .unwrap_or_default()
}
fn anvil_recipe_book_from_nbt(tag: &AnvilNbt) -> PlayerRecipeBook {
    let mut book = PlayerRecipeBook::default();
    for cat in RecipeBookCategory::ALL {
        let (open_key, filter_key) = anvil_recipe_book_page_fields(cat);
        book.settings.set(
            cat,
            anvil_num(tag, open_key, 0) != 0,
            anvil_num(tag, filter_key, 0) != 0,
        );
    }
    book.unlocked = anvil_recipe_book_string_list(tag, "recipes").into_iter().collect();
    book.displayed = anvil_recipe_book_string_list(tag, "toBeDisplayed")
        .into_iter()
        .collect();
    book.displayed.retain(|id| book.unlocked.contains(id));
    book
}
fn anvil_attach_playerdata_extensions(
    uuid: &[u8; 16],
    map: &mut std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt>,
) {
    let seen = saved_player_seen_credits(uuid);
    let seed = saved_player_enchantment_seed(uuid).unwrap_or(0);
    anvil_put(map, "seenCredits", AnvilNbt::Byte(i8::from(seen)));
    anvil_put(map, "XpSeed", AnvilNbt::Int(seed));
    let live = anvil_lock(recipe_books()).get(uuid).cloned();
    if let Some(book) = live {
        anvil_put(map, "recipeBook", anvil_recipe_book_nbt(&book));
    } else if !map.contains_key(&crate::nbt::NbtString::text("recipeBook")) {
        anvil_put(map, "recipeBook", anvil_recipe_book_nbt(&PlayerRecipeBook::default()));
    }
}
fn anvil_apply_playerdata_nbt_extensions(uuid: &[u8; 16], root: &AnvilNbt) {
    set_saved_player_seen_credits(*uuid, anvil_num(root, "seenCredits", 0) != 0);
    let seed = i32::try_from(anvil_num(root, "XpSeed", 0)).ok().filter(|seed| *seed != 0);
    set_saved_player_enchantment_seed(*uuid, seed);
    anvil_lock(recipe_books()).remove(uuid);
    if let Some(book_tag) = root.get("recipeBook") {
        if anvil_recipe_book_has_schema(book_tag) {
            let book = anvil_recipe_book_from_nbt(book_tag);
            if book != PlayerRecipeBook::default() {
                anvil_lock(recipe_books()).insert(*uuid, book);
            }
        }
    }
}
fn anvil_apply_playerdata_extensions(
    uuid: &[u8; 16],
    extras: &std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt>,
) {
    anvil_apply_playerdata_nbt_extensions(uuid, &AnvilNbt::Compound(extras.clone()));
}
static ANVIL_PLAYER_NAMES: OnceLock<Mutex<HashMap<[u8; 16], String>>> = OnceLock::new();
fn anvil_player_names() -> &'static Mutex<HashMap<[u8; 16], String>> {
    ANVIL_PLAYER_NAMES.get_or_init(Mutex::default)
}
#[cfg(test)]
fn anvil_remember_player_name(uuid: [u8; 16], name: &str) {
    anvil_lock(anvil_player_names()).insert(uuid, name.to_owned());
}
fn anvil_player_name_map() -> HashMap<[u8; 16], String> {
    let mut map = anvil_lock(anvil_player_names()).clone();
    for client in client_snapshot() {
        map.insert(client.uuid, client.name.clone());
    }
    {
        let claims = live_claims().lock().unwrap_or_else(|error| error.into_inner());
        for (uuid_text, record) in claims.world.known_players() {
            if let Some(uuid) = playerdata_uuid_of(uuid_text) {
                map.entry(uuid).or_insert_with(|| record.name.clone());
            }
        }
    }
    *anvil_lock(anvil_player_names()) = map.clone();
    map
}
fn anvil_uuid_dashed(uuid: &[u8; 16]) -> String {
    let name = playerdata_file_name(uuid);
    name.strip_suffix(".dat").unwrap_or(&name).to_owned()
}
fn anvil_uuid_json_path(
    world_root: &std::path::Path,
    subdir: &str,
    uuid: &[u8; 16],
) -> std::path::PathBuf {
    world_root.join(subdir).join(format!("{}.json", anvil_uuid_dashed(uuid)))
}
fn anvil_write_bytes_if_changed(path: &std::path::Path, bytes: &[u8]) -> Result<bool, String> {
    if std::fs::read(path).is_ok_and(|existing| existing == bytes) {
        return Ok(false);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    }
    anvil_atomic_write(path, bytes)?;
    Ok(true)
}
fn anvil_stat_type_name(cat: StatCategory) -> Option<String> {
    rbs_protocol_table()
        .registry_name("minecraft:stat_type", cat.id() as u32)
        .map(str::to_owned)
}
fn anvil_stat_type_by_name(name: &str) -> Option<StatCategory> {
    let table = rbs_protocol_table();
    (0..=8).find_map(|id| {
        let cat = StatCategory::from_id(id)?;
        (table.registry_name("minecraft:stat_type", id as u32) == Some(name)).then_some(cat)
    })
}
fn anvil_item_resource_name(item: i64) -> Option<String> {
    let name = item_to_name(item)?;
    if name.contains(':') { Some(name.to_owned()) } else { Some(format!("minecraft:{name}")) }
}
fn anvil_stat_value_name(cat: StatCategory, id: i32) -> Option<String> {
    let table = rbs_protocol_table();
    match cat {
        StatCategory::Mined => u32::try_from(id)
            .ok()
            .and_then(|id| table.registry_name("minecraft:block", id))
            .map(str::to_owned),
        StatCategory::Crafted
        | StatCategory::Used
        | StatCategory::Broken
        | StatCategory::PickedUp
        | StatCategory::Dropped => anvil_item_resource_name(i64::from(id)),
        StatCategory::Killed | StatCategory::KilledBy => {
            entity_spec_by_id(i64::from(id)).map(|spec| spec.name.to_owned())
        }
        StatCategory::Custom => u32::try_from(id)
            .ok()
            .and_then(|id| table.registry_name("minecraft:custom_stat", id))
            .map(str::to_owned),
    }
}
fn anvil_stat_value_id(cat: StatCategory, name: &str) -> Option<i32> {
    let table = rbs_protocol_table();
    match cat {
        StatCategory::Mined => table
            .registry_id("minecraft:block", name)
            .and_then(|id| i32::try_from(id).ok()),
        StatCategory::Crafted
        | StatCategory::Used
        | StatCategory::Broken
        | StatCategory::PickedUp
        | StatCategory::Dropped => name_to_item(name).and_then(|id| i32::try_from(id).ok()),
        StatCategory::Killed | StatCategory::KilledBy => {
            entity_spec_by_name(name).and_then(|spec| i32::try_from(spec.id).ok())
        }
        StatCategory::Custom => table
            .registry_id("minecraft:custom_stat", name)
            .and_then(|id| i32::try_from(id).ok()),
    }
}
fn anvil_stats_json_text(stats: &PlayerStats, data_version: i32) -> String {
    use megu_core::json::JsonValue;
    let mut by_type: std::collections::BTreeMap<String, std::collections::BTreeMap<String, i64>> =
        Default::default();
    for (&(cat, id), value) in &stats.counts {
        let (Some(type_name), Some(value_name)) =
            (anvil_stat_type_name(cat), anvil_stat_value_name(cat, id))
        else {
            eprintln!("[anvil] stats: dropping entry ({cat:?}, {id}) with no registry name");
            continue;
        };
        by_type.entry(type_name).or_default().insert(value_name, i64::from(*value));
    }
    let stats_object = JsonValue::Object(
        by_type
            .into_iter()
            .map(|(type_name, rows)| {
                (
                    type_name,
                    JsonValue::Object(
                        rows.into_iter()
                            .map(|(name, value)| (name, JsonValue::Number(value as f64)))
                            .collect(),
                    ),
                )
            })
            .collect(),
    );
    JsonValue::Object(vec![
        ("stats".to_owned(), stats_object),
        ("DataVersion".to_owned(), JsonValue::Number(f64::from(data_version))),
    ])
    .to_json_string()
}
fn anvil_stats_from_json_text(text: &str) -> Result<PlayerStats, String> {
    use megu_core::json::JsonValue;
    let doc = megu_core::json::parse_json(text)
        .map_err(|error| format!("invalid stats JSON: {error}"))?;
    let Some(stats_obj) = doc.get("stats").and_then(JsonValue::as_object) else {
        return Ok(PlayerStats::new());
    };
    let mut stats = PlayerStats::new();
    for (type_name, rows) in stats_obj {
        let Some(cat) = anvil_stat_type_by_name(type_name) else {
            eprintln!("[anvil] stats: ignoring unknown stat type {type_name}");
            continue;
        };
        let Some(rows) = rows.as_object() else { continue };
        for (value_name, value) in rows {
            let Some(id) = anvil_stat_value_id(cat, value_name) else {
                eprintln!("[anvil] stats: ignoring unknown {type_name} entry {value_name}");
                continue;
            };
            let Some(value) = value.as_i64() else { continue };
            let value = i32::try_from(value)
                .unwrap_or(if value < 0 { i32::MIN } else { i32::MAX });
            stats.increment(cat, id, value);
        }
    }
    Ok(stats)
}
fn anvil_write_stats_json_file(
    world_root: &std::path::Path,
    uuid: &[u8; 16],
    stats: &PlayerStats,
    data_version: i32,
) -> Result<bool, String> {
    let path = anvil_uuid_json_path(world_root, "stats", uuid);
    let bytes = anvil_stats_json_text(stats, data_version);
    anvil_write_bytes_if_changed(&path, bytes.as_bytes())
}
fn anvil_read_stats_json_file(path: &std::path::Path) -> Result<PlayerStats, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    anvil_stats_from_json_text(&text)
}
fn anvil_civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}
fn anvil_days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if month > 2 { i64::from(month) - 3 } else { i64::from(month) + 9 };
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}
fn anvil_format_advancement_time(time_ms: i64) -> String {
    let secs = time_ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let (year, month, day) = anvil_civil_from_days(days);
    let hour = sod / 3600;
    let minute = (sod % 3600) / 60;
    let second = sod % 60;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} +0000")
}
fn anvil_parse_advancement_time(value: &str) -> Option<i64> {
    let mut parts = value.split_whitespace();
    let date = parts.next()?;
    let time = parts.next()?;
    let offset = parts.next().unwrap_or("+0000");
    let mut dparts = date.split('-');
    let year: i64 = dparts.next()?.parse().ok()?;
    let month: u32 = dparts.next()?.parse().ok()?;
    let day: u32 = dparts.next()?.parse().ok()?;
    let mut tparts = time.split(':');
    let hour: i64 = tparts.next()?.parse().ok()?;
    let minute: i64 = tparts.next()?.parse().ok()?;
    let second: i64 = tparts.next().unwrap_or("0").parse().ok()?;
    let offset_secs = if offset.eq_ignore_ascii_case("z") {
        0
    } else {
        let (sign, rest) = match offset.as_bytes().first().copied() {
            Some(b'+') => (1i64, &offset[1..]),
            Some(b'-') => (-1i64, &offset[1..]),
            _ => return None,
        };
        let compact: String = rest.chars().filter(|c| *c != ':').collect();
        if compact.len() < 4 {
            return None;
        }
        let oh: i64 = compact[0..2].parse().ok()?;
        let om: i64 = compact[2..4].parse().ok()?;
        sign * (oh * 3600 + om * 60)
    };
    let days = anvil_days_from_civil(year, month, day);
    Some((days * 86_400 + hour * 3600 + minute * 60 + second - offset_secs) * 1000)
}
fn anvil_advancement_doc_for_player(player: &str) -> megu_core::json::JsonValue {
    use megu_core::json::JsonValue;
    let done: HashSet<String> = adv_done()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(player)
        .cloned()
        .unwrap_or_default();
    let datapack = adv_prog()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(player)
        .cloned()
        .unwrap_or_default();
    let (core_progress, core_requirements, completed_core) = {
        let tracker = player_advancements()
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let progress = tracker.progress.get(player).cloned().unwrap_or_default();
        let mut converted: std::collections::BTreeMap<
            String,
            std::collections::BTreeMap<String, i64>,
        > = Default::default();
        for (id, criteria) in &progress {
            converted.insert(
                (*id).to_owned(),
                criteria.iter().map(|(name, time)| ((*name).to_owned(), *time)).collect(),
            );
        }
        let mut requirements: std::collections::BTreeMap<String, Vec<String>> =
            Default::default();
        let mut completed = HashSet::new();
        let mut definition_ids: std::collections::BTreeSet<String> =
            done.iter().cloned().collect();
        definition_ids.extend(progress.keys().map(|id| (*id).to_owned()));
        for id in definition_ids {
            if let Some(definition) = tracker.definition(&id) {
                requirements.entry(id.clone()).or_insert_with(|| {
                    definition
                        .requirements
                        .iter()
                        .flat_map(|group| group.iter().copied())
                        .map(str::to_owned)
                        .collect()
                });
                if tracker.criteria_complete(player, definition) {
                    completed.insert(id);
                }
            }
        }
        (converted, requirements, completed)
    };
    let mut ids: std::collections::BTreeSet<String> = done.iter().cloned().collect();
    ids.extend(core_progress.keys().cloned());
    ids.extend(datapack.keys().cloned());
    let mut object = Vec::new();
    for id in ids {
        let mut criteria: std::collections::BTreeMap<String, i64> =
            core_progress.get(&id).cloned().unwrap_or_default();
        if let Some(criteria_set) = datapack.get(&id) {
            for criterion in criteria_set {
                criteria.entry(criterion.clone()).or_insert(0);
            }
        }
        let is_done = done.contains(&id) || completed_core.contains(&id);
        if is_done {
            if let Some(required) = core_requirements.get(&id) {
                for criterion in required {
                    criteria.entry(criterion.clone()).or_insert(0);
                }
            }
        }
        let criteria_json = JsonValue::Object(
            criteria
                .into_iter()
                .map(|(name, time)| {
                    (name, JsonValue::String(anvil_format_advancement_time(time)))
                })
                .collect(),
        );
        object.push((
            id,
            JsonValue::Object(vec![
                ("criteria".to_owned(), criteria_json),
                ("done".to_owned(), JsonValue::Bool(is_done)),
            ]),
        ));
    }
    JsonValue::Object(object)
}
fn anvil_apply_advancement_doc(
    player: &str,
    doc: &megu_core::json::JsonValue,
) -> Result<(), String> {
    use megu_core::json::JsonValue;
    let entries = doc
        .as_object()
        .ok_or_else(|| "advancement document is not an object".to_string())?;
    let mut parsed = Vec::new();
    for (id, value) in entries {
        let done = value.get_bool("done", true);
        let mut criteria = std::collections::BTreeMap::new();
        if let Some(entries) = value.get("criteria").and_then(JsonValue::as_object) {
            for (criterion, time) in entries {
                if let Some(time_ms) = time.as_str().and_then(anvil_parse_advancement_time) {
                    criteria.insert(criterion.clone(), time_ms);
                }
            }
        }
        parsed.push((id.clone(), done, criteria));
    }
    let mut datapack_rows: HashMap<String, HashSet<String>> = HashMap::new();
    let mut done_ids: HashSet<String> = HashSet::new();
    let mut completed_core = Vec::new();
    {
        let mut tracker = player_advancements()
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        for (id, done, mut criteria) in parsed {
            if let Some(definition) = tracker.definition(&id) {
                if done {
                    for criterion in definition
                        .requirements
                        .iter()
                        .flat_map(|group| group.iter().copied())
                    {
                        criteria.entry(criterion.to_owned()).or_insert(0);
                    }
                }
                for (criterion, time_ms) in &criteria {
                    tracker.grant_criterion(player, &id, criterion, *time_ms);
                }
                if tracker.criteria_complete(player, definition) {
                    completed_core.push(id.clone());
                }
            } else {
                datapack_rows
                    .entry(id.clone())
                    .or_default()
                    .extend(criteria.keys().cloned());
            }
            if done {
                done_ids.insert(id);
            }
        }
    }
    if !datapack_rows.is_empty() {
        let mut progress = adv_prog()
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let row = progress.entry(player.to_owned()).or_default();
        for (id, criteria) in datapack_rows {
            row.entry(id).or_default().extend(criteria);
        }
    }
    done_ids.extend(completed_core);
    let mut done = adv_done()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if done_ids.is_empty() { done.remove(player); } else { done.insert(player.to_owned(), done_ids); }
    Ok(())
}
fn anvil_read_advancement_json_file(
    path: &std::path::Path,
) -> Result<megu_core::json::JsonValue, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    megu_core::json::parse_json(&text)
        .map_err(|error| format!("{}: invalid advancement JSON: {error}", path.display()))
}
fn anvil_write_advancement_json_file(
    world_root: &std::path::Path,
    uuid: &[u8; 16],
    player: &str,
) -> Result<bool, String> {
    let bytes = anvil_advancement_doc_for_player(player).to_json_string();
    let path = anvil_uuid_json_path(world_root, "advancements", uuid);
    anvil_write_bytes_if_changed(&path, bytes.as_bytes())
}
static ANVIL_PENDING_ADVANCEMENTS: OnceLock<
    Mutex<Vec<([u8; 16], megu_core::json::JsonValue)>>,
> = OnceLock::new();
fn anvil_pending_advancements(
) -> &'static Mutex<Vec<([u8; 16], megu_core::json::JsonValue)>> {
    ANVIL_PENDING_ADVANCEMENTS.get_or_init(Mutex::default)
}
fn anvil_apply_pending_advancements(names: &HashMap<[u8; 16], String>) {
    let pending = {
        let mut slot = anvil_lock(anvil_pending_advancements());
        if slot.is_empty() { return; }
        std::mem::take(&mut *slot)
    };
    let mut keep = Vec::new();
    for (uuid, doc) in pending {
        match names.get(&uuid) {
            Some(name) => {
                if let Err(error) = anvil_apply_advancement_doc(name, &doc) {
                    eprintln!("[anvil] advancement load {uuid:?}: {error}");
                }
            }
            None => keep.push((uuid, doc)),
        }
    }
    if !keep.is_empty() { anvil_lock(anvil_pending_advancements()).extend(keep); }
}
fn anvil_write_player_aux_json(
    world_root: &std::path::Path,
    data_version: i32,
) -> Result<usize, String> {
    let names = anvil_player_name_map();
    anvil_apply_pending_advancements(&names);
    let mut written = 0usize;
    let stats: Vec<([u8; 16], PlayerStats)> = {
        let store = player_stats().lock().unwrap_or_else(|error| error.into_inner());
        let mut entries: Vec<_> =
            store.iter().map(|(uuid, stats)| (*uuid, stats.clone())).collect();
        entries.sort_unstable_by_key(|(uuid, _)| *uuid);
        entries
    };
    for (uuid, stats) in stats {
        if anvil_write_stats_json_file(world_root, &uuid, &stats, data_version)? {
            written += 1;
        }
    }
    let mut names_set: std::collections::BTreeSet<String> = Default::default();
    names_set.extend(adv_done().lock().unwrap_or_else(|error| error.into_inner()).keys().cloned());
    names_set.extend(
        player_advancements()
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .progress
            .keys()
            .cloned(),
    );
    names_set.extend(adv_prog().lock().unwrap_or_else(|error| error.into_inner()).keys().cloned());
    let mut by_name: HashMap<String, [u8; 16]> = HashMap::new();
    for (uuid, name) in &names {
        by_name.entry(name.clone()).or_insert(*uuid);
    }
    for name in names_set {
        let Some(uuid) = by_name.get(&name).copied() else {
            let doc = anvil_advancement_doc_for_player(&name);
            if doc.as_object().is_some_and(|entries| !entries.is_empty()) {
                eprintln!("[anvil] advancement save: player {name:?} has no known UUID; skipping");
            }
            continue;
        };
        if anvil_write_advancement_json_file(world_root, &uuid, &name)? {
            written += 1;
        }
    }
    Ok(written)
}
fn anvil_load_player_aux_json(world_root: &std::path::Path) -> Result<(), String> {
    player_stats().lock().unwrap_or_else(|error| error.into_inner()).clear();
    adv_prog().lock().unwrap_or_else(|error| error.into_inner()).clear();
    adv_done().lock().unwrap_or_else(|error| error.into_inner()).clear();
    *player_advancements().lock().unwrap_or_else(|error| error.into_inner()) =
        AdvancementTracker::default();
    anvil_lock(anvil_pending_advancements()).clear();
    let names = anvil_player_name_map();
    let stats_dir = world_root.join("stats");
    if let Ok(entries) = std::fs::read_dir(&stats_dir) {
        let mut files: Vec<_> = entries
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .collect();
        files.sort();
        for path in files {
            let Some(uuid) = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .and_then(playerdata_uuid_of)
            else {
                continue;
            };
            match anvil_read_stats_json_file(&path) {
                Ok(stats) => {
                    anvil_lock(player_stats()).insert(uuid, stats);
                }
                Err(error) => eprintln!("[anvil] stats load {}: {error}", path.display()),
            }
        }
    }
    let adv_dir = world_root.join("advancements");
    if let Ok(entries) = std::fs::read_dir(&adv_dir) {
        let mut files: Vec<_> = entries
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .collect();
        files.sort();
        for path in files {
            let Some(uuid) = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .and_then(playerdata_uuid_of)
            else {
                continue;
            };
            match anvil_read_advancement_json_file(&path) {
                Ok(doc) => match names.get(&uuid) {
                    Some(name) => {
                        if let Err(error) = anvil_apply_advancement_doc(name, &doc) {
                            eprintln!("[anvil] advancement load {}: {error}", path.display());
                        }
                    }
                    None => {
                        eprintln!(
                            "[anvil] advancement load {}: no player name known; kept pending",
                            path.display()
                        );
                        anvil_lock(anvil_pending_advancements()).push((uuid, doc));
                    }
                },
                Err(error) => {
                    eprintln!("[anvil] advancement load {}: {error}", path.display())
                }
            }
        }
    }
    Ok(())
}
#[derive(Clone, Debug, Default)]
struct AnvilDragonFightExtras {
    needs_state_scanning: Option<bool>,
    is_respawning: bool,
    gateways: Option<Vec<i32>>,
}
static ANVIL_DRAGON_FIGHT_EXTRAS: OnceLock<Mutex<Option<AnvilDragonFightExtras>>> =
    OnceLock::new();
fn anvil_dragon_fight_extras() -> &'static Mutex<Option<AnvilDragonFightExtras>> {
    ANVIL_DRAGON_FIGHT_EXTRAS.get_or_init(Mutex::default)
}
fn anvil_boss_bar_color_names() -> &'static [String] {
    static COLORS: OnceLock<Vec<String>> = OnceLock::new();
    COLORS.get_or_init(|| {
        let Some(path) = crate::block_registry::versioned_facts_path("block_behaviour_facts")
        else {
            return Vec::new();
        };
        let Ok(bytes) = std::fs::read(&path) else {
            eprintln!("[anvil] boss bars: cannot read {} for colors", path.display());
            return Vec::new();
        };
        let Some(doc) = crate::json::jparse(&bytes) else { return Vec::new() };
        crate::json::jarr(&doc, "boss_bar_colors")
            .map(|entries| entries.iter().map(|entry| entry.str().to_owned()).collect())
            .unwrap_or_default()
    })
}
fn anvil_find_boss_bar_sprites(value: &crate::json::J, out: &mut Vec<String>) {
    match value {
        crate::json::J::Str(name) if name.starts_with("boss_bar/") => out.push(name.clone()),
        crate::json::J::Arr(items) => {
            for item in items {
                anvil_find_boss_bar_sprites(item, out);
            }
        }
        crate::json::J::Obj(fields) => {
            for (_, value) in fields {
                anvil_find_boss_bar_sprites(value, out);
            }
        }
        _ => {}
    }
}
fn anvil_boss_bar_overlay_names() -> &'static [String] {
    static OVERLAYS: OnceLock<Vec<String>> = OnceLock::new();
    OVERLAYS.get_or_init(|| {
        let Some(path) =
            crate::block_registry::versioned_facts_path("vanilla_graphics_facts")
        else {
            return Vec::new();
        };
        let Ok(bytes) = std::fs::read(&path) else {
            eprintln!("[anvil] boss bars: cannot read {} for overlays", path.display());
            return Vec::new();
        };
        let Some(doc) = crate::json::jparse(&bytes) else { return Vec::new() };
        let colors = anvil_boss_bar_color_names();
        let mut sprites = Vec::new();
        anvil_find_boss_bar_sprites(&doc, &mut sprites);
        let mut names: Vec<String> = sprites
            .iter()
            .filter_map(|sprite| {
                let name = sprite.strip_prefix("boss_bar/")?.strip_suffix("_progress")?;
                (!colors.iter().any(|color| color == name)).then(|| name.to_owned())
            })
            .collect();
        names.sort();
        names.dedup();
        names.sort_by_key(|name| {
            if name == "progress" {
                (0u8, 0u32)
            } else if let Some(number) =
                name.strip_prefix("notched_").and_then(|value| value.parse::<u32>().ok())
            {
                (1, number)
            } else {
                (2, 0)
            }
        });
        names
    })
}
fn anvil_boss_bar_color_name(color: u8) -> Option<String> {
    anvil_boss_bar_color_names().get(usize::from(color)).cloned()
}
fn anvil_boss_bar_color_id(name: &str) -> Option<u8> {
    anvil_boss_bar_color_names()
        .iter()
        .position(|candidate| candidate == name)
        .and_then(|index| u8::try_from(index).ok())
}
fn anvil_boss_bar_overlay_name(style: u8) -> Option<String> {
    anvil_boss_bar_overlay_names().get(usize::from(style)).cloned()
}
fn anvil_boss_bar_overlay_id(name: &str) -> u8 {
    anvil_boss_bar_overlay_names()
        .iter()
        .position(|candidate| candidate == name)
        .and_then(|index| u8::try_from(index).ok())
        .unwrap_or(0)
}
fn anvil_dragon_fight_nbt() -> AnvilNbt {
    let extras = anvil_lock(anvil_dragon_fight_extras()).clone();
    let Some(save) = end_dragon_fight_save() else {
        return anvil_obj(&[
            ("NeedsStateScanning", AnvilNbt::Byte(1)),
            ("DragonKilled", AnvilNbt::Byte(0)),
            ("PreviouslyKilled", AnvilNbt::Byte(0)),
            ("IsRespawning", AnvilNbt::Byte(0)),
        ]);
    };
    let needs = extras
        .as_ref()
        .and_then(|extras| extras.needs_state_scanning)
        .unwrap_or(false);
    let mut pairs = vec![
        ("NeedsStateScanning", AnvilNbt::Byte(i8::from(needs))),
        ("DragonKilled", AnvilNbt::Byte(i8::from(save.dragon_killed))),
        ("PreviouslyKilled", AnvilNbt::Byte(i8::from(save.previously_killed))),
        (
            "IsRespawning",
            AnvilNbt::Byte(i8::from(extras.as_ref().is_some_and(|e| e.is_respawning))),
        ),
    ];
    if let Some(uuid) = save.dragon_uuid {
        pairs.push(("Dragon", AnvilNbt::IntArray(uuid_to_int_array(&uuid))));
    }
    if let Some((x, y, z)) = save.exit_portal_origin {
        pairs.push(("ExitPortalLocation", AnvilNbt::IntArray(vec![x, y, z])));
    }
    if let Some(gateways) = extras.as_ref().and_then(|extras| extras.gateways.as_ref()) {
        pairs.push((
            "Gateways",
            AnvilNbt::List(3, gateways.iter().map(|value| AnvilNbt::Int(*value)).collect()),
        ));
    }
    anvil_obj(&pairs)
}
fn anvil_decode_dragon_fight(data: &AnvilNbt) {
    if !matches!(data, AnvilNbt::Compound(_)) {
        return;
    }
    let dragon_uuid = match data.get("Dragon") {
        Some(AnvilNbt::IntArray(values)) => uuid_from_int_array(values),
        _ => None,
    };
    let exit_portal_origin = match data.get("ExitPortalLocation") {
        Some(AnvilNbt::IntArray(values)) if values.len() == 3 => {
            Some((values[0], values[1], values[2]))
        }
        _ => None,
    };
    let gateways = match data.get("Gateways") {
        Some(AnvilNbt::List(_, items)) => Some(
            items.iter().filter_map(nbt_int_val).map(|value| value as i32).collect(),
        ),
        _ => None,
    };
    let needs_state_scanning = anvil_num(data, "NeedsStateScanning", 1) != 0;
    let is_respawning = anvil_num(data, "IsRespawning", 0) != 0;
    let has_gateways = gateways.is_some();
    let extras = AnvilDragonFightExtras {
        needs_state_scanning: Some(needs_state_scanning),
        is_respawning,
        gateways,
    };
    let dragon_killed = anvil_num(data, "DragonKilled", 0) != 0;
    let previously_killed = anvil_num(data, "PreviouslyKilled", 0) != 0;
    let save = (dragon_killed
        || previously_killed
        || dragon_uuid.is_some()
        || exit_portal_origin.is_some()
        || !needs_state_scanning
        || is_respawning
        || has_gateways)
    .then_some(EndDragonFightSave {
        dragon_killed,
        previously_killed,
        dragon_uuid,
        exit_portal_origin,
        crystals_alive: 0,
    });
    set_end_dragon_fight_save(save);
    *anvil_lock(anvil_dragon_fight_extras()) = Some(extras);
}
fn anvil_bossbar_name_json(name: &str) -> String {
    if name.is_empty() {
        "{\"text\": \"\"}".to_owned()
    } else {
        anvil_component_json(name)
    }
}
fn anvil_custom_boss_events_nbt() -> AnvilNbt {
    let bars = anvil_lock(bossbars());
    let mut fields = std::collections::BTreeMap::new();
    for (id, bar) in bars.iter() {
        let mut uuids: Vec<&[u8; 16]> = bar.players.iter().collect();
        uuids.sort();
        let players = anvil_list(
            uuids
                .into_iter()
                .map(|uuid| AnvilNbt::IntArray(uuid_to_int_array(uuid)))
                .collect(),
        );
        let color = anvil_boss_bar_color_name(bar.color)
            .or_else(|| anvil_boss_bar_color_names().last().cloned())
            .unwrap_or_default();
        let overlay = anvil_boss_bar_overlay_name(bar.style)
            .or_else(|| anvil_boss_bar_overlay_names().first().cloned())
            .unwrap_or_default();
        let tag = anvil_obj(&[
            ("Name", anvil_s(&anvil_bossbar_name_json(&bar.name))),
            ("Visible", AnvilNbt::Byte(i8::from(bar.visible))),
            ("Value", AnvilNbt::Int(bar.value)),
            ("Max", AnvilNbt::Int(bar.max.max(1))),
            ("Color", anvil_s(&color)),
            ("Overlay", anvil_s(&overlay)),
            ("DarkenScreen", AnvilNbt::Byte(i8::from(bar.darken_screen))),
            ("PlayBossMusic", AnvilNbt::Byte(i8::from(bar.play_boss_music))),
            ("CreateWorldFog", AnvilNbt::Byte(i8::from(bar.create_world_fog))),
            ("Players", players),
        ]);
        fields.insert(crate::nbt::NbtString::text(id), tag);
    }
    AnvilNbt::Compound(fields)
}
fn anvil_decode_custom_boss_events(data: &AnvilNbt) {
    let AnvilNbt::Compound(events) = data else { return };
    let mut decoded = HashMap::new();
    for (key, value) in events {
        let Ok(id) = key.to_utf8() else { continue };
        if !matches!(value, AnvilNbt::Compound(_)) {
            continue;
        }
        let name = anvil_str(value, "Name")
            .map(|json| anvil_component_text(&json))
            .unwrap_or_default();
        let color = anvil_str(value, "Color")
            .and_then(|name| anvil_boss_bar_color_id(&name))
            .unwrap_or_else(|| {
                u8::try_from(anvil_boss_bar_color_names().len().saturating_sub(1)).unwrap_or(0)
            });
        let style = anvil_str(value, "Overlay")
            .map(|name| anvil_boss_bar_overlay_id(&name))
            .unwrap_or(0);
        let mut players = HashSet::new();
        if let Some(list) = value.get("Players").and_then(AnvilNbt::list) {
            for entry in list {
                if let AnvilNbt::IntArray(words) = entry {
                    if let Some(uuid) = uuid_from_int_array(words) {
                        players.insert(uuid);
                    }
                }
            }
        }
        decoded.insert(
            id,
            Bossbar {
                name,
                color,
                style,
                value: anvil_i32(value, "Value").unwrap_or(0),
                max: anvil_i32(value, "Max").unwrap_or(100).max(1),
                visible: anvil_num(value, "Visible", 1) != 0,
                darken_screen: anvil_num(value, "DarkenScreen", 1) != 0,
                play_boss_music: anvil_num(value, "PlayBossMusic", 1) != 0,
                create_world_fog: anvil_num(value, "CreateWorldFog", 1) != 0,
                players,
            },
        );
    }
    *anvil_lock(bossbars()) = decoded;
}
fn anvil_attach_level_parity(level: &mut AnvilLevelDat) {
    level.set("DragonFight", anvil_to_core_nbt(&anvil_dragon_fight_nbt()));
    level.set("CustomBossEvents", anvil_to_core_nbt(&anvil_custom_boss_events_nbt()));
}
fn anvil_apply_level_parity(level: &AnvilLevelDat) {
    let root = anvil_from_core_nbt(level.data().clone());
    if let Some(data) = root.get("DragonFight") {
        anvil_decode_dragon_fight(data);
    }
    if let Some(data) = root.get("CustomBossEvents") {
        anvil_decode_custom_boss_events(data);
    }
}
static ANVIL_RAIDS_OWNED: OnceLock<Mutex<HashSet<DimId>>> = OnceLock::new();
fn anvil_raids_owned() -> &'static Mutex<HashSet<DimId>> {
    ANVIL_RAIDS_OWNED.get_or_init(Mutex::default)
}
type AnvilRaidExtras = std::collections::BTreeMap<
    DimId,
    (
        std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt>,
        std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt>,
    ),
>;
static ANVIL_RAIDS_EXTRAS: OnceLock<Mutex<AnvilRaidExtras>> = OnceLock::new();
fn anvil_raids_extras() -> &'static Mutex<AnvilRaidExtras> {
    ANVIL_RAIDS_EXTRAS.get_or_init(Mutex::default)
}
fn anvil_raid_file_stem(dim: DimId) -> &'static str {
    if dim == DimId::End { "raids_end" } else { "raids" }
}
fn anvil_raid_nbt(raid: &Raid, id: i32) -> AnvilNbt {
    let (status, pre, post) = match raid.state {
        RaidState::InProgress => ("ongoing", i32::from(raid.countdown), 0),
        RaidState::Victory | RaidState::Celebrating => {
            ("victory", 0, i32::from(raid.countdown))
        }
        RaidState::Loss => ("loss", 0, i32::from(raid.countdown)),
        RaidState::Stopped => ("stopped", 0, 0),
    };
    let heroes = anvil_list(
        raid.participants
            .iter()
            .map(|uuid| AnvilNbt::IntArray(uuid_to_int_array(uuid)))
            .collect(),
    );
    anvil_obj(&[
        ("Id", AnvilNbt::Int(id)),
        ("Started", AnvilNbt::Byte(i8::from(raid.waves_spawned > 0))),
        ("Active", AnvilNbt::Byte(i8::from(raid.state == RaidState::InProgress))),
        ("TicksActive", AnvilNbt::Long(i64::from(raid.ticks_elapsed))),
        ("BadOmenLevel", AnvilNbt::Int(i32::from(raid.omen_level))),
        ("GroupsSpawned", AnvilNbt::Int(i32::from(raid.waves_spawned))),
        ("PreRaidTicks", AnvilNbt::Int(pre)),
        ("PostRaidTicks", AnvilNbt::Int(post)),
        ("TotalHealth", AnvilNbt::Float(0.0f32.to_bits())),
        ("NumGroups", AnvilNbt::Int(i32::from(raid.regular_waves))),
        ("Status", anvil_s(status)),
        ("CX", AnvilNbt::Int(raid.center.0)),
        ("CY", AnvilNbt::Int(raid.center.1)),
        ("CZ", AnvilNbt::Int(raid.center.2)),
        ("HeroesOfTheVillage", heroes),
    ])
}
fn anvil_decode_raids_data(dim: DimId, data: &AnvilNbt) -> Vec<(DimId, Raid)> {
    let mut raids = Vec::new();
    let Some(list) = data.get("Raids").and_then(AnvilNbt::list) else {
        return raids;
    };
    for entry in list {
        let center = (
            anvil_i32(entry, "CX").unwrap_or(0),
            anvil_i32(entry, "CY").unwrap_or(0),
            anvil_i32(entry, "CZ").unwrap_or(0),
        );
        let state = match anvil_str(entry, "Status")
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str()
        {
            "victory" => RaidState::Victory,
            "loss" => RaidState::Loss,
            "stopped" => RaidState::Stopped,
            _ => RaidState::InProgress,
        };
        let pre = anvil_i32(entry, "PreRaidTicks").unwrap_or(0);
        let post = anvil_i32(entry, "PostRaidTicks").unwrap_or(0);
        let countdown = match state {
            RaidState::InProgress => u16::try_from(pre.max(1)).unwrap_or(RAID_WAVE_COUNTDOWN),
            RaidState::Victory | RaidState::Loss => {
                u16::try_from(post.max(1)).unwrap_or(RAID_CELEBRATION_TICKS)
            }
            RaidState::Stopped | RaidState::Celebrating => 0,
        };
        let regular_waves = anvil_i32(entry, "NumGroups").unwrap_or(0);
        if !matches!(regular_waves, 3 | 5 | 7) {
            continue;
        }
        let regular_waves = regular_waves as u8;
        let omen_level = anvil_i32(entry, "BadOmenLevel")
            .unwrap_or(0)
            .clamp(0, i32::from(MAX_RAID_OMEN_LEVEL)) as u8;
        let total_waves = regular_waves + u8::from(omen_level > 1);
        let waves_spawned = anvil_i32(entry, "GroupsSpawned")
            .unwrap_or(0)
            .clamp(0, i32::from(total_waves)) as u8;
        let ticks_elapsed = anvil_i64(entry, "TicksActive")
            .unwrap_or(0)
            .clamp(0, i64::from(u32::MAX)) as u32;
        let mut participants = std::collections::BTreeSet::new();
        if let Some(list) = entry.get("HeroesOfTheVillage").and_then(AnvilNbt::list) {
            for value in list {
                if let AnvilNbt::IntArray(words) = value {
                    if let Some(uuid) = uuid_from_int_array(words) {
                        participants.insert(uuid);
                    }
                }
            }
        }
        raids.push((dim, Raid {
            center,
            state,
            regular_waves,
            total_waves,
            waves_spawned,
            countdown,
            ticks_elapsed,
            remaining: HashSet::new(),
            roster: HashMap::new(),
            participants,
            omen_level,
        }));
    }
    raids
}
fn anvil_extract_extra_fields(
    compound: &AnvilNbt,
    emitted: &[&str],
) -> std::collections::BTreeMap<crate::nbt::NbtString, AnvilNbt> {
    let AnvilNbt::Compound(fields) = compound else { return Default::default() };
    fields
        .iter()
        .filter(|(key, _)| {
            let key = String::from_utf16_lossy(&key.0);
            !emitted.contains(&key.as_str())
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}
fn anvil_gzip_nbt_named(root: &AnvilNbt) -> Result<Vec<u8>, String> {
    let nbt = crate::nbt::write_named(&crate::nbt::NbtString::text(""), root)
        .map_err(|error| format!("cannot encode NBT: {error}"))?;
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder
        .write_all(&nbt)
        .and_then(|_| encoder.finish())
        .map_err(|error| format!("cannot gzip NBT: {error}"))
}
fn anvil_ingest_imported_raids() {
    let mut collected = Vec::new();
    let mut owned = HashSet::new();
    let mut extras_out: AnvilRaidExtras = Default::default();
    {
        let mut lanes = anvil_lock(anvil_saved_data());
        for dim in [DimId::Overworld, DimId::Nether, DimId::End] {
            let stem = anvil_raid_file_stem(dim);
            let Some(lane) = lanes.get_mut(dim.dimension_id()) else { continue };
            let bytes = lane
                .store
                .get(stem)
                .and_then(|envelope| envelope.to_nbt_bytes().ok())
                .or_else(|| lane.verbatim.get(stem).cloned());
            let Some(bytes) = bytes else { continue };
            let Ok((_, root)) = crate::nbt::read_gzip(&bytes, ANVIL_LEVEL_NBT_BUDGET) else {
                continue;
            };
            let Some(data) = root.get("data") else { continue };
            let recognized = matches!(data.get("Raids"), Some(AnvilNbt::List(_, _)))
                || data.get("NextAvailableID").is_some()
                || data.get("Tick").is_some();
            if !recognized {
                continue;
            }
            collected.extend(anvil_decode_raids_data(dim, data));
            owned.insert(dim);
            extras_out.insert(
                dim,
                (
                    anvil_extract_extra_fields(&root, &["data", "DataVersion"]),
                    anvil_extract_extra_fields(data, &["NextAvailableID", "Tick", "Raids"]),
                ),
            );
            lane.store.remove(stem);
            lane.verbatim.remove(stem);
        }
    }
    *saved_raids().lock().unwrap_or_else(|error| error.into_inner()) = collected;
    *anvil_lock(anvil_raids_owned()) = owned;
    *anvil_lock(anvil_raids_extras()) = extras_out;
}
fn anvil_write_raids_dat(
    world_root: &std::path::Path,
    data_version: i32,
) -> Result<usize, String> {
    let mut by_dim: std::collections::BTreeMap<DimId, Vec<AnvilNbt>> = Default::default();
    {
        let raids = saved_raids().lock().unwrap_or_else(|error| error.into_inner());
        let mut next_id: HashMap<DimId, i32> = HashMap::new();
        for (dim, raid) in raids.iter() {
            let id = next_id.entry(*dim).or_insert(1);
            by_dim.entry(*dim).or_default().push(anvil_raid_nbt(raid, *id));
            *id += 1;
        }
    }
    let owned = anvil_lock(anvil_raids_owned()).clone();
    for dim in &owned {
        by_dim.entry(*dim).or_default();
    }
    if by_dim.is_empty() {
        return Ok(0);
    }
    let extras = anvil_lock(anvil_raids_extras()).clone();
    let mut written = 0usize;
    let mut processed = Vec::new();
    for (dim, raid_tags) in by_dim {
        processed.push(dim);
        let dir = match megu_state_store::saved_data::saved_data_dir_for_dimension(
            world_root,
            dim.dimension_id(),
        ) {
            Ok(dir) => dir,
            Err(error) => {
                eprintln!("[anvil] raids: dimension {:?} skipped: {error}", dim);
                continue;
            }
        };
        let (root_extras, data_extras) = extras.get(&dim).cloned().unwrap_or_default();
        let mut data_fields = data_extras;
        anvil_put(&mut data_fields, "NextAvailableID", AnvilNbt::Int(raid_tags.len() as i32 + 1));
        anvil_put(&mut data_fields, "Tick", AnvilNbt::Int(0));
        anvil_put(&mut data_fields, "Raids", anvil_list(raid_tags));
        let mut root_fields = root_extras;
        root_fields.insert(crate::nbt::NbtString::text("data"), AnvilNbt::Compound(data_fields));
        root_fields.insert(crate::nbt::NbtString::text("DataVersion"), AnvilNbt::Int(data_version));
        let bytes = anvil_gzip_nbt_named(&AnvilNbt::Compound(root_fields))?;
        let path = dir.join(format!("{}.dat", anvil_raid_file_stem(dim)));
        if anvil_write_bytes_if_changed(&path, &bytes)? {
            written += 1;
        }
    }
    if !processed.is_empty() {
        let mut owned = anvil_lock(anvil_raids_owned());
        for dim in processed {
            owned.insert(dim);
        }
    }
    Ok(written)
}
fn anvil_live_entity_uuid(
    kind: &str,
    dim: DimId,
    eid: i32,
    x: f64,
    y: f64,
    z: f64,
) -> [u8; 16] {
    let mut hash = megu_core::hash::Fnv1a64::new();
    hash.update_str(kind);
    hash.update_u32(dim.raw());
    hash.update_i32(eid);
    hash.update_u64(x.to_bits());
    hash.update_u64(y.to_bits());
    hash.update_u64(z.to_bits());
    let first = hash.finish();
    let mut second = megu_core::hash::Fnv1a64::with_seed(first ^ 0x9e37_79b9_7f4a_7c15);
    second.update_str("anvil-parity-entity");
    second.update_u64(first);
    let second = second.finish();
    let mut uuid = [0u8; 16];
    uuid[..8].copy_from_slice(&first.to_be_bytes());
    uuid[8..].copy_from_slice(&second.to_be_bytes());
    uuid
}
fn anvil_entity_base_fields(
    id: &str,
    uuid: [u8; 16],
    pos: [f64; 3],
    motion: [f64; 3],
) -> Vec<(&'static str, AnvilNbt)> {
    vec![
        ("id", anvil_s(id)),
        ("UUID", AnvilNbt::IntArray(uuid_to_int_array(&uuid))),
        (
            "Pos",
            anvil_list(vec![
                AnvilNbt::Double(pos[0].to_bits()),
                AnvilNbt::Double(pos[1].to_bits()),
                AnvilNbt::Double(pos[2].to_bits()),
            ]),
        ),
        (
            "Motion",
            anvil_list(vec![
                AnvilNbt::Double(motion[0].to_bits()),
                AnvilNbt::Double(motion[1].to_bits()),
                AnvilNbt::Double(motion[2].to_bits()),
            ]),
        ),
        (
            "Rotation",
            anvil_list(vec![
                AnvilNbt::Float(0.0f32.to_bits()),
                AnvilNbt::Float(0.0f32.to_bits()),
            ]),
        ),
        ("FallDistance", AnvilNbt::Float(0.0f32.to_bits())),
        ("Fire", AnvilNbt::Short(0)),
        ("Air", AnvilNbt::Short(300)),
        ("OnGround", AnvilNbt::Byte(0)),
        ("Invulnerable", AnvilNbt::Byte(0)),
        ("PortalCooldown", AnvilNbt::Int(0)),
    ]
}
fn anvil_item_stack_field(item: i64, count: u8, comps: &Comps) -> Option<AnvilNbt> {
    let mut tag = stack_to_nbt(0, &(item, count, comps.to_vec()))?;
    if let AnvilNbt::Compound(fields) = &mut tag {
        fields.remove(&crate::nbt::NbtString::text("Slot"));
    }
    Some(tag)
}
fn anvil_live_entity_uuid_for_eid(eid: i32) -> Option<[u8; 16]> {
    if eid < 0 {
        return None;
    }
    if let Some(client) = client_snapshot().into_iter().find(|client| client.eid == eid) {
        return Some(client.uuid);
    }
    mobs()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .iter()
        .find(|mob| mob.eid == eid)
        .map(|mob| mob.uuid)
}
fn anvil_live_entity_eid_for_uuid(uuid: &[u8; 16]) -> Option<i32> {
    if let Some(client) =
        client_snapshot().into_iter().find(|client| client.uuid == *uuid)
    {
        return Some(client.eid);
    }
    mobs()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .iter()
        .find(|mob| mob.uuid == *uuid)
        .map(|mob| mob.eid)
}
fn anvil_drop_entity_tag(drop: &Drop, dim: DimId) -> Option<(DimId, [u8; 16], AnvilNbt)> {
    let uuid = anvil_live_entity_uuid("minecraft:item", dim, drop.eid, drop.x, drop.y, drop.z);
    let item = anvil_item_stack_field(drop.item, drop.cnt, &drop.comps)?;
    let mut pairs = anvil_entity_base_fields(
        "minecraft:item",
        uuid,
        [drop.x, drop.y, drop.z],
        [0.0, 0.0, 0.0],
    );
    pairs.push(("Health", AnvilNbt::Short(5)));
    pairs.push((
        "Age",
        AnvilNbt::Short(drop.age.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16),
    ));
    let pickup_delay = if drop.age < server_ticks(PICKUP_DELAY_GT) as i32 {
        ((server_ticks(PICKUP_DELAY_GT) as i32 - drop.age) * GAME_TICKS_PER_TICK as i32)
            .clamp(0, i32::from(i16::MAX)) as i16
    } else {
        0
    };
    pairs.push(("PickupDelay", AnvilNbt::Short(pickup_delay)));
    if let Some(thrower) = drop.thrower {
        pairs.push(("Thrower", AnvilNbt::IntArray(uuid_to_int_array(&thrower))));
    }
    if let Some(owner) = drop.target {
        pairs.push(("Owner", AnvilNbt::IntArray(uuid_to_int_array(&owner))));
    }
    pairs.push(("Item", item));
    Some((dim, uuid, anvil_obj(&pairs)))
}
fn anvil_xp_entity_tag(
    eid: i32,
    dim: DimId,
    x: f64,
    y: f64,
    z: f64,
    value: i16,
    age: i32,
) -> (DimId, [u8; 16], AnvilNbt) {
    let uuid = anvil_live_entity_uuid("minecraft:experience_orb", dim, eid, x, y, z);
    let mut pairs = anvil_entity_base_fields(
        "minecraft:experience_orb",
        uuid,
        [x, y, z],
        [0.0, 0.0, 0.0],
    );
    pairs.push(("Health", AnvilNbt::Short(5)));
    pairs.push((
        "Age",
        AnvilNbt::Short(age.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16),
    ));
    pairs.push(("Value", AnvilNbt::Short(value.max(0))));
    pairs.push(("Count", AnvilNbt::Int(1)));
    (dim, uuid, anvil_obj(&pairs))
}
fn anvil_arrow_entity_tag(arrow: &Arrow, dim: DimId) -> Option<(DimId, [u8; 16], AnvilNbt)> {
    let (entity_id, default_item) = match arrow.kind {
        1 => ("minecraft:trident", "minecraft:trident"),
        2 => ("minecraft:spectral_arrow", "minecraft:spectral_arrow"),
        _ => ("minecraft:arrow", "minecraft:arrow"),
    };
    let uuid = anvil_live_entity_uuid(entity_id, dim, arrow.eid, arrow.x, arrow.y, arrow.z);
    let item_id = if arrow.ret_item > 0 {
        arrow.ret_item
    } else {
        name_to_item(default_item)?
    };
    let item = anvil_item_stack_field(item_id, 1, &arrow.ret_comps)?;
    let mut pairs = anvil_entity_base_fields(
        entity_id,
        uuid,
        [arrow.x, arrow.y, arrow.z],
        [arrow.dx, arrow.dy, arrow.dz],
    );
    for (key, value) in pairs.iter_mut() {
        if *key == "Fire" {
            *value = AnvilNbt::Short(
                (arrow.fire * GAME_TICKS_PER_TICK as i32)
                    .clamp(0, i32::from(i16::MAX)) as i16,
            );
        }
    }
    let life = if arrow.stuck {
        (ARROW_TTL_GT as i32 - arrow.ttl * GAME_TICKS_PER_TICK as i32).max(0)
    } else {
        0
    };
    pairs.push(("life", AnvilNbt::Short(life.clamp(0, i32::from(i16::MAX)) as i16)));
    pairs.push(("shake", AnvilNbt::Byte(arrow.shake.clamp(0, 127) as i8)));
    pairs.push(("inGround", AnvilNbt::Byte(i8::from(arrow.stuck))));
    pairs.push(("pickup", AnvilNbt::Byte(arrow.pickup.min(2) as i8)));
    pairs.push((
        "damage",
        AnvilNbt::Double(
            f64::from(if arrow.dmg_base > 0.0 { arrow.dmg_base } else { arrow.dmg }).to_bits(),
        ),
    ));
    pairs.push(("crit", AnvilNbt::Byte(i8::from(arrow.crit))));
    pairs.push(("PierceLevel", AnvilNbt::Byte(arrow.pierce.clamp(0, 127) as i8)));
    pairs.push(("item", item));
    if arrow.kind == 1 && arrow.last_hit == -2 {
        pairs.push(("DealtDamage", AnvilNbt::Byte(1)));
    }
    Some((dim, uuid, anvil_obj(&pairs)))
}
fn anvil_primed_entity_tag(primed: &Primed, dim: DimId) -> (DimId, [u8; 16], AnvilNbt) {
    let uuid = anvil_live_entity_uuid("minecraft:tnt", dim, primed.eid, primed.x, primed.y, primed.z);
    let mut pairs = anvil_entity_base_fields(
        "minecraft:tnt",
        uuid,
        [primed.x, primed.y, primed.z],
        [0.0, 0.0, 0.0],
    );
    let fuse = (primed.left.saturating_mul(GAME_TICKS_PER_TICK as i32))
        .clamp(0, i32::from(i16::MAX)) as i16;
    pairs.push(("fuse", AnvilNbt::Short(fuse)));
    let state = breg()
        .and_then(|reg| reg.checked_state("minecraft:tnt", &[]))
        .map(anvil_state_entry)
        .unwrap_or_else(|| anvil_obj(&[("Name", anvil_s("minecraft:tnt"))]));
    pairs.push(("block_state", state));
    (dim, uuid, anvil_obj(&pairs))
}
fn anvil_pearl_entity_tag(
    eid: i32,
    owner: i32,
    dim: DimId,
    x: f64,
    y: f64,
    z: f64,
    dx: f64,
    dy: f64,
    dz: f64,
) -> (DimId, [u8; 16], AnvilNbt) {
    let uuid = anvil_live_entity_uuid("minecraft:ender_pearl", dim, eid, x, y, z);
    let mut pairs = anvil_entity_base_fields("minecraft:ender_pearl", uuid, [x, y, z], [dx, dy, dz]);
    if let Some(owner_uuid) = anvil_live_entity_uuid_for_eid(owner) {
        pairs.push(("Owner", AnvilNbt::IntArray(uuid_to_int_array(&owner_uuid))));
    }
    (dim, uuid, anvil_obj(&pairs))
}
fn anvil_fall_entity_tag(fall: &Fall, dim: DimId) -> (DimId, [u8; 16], AnvilNbt) {
    let uuid = anvil_live_entity_uuid(
        "minecraft:falling_block",
        dim,
        fall.eid,
        fall.x,
        fall.y,
        fall.z,
    );
    let mut pairs = anvil_entity_base_fields(
        "minecraft:falling_block",
        uuid,
        [fall.x, fall.y, fall.z],
        [0.0, fall.dy, 0.0],
    );
    pairs.push(("BlockState", anvil_state_entry(fall.state)));
    pairs.push(("Time", AnvilNbt::Int(fall.time)));
    pairs.push(("DropItem", AnvilNbt::Byte(1)));
    pairs.push(("HurtEntities", AnvilNbt::Byte(0)));
    pairs.push(("FallHurtAmount", AnvilNbt::Float(0.0f32.to_bits())));
    pairs.push(("FallHurtMax", AnvilNbt::Int(40)));
    pairs.push(("CancelDrop", AnvilNbt::Byte(0)));
    (dim, uuid, anvil_obj(&pairs))
}
fn anvil_live_nonmob_entities() -> Vec<(DimId, [u8; 16], AnvilNbt)> {
    let mut out = Vec::new();
    let (drops_snapshot, drop_dims_snapshot) = {
        let drops = drops().lock().unwrap_or_else(|error| error.into_inner()).clone();
        let dims = drop_dims().lock().unwrap_or_else(|error| error.into_inner()).clone();
        (drops, dims)
    };
    for drop in drops_snapshot {
        let dim = drop_dim_in(&drop_dims_snapshot, drop.eid);
        if let Some(entity) = anvil_drop_entity_tag(&drop, dim) {
            out.push(entity);
        }
    }
    let xp_snapshot: Vec<(i32, f64, f64, f64, i16, i32)> = xps()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .iter()
        .map(|orb| (orb.eid, orb.x, orb.y, orb.z, orb.val, orb.age))
        .collect();
    for (eid, x, y, z, value, age) in xp_snapshot {
        out.push(anvil_xp_entity_tag(eid, entity_dim_of(eid), x, y, z, value, age));
    }
    let arrow_snapshot = arrows().lock().unwrap_or_else(|error| error.into_inner()).clone();
    for arrow in arrow_snapshot {
        if let Some(entity) = anvil_arrow_entity_tag(&arrow, entity_dim_of(arrow.eid)) {
            out.push(entity);
        }
    }
    let primed_snapshot = primed().lock().unwrap_or_else(|error| error.into_inner()).clone();
    for entry in primed_snapshot {
        out.push(anvil_primed_entity_tag(&entry, entity_dim_of(entry.eid)));
    }
    let pearl_snapshot: Vec<(i32, i32, f64, f64, f64, f64, f64, f64)> = pearls()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .iter()
        .map(|pearl| {
            (pearl.eid, pearl.owner, pearl.x, pearl.y, pearl.z, pearl.dx, pearl.dy, pearl.dz)
        })
        .collect();
    for (eid, owner, x, y, z, dx, dy, dz) in pearl_snapshot {
        out.push(anvil_pearl_entity_tag(eid, owner, entity_dim_of(eid), x, y, z, dx, dy, dz));
    }
    let fall_snapshot = falling().lock().unwrap_or_else(|error| error.into_inner()).clone();
    for entry in fall_snapshot {
        out.push(anvil_fall_entity_tag(&entry, entity_dim_of(entry.eid)));
    }
    let (carts_snapshot, frames_snapshot) = {
        let gen = generated_content().lock().unwrap_or_else(|error| error.into_inner());
        (gen.carts.clone(), gen.frames.clone())
    };
    for cart in carts_snapshot {
        let dim = cart.dim();
        let pos = cart.pos().unwrap_or([0.0; 3]);
        let uuid = cart
            .uuid()
            .unwrap_or_else(|_| anvil_live_entity_uuid("minecraft:chest_minecart", dim, cart.eid, pos[0], pos[1], pos[2]));
        if let AnvilNbt::Compound(mut fields) = cart.data.clone() {
            fields.remove(&crate::nbt::NbtString::text("MeguDimension"));
            fields.entry(crate::nbt::NbtString::text("Motion")).or_insert_with(|| {
                anvil_list(vec![
                    AnvilNbt::Double(0.0f64.to_bits()),
                    AnvilNbt::Double(0.0f64.to_bits()),
                    AnvilNbt::Double(0.0f64.to_bits()),
                ])
            });
            fields.entry(crate::nbt::NbtString::text("Rotation")).or_insert_with(|| {
                anvil_list(vec![
                    AnvilNbt::Float(0.0f32.to_bits()),
                    AnvilNbt::Float(0.0f32.to_bits()),
                ])
            });
            if !cart.has_loot_table() {
                let slots = entity_containers()
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .get(&EntityContainerKey::Cart(uuid))
                    .cloned()
                    .unwrap_or_default();
                fields.insert(crate::nbt::NbtString::text("Items"), stacks_to_items_nbt(&slots));
            }
            out.push((dim, uuid, AnvilNbt::Compound(fields)));
        }
    }
    for frame in frames_snapshot {
        let dim = frame.dim();
        let pos = frame.pos().unwrap_or([0.0; 3]);
        let uuid = anvil_entity_nbt_uuid(&frame.data, "UUID")
            .unwrap_or_else(|| anvil_live_entity_uuid("minecraft:item_frame", dim, frame.eid, pos[0], pos[1], pos[2]));
        if let AnvilNbt::Compound(mut fields) = frame.data.clone() {
            fields.remove(&crate::nbt::NbtString::text("MeguDimension"));
            fields.entry(crate::nbt::NbtString::text("Motion")).or_insert_with(|| {
                anvil_list(vec![
                    AnvilNbt::Double(0.0f64.to_bits()),
                    AnvilNbt::Double(0.0f64.to_bits()),
                    AnvilNbt::Double(0.0f64.to_bits()),
                ])
            });
            fields.entry(crate::nbt::NbtString::text("Rotation")).or_insert_with(|| {
                anvil_list(vec![
                    AnvilNbt::Float(0.0f32.to_bits()),
                    AnvilNbt::Float(0.0f32.to_bits()),
                ])
            });
            out.push((dim, uuid, AnvilNbt::Compound(fields)));
        }
    }
    out
}
fn anvil_export_entities() -> Vec<(DimId, AnvilNbt)> {
    let live = mobs().lock().unwrap_or_else(|e| e.into_inner()).clone();
    let imported: std::collections::BTreeMap<(DimId, [u8; 16]), AnvilNbt> =
        anvil_lock(anvil_entities())
            .iter()
            .map(|(&(dim, uuid), tag)| ((dim, uuid), tag.clone()))
            .collect();
    {
        let mut spawns = anvil_lock(anvil_entity_spawns());
        for mob in &live {
            if imported.contains_key(&(mob.dim, mob.uuid)) && spawns.len() < ANVIL_MAX_ENTITY_SPAWNS {
                spawns.insert((mob.dim, mob.uuid));
            }
        }
    }
    let tombstones = anvil_lock(anvil_entity_tombstones()).clone();
    let spawns = anvil_lock(anvil_entity_spawns()).clone();
    let alive: HashSet<(DimId, [u8; 16])> = live.iter().map(|mob| (mob.dim, mob.uuid)).collect();
    let mut by_id: std::collections::BTreeMap<(DimId, [u8; 16]), AnvilNbt> = imported
        .into_iter()
        .filter(|((dim, uuid), _)| {
            !tombstones.contains(uuid)
                && !(spawns.contains(&(*dim, *uuid)) && !alive.contains(&(*dim, *uuid)))
        })
        .collect();
    for mob in live {
        if let Some(tag) = anvil_live_entity_tag(mob.as_ref()) {
            by_id.insert((mob.dim, mob.uuid), tag);
        }
    }
    for (dim, uuid, tag) in anvil_live_nonmob_entities() {
        by_id.insert((dim, uuid), tag);
    }
    by_id.into_iter().map(|((dim, _), tag)| (dim, tag)).collect()
}
fn anvil_entity_vec3(tag: &AnvilNbt, key: &str) -> Option<[f64; 3]> {
    let list = tag.get(key).and_then(AnvilNbt::list)?;
    if list.len() != 3 {
        return None;
    }
    Some([playerdata_f64(&list[0])?, playerdata_f64(&list[1])?, playerdata_f64(&list[2])?])
}
fn anvil_entity_nbt_uuid(tag: &AnvilNbt, key: &str) -> Option<[u8; 16]> {
    match tag.get(key) {
        Some(AnvilNbt::IntArray(values)) => uuid_from_int_array(values),
        _ => None,
    }
}
fn anvil_restore_live_entity(dim: DimId, tag: &AnvilNbt) -> bool {
    let Some(id) = anvil_str(tag, "id") else { return false };
    if id == "minecraft:chest_minecart" {
        let Some(uuid) = anvil_entity_nbt_uuid(tag, "UUID") else {
            return false;
        };
        let AnvilNbt::Compound(mut fields) = tag.clone() else {
            return false;
        };
        if !fields.contains_key(&crate::nbt::NbtString::text("LootTable")) {
            let slots = fields
                .remove(&crate::nbt::NbtString::text("Items"))
                .and_then(|items| items_nbt_to_stacks(&items).ok())
                .unwrap_or_default();
            entity_containers()
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .insert(EntityContainerKey::Cart(uuid), slots);
        }
        fields.insert(
            crate::nbt::NbtString::text("MeguDimension"),
            anvil_s(dim.dimension_id()),
        );
        let eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
        generated_content()
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .carts
            .push(generated_content::Cart {
                eid,
                data: AnvilNbt::Compound(fields),
            });
        return true;
    }
    if matches!(id.as_str(), "minecraft:item_frame" | "minecraft:glow_item_frame") {
        let AnvilNbt::Compound(mut fields) = tag.clone() else {
            return false;
        };
        fields.insert(
            crate::nbt::NbtString::text("MeguDimension"),
            anvil_s(dim.dimension_id()),
        );
        let eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
        generated_content()
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .frames
            .push(generated_content::Frame {
                eid,
                data: AnvilNbt::Compound(fields),
            });
        return true;
    }
    if !matches!(
        id.as_str(),
        "minecraft:item"
            | "minecraft:experience_orb"
            | "minecraft:arrow"
            | "minecraft:spectral_arrow"
            | "minecraft:trident"
            | "minecraft:tnt"
            | "minecraft:ender_pearl"
            | "minecraft:falling_block"
    ) {
        return false;
    }
    let (Some([x, y, z]), Some(motion)) =
        (anvil_entity_vec3(tag, "Pos"), anvil_entity_vec3(tag, "Motion"))
    else {
        return false;
    };
    match id.as_str() {
        "minecraft:item" => {
            let Some(item_tag) = tag.get("Item") else { return false };
            let Some((item, count, comps)) = stack_from_nbt_entry(item_tag, 0) else {
                return false;
            };
            drop_spawn_in_dim(dim, DropSpawn {
                x,
                y,
                z,
                item,
                cnt: count,
                comps,
                age: anvil_num(tag, "Age", 0) as i32,
                target: anvil_entity_nbt_uuid(tag, "Owner"),
                thrower: anvil_entity_nbt_uuid(tag, "Thrower"),
            });
            true
        }
        "minecraft:experience_orb" => {
            let value = anvil_num(tag, "Value", 1).clamp(1, i64::from(i16::MAX));
            let count = anvil_num(tag, "Count", 1).max(1);
            let total = value.saturating_mul(count).clamp(0, i64::from(i16::MAX)) as i16;
            let age = anvil_num(tag, "Age", 0) as i32;
            let eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
            xps().lock().unwrap_or_else(|error| error.into_inner()).push(Xp {
                eid,
                x,
                y,
                z,
                val: total,
                age,
            });
            xp_orb_model().lock().unwrap_or_else(|error| error.into_inner()).insert(
                eid,
                xp_orbs::XpOrb::from_saved(
                    eid,
                    [x, y, z],
                    value as i32,
                    count as i32,
                    age,
                    xp_orbs::SPAWN_HEALTH,
                ),
            );
            set_entity_dim(eid, dim);
            true
        }
        "minecraft:arrow" | "minecraft:spectral_arrow" | "minecraft:trident" => {
            let kind = if id == "minecraft:trident" {
                1
            } else if id == "minecraft:spectral_arrow" {
                2
            } else {
                0
            };
            let (ret_item, ret_comps) = tag
                .get("item")
                .and_then(|item_tag| stack_from_nbt_entry(item_tag, 0))
                .map(|(item, _, comps)| (item, comps))
                .unwrap_or_else(|| {
                    let default = match kind {
                        1 => "minecraft:trident",
                        2 => "minecraft:spectral_arrow",
                        _ => "minecraft:arrow",
                    };
                    (name_to_item(default).unwrap_or(0), Vec::new())
                });
            let owner = anvil_entity_nbt_uuid(tag, "Owner")
                .and_then(|uuid| anvil_live_entity_eid_for_uuid(&uuid))
                .unwrap_or(-1);
            let in_ground = anvil_num(tag, "inGround", 0) != 0;
            let life = anvil_num(tag, "life", 0).max(0);
            let ttl_game = if in_ground {
                (ARROW_TTL_GT as i64 - life).max(1)
            } else {
                ARROW_TTL_GT as i64
            };
            let ttl = server_ticks(ttl_game.max(1) as u64) as i32;
            let damage = anvil_f32(tag, "damage").unwrap_or(if kind == 1 { 8.0 } else { 2.0 });
            let fire_game = anvil_num(tag, "Fire", 0).max(0) as u64;
            let fire = if fire_game > 0 { server_ticks(fire_game) as i32 } else { 0 };
            let loy = if kind == 1 {
                enchant_id("loyalty").map(|id| enchant_level(&ret_comps, id)).unwrap_or(0)
            } else {
                0
            };
            let last_hit = if kind == 1 && anvil_num(tag, "DealtDamage", 0) != 0 { -2 } else { -1 };
            let eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
            arrows().lock().unwrap_or_else(|error| error.into_inner()).push(Arrow {
                eid,
                owner,
                x,
                y,
                z,
                dx: motion[0],
                dy: motion[1],
                dz: motion[2],
                ttl,
                dmg: damage,
                dmg_base: damage,
                fire,
                punch: 0,
                kind,
                loy,
                ret_item,
                ret_comps,
                pierce: anvil_num(tag, "PierceLevel", 0).clamp(0, 127) as i32,
                last_hit,
                stuck: in_ground,
                crit: anvil_num(tag, "crit", 0) != 0,
                shake: anvil_num(tag, "shake", 0).clamp(0, 127) as i32,
                pickup: anvil_num(tag, "pickup", 1).clamp(0, 2) as u8,
            });
            set_entity_dim(eid, dim);
            true
        }
        "minecraft:tnt" => {
            let fuse = anvil_num(tag, "fuse", TNT_FUSE_GT as i64).max(1);
            let eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
            primed().lock().unwrap_or_else(|error| error.into_inner()).push(Primed {
                eid,
                x,
                y,
                z,
                left: server_ticks(fuse as u64) as i32,
            });
            set_entity_dim(eid, dim);
            true
        }
        "minecraft:ender_pearl" => {
            let owner = anvil_entity_nbt_uuid(tag, "Owner")
                .and_then(|uuid| anvil_live_entity_eid_for_uuid(&uuid))
                .unwrap_or(-1);
            let eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
            pearls().lock().unwrap_or_else(|error| error.into_inner()).push(Pearl {
                eid,
                owner,
                x,
                y,
                z,
                dx: motion[0],
                dy: motion[1],
                dz: motion[2],
                ttl: server_ticks(PEARL_TTL_GT) as i32,
            });
            set_entity_dim(eid, dim);
            true
        }
        "minecraft:falling_block" => {
            let Some(block_state) = tag.get("BlockState") else { return false };
            let mut unknown = 0usize;
            let state = anvil_state_id(block_state, &mut unknown);
            if unknown > 0 {
                return false;
            }
            let eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
            falling().lock().unwrap_or_else(|error| error.into_inner()).push(Fall {
                eid,
                x,
                y,
                z,
                dy: motion[1],
                state,
                time: anvil_num(tag, "Time", 0) as i32,
            });
            set_entity_dim(eid, dim);
            note_fall_start_y(eid, y);
            true
        }
        _ => false,
    }
}
fn anvil_drain_generation_effects() {
    with_save_guard(|| {
        for dim in DimId::ALL {
            if let Some((pending, _sources, _flags)) =
                worldgen::take_generation_effects_for_save(dim)
            {
                materialize_generation_payloads_for_dim(dim, pending);
            }
        }
    });
}
fn anvil_save_trace_enabled() -> bool {
    std::env::var_os("MEGU_TRACE_SAVE").is_some()
        || std::env::var_os("MEGU_SAVE_TRACE").is_some()
}
#[cfg(test)]
mod anvil_parity_gaps_tests {
    use super::*;
    fn tmp_anvil_dir(tag: &str) -> std::path::PathBuf {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0); let dir = std::env::temp_dir().join(format!(
            "megu-anvil-gaps-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        )); let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap(); dir
    }
    fn test_player_save() -> PlayerSave {
        PlayerSave {
            position: (DimId::Overworld, 1.5, 64.0, 2.5, 0.0, 0.0),
            inventory: HashMap::new(),
            ender_chest: HashMap::new(),
            held: 0,
            health: 20.0,
            absorption: 0.0,
            food: 20,
            saturation: 5.0,
            exhaustion: 0.0,
            xp_level: 0,
            xp_progress: 0.0,
            xp_total: 0,
            gamemode: 0,
            effects: Vec::new(),
            respawn: None,
        }
    }
    fn entity_tag_of<'a>(list: &'a [(DimId, AnvilNbt)], id: &str) -> Option<&'a AnvilNbt> {
        list.iter()
            .find(|item| anvil_str(&item.1, "id").as_deref() == Some(id))
            .map(|(_, tag)| tag)
    }
    #[test]
    fn scheduled_tick_nbt_round_trips_into_live_queues() {
        let _guard = world_guard(); test_support::require_vanilla_data();
        let leaves = name_to_state("minecraft:oak_leaves").expect("oak_leaves"); let old_blocks = std::mem::replace(
            &mut *block_ticks().lock().unwrap_or_else(|e| e.into_inner()),
            scheduled_ticks::ScheduledTicks::new(),
        ); let old_auth = anvil_lock(anvil_block_ticks_authoritative()).clone();
        let old_fluid_auth = anvil_lock(anvil_fluid_ticks_authoritative()).clone(); let old_owner = GENERATED_FLUID_OWNER.get().map(|slot| {
            let owner = slot.lock().unwrap_or_else(|e| e.into_inner()); (owner.next_order, owner.queue.clone(), owner.owned.clone())
        }); anvil_lock(anvil_block_ticks_authoritative()).clear();
        anvil_lock(anvil_fluid_ticks_authoritative()).clear(); let (cx, cz) = (2, -1);
        let pos = (cx * 16 + 3, 64, cz * 16 + 5); let now = TICK_IDX.load(Ordering::Relaxed) as i64;
        block_ticks().lock().unwrap_or_else(|e| e.into_inner()).schedule(
            scheduled_ticks::ScheduledTick { pos, block: leaves, due: now + 7, priority: 0, sub_order: 0 },
        ); with_fluid_owner(DimId::Overworld, |owner| {
            owner.queue = scheduled_ticks::ScheduledTicks::new(); owner.next_order = 1;
            owner.owned = HashSet::from([pos]); owner.queue.schedule(scheduled_ticks::ScheduledTick {
                pos, block: 2, due: now + 3, priority: 0, sub_order: 0,
            });
        }); let mut fields = std::collections::BTreeMap::new();
        anvil_apply_chunk_ticks(DimId::Overworld, cx, cz, &mut fields); let root = AnvilNbt::Compound(fields);
        let blocks = root.get("block_ticks").and_then(AnvilNbt::list).unwrap(); assert_eq!(blocks.len(), 1);
        assert_eq!(anvil_str(&blocks[0], "i").as_deref(), Some("minecraft:oak_leaves"));
        assert_eq!((anvil_i32(&blocks[0], "t"), anvil_i32(&blocks[0], "x")), (Some(7), Some(pos.0)));
        let fluids = root.get("fluid_ticks").and_then(AnvilNbt::list).unwrap(); assert_eq!(fluids.len(), 1);
        assert_eq!((anvil_str(&fluids[0], "i").as_deref(), anvil_i32(&fluids[0], "t")), (Some("minecraft:lava"), Some(3)));
        *block_ticks().lock().unwrap_or_else(|e| e.into_inner()) = scheduled_ticks::ScheduledTicks::new(); with_fluid_owner(DimId::Overworld, |owner| {
            owner.queue = scheduled_ticks::ScheduledTicks::new(); owner.next_order = 0;
            owner.owned.clear();
        }); anvil_restore_chunk_scheduled_ticks(DimId::Overworld, cx, cz, &root);
        let restored = block_ticks()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .peek_due(i64::MAX, usize::MAX, |c| c == (cx, cz)); assert_eq!(restored.len(), 1);
        assert_eq!((restored[0].pos, restored[0].block, restored[0].due), (pos, leaves, now + 7)); let restored_fluid = with_fluid_owner(DimId::Overworld, |owner| {
            owner.queue.peek_due(i64::MAX, usize::MAX, |c| c == (cx, cz))
        }); assert_eq!(restored_fluid.len(), 1);
        *block_ticks().lock().unwrap_or_else(|e| e.into_inner()) = old_blocks; *anvil_lock(anvil_block_ticks_authoritative()) = old_auth;
        *anvil_lock(anvil_fluid_ticks_authoritative()) = old_fluid_auth; with_fluid_owner(DimId::Overworld, |owner| match &old_owner {
            Some((next, queue, owned)) => {
                owner.next_order = *next; owner.queue = queue.clone();
                owner.owned = owned.clone();
            }
            None => {
                owner.next_order = 0; owner.queue = scheduled_ticks::ScheduledTicks::new();
                owner.owned.clear();
            }
        });
    }
    #[test]
    fn playerdata_extra_fields_and_recipe_book_round_trip() {
        let _guard = world_guard(); let old_extras = player_extra_saves().lock().unwrap_or_else(|e| e.into_inner()).clone();
        let old_books = recipe_books().lock().unwrap_or_else(|e| e.into_inner()).clone();
        let old_players = saved_players().lock().unwrap_or_else(|e| e.into_inner()).clone(); let dir = tmp_anvil_dir("playerdata");
        let uuid = [0x5au8; 16]; set_saved_player_seen_credits(uuid, true);
        set_saved_player_enchantment_seed(uuid, Some(-12345)); let mut book = PlayerRecipeBook::default();
        book.unlocked.insert("minecraft:stick".to_owned()); book.displayed.insert("minecraft:stick".to_owned());
        book.settings.set(RecipeBookCategory::Crafting, true, false); recipe_books().lock().unwrap_or_else(|e| e.into_inner()).insert(uuid, book.clone());
        let save = test_player_save(); write_playerdata_dat(&dir, &uuid, &save).unwrap();
        player_extra_saves().lock().unwrap_or_else(|e| e.into_inner()).clear(); recipe_books().lock().unwrap_or_else(|e| e.into_inner()).clear();
        saved_players().lock().unwrap_or_else(|e| e.into_inner()).clear(); assert_eq!(load_all_playerdata_dat(&dir).unwrap(), 1);
        assert_eq!(saved_player_enchantment_seed(&uuid), Some(-12345)); assert!(saved_player_seen_credits(&uuid));
        assert_eq!(recipe_books().lock().unwrap_or_else(|e| e.into_inner()).get(&uuid), Some(&book)); let root = playerdata_nbt_root(&uuid, &save);
        assert_eq!(anvil_i32(&root, "XpSeed"), Some(-12345)); let bytes = playerdata_to_bytes(&uuid, &save).unwrap();
        let (recorded, _, _) = playerdata_from_bytes(&bytes).unwrap(); assert_eq!(recorded, Some(uuid));
        *player_extra_saves().lock().unwrap_or_else(|e| e.into_inner()) = old_extras; *recipe_books().lock().unwrap_or_else(|e| e.into_inner()) = old_books;
        *saved_players().lock().unwrap_or_else(|e| e.into_inner()) = old_players; let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn vanilla_stats_and_advancement_json_round_trip() {
        let _guard = world_guard(); let old_done = std::mem::take(&mut *adv_done().lock().unwrap_or_else(|e| e.into_inner()));
        let old_core = std::mem::replace(
            &mut *player_advancements().lock().unwrap_or_else(|e| e.into_inner()),
            AdvancementTracker::default(),
        ); let old_dp = std::mem::take(&mut *adv_prog().lock().unwrap_or_else(|e| e.into_inner()));
        let old_stats = std::mem::take(&mut *player_stats().lock().unwrap_or_else(|e| e.into_inner())); let old_names = anvil_lock(anvil_player_names()).clone();
        let dir = tmp_anvil_dir("aux-json"); let uuid = [0x6bu8; 16];
        anvil_remember_player_name(uuid, "AdvTester"); let stone_id = rbs_protocol_table()
            .registry_id("minecraft:block", "minecraft:stone")
            .expect("stone") as i32; let custom_id = custom_stat_id("minecraft:play_time").expect("play_time");
        let mut stats = PlayerStats::new(); stats.increment(StatCategory::Mined, stone_id, 5);
        stats.increment(StatCategory::Custom, custom_id, 7); player_stats().lock().unwrap_or_else(|e| e.into_inner()).insert(uuid, stats);
        let mut core_id = None; {
            let mut tracker = player_advancements().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(def) = tracker.definitions.first() {
                if let Some(criterion) = def.requirements.iter().flat_map(|g| g.iter().copied()).next() {
                    let id = def.id.to_owned(); tracker.grant_criterion("AdvTester", &id, criterion, 1_700_000_000_000);
                    core_id = Some((id, criterion.to_owned()));
                }
            }
        }
        {
            let mut done = adv_done().lock().unwrap_or_else(|e| e.into_inner()); let row = done.entry("AdvTester".to_owned()).or_default();
            row.insert("test:dp".to_owned());
            if let Some((id, _)) = &core_id {
                row.insert(id.clone());
            }
        }
        adv_prog().lock().unwrap_or_else(|e| e.into_inner()).insert(
            "AdvTester".to_owned(),
            HashMap::from([("test:dp".to_owned(), HashSet::from(["crit".to_owned()]))]),
        ); assert!(anvil_write_player_aux_json(&dir, ANVIL_DATA_VERSION).unwrap() >= 2);
        for path in [
            dir.join("stats").join(format!("{}.json", anvil_uuid_dashed(&uuid))),
            dir.join("advancements").join(format!("{}.json", anvil_uuid_dashed(&uuid))),
        ] {
            assert!(path.is_file(), "missing {}", path.display());
        }
        player_stats().lock().unwrap_or_else(|e| e.into_inner()).clear(); adv_prog().lock().unwrap_or_else(|e| e.into_inner()).clear();
        adv_done().lock().unwrap_or_else(|e| e.into_inner()).clear(); *player_advancements().lock().unwrap_or_else(|e| e.into_inner()) = AdvancementTracker::default();
        anvil_load_player_aux_json(&dir).unwrap(); let loaded = player_stats()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&uuid)
            .cloned()
            .expect("stats"); assert_eq!(loaded.counts.get(&(StatCategory::Mined, stone_id)), Some(&5));
        assert!(adv_prog()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get("AdvTester")
            .is_some_and(|rows| rows["test:dp"].contains("crit")));
        {
            let done = adv_done().lock().unwrap_or_else(|e| e.into_inner());
            assert!(done["AdvTester"].contains("test:dp"));
            if let Some((id, _)) = &core_id {
                assert!(done["AdvTester"].contains(id));
            }
        }
        if let Some((id, criterion)) = core_id {
            let tracker = player_advancements().lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(tracker.progress["AdvTester"][id.as_str()][criterion.as_str()], 1_700_000_000_000);
        }
        *adv_done().lock().unwrap_or_else(|e| e.into_inner()) = old_done; *player_advancements().lock().unwrap_or_else(|e| e.into_inner()) = old_core;
        *adv_prog().lock().unwrap_or_else(|e| e.into_inner()) = old_dp; *player_stats().lock().unwrap_or_else(|e| e.into_inner()) = old_stats;
        *anvil_lock(anvil_player_names()) = old_names; let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn level_dat_dragon_fight_and_custom_boss_events_round_trip() {
        let _guard = world_guard(); let old_fight = end_dragon_fight_save();
        let old_extras = anvil_lock(anvil_dragon_fight_extras()).clone(); let old_bars = std::mem::take(&mut *bossbars().lock().unwrap_or_else(|e| e.into_inner()));
        let (dragon, portal, player_uuid) = ([0x22u8; 16], (0, 77, 0), [0x11u8; 16]); set_end_dragon_fight_save(Some(EndDragonFightSave {
            dragon_killed: true,
            previously_killed: true,
            dragon_uuid: Some(dragon),
            exit_portal_origin: Some(portal),
            crystals_alive: 3,
        })); *anvil_lock(anvil_dragon_fight_extras()) = Some(AnvilDragonFightExtras {
            needs_state_scanning: Some(false),
            is_respawning: false,
            gateways: Some(vec![1, 4, 9]),
        }); bossbars().lock().unwrap_or_else(|e| e.into_inner()).insert(
            "minecraft:parity_bar".to_owned(),
            Bossbar {
                name: "Parity Bar".to_owned(),
                color: 2,
                style: 1,
                value: 25,
                max: 100,
                visible: true,
                darken_screen: false,
                play_boss_music: true,
                create_world_fog: false,
                players: HashSet::from([player_uuid]),
            },
        ); let level = anvil_level_dat_from_state("parity", ANVIL_DATA_VERSION);
        let root = level.root_data(); let fight = root.get("DragonFight").expect("DragonFight");
        assert_eq!((anvil_num(fight, "DragonKilled", 0), anvil_num(fight, "PreviouslyKilled", 0)), (1, 1));
        assert_eq!(fight.get("Dragon"), Some(&AnvilNbt::IntArray(uuid_to_int_array(&dragon)))); assert_eq!(
            fight.get("ExitPortalLocation"),
            Some(&AnvilNbt::IntArray(vec![portal.0, portal.1, portal.2]))
        ); let events = root.get("CustomBossEvents").expect("CustomBossEvents");
        let bar = events.get("minecraft:parity_bar").expect("bar"); assert_eq!(anvil_str(bar, "Color"), anvil_boss_bar_color_name(2));
        assert_eq!(anvil_str(bar, "Overlay"), anvil_boss_bar_overlay_name(1)); assert_eq!(anvil_i32(bar, "Value"), Some(25));
        assert_eq!(anvil_component_text(&anvil_str(bar, "Name").unwrap()), "Parity Bar"); set_end_dragon_fight_save(None);
        *anvil_lock(anvil_dragon_fight_extras()) = None; bossbars().lock().unwrap_or_else(|e| e.into_inner()).clear();
        anvil_apply_level_parity(&level); let restored = end_dragon_fight_save().expect("fight restored");
        assert!(restored.dragon_killed && restored.previously_killed); assert_eq!((restored.dragon_uuid, restored.exit_portal_origin), (Some(dragon), Some(portal)));
        let bars = bossbars().lock().unwrap_or_else(|e| e.into_inner()); let bar = bars.get("minecraft:parity_bar").expect("bar restored");
        assert_eq!((bar.name.as_str(), bar.color, bar.style), ("Parity Bar", 2, 1)); assert_eq!((bar.value, bar.max, bar.visible), (25, 100, true));
        assert!(bar.players.contains(&player_uuid)); drop(bars);
        set_end_dragon_fight_save(old_fight); *anvil_lock(anvil_dragon_fight_extras()) = old_extras;
        *bossbars().lock().unwrap_or_else(|e| e.into_inner()) = old_bars;
    }
    #[test]
    fn raids_saved_data_nbt_round_trips() {
        let _guard = world_guard(); let old_raids = std::mem::take(&mut *saved_raids().lock().unwrap_or_else(|e| e.into_inner()));
        let old_owned = anvil_lock(anvil_raids_owned()).clone(); let old_extras = anvil_lock(anvil_raids_extras()).clone();
        let raid = Raid {
            center: (10, 64, -5),
            state: RaidState::InProgress,
            regular_waves: 5,
            total_waves: 6,
            waves_spawned: 2,
            countdown: 123,
            ticks_elapsed: 456,
            remaining: HashSet::new(),
            roster: HashMap::new(),
            participants: std::collections::BTreeSet::from([[0x44u8; 16]]),
            omen_level: 2,
        }; let entry = anvil_raid_nbt(&raid, 7);
        assert_eq!((anvil_str(&entry, "Status").as_deref(), anvil_i32(&entry, "NumGroups"), anvil_i32(&entry, "BadOmenLevel"), anvil_i32(&entry, "PreRaidTicks")), (Some("ongoing"), Some(5), Some(2), Some(123)));
        let data = anvil_obj(&[
            ("NextAvailableID", AnvilNbt::Int(8)),
            ("Tick", AnvilNbt::Int(0)),
            ("Raids", anvil_list(vec![entry])),
        ]); let decoded = anvil_decode_raids_data(DimId::Overworld, &data);
        assert_eq!(decoded.len(), 1); let got = &decoded[0].1;
        assert_eq!(
            (got.center, got.state, got.regular_waves, got.total_waves, got.waves_spawned),
            ((10, 64, -5), RaidState::InProgress, 5, 6, 2)
        ); assert_eq!((got.countdown, got.ticks_elapsed, got.omen_level), (123, 456, 2));
        assert!(got.participants.contains(&[0x44u8; 16])); saved_raids().lock().unwrap_or_else(|e| e.into_inner()).push((DimId::Overworld, raid));
        anvil_lock(anvil_raids_owned()).clear(); let dir = tmp_anvil_dir("raids");
        assert_eq!(anvil_write_raids_dat(&dir, ANVIL_DATA_VERSION).unwrap(), 1); let bytes = std::fs::read(dir.join("data").join("raids.dat")).unwrap();
        let (_, root) = crate::nbt::read_gzip(&bytes, ANVIL_LEVEL_NBT_BUDGET).unwrap();
        let restored = anvil_decode_raids_data(DimId::Overworld, root.get("data").unwrap()); assert_eq!(restored.len(), 1);
        *saved_raids().lock().unwrap_or_else(|e| e.into_inner()) = old_raids; *anvil_lock(anvil_raids_owned()) = old_owned;
        *anvil_lock(anvil_raids_extras()) = old_extras; let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn live_non_mob_entities_round_trip() {
        let _guard = world_guard(); test_support::require_vanilla_data();
        let old_mobs = std::mem::take(&mut *mobs().lock().unwrap_or_else(|e| e.into_inner()));
        let old_drops = std::mem::take(&mut *drops().lock().unwrap_or_else(|e| e.into_inner()));
        let old_drop_dims = std::mem::take(&mut *drop_dims().lock().unwrap_or_else(|e| e.into_inner()));
        let old_pending = std::mem::take(&mut *drop_pending().lock().unwrap_or_else(|e| e.into_inner()));
        let old_xps = std::mem::take(&mut *xps().lock().unwrap_or_else(|e| e.into_inner()));
        let old_arrows = std::mem::take(&mut *arrows().lock().unwrap_or_else(|e| e.into_inner()));
        let old_primed = std::mem::take(&mut *primed().lock().unwrap_or_else(|e| e.into_inner()));
        let old_pearls = std::mem::take(&mut *pearls().lock().unwrap_or_else(|e| e.into_inner()));
        let old_falling = std::mem::take(&mut *falling().lock().unwrap_or_else(|e| e.into_inner()));
        let old_dims = entity_dims().read().unwrap_or_else(|e| e.into_inner()).clone(); let old_anvil_entities = anvil_lock(anvil_entities()).clone();
        let old_tombstones = anvil_lock(anvil_entity_tombstones()).clone(); let old_spawns = anvil_lock(anvil_entity_spawns()).clone();
        let old_fall_starts = fall_start_y().lock().unwrap_or_else(|e| e.into_inner()).clone();
        let old_orb_models = xp_orb_model().lock().unwrap_or_else(|e| e.into_inner()).clone(); anvil_lock(anvil_entities()).clear();
        anvil_lock(anvil_entity_tombstones()).clear(); anvil_lock(anvil_entity_spawns()).clear();
        let (stone, arrow_item, sand) = (
            name_to_item("minecraft:stone").expect("stone"),
            name_to_item("minecraft:arrow").expect("arrow"),
            name_to_state("minecraft:sand").expect("sand"),
        ); let (target, thrower) = ([0x91u8; 16], [0x81u8; 16]);
        drops().lock().unwrap_or_else(|e| e.into_inner()).push(Drop {
            eid: 880_001, x: 1.5, y: 64.0, z: 2.5, item: stone, cnt: 3, comps: Vec::new(),
            age: 4, target: Some(target), thrower: Some(thrower),
        }); xps().lock().unwrap_or_else(|e| e.into_inner()).push(Xp {
            eid: 880_002, x: 3.0, y: 65.0, z: 4.0, val: 7, age: 11,
        }); let arrow = Arrow {
            eid: 880_003, owner: -1, x: 5.0, y: 66.0, z: 7.0, dx: 0.25, dy: -0.1, dz: 0.5,
            ttl: 1200, dmg: 5.0, fire: 0, punch: 0, kind: 0, loy: 0, ret_item: arrow_item,
            ret_comps: Vec::new(), pierce: 2, last_hit: -1, stuck: false, dmg_base: 4.0,
            crit: true, shake: 0, pickup: 1,
        }; arrows().lock().unwrap_or_else(|e| e.into_inner()).push(arrow.clone());
        arrows().lock().unwrap_or_else(|e| e.into_inner()).push(Arrow {
            eid: 880_004, kind: 2, ret_item: 0, crit: false, ..arrow
        }); primed().lock().unwrap_or_else(|e| e.into_inner()).push(Primed {
            eid: 880_005, x: 8.5, y: 70.0, z: 8.5, left: 40,
        }); pearls().lock().unwrap_or_else(|e| e.into_inner()).push(Pearl {
            eid: 880_006, owner: -1, x: 9.0, y: 71.0, z: 9.0, dx: 0.5, dy: 0.25, dz: -0.75, ttl: 100,
        }); falling().lock().unwrap_or_else(|e| e.into_inner()).push(Fall {
            eid: 880_007, x: 10.5, y: 72.0, z: 10.5, dy: -0.2, state: sand, time: 3,
        });
        for eid in 880_001..=880_007 {
            set_entity_dim(eid, DimId::Overworld);
        }
        let exported = anvil_export_entities(); assert_eq!(exported.len(), 7);
        let item = entity_tag_of(&exported, "minecraft:item").expect("item"); let stack = item.get("Item").expect("item stack");
        assert_eq!(item.get("Age"), Some(&AnvilNbt::Short(4))); assert_eq!((anvil_str(stack, "id"), anvil_num(stack, "count", 0)), (Some("minecraft:stone".to_owned()), 3));
        assert_eq!(item.get("Owner"), Some(&AnvilNbt::IntArray(uuid_to_int_array(&target))));
        assert_eq!(item.get("Thrower"), Some(&AnvilNbt::IntArray(uuid_to_int_array(&thrower))));
        let orb = entity_tag_of(&exported, "minecraft:experience_orb").expect("xp"); assert_eq!((anvil_num(orb, "Value", 0), anvil_num(orb, "Age", 0)), (7, 11));
        let plain = entity_tag_of(&exported, "minecraft:arrow").expect("arrow"); assert_eq!((anvil_num(plain, "PierceLevel", 0), anvil_num(plain, "crit", 0)), (2, 1));
        assert!(entity_tag_of(&exported, "minecraft:spectral_arrow").is_some());
        assert!((anvil_f32(plain, "damage").unwrap_or(0.0) - 4.0).abs() < 1e-6); let tnt = entity_tag_of(&exported, "minecraft:tnt").expect("tnt");
        assert_eq!(anvil_num(tnt, "fuse", 0), 40);
        assert_eq!(tnt.get("block_state").and_then(|s| anvil_str(s, "Name")).as_deref(), Some("minecraft:tnt")); let pearl = entity_tag_of(&exported, "minecraft:ender_pearl").expect("pearl");
        assert!((anvil_entity_vec3(pearl, "Motion").unwrap()[0] - 0.5).abs() < 1e-6);
        let fall = entity_tag_of(&exported, "minecraft:falling_block").expect("falling_block");
        assert_eq!((fall.get("BlockState").and_then(|s| anvil_str(s, "Name")).as_deref(), anvil_i32(fall, "Time")), (Some("minecraft:sand"), Some(3)));
        *drops().lock().unwrap_or_else(|e| e.into_inner()) = Vec::new(); *drop_dims().lock().unwrap_or_else(|e| e.into_inner()) = HashMap::new();
        *drop_pending().lock().unwrap_or_else(|e| e.into_inner()) = HashSet::new(); *xps().lock().unwrap_or_else(|e| e.into_inner()) = Vec::new();
        *arrows().lock().unwrap_or_else(|e| e.into_inner()) = Vec::new(); *primed().lock().unwrap_or_else(|e| e.into_inner()) = Vec::new();
        *pearls().lock().unwrap_or_else(|e| e.into_inner()) = Vec::new(); *falling().lock().unwrap_or_else(|e| e.into_inner()) = Vec::new();
        for (_, tag) in &exported {
            assert!(anvil_restore_live_entity(DimId::Overworld, tag));
        }
        let restored_drop = drops().lock().unwrap_or_else(|e| e.into_inner())[0].clone(); assert_eq!((restored_drop.cnt, restored_drop.age), (3, 4));
        let restored_xp = xps().lock().unwrap_or_else(|e| e.into_inner()); assert_eq!((restored_xp.len(), restored_xp[0].val, restored_xp[0].age), (1, 7, 11));
        drop(restored_xp); let restored_arrows = arrows().lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(restored_arrows.len(), 2); assert!(restored_arrows.iter().any(|a| a.kind == 0 && a.crit && a.pierce == 2));
        drop(restored_arrows); assert_eq!(primed().lock().unwrap_or_else(|e| e.into_inner())[0].left, 40);
        assert!((pearls().lock().unwrap_or_else(|e| e.into_inner())[0].dx - 0.5).abs() < 1e-6);
        { let guard = falling().lock().unwrap_or_else(|e| e.into_inner()); assert_eq!((guard[0].state, guard[0].time), (sand, 3)); }
        *mobs().lock().unwrap_or_else(|e| e.into_inner()) = old_mobs;
        *drops().lock().unwrap_or_else(|e| e.into_inner()) = old_drops; *drop_dims().lock().unwrap_or_else(|e| e.into_inner()) = old_drop_dims;
        *drop_pending().lock().unwrap_or_else(|e| e.into_inner()) = old_pending; *xps().lock().unwrap_or_else(|e| e.into_inner()) = old_xps;
        *arrows().lock().unwrap_or_else(|e| e.into_inner()) = old_arrows; *primed().lock().unwrap_or_else(|e| e.into_inner()) = old_primed;
        *pearls().lock().unwrap_or_else(|e| e.into_inner()) = old_pearls; *falling().lock().unwrap_or_else(|e| e.into_inner()) = old_falling;
        *entity_dims().write().unwrap_or_else(|e| e.into_inner()) = old_dims; *anvil_lock(anvil_entities()) = old_anvil_entities;
        *anvil_lock(anvil_entity_tombstones()) = old_tombstones; *anvil_lock(anvil_entity_spawns()) = old_spawns;
        *fall_start_y().lock().unwrap_or_else(|e| e.into_inner()) = old_fall_starts;
        *xp_orb_model().lock().unwrap_or_else(|e| e.into_inner()) = old_orb_models;
    }
}
