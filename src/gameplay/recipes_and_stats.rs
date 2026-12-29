// SPDX-License-Identifier: LGPL-3.0-or-later
// Core recipe-book, statistics, and tab-list codecs live in
// `megu_sim::recipes_and_stats`; this file keeps only the host `Client` /
// `server_stores_root()` wiring and integration tests.
pub(crate) use super::*;
pub(crate) use megu_sim::recipes_and_stats::*;

/// `Stats.CUSTOM.get(name)` for a live client: the resolved registry id, or an
/// observed miss.
pub(crate) fn stat_increment_custom(c: &Client, name: &str, delta: i32) {
    match custom_stat_id(name) {
        Some(id) => stat_increment(c, StatCategory::Custom, id, delta),
        None => note_custom_stat_miss(name),
    }
}

/// `Stats.INTERACT_WITH_*` for a workstation the player just opened.
pub(crate) fn stat_increment_block_interact(c: &Client, block_name: &str) {
    if let Some(id) = custom_stat_id_for_block("interact_with", block_name) {
        stat_increment(c, StatCategory::Custom, id, 1);
    }
}

/// `ServerPlayerGameMode.useItem`: `Stats.ITEM_USED` for the item whose own
/// `use` ran to completion, keyed by the item registry id.
pub(crate) fn stat_increment_used(c: &Client, item: i64) {
    if let Ok(stat_id) = i32::try_from(item) {
        stat_increment(c, StatCategory::Used, stat_id, 1);
    }
}

/// `Stats.OPEN_CHEST`/`OPEN_BARREL`/`OPEN_SHULKER_BOX`/`OPEN_ENDERCHEST` for a
/// storage window the player just opened.
pub(crate) fn stat_increment_container_open(c: &Client, block_name: &str) {
    if let Some(id) = custom_stat_id_for_block("open", block_name) {
        stat_increment(c, StatCategory::Custom, id, 1);
    }
}

// ---------------------------------------------------------------------------
// recipe unlocks: obtaining an item grants every recipe that uses it
// ---------------------------------------------------------------------------
//
// Vanilla's owner is `ServerRecipeBook` + the `minecraft:recipes/**` advancement
// files: a recipe unlocks when the player first holds one of its ingredients,
// and the grant goes out as `ClientboundRecipePacket` ADD. The ingredient sets
// here come from the same `data/<ns>/(recipe|recipes)/**.json` walk the `0x77`
// recipe packet is built from (`update_recipe_files`), so the book can only
// offer recipes the client was told about.

/// The keys a recipe JSON spells its ingredients under, across every family the
/// 1.21.1 serializers carry: shaped `key`, shapeless/cooking `ingredients`,
/// stonecutting/smithing singular slots.
const RBS_INGREDIENT_KEYS: &[&str] = &[
    "ingredients",
    "ingredient",
    "key",
    "template",
    "base",
    "addition",
];

/// Index key prefix for a tag ingredient (`tag:minecraft:oak_logs`); an
/// explicit item is keyed as `item:oak_log`.
const RBS_INDEX_TAG: &str = "tag:";
const RBS_INDEX_ITEM: &str = "item:";

fn rbs_index_key_item(name: &str) -> String {
    format!("{RBS_INDEX_ITEM}{}", dp_bare_id(&dp_norm_id(name)))
}

fn rbs_index_key_tag(name: &str) -> String {
    format!("{RBS_INDEX_TAG}{}", dp_norm_id(name.trim_start_matches('#')))
}

/// Every ingredient key an ingredient spec names. Tags stay unexpanded here: a
/// tag's membership is the loaded `item` tag registry's answer, read at query
/// time by [`item_in_tag_or_vanilla`] — expanding it at build time would freeze
/// whatever the packs happened to declare.
fn rbs_ingredient_keys(spec: &J, out: &mut std::collections::BTreeSet<String>) {
    match spec {
        J::Str(s) => {
            let s = s.trim();
            if s.is_empty() {
                return;
            }
            out.insert(match s.strip_prefix('#') {
                Some(tag) => rbs_index_key_tag(tag),
                None => rbs_index_key_item(s),
            });
        }
        J::Arr(items) => {
            for item in items {
                rbs_ingredient_keys(item, out);
            }
        }
        J::Obj(_) => {
            if let Some(item) = spec.get("item").map(J::str).filter(|s| !s.is_empty()) {
                out.insert(rbs_index_key_item(item));
            }
            if let Some(tag) = spec.get("tag").map(J::str).filter(|s| !s.is_empty()) {
                out.insert(rbs_index_key_tag(tag));
            }
        }
        J::Null | J::Num(_) => {}
    }
}

/// Bound on the unlock index: at most this many distinct ingredient keys and
/// recipe ids are remembered. Vanilla's own set is a few thousand ids, so the
/// caps only bind a pathological pack tree — and the cap is announced rather
/// than silently truncating the book.
const RBS_RECIPE_INDEX_MAX_RECIPES: usize = 1 << 16;
const RBS_RECIPE_INDEX_MAX_KEYS: usize = 1 << 18;

fn note_recipe_index_capped() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        eprintln!(
            "megu-server: recipes: the unlock index hit its cap ({} recipes, {} ingredient \
             keys) — later recipes are not auto-unlocked",
            RBS_RECIPE_INDEX_MAX_RECIPES, RBS_RECIPE_INDEX_MAX_KEYS
        );
    });
}

/// `ingredient key -> recipe ids`, rebuilt once per datapack revision
/// (`CONTENT_REVISION`) because it walks every recipe file.
fn rbs_recipe_unlock_index_build() -> HashMap<String, Vec<String>> {
    let mut index: HashMap<String, Vec<String>> = HashMap::new();
    let mut recipes = 0usize;
    for (path, body) in update_recipe_files() {
        if recipes >= RBS_RECIPE_INDEX_MAX_RECIPES {
            note_recipe_index_capped();
            break;
        }
        let Some(id) = rbs_recipe_id(&path) else {
            continue;
        };
        let Some(json) = jparse(body.as_bytes()) else {
            continue;
        };
        recipes += 1;
        let mut keys = std::collections::BTreeSet::new();
        for key in RBS_INGREDIENT_KEYS {
            if let Some(spec) = json.get(key) {
                rbs_ingredient_keys(spec, &mut keys);
            }
        }
        for key in keys {
            if index.len() >= RBS_RECIPE_INDEX_MAX_KEYS && !index.contains_key(&key) {
                note_recipe_index_capped();
                continue;
            }
            index.entry(key).or_default().push(id.clone());
        }
    }
    for ids in index.values_mut() {
        ids.sort();
        ids.dedup();
    }
    index
}

pub(crate) type RecipeUnlockIndexCache = (u64, HashMap<String, Vec<String>>);

pub(crate) fn rbs_recipe_unlock_index() -> &'static Mutex<RecipeUnlockIndexCache> {
    &server_stores_root().rbs_recipe_unlock_index
}

/// The recipe ids whose ingredients name `item_name`, sorted: the explicit item
/// key plus every `#tag` ingredient the item is a member of.
fn recipes_unlocked_by_item(item_name: &str) -> Vec<String> {
    let bare = dp_bare_id(&dp_norm_id(item_name)).to_owned();
    let revision = content_revision();
    let mut index = rbs_recipe_unlock_index()
        .lock_unpoison();
    if index.0 != revision {
        index.1 = rbs_recipe_unlock_index_build();
        index.0 = revision;
    }
    let mut ids = index
        .1
        .get(&rbs_index_key_item(&bare))
        .cloned()
        .unwrap_or_default();
    let Some(item_id) = name_to_item(&bare) else {
        return ids;
    };
    for (key, tagged) in &index.1 {
        let Some(tag) = key.strip_prefix(RBS_INDEX_TAG) else {
            continue;
        };
        if item_in_tag_or_vanilla(item_id, &bare, tag) {
            ids.extend(tagged.iter().cloned());
        }
    }
    ids.sort();
    ids.dedup();
    ids
}

/// `ServerRecipeBook.addRecipes` + one `0x41` ADD packet: unlock every id the
/// server actually knows and report the ones that flipped. Recipes already in
/// the book — and ids no loaded datapack declares — are skipped in silence,
/// matching vanilla's `byKey` miss.
pub(crate) fn unlock_named_recipes_and_sync(c: &Client, ids: &[String]) -> Vec<String> {
    let universe: std::collections::BTreeSet<String> = recipe_ids()
        .lock_unpoison()
        .iter()
        .cloned()
        .collect();
    let mut changed: Vec<String> = Vec::new();
    let packet = {
        let mut books = recipe_books().lock_unpoison();
        let book = books.entry(c.uuid).or_default();
        for id in ids {
            if universe.contains(id) && book.unlock(id) {
                changed.push(id.clone());
            }
        }
        if changed.is_empty() {
            None
        } else {
            changed.sort();
            Some(encode_update_recipes_book(&UpdateRecipesBook {
                action: RecipeBookAction::Add,
                settings: book.settings,
                recipes: changed.clone(),
                to_highlight: Vec::new(),
            }))
        }
    };
    if let Some(payload) = packet {
        let _ = send_packet(
            &mut c.sock.lock_unpoison(),
            0x41,
            payload,
        );
    }
    changed
}

/// Unlock every recipe `item_name` is an ingredient of and push the `0x41` ADD
/// the client's Recipe Book needs to populate organically. Returns the ids that
/// flipped.
pub(crate) fn unlock_recipes_for_item_and_sync(c: &Client, item_name: &str) -> Vec<String> {
    let ids = recipes_unlocked_by_item(item_name);
    if ids.is_empty() {
        return Vec::new();
    }
    unlock_named_recipes_and_sync(c, &ids)
}

/// One result-slot take: `Stats.ITEM_CRAFTED` for the taken count plus the
/// recipe unlocks the new stack earns. The advancement triggers are the
/// caller's, through [`crafted_take_triggers`], so a shift-click's repeated
/// takes walk the advancement set once instead of once per stack.
///
/// Callers must hold no inventory or cursor guard: the unlock path re-reads the
/// recipe book and the socket.
pub(crate) fn crafted_take_stats_and_unlock(c: &Client, item: i64, count: u8) {
    if item <= 0 || count == 0 {
        return;
    }
    let Ok(stat_id) = i32::try_from(item) else {
        return;
    };
    stat_increment(c, StatCategory::Crafted, stat_id, i32::from(count));
    if let Some(name) = item_to_name(item) {
        let _ = unlock_recipes_for_item_and_sync(c, name);
    }
}

/// `ResultSlot.checkTakeAchievements`'s trigger half: a take changed the
/// player's inventory and completed a recipe.
///
/// Callers must hold no inventory guard — the `inventory_changed` predicate
/// reads the inventory.
pub(crate) fn crafted_take_triggers(c: &Client) {
    adv_event(&c.name, "inventory_changed", None);
    adv_event(&c.name, "recipe_crafted", None);
}

// ---------------------------------------------------------------------------
// tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod recipes_and_stats_host_tests {
    use super::*;

    #[test]
    fn knowledge_book_recipes_unlock_named_ids_into_the_uuid_keyed_book() {
        let _world = crate::world_guard();
        let (mut client, mut rx) = crate::effect_tests::client_pair_with_eid(931_402);
        client.uuid = [0x42; 16];
        let client = Arc::new(client);
        let saved_books =
            std::mem::take(&mut *recipe_books().lock_unpoison());
        let saved_ids = std::mem::take(&mut *recipe_ids().lock_unpoison());
        for id in ["fixture:one", "fixture:two"] {
            recipe_ids()
                .lock_unpoison()
                .insert(id.to_owned());
        }
        let named = vec![
            "fixture:one".to_owned(),
            "fixture:absent".to_owned(),
            "fixture:two".to_owned(),
        ];
        let unlocked = unlock_named_recipes_and_sync(&client, &named);
        assert_eq!(
            unlocked,
            vec!["fixture:one".to_owned(), "fixture:two".to_owned()]
        );
        let book = player_recipe_book(client.uuid);
        assert!(book.is_unlocked("fixture:one") && book.is_unlocked("fixture:two"));
        // An id no loaded datapack declares is skipped, matching vanilla's
        // `byKey` miss, and stays out of the book.
        assert!(!book.is_unlocked("fixture:absent"));
        let deadline = Instant::now() + std::time::Duration::from_millis(250);
        let (id, body) = read_packet(&mut rx, deadline).expect("0x41 ADD packet");
        assert_eq!(id, 0x41);
        let mut rest = &body[..];
        assert_eq!(
            decode_update_recipes_book(&mut rest)
                .expect("recipe book payload")
                .recipes,
            unlocked
        );

        *recipe_books().lock_unpoison() = saved_books;
        *recipe_ids().lock_unpoison() = saved_ids;
    }

    /// Obtaining an ingredient unlocks every loaded recipe that uses it, and the
    /// grant lands on the UUID-keyed `PlayerRecipeBook` with one `0x41` ADD the
    /// client's Recipe Book can render.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn obtaining_an_ingredient_unlocks_its_recipes_into_the_uuid_keyed_book() {
        let _world = crate::world_guard();
        let plank_recipes = recipes_unlocked_by_item("minecraft:oak_log");
        assert!(
            plank_recipes.iter().any(|id| id == "minecraft:oak_planks"),
            "{plank_recipes:?}"
        );
        assert!(!recipes_unlocked_by_item("minecraft:oak_planks")
            .iter()
            .any(|id| id == "minecraft:oak_planks"));
        assert!(recipes_unlocked_by_item("minecraft:not_an_item_at_all").is_empty());

        let (mut client, mut rx) = crate::effect_tests::client_pair_with_eid(931_401);
        client.uuid = [0x41; 16];
        let client = Arc::new(client);
        let saved_books = std::mem::take(&mut *recipe_books().lock_unpoison());
        let saved_ids = std::mem::take(&mut *recipe_ids().lock_unpoison());
        recipe_ids()
            .lock_unpoison()
            .insert("minecraft:oak_planks".to_owned());

        let unlocked = unlock_recipes_for_item_and_sync(&client, "minecraft:oak_log");
        assert_eq!(unlocked, vec!["minecraft:oak_planks".to_owned()]);
        assert!(player_recipe_book(client.uuid).is_unlocked("minecraft:oak_planks"));
        let deadline = Instant::now() + std::time::Duration::from_millis(250);
        let (id, body) = read_packet(&mut rx, deadline).expect("0x41 ADD packet");
        assert_eq!(id, 0x41);
        let mut rest = &body[..];
        let packet = decode_update_recipes_book(&mut rest).expect("recipe book payload");
        assert_eq!(packet.action, RecipeBookAction::Add);
        assert_eq!(packet.recipes, unlocked);

        assert!(unlock_recipes_for_item_and_sync(&client, "minecraft:oak_log").is_empty());
        assert!(read_packet(&mut rx, deadline).is_none());

        *recipe_books().lock_unpoison() = saved_books;
        *recipe_ids().lock_unpoison() = saved_ids;
    }

    /// One result-slot take is one `Stats.ITEM_CRAFTED` counter for the taken
    /// item, keyed by the item registry id the 0x04 packet carries.
    #[test]
    fn crafted_take_counts_the_item_that_was_taken() {
        let _world = crate::world_guard();
        let (mut client, _rx) = crate::effect_tests::client_pair_with_eid(931_403);
        client.uuid = [0x43; 16];
        let client = Arc::new(client);
        let saved_stats =
            std::mem::take(&mut *player_stats().lock_unpoison());
        let saved_books =
            std::mem::take(&mut *recipe_books().lock_unpoison());
        let saved_ids = std::mem::take(&mut *recipe_ids().lock_unpoison());
        let Some(stick) = name_to_item("stick") else {
            return;
        };
        let Ok(stick_id) = i32::try_from(stick) else {
            return;
        };
        crafted_take_stats_and_unlock(&client, stick, 4);
        let counters = player_stats()
            .lock_unpoison()
            .get(&client.uuid)
            .cloned()
            .unwrap_or_default();
        assert_eq!(counters.get(StatCategory::Crafted, stick_id), 4);
        // An empty result stack earns nothing.
        crafted_take_stats_and_unlock(&client, 0, 4);
        assert_eq!(
            player_stats()
                .lock_unpoison()
                .get(&client.uuid)
                .cloned()
                .unwrap_or_default()
                .get(StatCategory::Crafted, 0),
            0
        );

        *player_stats().lock_unpoison() = saved_stats;
        *recipe_books().lock_unpoison() = saved_books;
        *recipe_ids().lock_unpoison() = saved_ids;
    }
}
