// ---------- Lane P3: complete datapack tags + extended recipe registry ----------
//
// `include!`d from commands_core.rs (same flat scope — no `mod`), so every name
// here is crate-visible just like the rest of the datapack loader. The loader
// proper (`DatapackContent`, `read_entry`, `reload_datapacks`) stays in
// commands_core.rs; this file adds:
//   * the full 1.21.1 tag category set with `#ref` expansion, cycle guard,
//     `"replace": true` and `{"id":..., "required": false}` handling,
//   * the extended `DatapackRegistry` (`stonecutting`, `smithing_transform`,
//     `smithing_trim`, `crafting_special_*`/`crafting_decorated_pot`),
//   * the live stores the P3 commands need: `/fillbiome` quart-cell overrides,
//     `/spectate` camera targets, and the `/place` dispatch log.

// ---------------------------------------------------------------------------
// Tag categories — vanilla 1.21.1 reads `data/<ns>/tags/<registry>/<name>.json`.
// ---------------------------------------------------------------------------

/// Canonical tag directory name. Vanilla plural directories (`tags/blocks`)
/// are legacy aliases for the singular registry dirs; `worldgen/<registry>`
/// keeps both path components.
fn tag_category(dir: &str) -> &str {
    match dir {
        "blocks" => "block",
        "items" => "item",
        "entity_types" => "entity_type",
        "fluids" => "fluid",
        "game_events" => "game_event",
        "functions" => "function",
        other => other,
    }
}

/// Split `tags/<rest>` into (`category`, `tag-name`). One path component for
/// the registry, except `worldgen/*` which takes two (`worldgen/biome`,
/// `worldgen/structure`, `worldgen/world_preset`, ...).
fn split_tag_path(rest: &str) -> Option<(String, &str)> {
    let first = rest.find('/')?;
    let (category, name) = if &rest[..first] == "worldgen" {
        let second = rest[first + 1..].find('/')?;
        (&rest[..first + 1 + second], &rest[first + 1 + second + 1..])
    } else {
        (tag_category(&rest[..first]), &rest[first + 1..])
    };
    if category.is_empty() || name.is_empty() {
        return None;
    }
    Some((category.to_owned(), name))
}

/// Top-level `,` split of a JSON array's inner text, ignoring commas inside
/// nested `{}`/`[]`/`""`. Escaped quotes never occur inside tag member ids.
fn jelems(arr: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut st, mut in_str) = (0i32, 0usize, false);
    for (i, ch) in arr.char_indices() {
        match ch {
            '"' => in_str = !in_str,
            '{' | '[' if !in_str => depth += 1,
            '}' | ']' if !in_str => depth -= 1,
            ',' if !in_str && depth == 0 => {
                out.push(&arr[st..i]);
                st = i + 1;
            }
            _ => {}
        }
    }
    out.push(&arr[st..]);
    out.into_iter().map(str::trim).filter(|e| !e.is_empty()).collect()
}

// ---------------------------------------------------------------------------
// Shared JSON accessors — the tag, recipe, dynamic-registry, loot and
// pack.mcmeta readers all read the same handful of `J` field shapes and all
// need the same resource-location normalization.
// ---------------------------------------------------------------------------

/// `ns:path` normalization: a bare path reads as `minecraft:<path>`.
fn dp_norm_id(id: &str) -> String {
    if id.contains(':') {
        id.to_owned()
    } else {
        format!("minecraft:{id}")
    }
}

/// An id with its `minecraft:` namespace stripped; other namespaces stay.
fn dp_bare_id(id: &str) -> &str {
    id.strip_prefix("minecraft:").unwrap_or(id)
}

/// `key` as a string, or `default` when absent/non-string.
fn dpj_str_or(j: &J, key: &str, default: &str) -> String {
    j.get(key)
        .map_or_else(|| default.to_owned(), |v| v.str().to_owned())
}

/// `key` as a string (`""` when absent/non-string).
fn dpj_str(j: &J, key: &str) -> String {
    dpj_str_or(j, key, "")
}

/// `key` as a namespace-stripped id string (`""` when absent).
#[cfg(test)]
fn dpj_ns_id(j: &J, key: &str) -> String {
    dp_bare_id(&dpj_str(j, key)).to_owned()
}

/// Numeric `key` (`0.0` when absent/non-numeric, matching `J::num`).
fn dpj_f64(j: &J, key: &str) -> f64 {
    j.get(key).map_or(0.0, J::num)
}

/// Integral `key`.
fn dpj_i64(j: &J, key: &str) -> i64 {
    dpj_f64(j, key) as i64
}

/// 32-bit integral `key`.
fn dpj_i32(j: &J, key: &str) -> i32 {
    dpj_f64(j, key) as i32
}

/// The array at `key` mapped through `f` (`[]` when absent or not an array).
#[cfg(test)]
fn dpj_map<T>(j: &J, key: &str, f: impl FnMut(&J) -> T) -> Vec<T> {
    j.get(key)
        .and_then(J::as_arr)
        .map_or(&[][..], |a| a.as_slice())
        .iter()
        .map(f)
        .collect()
}

/// The optional node as an array (`[]` when absent or not an array).
#[cfg(test)]
fn dpj_opt_arr(j: Option<&J>) -> &[J] {
    j.and_then(J::as_arr).map_or(&[], |a| a.as_slice())
}

// ---------------------------------------------------------------------------
// DatapackContent impl — tag loading + optional-entry resolution.
// ---------------------------------------------------------------------------

impl DatapackContent {
    /// Merge one `tags/<category>/<name>.json` file into the staging registry.
    /// `"replace": true` clears the tag's accumulated members (and any deferred
    /// optional entries) before this pack's `values` land.
    fn read_tag_entry(&mut self, category: &str, tag: &str, body: &str) {
        let map = self.registry.tags.entry(category.to_owned()).or_default();
        if jstr(body, "replace") == Some("true") {
            map.remove(tag);
            self.optional_tags
                .retain(|(c, t, _)| c != category || t != tag);
        }
        let Some(values) = jarray(body, "values") else {
            return;
        };
        let entry = map.entry(tag.to_owned()).or_default();
        for elem in jelems(values) {
            let (id, required) = if elem.starts_with('{') {
                match jstr(elem, "id") {
                    Some(id) => (id, jstr(elem, "required") != Some("false")),
                    None => continue,
                }
            } else {
                (elem.trim_matches('"'), true)
            };
            if id.is_empty() {
                continue;
            }
            let member = match id.strip_prefix('#') {
                Some(reference) => format!("#{}", dp_norm_id(reference.trim())),
                None => dp_norm_id(id),
            };
            if required {
                entry.push(member);
            } else {
                self.optional_tags
                    .push((category.to_owned(), tag.to_owned(), member));
            }
        }
    }

    /// Drop `required:false` members whose target stayed absent after every
    /// pack loaded — `#ref` targets that never appeared, or id targets in a
    /// category we can resolve (block/item/entity_type/biome). Categories with
    /// no resolver keep their entries (absence cannot be proven).
    fn resolve_optional_tags(&mut self) {
        let pending = std::mem::take(&mut self.optional_tags);
        for (category, tag, member) in pending {
            let keep = match member.strip_prefix('#') {
                Some(reference) => self
                    .registry
                    .tags
                    .get(&category)
                    .is_some_and(|map| map.contains_key(reference)),
                None => tag_member_resolvable(&category, &member),
            };
            if keep {
                self.registry
                    .tags
                    .get_mut(&category)
                    .expect("read_tag_entry seeds the category")
                    .entry(tag)
                    .or_default()
                    .push(member);
            }
        }
    }
}

/// `true` when a concrete tag member id exists in its registry. `block` goes
/// through the palette (`checked_state` namespaces `minecraft:` itself);
/// `item`/`entity_type`/`biome` have name lookup helpers.
fn tag_member_resolvable(category: &str, member: &str) -> bool {
    let bare = dp_bare_id(member);
    match category {
        "block" => breg().is_some_and(|reg| reg.checked_state(member, &[]).is_some()),
        "item" => name_to_item(bare).is_some(),
        "entity_type" => name_to_etype(bare).is_some(),
        "biome" | "worldgen/biome" => known_biome(member),
        _ => true,
    }
}

/// The built-in `block`/`item` tag maps, for tags no enabled pack defines.
///
/// Vanilla's `TagLoader` publishes exactly what the enabled packs resolved to,
/// and `update_tags` (0x0d) carries that resolved map to the client, so a
/// built-in member appended to a pack-defined tag changes vanilla's bytes. The
/// built-in maps therefore sit *below* the packs as a fallback layer, consulted
/// only for tags the packs never mention — which is the case a server booted
/// without the vanilla pack still has to answer (`#minecraft:logs` for recipe
/// matching). They are not a second data source for a pack-resolved tag.
fn seed_builtin_tag_fallbacks(tags: &mut HashMap<String, HashMap<String, Vec<String>>>) {
    for (category, builtin) in [
        ("block", builtin_block_tags()),
        ("item", builtin_item_tags()),
    ] {
        let map = tags.entry(category.to_owned()).or_default();
        for (tag, members) in builtin {
            map.entry(tag).or_insert(members);
        }
    }
}

// ---------------------------------------------------------------------------
// Tag query — nested `#ref` expansion with a cycle guard.
// ---------------------------------------------------------------------------

fn tag_expand_into(
    map: &HashMap<String, Vec<String>>,
    id: &str,
    visiting: &mut HashSet<String>,
    seen: &mut HashSet<String>,
    out: &mut Vec<String>,
) {
    // Already on the DFS stack: `#a -> #b -> #a` stops here instead of looping.
    if !visiting.insert(id.to_owned()) {
        return;
    }
    if let Some(members) = map.get(id) {
        for member in members {
            match member.strip_prefix('#') {
                Some(reference) => tag_expand_into(map, reference, visiting, seen, out),
                None => {
                    if seen.insert(member.clone()) {
                        out.push(member.clone());
                    }
                }
            }
        }
    }
    visiting.remove(id);
}

/// Fully expanded member list of one item tag id (`ns:name` without `#`).
pub(crate) fn datapack_item_tag_members(tag: &str) -> Vec<String> {
    datapack_tag_members("item", &dp_norm_id(tag))
}

/// Fully expanded member list of one enchantment tag id (`ns:name` without `#`).
pub(crate) fn datapack_enchantment_tag_members(tag: &str) -> Vec<String> {
    datapack_tag_members("enchantment", &dp_norm_id(tag))
}

/// Fully expanded member list of one tag id (`ns:name` without `#`; bare ids
/// normalize to `minecraft:<name>` via `dp_norm_id`).
fn datapack_tag_members(category: &str, id: &str) -> Vec<String> {
    let norm = dp_norm_id(id);
    let registry = datapack_registry().lock().unwrap_or_else(|e| e.into_inner());
    let mut out = Vec::new();
    if let Some(map) = registry.tags.get(category) {
        tag_expand_into(map, &norm, &mut HashSet::new(), &mut HashSet::new(), &mut out);
    }
    out
}

/// Members of a tag only when an enabled pack defines it, `None` otherwise.
/// The distinction matters to callers that keep a pinned vanilla fallback: a
/// loaded tag is authoritative even when it is empty, while an absent tag means
/// no pack supplied that registry category at all.
fn datapack_tag_members_loaded(category: &str, id: &str) -> Option<Vec<String>> {
    let norm = dp_norm_id(id);
    let registry = datapack_registry().lock().unwrap_or_else(|e| e.into_inner());
    let map = registry.tags.get(category)?;
    if !map.contains_key(&norm) {
        return None;
    }
    let mut out = Vec::new();
    tag_expand_into(map, &norm, &mut HashSet::new(), &mut HashSet::new(), &mut out);
    Some(out)
}

fn tag_contains_rec(
    map: &HashMap<String, Vec<String>>,
    id: &str,
    member: &str,
    visiting: &mut HashSet<String>,
) -> bool {
    if !visiting.insert(id.to_owned()) {
        return false;
    }
    let found = map.get(id).is_some_and(|members| {
        members.iter().any(|m| match m.strip_prefix('#') {
            Some(reference) => tag_contains_rec(map, reference, member, visiting),
            None => m == member,
        })
    });
    visiting.remove(id);
    found
}

/// `#ref`-aware membership test used by `/fillbiome ... replace #tag`.
fn datapack_tag_contains(category: &str, id: &str, member: &str) -> bool {
    let registry = datapack_registry().lock().unwrap_or_else(|e| e.into_inner());
    registry
        .tags
        .get(category)
        .is_some_and(|map| tag_contains_rec(map, id, member, &mut HashSet::new()))
}

/// `true` when `#<id>` is a loaded tag in `category`. A tag the packs never
/// define is not an empty tag: callers fall back to the pinned 1.21.1 table.
fn datapack_tag_known(category: &str, id: &str) -> bool {
    let registry = datapack_registry().lock().unwrap_or_else(|e| e.into_inner());
    registry
        .tags
        .get(category)
        .is_some_and(|map| map.contains_key(id))
}

/// The `damage_type` tags `damage_type_flags` resolves, in slot order. The
/// order is the contract between this resolver and the flag construction.
const DAMAGE_TYPE_TAG_ORDER: [&str; 8] = [
    "bypasses_armor",
    "bypasses_invulnerability",
    "is_fire",
    "is_explosion",
    "is_projectile",
    "is_fall",
    "witch_resistant_to",
    "bypasses_shield",
];

/// Membership of one registry damage type in every tag of
/// `DAMAGE_TYPE_TAG_ORDER`, resolved under a single registry lock. `None` in a
/// slot means that tag id is not loaded, so the caller uses the pinned 1.21.1
/// membership table for it.
fn loaded_damage_type_tag_flags(member: &str) -> [Option<bool>; 8] {
    let member = dp_norm_id(member);
    let registry = datapack_registry().lock().unwrap_or_else(|e| e.into_inner());
    let mut out = [None; 8];
    let Some(map) = registry.tags.get("damage_type") else {
        return out;
    };
    for (slot, tag) in out.iter_mut().zip(DAMAGE_TYPE_TAG_ORDER) {
        let id = format!("minecraft:{tag}");
        if map.contains_key(&id) {
            *slot = Some(tag_contains_rec(map, &id, &member, &mut HashSet::new()));
        }
    }
    out
}

/// `true` when a `#tag` id is registered under the `biome` or `worldgen/biome`
/// tag category (both spellings appear in 1.21.1 datapacks).
fn biome_tag_known(tag: &str) -> bool {
    datapack_tag_known("biome", tag) || datapack_tag_known("worldgen/biome", tag)
}

// ---------------------------------------------------------------------------
// Extended recipe registry.
// ---------------------------------------------------------------------------

/// `minecraft:stonecutting`: ingredient alternatives, result item, count.
/// Fields are read by the tests and by later recipe consumers (P1 lane).
struct StonecuttingRecipe {
    ingredients: Vec<Ingr>,
    result: i64,
    count: u8,
}

/// `minecraft:smithing_transform` (template+base+addition → result) and
/// `minecraft:smithing_trim` (same slots; no result — vanilla keeps the base
/// item and applies the trim, so `result` is `None` there).
/// Fields are read by the tests and by later recipe consumers (P1 lane).
struct SmithingRecipe {
    template: Vec<Ingr>,
    base: Vec<Ingr>,
    addition: Vec<Ingr>,
    result: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum CookingKind {
    Smelting,
    Blasting,
    Smoking,
    Campfire,
}

impl CookingKind {
    fn from_recipe_type(id: &str) -> Option<Self> {
        match dp_bare_id(id) {
            "smelting" => Some(Self::Smelting),
            "blasting" => Some(Self::Blasting),
            "smoking" => Some(Self::Smoking),
            "campfire_cooking" => Some(Self::Campfire),
            _ => None,
        }
    }

    /// Default for a missing `cookingtime`, as registered by the 1.21.1
    /// RecipeSerializer (`cze`). Vanilla campfire JSON explicitly uses 600.
    fn default_ticks(self) -> u32 {
        match self {
            Self::Smelting => 200,
            Self::Blasting | Self::Smoking | Self::Campfire => 100,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct CookingResult {
    item: i64,
    count: u8,
    game_ticks: u32,
    experience: f32,
}

struct CookingRecipe {
    kind: CookingKind,
    ingredients: Vec<Ingr>,
    result: CookingResult,
}

#[derive(Default)]
struct CookingRecipes {
    by_id: std::collections::BTreeMap<String, (u64, CookingRecipe)>,
    next_priority: u64,
}

impl CookingRecipes {
    fn resolve(
        &self,
        kind: CookingKind,
        item: i64,
        tags: Option<&HashMap<String, Vec<String>>>,
    ) -> Option<CookingResult> {
        self.by_id
            .values()
            .filter(|(_, recipe)| {
                recipe.kind == kind
                    && recipe.ingredients.iter().any(|ingredient| match ingredient {
                        Ingr::Item(id) => *id == item,
                        Ingr::Tag(tag) => {
                            tags.is_some_and(|tags| dp_item_tag_match(tags, tag, item))
                        }
                    })
            })
            .max_by_key(|(priority, _)| *priority)
            .map(|(_, recipe)| recipe.result)
    }
}

/// Everything datapack-driven the core loader does not already publish to its
/// own global: the full tag category set plus the non-crafting recipe indexes.
/// Swapped atomically by `DatapackContent::publish` under its lock order.
#[derive(Default)]
struct DatapackRegistry {
    /// `tags/<category>/<name>` for every registry directory. `block`/`item`
    /// are also mirrored into the legacy `block_tags`/`item_tags` globals.
    tags: HashMap<String, HashMap<String, Vec<String>>>,
    stonecutting: Vec<StonecuttingRecipe>,
    smithing_transform: Vec<SmithingRecipe>,
    smithing_trim: Vec<SmithingRecipe>,
    /// recipe-id → recipe-type for `crafting_special_*` / `crafting_decorated_pot`.
    special_recipes: std::collections::BTreeMap<String, String>,
    cooking: CookingRecipes,
}

fn datapack_registry() -> &'static Mutex<DatapackRegistry> {
    static R: OnceLock<Mutex<DatapackRegistry>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(DatapackRegistry::default()))
}

// DPC1 hashes the complete enabled input tree, including files the current
// loader does not parse. That makes metadata and new resource types part of
// invalidation as well. The snapshot reader below never trusts cache lengths.

const DPC1_MAGIC: &[u8; 4] = b"DPC1";
// v3: the cached registry stores only pack-resolved tags; the built-in tag
// fallback is applied after the snapshot loads, so a v2 snapshot (which baked
// the built-ins into pack-defined tags) must not be reused.
const DPC1_VERSION: u32 = 3;
const DPC1_HEADER_LEN: usize = 4 + 4 + 32 + 8 + 4;
const DPC1_MAX_PAYLOAD: usize = 64 * 1024 * 1024;
const DPC1_MAX_ENTRIES: usize = 1_000_000;
const DPC1_MAX_STRING: usize = 8 * 1024 * 1024;
static DPC1_TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

// SHA-256 (FIPS 180-4), streaming to avoid retaining a second copy of
// every datapack file while hashing. No additional dependency is needed.
struct Dpc1Sha256 {
    state: [u32; 8],
    block: [u8; 64],
    buffered: usize,
    bits: u64,
}

impl Dpc1Sha256 {
    fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            block: [0; 64],
            buffered: 0,
            bits: 0,
        }
    }

    fn compress(&mut self) {
        const K: [u32; 64] = [
            0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
            0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
            0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
            0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
            0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
            0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
            0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
            0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
            0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
            0xc67178f2,
        ];
        let mut words = [0u32; 64];
        for (i, chunk) in self.block.as_chunks::<4>().0.iter().enumerate() {
            words[i] = u32::from_be_bytes(*chunk);
        }
        for i in 16..64 {
            let s0 = words[i - 15].rotate_right(7)
                ^ words[i - 15].rotate_right(18)
                ^ (words[i - 15] >> 3);
            let s1 = words[i - 2].rotate_right(17)
                ^ words[i - 2].rotate_right(19)
                ^ (words[i - 2] >> 10);
            words[i] = words[i - 16]
                .wrapping_add(s0)
                .wrapping_add(words[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let choice = (e & f) ^ (!e & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(choice)
                .wrapping_add(K[i])
                .wrapping_add(words[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let majority = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(majority);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (state, add) in self.state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *state = state.wrapping_add(add);
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.bits = self.bits.wrapping_add((data.len() as u64).wrapping_mul(8));
        while !data.is_empty() {
            let n = (64 - self.buffered).min(data.len());
            self.block[self.buffered..self.buffered + n].copy_from_slice(&data[..n]);
            self.buffered += n;
            data = &data[n..];
            if self.buffered == 64 {
                self.compress();
                self.buffered = 0;
            }
        }
    }

    fn finish(mut self) -> [u8; 32] {
        let bits = self.bits;
        self.update(&[0x80]);
        while self.buffered != 56 {
            self.update(&[0]);
        }
        // update() above adds padding to the length counter, but the
        // encoded length must be that of the original message.
        self.block[56..64].copy_from_slice(&bits.to_be_bytes());
        self.compress();
        let mut digest = [0; 32];
        for (out, word) in digest.as_chunks_mut::<4>().0.iter_mut().zip(self.state) {
            out.copy_from_slice(&word.to_be_bytes());
        }
        digest
    }
}

fn dpc1_frame(hash: &mut Dpc1Sha256, bytes: &[u8]) {
    hash.update(&(bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

/// Hash each enabled pack in its specified priority order. Directory
/// entries use UTF-8 relative paths sorted lexicographically. ZIP packs
/// use their complete archive bytes so even unused archive entries count.
/// Reject symlinks, special files and unreadable input rather than risk
/// a cache hit based on an incomplete walk.
fn compute_datapack_tree_digest(
    root: &std::path::Path,
    enabled_order: &[String],
) -> Result<[u8; 32], String> {
    if !std::fs::symlink_metadata(root)
        .map_err(|e| e.to_string())?
        .file_type()
        .is_dir()
    {
        return Err("datapack root is not a directory".into());
    }
    let sources = datapack_sources(root);
    let mut hash = Dpc1Sha256::new();
    hash.update(b"megu DPC1 tree v1");
    hash.update(&(enabled_order.len() as u64).to_le_bytes());
    let mut seen = std::collections::HashSet::new();
    for name in enabled_order {
        if !seen.insert(name) {
            return Err(format!("duplicate datapack {name}"));
        }
        // `vanilla_jar` is the synthetic base pack injected from the official
        // JAR when no extracted `vanilla/` directory shadows it: it has no
        // on-disk tree to walk, but its bytes are still cache inputs, so the
        // digest mixes them in directly. Without this arm the digest errored
        // as "missing datapack" and the DPC1 cache was never written whenever
        // the jar fallback was active.
        let Some((_, path, zip)) = sources.iter().find(|(n, _, _)| n == name) else {
            if name == "vanilla_jar" {
                if let Some(data) = vanilla_jar_data() {
                    dpc1_frame(&mut hash, name.as_bytes());
                    hash.update(b"vanilla-jar");
                    for (entry_path, body) in &data.entries {
                        dpc1_frame(&mut hash, entry_path.as_bytes());
                        dpc1_frame(&mut hash, body);
                    }
                    continue;
                }
            }
            return Err(format!("missing datapack {name}"));
        };
        dpc1_frame(&mut hash, name.as_bytes());
        if *zip {
            hash.update(b"zip");
            dpc1_hash_file(&mut hash, path)?;
            continue;
        }
        hash.update(b"directory");
        let mut pending = vec![path.to_path_buf()];
        let mut files: Vec<(String, std::path::PathBuf)> = Vec::new();
        while let Some(dir) = pending.pop() {
            for entry in std::fs::read_dir(&dir).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                let ty = entry.file_type().map_err(|e| e.to_string())?;
                let item = entry.path();
                if ty.is_symlink() {
                    return Err(format!("datapack symlink rejected: {}", item.display()));
                }
                if ty.is_dir() {
                    pending.push(item);
                } else if ty.is_file() {
                    let relative = item
                        .strip_prefix(path)
                        .map_err(|e| e.to_string())?
                        .to_str()
                        .ok_or("non-UTF-8 datapack path")?
                        .replace('\\', "/");
                    files.push((relative, item));
                } else {
                    return Err(format!("unsupported datapack entry: {}", item.display()));
                }
            }
        }
        files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        hash.update(&(files.len() as u64).to_le_bytes());
        for (relative, path) in files {
            dpc1_frame(&mut hash, relative.as_bytes());
            dpc1_hash_file(&mut hash, &path)?;
        }
    }
    Ok(hash.finish())
}

fn dpc1_hash_file(hash: &mut Dpc1Sha256, path: &std::path::Path) -> Result<(), String> {
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err(format!("not a regular datapack file: {}", path.display()));
    }
    hash.update(&meta.len().to_le_bytes());
    let mut buf = [0u8; 32 * 1024];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        total = total
            .checked_add(n as u64)
            .ok_or("datapack file too large")?;
        hash.update(&buf[..n]);
    }
    if total != meta.len() {
        return Err(format!(
            "datapack changed while hashing: {}",
            path.display()
        ));
    }
    Ok(())
}

fn dpc1_checksum(body: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(body);
    crc.sum()
}

fn dpc1_cache_path(cache_dir: &std::path::Path) -> std::path::PathBuf {
    cache_dir.join("datapacks.dpc1")
}

fn dpc1_read_payload(path: &std::path::Path, expected: &[u8; 32]) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    let file = std::fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > (DPC1_HEADER_LEN + DPC1_MAX_PAYLOAD) as u64 {
        return None;
    }
    file.take((DPC1_HEADER_LEN + DPC1_MAX_PAYLOAD + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() < DPC1_HEADER_LEN
        || &bytes[..4] != DPC1_MAGIC
        || bytes[4..8] != DPC1_VERSION.to_le_bytes()
        || &bytes[8..40] != expected
    {
        return None;
    }
    let length = u64::from_le_bytes(bytes[40..48].try_into().ok()?);
    if length > DPC1_MAX_PAYLOAD as u64 || bytes.len() != DPC1_HEADER_LEN + length as usize {
        return None;
    }
    let crc = u32::from_le_bytes(bytes[48..52].try_into().ok()?);
    (dpc1_checksum(&bytes[DPC1_HEADER_LEN..]) == crc).then(|| bytes.split_off(DPC1_HEADER_LEN))
}

fn dpc1_write_payload(
    path: &std::path::Path,
    digest: &[u8; 32],
    payload: &[u8],
) -> Result<(), String> {
    if payload.len() > DPC1_MAX_PAYLOAD {
        return Err("datapack cache payload too large".into());
    }
    let parent = path.parent().ok_or("cache path has no parent")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let sequence = DPC1_TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".datapacks-{}-{sequence}.tmp", std::process::id()));
    let write = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        file.write_all(DPC1_MAGIC)?;
        file.write_all(&DPC1_VERSION.to_le_bytes())?;
        file.write_all(digest)?;
        file.write_all(&(payload.len() as u64).to_le_bytes())?;
        file.write_all(&dpc1_checksum(payload).to_le_bytes())?;
        file.write_all(payload)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    })();
    if write.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    write.map_err(|e| e.to_string())
}

/// The persisted subset is the complete extended recipe/tag registry,
/// pack-format verdicts, lossless loot JSON, all seven parsed dynamic
/// registry categories, and the retained non-vanilla recipes. The core loader
/// owns additional independent live stores (functions, crafted recipes,
/// advancement state, etc.).
#[derive(Default)]
struct Dpc1Snapshot {
    pub registry: DatapackRegistry,
    pub pack_verdicts: std::collections::BTreeMap<String, PackFormatVerdict>,
    pub loot_json: std::collections::BTreeMap<String, String>,
    pub dynamic: DynamicDataRegistries,
    /// Recipe files whose type the cache covers by path, so the warm reload never
    /// re-reads them. Cached here so a warm boot keeps a mod's recipe types.
    pub custom_recipes: Vec<CustomRecipeEntry>,
}

struct Dpc1Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Dpc1Reader<'a> {
    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.offset.checked_add(len)?;
        let data = self.bytes.get(self.offset..end)?;
        self.offset = end;
        Some(data)
    }

    fn byte(&mut self) -> Option<u8> {
        Some(*self.take(1)?.first()?)
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn i64(&mut self) -> Option<i64> {
        Some(i64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    fn len(&mut self) -> Option<usize> {
        let n = self.u32()? as usize;
        (n <= DPC1_MAX_ENTRIES).then_some(n)
    }
    fn string(&mut self) -> Option<String> {
        let n = self.u32()? as usize;
        if n > DPC1_MAX_STRING {
            return None;
        }
        Some(std::str::from_utf8(self.take(n)?).ok()?.to_owned())
    }
    fn strings(&mut self) -> Option<Vec<String>> {
        let n = self.len()?;
        (0..n).map(|_| self.string()).collect()
    }
    fn ingredients(&mut self) -> Option<Vec<Ingr>> {
        let n = self.len()?;
        (0..n)
            .map(|_| match self.byte()? {
                0 => Some(Ingr::Item(self.i64()?)),
                1 => Some(Ingr::Tag(self.string()?)),
                _ => None,
            })
            .collect()
    }
    fn smithing(&mut self) -> Option<SmithingRecipe> {
        let template = self.ingredients()?;
        let base = self.ingredients()?;
        let addition = self.ingredients()?;
        let result = match self.byte()? {
            0 => None,
            1 => Some(self.i64()?),
            _ => return None,
        };
        Some(SmithingRecipe {
            template,
            base,
            addition,
            result,
        })
    }
    fn map(&mut self) -> Option<std::collections::BTreeMap<String, String>> {
        let n = self.len()?;
        let mut map = std::collections::BTreeMap::new();
        for _ in 0..n {
            if map.insert(self.string()?, self.string()?).is_some() {
                return None;
            }
        }
        Some(map)
    }
}

fn dpc1_u32_into(out: &mut Vec<u8>, v: usize) {
    out.extend_from_slice(&(v as u32).to_le_bytes());
}

fn dpc1_string_into(out: &mut Vec<u8>, value: &str) {
    dpc1_u32_into(out, value.len());
    out.extend_from_slice(value.as_bytes());
}

fn dpc1_strings_into(out: &mut Vec<u8>, list: &[String]) {
    dpc1_u32_into(out, list.len());
    for entry in list {
        dpc1_string_into(out, entry);
    }
}

fn dpc1_ingredients_into(out: &mut Vec<u8>, list: &[Ingr]) {
    dpc1_u32_into(out, list.len());
    for ing in list {
        match ing {
            Ingr::Item(item) => {
                out.push(0);
                out.extend_from_slice(&item.to_le_bytes());
            }
            Ingr::Tag(tag) => {
                out.push(1);
                dpc1_string_into(out, tag);
            }
        }
    }
}

fn dpc1_smithing_into(out: &mut Vec<u8>, recipe: &SmithingRecipe) {
    dpc1_ingredients_into(out, &recipe.template);
    dpc1_ingredients_into(out, &recipe.base);
    dpc1_ingredients_into(out, &recipe.addition);
    match recipe.result {
        None => out.push(0),
        Some(item) => {
            out.push(1);
            out.extend_from_slice(&item.to_le_bytes());
        }
    }
}

fn dpc1_map_into(out: &mut Vec<u8>, map: &std::collections::BTreeMap<String, String>) {
    dpc1_u32_into(out, map.len());
    for (key, value) in map {
        dpc1_string_into(out, key);
        dpc1_string_into(out, value);
    }
}

fn dpc1_encode(snapshot: &Dpc1Snapshot) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut categories: Vec<_> = snapshot.registry.tags.iter().collect();
    categories.sort_unstable_by(|a, b| a.0.cmp(b.0));
    dpc1_u32_into(&mut out, categories.len());
    for (category, tags) in categories {
        dpc1_string_into(&mut out, category);
        let mut sorted: Vec<_> = tags.iter().collect();
        sorted.sort_unstable_by(|a, b| a.0.cmp(b.0));
        dpc1_u32_into(&mut out, sorted.len());
        for (name, members) in sorted {
            dpc1_string_into(&mut out, name);
            dpc1_strings_into(&mut out, members);
        }
    }
    dpc1_u32_into(&mut out, snapshot.registry.stonecutting.len());
    for item in &snapshot.registry.stonecutting {
        dpc1_ingredients_into(&mut out, &item.ingredients);
        out.extend_from_slice(&item.result.to_le_bytes());
        out.push(item.count);
    }
    for recipes in [
        &snapshot.registry.smithing_transform,
        &snapshot.registry.smithing_trim,
    ] {
        dpc1_u32_into(&mut out, recipes.len());
        for recipe in recipes {
            dpc1_smithing_into(&mut out, recipe);
        }
    }
    dpc1_map_into(&mut out, &snapshot.registry.special_recipes);
    let cooking = &snapshot.registry.cooking.by_id;
    dpc1_u32_into(&mut out, cooking.len());
    for (id, (priority, recipe)) in cooking {
        dpc1_string_into(&mut out, id);
        out.extend_from_slice(&priority.to_le_bytes());
        out.push(recipe.kind as u8);
        dpc1_ingredients_into(&mut out, &recipe.ingredients);
        out.extend_from_slice(&recipe.result.item.to_le_bytes());
        out.push(recipe.result.count);
        out.extend_from_slice(&recipe.result.game_ticks.to_le_bytes());
        out.extend_from_slice(&recipe.result.experience.to_bits().to_le_bytes());
    }
    dpc1_u32_into(&mut out, snapshot.pack_verdicts.len());
    for (name, verdict) in &snapshot.pack_verdicts {
        dpc1_string_into(&mut out, name);
        match verdict {
            PackFormatVerdict::Compatible => out.push(0),
            PackFormatVerdict::TooOld {
                max_supported: PackVersion(major, minor),
            } => {
                out.push(1);
                out.extend_from_slice(&major.to_le_bytes());
                out.extend_from_slice(&minor.to_le_bytes());
            }
            PackFormatVerdict::TooNew {
                min_supported: PackVersion(major, minor),
            } => {
                out.push(2);
                out.extend_from_slice(&major.to_le_bytes());
                out.extend_from_slice(&minor.to_le_bytes());
            }
            PackFormatVerdict::Invalid => out.push(3),
        }
    }
    dpc1_map_into(&mut out, &snapshot.loot_json);
    // The raw source for each dynamic entry is retained by the reader.
    // Reusing read_entry keeps derived fields consistent with source JSON.
    let mut dynamic = std::collections::BTreeMap::new();
    macro_rules! add_dynamic {
        ($field:ident, $kind:literal) => {
            for (name, value) in &snapshot.dynamic.$field {
                dynamic.insert(format!("{}/{}", $kind, name), value.raw.clone());
            }
        };
    }
    add_dynamic!(enchantment, "enchantment");
    add_dynamic!(damage_type, "damage_type");
    add_dynamic!(chat_type, "chat_type");
    add_dynamic!(wolf_variant, "wolf_variant");
    add_dynamic!(painting_variant, "painting_variant");
    add_dynamic!(banner_pattern, "banner_pattern");
    add_dynamic!(jukebox_song, "jukebox_song");
    add_dynamic!(trim_material, "trim_material");
    add_dynamic!(trim_pattern, "trim_pattern");
    add_dynamic!(instrument, "instrument");
    dpc1_map_into(&mut out, &dynamic);
    // Appended last: a payload written before this section existed decodes to `None`
    // and falls back to a full parse, so there is no version byte to bump.
    dpc1_u32_into(&mut out, snapshot.custom_recipes.len());
    for entry in &snapshot.custom_recipes {
        dpc1_string_into(&mut out, &entry.id);
        dpc1_string_into(&mut out, &entry.recipe_type);
        dpc1_string_into(&mut out, &entry.raw_json);
    }
    (out.len() <= DPC1_MAX_PAYLOAD).then_some(out)
}

fn dpc1_decode(bytes: &[u8]) -> Option<Dpc1Snapshot> {
    let mut reader = Dpc1Reader { bytes, offset: 0 };
    let mut snapshot = Dpc1Snapshot::default();
    for _ in 0..reader.len()? {
        let category = reader.string()?;
        let mut tags = HashMap::new();
        for _ in 0..reader.len()? {
            if tags.insert(reader.string()?, reader.strings()?).is_some() {
                return None;
            }
        }
        if snapshot.registry.tags.insert(category, tags).is_some() {
            return None;
        }
    }
    for _ in 0..reader.len()? {
        let ingredients = reader.ingredients()?;
        let result = reader.i64()?;
        let count = reader.byte()?;
        if count == 0 || count > 64 {
            return None;
        }
        snapshot.registry.stonecutting.push(StonecuttingRecipe {
            ingredients,
            result,
            count,
        });
    }
    for recipes in [
        &mut snapshot.registry.smithing_transform,
        &mut snapshot.registry.smithing_trim,
    ] {
        for _ in 0..reader.len()? {
            recipes.push(reader.smithing()?);
        }
    }
    snapshot.registry.special_recipes = reader.map()?;
    let cooking = &mut snapshot.registry.cooking;
    let mut priorities = HashSet::new();
    for _ in 0..reader.len()? {
        let id = reader.string()?;
        let priority = reader.u64()?;
        if !priorities.insert(priority) {
            return None;
        }
        cooking.next_priority = cooking.next_priority.max(priority.checked_add(1)?);
        let kind = match reader.byte()? {
            0 => CookingKind::Smelting,
            1 => CookingKind::Blasting,
            2 => CookingKind::Smoking,
            3 => CookingKind::Campfire,
            _ => return None,
        };
        let ingredients = reader.ingredients()?;
        let result = CookingResult {
            item: reader.i64()?,
            count: reader.byte()?,
            game_ticks: reader.u32()?,
            experience: f32::from_bits(reader.u32()?),
        };
        if ingredients.is_empty()
            || !(1..=64).contains(&result.count)
            || result.game_ticks > i32::MAX as u32
            || !result.experience.is_finite()
            || result.experience < 0.0
        {
            return None;
        }
        let recipe = CookingRecipe { kind, ingredients, result };
        if cooking.by_id.insert(id, (priority, recipe)).is_some() {
            return None;
        }
    }
    for _ in 0..reader.len()? {
        let name = reader.string()?;
        let verdict = match reader.byte()? {
            0 => PackFormatVerdict::Compatible,
            1 => PackFormatVerdict::TooOld {
                max_supported: PackVersion(reader.u32()?, reader.u32()?),
            },
            2 => PackFormatVerdict::TooNew {
                min_supported: PackVersion(reader.u32()?, reader.u32()?),
            },
            3 => PackFormatVerdict::Invalid,
            _ => return None,
        };
        if snapshot.pack_verdicts.insert(name, verdict).is_some() {
            return None;
        }
    }
    snapshot.loot_json = reader.map()?;
    for (kind_and_id, body) in reader.map()? {
        let (kind, id) = kind_and_id.split_once('/')?;
        let (namespace, resource) = id.split_once(':')?;
        if namespace.is_empty() || resource.is_empty() {
            return None;
        }
        let path = format!("data/{namespace}/{kind}/{resource}.json");
        snapshot.dynamic.read_entry(&path, &body);
        let accepted = match kind {
            "enchantment" => snapshot.dynamic.enchantment.contains_key(id),
            "damage_type" => snapshot.dynamic.damage_type.contains_key(id),
            "chat_type" => snapshot.dynamic.chat_type.contains_key(id),
            "wolf_variant" => snapshot.dynamic.wolf_variant.contains_key(id),
            "painting_variant" => snapshot.dynamic.painting_variant.contains_key(id),
            "banner_pattern" => snapshot.dynamic.banner_pattern.contains_key(id),
            "jukebox_song" => snapshot.dynamic.jukebox_song.contains_key(id),
            "trim_material" => snapshot.dynamic.trim_material.contains_key(id),
            "trim_pattern" => snapshot.dynamic.trim_pattern.contains_key(id),
            "instrument" => snapshot.dynamic.instrument.contains_key(id),
            _ => false,
        };
        if !accepted {
            return None;
        }
    }
    for _ in 0..reader.len()? {
        let id = reader.string()?;
        let recipe_type = reader.string()?;
        let raw_json = reader.string()?;
        snapshot.custom_recipes.push(CustomRecipeEntry {
            id,
            recipe_type,
            raw_json,
        });
    }
    (reader.offset == bytes.len()).then_some(snapshot)
}

/// Optional integration boundary. Cache failure (including an unreadable
/// input tree) always falls back to building from the original data.
fn dpc1_load_or_build<F>(
    root: &std::path::Path,
    enabled_order: &[String],
    cache_dir: Option<&std::path::Path>,
    build: F,
) -> Result<(Dpc1Snapshot, bool), String>
where
    F: FnOnce() -> Result<Dpc1Snapshot, String>,
{
    let digest = cache_dir.and_then(|_| compute_datapack_tree_digest(root, enabled_order).ok());
    if let (Some(directory), Some(digest)) = (cache_dir, digest) {
        let path = dpc1_cache_path(directory);
        if let Some(snapshot) = dpc1_read_payload(&path, &digest).and_then(|b| dpc1_decode(&b)) {
            return Ok((snapshot, true));
        }
    }
    let snapshot = build()?;
    if let (Some(directory), Some(initial)) = (cache_dir, digest) {
        // A source edit during parsing must not seed a stale hit.
        if compute_datapack_tree_digest(root, enabled_order).ok() == Some(initial) {
            if let Some(encoded) = dpc1_encode(&snapshot) {
                let _ = dpc1_write_payload(&dpc1_cache_path(directory), &initial, &encoded);
            }
        }
    }
    Ok((snapshot, false))
}

fn dpc1_configured_cache_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("MEGU_DATAPACK_CACHE_DIR")
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
}

#[cfg(test)]
mod bot_boot_cache_tests {
    use super::*;

    struct Fixture {
        dir: std::path::PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "spine-bot-boot-cache-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self { dir }
        }

        fn put(&self, rel: &str, value: &[u8]) {
            let file = self.dir.join(rel);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, value).unwrap();
        }

        fn root(&self) -> std::path::PathBuf {
            self.dir.join("datapacks")
        }
        fn cache(&self) -> std::path::PathBuf {
            self.dir.join("cache")
        }
    }

    impl std::ops::Drop for Fixture {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.dir).unwrap();
        }
    }

    fn order(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| (*s).to_owned()).collect()
    }

    fn build_from_json(root: &std::path::Path, packs: &[String]) -> Result<Dpc1Snapshot, String> {
        let mut snapshot = Dpc1Snapshot::default();
        let sources = datapack_sources(root);
        let mut content = DatapackContent::default();
        for name in packs {
            let (_, path, zip) = sources
                .iter()
                .find(|(n, _, _)| n == name)
                .ok_or_else(|| format!("missing {name}"))?;
            if *zip {
                return Err("zip test fixture unsupported".into());
            }
            let tags = path.join("data/test/tags/item/probe.json");
            if tags.exists() {
                let body = std::fs::read_to_string(tags).map_err(|e| e.to_string())?;
                content.read_tag_entry("item", "test:probe", &body);
            }
            let recipe = path.join("data/test/recipe/stone.json");
            if recipe.exists() {
                let body = std::fs::read_to_string(recipe).map_err(|e| e.to_string())?;
                content.read_extended_recipe("test:stone", &body);
            }
        }
        snapshot.registry = content.registry;
        snapshot.pack_verdicts.insert(
            "a".into(),
            PackFormatVerdict::TooNew {
                min_supported: PackVersion(121, 1),
            },
        );
        snapshot
            .loot_json
            .insert("test:loot".into(), "{\"pools\":[]}".into());
        snapshot.dynamic.read_entry(
            "data/test/damage_type/probe.json",
            "{\"message_id\":\"boom\",\"exhaustion\":0.2}",
        );
        Ok(snapshot)
    }

    fn populate(f: &Fixture) {
        f.put("datapacks/a/pack.mcmeta", br#"{"pack":{"pack_format":48}}"#);
        f.put(
            "datapacks/a/data/test/tags/item/probe.json",
            br#"{"replace":true,"values":["minecraft:stone"]}"#,
        );
        f.put("datapacks/a/data/test/recipe/stone.json", br#"{"type":"minecraft:stonecutting","ingredient":{"item":"minecraft:stone"},"result":{"id":"minecraft:diamond","count":2}}"#);
    }

    #[test]
    fn bot_boot_cache_sha256_vectors() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        for (input, expected) in [
            (
                "",
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
            (
                "abc",
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ),
        ] {
            let mut h = Dpc1Sha256::new();
            h.update(input.as_bytes());
            let hex: String = h.finish().iter().map(|v| format!("{v:02x}")).collect();
            assert_eq!(hex, expected);
        }
        let mut hash = Dpc1Sha256::new();
        for chunk in vec![b'a'; 1_000_000].chunks(997) {
            hash.update(chunk);
        }
        let hex: String = hash.finish().iter().map(|v| format!("{v:02x}")).collect();
        assert_eq!(
            hex,
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
        assert_eq!(dpc1_checksum(b"123456789"), 0xcbf4_3926);
    }

    #[test]
    fn bot_boot_cache_cold_warm_identical_registry_and_auxiliary_data() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let f = Fixture::new();
        populate(&f);
        let names = order(&["a"]);
        let root = f.root();
        let (cold, hit) = dpc1_load_or_build(&root, &names, Some(&f.cache()), || {
            build_from_json(&root, &names)
        })
        .unwrap();
        assert!(!hit);
        let cache_bytes = std::fs::read(f.cache().join("datapacks.dpc1")).unwrap();
        assert!(cache_bytes.starts_with(DPC1_MAGIC));
        let (warm, hit) = dpc1_load_or_build(&root, &names, Some(&f.cache()), || {
            panic!("cache hit must skip JSON parsing")
        })
        .unwrap();
        assert!(hit);
        assert_eq!(dpc1_encode(&cold), dpc1_encode(&warm));
        assert_eq!(warm.registry.stonecutting.len(), 1);
        assert_eq!(warm.registry.stonecutting[0].count, 2);
        assert_eq!(
            warm.registry.tags["item"]["test:probe"],
            ["minecraft:stone"]
        );
        assert_eq!(warm.pack_verdicts["a"], cold.pack_verdicts["a"]);
        assert_eq!(warm.loot_json, cold.loot_json);
        assert_eq!(warm.dynamic.damage_type["test:probe"].message_id, "boom");
    }

    #[test]
    fn bot_boot_cache_disabled_uses_builder_every_time() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let f = Fixture::new();
        populate(&f);
        let root = f.root();
        let names = order(&["a"]);
        for _ in 0..2 {
            let (_, hit) =
                dpc1_load_or_build(&root, &names, None, || build_from_json(&root, &names)).unwrap();
            assert!(!hit);
        }
        assert!(!f.cache().exists());
    }

    #[test]
    fn bot_boot_cache_snapshot_cold_warm_timing() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let f = Fixture::new();
        f.put("datapacks/a/pack.mcmeta", br#"{"pack":{"pack_format":48}}"#);
        for index in 0..500 {
            f.put(
                &format!("datapacks/a/data/test/tags/item/tag_{index}.json"),
                r#"{"values":["minecraft:stone","minecraft:dirt","minecraft:diamond","minecraft:coal","minecraft:iron_ingot","minecraft:gold_ingot","minecraft:emerald","minecraft:oak_log","minecraft:birch_log","minecraft:acacia_log","minecraft:netherite_ingot","minecraft:lapis_lazuli"]}"#.as_bytes(),
            );
        }
        let root = f.root();
        let names = order(&["a"]);
        let build = || {
            let mut snapshot = Dpc1Snapshot::default();
            for index in 0..500 {
                let file = root.join(format!("a/data/test/tags/item/tag_{index}.json"));
                let text = std::fs::read_to_string(file).map_err(|e| e.to_string())?;
                let mut content = DatapackContent::default();
                content.read_tag_entry("item", &format!("test:tag_{index}"), &text);
                snapshot
                    .registry
                    .tags
                    .entry("item".into())
                    .or_default()
                    .extend(content.registry.tags.remove("item").unwrap_or_default());
            }
            Ok(snapshot)
        };
        let start = std::time::Instant::now();
        let (cold, hit) = dpc1_load_or_build(&root, &names, Some(&f.cache()), build).unwrap();
        let cold_time = start.elapsed();
        assert!(!hit);
        let start = std::time::Instant::now();
        let (warm, hit) = dpc1_load_or_build(&root, &names, Some(&f.cache()), || {
            panic!("unexpected cold build")
        })
        .unwrap();
        let warm_time = start.elapsed();
        assert!(hit);
        assert_eq!(dpc1_encode(&cold), dpc1_encode(&warm));
        println!("DPC1 snapshot path (500 JSON files): cold={cold_time:?}, warm={warm_time:?}");
    }

    #[test]
    fn bot_boot_cache_single_byte_edit_add_remove_and_metadata() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let f = Fixture::new();
        populate(&f);
        let names = order(&["a"]);
        let root = f.root();
        let digest = compute_datapack_tree_digest(&root, &names).unwrap();
        let (_, hit) = dpc1_load_or_build(&root, &names, Some(&f.cache()), || {
            build_from_json(&root, &names)
        })
        .unwrap();
        assert!(!hit);
        f.put(
            "datapacks/a/data/test/tags/item/probe.json",
            br#"{"replace":true,"values":["minecraft:stove"]}"#,
        );
        assert_ne!(compute_datapack_tree_digest(&root, &names).unwrap(), digest);
        let (new, hit) = dpc1_load_or_build(&root, &names, Some(&f.cache()), || {
            build_from_json(&root, &names)
        })
        .unwrap();
        assert!(!hit);
        assert_eq!(new.registry.tags["item"]["test:probe"], ["minecraft:stove"]);
        let edit_digest = compute_datapack_tree_digest(&root, &names).unwrap();
        f.put("datapacks/a/pack.mcmeta", br#"{"pack":{"pack_format":49}}"#);
        assert_ne!(
            compute_datapack_tree_digest(&root, &names).unwrap(),
            edit_digest
        );
        let (_, hit) = dpc1_load_or_build(&root, &names, Some(&f.cache()), || {
            build_from_json(&root, &names)
        })
        .unwrap();
        assert!(!hit, "pack.mcmeta edit must invalidate cache");
        f.put("datapacks/a/data/test/new.txt", b"new");
        let with_extra = compute_datapack_tree_digest(&root, &names).unwrap();
        let (_, hit) = dpc1_load_or_build(&root, &names, Some(&f.cache()), || {
            build_from_json(&root, &names)
        })
        .unwrap();
        assert!(!hit, "added datapack file must invalidate cache");
        std::fs::remove_file(f.root().join("a/data/test/new.txt")).unwrap();
        assert_ne!(
            compute_datapack_tree_digest(&root, &names).unwrap(),
            with_extra
        );
        let (_, hit) = dpc1_load_or_build(&root, &names, Some(&f.cache()), || {
            build_from_json(&root, &names)
        })
        .unwrap();
        assert!(!hit, "removed datapack file must invalidate cache");
    }

    #[test]
    fn bot_boot_cache_zip_raw_bytes_invalidation() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let f = Fixture::new();
        populate(&f);
        f.put("datapacks/extra.zip", b"raw archive A");
        let names = order(&["a", "extra.zip"]);
        let before = compute_datapack_tree_digest(&f.root(), &names).unwrap();
        f.put("datapacks/extra.zip", b"raw archive B");
        let after = compute_datapack_tree_digest(&f.root(), &names).unwrap();
        assert_ne!(before, after);
    }

    #[test]
    fn bot_boot_cache_order_change_and_disabled_pack() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let f = Fixture::new();
        populate(&f);
        f.put(
            "datapacks/b/data/test/tags/item/probe.json",
            br#"{"replace":true,"values":["minecraft:dirt"]}"#,
        );
        let root = f.root();
        let ab = order(&["a", "b"]);
        let ba = order(&["b", "a"]);
        let (first, hit) =
            dpc1_load_or_build(&root, &ab, Some(&f.cache()), || build_from_json(&root, &ab))
                .unwrap();
        assert!(!hit);
        assert_eq!(
            first.registry.tags["item"]["test:probe"],
            ["minecraft:dirt"]
        );
        assert_ne!(
            compute_datapack_tree_digest(&root, &ab).unwrap(),
            compute_datapack_tree_digest(&root, &ba).unwrap()
        );
        let (second, hit) =
            dpc1_load_or_build(&root, &ba, Some(&f.cache()), || build_from_json(&root, &ba))
                .unwrap();
        assert!(!hit);
        assert_eq!(
            second.registry.tags["item"]["test:probe"],
            ["minecraft:stone"]
        );
        assert_ne!(
            compute_datapack_tree_digest(&root, &ba).unwrap(),
            compute_datapack_tree_digest(&root, &order(&["a"])).unwrap()
        );
    }

    #[test]
    fn bot_boot_cache_every_byte_corruption_and_truncation_falls_back() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let f = Fixture::new();
        populate(&f);
        let names = order(&["a"]);
        let root = f.root();
        let path = f.cache().join("datapacks.dpc1");
        dpc1_load_or_build(&root, &names, Some(&f.cache()), || {
            build_from_json(&root, &names)
        })
        .unwrap();
        let valid = std::fs::read(&path).unwrap();
        for index in 0..valid.len() {
            let mut changed = valid.clone();
            changed[index] ^= 1;
            std::fs::write(&path, changed).unwrap();
            let (_, hit) = dpc1_load_or_build(&root, &names, Some(&f.cache()), || {
                build_from_json(&root, &names)
            })
            .unwrap();
            assert!(!hit, "flipped byte at {index} passed validation");
        }
        for len in 0..valid.len() {
            std::fs::write(&path, &valid[..len]).unwrap();
            let (_, hit) = dpc1_load_or_build(&root, &names, Some(&f.cache()), || {
                build_from_json(&root, &names)
            })
            .unwrap();
            assert!(!hit, "truncated cache length {len} passed validation");
        }
        let mut wrong_schema = valid.clone();
        wrong_schema[4..8].copy_from_slice(&(DPC1_VERSION + 1).to_le_bytes());
        std::fs::write(&path, wrong_schema).unwrap();
        let (_, hit) = dpc1_load_or_build(&root, &names, Some(&f.cache()), || {
            build_from_json(&root, &names)
        })
        .unwrap();
        assert!(!hit, "schema version mismatch must invalidate cache");
        std::fs::write(&path, valid).unwrap();
        let (_, hit) = dpc1_load_or_build(&root, &names, Some(&f.cache()), || {
            panic!("valid snapshot missed")
        })
        .unwrap();
        assert!(hit);
    }

    #[cfg(unix)]
    #[test]
    fn bot_boot_cache_symlink_escape_fails_closed() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let f = Fixture::new();
        populate(&f);
        std::os::unix::fs::symlink("/etc/passwd", f.root().join("a/data/test/escape.json"))
            .unwrap();
        assert!(compute_datapack_tree_digest(&f.root(), &order(&["a"])).is_err());
        let (_, hit) = dpc1_load_or_build(&f.root(), &order(&["a"]), Some(&f.cache()), || {
            Ok(Dpc1Snapshot::default())
        })
        .unwrap();
        assert!(!hit);
        assert!(!f.cache().join("datapacks.dpc1").exists());
    }
}

/// One `{"item"|"tag": ...}` slot or a bare `"ns:id"` member.
fn dp_ingredient(spec: &str) -> Option<Ingr> {
    if let Some(t) = jstr(spec, "tag") {
        return Some(Ingr::Tag(dp_norm_id(t.trim_start_matches('#'))));
    }
    let bare = jstr(spec, "item").unwrap_or_else(|| spec.trim().trim_matches('"'));
    if bare.is_empty() || bare.starts_with(['{', '[', '}', ']']) {
        return None;
    }
    name_to_item(dp_bare_id(bare)).map(Ingr::Item)
}

/// An `Ingredient` JSON field: `{"item"|"tag": ...}`, a bare `"ns:id"`, or an
/// array of those alternatives.
fn dp_ingredients(body: &str, key: &str) -> Vec<Ingr> {
    if let Some(arr) = jarray(body, key) {
        jelems(arr).iter().filter_map(|e| dp_ingredient(e)).collect()
    } else if let Some(blk) = jblock(body, key) {
        dp_ingredient(blk).into_iter().collect()
    } else {
        jstr(body, key)
            .map(|s| s.trim_matches('"'))
            .and_then(|s| name_to_item(dp_bare_id(s)).map(Ingr::Item))
            .into_iter()
            .collect()
    }
}

/// `result` accepts `"id"`, `"item"`, or a bare `"ns:id"` string — the schema
/// changed across 1.20.5/1.21.x and all three spellings ship in packs.
fn dp_result_item(body: &str) -> Option<i64> {
    let name = jblock(body, "result")
        .and_then(|b| jstr(b, "id").or_else(|| jstr(b, "item")))
        .or_else(|| jstr(body, "result").map(|s| s.trim_matches('"')));
    name.and_then(|n| name_to_item(dp_bare_id(n)))
}

fn dp_cooking(kind: CookingKind, json: &J) -> Option<CookingRecipe> {
    fn ingredient(json: &J) -> Option<Ingr> {
        if let Some(tag) = json.get("tag").map(J::str).or_else(|| json.str().strip_prefix('#')) {
            return (!tag.is_empty()).then(|| Ingr::Tag(dp_norm_id(tag)));
        }
        let item = json.get("item").map_or_else(|| json.str(), J::str);
        name_to_item(dp_bare_id(item)).map(Ingr::Item)
    }
    fn integer(json: Option<&J>, default: u32, max: u32) -> Option<u32> {
        match json {
            Some(J::Num(value)) if value.fract() == 0.0 && (0.0..=f64::from(max)).contains(value) => {
                Some(*value as u32)
            }
            None => Some(default),
            _ => None,
        }
    }
    let ingredients = match json.get("ingredient")? {
        J::Arr(values) => values.iter().map(ingredient).collect::<Option<Vec<_>>>()?,
        single => vec![ingredient(single)?],
    };
    if ingredients.is_empty() {
        return None;
    }
    let result = json.get("result")?;
    let name = result.get("id").or_else(|| result.get("item")).unwrap_or(result).str();
    let count = integer(result.get("count").or_else(|| json.get("count")), 1, 64)? as u8;
    if count == 0 {
        return None;
    }
    let experience = match json.get("experience") {
        Some(J::Num(value)) if *value >= 0.0 && *value <= f64::from(f32::MAX) => *value as f32,
        None => 0.0,
        _ => return None,
    };
    Some(CookingRecipe {
        kind,
        ingredients,
        result: CookingResult {
            item: name_to_item(dp_bare_id(name))?,
            count,
            game_ticks: integer(json.get("cookingtime"), kind.default_ticks(), i32::MAX as u32)?,
            experience,
        },
    })
}

// ---------------------------------------------------------------------------
// Non-vanilla recipe types — retained verbatim instead of dropped.
// ---------------------------------------------------------------------------

/// Bound on the retained non-vanilla recipes. A pack tree that declares more is
/// trimmed with a diagnostic: the store exists so a mod's recipe type survives
/// loading, not to keep an unbounded second copy of the datapack tree.
const MAX_CUSTOM_RECIPES: usize = 16_384;

/// One recipe whose `"type"` this port does not model. `raw_json` is the file
/// body exactly as the pack shipped it, so a consumer that does understand the
/// type (`mymod:crushing`) reads what the pack declared instead of a rewrite the
/// generic shaped/shapeless parser guessed at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CustomRecipeEntry {
    pub(crate) id: String,
    /// The authored `type`, namespace included — never the bare short form.
    pub(crate) recipe_type: String,
    pub(crate) raw_json: String,
}

/// The published non-vanilla recipes. `DatapackContent::publish` swaps the whole
/// list, so the newest reload wins and a removed pack's types leave with it.
static CUSTOM_RECIPES: OnceLock<Mutex<Vec<CustomRecipeEntry>>> = OnceLock::new();
fn custom_recipes() -> &'static Mutex<Vec<CustomRecipeEntry>> {
    CUSTOM_RECIPES.get_or_init(|| Mutex::new(Vec::new()))
}

/// The retained non-vanilla recipe types and how many recipes each carries,
/// sorted by type — what the reload diagnostic reports.
pub(crate) fn custom_recipe_types() -> Vec<(String, usize)> {
    let mut types: Vec<(String, usize)> = Vec::new();
    for entry in custom_recipes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
    {
        match types.iter_mut().find(|(name, _)| *name == entry.recipe_type) {
            Some((_, count)) => *count += 1,
            None => types.push((entry.recipe_type.clone(), 1)),
        }
    }
    types.sort();
    types
}

/// Every retained recipe of one authored `type` (`mymod:crushing`), in load order.
pub(crate) fn custom_recipes_of_type(recipe_type: &str) -> Vec<CustomRecipeEntry> {
    custom_recipes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|entry| entry.recipe_type == recipe_type)
        .cloned()
        .collect()
}

// A consumer of a mod recipe type lives outside this crate, so nothing here calls
// the per-type lookup. Pinning its signature keeps the surface type-checked.
const _: fn(&str) -> Vec<CustomRecipeEntry> = custom_recipes_of_type;

impl DatapackContent {
    /// Keep one non-vanilla recipe verbatim. A higher-priority pack replaces the
    /// lower copy by id, and the store never grows past `MAX_CUSTOM_RECIPES`.
    fn remember_custom_recipe(&mut self, id: &str, recipe_type: &str, raw_json: &str) {
        let entry = CustomRecipeEntry {
            id: id.to_owned(),
            recipe_type: recipe_type.to_owned(),
            raw_json: raw_json.to_owned(),
        };
        match self.custom_recipes.iter().rposition(|held| held.id == id) {
            Some(index) => self.custom_recipes[index] = entry,
            None if self.custom_recipes.len() >= MAX_CUSTOM_RECIPES => {
                eprintln!("[spine] custom recipe store is full; dropping {id}");
            }
            None => self.custom_recipes.push(entry),
        }
    }
}

impl DatapackContent {
    /// Returns `true` for a consumed type, even if its file was malformed.
    /// A higher-priority recipe of any type replaces the lower copy by ID.
    fn read_extended_recipe(&mut self, key: &str, body: &str) -> bool {
        let cooking = &mut self.registry.cooking;
        cooking.by_id.remove(key);
        let Some(json) = jparse(body.as_bytes()) else {
            eprintln!("[spine] skipping invalid recipe JSON {key}");
            return true;
        };
        let rtype = dp_bare_id(json.get("type").map_or("", J::str));
        if let Some(kind) = CookingKind::from_recipe_type(rtype) {
            if let Some(recipe) = dp_cooking(kind, &json) {
                // The legacy reload test observes this store, but live cooking
                // consumes the typed registry below.
                #[cfg(test)]
                if kind == CookingKind::Smelting {
                    let CookingResult { item, count, experience, .. } = recipe.result;
                    self.smelts.extend(recipe.ingredients.iter().cloned().map(|ingredient| {
                        (ingredient, item, count, experience)
                    }));
                }
                cooking.by_id.insert(key.to_owned(), (cooking.next_priority, recipe));
                cooking.next_priority += 1;
            } else {
                eprintln!("[spine] skipping unresolved or invalid {rtype} recipe {key}");
            }
            return true;
        }
        match rtype {
            "stonecutting" => self.registry.stonecutting.extend(dp_stonecutting(body)),
            "smithing_transform" | "smithing" => {
                self.registry.smithing_transform.extend(dp_smithing(body, true));
            }
            "smithing_trim" => {
                self.registry.smithing_trim.extend(dp_smithing(body, false));
            }
            t if t.starts_with("crafting_special_") || t == "crafting_decorated_pot" => {
                self.registry
                    .special_recipes
                    .insert(key.to_owned(), rtype.to_owned());
            }
            _ => {
                // A type this port does not model is a mod's recipe
                // (`mymod:crushing`): keep the file verbatim instead of dropping
                // it. `false` still hands the body to the legacy loose parser, so
                // a file that used to load through `read_recipe` keeps loading.
                let authored = json.get("type").map_or("", J::str).trim();
                self.remember_custom_recipe(key, authored, body);
                return false;
            }
        }
        true
    }
}

/// One `minecraft:stonecutting` recipe. Files with no resolvable result item or
/// an empty ingredient list are dropped (fail closed), which is why this is
/// fallible rather than a partially-filled recipe.
fn dp_stonecutting(body: &str) -> Option<StonecuttingRecipe> {
    let ingredients = dp_ingredients(body, "ingredient");
    let result = dp_result_item(body)?;
    if ingredients.is_empty() {
        return None;
    }
    Some(StonecuttingRecipe {
        ingredients,
        result,
        count: jblock(body, "result")
            .and_then(|b| jnum(b, "count"))
            .or_else(|| jnum(body, "count"))
            .unwrap_or(1)
            .clamp(1, 64) as u8,
    })
}

/// One `smithing_transform` / `smithing_trim` recipe: template + base +
/// addition slots, dropped when the base slot is unresolvable. Only
/// `smithing_transform` carries a result item (`smithing_trim` keeps the base).
fn dp_smithing(body: &str, with_result: bool) -> Option<SmithingRecipe> {
    let (template, base, addition) = (
        dp_ingredients(body, "template"),
        dp_ingredients(body, "base"),
        dp_ingredients(body, "addition"),
    );
    if base.is_empty() {
        return None;
    }
    Some(SmithingRecipe {
        template,
        base,
        addition,
        result: if with_result {
            dp_result_item(body)
        } else {
            None
        },
    })
}

// ---------------------------------------------------------------------------
// /fillbiome — quart-cell overrides + known-biome validation.
// ---------------------------------------------------------------------------

// The 64 vanilla 1.21.1 biomes are owned by `worldgen::BIOME64`, the dense table
// `worldgen::biome_at` indexes; the `/fillbiome` checks below read that table instead of
// keeping a second copy of it.
//
// One crate-root spelling remains: `play_protocol.rs`'s tag resolver reads `VANILLA_BIOMES`, so
// this file re-exports the worldgen constant under that name. It is a rename, not a table — the
// 64 ids are still written once.
use crate::worldgen::BIOME64 as VANILLA_BIOMES;

/// `true` for a known 1.21.1 biome: the 64 vanilla names (see [`VANILLA_BIOMES`]) plus any
/// datapack `worldgen/biome` file (any namespace). `/fillbiome` fails closed on `false`.
fn known_biome(id: &str) -> bool {
    let path = id.rsplit(':').next().unwrap_or(id);
    worldgen::BIOME64.contains(&path)
        || worldgen::Gen::dp_files("biome").contains_key(id)
        || datapack_worldgen_entry(WorldgenRegistryKind::Biome, id).is_some()
}

/// `/fillbiome` writes: per-dimension quart-position overrides, consulted by
/// `effective_biome_name` (and so `replace <filter>`) before the natural
/// generator answer.
type BiomeOverrideMap = HashMap<DimId, HashMap<(i32, i32, i32), String>>;

fn biome_overrides() -> &'static Mutex<BiomeOverrideMap> {
    static O: OnceLock<Mutex<BiomeOverrideMap>> = OnceLock::new();
    O.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The biome a quart cell reports now: a `/fillbiome` override wins over the
/// generator's natural `worldgen::biome_at` answer.
fn effective_biome_name(dim: DimId, qx: i32, qy: i32, qz: i32) -> Option<String> {
    if let Some(name) = biome_overrides()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&dim)
        .and_then(|m| m.get(&(qx, qy, qz)))
    {
        return Some(name.clone());
    }
    if let Some(name) = worldgen::try_with_gen_dim(dim, |g| {
        g.biome_name_at(
            qx.saturating_mul(4),
            qy.saturating_mul(4),
            qz.saturating_mul(4),
        )
    })
    .flatten()
    {
        return Some(if name.contains(':') {
            name
        } else {
            format!("minecraft:{name}")
        });
    }
    match dim {
        DimId::Nether => Some("minecraft:nether_wastes".to_string()),
        DimId::End => Some("minecraft:the_end".to_string()),
        _ => worldgen::biome_at(qx, qy, qz)
            .and_then(|id| usize::try_from(id).ok())
            .and_then(|i| worldgen::BIOME64.get(i))
            .map(|n| format!("minecraft:{n}")),
    }
}

// ---------------------------------------------------------------------------
// /spectate + /place command stores.
// ---------------------------------------------------------------------------

/// `ServerPlayer.camera`: the entity each spectator client renders through.
/// `/spectate <target>` writes the target's eid; `/spectate` alone resets the
/// entry to the viewer's own eid.
fn spectator_cameras() -> &'static Mutex<HashMap<i32, i32>> {
    static C: OnceLock<Mutex<HashMap<i32, i32>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// A `/place` request the command layer accepted: validated id, dimension and
/// anchor position. Templates are stamped into the live world before being
/// logged here; configured features, structures and jigsaw pools cannot run
/// without a chunk generation context (there is no live `FC` seam — `FC`
/// borrows `&mut Gen` and the Gen lock is private to `worldgen.rs`), so their
/// accepted dispatch is the recorded effect. Fields are the record; only tests
/// inspect them today.
#[derive(Clone)]
struct PlaceDispatch {
    dim: DimId,
    pos: (i32, i32, i32),
    id: String,
    kind: PlaceKind,
}

impl std::fmt::Debug for PlaceDispatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlaceDispatch")
            .field("dim", &self.dim)
            .field("pos", &self.pos)
            .field("id", &self.id)
            .field("kind", &self.kind)
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlaceKind {
    Feature,
    Template,
    Structure,
    Jigsaw,
}

fn place_dispatches() -> &'static Mutex<Vec<PlaceDispatch>> {
    static D: OnceLock<Mutex<Vec<PlaceDispatch>>> = OnceLock::new();
    D.get_or_init(|| Mutex::new(Vec::new()))
}

/// `/place template`'s optional `[rotation] [mirror] [integrity] [seed]`
/// arguments — the `StructurePlaceSettings` subset Vanilla's command exposes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TemplatePlacement {
    pub(crate) rotation: crate::structure_transform::Rotation,
    pub(crate) mirror: crate::structure_transform::Mirror,
    /// `BlockRotProcessor(integrity)`: every palette block survives the draw
    /// with this chance; `1.0` keeps all of them.
    pub(crate) integrity: f32,
    /// `RandomSource.create(seed)` — drives the `BlockRotProcessor` draw.
    pub(crate) seed: i64,
}

impl TemplatePlacement {
    /// No arguments: no rotation, no mirror, integrity 1.0, seed 0.
    pub(crate) const DEFAULT: TemplatePlacement = TemplatePlacement {
        rotation: crate::structure_transform::Rotation::None,
        mirror: crate::structure_transform::Mirror::None,
        integrity: 1.0,
        seed: 0,
    };

    /// `BlockRotProcessor.processBlock`: a block survives when
    /// `nextFloat() <= integrity`. The draw is position-derived
    /// (`structure_template::positional_from_world_seed`) so one seed rots one
    /// template the same way on every run.
    fn keeps(&self, pos: (i32, i32, i32)) -> bool {
        self.integrity >= 1.0
            || crate::structure_template::positional_from_world_seed(self.seed as u64, pos)
                .next_f32()
                <= self.integrity
    }
}

/// `/place template` live stamp: load `structures/<id>.nbt`, refuse
/// entity-bearing templates (same fail-closed contract as `place_blocks`),
/// and write palette-0 block states (structure voids skipped, matching
/// vanilla `StructureTemplate.placeInWorld` semantics) after applying the
/// requested rotation, mirror and integrity.
fn place_template_live(
    dim: DimId,
    anchor: (i32, i32, i32),
    id: &str,
    placement: TemplatePlacement,
) -> Result<usize, String> {
    let bytes = worldgen::Gen::dp_resource("structure", id, "nbt")
        .ok_or_else(|| format!("No such template '{id}'"))?;
    let (_, root) = crate::nbt::read_gzip(&bytes, 16 * 1024 * 1024)
        .map_err(|e| format!("Failed to read template '{id}': {e}"))?;
    let reg = breg().ok_or_else(|| "missing block registry".to_owned())?;
    let template = structure_template::Template::load(&root, reg)
        .map_err(|e| format!("Failed to load template '{id}': {e}"))?;
    if !template.entities.is_empty() {
        return Err(format!(
            "Template '{id}' carries entities, which are not supported"
        ));
    }
    if template.palettes.first().is_none_or(Vec::is_empty) {
        return Ok(0);
    }
    let blocks = template
        .transformed_blocks(0, placement.mirror, placement.rotation, (0, 0, 0), (0, 0, 0))
        .map_err(|e| format!("Failed to load template '{id}': {e}"))?;
    let mut placed = 0usize;
    with_save_guard(|| {
        for block in blocks {
            if !placement.keeps(block.pos) {
                continue;
            }
            let (x, y, z) = (
                anchor.0 + block.pos.0,
                anchor.1 + block.pos.1,
                anchor.2 + block.pos.2,
            );
            if check_modification_bounds(dim, (x, y, z)).is_err() {
                continue;
            }
            if reg.name_of(block.state) == "minecraft:structure_void" {
                continue;
            }
            place_block_dim(dim, x, y, z, block.state);
            placed += 1;
        }
    });
    Ok(placed)
}

// `pack.mcmeta` format/filter/overlay rules moved to `crate::pack_source`.

// ---------------------------------------------------------------------------
// Lane P5g / issue #197 — nested & tag loot entries, conditions, functions.
//
// Vanilla 1.21.1 model, recovered from the server jar bytecode
// (META-INF/versions/1.21.1/server-1.21.1.jar):
//   erv  LootPool: pool conditions once, then `rolls + floor(bonus_rolls *
//        luck)` rolls; EACH roll re-expands every entry into weighted
//        candidates, keeps candidates with effective weight
//        `max(0, floor(weight + quality * luck)) > 0`, picks weighted.
//   esa  composite entries flatten before rolling: `ery` alternatives =
//        first child whose expand succeeds, `esd` group = every child, `esl`
//        sequence = children until the first failure.
//   esm  TagEntry: `expand: true` emits one candidate per tag member (each an
//        equal-weight sibling; entry functions are skipped on those stacks —
//        a vanilla quirk kept for parity), `expand: false` emits one
//        candidate producing every member.
//   esk  NestedLootTable delegates to the referenced table's full evaluation;
//        `erw` LootTable keeps a visited-table set on the context — a cycle
//        logs "Detected infinite loop in loot tables" and yields nothing.
//   esj  singleton candidates' stacks pass through the composed entry
//        functions; pool functions wrap the pool consumer and table functions
//        the table consumer, so every produced stack sees them.
//   euy  survives_explosion: `nextFloat() <= 1/radius`, true without a radius.
//   eug  furnace_smelt: transmutes to the smelt result keeping the count.
//   esp  explosion_decay: each item survives with `nextFloat() <= 1/radius`.
//   etx  set_damage: `floor((1 - clamp(provider + add_base,0,1)) * max_damage)`
//        with `add_base = 1 - damage/max` when `add` is set.
//   eso  apply_bonus ore_drops: `count * (max(0, nextInt(level+2) - 1) + 1)`;
//        uniform_bonus_count: `count + nextInt(level * bonusMultiplier + 1)`.
// ---------------------------------------------------------------------------

/// `evy`/`daj` number provider: a constant, a uniform range, or a
/// level-based value (`linear`, `clamped`, `fraction`, `levels_squared`)
/// evaluated at an enchantment level.
#[cfg(test)]
#[derive(Clone, Debug)]
enum LootNum {
    Constant(f64),
    Uniform(f64, f64),
    Linear { base: f64, per_level: f64 },
    Clamped(Box<LootNum>, f64, f64),
    Fraction(Box<LootNum>, Box<LootNum>),
    LevelsSquared(f64),
    /// An unrecognized provider — fail closed as zero.
    Unsupported,
}

#[cfg(test)]
impl LootNum {
    fn f32(&self, ctx: &mut LootEvalContext, level: i32) -> f32 {
        match self {
            LootNum::Constant(v) => *v as f32,
            LootNum::Uniform(lo, hi) => (*lo + (*hi - *lo) * ctx.rng.next_f32() as f64) as f32,
            LootNum::Linear { base, per_level } => {
                (*base + *per_level * (level - 1) as f64) as f32
            }
            LootNum::Clamped(inner, lo, hi) => {
                inner.f32(ctx, level).clamp(*lo as f32, *hi as f32)
            }
            LootNum::Fraction(num, den) => {
                let d = den.f32(ctx, level);
                if d == 0.0 {
                    0.0
                } else {
                    num.f32(ctx, level) / d
                }
            }
            LootNum::LevelsSquared(added) => (level * level) as f32 + *added as f32,
            LootNum::Unsupported => 0.0,
        }
    }

    /// `evy.a(LootContext)`: integral uniform bounds use the
    /// `nextInt(max - min + 1) + min` draw; fractional bounds floor a float.
    fn i32(&self, ctx: &mut LootEvalContext, level: i32) -> i32 {
        match self {
            LootNum::Uniform(lo, hi) if lo.fract() == 0.0 && hi.fract() == 0.0 => {
                let (lo, hi) = (*lo as i64, *hi as i64);
                if lo >= hi {
                    lo as i32
                } else {
                    (ctx.rng.next_bound((hi - lo + 1).min(i32::MAX as i64) as i32) as i64 + lo)
                        as i32
                }
            }
            _ => self.f32(ctx, level).floor() as i32,
        }
    }
}

/// Number provider parse: scalar, `{"type":"uniform","min","max"}`,
/// `{"type":"constant","value"}`, `{"type":"linear",...}`, `clamped`,
/// `fraction`, `levels_squared`, or a `{min,max}` shorthand for uniform.
#[cfg(test)]
fn loot_num(j: Option<&J>, default: LootNum) -> LootNum {
    let Some(j) = j else { return default };
    match j {
        J::Num(n) => LootNum::Constant(*n),
        J::Obj(_) => {
            let bare = |k: &str| dpj_f64(j, k);
            match dpj_ns_id(j, "type").as_str() {
                "uniform" => LootNum::Uniform(bare("min"), bare("max")),
                "constant" => LootNum::Constant(bare("value")),
                "linear" => LootNum::Linear {
                    base: bare("base"),
                    per_level: bare("per_level_above_first"),
                },
                "clamped" => LootNum::Clamped(
                    Box::new(loot_num(j.get("value"), LootNum::Unsupported)),
                    bare("min"),
                    bare("max"),
                ),
                "fraction" => LootNum::Fraction(
                    Box::new(loot_num(j.get("numerator"), LootNum::Unsupported)),
                    Box::new(loot_num(j.get("denominator"), LootNum::Unsupported)),
                ),
                "levels_squared" => LootNum::LevelsSquared(bare("added")),
                _ if j.get("min").is_some() || j.get("max").is_some() => {
                    LootNum::Uniform(bare("min"), bare("max"))
                }
                _ => LootNum::Unsupported,
            }
        }
        _ => LootNum::Unsupported,
    }
}

/// `true`/`1` JSON boolean.
#[cfg(test)]
fn loot_jbool(j: &J, key: &str) -> bool {
    match j.get(key) {
        Some(J::Num(n)) => *n != 0.0,
        Some(J::Str(s)) => s == "true",
        _ => false,
    }
}

/// One `match_tool` `items` element: a plain id or a `#tag`.
#[cfg(test)]
#[derive(Clone, Debug)]
enum LootItemMatcher {
    Id(String),
    Tag(String),
}

/// One `match_tool` enchantment predicate: ids set + optional level bounds.
#[cfg(test)]
#[derive(Clone, Debug)]
struct MatchToolEnchant {
    ids: Vec<String>,
    min: Option<i32>,
    max: Option<i32>,
}

/// The implemented `minecraft:` loot conditions (`evc` registry subset).
/// `Unsupported` is the fail-closed bucket: an unknown condition type can
/// never turn a drop on.
#[cfg(test)]
#[derive(Clone, Debug)]
enum LootCondition {
    SurvivesExplosion,
    RandomChance(LootNum),
    RandomChanceEnchantedBonus {
        enchantment: String,
        unenchanted: f32,
        enchanted: LootNum,
    },
    KilledByPlayer,
    Inverted(Box<LootCondition>),
    AnyOf(Vec<LootCondition>),
    AllOf(Vec<LootCondition>),
    MatchTool {
        items: Option<Vec<LootItemMatcher>>,
        enchantments: Vec<MatchToolEnchant>,
    },
    Unsupported,
}

/// `HolderSet` spelling: `"id"`, `"#tag"`, or a list of ids (tags allowed).
#[cfg(test)]
fn loot_item_matchers(j: Option<&J>) -> Option<Vec<LootItemMatcher>> {
    let j = j?;
    let push = |v: &J, out: &mut Vec<LootItemMatcher>| {
        let s = v.str();
        if let Some(t) = s.strip_prefix('#') {
            out.push(LootItemMatcher::Tag(t.to_owned()));
        } else if !s.is_empty() {
            out.push(LootItemMatcher::Id(s.to_owned()));
        }
    };
    let mut out = Vec::new();
    match j {
        J::Str(_) => push(j, &mut out),
        J::Arr(a) => {
            for v in a {
                push(v, &mut out);
            }
        }
        _ => return None,
    }
    Some(out)
}

/// `{"enchantments": id|[ids], "levels": n|{"min","max"}}` entries.
#[cfg(test)]
fn loot_match_tool_enchants(j: Option<&J>) -> Vec<MatchToolEnchant> {
    let mut out = Vec::new();
    for e in dpj_opt_arr(j) {
        // Exact parity with the original reader: only bare strings count, and
        // an array element that is not a string contributes `""` (kept, so a
        // non-empty list still yields an entry).
        let ids: Vec<String> = match e.get("enchantments").or_else(|| e.get("enchantment")) {
            Some(J::Str(s)) => vec![s.clone()],
            Some(J::Arr(a)) => a.iter().map(|v| v.str().to_owned()).collect(),
            _ => Vec::new(),
        };
        if ids.is_empty() {
            continue;
        }
        let (mut min, mut max) = (None, None);
        match e.get("levels") {
            Some(J::Num(n)) => {
                min = Some(*n as i32);
                max = Some(*n as i32);
            }
            Some(levels) => {
                min = levels.get("min").map(|v| v.num() as i32);
                max = levels.get("max").map(|v| v.num() as i32);
            }
            None => {}
        }
        out.push(MatchToolEnchant { ids, min, max });
    }
    out
}

#[cfg(test)]
fn loot_condition(j: &J) -> LootCondition {
    let id = dpj_ns_id(j, "condition");
    match id.as_str() {
        "survives_explosion" => LootCondition::SurvivesExplosion,
        "random_chance" => {
            LootCondition::RandomChance(loot_num(j.get("chance"), LootNum::Unsupported))
        }
        "random_chance_with_enchanted_bonus" => LootCondition::RandomChanceEnchantedBonus {
            enchantment: dpj_str(j, "enchantment"),
            unenchanted: j
                .get("unenchanted_chance")
                .or_else(|| j.get("base_chance"))
                .map_or(0.0, J::num) as f32,
            enchanted: loot_num(j.get("enchanted_chance"), LootNum::Unsupported),
        },
        "killed_by_player" => LootCondition::KilledByPlayer,
        "inverted" => j.get("term").map_or(LootCondition::Unsupported, |t| {
            LootCondition::Inverted(Box::new(loot_condition(t)))
        }),
        "any_of" | "all_of" => {
            let Some(terms) = j.get("terms").and_then(J::as_arr) else {
                return LootCondition::Unsupported;
            };
            let terms = terms.iter().map(loot_condition).collect::<Vec<_>>();
            if id == "any_of" {
                LootCondition::AnyOf(terms)
            } else {
                LootCondition::AllOf(terms)
            }
        }
        "match_tool" => {
            let pred = j.get("predicate").cloned().unwrap_or(J::Obj(Vec::new()));
            LootCondition::MatchTool {
                items: loot_item_matchers(pred.get("items").or_else(|| pred.get("item"))),
                enchantments: loot_match_tool_enchants(pred.get("enchantments")),
            }
        }
        _ => LootCondition::Unsupported,
    }
}

#[cfg(test)]
fn loot_conditions(j: Option<&J>) -> Vec<LootCondition> {
    dpj_opt_arr(j).iter().map(loot_condition).collect()
}

/// `apply_bonus` formula id + parameters.
#[cfg(test)]
#[derive(Clone, Debug)]
enum ApplyBonusFormula {
    OreDrops,
    UniformBonusCount { bonus_multiplier: i32 },
    BinomialWithBonusCount { extra: i32, probability: f32 },
}

/// The implemented `minecraft:` loot functions (`eth` registry subset).
/// `Unsupported` functions are parse-time kept but evaluation no-ops.
#[cfg(test)]
#[derive(Clone, Debug)]
enum LootFunction {
    SetCount { provider: LootNum, add: bool },
    ApplyBonus { enchantment: String, formula: ApplyBonusFormula },
    ExplosionDecay,
    FurnaceSmelt,
    LimitCount { min: Option<LootNum>, max: Option<LootNum> },
    SetDamage { provider: LootNum, add: bool },
    /// `minecraft:sequence` — runs each child function in order.
    Sequence(Vec<LootFuncNode>),
    Unsupported,
}

/// A function plus the `conditions` array gating it.
#[cfg(test)]
#[derive(Clone, Debug)]
struct LootFuncNode {
    func: LootFunction,
    conditions: Vec<LootCondition>,
}

#[cfg(test)]
fn loot_function(j: &J) -> LootFunction {
    let id = dpj_ns_id(j, "function");
    match id.as_str() {
        "set_count" => LootFunction::SetCount {
            provider: loot_num(j.get("count"), LootNum::Constant(0.0)),
            add: loot_jbool(j, "add"),
        },
        "apply_bonus" => {
            let params = j.get("parameters");
            let formula = match dpj_ns_id(j, "formula").as_str() {
                "ore_drops" => ApplyBonusFormula::OreDrops,
                "uniform_bonus_count" => ApplyBonusFormula::UniformBonusCount {
                    bonus_multiplier: params.map_or(0, |p| dpj_i32(p, "bonusMultiplier")),
                },
                "binomial_with_bonus_count" => ApplyBonusFormula::BinomialWithBonusCount {
                    extra: params.map_or(0, |p| dpj_i32(p, "extra")),
                    probability: params.map_or(0.0, |p| dpj_f64(p, "probability")) as f32,
                },
                _ => return LootFunction::Unsupported,
            };
            LootFunction::ApplyBonus {
                enchantment: dpj_str(j, "enchantment"),
                formula,
            }
        }
        "explosion_decay" => LootFunction::ExplosionDecay,
        "furnace_smelt" => LootFunction::FurnaceSmelt,
        "limit_count" => {
            let (mut min, mut max) = (None, None);
            match j.get("limit") {
                Some(J::Num(_)) => {
                    let v = loot_num(j.get("limit"), LootNum::Unsupported);
                    min = Some(v.clone());
                    max = Some(v);
                }
                Some(limit) => {
                    min = limit
                        .get("min")
                        .map(|v| loot_num(Some(v), LootNum::Unsupported));
                    max = limit
                        .get("max")
                        .map(|v| loot_num(Some(v), LootNum::Unsupported));
                }
                None => {}
            }
            LootFunction::LimitCount { min, max }
        }
        "set_damage" => LootFunction::SetDamage {
            provider: loot_num(j.get("damage"), LootNum::Constant(0.0)),
            add: loot_jbool(j, "add"),
        },
        "sequence" => LootFunction::Sequence(loot_func_nodes(j.get("functions"))),
        _ => LootFunction::Unsupported,
    }
}

#[cfg(test)]
fn loot_func_nodes(j: Option<&J>) -> Vec<LootFuncNode> {
    dpj_opt_arr(j)
        .iter()
        .map(|f| LootFuncNode {
            func: loot_function(f),
            conditions: loot_conditions(f.get("conditions")),
        })
        .collect()
}

/// `esf` LootPoolEntries: every kind a pool or composite child can be.
#[cfg(test)]
#[derive(Clone, Debug)]
enum LootEntryKind {
    Item,
    /// `expand`: the vanilla two-mode tag entry (see `esm`).
    Tag { expand: bool },
    /// `minecraft:loot_table` — NestedLootTable, resolved through
    /// `loot_table_json` with the context's visited-set cycle guard.
    Table,
    Alternatives,
    Group,
    Sequence,
    Empty,
}

/// One parsed pool/composite entry.
#[cfg(test)]
#[derive(Clone, Debug)]
struct LootEntryNode {
    kind: LootEntryKind,
    /// Item id, tag id, or nested table id depending on `kind`.
    name: String,
    weight: i32,
    quality: i32,
    conditions: Vec<LootCondition>,
    functions: Vec<LootFuncNode>,
    children: Vec<LootEntryNode>,
}

#[cfg(test)]
fn loot_entry_node(j: &J) -> LootEntryNode {
    let kind = match dpj_ns_id(j, "type").as_str() {
        "item" => LootEntryKind::Item,
        "tag" => LootEntryKind::Tag {
            expand: loot_jbool(j, "expand"),
        },
        "loot_table" => LootEntryKind::Table,
        "alternatives" => LootEntryKind::Alternatives,
        "group" => LootEntryKind::Group,
        "sequence" => LootEntryKind::Sequence,
        // `empty`, `dynamic`, `slot` and unknown kinds: never emit.
        _ => LootEntryKind::Empty,
    };
    LootEntryNode {
        kind,
        name: dpj_str(j, "name"),
        weight: j.get("weight").map_or(1, |v| v.num() as i32),
        quality: dpj_i32(j, "quality"),
        conditions: loot_conditions(j.get("conditions")),
        functions: loot_func_nodes(j.get("functions")),
        children: dpj_map(j, "children", loot_entry_node),
    }
}

#[cfg(test)]
struct LootPoolDef {
    rolls: LootNum,
    bonus_rolls: LootNum,
    conditions: Vec<LootCondition>,
    entries: Vec<LootEntryNode>,
    functions: Vec<LootFuncNode>,
}

#[cfg(test)]
struct LootTableDef {
    pools: Vec<LootPoolDef>,
    functions: Vec<LootFuncNode>,
}

#[cfg(test)]
fn loot_table_def(j: &J) -> LootTableDef {
    LootTableDef {
        pools: dpj_map(j, "pools", |p| LootPoolDef {
            rolls: loot_num(p.get("rolls"), LootNum::Constant(1.0)),
            bonus_rolls: loot_num(p.get("bonus_rolls"), LootNum::Constant(0.0)),
            conditions: loot_conditions(p.get("conditions")),
            entries: dpj_map(p, "entries", loot_entry_node),
            functions: loot_func_nodes(p.get("functions")),
        }),
        functions: loot_func_nodes(j.get("functions")),
    }
}

/// One stack produced by the evaluator.
#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
struct LootDrop {
    /// Namespaced item id (`minecraft:diamond`).
    item: String,
    count: i32,
    /// Damage value; `0` is undamaged.
    damage: i32,
}

/// The tool the roll attributes `match_tool` / `enchantment` lookups to
/// (vanilla's `TOOL` loot-context parameter).
#[cfg(test)]
#[derive(Clone, Debug, Default)]
struct LootTool {
    /// Item id, any namespace spelling.
    item: String,
    /// Enchantment id → level; both `silk_touch` and `minecraft:silk_touch`
    /// spellings resolve.
    enchantments: std::collections::BTreeMap<String, i32>,
}

/// Non-parser state for one `evaluate_loot_table*` call. `rng` is Java's
/// `java.util.Random` stream (`crate::generation_math::Lcg`), so the same
/// seed replays the same draws.
#[cfg(test)]
struct LootEvalContext {
    rng: crate::generation_math::Lcg,
    /// `luck` attribute (entity/generic.luck) feeding `quality` and
    /// `bonus_rolls`.
    luck: f32,
    killed_by_player: bool,
    tool: Option<LootTool>,
    /// `EXPLOSION_RADIUS` loot-context parameter; `None` means no explosion.
    explosion_radius: Option<f32>,
    depth: usize,
    visiting: HashSet<String>,
}

#[cfg(test)]
impl LootEvalContext {
    fn seeded(seed: u64) -> Self {
        LootEvalContext {
            rng: crate::generation_math::Lcg::new(seed),
            luck: 0.0,
            killed_by_player: false,
            tool: None,
            explosion_radius: None,
            depth: 0,
            visiting: HashSet::new(),
        }
    }

    /// Enchantment level on the tool, both `id` and `minecraft:id` spellings.
    fn tool_level(&self, id: &str) -> i32 {
        let Some(tool) = &self.tool else {
            return 0;
        };
        let bare = dp_bare_id(id);
        tool.enchantments
            .get(id)
            .or_else(|| tool.enchantments.get(bare))
            .copied()
            .unwrap_or(0)
    }
}

/// Expanded member list of an item tag via the datapack registry, normalized
/// to namespaced ids.
#[cfg(test)]
fn loot_item_tag_members(tag: &str) -> Vec<String> {
    datapack_tag_members("item", &dp_norm_id(tag))
        .into_iter()
        .map(|m| dp_norm_id(&m))
        .collect()
}

/// `#tag` membership test that accepts both the builtin bare members and the
/// datapack-loaded namespaced ones.
#[cfg(test)]
fn loot_item_in_tag(tag: &str, item: &str) -> bool {
    let tag = dp_norm_id(tag);
    let item = dp_norm_id(item);
    datapack_tag_contains("item", &tag, &item)
        || datapack_tag_contains("item", &tag, dp_bare_id(&item))
}

#[cfg(test)]
fn loot_match_tool(items: &Option<Vec<LootItemMatcher>>, enchants: &[MatchToolEnchant], ctx: &LootEvalContext) -> bool {
    // Vanilla `evj`: no TOOL parameter means the condition fails even with an
    // empty predicate.
    let Some(tool) = &ctx.tool else {
        return false;
    };
    if let Some(matchers) = items {
        let tool_item = dp_norm_id(&tool.item);
        if !matchers.iter().any(|m| match m {
            LootItemMatcher::Id(id) => dp_norm_id(id) == tool_item,
            LootItemMatcher::Tag(tag) => loot_item_in_tag(tag, &tool_item),
        }) {
            return false;
        }
    }
    enchants.iter().all(|e| {
        let lvl = e
            .ids
            .iter()
            .map(|id| ctx.tool_level(id))
            .max()
            .unwrap_or(0);
        lvl > 0 && e.min.is_none_or(|m| lvl >= m) && e.max.is_none_or(|m| lvl <= m)
    })
}

#[cfg(test)]
fn loot_condition_holds(c: &LootCondition, ctx: &mut LootEvalContext) -> bool {
    match c {
        LootCondition::SurvivesExplosion => match ctx.explosion_radius {
            Some(r) => ctx.rng.next_f32() <= 1.0 / r.max(1.0e-6),
            None => true,
        },
        LootCondition::RandomChance(provider) => {
            let chance = provider.f32(ctx, 0);
            ctx.rng.next_f32() < chance
        }
        LootCondition::RandomChanceEnchantedBonus {
            enchantment,
            unenchanted,
            enchanted,
        } => {
            let level = ctx.tool_level(enchantment);
            let chance = if level > 0 {
                enchanted.f32(ctx, level)
            } else {
                *unenchanted
            };
            ctx.rng.next_f32() < chance
        }
        LootCondition::KilledByPlayer => ctx.killed_by_player,
        LootCondition::Inverted(term) => !loot_condition_holds(term, ctx),
        LootCondition::AnyOf(terms) => terms.iter().any(|t| loot_condition_holds(t, ctx)),
        LootCondition::AllOf(terms) => terms.iter().all(|t| loot_condition_holds(t, ctx)),
        LootCondition::MatchTool { items, enchantments } => {
            loot_match_tool(items, enchantments, ctx)
        }
        LootCondition::Unsupported => false,
    }
}

#[cfg(test)]
fn loot_conditions_pass(conditions: &[LootCondition], ctx: &mut LootEvalContext) -> bool {
    conditions.iter().all(|c| loot_condition_holds(c, ctx))
}

/// A weighted candidate emitted by `loot_expand_entry` (`esg` LootPoolEntry).
/// `member` is set only for `expand: true` tag members — those emit their
/// item directly and skip the entry's functions (the `esm$1` quirk).
#[cfg(test)]
struct LootCandidate<'a> {
    node: &'a LootEntryNode,
    member: Option<String>,
}

/// `esh.expand`: conditions first, then emit candidates through the consumer.
/// Returns whether the container expanded (what alternatives/sequence read).
#[cfg(test)]
fn loot_expand_entry<'a>(
    node: &'a LootEntryNode,
    ctx: &mut LootEvalContext,
    out: &mut Vec<LootCandidate<'a>>,
) -> bool {
    if !loot_conditions_pass(&node.conditions, ctx) {
        return false;
    }
    match &node.kind {
        LootEntryKind::Empty
        | LootEntryKind::Item
        | LootEntryKind::Table
        | LootEntryKind::Tag { expand: false } => {
            out.push(LootCandidate {
                node,
                member: None,
            });
            true
        }
        LootEntryKind::Tag { expand: true } => {
            for member in loot_item_tag_members(&node.name) {
                out.push(LootCandidate {
                    node,
                    member: Some(member),
                });
            }
            true
        }
        LootEntryKind::Alternatives => node
            .children
            .iter()
            .any(|c| loot_expand_entry(c, ctx, out)),
        LootEntryKind::Group => {
            for c in &node.children {
                loot_expand_entry(c, ctx, out);
            }
            true
        }
        LootEntryKind::Sequence => node
            .children
            .iter()
            .all(|c| loot_expand_entry(c, ctx, out)),
    }
}

/// `esj$c.a(F)`: effective weight `max(0, floor(weight + quality * luck))`.
#[cfg(test)]
fn loot_eff_weight(node: &LootEntryNode, luck: f32) -> i32 {
    (node.weight as f32 + node.quality as f32 * luck)
        .floor()
        .max(0.0) as i32
}

/// `furnace_smelt`: the first smelting recipe whose ingredient matches.
#[cfg(test)]
fn loot_smelt_result(item: &str) -> Option<String> {
    let item_id = name_to_item(dp_bare_id(item))?;
    smelt_out(item_id).and_then(|(output, _)| item_to_name(output)).map(dp_norm_id)
}

#[cfg(test)]
fn loot_apply_func_nodes(drop: &mut LootDrop, nodes: &[LootFuncNode], ctx: &mut LootEvalContext) {
    for node in nodes {
        if loot_conditions_pass(&node.conditions, ctx) {
            loot_apply_function(drop, &node.func, ctx);
        }
    }
}

#[cfg(test)]
fn loot_apply_function(drop: &mut LootDrop, func: &LootFunction, ctx: &mut LootEvalContext) {
    match func {
        LootFunction::SetCount { provider, add } => {
            let v = provider.i32(ctx, 0);
            drop.count = if *add { drop.count + v } else { v };
        }
        LootFunction::ApplyBonus { enchantment, formula } => {
            let level = ctx.tool_level(enchantment).clamp(0, 1 << 20);
            drop.count = match formula {
                ApplyBonusFormula::OreDrops => {
                    // Draws even at level 0 (vanilla calls nextInt unconditionally).
                    let roll = ctx.rng.next_bound(level + 2) - 1;
                    drop.count * (roll.max(0) + 1)
                }
                ApplyBonusFormula::UniformBonusCount { bonus_multiplier } => {
                    drop.count + ctx.rng.next_bound(level * bonus_multiplier + 1)
                }
                ApplyBonusFormula::BinomialWithBonusCount { extra, probability } => {
                    let mut count = drop.count;
                    for _ in 0..(level + extra).max(0) {
                        if ctx.rng.next_f32() < *probability {
                            count += 1;
                        }
                    }
                    count
                }
            };
        }
        LootFunction::ExplosionDecay => {
            if let Some(radius) = ctx.explosion_radius {
                let p = 1.0 / radius.max(1.0e-6);
                let mut keep = 0;
                for _ in 0..drop.count.max(0) {
                    if ctx.rng.next_f32() <= p {
                        keep += 1;
                    }
                }
                drop.count = keep;
            }
        }
        LootFunction::FurnaceSmelt => {
            if let Some(item) = loot_smelt_result(&drop.item) {
                drop.item = item;
            }
        }
        LootFunction::LimitCount { min, max } => {
            let lo = min
                .as_ref()
                .map(|p| p.i32(ctx, 0))
                .unwrap_or(i32::MIN);
            let hi = max
                .as_ref()
                .map(|p| p.i32(ctx, 0))
                .unwrap_or(i32::MAX);
            drop.count = drop.count.clamp(lo, hi);
        }
        LootFunction::SetDamage { provider, add } => {
            let Some(id) = name_to_item(&drop.item) else {
                return;
            };
            let Some(max_damage) = tool_max_damage(id).or_else(|| armor_max_damage(id))
            else {
                return;
            };
            if max_damage <= 0 {
                return;
            }
            let base = if *add {
                1.0 - drop.damage as f32 / max_damage as f32
            } else {
                0.0
            };
            let requested = provider.f32(ctx, 0) + base;
            drop.damage = ((1.0 - requested.clamp(0.0, 1.0)) * max_damage as f32).floor() as i32;
        }
        LootFunction::Sequence(children) => loot_apply_func_nodes(drop, children, ctx),
        LootFunction::Unsupported => {}
    }
}

/// `esj$1`: one emitted stack — the entry's composed functions run on it and a
/// non-positive count drops it. Shared by every candidate source below.
#[cfg(test)]
fn loot_emit(
    mut drop: LootDrop,
    node: &LootEntryNode,
    ctx: &mut LootEvalContext,
    out: &mut Vec<LootDrop>,
) {
    loot_apply_func_nodes(&mut drop, &node.functions, ctx);
    if drop.count > 0 {
        out.push(drop);
    }
}

/// `esj$c.a(F)`: the picked candidate emits stacks through the entry's composed
/// functions (except expanded tag members, which skip them).
#[cfg(test)]
fn loot_candidate_generate(
    candidate: &LootCandidate,
    ctx: &mut LootEvalContext,
    out: &mut Vec<LootDrop>,
) {
    if let Some(member) = &candidate.member {
        out.push(LootDrop {
            item: member.clone(),
            count: 1,
            damage: 0,
        });
        return;
    }
    let node = candidate.node;
    let stack = |item: String| LootDrop {
        item,
        count: 1,
        damage: 0,
    };
    match &node.kind {
        LootEntryKind::Item => loot_emit(stack(dp_norm_id(&node.name)), node, ctx, out),
        LootEntryKind::Tag { expand: false } => {
            for member in loot_item_tag_members(&node.name) {
                loot_emit(stack(member), node, ctx, out);
            }
        }
        LootEntryKind::Table => {
            for drop in loot_table_cross_check::evaluate_loot_table(&node.name, ctx) {
                loot_emit(drop, node, ctx, out);
            }
        }
        _ => {}
    }
}

/// `erv.b` — ONE roll: expand every entry (conditions evaluated now), keep
/// positive-weight candidates, weighted pick.
#[cfg(test)]
fn loot_pool_roll<'a>(pool: &'a LootPoolDef, ctx: &mut LootEvalContext, out: &mut Vec<LootDrop>) {
    let mut candidates: Vec<LootCandidate<'a>> = Vec::new();
    for entry in &pool.entries {
        loot_expand_entry(entry, ctx, &mut candidates);
    }
    candidates.retain(|c| loot_eff_weight(c.node, ctx.luck) > 0);
    if candidates.is_empty() {
        return;
    }
    if candidates.len() == 1 {
        loot_candidate_generate(&candidates[0], ctx, out);
        return;
    }
    let total: i32 = candidates
        .iter()
        .map(|c| loot_eff_weight(c.node, ctx.luck))
        .sum();
    let mut pick = ctx.rng.next_bound(total);
    for candidate in &candidates {
        pick -= loot_eff_weight(candidate.node, ctx.luck);
        if pick < 0 {
            loot_candidate_generate(candidate, ctx, out);
            return;
        }
    }
}

#[cfg(test)]
fn loot_eval_table_def(def: &LootTableDef, ctx: &mut LootEvalContext) -> Vec<LootDrop> {
    let mut out = Vec::new();
    for pool in &def.pools {
        // `erv.a`: pool conditions gate the whole pool, then
        // `rolls + floor(bonus_rolls * luck)` independent rolls.
        if !loot_conditions_pass(&pool.conditions, ctx) {
            continue;
        }
        let rolls = pool.rolls.i32(ctx, 0)
            + (pool.bonus_rolls.f32(ctx, 0) * ctx.luck).floor() as i32;
        let mut produced = Vec::new();
        for _ in 0..rolls.max(0) {
            loot_pool_roll(pool, ctx, &mut produced);
        }
        for mut drop in produced {
            loot_apply_func_nodes(&mut drop, &pool.functions, ctx);
            if drop.count > 0 {
                out.push(drop);
            }
        }
    }
    for drop in out.iter_mut() {
        loot_apply_func_nodes(drop, &def.functions, ctx);
    }
    out.retain(|d| d.count > 0);
    out
}

/// The `loot_table` cross-check: a second, dependency-free evaluator the
/// fixtures run beside `chest_loot` to pin the same drops. Test-only.
#[cfg(test)]
mod loot_table_cross_check {
    use super::*;

    /// The nesting/cycle guard for `minecraft:loot_table` entries: the context's
    /// visited set mirrors vanilla's "Detected infinite loop" skip, and the depth
    /// cap stops non-cyclic runaway nesting.
    pub(super) const LOOT_EVAL_MAX_DEPTH: usize = 64;

    /// Evaluate the loot table `id` (a datapack `loot_table` JSON looked up via
    /// `loot_table_json`; a bare path reads as `minecraft:`). Unknown tables and
    /// cyclic references evaluate to nothing — never panics.
    pub(super) fn evaluate_loot_table(id: &str, ctx: &mut LootEvalContext) -> Vec<LootDrop> {
        let id = dp_norm_id(id);
        if ctx.depth >= LOOT_EVAL_MAX_DEPTH || !ctx.visiting.insert(id.clone()) {
            return Vec::new();
        }
        ctx.depth += 1;
        let out = loot_table_json(&id)
            .and_then(|body| jparse(body.as_bytes()))
            .map(|j| loot_eval_table_def(&loot_table_def(&j), ctx))
            .unwrap_or_default();
        ctx.depth -= 1;
        ctx.visiting.remove(&id);
        out
    }

    /// Evaluate a loot-table JSON body directly (same pipeline as
    /// `evaluate_loot_table`, but the table need not come from a datapack).
    pub(super) fn evaluate_loot_table_json(json_str: &str, ctx: &mut LootEvalContext) -> Vec<LootDrop> {
        jparse(json_str.as_bytes())
            .map(|j| loot_eval_table_def(&loot_table_def(&j), ctx))
            .unwrap_or_default()
    }
}

// ---------------------------------------------------------------------------
// Lane P5g / issue #198 — data-driven dynamic registries.
//
// Scans `data/<ns>/<registry>/*.json` for the ten 1.21.1 datapack registries
// (enchantment, damage_type, chat_type, wolf_variant, painting_variant,
// banner_pattern, jukebox_song, trim_material, trim_pattern, instrument).
// BTreeMap storage gives the deterministic `ns:path` ordering a configuration
// `0x07` RegistryData sync needs, and later packs override earlier ones like
// every other datapack map here.
// ---------------------------------------------------------------------------

/// `data/<ns>/<dir>` → the registry name, accepting both singular and the
/// pre-1.21 plural spellings datapacks carry.
fn dyn_registry_kind(dir: &str) -> Option<&'static str> {
    Some(match dir {
        "enchantment" | "enchantments" => "enchantment",
        "damage_type" | "damage_types" => "damage_type",
        "chat_type" | "chat_types" => "chat_type",
        "wolf_variant" | "wolf_variants" => "wolf_variant",
        "painting_variant" | "painting_variants" => "painting_variant",
        "banner_pattern" | "banner_patterns" => "banner_pattern",
        "jukebox_song" | "jukebox_songs" => "jukebox_song",
        "trim_material" | "trim_materials" => "trim_material",
        "trim_pattern" | "trim_patterns" => "trim_pattern",
        "instrument" | "instruments" => "instrument",
        _ => return None,
    })
}

/// `data/<ns>/<registry>/<path>.json` → (`registry`, `ns:path`) for a file the
/// dynamic-registry reader owns; `None` for anything else (fail closed).
fn dyn_entry_id(path: &str) -> Option<(&'static str, String)> {
    let (ns, rest) = path.strip_prefix("data/")?.split_once('/')?;
    let (dir, rel) = rest.split_once('/')?;
    let rel = rel.strip_suffix(".json")?;
    if rel.is_empty() {
        return None;
    }
    Some((dyn_registry_kind(dir)?, format!("{ns}:{rel}")))
}

/// A text component: `{text}` / `{translate}` object or a bare string.
#[cfg(test)]
fn dyn_jtext(j: &J, key: &str) -> String {
    match j.get(key) {
        Some(d @ J::Obj(_)) => {
            d.get("text")
                .or_else(|| d.get("translate"))
                .map_or_else(String::new, |v| v.str().to_owned())
        }
        Some(v) => v.str().to_owned(),
        None => String::new(),
    }
}

/// A field that is a bare string or a list of strings (objects contribute
/// their `id`, the tag-entry `required:false` form datapacks reuse here).
fn dyn_jstr_list(j: &J, key: &str) -> Vec<String> {
    match j.get(key) {
        Some(J::Str(s)) => vec![s.clone()],
        Some(J::Arr(a)) => a
            .iter()
            .map(|v| match v {
                J::Obj(_) => dpj_str(v, "id"),
                other => other.str().to_owned(),
            })
            .filter(|s| !s.is_empty())
            .collect(),
        _ => Vec::new(),
    }
}

/// A `chat_type` decoration object (`{translation_key, parameters}`).
#[derive(Clone, Debug)]
struct ChatDecoration {
    translation_key: String,
    parameters: Vec<String>,
}

#[derive(Clone, Debug)]
struct DatapackEnchantment {
    raw: String,
    #[cfg(test)]
    description: String,
    supported_items: Vec<String>,
    primary_items: Option<Vec<String>>,
    exclusive_set: Vec<String>,
    weight: i64,
    max_level: i64,
    min_cost: (i32, i32),
    max_cost: (i32, i32),
    anvil_cost: i64,
    slots: Vec<String>,
}

#[derive(Clone, Debug)]
struct DatapackDamageType {
    raw: String,
    message_id: String,
    exhaustion: f64,
    scaling: String,
    effects: Option<String>,
}

/// Vanilla `DamageType.DamageScaling` — the three registry spellings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DamageScaling {
    Never,
    WhenCausedByLivingNonPlayer,
    Always,
}

impl DamageScaling {
    /// The `scaling` field. Vanilla's codec rejects anything else, so an
    /// unknown spelling keeps the documented default instead of guessing.
    fn parse(value: &str) -> Self {
        match value {
            "never" => Self::Never,
            "always" => Self::Always,
            _ => Self::WhenCausedByLivingNonPlayer,
        }
    }

    /// `DamageSource.scalesWithDifficulty`: `never` and `always` ignore the
    /// cause, the middle spelling needs a living non-player cause.
    pub(crate) fn scales_with_difficulty(self, caused_by_living_non_player: bool) -> bool {
        match self {
            Self::Never => false,
            Self::WhenCausedByLivingNonPlayer => caused_by_living_non_player,
            Self::Always => true,
        }
    }
}

/// The runtime view of one loaded `damage_type` registry entry. `/damage`
/// reads difficulty scaling, food exhaustion, the hurt-sound family and the
/// `death.attack.*` message key from the same parsed entry instead of a second
/// hand-maintained table.
#[derive(Clone, Debug)]
pub(crate) struct DamageTypeProfile {
    pub(crate) scaling: DamageScaling,
    pub(crate) exhaustion: f64,
    /// `DamageEffects` member (`burning`, `drowning`, `freezing`, `poking`,
    /// `thorns`); absent means the plain `hurt` family.
    pub(crate) effects: Option<String>,
    /// Vanilla `message_id`, the `death.attack.<id>` translation key suffix.
    pub(crate) message_id: String,
}

/// The loot/enchanting view of one loaded `enchantment` entry. `HolderSet`
/// members stay unexpanded so the consumer chooses the registry tag category.
#[derive(Clone, Debug)]
pub(crate) struct EnchantmentFacts {
    pub weight: i32,
    pub max_level: i32,
    pub min_cost: (i32, i32),
    pub max_cost: (i32, i32),
    pub supported_items: Vec<String>,
    pub primary_items: Option<Vec<String>>,
    pub exclusive_set: Vec<String>,
}

/// One loaded `enchantment` entry (`ns:path` or a bare path, `minecraft:`
/// implied). `None` when no enabled pack defines it.
fn expand_datapack_holders(category: &str, members: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for member in members {
        if let Some(tag) = member.strip_prefix('#') {
            out.extend(datapack_tag_members(category, &dp_norm_id(tag)));
        } else {
            out.push(dp_norm_id(member));
        }
    }
    out
}

pub(crate) fn datapack_enchantment_facts(id: &str) -> Option<EnchantmentFacts> {
    let entry = {
        let registry = dynamic_registries().lock().unwrap_or_else(|e| e.into_inner());
        registry.enchantment.get(&dp_norm_id(id)).cloned()?
    };
    Some(EnchantmentFacts {
        weight: i32::try_from(entry.weight).unwrap_or(i32::MAX),
        max_level: i32::try_from(entry.max_level).unwrap_or(i32::MAX),
        min_cost: entry.min_cost,
        max_cost: entry.max_cost,
        supported_items: expand_datapack_holders("item", &entry.supported_items),
        primary_items: entry
            .primary_items
            .as_ref()
            .map(|members| expand_datapack_holders("item", members)),
        exclusive_set: expand_datapack_holders("enchantment", &entry.exclusive_set),
    })
}

/// Every loaded enchantment id in the registry map's iteration order. Vanilla
/// absent-`options` loot functions walk the jar registry holders; that order
/// needs a pinned registry-order artifact this tree does not extract yet, so
/// the loaded map's sorted ids are the deterministic substitute.
pub(crate) fn datapack_enchantment_ids() -> Vec<String> {
    let registry = dynamic_registries().lock().unwrap_or_else(|e| e.into_inner());
    registry.enchantment.keys().cloned().collect()
}

/// A loaded `damage_type` entry (`ns:path` or a bare path, `minecraft:`
/// implied). `None` when the registry has no such entry — a datapack-only id
/// before its pack is enabled, or a bare test tree.
pub(crate) fn datapack_damage_type(id: &str) -> Option<DamageTypeProfile> {
    let registry = dynamic_registries().lock().unwrap_or_else(|e| e.into_inner());
    let entry = registry.damage_type.get(&dp_norm_id(id))?;
    Some(DamageTypeProfile {
        scaling: DamageScaling::parse(&entry.scaling),
        exhaustion: entry.exhaustion,
        effects: entry.effects.clone(),
        message_id: entry.message_id.clone(),
    })
}

#[derive(Clone, Debug)]
struct DatapackChatType {
    raw: String,
    chat: Option<ChatDecoration>,
    narration: Option<ChatDecoration>,
}

#[derive(Clone, Debug)]
struct DatapackWolfVariant {
    raw: String,
    wild_texture: String,
    tame_texture: String,
    angry_texture: String,
    biomes: Vec<String>,
}

#[derive(Clone, Debug)]
struct DatapackPaintingVariant {
    raw: String,
    asset_id: String,
    width: i64,
    height: i64,
}

#[derive(Clone, Debug)]
struct DatapackBannerPattern {
    raw: String,
    asset_id: String,
    translation_key: String,
}

#[derive(Clone, Debug)]
struct DatapackJukeboxSong {
    raw: String,
    sound_event: String,
    #[cfg(test)]
    description: String,
    length_in_seconds: f64,
    comparator_output: i64,
}

/// `data/<ns>/trim_material/*.json` — vanilla `TrimMaterial` (`cwy`). The codec
/// requires `asset_name`, `ingredient`, `item_model_index` and `description`,
/// and defaults `override_armor_materials` to an empty map; only the facts a
/// consumer can act on are kept, plus the body for a byte-faithful sync.
#[derive(Clone, Debug)]
struct DatapackTrimMaterial {
    raw: String,
    asset_name: String,
    ingredient: String,
}

/// `data/<ns>/trim_pattern/*.json` — vanilla `TrimPattern` (`cxa`):
/// `asset_id`, `template_item`, `description`, `decal`.
#[derive(Clone, Debug)]
struct DatapackTrimPattern {
    raw: String,
    asset_id: String,
    template_item: String,
    /// No consumer exists yet; `#[cfg(test)]` so the codec floor test can pin
    /// that an explicit `false` is preserved rather than dropped.
    #[cfg(test)]
    decal: bool,
}

/// `data/<ns>/instrument/*.json` — vanilla `Instrument` (`cui`): `sound_event`,
/// `use_duration`, `range`. Vanilla registers the goat horns in code, so these
/// files only appear when a pack adds or overrides one.
#[derive(Clone, Debug)]
struct DatapackInstrument {
    raw: String,
    sound_event: String,
    use_duration: f64,
    range: f64,
}

/// The ten data-driven registries, each keyed `ns:path` in sorted order.
#[derive(Default)]
struct DynamicDataRegistries {
    enchantment: std::collections::BTreeMap<String, DatapackEnchantment>,
    damage_type: std::collections::BTreeMap<String, DatapackDamageType>,
    chat_type: std::collections::BTreeMap<String, DatapackChatType>,
    wolf_variant: std::collections::BTreeMap<String, DatapackWolfVariant>,
    painting_variant: std::collections::BTreeMap<String, DatapackPaintingVariant>,
    banner_pattern: std::collections::BTreeMap<String, DatapackBannerPattern>,
    jukebox_song: std::collections::BTreeMap<String, DatapackJukeboxSong>,
    trim_material: std::collections::BTreeMap<String, DatapackTrimMaterial>,
    trim_pattern: std::collections::BTreeMap<String, DatapackTrimPattern>,
    instrument: std::collections::BTreeMap<String, DatapackInstrument>,
}

impl DynamicDataRegistries {
    /// Parse one `data/<ns>/<registry>/<path>.json` body into the right map.
    /// Files outside a known registry or that do not parse as objects are
    /// dropped (fail closed), like the tag/recipe readers.
    fn read_entry(&mut self, path: &str, body: &str) {
        let Some((kind, id)) = dyn_entry_id(path) else {
            return;
        };
        let Some(j) = jparse(body.as_bytes()) else {
            return;
        };
        match kind {
            "enchantment" => {
                self.enchantment.insert(id, dyn_enchantment(body, &j));
            }
            "damage_type" => {
                let entry = dyn_damage_type(body, &j);
                if dyn_damage_type_usable(&entry) {
                    self.damage_type.insert(id, entry);
                }
            }
            "chat_type" => {
                let entry = dyn_chat_type(body, &j);
                if dyn_chat_type_usable(&entry) {
                    self.chat_type.insert(id, entry);
                }
            }
            "wolf_variant" => {
                let entry = dyn_wolf_variant(body, &j);
                if dyn_wolf_variant_usable(&entry) {
                    self.wolf_variant.insert(id, entry);
                }
            }
            "painting_variant" => {
                let entry = dyn_painting_variant(body, &j);
                if dyn_painting_variant_usable(&entry) {
                    self.painting_variant.insert(id, entry);
                }
            }
            "banner_pattern" => {
                self.banner_pattern.insert(id, dyn_banner_pattern(body, &j));
            }
            "jukebox_song" => {
                let entry = dyn_jukebox_song(body, &j);
                if dyn_jukebox_song_usable(&entry, &j) {
                    self.jukebox_song.insert(id, entry);
                }
            }
            "trim_material" => {
                let entry = dyn_trim_material(body, &j);
                if dyn_trim_material_usable(&entry) {
                    self.trim_material.insert(id, entry);
                }
            }
            "trim_pattern" => {
                let entry = dyn_trim_pattern(body, &j);
                if dyn_trim_pattern_usable(&entry) {
                    self.trim_pattern.insert(id, entry);
                }
            }
            "instrument" => {
                let entry = dyn_instrument(body, &j);
                if dyn_instrument_usable(&entry) {
                    self.instrument.insert(id, entry);
                }
            }
            _ => {}
        }
    }

    /// Fold one pack's `(pack-relative path, body)` entries into the maps with
    /// its `pack.mcmeta` rules applied: `filter.block` hides an entry so no
    /// lower layer answers for it, and applicable `overlays` directories sit
    /// above the pack's own `data/` tree, last declared first — vanilla
    /// `MultiPackResourceManager` + `CompositePackResources` order.
    ///
    /// The caller must pass the whole pack at once: layer precedence is only
    /// expressible across an entry list, and reading entries one at a time is
    /// how an overlay override would silently lose to the primary file.
    pub(crate) fn read_pack_entries(
        &mut self,
        mcmeta: Option<&str>,
        entries: &[(String, String)],
    ) {
        let rules = PackResourceRules::for_data_pack(mcmeta, DATAPACK_TARGET_PACK_FORMAT);
        // Primary first, then overlays in declaration order: a later insert
        // overrides, so an overlay beats the pack's own file and the last
        // declared overlay beats the earlier ones — `reverse(overlays) + primary`.
        let layers = std::iter::once(String::new()).chain(rules.overlays().iter().cloned());
        for layer in layers {
            let prefix = (!layer.is_empty()).then(|| format!("{layer}/"));
            for (path, body) in entries {
                let rel = match &prefix {
                    Some(prefix) => match path.strip_prefix(prefix.as_str()) {
                        Some(rel) => rel,
                        None => continue,
                    },
                    None => path.as_str(),
                };
                if !rel.starts_with("data/") || rules.hides_data_path(rel) {
                    continue;
                }
                self.read_entry(rel, body);
            }
        }
    }
}

/// The per-registry field readers. Every one keeps the file body verbatim in
/// `raw` so a later RegistryData-sync lane can emit byte-faithful entries
/// instead of reserializing typed fields. Missing fields keep the same
/// zero/empty defaults the inline reader used.
fn dyn_enchantment(body: &str, j: &J) -> DatapackEnchantment {
    let level_cost = |key: &str| {
        j.get(key).map_or((0, 0), |cost| {
            (dpj_i32(cost, "base"), dpj_i32(cost, "per_level_above_first"))
        })
    };
    DatapackEnchantment {
        raw: body.to_owned(),
        #[cfg(test)]
        description: dyn_jtext(j, "description"),
        supported_items: dyn_jstr_list(j, "supported_items"),
        primary_items: j
            .get("primary_items")
            .map(|_| dyn_jstr_list(j, "primary_items")),
        exclusive_set: dyn_jstr_list(j, "exclusive_set"),
        weight: dpj_i64(j, "weight"),
        max_level: dpj_i64(j, "max_level"),
        min_cost: level_cost("min_cost"),
        max_cost: level_cost("max_cost"),
        anvil_cost: dpj_i64(j, "anvil_cost"),
        slots: dyn_jstr_list(j, "slots"),
    }
}

fn dyn_damage_type(body: &str, j: &J) -> DatapackDamageType {
    DatapackDamageType {
        raw: body.to_owned(),
        message_id: dpj_str(j, "message_id"),
        exhaustion: dpj_f64(j, "exhaustion"),
        scaling: dpj_str_or(j, "scaling", "when_caused_by_living_non_player"),
        effects: j.get("effects").map(|v| v.str().to_owned()),
    }
}

/// Codec floor for a `damage_type` entry, mirroring the enum/string fields
/// the vanilla `DamageType` codec requires: `message_id` and `exhaustion`
/// are mandatory, `scaling` only accepts the three `DamageScaling` values,
/// and `effects` — when present — must be a `DamageEffects` member. Entries
/// the codec would reject are dropped here like the other fail-closed
/// readers.
fn dyn_damage_type_usable(entry: &DatapackDamageType) -> bool {
    const SCALING: &[&str] = &["never", "always", "when_caused_by_living_non_player"];
    const EFFECTS: &[&str] = &["hurt", "thorns", "drowning", "burning", "poking", "freezing"];
    !entry.message_id.is_empty()
        && entry.exhaustion.is_finite()
        && SCALING.contains(&entry.scaling.as_str())
        && entry
            .effects
            .as_deref()
            .is_none_or(|effect| EFFECTS.contains(&effect))
}

fn dyn_decoration(j: &J, key: &str) -> Option<ChatDecoration> {
    j.get(key).map(|d| ChatDecoration {
        translation_key: dpj_str(d, "translation_key"),
        parameters: dyn_jstr_list(d, "parameters"),
    })
}

/// Codec floor for `chat_type`: every decoration present must carry its
/// required `translation_key`, and parameter names stay nonempty.
fn dyn_chat_type_usable(entry: &DatapackChatType) -> bool {
    entry
        .chat
        .iter()
        .chain(entry.narration.iter())
        .all(|d| !d.translation_key.is_empty() && d.parameters.iter().all(|p| !p.is_empty()))
}

fn dyn_chat_type(body: &str, j: &J) -> DatapackChatType {
    DatapackChatType {
        raw: body.to_owned(),
        chat: dyn_decoration(j, "chat"),
        narration: dyn_decoration(j, "narration"),
    }
}

fn dyn_wolf_variant(body: &str, j: &J) -> DatapackWolfVariant {
    DatapackWolfVariant {
        raw: body.to_owned(),
        wild_texture: dpj_str(j, "wild_texture"),
        tame_texture: dpj_str(j, "tame_texture"),
        angry_texture: dpj_str(j, "angry_texture"),
        biomes: dyn_jstr_list(j, "biomes"),
    }
}

/// Codec floor for `wolf_variant`: the three texture ids are required
/// resource locations and every biome selector stays a nonempty id/tag.
fn dyn_wolf_variant_usable(entry: &DatapackWolfVariant) -> bool {
    !entry.wild_texture.is_empty()
        && !entry.tame_texture.is_empty()
        && !entry.angry_texture.is_empty()
        && entry.biomes.iter().all(|b| !b.is_empty())
}

fn dyn_painting_variant(body: &str, j: &J) -> DatapackPaintingVariant {
    DatapackPaintingVariant {
        raw: body.to_owned(),
        asset_id: dpj_str(j, "asset_id"),
        width: dpj_i64(j, "width"),
        height: dpj_i64(j, "height"),
    }
}

/// Codec floor for `painting_variant`: `asset_id` is a required resource
/// location and the canvas must have a positive extent to place at all.
fn dyn_painting_variant_usable(entry: &DatapackPaintingVariant) -> bool {
    !entry.asset_id.is_empty() && entry.width > 0 && entry.height > 0
}

fn dyn_banner_pattern(body: &str, j: &J) -> DatapackBannerPattern {
    DatapackBannerPattern {
        raw: body.to_owned(),
        asset_id: dpj_str(j, "asset_id"),
        translation_key: dpj_str(j, "translation_key"),
    }
}

fn dyn_jukebox_song(body: &str, j: &J) -> DatapackJukeboxSong {
    DatapackJukeboxSong {
        raw: body.to_owned(),
        sound_event: dpj_str(j, "sound_event"),
        #[cfg(test)]
        description: dyn_jtext(j, "description"),
        length_in_seconds: dpj_f64(j, "length_in_seconds"),
        comparator_output: dpj_i64(j, "comparator_output"),
    }
}

/// Codec floor for `jukebox_song`: `sound_event` is required and may be a
/// bare id or an inline sound-event object (only the string form lands in
/// the typed field), `length_in_seconds` must be positive, and
/// `comparator_output` is the codec's 0–15 redstone range.
fn dyn_jukebox_song_usable(entry: &DatapackJukeboxSong, j: &J) -> bool {
    let sound_ok = match j.get("sound_event") {
        Some(J::Str(_)) => !entry.sound_event.is_empty(),
        Some(J::Obj(_)) => true,
        _ => false,
    };
    sound_ok
        && entry.length_in_seconds.is_finite()
        && entry.length_in_seconds > 0.0
        && (0..=15).contains(&entry.comparator_output)
}

fn dyn_trim_material(body: &str, j: &J) -> DatapackTrimMaterial {
    DatapackTrimMaterial {
        raw: body.to_owned(),
        asset_name: dpj_str(j, "asset_name"),
        ingredient: dpj_str(j, "ingredient"),
    }
}

/// Codec floor for `trim_material`: `asset_name` and `ingredient` are the two
/// mandatory fields a consumer reads (the `ingredient` also has to be an
/// `Item` reference). `description` and `item_model_index` are carried in `raw`
/// for the sync; nothing here reserializes them.
fn dyn_trim_material_usable(entry: &DatapackTrimMaterial) -> bool {
    !entry.asset_name.is_empty() && !entry.ingredient.is_empty()
}

fn dyn_trim_pattern(body: &str, j: &J) -> DatapackTrimPattern {
    DatapackTrimPattern {
        raw: body.to_owned(),
        asset_id: dpj_str(j, "asset_id"),
        template_item: dpj_str(j, "template_item"),
        // `decal` has no consumer yet and a missing one is visually inert, so an
        // absent key reads as `false` instead of dropping the entry.
        #[cfg(test)]
        decal: dpj_i64(j, "decal") != 0,
    }
}

/// Codec floor for `trim_pattern`: `asset_id` and `template_item` are the
/// mandatory `fieldOf`s the codec names, and both must be non-empty ids.
fn dyn_trim_pattern_usable(entry: &DatapackTrimPattern) -> bool {
    !entry.asset_id.is_empty() && !entry.template_item.is_empty()
}

fn dyn_instrument(body: &str, j: &J) -> DatapackInstrument {
    // `Holder<SoundEvent>` decodes either as a bare id or as `{sound_id, range}`;
    // both name the same event, so the object form is reduced to its id.
    let sound_event = match j.get("sound_event") {
        Some(event) if matches!(event, J::Obj(_)) => dpj_str(event, "sound_id"),
        _ => dpj_str(j, "sound_event"),
    };
    DatapackInstrument {
        raw: body.to_owned(),
        sound_event,
        use_duration: dpj_f64(j, "use_duration"),
        range: dpj_f64(j, "range"),
    }
}

/// Codec floor for `instrument`: `sound_event` is the mandatory
/// `Holder<SoundEvent>` every consumer needs — a bare id string or the
/// `{sound_id, range}` object form — and both floats have to be finite.
fn dyn_instrument_usable(entry: &DatapackInstrument) -> bool {
    !entry.sound_event.is_empty()
        && entry.use_duration.is_finite()
        && entry.range.is_finite()
}

/// Scan `base` (the `datapacks/` directory) the same way `reload_datapacks`
/// does — alphabetical sources, disabled packs skipped, `.zip` packs through
/// the bounded ZIP reader — and merge every recognized registry entry,
/// later packs winning.
#[cfg(test)]
fn load_dynamic_registries(base: &std::path::Path) -> DynamicDataRegistries {
    let mut regs = DynamicDataRegistries::default();
    let disabled = disabled_datapacks().lock().unwrap_or_else(|e| e.into_inner()).clone();
    for (name, path, zip) in datapack_sources(base) {
        if disabled.contains(&name) {
            continue;
        }
        let entries = if zip {
            dyn_zip_entries(&path)
        } else {
            dyn_dir_entries(&path)
        };
        // The whole pack folds at once so its `overlays` and `filter.block`
        // apply (see `read_pack_entries`). A directory walk covers only
        // `data/`, so its metadata is read beside the walk; an archive carries
        // `pack.mcmeta` as a member.
        let mcmeta = if zip {
            entries
                .iter()
                .find(|(path, _)| path == "pack.mcmeta")
                .map(|(_, body)| body.clone())
        } else {
            std::fs::read_to_string(path.join("pack.mcmeta")).ok()
        };
        regs.read_pack_entries(mcmeta.as_deref(), &entries);
    }
    regs
}

/// One enabled `.zip` pack's `(path, body)` entries, bounded by
/// `ZIP_MAX_BYTES`. An unreadable or oversized archive contributes nothing.
#[cfg(test)]
fn dyn_zip_entries(path: &std::path::Path) -> Vec<(String, String)> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(ZIP_MAX_BYTES as u64 + 1).read_to_end(&mut bytes))
        .ok()
        .filter(|&len| len <= ZIP_MAX_BYTES)
        .and_then(|_| zip_datapack_entries(&bytes))
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(path, body)| {
            let body = std::str::from_utf8(&body).ok()?.to_owned();
            Some((path, body))
        })
        .collect()
}

/// One enabled directory pack's `(path, body)` entries under its `data/`
/// subtree, sorted so the merge order is path-deterministic.
#[cfg(test)]
fn dyn_dir_entries(pack: &std::path::Path) -> Vec<(String, String)> {
    let mut dirs = vec![pack.join("data")];
    let mut files = Vec::new();
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                dirs.push(path);
            } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "json") {
                files.push(path);
            }
        }
    }
    files.sort_unstable();
    files
        .into_iter()
        .filter_map(|file| {
            let path = file.strip_prefix(pack).ok()?.to_str()?;
            let body = std::fs::read_to_string(&file).ok()?;
            Some((path.replace('\\', "/"), body))
        })
        .collect()
}

/// Published dynamic-registry snapshot for later configuration-sync lanes,
/// refreshed from `datapacks/` on demand.
fn dynamic_registries() -> &'static Mutex<DynamicDataRegistries> {
    static R: OnceLock<Mutex<DynamicDataRegistries>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(DynamicDataRegistries::default()))
}

// ---------------------------------------------------------------------------
// Datapack worldgen biome table — the `worldgen/biome/*.json` entries enabled
// packs contribute, parsed down to the climate + effects a `0x07`
// RegistryData consumer or a biome-region overlay needs. Vanilla
// `minecraft:` ids stay out: the merged pack files already carry their
// overrides, and this table exists for the *custom* registrations.
//
// Gated on `any(test, feature = "mod-suite")`: the only production consumer is
// the live-mod bridge's boot report (`live_mod_datapack_custom_biomes`,
// itself `#[cfg(feature = "mod-suite")]`), and the default 0x07 path reads the
// pack files through `build_registry_data_payloads` instead of this table. The
// fixture suite pins the parse, so the gate keeps the table compiled where it
// is exercised and out of a default build that cannot reach it.
// ---------------------------------------------------------------------------

/// Climate + visual-effects view of one pack-provided `worldgen/biome` entry.
/// The canonical `namespace:path` id is the map key that carries this value, so
/// it is not duplicated as a field.
#[cfg(any(test, feature = "mod-suite"))]
#[derive(Clone, Debug)]
pub struct DatapackCustomBiome {
    /// The winning file body verbatim — a `0x07` sync emits pack bytes, not a
    /// reserialization.
    pub raw: String,
    pub temperature: f64,
    pub downfall: f64,
    /// `none` | `rain` | `snow` (`""` when the file omits it).
    pub precipitation: String,
    /// `none` | `frozen`.
    pub temperature_modifier: String,
    pub has_precipitation: bool,
    pub sky_color: Option<u32>,
    pub fog_color: Option<u32>,
    pub water_color: Option<u32>,
    pub water_fog_color: Option<u32>,
    pub grass_color: Option<u32>,
    pub foliage_color: Option<u32>,
    /// `none` | `dark_forest` | `swamp`.
    pub grass_color_modifier: String,
}

/// Every custom-namespace `worldgen/biome` entry the enabled datapacks
/// contribute, keyed by canonical `ns:path` id in deterministic order. Later
/// packs override earlier ones (the same low→high merge `reload_datapacks`
/// applies); the extracted `vanilla` pack and disabled packs are skipped —
/// vanilla biome ids are not "custom" and already ride the `0x07` merge.
///
/// This is the parsed table a configuration-sync lane publishes inside `0x07`
/// RegistryData and the region overlay validates override targets against.
#[cfg(any(test, feature = "mod-suite"))]
pub(crate) fn datapack_custom_biomes() -> std::collections::BTreeMap<String, DatapackCustomBiome> {
    fn dpj_color(j: &J, key: &str) -> Option<u32> {
        match j.get(key) {
            Some(J::Num(n)) if n.is_finite() && *n >= 0.0 && *n <= u32::MAX as f64 => {
                Some(*n as u32)
            }
            Some(J::Str(s)) => u32::from_str_radix(s.trim_start_matches('#'), 16).ok(),
            _ => None,
        }
    }

    fn datapack_biome_path_id(path: &str) -> Option<String> {
        let (ns, rest) = path.strip_prefix("data/")?.split_once('/')?;
        let rel = rest
            .strip_prefix("worldgen/biome/")?
            .strip_suffix(".json")?;
        if ns.is_empty() || rel.is_empty() {
            return None;
        }
        Some(format!("{ns}:{rel}"))
    }

    fn datapack_biome_parse(body: &str) -> Option<DatapackCustomBiome> {
        let j = jparse(body.as_bytes())?;
        if !matches!(j, J::Obj(_)) {
            return None;
        }
        let effects = j.get("effects");
        let color = |key: &str| effects.and_then(|e| dpj_color(e, key));
        Some(DatapackCustomBiome {
            raw: body.to_owned(),
            temperature: dpj_f64(&j, "temperature"),
            downfall: dpj_f64(&j, "downfall"),
            precipitation: dpj_str(&j, "precipitation"),
            temperature_modifier: dpj_str(&j, "temperature_modifier"),
            has_precipitation: match j.get("has_precipitation") {
                Some(J::Num(n)) => *n != 0.0,
                Some(J::Str(s)) => s == "true",
                _ => false,
            },
            sky_color: color("sky_color"),
            fog_color: color("fog_color"),
            water_color: color("water_color"),
            water_fog_color: color("water_fog_color"),
            grass_color: color("grass_color"),
            foliage_color: color("foliage_color"),
            grass_color_modifier: effects
                .map_or_else(String::new, |e| dpj_str(e, "grass_color_modifier")),
        })
    }

    fn datapack_biome_entries(pack: &std::path::Path, zip: bool) -> Vec<(String, String)> {
        if zip {
            let Ok(raw) = std::fs::read(pack) else {
                return Vec::new();
            };
            return zip_datapack_entries(&raw)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|(path, body)| {
                    let body = std::str::from_utf8(&body).ok()?.to_owned();
                    Some((path, body))
                })
                .filter(|(path, _)| datapack_biome_path_id(path).is_some())
                .collect();
        }
        let mut files = Vec::new();
        let data = pack.join("data");
        let Ok(namespaces) = std::fs::read_dir(&data) else {
            return Vec::new();
        };
        for namespace in namespaces.flatten() {
            let biome_dir = namespace.path().join("worldgen/biome");
            let mut stack = vec![biome_dir];
            while let Some(dir) = stack.pop() {
                let Ok(entries) = std::fs::read_dir(&dir) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let path = entry.path();
                    let Ok(kind) = entry.file_type() else {
                        continue;
                    };
                    if kind.is_dir() {
                        stack.push(path);
                    } else if kind.is_file()
                        && path.extension().is_some_and(|ext| ext == "json")
                    {
                        files.push(path);
                    }
                }
            }
        }
        files.sort_unstable();
        files
            .into_iter()
            .filter_map(|file| {
                let rel = file.strip_prefix(pack).ok()?.to_str()?.replace('\\', "/");
                let body = std::fs::read_to_string(&file).ok()?;
                Some((rel, body))
            })
            .collect()
    }

    let mut out = std::collections::BTreeMap::new();
    let base = std::path::Path::new(DATAPACK_DIRECTORY);
    let disabled = disabled_datapacks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let mut sources = datapack_sources(base);
    // Same rank `reload_datapacks` applies: explicit enabled-pack order first,
    // unranked packs last in name order (`vanilla` is skipped below either way).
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
            (rank.get(name.as_str()).copied().unwrap_or(usize::MAX), name.clone())
        });
    }
    for (name, path, zip) in sources {
        if name == "vanilla" || disabled.contains(&name) {
            continue;
        }
        for (path, body) in datapack_biome_entries(&path, zip) {
            let Some(id) = datapack_biome_path_id(&path) else {
                continue;
            };
            // Vanilla `minecraft:` biome ids are not custom registrations; a
            // pack's override of one already wins inside the merged files.
            let vanilla_id = id
                .strip_prefix("minecraft:")
                .is_some_and(|p| worldgen::BIOME64.contains(&p));
            if vanilla_id {
                continue;
            }
            if let Some(biome) = datapack_biome_parse(&body) {
                out.insert(id, biome);
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Unified Datapack Worldgen Registries (Vanilla 1.21.1):
// Covers all 16 worldgen & dimension datapack directories with full
// `pack.mcmeta` `overlays` (format 48) + `filter.block` hiding + explicit
// pack-order merge + fail-closed codec-floor structural validation.
// ---------------------------------------------------------------------------

/// Canonical Minecraft 1.21.1 datapack worldgen & dimension registries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum WorldgenRegistryKind {
    Biome,
    Noise,
    DensityFunction,
    NoiseSettings,
    ConfiguredFeature,
    PlacedFeature,
    ConfiguredCarver,
    Structure,
    StructureSet,
    TemplatePool,
    ProcessorList,
    WorldPreset,
    FlatLevelGeneratorPreset,
    MultiNoiseBiomeSourceParameterList,
    DimensionType,
    Dimension,
}

impl WorldgenRegistryKind {
    pub(crate) const ALL: [Self; 16] = [
        Self::Biome,
        Self::Noise,
        Self::DensityFunction,
        Self::NoiseSettings,
        Self::ConfiguredFeature,
        Self::PlacedFeature,
        Self::ConfiguredCarver,
        Self::Structure,
        Self::StructureSet,
        Self::TemplatePool,
        Self::ProcessorList,
        Self::WorldPreset,
        Self::FlatLevelGeneratorPreset,
        Self::MultiNoiseBiomeSourceParameterList,
        Self::DimensionType,
        Self::Dimension,
    ];

    /// Canonical pack-relative directory under `data/<ns>/`.
    pub(crate) fn dir_name(self) -> &'static str {
        match self {
            Self::Biome => "worldgen/biome",
            Self::Noise => "worldgen/noise",
            Self::DensityFunction => "worldgen/density_function",
            Self::NoiseSettings => "worldgen/noise_settings",
            Self::ConfiguredFeature => "worldgen/configured_feature",
            Self::PlacedFeature => "worldgen/placed_feature",
            Self::ConfiguredCarver => "worldgen/configured_carver",
            Self::Structure => "worldgen/structure",
            Self::StructureSet => "worldgen/structure_set",
            Self::TemplatePool => "worldgen/template_pool",
            Self::ProcessorList => "worldgen/processor_list",
            Self::WorldPreset => "worldgen/world_preset",
            Self::FlatLevelGeneratorPreset => "worldgen/flat_level_generator_preset",
            Self::MultiNoiseBiomeSourceParameterList => {
                "worldgen/multi_noise_biome_source_parameter_list"
            }
            Self::DimensionType => "dimension_type",
            Self::Dimension => "dimension",
        }
    }

    fn parse_data_path(path: &str) -> Option<(Self, String)> {
        let (ns, rest) = path.strip_prefix("data/")?.split_once('/')?;
        let rel_no_ext = rest.strip_suffix(".json")?;
        if ns.is_empty() || rel_no_ext.is_empty() {
            return None;
        }
        let (kind, sub) = if let Some(after_wg) = rel_no_ext.strip_prefix("worldgen/") {
            let (dir, sub) = after_wg.split_once('/')?;
            let kind = match dir {
                "biome" => Self::Biome,
                "noise" => Self::Noise,
                "density_function" => Self::DensityFunction,
                "noise_settings" => Self::NoiseSettings,
                "configured_feature" | "feature" => Self::ConfiguredFeature,
                "placed_feature" => Self::PlacedFeature,
                "configured_carver" => Self::ConfiguredCarver,
                "structure" => Self::Structure,
                "structure_set" => Self::StructureSet,
                "template_pool" => Self::TemplatePool,
                "processor_list" => Self::ProcessorList,
                "world_preset" => Self::WorldPreset,
                "flat_level_generator_preset" => Self::FlatLevelGeneratorPreset,
                "multi_noise_biome_source_parameter_list" => {
                    Self::MultiNoiseBiomeSourceParameterList
                }
                _ => return None,
            };
            (kind, sub)
        } else if let Some(sub) = rel_no_ext.strip_prefix("dimension_type/") {
            (Self::DimensionType, sub)
        } else {
            (Self::Dimension, rel_no_ext.strip_prefix("dimension/")?)
        };
        if sub.is_empty() {
            return None;
        }
        Some((kind, format!("{ns}:{sub}")))
    }

    /// Fail-closed structural codec floor mirroring Vanilla 1.21.1 codecs.
    fn validate_json(self, j: &J) -> bool {
        match self {
            Self::Biome => {
                matches!(j, J::Obj(_))
                    && dpj_f64(j, "temperature").is_finite()
                    && dpj_f64(j, "downfall").is_finite()
                    && matches!(j.get("effects"), Some(J::Obj(_)))
            }
            Self::Noise => {
                matches!(j, J::Obj(_))
                    && matches!(j.get("firstOctave"), Some(J::Num(n)) if n.is_finite())
                    && matches!(
                        j.get("amplitudes"),
                        Some(J::Arr(a)) if !a.is_empty() && a.iter().all(|v| matches!(v, J::Num(n) if n.is_finite()))
                    )
            }
            Self::DensityFunction => match j {
                J::Num(n) => n.is_finite(),
                J::Str(s) => !s.is_empty(),
                J::Obj(_) => !dpj_str(j, "type").is_empty(),
                _ => false,
            },
            Self::NoiseSettings => {
                let noise_ok = j.get("noise").is_some_and(|n| {
                    matches!(n, J::Obj(_))
                        && dpj_i32(n, "height") > 0
                        && dpj_i32(n, "size_horizontal") > 0
                        && dpj_i32(n, "size_vertical") > 0
                });
                matches!(j, J::Obj(_))
                    && noise_ok
                    && matches!(j.get("default_block"), Some(J::Obj(_)))
                    && matches!(j.get("default_fluid"), Some(J::Obj(_)))
                    && matches!(j.get("noise_router"), Some(J::Obj(_)))
            }
            Self::ConfiguredFeature | Self::ConfiguredCarver => {
                matches!(j, J::Obj(_))
                    && !dpj_str(j, "type").is_empty()
                    && matches!(j.get("config"), Some(J::Obj(_)))
            }
            Self::PlacedFeature => {
                let feature_ok = matches!(
                    j.get("feature"),
                    Some(J::Str(s)) if !s.is_empty()
                ) || matches!(j.get("feature"), Some(J::Obj(_)));
                matches!(j, J::Obj(_)) && feature_ok && matches!(j.get("placement"), Some(J::Arr(_)))
            }
            Self::Structure => {
                let biomes_ok = matches!(j.get("biomes"), Some(J::Str(s)) if !s.is_empty())
                    || matches!(j.get("biomes"), Some(J::Arr(_)));
                matches!(j, J::Obj(_))
                    && !dpj_str(j, "type").is_empty()
                    && biomes_ok
                    && !dpj_str(j, "step").is_empty()
            }
            Self::StructureSet => {
                matches!(j, J::Obj(_))
                    && matches!(j.get("structures"), Some(J::Arr(a)) if !a.is_empty())
                    && matches!(j.get("placement"), Some(J::Obj(_)))
            }
            Self::TemplatePool => {
                matches!(j, J::Obj(_))
                    && !dpj_str(j, "fallback").is_empty()
                    && matches!(j.get("elements"), Some(J::Arr(_)))
            }
            Self::ProcessorList => {
                matches!(j, J::Arr(_))
                    || (matches!(j, J::Obj(_)) && matches!(j.get("processors"), Some(J::Arr(_))))
            }
            Self::WorldPreset => {
                matches!(j, J::Obj(_)) && matches!(j.get("dimensions"), Some(J::Obj(_)))
            }
            Self::FlatLevelGeneratorPreset => {
                matches!(j, J::Obj(_))
                    && !dpj_str(j, "display").is_empty()
                    && matches!(j.get("settings"), Some(J::Obj(_)))
            }
            Self::MultiNoiseBiomeSourceParameterList => {
                matches!(j, J::Obj(_)) && !dpj_str(j, "preset").is_empty()
            }
            Self::DimensionType => {
                let min_y = dpj_i32(j, "min_y");
                let height = dpj_i32(j, "height");
                let logical_height = dpj_i32(j, "logical_height");
                let scale = match j.get("coordinate_scale") {
                    Some(J::Num(n)) => *n,
                    _ => 1.0,
                };
                matches!(j, J::Obj(_))
                    && min_y % 16 == 0
                    && height > 0
                    && height % 16 == 0
                    && logical_height >= 0
                    && logical_height <= height
                    && scale.is_finite()
                    && scale > 0.0
            }
            Self::Dimension => {
                let dim_type_ok = matches!(j.get("type"), Some(J::Str(s)) if !s.is_empty())
                    || matches!(j.get("type"), Some(J::Obj(_)));
                let gen_ok = j
                    .get("generator")
                    .is_some_and(|g| matches!(g, J::Obj(_)) && !dpj_str(g, "type").is_empty());
                matches!(j, J::Obj(_)) && dim_type_ok && gen_ok
            }
        }
    }
}

/// One winning merged worldgen datapack entry (verbatim JSON + source pack).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DatapackWorldgenEntry {
    pub(crate) raw: String,
    pub(crate) source_pack: String,
}

/// Merged overlay-aware table of all 16 Minecraft 1.21.1 datapack worldgen &
/// dimension registries.
#[derive(Clone, Debug, Default)]
pub(crate) struct DatapackWorldgenRegistries {
    tables: std::collections::BTreeMap<
        WorldgenRegistryKind,
        std::collections::BTreeMap<String, DatapackWorldgenEntry>,
    >,
}

impl DatapackWorldgenRegistries {
    pub(crate) fn read_entry(&mut self, pack_name: &str, path: &str, body: &str) -> bool {
        let Some((kind, id)) = WorldgenRegistryKind::parse_data_path(path) else {
            return false;
        };
        let Some(j) = jparse(body.as_bytes()) else {
            return false;
        };
        if !kind.validate_json(&j) {
            return false;
        }
        self.tables.entry(kind).or_default().insert(
            id,
            DatapackWorldgenEntry {
                raw: body.to_owned(),
                source_pack: pack_name.to_owned(),
            },
        );
        true
    }

    /// Fold one pack's `(pack-relative path, body)` entries into the worldgen
    /// registries with `pack.mcmeta` `filter.block` (hiding lower layers too)
    /// and applicable `overlays` (declaration order over primary `data/`).
    pub(crate) fn read_pack_entries(
        &mut self,
        pack_name: &str,
        mcmeta: Option<&str>,
        entries: &[(String, String)],
    ) {
        let rules = PackResourceRules::for_data_pack(mcmeta, DATAPACK_TARGET_PACK_FORMAT);
        // Vanilla `MultiPackResourceManager`: a higher pack's `filter.block`
        // hides matching resources from all lower packs.
        for (&kind, map) in &mut self.tables {
            let dir = kind.dir_name();
            map.retain(|id, _| {
                let (ns, sub) = id.split_once(':').unwrap_or(("minecraft", id.as_str()));
                let canonical = format!("data/{ns}/{dir}/{sub}.json");
                !rules.hides_data_path(&canonical)
            });
        }
        let layers = std::iter::once(String::new()).chain(rules.overlays().iter().cloned());
        for layer in layers {
            let prefix = (!layer.is_empty()).then(|| format!("{layer}/"));
            for (path, body) in entries {
                let rel = match &prefix {
                    Some(prefix) => match path.strip_prefix(prefix.as_str()) {
                        Some(rel) => rel,
                        None => continue,
                    },
                    None => path.as_str(),
                };
                if !rel.starts_with("data/") || rules.hides_data_path(rel) {
                    continue;
                }
                let _ = self.read_entry(pack_name, rel, body);
            }
        }
    }

    pub(crate) fn get(&self, kind: WorldgenRegistryKind, id: &str) -> Option<&str> {
        let norm = dp_norm_id(id);
        self.tables
            .get(&kind)
            .and_then(|m| m.get(&norm))
            .map(|entry| entry.raw.as_str())
    }

    pub(crate) fn entries_raw(
        &self,
        kind: WorldgenRegistryKind,
    ) -> std::collections::BTreeMap<String, String> {
        self.tables
            .get(&kind)
            .map(|m| {
                m.iter()
                    .map(|(k, v)| (k.clone(), v.raw.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) fn total_entries(&self) -> usize {
        self.tables.values().map(std::collections::BTreeMap::len).sum()
    }

    pub(crate) fn summary(&self) -> Vec<(&'static str, usize)> {
        WorldgenRegistryKind::ALL
            .iter()
            .map(|&kind| {
                let count = self
                    .tables
                    .get(&kind)
                    .map_or(0, std::collections::BTreeMap::len);
                (kind.dir_name(), count)
            })
            .collect()
    }
}

fn worldgen_pack_dir_entries(pack: &std::path::Path, overlays: &[String]) -> Vec<(String, String)> {
    let mut roots = vec![pack.join("data")];
    for overlay in overlays {
        if !overlay.is_empty() && !overlay.contains("..") {
            roots.push(pack.join(overlay).join("data"));
        }
    }
    let mut files = Vec::new();
    while let Some(dir) = roots.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                roots.push(path);
            } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "json") {
                files.push(path);
            }
        }
    }
    files.sort_unstable();
    files
        .into_iter()
        .filter_map(|file| {
            let rel = file.strip_prefix(pack).ok()?.to_str()?.replace('\\', "/");
            let body = std::fs::read_to_string(&file).ok()?;
            Some((rel, body))
        })
        .collect()
}

fn worldgen_pack_zip_entries(path: &std::path::Path) -> Vec<(String, String)> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(ZIP_MAX_BYTES as u64 + 1).read_to_end(&mut bytes))
        .ok()
        .filter(|&len| len <= ZIP_MAX_BYTES)
        .and_then(|_| zip_datapack_entries(&bytes))
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(path, body)| {
            let body = std::str::from_utf8(&body).ok()?.to_owned();
            Some((path, body))
        })
        .collect()
}

/// Scan `base` (`datapacks/`) in explicit `datapack_order` rank, skipping
/// `disabled_datapacks`, and merge all 16 worldgen & dimension registries with
/// `pack.mcmeta` `overlays` and `filter.block`.
pub(crate) fn load_worldgen_registries(base: &std::path::Path) -> DatapackWorldgenRegistries {
    let mut regs = DatapackWorldgenRegistries::default();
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
            (
                rank.get(name.as_str()).copied().unwrap_or(usize::MAX),
                name.clone(),
            )
        });
    }
    for (name, path, zip) in sources {
        if disabled.contains(&name) {
            continue;
        }
        let (mcmeta, entries) = if zip {
            let entries = worldgen_pack_zip_entries(&path);
            let mcmeta = entries
                .iter()
                .find(|(p, _)| p == "pack.mcmeta")
                .map(|(_, body)| body.clone());
            (mcmeta, entries)
        } else {
            let mcmeta = std::fs::read_to_string(path.join("pack.mcmeta")).ok();
            let rules =
                PackResourceRules::for_data_pack(mcmeta.as_deref(), DATAPACK_TARGET_PACK_FORMAT);
            let entries = worldgen_pack_dir_entries(&path, rules.overlays());
            (mcmeta, entries)
        };
        regs.read_pack_entries(&name, mcmeta.as_deref(), &entries);
    }
    regs
}

fn worldgen_registries_store() -> &'static Mutex<DatapackWorldgenRegistries> {
    static STORE: OnceLock<Mutex<DatapackWorldgenRegistries>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(DatapackWorldgenRegistries::default()))
}

/// Reload and publish all 16 datapack worldgen & dimension registries from
/// `base`. Returns the total number of validated merged entries.
pub(crate) fn reload_worldgen_registries(base: &std::path::Path) -> usize {
    let loaded = load_worldgen_registries(base);
    let total = loaded.total_entries();
    *worldgen_registries_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = loaded;
    total
}

/// Look up one merged worldgen datapack entry's verbatim JSON by registry kind
/// and canonical id (`namespace:path` or bare `minecraft:` path).
pub(crate) fn datapack_worldgen_entry(kind: WorldgenRegistryKind, id: &str) -> Option<String> {
    worldgen_registries_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(kind, id)
        .map(str::to_owned)
}

pub(crate) fn datapack_worldgen_json_bytes(kind: &str, id: &str) -> Option<Vec<u8>> {
    let reg_kind = WorldgenRegistryKind::ALL
        .into_iter()
        .find(|k| k.dir_name() == kind)?;
    datapack_worldgen_entry(reg_kind, id).map(String::into_bytes)
}

/// Snapshot all merged `(id, raw_json)` entries for one worldgen registry kind.
pub(crate) fn datapack_worldgen_entries(
    kind: WorldgenRegistryKind,
) -> std::collections::BTreeMap<String, String> {
    worldgen_registries_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entries_raw(kind)
}

/// Deterministic `(dir_name, count)` summary across all 16 worldgen registries.
pub(crate) fn datapack_worldgen_summary() -> Vec<(&'static str, usize)> {
    worldgen_registries_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .summary()
}

// Integrator-bound public entry-point pins (zero dead_code warnings before
// `reload_datapacks` / `worldgen.rs` call-sites land).
const _: fn(&std::path::Path) -> usize = reload_worldgen_registries;
const _: fn(WorldgenRegistryKind) -> std::collections::BTreeMap<String, String> =
    datapack_worldgen_entries;
const _: fn() -> Vec<(&'static str, usize)> = datapack_worldgen_summary;

// ------------------------------------------------------------ p3_parity ---

#[cfg(all(test, megu_vanilla_data))]
mod p3_datapack_tests {
    use super::*;
    use std::path::{Path, PathBuf};

    /// `CommandDirectory` lives inside `mod command_tests`; these fixtures
    /// need the same fresh-datapacks cwd so `datapacks/` is synthetic.
    struct P3Directory {
        path: PathBuf,
        previous: PathBuf,
    }

    impl P3Directory {
        fn enter() -> Self {
            let path = std::env::temp_dir()
                .join(format!("spine-p3-datapack-{}", std::process::id()));
            std::fs::create_dir(&path).unwrap();
            let previous = std::env::current_dir().unwrap();
            std::env::set_current_dir(&path).unwrap();
            Self { path, previous }
        }
    }

    impl std::ops::Drop for P3Directory {
        fn drop(&mut self) {
            std::env::set_current_dir(&self.previous).unwrap();
            std::fs::remove_dir_all(&self.path).unwrap();
        }
    }

    fn write_file(path: &Path, body: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }

    #[test]
    fn p3_parity_datapack_tags_all_categories_nested_cycle_replace_optional() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        let _dir = P3Directory::enter();
        let root = Path::new("datapacks");
        // All nine 1.21.1 tag registries, under pack "a-first" (loads first).
        for category in [
            "block",
            "item",
            "entity_type",
            "fluid",
            "game_event",
            "biome",
            "damage_type",
            "banner_pattern",
            "enchantment",
        ] {
            write_file(
                &root.join(format!("a-first/data/test/tags/{category}/probe.json")),
                &format!("{{\"values\":[\"test:member_{category}\"]}}"),
            );
        }
        // Legacy plural directory alias.
        write_file(
            &root.join("a-first/data/test/tags/blocks/aliased.json"),
            "{\"values\":[\"minecraft:stone\"]}",
        );
        // Nested `#ref` plus a self-referential cycle: nested -> base -> cycle_b
        // -> cycle_a -> cycle_b (cut) -> dirt.
        write_file(
            &root.join("a-first/data/test/tags/item/base.json"),
            "{\"values\":[\"minecraft:stone\",\"#test:cycle_b\"]}",
        );
        write_file(
            &root.join("a-first/data/test/tags/item/cycle_a.json"),
            "{\"values\":[\"#test:cycle_b\"]}",
        );
        write_file(
            &root.join("a-first/data/test/tags/item/cycle_b.json"),
            "{\"values\":[\"#test:cycle_a\",\"minecraft:dirt\"]}",
        );
        write_file(
            &root.join("a-first/data/test/tags/item/nested.json"),
            "{\"values\":[\"#test:base\",\"minecraft:coal\"]}",
        );
        // `"replace": true` in the later pack clears the earlier pack's write.
        write_file(
            &root.join("a-first/data/test/tags/item/wiped.json"),
            "{\"values\":[\"minecraft:oak_log\"]}",
        );
        write_file(
            &root.join("b-second/data/test/tags/item/wiped.json"),
            "{\"replace\":true,\"values\":[\"minecraft:sand\"]}",
        );
        // `required:false` entries: a real item + an existing `#ref` are kept,
        // a missing item + a missing `#ref` are dropped cleanly.
        write_file(
            &root.join("b-second/data/test/tags/item/optional.json"),
            "{\"values\":[\
                {\"id\":\"minecraft:diamond\",\"required\":false},\
                {\"id\":\"test:no_such_item\",\"required\":false},\
                {\"id\":\"#test:ghost\",\"required\":false},\
                {\"id\":\"#test:base\",\"required\":false},\
                \"minecraft:iron_ingot\"\
            ]}",
        );
        reload_datapacks(root, None, false).expect("synthetic pack loads");

        {
            let registry = datapack_registry().lock().unwrap_or_else(|e| e.into_inner());
            for category in [
                "block",
                "item",
                "entity_type",
                "fluid",
                "game_event",
                "biome",
                "damage_type",
                "banner_pattern",
                "enchantment",
            ] {
                assert_eq!(
                    registry.tags[category]["test:probe"],
                    vec![format!("test:member_{category}")],
                    "category {category}"
                );
            }
            assert_eq!(
                registry.tags["block"]["test:aliased"],
                vec!["minecraft:stone".to_owned()],
                "plural alias tags/blocks maps to block"
            );
            assert_eq!(
                registry.tags["item"]["test:wiped"],
                vec!["minecraft:sand".to_owned()],
                "replace:true clears lower-priority pack entries"
            );
            assert_eq!(
                registry.tags["item"]["test:optional"],
                vec![
                    "minecraft:iron_ingot".to_owned(),
                    "minecraft:diamond".to_owned(),
                    "#test:base".to_owned()
                ],
                "required:false drops unresolved members only (deferred members append at resolve)"
            );
        }
        // Nested expansion and cycle guard terminate with the deduped member set.
        assert_eq!(
            datapack_tag_members("item", "test:nested"),
            vec!["minecraft:stone", "minecraft:dirt", "minecraft:coal"]
        );
        assert!(datapack_tag_contains("item", "test:nested", "minecraft:dirt"));
        assert!(!datapack_tag_contains("item", "test:nested", "minecraft:emerald"));
        assert!(datapack_tag_contains("item", "test:cycle_a", "minecraft:dirt"));
        // Builtins still seed the legacy block/item maps.
        assert!(block_tags().lock().unwrap_or_else(|e| e.into_inner()).contains_key("minecraft:logs"));
        assert!(block_tags().lock().unwrap_or_else(|e| e.into_inner()).contains_key("test:probe"));
    }

    #[test]
    fn p3_parity_datapack_recipes_stonecutting_smithing_and_specials() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        let _dir = P3Directory::enter();
        let recipes = Path::new("datapacks/a-first/data/test/recipes");
        write_file(
            &recipes.join("cut.json"),
            "{\"type\":\"minecraft:stonecutting\",\
             \"ingredient\":{\"item\":\"minecraft:stone\"},\
             \"result\":{\"id\":\"minecraft:stone_bricks\",\"count\":2}}",
        );
        write_file(
            &recipes.join("cut_bare.json"),
            "{\"type\":\"minecraft:stonecutting\",\
             \"ingredient\":[{\"item\":\"minecraft:cobblestone\"},{\"item\":\"minecraft:stone\"}],\
             \"result\":\"minecraft:gravel\"}",
        );
        write_file(
            &recipes.join("netherite.json"),
            "{\"type\":\"minecraft:smithing_transform\",\
             \"template\":{\"item\":\"minecraft:netherite_upgrade_smithing_template\"},\
             \"base\":{\"item\":\"minecraft:diamond_chestplate\"},\
             \"addition\":{\"item\":\"minecraft:netherite_ingot\"},\
             \"result\":{\"id\":\"minecraft:netherite_chestplate\"}}",
        );
        write_file(
            &recipes.join("trim.json"),
            "{\"type\":\"minecraft:smithing_trim\",\
             \"template\":{\"item\":\"minecraft:coast_armor_trim_smithing_template\"},\
             \"base\":{\"item\":\"minecraft:iron_chestplate\"},\
             \"addition\":{\"item\":\"minecraft:redstone\"}}",
        );
        write_file(
            &recipes.join("dye.json"),
            "{\"type\":\"minecraft:crafting_special_armordye\",\"category\":\"misc\"}",
        );
        write_file(
            &recipes.join("pot.json"),
            "{\"type\":\"minecraft:crafting_decorated_pot\",\"category\":\"misc\"}",
        );
        reload_datapacks(Path::new("datapacks"), None, false).expect("loads");

        let registry = datapack_registry().lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(registry.stonecutting.len(), 2);
        let (first, second) = (&registry.stonecutting[0], &registry.stonecutting[1]);
        assert!(
            matches!(first.ingredients[0], Ingr::Item(id) if id == name_to_item("stone").unwrap())
        );
        assert_eq!(first.result, name_to_item("stone_bricks").unwrap());
        assert_eq!(first.count, 2);
        assert_eq!(second.ingredients.len(), 2, "ingredient arrays index all alternatives");
        assert_eq!(second.result, name_to_item("gravel").unwrap());

        assert_eq!(registry.smithing_transform.len(), 1);
        let transform = &registry.smithing_transform[0];
        assert!(
            matches!(transform.template[0], Ingr::Item(id) if id == name_to_item("netherite_upgrade_smithing_template").unwrap())
        );
        assert!(
            matches!(transform.base[0], Ingr::Item(id) if id == name_to_item("diamond_chestplate").unwrap())
        );
        assert!(
            matches!(transform.addition[0], Ingr::Item(id) if id == name_to_item("netherite_ingot").unwrap())
        );
        assert_eq!(
            transform.result,
            Some(name_to_item("netherite_chestplate").unwrap())
        );

        assert_eq!(registry.smithing_trim.len(), 1);
        let trim = &registry.smithing_trim[0];
        assert_eq!(trim.base.len(), 1);
        assert_eq!(trim.result, None, "trims keep the base item in vanilla");

        assert_eq!(
            registry.special_recipes.get("test:dye").map(String::as_str),
            Some("crafting_special_armordye")
        );
        assert_eq!(
            registry.special_recipes.get("test:pot").map(String::as_str),
            Some("crafting_decorated_pot")
        );
    }

    #[test]
    fn p3_parity_datapack_tags_load_from_real_vanilla_pack() {
        crate::test_support::require_vanilla_data();
        if crate::test_support::isolated_world_test() {
            return;
        }
        // cwd is the repo root here: the real datapacks/ tree loads.
        reload_datapacks(Path::new("datapacks"), None, false).expect("vanilla loads");
        let registry = datapack_registry().lock().unwrap_or_else(|e| e.into_inner());
        let block = registry.tags.get("block").expect("block category");
        assert!(
            block.len() >= 184,
            "vanilla ships 184 block tag files, got {}",
            block.len()
        );
        assert!(
            block.contains_key("minecraft:logs"),
            "well-known vanilla tag missing"
        );
        // A pack-defined tag is exactly the pack's member set: the built-in
        // fallback map may only answer tags no pack defines, or `update_tags`
        // (0x0d) carries members vanilla never sent. `#minecraft:dirt` is the
        // 1.21.1 jar's `data/minecraft/tags/block/dirt.json` — nine entries, no
        // `dirt_path`/`farmland` — and 13 block tags nest it. The expansion
        // helper takes this same registry lock, so the direct category checks
        // must not still hold it here.
        drop(registry);
        assert_eq!(
            datapack_tag_members("block", "minecraft:dirt"),
            [
                "minecraft:dirt",
                "minecraft:grass_block",
                "minecraft:podzol",
                "minecraft:coarse_dirt",
                "minecraft:mycelium",
                "minecraft:rooted_dirt",
                "minecraft:moss_block",
                "minecraft:mud",
                "minecraft:muddy_mangrove_roots",
            ],
            "the built-in tag fallback must not widen a pack-defined tag"
        );
        // `tags/worldgen/biome/has_structure/*.json` lands under the two-level
        // `worldgen/biome` category — proving the nested category split.
        let registry = datapack_registry().lock().unwrap_or_else(|e| e.into_inner());
        let biome = registry
            .tags
            .get("worldgen/biome")
            .expect("worldgen/biome category");
        assert!(
            biome.keys().any(|k| k.starts_with("minecraft:has_structure/")),
            "has_structure biome tags must load under worldgen/biome"
        );
        assert!(registry.tags.contains_key("worldgen/structure"));
        eprintln!(
            "vanilla tag counts: {:?}",
            registry
                .tags
                .iter()
                .map(|(c, m)| format!("{c}={}", m.len()))
                .collect::<Vec<_>>()
        );
    }
}

// ------------------------------------------------------------ p5g_parity ---
#[cfg(test)]
mod p5g_datapack_tests {
    use super::*;
    use std::path::{Path, PathBuf};

    /// Same fresh-cwd fixture as `P3Directory`, kept module-local so the two
    /// suites cannot collide on a directory name.
    struct P5gDirectory {
        path: PathBuf,
        previous: PathBuf,
    }

    impl P5gDirectory {
        fn enter() -> Self {
            let path = std::env::temp_dir()
                .join(format!("spine-p5g-datapack-{}", std::process::id()));
            std::fs::create_dir(&path).unwrap();
            let previous = std::env::current_dir().unwrap();
            std::env::set_current_dir(&path).unwrap();
            Self { path, previous }
        }
    }

    impl std::ops::Drop for P5gDirectory {
        fn drop(&mut self) {
            std::env::set_current_dir(&self.previous).unwrap();
            std::fs::remove_dir_all(&self.path).unwrap();
        }
    }

    fn write_file(path: &Path, body: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }

    fn verdict(json: &str, fmt: u32) -> PackFormatVerdict {
        parse_and_check_pack_mcmeta(json, fmt, (0, 0)).unwrap()
    }

    fn drop_at(item: &str, count: i32) -> LootDrop {
        LootDrop {
            item: item.to_owned(),
            count,
            damage: 0,
        }
    }

    // ------------------------------------------------------------- #194 ---

    #[test]
    fn p5g_parity_pack_mcmeta_scalar_pack_format() {
        let mcmeta = r#"{"pack":{"pack_format":48,"description":"d"}}"#;
        assert_eq!(verdict(mcmeta, 48), PackFormatVerdict::Compatible);
        assert_eq!(
            verdict(mcmeta, 47),
            PackFormatVerdict::TooNew {
                min_supported: PackVersion(48, 0)
            }
        );
        assert_eq!(
            verdict(mcmeta, 49),
            PackFormatVerdict::TooOld {
                max_supported: PackVersion(48, 0)
            }
        );
    }

    #[test]
    fn p5g_parity_pack_mcmeta_supported_formats_array_and_object() {
        // `[41, 48]` widens the declared 48 into the inclusive 41..=48 range.
        let array = r#"{"pack":{"pack_format":48,"supported_formats":[41,48]}}"#;
        assert_eq!(verdict(array, 41), PackFormatVerdict::Compatible);
        assert_eq!(verdict(array, 45), PackFormatVerdict::Compatible);
        assert_eq!(verdict(array, 48), PackFormatVerdict::Compatible);
        assert_eq!(
            verdict(array, 40),
            PackFormatVerdict::TooNew {
                min_supported: PackVersion(41, 0)
            }
        );
        assert_eq!(
            verdict(array, 49),
            PackFormatVerdict::TooOld {
                max_supported: PackVersion(48, 0)
            }
        );
        // `{min_inclusive, max_inclusive}` object spelling resolves identically.
        let object = r#"{"pack":{"pack_format":48,"supported_formats":{"min_inclusive":41,"max_inclusive":48}}}"#;
        assert_eq!(verdict(object, 44), PackFormatVerdict::Compatible);
        assert_eq!(
            verdict(object, 50),
            PackFormatVerdict::TooOld {
                max_supported: PackVersion(48, 0)
            }
        );
        // A scalar `supported_formats` reads as a single-point range.
        let scalar = r#"{"pack":{"pack_format":48,"supported_formats":46}}"#;
        assert_eq!(verdict(scalar, 46), PackFormatVerdict::Compatible);
        assert_eq!(
            verdict(scalar, 45),
            PackFormatVerdict::TooNew {
                min_supported: PackVersion(46, 0)
            }
        );
        assert_eq!(
            verdict(scalar, 47),
            PackFormatVerdict::TooOld {
                max_supported: PackVersion(46, 0)
            }
        );
    }

    #[test]
    fn p5g_parity_pack_mcmeta_26_3_tuple_verdicts() {
        let tuple = r#"{"pack":{"min_format":[121,0],"max_format":[121,3]}}"#;
        let check = |t| parse_and_check_pack_mcmeta(tuple, 0, t).unwrap();
        assert_eq!(check((121, 0)), PackFormatVerdict::Compatible);
        assert_eq!(check((121, 2)), PackFormatVerdict::Compatible);
        assert_eq!(check((121, 3)), PackFormatVerdict::Compatible);
        assert_eq!(
            check((120, 9)),
            PackFormatVerdict::TooNew {
                min_supported: PackVersion(121, 0)
            }
        );
        assert_eq!(
            check((122, 0)),
            PackFormatVerdict::TooOld {
                max_supported: PackVersion(121, 3)
            }
        );
        assert_eq!(
            check((121, 4)),
            PackFormatVerdict::TooOld {
                max_supported: PackVersion(121, 3)
            }
        );
        // The tuple scheme wins when a pack carries both spellings.
        let both = r#"{"pack":{"pack_format":48,"min_format":[121,0],"max_format":[121,3]}}"#;
        assert_eq!(
            parse_and_check_pack_mcmeta(both, 48, (121, 1)).unwrap(),
            PackFormatVerdict::Compatible
        );
        // One half alone is malformed; so is a non-2-element tuple.
        for broken in [
            r#"{"pack":{"min_format":[121,0]}}"#,
            r#"{"pack":{"max_format":[121,3]}}"#,
            r#"{"pack":{"min_format":[121],"max_format":[121,3]}}"#,
            r#"{"pack":{"min_format":[121,0],"max_format":"122"}}"#,
        ] {
            assert_eq!(
                parse_and_check_pack_mcmeta(broken, 0, (121, 0)).unwrap(),
                PackFormatVerdict::Invalid,
                "{broken}"
            );
        }
    }

    #[test]
    fn p5g_parity_pack_mcmeta_fail_closed() {
        // Not JSON at all, or not a JSON object: a hard parse error.
        for bad in ["nope", "{", "\"pack\"", "[]", "42"] {
            assert!(parse_and_check_pack_mcmeta(bad, 48, (0, 0)).is_err(), "{bad}");
        }
        // Well-formed JSON without usable pack metadata: Invalid, never panic.
        for invalid in [
            r#"{"pack":{"description":"missing format"}}"#,
            r#"{"pack":{"pack_format":"48"}}"#,
            r#"{"pack":{"pack_format":48.5}}"#,
            r#"{"pack":{"pack_format":48,"supported_formats":"wide"}}"#,
            r#"{"pack":{"pack_format":48,"supported_formats":[]}}"#,
            r#"{"pack":{"pack_format":48,"supported_formats":{"min_inclusive":41}}}"#,
            r#"{"pack":{"pack_format":48,"supported_formats":[41,"48"]}}"#,
            r#"{"pack":null}"#,
        ] {
            assert_eq!(verdict(invalid, 48), PackFormatVerdict::Invalid, "{invalid}");
        }
        // A `pack` that isn't an object also fails closed.
        assert_eq!(verdict(r#"{"pack":48}"#, 48), PackFormatVerdict::Invalid);
    }

    #[test]
    fn p5g_parity_pack_mcmeta_filter_block() {
        let m = PackMcmeta::parse(
            r#"{"pack":{"pack_format":48},
               "filter":{"block":[
                   {"namespace":"evilns","path":"data/"},
                   {"namespace":"literal\\.json","path":"^only$"}
               ]}}"#,
        )
        .unwrap();
        assert!(m.valid);
        assert_eq!(m.filter.len(), 2);
        // `Pattern.asPredicate()` — an unanchored `Matcher.find`: `data/` hits
        // inside a longer path, where `Matcher.matches` used to miss it.
        assert!(m.blocks("evilns", "data/foo"));
        assert!(m.blocks("evilns", "deep/data/foo"));
        assert!(!m.blocks("evilns", "other/foo"));
        // Both sides must hit: a namespace outside every rule is never hidden.
        assert!(!m.blocks("okns", "data/foo"));
        // Escaped `\.` in the namespace must not treat `.` as a wildcard.
        assert!(m.blocks("literal.json", "only"));
        assert!(!m.blocks("literal_json", "only"));
        // `^`/`$` still bind to the text ends even with `find` semantics.
        assert!(!m.blocks("literal.json", "not-only"));
        // A malformed rule drops the whole section (vanilla `Codec.list`) and
        // invalidates the mcmeta without panicking.
        let broken = PackMcmeta::parse(
            r#"{"pack":{"pack_format":48},"filter":{"block":[{"path":"["}]}}"#,
        )
        .unwrap();
        assert!(!broken.valid);
        assert!(broken.filter.is_empty(), "the section is all-or-nothing");
        assert_eq!(verdict(r#"{"pack":{"pack_format":48},"filter":{"block":[{"path":"["}]}}"#, 48), PackFormatVerdict::Invalid);
    }

    #[test]
    fn p5g_parity_pack_mcmeta_real_datapacks() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // Every pack.mcmeta shipped with the repo declares format 48 and must
        // classify Compatible for the 1.21.1 target.
        for entry in [
            "datapacks/vanilla/pack.mcmeta",
            "datapacks/modtest/pack.mcmeta",
            "datapacks/rectest/pack.mcmeta",
            "datapacks/spinetest/pack.mcmeta",
            "datapacks/tagtest/pack.mcmeta",
            "datapacks/testpack/pack.mcmeta",
        ] {
            let path = Path::new(entry);
            let Ok(body) = std::fs::read_to_string(path) else {
                continue;
            };
            assert_eq!(
                parse_and_check_pack_mcmeta(&body, 48, (0, 0)).unwrap(),
                PackFormatVerdict::Compatible,
                "{entry}"
            );
        }
    }

    // ------------------------------------------------------------- #197 ---

    /// The ore-drop pool shape from `blocks/diamond_ore.json`: Silk Touch
    /// wins the alternatives arm, Fortune multiplies the gem arm.
    const ORE_TABLE: &str = r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:alternatives","children":[
        {"type":"minecraft:item","name":"minecraft:diamond_ore","conditions":[{"condition":"minecraft:match_tool","predicate":{"enchantments":[{"enchantments":"minecraft:silk_touch","levels":{"min":1}}]}}]},
        {"type":"minecraft:item","name":"minecraft:diamond","conditions":[{"condition":"minecraft:inverted","term":{"condition":"minecraft:match_tool","predicate":{"enchantments":[{"enchantments":"minecraft:silk_touch"}]}}}],"functions":[{"function":"minecraft:apply_bonus","enchantment":"minecraft:fortune","formula":"minecraft:ore_drops"}]}
    ]}]}]}"#;

    fn tool(item: &str, enchants: &[(&str, i32)]) -> LootTool {
        LootTool {
            item: item.to_owned(),
            enchantments: enchants
                .iter()
                .map(|(k, v)| (k.to_string(), *v))
                .collect(),
        }
    }

    #[test]
    fn p5g_parity_loot_alternatives_silk_touch_vs_fortune() {
        // Silk Touch I pick: the alternatives arm matches first — the raw ore
        // block drops, never the bonus-multiplied gem.
        let mut ctx = LootEvalContext::seeded(7);
        ctx.tool = Some(tool("minecraft:diamond_pickaxe", &[("silk_touch", 1)]));
        assert_eq!(
            loot_table_cross_check::evaluate_loot_table_json(ORE_TABLE, &mut ctx),
            vec![drop_at("minecraft:diamond_ore", 1)]
        );
        // Fortune III: the silk arm fails, the gem arm multiplies.
        let mut ctx = LootEvalContext::seeded(7);
        ctx.tool = Some(tool(
            "minecraft:diamond_pickaxe",
            &[("minecraft:fortune", 3)],
        ));
        let drops = loot_table_cross_check::evaluate_loot_table_json(ORE_TABLE, &mut ctx);
        assert_eq!(drops.len(), 1);
        assert_eq!(drops[0].item, "minecraft:diamond");
        // ore_drops at level 3: count * (max(0, nextInt(5) - 1) + 1) ∈ 1..=4.
        assert!((1..=4).contains(&drops[0].count), "{drops:?}");
        // Same seed replays the same draw.
        let mut again = LootEvalContext::seeded(7);
        again.tool = Some(tool(
            "minecraft:diamond_pickaxe",
            &[("minecraft:fortune", 3)],
        ));
        assert_eq!(loot_table_cross_check::evaluate_loot_table_json(ORE_TABLE, &mut again), drops);
        // Unenchanted tool: ore_drops still draws nextInt(2) but can only
        // produce multiplier 1 — the gem count stays 1.
        let mut ctx = LootEvalContext::seeded(9);
        ctx.tool = Some(tool("minecraft:iron_pickaxe", &[]));
        assert_eq!(
            loot_table_cross_check::evaluate_loot_table_json(ORE_TABLE, &mut ctx),
            vec![drop_at("minecraft:diamond", 1)]
        );
    }

    #[test]
    fn p5g_parity_loot_group_and_sequence_expansion() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut ctx = LootEvalContext::seeded(1);
        // group emits every child whose conditions pass.
        let group = loot_entry_node(
            &jparse(
                br#"{"type":"minecraft:group","children":[
                    {"type":"minecraft:item","name":"minecraft:a"},
                    {"type":"minecraft:item","name":"minecraft:b","conditions":[{"condition":"minecraft:random_chance","chance":0.0}]},
                    {"type":"minecraft:item","name":"minecraft:c"}
                ]}"#,
            )
            .unwrap(),
        );
        let mut out = Vec::new();
        assert!(loot_expand_entry(&group, &mut ctx, &mut out));
        assert_eq!(
            out.iter().map(|c| c.node.name.as_str()).collect::<Vec<_>>(),
            ["minecraft:a", "minecraft:c"]
        );
        // sequence emits until the first condition failure — the children
        // already emitted before that failure stay in the candidate list,
        // matching vanilla's `a.expand && b.expand` combinator.
        let seq = loot_entry_node(
            &jparse(
                br#"{"type":"minecraft:sequence","children":[
                    {"type":"minecraft:item","name":"minecraft:a"},
                    {"type":"minecraft:item","name":"minecraft:b","conditions":[{"condition":"minecraft:random_chance","chance":0.0}]},
                    {"type":"minecraft:item","name":"minecraft:c"}
                ]}"#,
            )
            .unwrap(),
        );
        let mut out = Vec::new();
        assert!(!loot_expand_entry(&seq, &mut ctx, &mut out));
        assert_eq!(
            out.iter().map(|c| c.node.name.as_str()).collect::<Vec<_>>(),
            ["minecraft:a"]
        );
        // An all-passing sequence expands true and emits every child.
        let seq_all = loot_entry_node(
            &jparse(
                br#"{"type":"minecraft:sequence","children":[
                    {"type":"minecraft:item","name":"minecraft:a"},
                    {"type":"minecraft:item","name":"minecraft:b"}
                ]}"#,
            )
            .unwrap(),
        );
        let mut out = Vec::new();
        assert!(loot_expand_entry(&seq_all, &mut ctx, &mut out));
        assert_eq!(out.len(), 2);
        // An alternatives entry with every child failing expands false.
        let alt = loot_entry_node(
            &jparse(
                br#"{"type":"minecraft:alternatives","children":[
                    {"type":"minecraft:item","name":"minecraft:a","conditions":[{"condition":"minecraft:random_chance","chance":0.0}]}
                ]}"#,
            )
            .unwrap(),
        );
        assert!(!loot_expand_entry(&alt, &mut ctx, &mut Vec::new()));
    }

    #[test]
    fn p5g_parity_loot_conditions() {
        let mut ctx = LootEvalContext::seeded(5);
        let parse = |s: &str| loot_condition(&jparse(s.as_bytes()).unwrap());
        // inverted(killed_by_player).
        let inv = parse(
            r#"{"condition":"minecraft:inverted","term":{"condition":"minecraft:killed_by_player"}}"#,
        );
        assert!(loot_condition_holds(&inv, &mut ctx));
        ctx.killed_by_player = true;
        assert!(!loot_condition_holds(&inv, &mut ctx));
        ctx.killed_by_player = false;
        // any_of short-circuits true; all_of needs every term.
        let any = parse(
            r#"{"condition":"minecraft:any_of","terms":[{"condition":"minecraft:killed_by_player"},{"condition":"minecraft:random_chance","chance":1.0}]}"#,
        );
        assert!(loot_condition_holds(&any, &mut ctx));
        let all = parse(
            r#"{"condition":"minecraft:all_of","terms":[{"condition":"minecraft:killed_by_player"},{"condition":"minecraft:random_chance","chance":1.0}]}"#,
        );
        assert!(!loot_condition_holds(&all, &mut ctx));
        ctx.killed_by_player = true;
        assert!(loot_condition_holds(&all, &mut ctx));
        ctx.killed_by_player = false;
        // random_chance 0 / 1 are deterministic endpoints.
        assert!(!loot_condition_holds(
            &parse(r#"{"condition":"minecraft:random_chance","chance":0.0}"#),
            &mut ctx
        ));
        assert!(loot_condition_holds(
            &parse(r#"{"condition":"minecraft:random_chance","chance":1.0}"#),
            &mut ctx
        ));
        // survives_explosion: no radius always passes; radius 4 keeps ~1/4.
        let surv = parse(r#"{"condition":"minecraft:survives_explosion"}"#);
        assert!(loot_condition_holds(&surv, &mut ctx));
        ctx.explosion_radius = Some(4.0);
        let passes = (0..40)
            .filter(|_| loot_condition_holds(&surv, &mut ctx))
            .count();
        assert!((3..=25).contains(&passes), "survives passes: {passes}");
        ctx.explosion_radius = None;
        // match_tool: absent tool fails; id and enchant predicates gate.
        let mt_pick = parse(
            r#"{"condition":"minecraft:match_tool","predicate":{"items":"minecraft:diamond_pickaxe"}}"#,
        );
        assert!(!loot_condition_holds(&mt_pick, &mut ctx));
        ctx.tool = Some(tool("minecraft:diamond_pickaxe", &[]));
        assert!(loot_condition_holds(&mt_pick, &mut ctx));
        ctx.tool = Some(tool("minecraft:iron_pickaxe", &[]));
        assert!(!loot_condition_holds(&mt_pick, &mut ctx));
        // random_chance_with_enchanted_bonus uses the tool's enchant level.
        let bonus = parse(
            r#"{"condition":"minecraft:random_chance_with_enchanted_bonus","enchantment":"minecraft:fortune","unenchanted_chance":0.0,"enchanted_chance":{"type":"minecraft:linear","base":0.5,"per_level_above_first":0.5}}"#,
        );
        ctx.tool = Some(tool("minecraft:diamond_pickaxe", &[]));
        assert!(!loot_condition_holds(&bonus, &mut ctx));
        ctx.tool = Some(tool("minecraft:diamond_pickaxe", &[("fortune", 2)]));
        // linear: 0.5 + 0.5 * (2 - 1) = 1.0 → always passes.
        assert!(loot_condition_holds(&bonus, &mut ctx));
        // An unknown condition type fails closed.
        assert!(!loot_condition_holds(
            &parse(r#"{"condition":"minecraft:entity_scores"}"#),
            &mut ctx
        ));
    }

    #[test]
    fn p5g_parity_loot_functions_set_count_limit_explosion() {
        // set_count uniform {2,5} then limit_count max 3 → count ∈ 2..=3.
        let table = r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:coal","functions":[
            {"function":"minecraft:set_count","count":{"min":2,"max":5}},
            {"function":"minecraft:limit_count","limit":{"max":3}}
        ]}]}]}"#;
        let mut seen_min = i32::MAX;
        let mut seen_max = 0;
        // Seeds are golden-ratio strided: `Lcg::new` is a Java `Random`, whose
        // first draws correlate across consecutive seeds.
        for i in 0..30u64 {
            let mut ctx = LootEvalContext::seeded(i.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let drops = loot_table_cross_check::evaluate_loot_table_json(table, &mut ctx);
            assert_eq!(drops.len(), 1);
            assert!((2..=3).contains(&drops[0].count), "{drops:?}");
            seen_min = seen_min.min(drops[0].count);
            seen_max = seen_max.max(drops[0].count);
        }
        assert_eq!((seen_min, seen_max), (2, 3), "both clamp endpoints reached");
        // set_count "add": true accumulates onto the rolled 1.
        let add = r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:coal","functions":[
            {"function":"minecraft:set_count","count":2,"add":true}
        ]}]}]}"#;
        let mut ctx = LootEvalContext::seeded(1);
        assert_eq!(
            loot_table_cross_check::evaluate_loot_table_json(add, &mut ctx),
            vec![drop_at("minecraft:coal", 3)]
        );
        // explosion_decay keeps each item with 1/radius — a 64-stack under
        // radius 8.0 loses most of its count but stays deterministic per seed.
        let decay = r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:tnt","functions":[
            {"function":"minecraft:set_count","count":64},
            {"function":"minecraft:explosion_decay"}
        ]}]}]}"#;
        let mut ctx = LootEvalContext::seeded(3);
        ctx.explosion_radius = Some(8.0);
        let drops = loot_table_cross_check::evaluate_loot_table_json(decay, &mut ctx);
        assert_eq!(drops[0].item, "minecraft:tnt");
        assert!((1..=24).contains(&drops[0].count), "{drops:?}");
        let mut ctx2 = LootEvalContext::seeded(3);
        ctx2.explosion_radius = Some(8.0);
        assert_eq!(loot_table_cross_check::evaluate_loot_table_json(decay, &mut ctx2), drops);
        // Without an explosion radius the function is a no-op.
        let mut ctx = LootEvalContext::seeded(3);
        assert_eq!(
            loot_table_cross_check::evaluate_loot_table_json(decay, &mut ctx),
            vec![drop_at("minecraft:tnt", 64)]
        );
        // A stack that decays to zero drops out entirely.
        let mut ctx = LootEvalContext::seeded(3);
        ctx.explosion_radius = Some(1.0e9);
        assert!(loot_table_cross_check::evaluate_loot_table_json(decay, &mut ctx).is_empty());
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn p5g_parity_loot_functions_set_damage_and_bonus() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // set_damage 0.5 (no add): damage = floor((1 - 0.5) * max_damage).
        let mut ctx = LootEvalContext::seeded(1);
        let mut drop = drop_at("minecraft:diamond_pickaxe", 1);
        let func = loot_function(
            &jparse(br#"{"function":"minecraft:set_damage","damage":0.5}"#).unwrap(),
        );
        let max = tool_max_damage(name_to_item("diamond_pickaxe").unwrap())
            .expect("diamond pickaxe is damageable");
        loot_apply_function(&mut drop, &func, &mut ctx);
        assert_eq!(
            drop.damage,
            ((1.0 - 0.5f32) * max as f32).floor() as i32
        );
        assert_eq!(max, 1561, "vanilla diamond pickaxe durability");
        // add:true starts from the current wear fraction.
        let func = loot_function(
            &jparse(br#"{"function":"minecraft:set_damage","damage":0.0,"add":true}"#).unwrap(),
        );
        drop.damage = (max / 4) as i32;
        loot_apply_function(&mut drop, &func, &mut ctx);
        assert_eq!(drop.damage, (max / 4) as i32, "add keeps existing wear");
        // uniform_bonus_count: count + nextInt(level * bonusMultiplier + 1).
        let table = r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:coal","functions":[
            {"function":"minecraft:apply_bonus","enchantment":"minecraft:fortune","formula":"minecraft:uniform_bonus_count","parameters":{"bonusMultiplier":2}}
        ]}]}]}"#;
        let mut counts = std::collections::BTreeSet::new();
        for i in 0..40u64 {
            let mut ctx = LootEvalContext::seeded(i.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            ctx.tool = Some(tool("minecraft:diamond_pickaxe", &[("fortune", 3)]));
            let drops = loot_table_cross_check::evaluate_loot_table_json(table, &mut ctx);
            assert_eq!(drops.len(), 1);
            assert!((1..=7).contains(&drops[0].count), "{drops:?}");
            counts.insert(drops[0].count);
        }
        assert!(counts.len() >= 3, "multiplier actually varies: {counts:?}");
        // binomial_with_bonus_count: level + extra trials at p.
        let table = r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:coal","functions":[
            {"function":"minecraft:apply_bonus","enchantment":"minecraft:fortune","formula":"minecraft:binomial_with_bonus_count","parameters":{"extra":2,"probability":0.0}}
        ]}]}]}"#;
        let mut ctx = LootEvalContext::seeded(1);
        ctx.tool = Some(tool("minecraft:diamond_pickaxe", &[("fortune", 3)]));
        // p = 0 → the count never grows past the base 1.
        assert_eq!(
            loot_table_cross_check::evaluate_loot_table_json(table, &mut ctx),
            vec![drop_at("minecraft:coal", 1)]
        );
    }

    /// The reload-dependent half of #197: `minecraft:tag` entries expand via
    /// the datapack item-tag registry, `minecraft:loot_table` resolves through
    /// `loot_table_json`, and `furnace_smelt` consults the smelt registry.
    #[test]
    fn p5g_parity_loot_tag_nested_cycle_and_smelt() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        let _dir = P5gDirectory::enter();
        let root = Path::new("datapacks");
        write_file(
            &root.join("a/pack.mcmeta"),
            r#"{"pack":{"pack_format":48}}"#,
        );
        write_file(
            &root.join("a/data/test/tags/item/ores.json"),
            r#"{"values":["minecraft:coal_ore","minecraft:iron_ore"]}"#,
        );
        write_file(
            &root.join("a/data/test/recipe/smooth_stone.json"),
            r#"{"type":"minecraft:smelting","ingredient":"minecraft:stone","result":{"id":"minecraft:smooth_stone","count":1}}"#,
        );
        write_file(
            &root.join("a/data/test/loot_table/leaf.json"),
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:dirt"}]}]}"#,
        );
        write_file(
            &root.join("a/data/test/loot_table/outer.json"),
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:loot_table","name":"test:leaf"}]}]}"#,
        );
        // Direct self-reference: cycle guard must cut it.
        write_file(
            &root.join("a/data/test/loot_table/loop.json"),
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:loot_table","name":"test:loop"}]}]}"#,
        );
        // Two-hop cycle: cycle_a -> cycle_b -> cycle_a; cycle_b also emits.
        write_file(
            &root.join("a/data/test/loot_table/cycle_a.json"),
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:loot_table","name":"test:cycle_b"}]}]}"#,
        );
        write_file(
            &root.join("a/data/test/loot_table/cycle_b.json"),
            r#"{"pools":[
                {"rolls":1,"entries":[{"type":"minecraft:loot_table","name":"test:cycle_a"}]},
                {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:coal"}]}
            ]}"#,
        );
        write_file(
            &root.join("a/data/test/loot_table/tagmode.json"),
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:tag","name":"test:ores","expand":false}]}]}"#,
        );
        write_file(
            &root.join("a/data/test/loot_table/tagexpand.json"),
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:tag","name":"test:ores","expand":true}]}]}"#,
        );
        write_file(
            &root.join("a/data/test/loot_table/smelt.json"),
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone","functions":[{"function":"minecraft:furnace_smelt"}]}]}]}"#,
        );
        reload_datapacks(root, None, false).expect("synthetic pack loads");
        let mut ctx = LootEvalContext::seeded(4);
        // expand:false — one candidate producing every tag member.
        assert_eq!(
            loot_table_cross_check::evaluate_loot_table("test:tagmode", &mut ctx),
            vec![
                drop_at("minecraft:coal_ore", 1),
                drop_at("minecraft:iron_ore", 1)
            ]
        );
        // expand:true — each member is an equal-weight sibling candidate;
        // the single roll picks exactly one.
        let expanded = loot_table_cross_check::evaluate_loot_table("test:tagexpand", &mut ctx);
        assert_eq!(expanded.len(), 1);
        assert!(
            ["minecraft:coal_ore", "minecraft:iron_ore"].contains(&expanded[0].item.as_str()),
            "{expanded:?}"
        );
        // Nested loot_table delegates to the referenced table.
        assert_eq!(
            loot_table_cross_check::evaluate_loot_table("test:outer", &mut ctx),
            vec![drop_at("minecraft:dirt", 1)]
        );
        // The visited-table set cuts direct and two-hop cycles (would hang or
        // overflow without the guard) and leaves valid output intact.
        assert!(loot_table_cross_check::evaluate_loot_table("test:loop", &mut ctx).is_empty());
        assert_eq!(
            loot_table_cross_check::evaluate_loot_table("test:cycle_a", &mut ctx),
            vec![drop_at("minecraft:coal", 1)]
        );
        // furnace_smelt transmutes through the loaded smelting recipe.
        assert_eq!(
            loot_table_cross_check::evaluate_loot_table("test:smelt", &mut ctx),
            vec![drop_at("minecraft:smooth_stone", 1)]
        );
    }

    // ------------------------------------------------------------- #198 ---

    #[test]
    fn p5g_parity_dynamic_registries_all_seven_sorted() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        let _dir = P5gDirectory::enter();
        let root = Path::new("datapacks");
        let a = root.join("a/data/test");
        write_file(&root.join("a/pack.mcmeta"), r#"{"pack":{"pack_format":48}}"#);
        write_file(
            &a.join("enchantment/zap.json"),
            r##"{"description":{"text":"Zap"},"supported_items":"#minecraft:swords","weight":5,"max_level":3,"anvil_cost":4,"slots":["mainhand","offhand"]}"##,
        );
        write_file(
            &a.join("damage_type/zap.json"),
            r#"{"message_id":"zap.death","exhaustion":0.5,"scaling":"always","effects":"hurt"}"#,
        );
        write_file(
            &a.join("chat_type/team.json"),
            r#"{"chat":{"translation_key":"chat.type.team","parameters":["sender","content"]},"narration":{"translation_key":"chat.type.team.narrate","parameters":["sender","content"]}}"#,
        );
        write_file(
            &a.join("wolf_variant/pale.json"),
            r##"{"wild_texture":"minecraft:entity/wolf/wolf","tame_texture":"minecraft:entity/wolf/wolf_tame","angry_texture":"minecraft:entity/wolf/wolf_angry","biomes":["minecraft:taiga","#minecraft:is_forest"]}"##,
        );
        write_file(
            &a.join("painting_variant/sunset.json"),
            r#"{"asset_id":"test:sunset","width":2,"height":1}"#,
        );
        write_file(
            &a.join("banner_pattern/diamond.json"),
            r#"{"asset_id":"test:diamond","translation_key":"block.test.diamond"}"#,
        );
        write_file(
            &a.join("jukebox_song/track.json"),
            r#"{"sound_event":"test:music.track","description":{"text":"Track"},"length_in_seconds":95.5,"comparator_output":7}"#,
        );
        // A second pack whose entry sorts first alphabetically proves the
        // deterministic ResourceLocation ordering, and a garbage JSON file
        // proves malformed entries drop rather than panic.
        write_file(&root.join("b/pack.mcmeta"), r#"{"pack":{"pack_format":48}}"#);
        write_file(
            &root.join("b/data/test/enchantment/aaa.json"),
            r#"{"description":{"text":"A"},"supported_items":[],"weight":1,"max_level":1,"anvil_cost":1,"slots":[]}"#,
        );
        write_file(&root.join("b/data/test/enchantment/broken.json"), "{not json");
        let regs = load_dynamic_registries(root);

        assert_eq!(
            regs.enchantment.keys().cloned().collect::<Vec<_>>(),
            ["test:aaa", "test:zap"],
            "enchantment ids iterate in sorted ns:path order"
        );
        let ench = &regs.enchantment["test:zap"];
        assert_eq!(ench.description, "Zap");
        assert_eq!(ench.supported_items, ["#minecraft:swords"]);
        assert_eq!(ench.weight, 5);
        assert_eq!(ench.max_level, 3);
        assert_eq!(ench.anvil_cost, 4);
        assert_eq!(ench.slots, ["mainhand", "offhand"]);

        let damage = &regs.damage_type["test:zap"];
        assert_eq!(damage.message_id, "zap.death");
        assert_eq!(damage.exhaustion, 0.5);
        assert_eq!(damage.scaling, "always");
        assert_eq!(damage.effects.as_deref(), Some("hurt"));

        let chat = &regs.chat_type["test:team"];
        assert_eq!(chat.chat.as_ref().unwrap().translation_key, "chat.type.team");
        assert_eq!(chat.chat.as_ref().unwrap().parameters, ["sender", "content"]);
        assert_eq!(
            chat.narration.as_ref().unwrap().translation_key,
            "chat.type.team.narrate"
        );

        let wolf = &regs.wolf_variant["test:pale"];
        assert_eq!(wolf.wild_texture, "minecraft:entity/wolf/wolf");
        assert_eq!(wolf.tame_texture, "minecraft:entity/wolf/wolf_tame");
        assert_eq!(wolf.angry_texture, "minecraft:entity/wolf/wolf_angry");
        assert_eq!(wolf.biomes, ["minecraft:taiga", "#minecraft:is_forest"]);

        let painting = &regs.painting_variant["test:sunset"];
        assert_eq!(painting.asset_id, "test:sunset");
        assert_eq!(painting.width, 2);
        assert_eq!(painting.height, 1);

        let banner = &regs.banner_pattern["test:diamond"];
        assert_eq!(banner.asset_id, "test:diamond");
        assert_eq!(banner.translation_key, "block.test.diamond");

        let song = &regs.jukebox_song["test:track"];
        assert_eq!(song.sound_event, "test:music.track");
        assert_eq!(song.description, "Track");
        assert_eq!(song.length_in_seconds, 95.5);
        assert_eq!(song.comparator_output, 7);

        // `raw` keeps the file body verbatim so a later RegistryData-sync lane
        // can emit byte-faithful entries instead of reserializing typed fields.
        for raw in [
            ench.raw.as_str(),
            damage.raw.as_str(),
            chat.raw.as_str(),
            wolf.raw.as_str(),
            painting.raw.as_str(),
            banner.raw.as_str(),
            song.raw.as_str(),
        ] {
            assert!(raw.starts_with('{') && raw.ends_with('}'), "{raw}");
            assert!(jparse(raw.as_bytes()).is_some(), "{raw}");
        }
        assert!(ench.raw.contains("\"Zap\""));
    }

    /// The real `datapacks/vanilla` tree (when present) must scan without
    /// panicking, and every registry id must come out sorted.
    #[test]
    fn p5g_parity_dynamic_registries_real_vanilla_pack() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        if !Path::new("datapacks/vanilla").is_dir() {
            return;
        }
        let regs = load_dynamic_registries(Path::new("datapacks"));
        for (name, map) in [
            ("enchantment", regs.enchantment.keys().cloned().collect::<Vec<_>>()),
            ("damage_type", regs.damage_type.keys().cloned().collect::<Vec<_>>()),
            ("chat_type", regs.chat_type.keys().cloned().collect::<Vec<_>>()),
            (
                "wolf_variant",
                regs.wolf_variant.keys().cloned().collect::<Vec<_>>(),
            ),
            (
                "painting_variant",
                regs.painting_variant.keys().cloned().collect::<Vec<_>>(),
            ),
            (
                "banner_pattern",
                regs.banner_pattern.keys().cloned().collect::<Vec<_>>(),
            ),
            (
                "jukebox_song",
                regs.jukebox_song.keys().cloned().collect::<Vec<_>>(),
            ),
        ] {
            let mut sorted = map.clone();
            sorted.sort();
            assert_eq!(map, sorted, "{name} ids iterate sorted");
        }
        eprintln!(
            "real pack registry counts: enchantment={} damage_type={} chat_type={} wolf={} painting={} banner={} jukebox={}",
            regs.enchantment.len(),
            regs.damage_type.len(),
            regs.chat_type.len(),
            regs.wolf_variant.len(),
            regs.painting_variant.len(),
            regs.banner_pattern.len(),
            regs.jukebox_song.len(),
        );
    }

    // ------------------------------------------------------------- P1-6 ---

    /// `reload_datapacks` over a synthetic pack, then drop it and re-publish so
    /// the globals other tests read are back to the pack-free state.
    fn with_pack<T>(pack: &[(String, String)], run: impl FnOnce() -> T) -> T {
        let _dir = P5gDirectory::enter();
        let root = Path::new("datapacks");
        for (path, body) in pack {
            write_file(&root.join(path), body);
        }
        reload_datapacks(root, None, false).expect("synthetic pack loads");
        let out = run();
        std::fs::remove_dir_all(root).expect("fixture packs removed");
        reload_datapacks(root, None, false).expect("pack-free reload");
        out
    }

    #[test]
    fn p16_damage_type_entry_feeds_scaling_exhaustion_message_and_effects() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        with_pack(
            &[(
                "a/data/test/damage_type/zap.json".to_owned(),
                r#"{"message_id":"zap.death","exhaustion":0.25,"scaling":"never","effects":"burning"}"#
                    .to_owned(),
            )],
            || {
                // The loaded entry is the runtime source of truth: the fields
                // used to live behind `#[cfg(test)]`, so nothing could read the
                // difficulty scaling, exhaustion, effects or message id.
                let profile = datapack_damage_type("test:zap").expect("loaded entry");
                assert_eq!(profile.scaling, DamageScaling::Never);
                assert_eq!(profile.exhaustion, 0.25);
                assert_eq!(profile.message_id, "zap.death");
                assert_eq!(profile.effects.as_deref(), Some("burning"));
                // A bare path normalises to `minecraft:`; an unknown id is None.
                assert!(datapack_damage_type("test:missing").is_none());
                assert!(datapack_damage_type("not_a_type").is_none());
            },
        );
        // `DamageSource.scalesWithDifficulty` semantics.
        assert!(!DamageScaling::Never.scales_with_difficulty(true));
        assert!(DamageScaling::Always.scales_with_difficulty(false));
        assert!(DamageScaling::WhenCausedByLivingNonPlayer.scales_with_difficulty(true));
        assert!(!DamageScaling::WhenCausedByLivingNonPlayer.scales_with_difficulty(false));
        // An entry with no `scaling` field reads as Vanilla's codec default.
        with_pack(
            &[(
                "a/data/test/damage_type/plain.json".to_owned(),
                r#"{"message_id":"plain","exhaustion":0.0}"#.to_owned(),
            )],
            || {
                assert_eq!(
                    datapack_damage_type("test:plain").expect("loaded entry").scaling,
                    DamageScaling::WhenCausedByLivingNonPlayer
                );
            },
        );
    }

    // ------------------------------------------------------------- P1-7 ---

    #[test]
    fn p17_damage_type_tags_prefer_the_loaded_pack() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        with_pack(
            &[
                (
                    "a/data/minecraft/tags/damage_type/bypasses_shield.json".to_owned(),
                    r#"{"replace":true,"values":["minecraft:falling_anvil"]}"#.to_owned(),
                ),
                (
                    "a/data/minecraft/tags/damage_type/is_fall.json".to_owned(),
                    r#"{"replace":true,"values":["minecraft:falling_block"]}"#.to_owned(),
                ),
            ],
            || {
                // The pack's `bypasses_shield` replaces the pinned table, so a
                // falling stalactite (a table member) no longer bypasses while
                // the pack's own member does.
                assert!(crate::damage_type_flags("falling_anvil").bypasses_shield);
                assert!(!crate::damage_type_flags("falling_stalactite").bypasses_shield);
                assert!(!crate::damage_type_flags("on_fire").bypasses_shield);
                // A tag the pack does not define still uses the pinned 1.21.1
                // table (armor bypass is untouched here).
                assert!(crate::damage_type_flags("on_fire").bypasses_armor);
                assert!(!crate::damage_type_flags("falling_stalactite").bypasses_armor);
                // `is_fall` comes from the pack too.
                assert!(crate::damage_type_flags("falling_block").is_fall);
                assert!(!crate::damage_type_flags("fall").is_fall);
            },
        );
        // With no damage_type tags loaded at all, the pinned table answers.
        assert!(crate::damage_type_flags("falling_stalactite").bypasses_shield);
        assert!(crate::damage_type_flags("fall").is_fall);
    }

    #[test]
    fn p18_enchantment_holder_sets_expand_through_public_facts() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        with_pack(
            &[
                (
                    "a/data/test/enchantment/zap.json".to_owned(),
                    r##"{"description":{"text":"Zap"},"supported_items":"#test:zap_support","primary_items":"#test:zap_primary","exclusive_set":"#test:zap_exclusive","weight":5,"max_level":3,"anvil_cost":4,"slots":["mainhand"]}"##.to_owned(),
                ),
                (
                    "a/data/test/enchantment/other.json".to_owned(),
                    r#"{"description":{"text":"Other"},"supported_items":[],"weight":1,"max_level":1,"anvil_cost":1,"slots":[]}"#.to_owned(),
                ),
                (
                    "a/data/test/tags/item/zap_support.json".to_owned(),
                    r##"{"values":["#test:zap_primary","minecraft:stone"]}"##.to_owned(),
                ),
                (
                    "a/data/test/tags/item/zap_primary.json".to_owned(),
                    r#"{"values":["minecraft:wooden_sword"]}"#.to_owned(),
                ),
                (
                    "a/data/test/tags/enchantment/zap_exclusive.json".to_owned(),
                    r#"{"values":["test:other"]}"#.to_owned(),
                ),
            ],
            || {
                let facts = datapack_enchantment_facts("test:zap").expect("loaded enchantment");
                assert_eq!(
                    facts.supported_items,
                    ["minecraft:wooden_sword", "minecraft:stone"]
                );
                assert_eq!(
                    facts.primary_items,
                    Some(vec!["minecraft:wooden_sword".to_owned()])
                );
                assert_eq!(facts.exclusive_set, ["test:other"]);
                assert!(!facts.supported_items.iter().any(|id| id.starts_with('#')));
                assert!(!facts.exclusive_set.iter().any(|id| id.starts_with('#')));
            },
        );
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn p19_real_vanilla_enchantment_holders_expand_to_concrete_items() {
        crate::test_support::require_vanilla_data();
        if crate::test_support::isolated_world_test() {
            return;
        }
        // cwd is the repo root: the real `datapacks/vanilla` tree loads.
        crate::reload_datapacks(Path::new("datapacks"), None, false).expect("vanilla loads");
        let facts = datapack_enchantment_facts("minecraft:sharpness")
            .expect("vanilla sharpness enchantment");
        assert!(
            facts.supported_items.iter().any(|id| id.ends_with("_sword")),
            "sharpness supports swords: {:?}",
            facts.supported_items
        );
        assert!(
            facts.supported_items.iter().any(|id| id.ends_with("_axe")),
            "sharpness supports axes: {:?}",
            facts.supported_items
        );
        assert!(
            !facts.supported_items.iter().any(|id| id.starts_with('#')),
            "holder tags expand to concrete item ids: {:?}",
            facts.supported_items
        );
        assert!(
            !facts.exclusive_set.iter().any(|id| id.starts_with('#')),
            "the exclusive set expands too: {:?}",
            facts.exclusive_set
        );
        // The loot seam reads the same expanded facts.
        let via_loot = crate::chest_loot::loot_enchantment_fact("minecraft:sharpness")
            .expect("sharpness through the loot resolver");
        assert_eq!(via_loot.supported_items, facts.supported_items);
    }
}

/// A recipe type this port does not model: retained verbatim, still queryable.
#[cfg(test)]
mod mod_recipe_type_tests {
    use super::*;

    #[test]
    fn custom_recipe_types_are_retained_verbatim() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut content = DatapackContent::default();
        let body = r#"{"type":"mymod:crushing","ingredient":{"item":"minecraft:iron_ore"},"result":{"id":"mymod:iron_dust","count":2},"energy":400}"#;
        // `false` keeps the legacy loose parser in play; the file is retained either way.
        assert!(!content.read_extended_recipe("mymod:iron_dust", body));
        assert_eq!(content.custom_recipes.len(), 1);
        assert_eq!(content.custom_recipes[0].recipe_type, "mymod:crushing");
        assert_eq!(content.custom_recipes[0].raw_json, body);

        // A higher-priority pack replaces the lower copy by id instead of stacking.
        let higher = r#"{"type":"mymod:crushing","ingredient":{"item":"minecraft:raw_iron"},"result":{"id":"mymod:iron_dust","count":3},"energy":200}"#;
        assert!(!content.read_extended_recipe("mymod:iron_dust", higher));
        assert_eq!(content.custom_recipes.len(), 1);
        assert_eq!(content.custom_recipes[0].raw_json, higher);

        // A vanilla type never enters the custom store.
        let stonecutting = r#"{"type":"minecraft:stonecutting","ingredient":{"item":"minecraft:stone"},"result":{"id":"minecraft:slab","count":2}}"#;
        assert!(content.read_extended_recipe("minecraft:slab_from_stone", stonecutting));
        assert_eq!(content.custom_recipes.len(), 1);

        // The published store answers a per-type lookup.
        *custom_recipes().lock().unwrap_or_else(|e| e.into_inner()) =
            content.custom_recipes.clone();
        let found = custom_recipes_of_type("mymod:crushing");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "mymod:iron_dust");
        assert!(custom_recipes_of_type("mymod:pressing").is_empty());
        assert_eq!(
            custom_recipe_types(),
            vec![("mymod:crushing".to_string(), 1)]
        );
        custom_recipes()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
}

// ------------------------------------------------------------ w7_overlay ---
#[cfg(test)]
mod w7_datapack_overlay_tests {
    use super::*;
    use std::path::{Path, PathBuf};

    /// Same fresh-cwd fixture shape as `P5gDirectory`; the unique prefix keeps
    /// this suite's `datapacks/` tree from colliding with the others.
    struct W7Directory {
        path: PathBuf,
        previous: PathBuf,
    }

    impl W7Directory {
        fn enter(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "spine-w7-datapack-{name}-{}",
                std::process::id()
            ));
            std::fs::create_dir(&path).unwrap();
            let previous = std::env::current_dir().unwrap();
            std::env::set_current_dir(&path).unwrap();
            Self { path, previous }
        }
    }

    impl std::ops::Drop for W7Directory {
        fn drop(&mut self) {
            std::env::set_current_dir(&self.previous).unwrap();
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn write_pack_file(root: &Path, rel: &str, body: &str) {
        let file = root.join("datapacks").join(rel);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, body).unwrap();
    }

    const LAVENDER_BIOME: &str = r#"{
        "temperature": 0.8,
        "downfall": 0.9,
        "has_precipitation": true,
        "precipitation": "rain",
        "temperature_modifier": "none",
        "effects": {
            "sky_color": 8103167,
            "fog_color": 12638463,
            "water_color": 4159204,
            "water_fog_color": 329011,
            "grass_color": 8900331,
            "foliage_color": 6975546,
            "grass_color_modifier": "none"
        }
    }"#;

    #[test]
    fn w7_datapack_custom_biomes_exposes_climate_and_effects() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        let _dir = W7Directory::enter("custom-biomes");
        write_pack_file(
            std::path::Path::new("."),
            "custompack/data/custompack/worldgen/biome/lavender_valley.json",
            LAVENDER_BIOME,
        );
        // A vanilla-id override is not a custom registration — but that answer is
        // the base pack's dense biome registry, so the exclusion only exists once
        // `datapacks/vanilla` loaded. Without it `minecraft:plains` is a dynamic
        // registration like any other pack biome and the fixture would be pinning
        // the empty-registry path.
        let vanilla_biomes_loaded = !crate::worldgen::BIOME64.ids().is_empty();
        if vanilla_biomes_loaded {
            write_pack_file(
                std::path::Path::new("."),
                "custompack/data/minecraft/worldgen/biome/plains.json",
                r#"{"temperature":0.1,"downfall":0.0,"has_precipitation":true,"precipitation":"rain","effects":{"sky_color":7907327}}"#,
            );
        }
        // A second pack at higher priority replaces the first pack's body.
        write_pack_file(
            std::path::Path::new("."),
            "zzpack/data/custompack/worldgen/biome/lavender_valley.json",
            r#"{"temperature":0.7,"downfall":0.8,"has_precipitation":true,"precipitation":"snow","temperature_modifier":"frozen","effects":{"sky_color":111,"fog_color":222,"water_color":333,"water_fog_color":444,"grass_color":555,"foliage_color":666,"grass_color_modifier":"swamp"}}"#,
        );

        let biomes = datapack_custom_biomes();
        assert_eq!(biomes.len(), 1, "only the custom id registers: {biomes:?}");
        let biome = biomes.get("custompack:lavender_valley").expect("custom biome");
        // `zzpack` sorts after `custompack`, so its body wins the merge.
        assert_eq!(biome.temperature, 0.7);
        assert_eq!(biome.downfall, 0.8);
        assert_eq!(biome.precipitation, "snow");
        assert_eq!(biome.temperature_modifier, "frozen");
        assert!(biome.has_precipitation);
        assert_eq!(biome.sky_color, Some(111));
        assert_eq!(biome.fog_color, Some(222));
        assert_eq!(biome.water_color, Some(333));
        assert_eq!(biome.water_fog_color, Some(444));
        assert_eq!(biome.grass_color, Some(555));
        assert_eq!(biome.foliage_color, Some(666));
        assert_eq!(biome.grass_color_modifier, "swamp");
        assert!(biome.raw.contains("\"snow\""), "raw keeps pack bytes");
        if vanilla_biomes_loaded {
            assert!(!biomes.contains_key("minecraft:plains"));
        }
    }

    #[test]
    fn w7_datapack_density_function_and_biome_overlay_priority() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        let _dir = W7Directory::enter("overlay-priority");
        // Two packs define the same vanilla density_function id; the
        // alphabetically-later pack must win, exactly like every other
        // `worldgen/*` merge (`vanilla`/JAR stays the implicit bottom layer).
        write_pack_file(
            std::path::Path::new("."),
            "aa_low/data/minecraft/worldgen/density_function/overworld/sloped_cheese.json",
            r#"{"type":"minecraft:marker","marker":{"fallback":{"type":"minecraft:noise","noise":"minecraft:test","xz_scale":1.0,"y_scale":1.0},"xz_factor":1.0,"y_factor":1.0}}"#,
        );
        write_pack_file(
            std::path::Path::new("."),
            "zz_high/data/minecraft/worldgen/density_function/overworld/sloped_cheese.json",
            r#"{"type":"minecraft:zero"}"#,
        );
        write_pack_file(
            std::path::Path::new("."),
            "custompack/data/custompack/worldgen/density_function/probe.json",
            r#"{"type":"minecraft:y"}"#,
        );
        write_pack_file(
            std::path::Path::new("."),
            "custompack/data/custompack/worldgen/biome/lavender_valley.json",
            LAVENDER_BIOME,
        );

        let files = worldgen::Gen::dp_files("density_function");
        assert_eq!(
            files.get("minecraft:overworld/sloped_cheese").map(Vec::as_slice),
            Some(br#"{"type":"minecraft:zero"}"#.as_slice()),
            "the higher-priority pack's density_function wins"
        );
        assert_eq!(
            worldgen::Gen::dp_resource("worldgen/density_function", "custompack:probe", "json")
                .as_deref(),
            Some(br#"{"type":"minecraft:y"}"#.as_slice()),
            "custom-namespace density functions resolve through the overlay"
        );
        assert!(
            worldgen::Gen::dp_files("biome").contains_key("custompack:lavender_valley"),
            "custom-namespace biomes register into the worldgen biome inventory"
        );
    }
}

// -------------------------------------------- lane D2/D3 — pack layer ---
//
// `pack.mcmeta` `overlays` and `filter.block` are vanilla `OverlayMetadataSection`
// / `ResourceFilterSection` facts, and the three registries below are what was
// still missing from `dyn_registry_kind`. Each test pins the production fold —
// `PackResourceRules` + `DynamicDataRegistries::read_pack_entries` for an entry
// list (the archive shape) and `worldgen::Gen::dp_resource`/`dp_files` for a
// directory pack — not a private helper that only the test can reach.
#[cfg(test)]
mod d2_d3_pack_layer_tests {
    use super::*;
    use std::path::{Path, PathBuf};

    struct PackDirectory {
        path: PathBuf,
        previous: PathBuf,
    }

    impl PackDirectory {
        fn enter(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "spine-d2-datapack-{name}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir(&path).unwrap();
            let previous = std::env::current_dir().unwrap();
            std::env::set_current_dir(&path).unwrap();
            Self { path, previous }
        }
    }

    impl std::ops::Drop for PackDirectory {
        fn drop(&mut self) {
            std::env::set_current_dir(&self.previous).unwrap();
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn write_pack(rel: &str, body: &str) {
        let file = Path::new(".").join("datapacks").join(rel);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, body).unwrap();
    }

    fn pack_mcmeta(extra: &str) -> String {
        format!(r#"{{"pack":{{"pack_format":48}}{extra}}}"#)
    }

    const TRIM_GOLD: &str = r#"{"asset_name":"gold","description":{"translate":"trim_material.minecraft.gold"},"ingredient":"minecraft:gold_ingot","item_model_index":0.6}"#;

    fn trim_material_body(asset_name: &str) -> String {
        format!(
            r#"{{"asset_name":"{asset_name}","ingredient":"minecraft:gold_ingot"}}"#
        )
    }

    /// Overlay entries select the directory tree their `formats` range contains,
    /// and the *last declared* applicable entry wins — vanilla
    /// `CompositePackResources` searches `reverse(overlays) + primary`.
    #[test]
    fn d2_overlays_select_the_matching_data_tree() {
        let mcmeta = pack_mcmeta(
            r#","overlays":{"entries":[
                {"formats":[41,47],"directory":"v47"},
                {"formats":48,"directory":"v48"},
                {"formats":{"min_inclusive":48,"max_inclusive":48},"directory":"v48_last"}
            ]}"#,
        );
        // `overlaysForVersion` keeps declaration order and drops inapplicable
        // entries; a reader walks the slice in reverse.
        let rules =
            PackResourceRules::for_data_pack(Some(mcmeta.as_str()), DATAPACK_TARGET_PACK_FORMAT);
        assert_eq!(rules.overlays().join(","), "v48,v48_last");

        let entries: Vec<(String, String)> = [
            ("pack.mcmeta".to_string(), mcmeta.clone()),
            ("data/test/trim_material/base.json".to_string(), trim_material_body("root")),
            ("v47/data/test/trim_material/base.json".to_string(), trim_material_body("v47")),
            ("v48/data/test/trim_material/base.json".to_string(), trim_material_body("v48")),
            (
                "v48_last/data/test/trim_material/base.json".to_string(),
                trim_material_body("v48_last"),
            ),
            (
                "v47/data/test/instrument/out_of_range.json".to_string(),
                r#"{"sound_event":"minecraft:admire_goat_horn","use_duration":7.0,"range":256.0}"#.to_string(),
            ),
        ]
        .into_iter()
        .collect();
        let mut regs = DynamicDataRegistries::default();
        regs.read_pack_entries(Some(mcmeta.as_str()), &entries);

        assert_eq!(
            regs.trim_material["test:base"].asset_name, "v48_last",
            "the last declared applicable overlay beats the earlier ones and the root"
        );
        assert!(
            !regs.instrument.contains_key("test:out_of_range"),
            "an overlay whose formats range excludes 48 is not applicable"
        );
    }

    /// An overlay range that excludes the data pack format contributes nothing,
    /// so the pack's own `data/` file answers.
    #[test]
    fn d2_overlay_out_of_range_leaves_the_pack_root() {
        let mcmeta = pack_mcmeta(
            r#","overlays":{"entries":[{"formats":[41,47],"directory":"v47"}]}"#,
        );
        let entries: Vec<(String, String)> = [
            ("data/test/trim_material/base.json".to_string(), trim_material_body("root")),
            ("v47/data/test/trim_material/base.json".to_string(), trim_material_body("v47")),
        ]
        .into_iter()
        .collect();
        let mut regs = DynamicDataRegistries::default();
        regs.read_pack_entries(Some(mcmeta.as_str()), &entries);
        assert_eq!(regs.trim_material["test:base"].asset_name, "root");
        assert!(PackResourceRules::for_data_pack(Some(mcmeta.as_str()), DATAPACK_TARGET_PACK_FORMAT)
            .overlays()
            .is_empty());
    }

    /// A directory pack's overlay layers the worldgen readers too: the overlay
    /// `data/` tree answers `dp_resource` and the merged `dp_files` inventory,
    /// and the pack's own file stays reachable when nothing overrides it.
    #[test]
    fn d2_overlays_layer_worldgen_reads_for_directory_packs() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        let _dir = PackDirectory::enter("wg-overlay");
        write_pack(
            "ovl/pack.mcmeta",
            &pack_mcmeta(
                r#","overlays":{"entries":[
                    {"formats":[1,47],"directory":"v47"},
                    {"formats":48,"directory":"v48"}]}"#,
            ),
        );
        write_pack(
            "ovl/data/minecraft/worldgen/noise_settings/probe.json",
            r#"{"sea_level":63}"#,
        );
        write_pack(
            "ovl/v48/data/minecraft/worldgen/noise_settings/probe.json",
            r#"{"sea_level":32}"#,
        );
        write_pack(
            "ovl/v47/data/minecraft/worldgen/noise_settings/stale.json",
            r#"{"sea_level":1}"#,
        );
        write_pack(
            "ovl/v48/data/minecraft/worldgen/noise_settings/overlay_only.json",
            r#"{"sea_level":7}"#,
        );

        assert_eq!(
            worldgen::Gen::dp_resource(
                "worldgen/noise_settings",
                "minecraft:probe",
                "json"
            )
            .as_deref(),
            Some(br#"{"sea_level":32}"#.as_slice()),
            "the applicable overlay answers before the pack's own data/ tree"
        );
        let files = worldgen::Gen::dp_files("noise_settings");
        assert_eq!(
            files.get("minecraft:probe").map(Vec::as_slice),
            Some(br#"{"sea_level":32}"#.as_slice()),
            "the merged worldgen inventory sees the overlay layer"
        );
        assert!(
            files.contains_key("minecraft:overlay_only"),
            "an overlay-only entry registers like a root entry"
        );
        assert!(
            !files.contains_key("minecraft:stale"),
            "the out-of-range overlay's tree is invisible"
        );
    }

    /// `filter.block` hides a pack's own entry so the next-lower pack answers,
    /// in both the resource reader and the merged worldgen inventory.
    #[test]
    fn d2_filter_block_falls_through_to_the_lower_pack() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        let _dir = PackDirectory::enter("wg-filter");
        // `zz_hide` sorts above `aa_show`, so it would answer without its filter.
        write_pack(
            "zz_hide/pack.mcmeta",
            &pack_mcmeta(
                r#","filter":{"block":[{"namespace":"minecraft","path":"noise_settings/hidden"}]}"#,
            ),
        );
        write_pack(
            "zz_hide/data/minecraft/worldgen/noise_settings/hidden.json",
            r#"{"sea_level":7}"#,
        );
        write_pack(
            "aa_show/data/minecraft/worldgen/noise_settings/hidden.json",
            r#"{"sea_level":63}"#,
        );

        assert_eq!(
            worldgen::Gen::dp_resource("worldgen/noise_settings", "minecraft:hidden", "json")
                .as_deref(),
            Some(br#"{"sea_level":63}"#.as_slice()),
            "a hidden entry must not answer: the lower pack does"
        );
        assert_eq!(
            worldgen::Gen::dp_files("noise_settings")
                .get("minecraft:hidden")
                .map(Vec::as_slice),
            Some(br#"{"sea_level":63}"#.as_slice())
        );
    }

    /// `filter.block` is a vanilla `ResourceLocationPattern`: `Matcher.find`, not
    /// `matches`, with the namespace and path halves matched independently.
    #[test]
    fn d2_filter_block_uses_vanilla_find_semantics() {
        let filter = |body: &str| {
            let mcmeta = pack_mcmeta(body);
            PackResourceRules::for_data_pack(Some(mcmeta.as_str()), DATAPACK_TARGET_PACK_FORMAT)
        };
        // Unanchored: `recipe/` hits inside a longer path.
        let rules = filter(r#","filter":{"block":[{"path":"recipe/"}]}"#);
        assert!(rules.hides_data_path("data/minecraft/recipe/x.json"));
        assert!(!rules.hides_data_path("data/minecraft/advancement/y.json"));
        // Anchors still bind to the text ends.
        let anchored = filter(r#","filter":{"block":[{"path":"^noise_settings/exact$"}]}"#);
        assert!(anchored.hides_data_path("data/minecraft/noise_settings/exact.json"));
        assert!(!anchored.hides_data_path("data/minecraft/noise_settings/exact_more.json"));
        // Absent half = vanilla's always-true predicate, and the two sides may
        // come from different rules (`ResourceFilterSection` runs one `anyMatch`
        // per side), so a namespace-only plus a path-only rule hides everything.
        let split = filter(
            r#","filter":{"block":[{"namespace":"other"},{"path":"noise_settings/x"}]}"#,
        );
        assert!(split.hides_data_path("data/minecraft/noise_settings/x.json"));
        assert!(split.hides_data_path("data/other/noise_settings/x.json"));
        assert!(
            split.hides_data_path("data/minecraft/recipe/y.json"),
            "the namespace side is already satisfied by the path-only rule"
        );
        // A namespace-only rule is vanilla's namespace predicate plus an
        // always-true path predicate, so it hides everything in that namespace.
        let names_only = filter(r#","filter":{"block":[{"namespace":"minecraft"}]}"#);
        assert!(names_only.hides_data_path("data/minecraft/recipe/y.json"));
        assert!(!names_only.hides_data_path("data/other/recipe/y.json"));
        // No section at all hides nothing.
        assert!(!filter("").hides_data_path("data/minecraft/recipe/y.json"));
    }

    /// A bounded-regex or shape refusal is reported, never silently swallowed:
    /// the section is dropped, the metadata is marked invalid, and the message
    /// names the offending pattern.
    #[test]
    fn d2_pack_section_rejections_are_reported() {
        for directory in [".", "..", "a/b", "with space", ""] {
            let body = pack_mcmeta(&format!(
                r#","overlays":{{"entries":[{{"formats":48,"directory":"{directory}"}}]}}"#
            ));
            let m = PackMcmeta::parse(&body).unwrap();
            assert!(!m.valid, "directory {directory:?} must be rejected");
            assert!(m.overlays.is_empty(), "directory {directory:?}");
        }
        for section in [
            r#","overlays":{"entries":[{"directory":"d"}]}"#,
            r#","overlays":{"entries":[{"formats":48}]}"#,
            r#","overlays":{"entries":[{"formats":[48,41],"directory":"d"}]}"#,
            r#","overlays":{"entries":[{"formats":[48],"directory":"d"}]}"#,
            r#","overlays":{"entries":{"directory":"d"}}"#,
            r#","overlays":{}"#,
            r#","filter":{"block":[{"path":"["}]}"#,
            r#","filter":{"block":[{"path":48}]}"#,
            r#","filter":{"block":{}}"#,
            r#","filter":{}"#,
        ] {
            let m = PackMcmeta::parse(&pack_mcmeta(section)).unwrap();
            assert!(!m.valid, "{section}");
            assert!(m.overlays.is_empty() && m.filter.is_empty(), "{section}");
        }
        // The rejection names the refused pattern.
        let rule = jparse(br#"{"namespace":"ok","path":"[a"}"#).unwrap();
        let why = match PackLocationPattern::parse(&rule) {
            Ok(_) => panic!("a malformed path pattern must be rejected"),
            Err(why) => why,
        };
        assert!(why.contains("path") && why.contains("[a"), "{why}");
        // A `{m,n}` past MC_RE_MAX_REP is refused with the bound in the message.
        let over = jparse(format!(r#"{{"path":"a{{{}}}"}}"#, MC_RE_MAX_REP + 1).as_bytes()).unwrap();
        let why = match PackLocationPattern::parse(&over) {
            Ok(_) => panic!("a pattern over MC_RE_MAX_REP must be rejected"),
            Err(why) => why,
        };
        assert!(why.contains("path") && why.contains("bounded"), "{why}");
    }

    /// The three registries added to `dyn_registry_kind` load from either the
    /// singular 1.21 folder or the plural fallback, later packs win, and an
    /// entry the codec would reject is dropped.
    #[test]
    fn d3_trim_and_instrument_registries_load_and_override() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        let _dir = PackDirectory::enter("dyn-registries");
        write_pack("aa_low/pack.mcmeta", &pack_mcmeta(""));
        write_pack("aa_low/data/test/trim_material/gold.json", TRIM_GOLD);
        write_pack(
            "aa_low/data/test/trim_patterns/sentry.json",
            r#"{"asset_id":"test:sentry","decal":true,"description":{"translate":"trim_pattern.test.sentry"},"template_item":"minecraft:sentry_armor_trim_smithing_template"}"#,
        );
        write_pack(
            "aa_low/data/test/instrument/horn.json",
            r#"{"sound_event":"minecraft:ponder_goat_horn","use_duration":7.0,"range":256.0}"#,
        );
        // A later pack overrides the material and ships one broken instrument.
        write_pack("zz_high/pack.mcmeta", &pack_mcmeta(""));
        write_pack("zz_high/data/test/trim_material/gold.json", &trim_material_body("zz"));
        write_pack(
            "zz_high/data/test/instrument/broken.json",
            r#"{"use_duration":7.0,"range":256.0}"#,
        );

        let regs = load_dynamic_registries(Path::new("datapacks"));
        assert_eq!(
            regs.trim_material["test:gold"].asset_name, "zz",
            "the later pack overrides the earlier one"
        );
        assert_eq!(
            regs.trim_material["test:gold"].ingredient, "minecraft:gold_ingot"
        );
        let pattern = &regs.trim_pattern["test:sentry"];
        assert_eq!(pattern.asset_id, "test:sentry");
        assert_eq!(
            pattern.template_item,
            "minecraft:sentry_armor_trim_smithing_template"
        );
        assert!(pattern.decal, "the plural `trim_patterns` folder loads");
        let horn = &regs.instrument["test:horn"];
        assert_eq!(horn.sound_event, "minecraft:ponder_goat_horn");
        assert_eq!(horn.use_duration, 7.0);
        assert_eq!(horn.range, 256.0);
        assert!(
            !regs.instrument.contains_key("test:broken"),
            "an instrument without a sound_event is dropped, not defaulted"
        );

        // A DPC1 warm reload must not lose them: the snapshot round trip
        // re-reads each entry body through `read_entry`.
        let snapshot = Dpc1Snapshot {
            dynamic: regs,
            ..Dpc1Snapshot::default()
        };
        let bytes = dpc1_encode(&snapshot).expect("snapshot encodes");
        let back = dpc1_decode(&bytes).expect("snapshot decodes");
        assert_eq!(back.dynamic.trim_material["test:gold"].asset_name, "zz");
        assert_eq!(back.dynamic.trim_pattern["test:sentry"].asset_id, "test:sentry");
        assert_eq!(
            back.dynamic.instrument["test:horn"].sound_event,
            "minecraft:ponder_goat_horn"
        );
    }
}

// ---------------------------------------------------------------------------
// Pinned block/item behaviour facts (`assets/block_behaviour_facts_1211.json`).
//
// Vanilla owns these facts in code, not in a datapack: `BlockBehaviour.Properties
// .pushReaction(...)`/`.instrument(...)`/`.friction(...)`, `BlockStateBase.isSignalSource()`
// and the redstone device classes, the `BlockEntityType`
// valid-block sets, the `Container` a block entity type creates, the `FoodProperties`
// an item's `food` component default carries, `ComposterBlock.COMPOSTABLES` and
// `AbstractFurnaceBlockEntity.getFuel()`. The server used to spell each of them as a
// hand-written Rust table, which is the defect class the data-driven rule targets: a
// partial copy cannot fail, it just answers wrongly for the blocks it forgot.
//
// `tools/block_behaviour_facts.py` reads them from the pinned jar's live registries
// and writes `assets/block_behaviour_facts_1211.json`; this loader is the only reader.
// Rows are keyed by bare registry name (`oak_planks`, not `minecraft:oak_planks`), the
// spelling every consumer here already has.
static BLOCK_BEHAVIOUR_FACTS: OnceLock<Option<BlockBehaviourFacts>> = OnceLock::new();

/// The generator, pinned in the artifact header so a hand-written or stale file is
/// rejected instead of being read as data.
const BEHAVIOUR_FACTS_GENERATOR: &str = "tools/block_behaviour_facts.py";
/// Format and extractor versions the loader understands. The `friction`,
/// `openSound`/`closeSound`, `redstoneComponent`, `suspiciousStewEffects`, `walkPathLand` and
/// `placementFacing` columns are additive — a row without them still loads and answers the
/// builder default, "no sound", "not a redstone device", "no suspicious stew effect", "no
/// pathfinding answer" and "no placement facing" — so `format` stays 1; `extractor_version`
/// moves with each column so an artifact written before one existed cannot pass as one whose
/// every block carries it. The four `v8` top-level sections (`basalt_columns_cannot_place_on`,
/// `blackstone_replacements`, `boss_bar_colors`, `chat_formattings`) are not additive: they are
/// the whole table a consumer asks for, so a document without them is rejected rather than
/// answering an empty list that would silently change a feature, a processor or a command.
const BEHAVIOUR_FACTS_FORMAT: u64 = 1;
const BEHAVIOUR_FACTS_EXTRACTOR_VERSION: u64 = 8;
/// The 1.21.1 server jar every fact was read from, the same digest
/// `tools/vanilla_java.py` pins.
const BEHAVIOUR_FACTS_JAR_SHA1: &str = "59353fb40c36d304f2035d51e7d6e6baa98dc05c";
const BEHAVIOUR_FACTS_MINECRAFT: &str = "1.21.1";
/// Artifact stem; the pack's version tag is appended, so `MEGU_VERSION_DIR` selects a
/// matching file the same way `block_registry`'s pack files do (`blocks_1211.json` /
/// `blocks.json` -> `block_behaviour_facts_1211.json` / `block_behaviour_facts.json`).
const BEHAVIOUR_FACTS_STEM: &str = "block_behaviour_facts";

/// `BlockBehaviour.Properties`' own friction default, the answer for a block the artifact
/// carries no value for (a row written before the column, or a block outside the vanilla
/// registry). The physics crate already owns that number, so this names it instead of
/// repeating the literal.
const BEHAVIOUR_FACTS_DEFAULT_FRICTION: f32 =
    megu_core::vanilla_physics::VANILLA_GROUND_FRICTION_DEFAULT;

/// The per-block behaviour facts a consumer needs, in the artifact's own vocabulary.
pub(crate) struct BlockBehaviourFact {
    /// `BlockStateBase.getPistonPushReaction()`, lower-case (`normal`, `destroy`,
    /// `block`, `push_only`, `ignore`).
    pub(crate) push_reaction: &'static str,
    /// `BlockStateBase.instrument()`, the vanilla `NoteBlockInstrument` serialized name.
    pub(crate) instrument: &'static str,
    /// The `BlockEntityType` registry id that lists this block, if any.
    pub(crate) block_entity_type: Option<&'static str>,
    /// `Container.getContainerSize()` of that block entity, or 0 when it is not a
    /// `Container` (a beacon or a campfire has a block entity and slots but is not a
    /// `Container`, which is the question the container paths ask).
    pub(crate) container_slots: u16,
    /// `BlockBehaviour.getFriction()`: the ground friction `Entity.move` multiplies the
    /// horizontal delta by. `None` only when the row predates the column, which
    /// [`BlockBehaviourFacts::friction_of`] answers with the builder default.
    pub(crate) friction: Option<f32>,
    /// The `BlockSetType`/`WoodType` sound `DoorBlock`/`TrapDoorBlock`/
    /// `FenceGateBlock.neighborChanged` plays when `OPEN` flips on — bare
    /// sound-event id, `None` for every other block.
    pub(crate) open_sound: Option<&'static str>,
    /// The matching `OPEN -> false` sound.
    pub(crate) close_sound: Option<&'static str>,
    /// The block participates in redstone: `BlockStateBase.isSignalSource()` answered true,
    /// or the block is a member of one of the jar's redstone device classes (door, trapdoor,
    /// fence gate, piston, rail, bulb, hopper, dispenser/dropper, crafter, note block, TNT,
    /// lamp, bell, tripwire, structure block, command blocks, big dripleaf). A container a
    /// comparator can read but nothing else reacts to (`chest`, `barrel`, `furnace`, ...) is
    /// not a device, so its placement does not wake a redstone pass.
    pub(crate) redstone_component: bool,
    /// `SuspiciousEffectHolder.getSuspiciousEffects()`: what the suspicious-stew recipe copies
    /// into the bowl. `None` for a block that is not an effect holder (and for a row written
    /// before the column existed), which is the answer the recipe's own input test asks.
    pub(crate) suspicious_stew_effects: Option<&'static [StewEffect]>,
    /// The rule that reproduces `BlockStateBase.isPathfindable(PathComputationType.LAND)` for
    /// every state of the block — the predicate `WalkNodeEvaluator.getPathTypeFromState` asks
    /// last. `None` only when the row predates the column.
    pub(crate) walk_path_land: Option<WalkPathLand>,
    /// How `Block.getStateForPlacement(BlockPlaceContext)` derives `FACING`, or `None` when the
    /// block's default state carries no `facing` property (and for a row written before the
    /// column existed).
    pub(crate) placement_facing: Option<PlacementFacing>,
    /// `BlockStateBase.canBeReplaced()`: whether a placement may overwrite this cell (air, the
    /// three air kinds, the fluids, the grasses, ferns and seagrasses, fire, snow, vines, glow
    /// lichen, the light block, `structure_void` and the roots). `false` for a row written
    /// before the column, which is the answer "this cell is occupied" that a placement may act
    /// on rather than a signal to overwrite an occupied vanilla cell.
    pub(crate) can_be_replaced: bool,
    /// Membership of vanilla's falling-block class (`FallingBlock`): sand, red sand, gravel,
    /// the three anvils, the 16 concrete powders and the dragon egg. `suspicious_sand` and
    /// `suspicious_gravel` are `BrushableBlock`s and do not fall, so a consumer that spelled
    /// them as falling blocks was reading a class fact wrong rather than missing one.
    pub(crate) is_falling_block: bool,
    /// `BlockStateBase.isRedstoneConductor(EmptyBlockGetter.INSTANCE, origin)` on the block's
    /// default state: the full cube a signal crosses, which glass, tinted glass, glowstone, a
    /// sea lantern, ice, TNT, a piston, a beacon and an observer are not.
    ///
    /// `None` only for a row written before the column. A consumer keeps the builder default
    /// (`blocksMotion && isCollisionShapeFullBlock`) in that case, which is why absence must not
    /// collapse into `false`: a stale artifact would then claim stone conducts nothing.
    pub(crate) is_redstone_conductor: Option<bool>,
    /// `BlockStateBase.isSolidRender(EmptyBlockGetter.INSTANCE, origin)` on the block's default
    /// state: the solid full-cube renderer, which glass, chain, a lantern, a ladder, a hopper, a
    /// cauldron, an anvil, a conduit, a lily pad, bamboo, a sea pickle and scaffolding are not.
    /// `None` for a row written before the column, for the same reason as the conductor.
    pub(crate) is_solid_render: Option<bool>,
    /// `BlockStateBase.isSuffocating(EmptyBlockGetter.INSTANCE, origin)` on the block's default
    /// state: the block an entity suffocates inside. `false` for a row written before the
    /// column, which is the answer a suffocation gate must not act on for a cell it cannot
    /// prove.
    pub(crate) is_suffocating: bool,
    /// `FireBlock.getIgniteOdds`/`getBurnOdds` for the default state: the `(ignite, burn)`
    /// chances `FireBlock.setFlammable` installed (TNT `(15, 100)`, planks `(5, 20)`, wool
    /// `(30, 60)`), or `None` when the block neither ignites nor burns.
    pub(crate) fire_odds: Option<(u16, u16)>,
    /// `BlockBehaviour.blocksMotion()` on the block's default state: whether the block stops a
    /// moving entity. Vanilla's builder default is `true`, and the shape formula
    /// (`!collisionShape.isEmpty()`) is what a synthesizer can only approximate, because a
    /// ladder, a lily pad, snow, a sign, bamboo, a sea pickle, scaffolding, an azalea and a
    /// carpet have a collision box and answer `false`.
    pub(crate) blocks_motion: bool,
    /// `StructurePiece.SHAPE_CHECK_BLOCKS.contains(state.getBlock())`: the blocks whose
    /// `StructurePiece.placeBlock` marks the cell for post-processing, so the owning chunk
    /// recomputes the connection shape when it is promoted. Exactly eleven `Blocks` identities,
    /// so a consumer that read a tag (`#minecraft:fences` holds the newer woods this set
    /// deliberately omits) would broaden the predicate.
    pub(crate) shape_check_block: bool,
    /// `BlockBehaviour.updateShape` is **not** the identity for this block: something in the
    /// block's class graph specializes the neighbour update, or overrides `canSurvive` in a way
    /// that makes the update observable. The negation is the sound fast-skip for a shape pass —
    /// a block whose `updateShape` is the identity cannot answer differently.
    pub(crate) overrides_update_shape: bool,
    /// Membership of `RandomizableContainer`: the block entity `setBlockEntityLootTable`
    /// fills by spending a `nextLong` for its `LootTableSeed`. A furnace and a brewing stand are
    /// containers that spend no draw; `decorated_pot` and `hopper` are not containers in the
    /// `Container` sense but do spend one.
    pub(crate) randomizable_container: bool,
    /// Membership of `SpawnUtil`'s legacy iron-golem floor blacklist: the blocks
    /// `!state.is(COBWEB|...)` and the `instanceof StainedGlassPaneBlock|StainedGlassBlock|
    /// LeavesBlock` exclusions fold into one per-block answer, which is a class fact no block
    /// tag spans.
    pub(crate) legacy_iron_golem_floor_blocked: bool,
}

/// One `SuspiciousStewEffects.Entry`: a `MobEffect` registry id (bare, no namespace) and the
/// effect's duration in game ticks.
pub(crate) struct StewEffect {
    pub(crate) effect: &'static str,
    pub(crate) duration: i32,
}

/// The `walkPathLand` column's rule vocabulary. Each variant reproduces
/// `BlockStateBase.isPathfindable(PathComputationType.LAND)` for every state of one block, so a
/// caller answers the predicate from one rule instead of a per-state copy of a boolean.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WalkPathLand {
    /// Every state of the block answers the same.
    Constant(bool),
    /// The answer is this boolean property's value: doors, trapdoors and fence gates answer
    /// their `open` state.
    Property(&'static str),
    /// The answer is `value < below` on this integer property: snow answers `layers < 5`.
    Below { property: &'static str, below: u8 },
}

/// The `placementFacing` column's vocabulary: how the block's own
/// `getStateForPlacement` derives `FACING` from the placement context, measured by probing
/// three horizontal directions against all six clicked faces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlacementFacing {
    /// The opposite of the player's horizontal direction (a furnace, a lectern, glazed
    /// terracotta).
    OppositeHorizontal,
    /// The player's horizontal direction itself (stairs, doors, fence gates, a decorated pot).
    Horizontal,
    /// That direction rotated clockwise (an anvil).
    RightHorizontal,
    /// That direction rotated counter-clockwise.
    LeftHorizontal,
    /// The clicked face (a shulker box).
    ClickedFace,
    /// The nearest looking direction, flipped (a dispenser, a piston, a barrel).
    VerticalUp,
    /// The nearest looking direction, unflipped (an observer).
    VerticalDown,
    /// One absolute direction whatever the context, and a block no player places (a piston
    /// head).
    Fixed(&'static str),
    /// A formula the vocabulary does not name (a hopper flips the clicked face except on the
    /// top face, which is the horizontal direction).
    ProbeDependent,
    /// The block answered no placement state.
    NoState,
}

impl PlacementFacing {
    /// The artifact token for this answer, or `None` for a token outside the vocabulary (which
    /// a reader treats as "no fact" rather than as one of the answers).
    fn from_token(token: &str) -> Option<PlacementFacing> {
        Some(match token {
            "opposite_horizontal" => PlacementFacing::OppositeHorizontal,
            "horizontal" => PlacementFacing::Horizontal,
            "right_horizontal" => PlacementFacing::RightHorizontal,
            "left_horizontal" => PlacementFacing::LeftHorizontal,
            "clicked_face" => PlacementFacing::ClickedFace,
            "vertical_up" => PlacementFacing::VerticalUp,
            "vertical_down" => PlacementFacing::VerticalDown,
            "fixed_north" => PlacementFacing::Fixed("north"),
            "fixed_south" => PlacementFacing::Fixed("south"),
            "fixed_east" => PlacementFacing::Fixed("east"),
            "fixed_west" => PlacementFacing::Fixed("west"),
            "fixed_up" => PlacementFacing::Fixed("up"),
            "fixed_down" => PlacementFacing::Fixed("down"),
            "probe_dependent" => PlacementFacing::ProbeDependent,
            "none" => PlacementFacing::NoState,
            _ => return None,
        })
    }
}

/// The per-item behaviour facts a consumer needs.
pub(crate) struct ItemBehaviourFact {
    /// `FoodProperties.nutrition()`; 0 for a non-food item.
    pub(crate) nutrition: u8,
    /// `FoodProperties.saturation()`, already `nutrition * modifier * 2`.
    pub(crate) saturation: f32,
    /// `ComposterBlock.COMPOSTABLES`' chance for the item.
    pub(crate) composter_chance: Option<f32>,
    /// `AbstractFurnaceBlockEntity.getFuel()`'s single-item value. Tag-driven fuel is
    /// resolved by the caller from the loaded item tags, exactly like vanilla.
    pub(crate) burn_ticks: i32,
}

/// The loaded artifact: bare-name lookups for both sections, plus the four document-level
/// tables vanilla keeps in a class initializer rather than in a datapack.
pub(crate) struct BlockBehaviourFacts {
    blocks: std::collections::HashMap<&'static str, BlockBehaviourFact>,
    items: std::collections::HashMap<&'static str, ItemBehaviourFact>,
    /// `BasaltColumnsFeature.CANNOT_PLACE_ON`, as `minecraft:`-prefixed block ids.
    basalt_columns_cannot_place_on: std::collections::HashSet<&'static str>,
    /// `BlackstoneReplaceProcessor`'s `ImmutableMap<Block, Block>`, input id -> replacement id,
    /// both `minecraft:`-prefixed.
    blackstone_replacements: std::collections::HashMap<&'static str, &'static str>,
    /// `BossBarColor.values()` in ordinal order: the wire id is the index, the name is the
    /// enum's `StringRepresentable` spelling.
    boss_bar_colors: Vec<&'static str>,
    /// `ChatFormatting.values()` in ordinal order: the id is the index and the name is the
    /// serialized spelling (lower case, non-letters stripped).
    chat_formattings: Vec<&'static str>,
}

impl BlockBehaviourFacts {
    /// The facts for a block id, bare or `minecraft:`-prefixed. A name outside the
    /// `minecraft` namespace is a modded block and has no vanilla fact.
    pub(crate) fn block(&self, name: &str) -> Option<&BlockBehaviourFact> {
        self.blocks.get(behaviour_fact_key(name)?)
    }

    /// The facts for an item id, bare or `minecraft:`-prefixed.
    pub(crate) fn item(&self, name: &str) -> Option<&ItemBehaviourFact> {
        self.items.get(behaviour_fact_key(name)?)
    }

    /// `BlockBehaviour.getFriction()` for a block id, bare or `minecraft:`-prefixed,
    /// answering only what the artifact extracted.
    ///
    /// `None` means the artifact has no value for this block: a row written before the
    /// `friction` column existed, or an id outside the vanilla registry. Callers that need
    /// a number use [`Self::friction_of`]; callers that must not silently substitute the
    /// default (for example one that logs a missing fact) ask here.
    pub(crate) fn explicit_friction_of(&self, name: &str) -> Option<f32> {
        self.block(name).and_then(|fact| fact.friction)
    }

    /// `BlockBehaviour.getFriction()` for a block id, with `BlockBehaviour.Properties`'
    /// own default for a block the artifact carries no value for.
    ///
    /// Vanilla reads this from the block the entity stands on (`Entity.move`), so every
    /// caller already has the block; the default covers a modded block and a stale
    /// artifact, never a vanilla block that loaded successfully.
    pub(crate) fn friction_of(&self, name: &str) -> f32 {
        self.explicit_friction_of(name)
            .unwrap_or(BEHAVIOUR_FACTS_DEFAULT_FRICTION)
    }

    /// Whether the block participates in redstone, for a block id that is bare or
    /// `minecraft:`-prefixed.
    ///
    /// `false` means the artifact has no device fact for the id: a modded block (the
    /// artifact only carries vanilla blocks), or a block that is not a redstone source,
    /// conductor, diode or reactive device. Callers use this to decide whether a block
    /// write can move a redstone network, so a block the artifact does not carry — and a
    /// missing artifact — must answer `false` rather than waking a pass for every edit.
    pub(crate) fn is_redstone_component(&self, name: &str) -> bool {
        self.block(name).is_some_and(|fact| fact.redstone_component)
    }

    /// `SuspiciousEffectHolder.getSuspiciousEffects()` for a block id that is bare or
    /// `minecraft:`-prefixed: the effect list the suspicious-stew recipe copies into the bowl.
    ///
    /// `None` means the block is not an effect holder (or the artifact predates the column), and
    /// that is exactly the answer the recipe's input test asks — a mushroom, a bowl or a modded
    /// block is not a flower.
    pub(crate) fn suspicious_stew_effects(&self, name: &str) -> Option<&'static [StewEffect]> {
        self.block(name).and_then(|fact| fact.suspicious_stew_effects)
    }

    /// The rule that reproduces `BlockStateBase.isPathfindable(PathComputationType.LAND)` for
    /// every state of the block, or `None` for an id outside the artifact.
    ///
    /// A caller needs the rule rather than a value because three vanilla families answer their
    /// states differently: doors, trapdoors and fence gates answer their `open` property and snow
    /// answers `layers < 5`. Both come out of the artifact, so the caller carries no formula.
    pub(crate) fn walk_path_land(&self, name: &str) -> Option<WalkPathLand> {
        self.block(name).and_then(|fact| fact.walk_path_land)
    }

    /// How the block's `getStateForPlacement` derives `FACING`, or `None` when the block has no
    /// `facing` property or the artifact predates the column.
    pub(crate) fn placement_facing(&self, name: &str) -> Option<PlacementFacing> {
        self.block(name).and_then(|fact| fact.placement_facing)
    }

    /// `BlockStateBase.canBeReplaced()` for a block id that is bare or `minecraft:`-prefixed:
    /// whether a placement may overwrite the cell.
    ///
    /// `false` means the artifact carries no replaceable fact for the id — a modded block (the
    /// artifact only carries vanilla blocks), a block outside the vanilla registry, or a missing
    /// artifact — and "occupied" is the answer a placement may act on: an unproven cell is never
    /// overwritten.
    pub(crate) fn can_be_replaced(&self, name: &str) -> bool {
        self.block(name).is_some_and(|fact| fact.can_be_replaced)
    }

    /// Membership of vanilla's falling-block class, for a block id that is bare or
    /// `minecraft:`-prefixed. `false` for a block the artifact does not carry (a modded block)
    /// and for a vanilla block outside the class, exactly like the registry's own default.
    pub(crate) fn is_falling_block(&self, name: &str) -> bool {
        self.block(name).is_some_and(|fact| fact.is_falling_block)
    }

    /// `BlockStateBase.isRedstoneConductor(...)` on the block's default state, or `None` when the
    /// block is not in the artifact (a modded block, or a missing artifact).
    ///
    /// A caller needs the distinction because vanilla overrides the builder default
    /// (`blocksMotion && isCollisionShapeFullBlock`) *per block* to always (mud, soul sand) or
    /// never (glass, ice, a beacon, ...), and the answer for a shape-varying block — a slab's
    /// `type=double` half, a piston's `extended` head — is still the state formula. `Some` that
    /// differs from the default state's formula is that override; `Some` that agrees means the
    /// formula answers every state.
    pub(crate) fn redstone_conductor_of(&self, name: &str) -> Option<bool> {
        self.block(name).and_then(|fact| fact.is_redstone_conductor)
    }

    /// `BlockStateBase.isSolidRender(...)` on the block's default state, or `None` when the block
    /// is not in the artifact. Same `Some`/`None` contract as [`Self::redstone_conductor_of`]:
    /// the caller compares the answer against the shape formula so snow's `layers` and a slab's
    /// `type` keep answering their own state.
    pub(crate) fn solid_render_of(&self, name: &str) -> Option<bool> {
        self.block(name).and_then(|fact| fact.is_solid_render)
    }

    /// `BlockStateBase.isSuffocating(...)` on the block's default state; `false` for a block the
    /// artifact does not carry, the answer that never suffocates a cell it cannot prove.
    pub(crate) fn is_suffocating(&self, name: &str) -> bool {
        self.block(name).is_some_and(|fact| fact.is_suffocating)
    }

    /// `FireBlock.getIgniteOdds`/`getBurnOdds` for the block's default state, or `None` when the
    /// block neither ignites nor burns (and for an id outside the artifact).
    pub(crate) fn fire_odds(&self, name: &str) -> Option<(u16, u16)> {
        self.block(name).and_then(|fact| fact.fire_odds)
    }

    /// `BlockBehaviour.blocksMotion()` for a block id, bare or `minecraft:`-prefixed, or `None`
    /// when the id is outside the artifact.
    ///
    /// The distinction the caller needs is `None` versus `Some(false)`: a modded block (and a
    /// missing artifact) has no vanilla answer, so a synthesizer that must produce *some* motion
    /// flag keeps its collision-shape guess, while a vanilla block answers the class fact that no
    /// shape formula reproduces.
    pub(crate) fn blocks_motion_of(&self, name: &str) -> Option<bool> {
        self.block(name).map(|fact| fact.blocks_motion)
    }

    /// `StructurePiece.SHAPE_CHECK_BLOCKS.contains(state.getBlock())`; `false` for an id outside
    /// the artifact, which is the answer "this block's placement marks nothing".
    pub(crate) fn shape_check_block(&self, name: &str) -> bool {
        self.block(name).is_some_and(|fact| fact.shape_check_block)
    }

    /// Whether `BlockBehaviour.updateShape` is something other than the identity for this block,
    /// or `None` for an id outside the artifact. A shape fast-skip reads this as
    /// `!overrides_update_shape_of(name)`, so absence must stay distinguishable from `false`.
    pub(crate) fn overrides_update_shape_of(&self, name: &str) -> Option<bool> {
        self.block(name).map(|fact| fact.overrides_update_shape)
    }

    /// Membership of `RandomizableContainer`; `false` for an id outside the artifact, the answer
    /// that spends no `LootTableSeed` draw for a block the data cannot name.
    pub(crate) fn is_randomizable_container(&self, name: &str) -> bool {
        self.block(name).is_some_and(|fact| fact.randomizable_container)
    }

    /// Whether `SpawnUtil`'s legacy iron-golem floor test rejects this block, or `None` for an id
    /// outside the artifact. A caller folds `None` into `false` — the direction that keeps a spawn
    /// attempt alive rather than dropping it for a block the data does not carry.
    pub(crate) fn legacy_iron_golem_floor_blocked(&self, name: &str) -> Option<bool> {
        self.block(name).map(|fact| fact.legacy_iron_golem_floor_blocked)
    }

    /// `BasaltColumnsFeature.CANNOT_PLACE_ON.contains(block)`, for a block id bare or
    /// `minecraft:`-prefixed.
    pub(crate) fn basalt_columns_cannot_place_on(&self, name: &str) -> bool {
        match document_table_key(name) {
            Some(key) => self.basalt_columns_cannot_place_on.contains(key),
            None => false,
        }
    }

    /// `BlackstoneReplaceProcessor`'s replacement for a block id, bare or
    /// `minecraft:`-prefixed, as the canonical `minecraft:` id the map stores.
    pub(crate) fn blackstone_replacement(&self, name: &str) -> Option<&str> {
        self.blackstone_replacements
            .get(document_table_key(name)?)
            .copied()
    }

    /// The `BossBarColor` ordinal for a serialized name, i.e. the id the `boss_event` packet
    /// carries.
    pub(crate) fn boss_bar_color_id(&self, name: &str) -> Option<u8> {
        let index = self.boss_bar_colors.iter().position(|color| *color == name)?;
        u8::try_from(index).ok()
    }

    /// The `ChatFormatting` id for a serialized name — the bare spelling a
    /// `/team modify <team> color <value>` argument and a `TeamColor` NBT string both use.
    pub(crate) fn chat_formatting_id(&self, name: &str) -> Option<i32> {
        let index = self.chat_formattings.iter().position(|format| *format == name)?;
        i32::try_from(index).ok()
    }

    /// The serialized `ChatFormatting` name for an id, or `None` for an id past the end.
    pub(crate) fn chat_formatting_name(&self, id: usize) -> Option<&str> {
        self.chat_formattings.get(id).copied()
    }

    /// Parse one artifact document. Header fields are checked here, not at the call
    /// site, so every consumer gets the same fail-closed answer.
    fn parse(bytes: &[u8]) -> Result<BlockBehaviourFacts, String> {
        let doc = jparse(bytes).ok_or("not a JSON document")?;
        if crate::json::jnum(&doc, "format") != Some(BEHAVIOUR_FACTS_FORMAT as f64) {
            return Err(format!("format {:?} != {BEHAVIOUR_FACTS_FORMAT}",
                               crate::json::jnum(&doc, "format")));
        }
        if crate::json::jnum(&doc, "extractor_version") != Some(BEHAVIOUR_FACTS_EXTRACTOR_VERSION as f64) {
            return Err(format!("extractor_version {:?} != {BEHAVIOUR_FACTS_EXTRACTOR_VERSION}",
                               crate::json::jnum(&doc, "extractor_version")));
        }
        if crate::json::jstr(&doc, "generated_by").as_deref() != Some(BEHAVIOUR_FACTS_GENERATOR) {
            return Err(format!("generated_by {:?} != {BEHAVIOUR_FACTS_GENERATOR}",
                               crate::json::jstr(&doc, "generated_by")));
        }
        if crate::json::jstr(&doc, "minecraft").as_deref() != Some(BEHAVIOUR_FACTS_MINECRAFT) {
            return Err(format!("minecraft {:?} != {BEHAVIOUR_FACTS_MINECRAFT}",
                               crate::json::jstr(&doc, "minecraft")));
        }
        if crate::json::jstr(&doc, "jar_sha1").as_deref() != Some(BEHAVIOUR_FACTS_JAR_SHA1) {
            return Err("jar_sha1 is not the pinned 1.21.1 server jar".to_string());
        }
        let mut blocks = std::collections::HashMap::new();
        for row in crate::json::jarr(&doc, "blocks").ok_or("no blocks array")? {
            let name = behaviour_text(row, "name").ok_or("block row without a name")?;
            let push_reaction =
                behaviour_text(row, "pushReaction").ok_or("block row without pushReaction")?;
            let instrument =
                behaviour_text(row, "instrument").ok_or("block row without instrument")?;
            let slots = behaviour_number(row, "containerSlots")
                .ok_or("block row without containerSlots")?;
            if !(0.0..=64.0).contains(&slots) || slots.fract() != 0.0 {
                return Err(format!("{name}: containerSlots {slots} out of range"));
            }
            // `friction` is additive: a row written before the column existed answers
            // `None` and the accessor supplies the builder default. A present value is
            // held to the vanilla range instead of being clamped.
            let friction = match behaviour_number(row, "friction") {
                Some(value) if (0.0..=1.0).contains(&value) => Some(value as f32),
                Some(value) => return Err(format!("{name}: friction {value} out of range")),
                None => None,
            };
            let fact = BlockBehaviourFact {
                push_reaction: leak_str(push_reaction),
                instrument: leak_str(instrument),
                block_entity_type: behaviour_text(row, "blockEntityType").map(leak_str),
                container_slots: slots as u16,
                friction,
                open_sound: behaviour_text(row, "openSound").map(leak_str),
                close_sound: behaviour_text(row, "closeSound").map(leak_str),
                // Additive like `friction`: a row written before the column existed answers
                // `false`, which is the answer for "not a vanilla redstone device" that a
                // consumer may act on, never a signal to wake a pass.
                redstone_component: crate::json::jbool(row, "redstoneComponent", false),
                suspicious_stew_effects: behaviour_stew_effects(row, "suspiciousStewEffects")
                    .map_err(|error| format!("{name}: {error}"))?,
                walk_path_land: behaviour_walk_path_land(row, "walkPathLand")
                    .map_err(|error| format!("{name}: {error}"))?,
                placement_facing: behaviour_placement_facing(row, "placementFacing")
                    .map_err(|error| format!("{name}: {error}"))?,
                // Additive like `friction`: a row written before the column existed answers
                // `false` (or `None` for the two predicates whose absence must keep the shape
                // formula authoritative). Neither answer can invert a vanilla block.
                can_be_replaced: crate::json::jbool(row, "canBeReplaced", false),
                is_falling_block: crate::json::jbool(row, "isFallingBlock", false),
                is_redstone_conductor: behaviour_flag(row, "isRedstoneConductor", &name)?,
                is_solid_render: behaviour_flag(row, "isSolidRender", &name)?,
                is_suffocating: crate::json::jbool(row, "isSuffocating", false),
                fire_odds: behaviour_fire_odds(row, "fireOdds")
                    .map_err(|error| format!("{name}: {error}"))?,
                // The `v8` class predicates. Additive like `friction`: a row written before the
                // columns existed answers `false`, which for `blocksMotion` is the conservative
                // "does not stop an entity" and for the other four is the answer "the class fact
                // is not true of this block".
                blocks_motion: crate::json::jbool(row, "blocksMotion", false),
                shape_check_block: crate::json::jbool(row, "shapeCheckBlock", false),
                overrides_update_shape: crate::json::jbool(row, "overridesUpdateShape", false),
                randomizable_container: crate::json::jbool(row, "randomizableContainer", false),
                legacy_iron_golem_floor_blocked: crate::json::jbool(
                    row,
                    "legacyIronGolemFloorBlocked",
                    false,
                ),
            };
            if blocks.insert(leak_str(name), fact).is_some() {
                return Err("artifact repeats a block name".to_string());
            }
        }
        let mut items = std::collections::HashMap::new();
        for row in crate::json::jarr(&doc, "items").ok_or("no items array")? {
            let name = behaviour_text(row, "name").ok_or("item row without a name")?;
            let nutrition = behaviour_number(row, "nutrition")
                .ok_or("item row without nutrition")?;
            let saturation = behaviour_number(row, "saturation")
                .ok_or("item row without saturation")?;
            let burn = behaviour_number(row, "burnTicks").ok_or("item row without burnTicks")?;
            if !(0.0..=255.0).contains(&nutrition) || nutrition.fract() != 0.0 {
                return Err(format!("{name}: nutrition {nutrition} out of range"));
            }
            if !(0.0..=100_000.0).contains(&burn) || burn.fract() != 0.0 {
                return Err(format!("{name}: burnTicks {burn} out of range"));
            }
            let fact = ItemBehaviourFact {
                nutrition: nutrition as u8,
                saturation: saturation as f32,
                composter_chance: behaviour_number(row, "composterChance")
                    .map(|chance| chance as f32),
                burn_ticks: burn as i32,
            };
            if items.insert(leak_str(name), fact).is_some() {
                return Err("artifact repeats an item name".to_string());
            }
        }
        if blocks.is_empty() || items.is_empty() {
            return Err("artifact section is empty".to_string());
        }
        // The four `v8` document tables are not additive: each one *is* the table a consumer
        // asks for, so an absent or empty section is a broken document, not "no entries". A
        // consumer that treated absence as an empty answer would silently stop a feature
        // (`CANNOT_PLACE_ON`), skip a processor (the blackstone map) or reject every colour
        // (`bossbar`/`team`), which is the fail-open shape this loader exists to prevent.
        let basalt_columns_cannot_place_on =
            behaviour_text_set(&doc, "basalt_columns_cannot_place_on")?;
        let blackstone_replacements = behaviour_text_map(&doc, "blackstone_replacements")?;
        let boss_bar_colors = behaviour_text_list(&doc, "boss_bar_colors")?;
        let chat_formattings = behaviour_text_list(&doc, "chat_formattings")?;
        Ok(BlockBehaviourFacts {
            blocks,
            items,
            basalt_columns_cannot_place_on,
            blackstone_replacements,
            boss_bar_colors,
            chat_formattings,
        })
    }
}

/// A required, non-empty list of registry ids, in the document's own order.
///
/// A missing key, a non-list, an entry that is not a string, an empty string and a repeated
/// entry are all broken documents: the order *is* the ordinal (`BossBarColor.values()`,
/// `ChatFormatting.values()`), so a duplicate would make two names answer one id.
fn behaviour_text_list(doc: &J, key: &str) -> Result<Vec<&'static str>, String> {
    let entries = match crate::json::js(doc, key) {
        None => return Err(format!("no {key} section")),
        Some(J::Arr(entries)) => entries,
        Some(_) => return Err(format!("{key} is not a list")),
    };
    if entries.is_empty() {
        return Err(format!("{key} is an empty list"));
    }
    let mut values: Vec<&'static str> = Vec::with_capacity(entries.len());
    for entry in entries {
        let J::Str(text) = entry else {
            return Err(format!("{key} entry is not a string"));
        };
        if text.is_empty() {
            return Err(format!("{key} entry is empty"));
        }
        let text = leak_str(text.clone());
        if values.contains(&text) {
            return Err(format!("{key} repeats {text}"));
        }
        values.push(text);
    }
    Ok(values)
}

/// A required, non-empty set of registry ids. Membership is the whole fact, so an empty set is a
/// broken document rather than "nothing is excluded".
///
/// Each id is stored under both spellings (`minecraft:lava` and `lava`), so a caller that carries
/// a bare name — the spelling most of `src/` uses — asks the table directly instead of building a
/// `minecraft:` copy per lookup in a per-cell loop.
fn behaviour_text_set(
    doc: &J,
    key: &str,
) -> Result<std::collections::HashSet<&'static str>, String> {
    let ids = behaviour_text_list(doc, key)?;
    let mut set = std::collections::HashSet::with_capacity(ids.len() * 2);
    for id in ids {
        if let Some(bare) = bare_block_id(id) {
            set.insert(leak_str(bare.to_string()));
        }
        set.insert(id);
    }
    Ok(set)
}

/// A required, non-empty `id -> id` map, keys and values both strings. `null` is not "no
/// replacement": the map's membership is the processor's whole behaviour.
///
/// As in [`behaviour_text_set`], every input id is stored under both its `minecraft:` and bare
/// spellings; the value is always the canonical id the processor places.
fn behaviour_text_map(
    doc: &J,
    key: &str,
) -> Result<std::collections::HashMap<&'static str, &'static str>, String> {
    let entries = match crate::json::js(doc, key) {
        None => return Err(format!("no {key} section")),
        Some(J::Obj(entries)) => entries,
        Some(_) => return Err(format!("{key} is not an object")),
    };
    if entries.is_empty() {
        return Err(format!("{key} is an empty object"));
    }
    let mut map = std::collections::HashMap::with_capacity(entries.len() * 2);
    for (input, output) in entries {
        let J::Str(output) = output else {
            return Err(format!("{key} {input} is not a string"));
        };
        if input.is_empty() || output.is_empty() {
            return Err(format!("{key} entry is empty"));
        }
        let output = leak_str(output.clone());
        if let Some(bare) = bare_block_id(input) {
            map.insert(leak_str(bare.to_string()), output);
        }
        if map.insert(leak_str(input.clone()), output).is_some() {
            return Err(format!("{key} repeats {input}"));
        }
    }
    Ok(map)
}

/// A required string field. Unlike [`jstr`], a JSON `null` is not "" here: a missing
/// value in this artifact is a broken row, not an empty string.
fn behaviour_text(row: &J, key: &str) -> Option<String> {
    match crate::json::js(row, key) {
        Some(J::Str(value)) => Some(value.clone()),
        _ => None,
    }
}

/// An optional-or-required number field; `null` and a non-number both answer `None`.
fn behaviour_number(row: &J, key: &str) -> Option<f64> {
    match crate::json::js(row, key) {
        Some(J::Num(value)) => Some(*value),
        _ => None,
    }
}

/// The `suspiciousStewEffects` column: `null` for a block that is not a
/// `SuspiciousEffectHolder`, else the `SuspiciousStewEffects` entries in the jar's own order.
///
/// An empty list, a missing effect id and a duration outside the tick range are broken rows
/// rather than "no effect": the column either names the effects vanilla copies into the stew or
/// says the block has none.
fn behaviour_stew_effects(row: &J, key: &str) -> Result<Option<&'static [StewEffect]>, String> {
    let entries = match crate::json::js(row, key) {
        None | Some(J::Null) => return Ok(None),
        Some(J::Arr(entries)) => entries,
        Some(_) => return Err(format!("{key} is not a list")),
    };
    if entries.is_empty() {
        return Err(format!("{key} is an empty list"));
    }
    let mut effects = Vec::with_capacity(entries.len());
    for entry in entries {
        let effect = behaviour_text(entry, "effect").ok_or("stew effect without an id")?;
        let duration = behaviour_number(entry, "duration")
            .ok_or("stew effect without a duration")?;
        if !(1.0..=100_000.0).contains(&duration) || duration.fract() != 0.0 {
            return Err(format!("stew effect duration {duration} out of range"));
        }
        effects.push(StewEffect { effect: leak_str(effect), duration: duration as i32 });
    }
    for (index, entry) in effects.iter().enumerate() {
        if effects[..index].iter().any(|earlier| earlier.effect == entry.effect) {
            return Err(format!("{key} repeats an effect"));
        }
    }
    Ok(Some(Box::leak(effects.into_boxed_slice())))
}

/// The `walkPathLand` column: the folded `isPathfindable(LAND)` rule for the block.
///
/// The three rules the extractor can write are the three shapes vanilla answers in —
/// a constant, a boolean property, or an integer threshold — so an unknown rule is a broken row,
/// not a value to guess at.
fn behaviour_walk_path_land(row: &J, key: &str) -> Result<Option<WalkPathLand>, String> {
    let rule = match crate::json::js(row, key) {
        None | Some(J::Null) => return Ok(None),
        Some(value) => behaviour_text(value, "rule").ok_or(format!("{key} without a rule"))?,
    };
    let value = crate::json::js(row, key).ok_or(format!("{key} disappeared"))?;
    let property = || {
        behaviour_text(value, "property")
            .ok_or(format!("{key} {rule} rule without a property"))
    };
    match rule.as_str() {
        "constant" => {
            let flag = match crate::json::js(value, "value") {
                Some(J::Num(number)) => *number != 0.0,
                Some(J::Str(text)) => text == "true",
                _ => return Err(format!("{key} constant without a boolean value")),
            };
            Ok(Some(WalkPathLand::Constant(flag)))
        }
        "property" => Ok(Some(WalkPathLand::Property(leak_str(property()?)))),
        "below" => {
            let below = behaviour_number(value, "below")
                .ok_or(format!("{key} below rule without a bound"))?;
            if !(0.0..=255.0).contains(&below) || below.fract() != 0.0 {
                return Err(format!("{key} bound {below} out of range"));
            }
            Ok(Some(WalkPathLand::Below { property: leak_str(property()?), below: below as u8 }))
        }
        other => Err(format!("{key} rule {other} is not one of constant/property/below")),
    }
}

/// The `placementFacing` column: how the block's own `getStateForPlacement` derives `FACING`.
///
/// `null` is "this block has no `facing` property"; a token outside the vocabulary is a broken
/// row, because a consumer must never mistake an unknown answer for one it acts on.
fn behaviour_placement_facing(row: &J, key: &str) -> Result<Option<PlacementFacing>, String> {
    let Some(token) = behaviour_text(row, key) else {
        return Ok(None);
    };
    PlacementFacing::from_token(&token)
        .map(Some)
        .ok_or(format!("{key} {token} is not in the vocabulary"))
}

/// An optional predicate column whose absence must keep the caller's shape formula authoritative.
///
/// `None` is "the row predates the column", which is why the two predicates a caller compares
/// against a formula are read here instead of through `jbool`: a `false` that means "the artifact
/// never said" would claim every block fails the predicate. A present value that is not a JSON
/// boolean is a broken row, not an answer.
fn behaviour_flag(row: &J, key: &str, name: &str) -> Result<Option<bool>, String> {
    match crate::json::js(row, key) {
        None | Some(J::Null) => Ok(None),
        Some(J::Num(value)) if *value == 0.0 || *value == 1.0 => Ok(Some(*value != 0.0)),
        Some(_) => Err(format!("{name}: {key} is not a boolean")),
    }
}

/// The `fireOdds` column: `[ignite, burn]`, `null` when the block neither ignites nor burns.
///
/// An unpaired, fractional or out-of-range chance is a broken row rather than a block that does
/// not burn: the column either names the pair `FireBlock.setFlammable` installed or says the
/// block has none. The `(0, 0)` pair is the extractor's `null`, so it cannot appear as a value.
fn behaviour_fire_odds(row: &J, key: &str) -> Result<Option<(u16, u16)>, String> {
    let Some(value) = crate::json::js(row, key) else {
        return Ok(None);
    };
    let pair = match value {
        J::Null => return Ok(None),
        J::Arr(pair) => pair,
        _ => return Err(format!("{key} is not a list")),
    };
    if pair.len() != 2 {
        return Err(format!("{key} is not an (ignite, burn) pair"));
    }
    let chance = |index: usize| match &pair[index] {
        J::Num(value) if (0.0..=1000.0).contains(value) && value.fract() == 0.0 => {
            Ok(*value as u16)
        }
        _ => Err(format!("{key} entry {index} is not a chance out of 1000")),
    };
    let odds = (chance(0)?, chance(1)?);
    if odds == (0, 0) {
        return Err(format!("{key} 0,0 is written as null"));
    }
    Ok(Some(odds))
}

/// The bare-name key for a registry id: `minecraft:oak_planks` -> `oak_planks`, a
/// modded id -> `None` (the artifact only carries vanilla facts).
fn behaviour_fact_key(name: &str) -> Option<&str> {
    match name.split_once(':') {
        Some(("minecraft", path)) => Some(path),
        Some(_) => None,
        None => Some(name),
    }
}

/// The key a document-level block table is asked with: a bare id or a `minecraft:`-prefixed one,
/// both of which the loader stores; a modded id has no vanilla answer, so it asks nothing.
///
/// `None` rather than a re-namespaced `minecraft:` copy, because a modded block that happens to
/// share a path with a vanilla block must not inherit the vanilla block's answer.
fn document_table_key(name: &str) -> Option<&str> {
    match name.split_once(':') {
        Some(("minecraft", _)) => Some(name),
        Some(_) => None,
        None if name.is_empty() => None,
        None => Some(name),
    }
}

/// The bare spelling of a `minecraft:` registry id, or `None` for any other id.
fn bare_block_id(id: &str) -> Option<&str> {
    match id.split_once(':') {
        Some(("minecraft", path)) => Some(path),
        Some(_) => None,
        None => Some(id),
    }
}

fn leak_str(value: String) -> &'static str {
    Box::leak(value.into_boxed_str())
}

/// The pack file a `*_facts` artifact lives at, derived from the block pack's own
/// name so the version tag is the pack's and not a literal here.
fn versioned_facts_path(stem: &str) -> Option<std::path::PathBuf> {
    let blocks = crate::block_registry::VersionAssetPaths::resolve().blocks;
    let dir = blocks.parent()?;
    let stem_name = blocks.file_stem()?.to_str()?;
    let tag = stem_name.strip_prefix("blocks")?;
    Some(dir.join(format!("{stem}{tag}.json")))
}

fn behaviour_facts_path() -> Option<std::path::PathBuf> {
    versioned_facts_path(BEHAVIOUR_FACTS_STEM)
}

fn install_block_behaviour_facts() -> &'static Option<BlockBehaviourFacts> {
    BLOCK_BEHAVIOUR_FACTS.get_or_init(|| {
        let Some(path) = behaviour_facts_path() else {
            eprintln!("megu-server: block behaviour facts: no block pack directory");
            return None;
        };
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) => {
                // The generated artifact is a local input, so an absent file is a
                // checkout/regeneration problem: say which file and which tool.
                eprintln!(
                    "megu-server: block behaviour facts: {}: {error} (run \
                     `python3 {BEHAVIOUR_FACTS_GENERATOR} --write`); vanilla block and item \
                     behaviour falls back to the registry defaults",
                    path.display()
                );
                return None;
            }
        };
        match BlockBehaviourFacts::parse(&bytes) {
            Ok(facts) => Some(facts),
            Err(error) => {
                eprintln!(
                    "megu-server: block behaviour facts: {}: {error}; vanilla block and item \
                     behaviour falls back to the registry defaults",
                    path.display()
                );
                None
            }
        }
    })
}

/// The pinned behaviour facts, or `None` when the artifact is absent or fails its
/// header (already logged). Callers answer with the registry default in that case.
pub(crate) fn block_behaviour_facts() -> Option<&'static BlockBehaviourFacts> {
    install_block_behaviour_facts().as_ref()
}

/// Test hook: `true` when the pinned artifact loaded, `false` (with one line naming the
/// generator) when this checkout has no generated data. Tests that assert vanilla
/// answers read the artifact through the production loader, so they skip instead of
/// failing in a clean-room checkout that carries no game data.
#[cfg(test)]
pub(crate) fn block_behaviour_facts_test_ready() -> bool {
    if block_behaviour_facts().is_some() {
        return true;
    }
    eprintln!(
        "skipping a behaviour-facts assertion: run `python3 {BEHAVIOUR_FACTS_GENERATOR}          --write` to generate the pinned artifact"
    );
    false
}

#[cfg(test)]
mod block_behaviour_facts_tests {
    use super::*;

    /// A minimal provenance-valid document with three blocks and two items, used to prove
    /// the loader's header and key handling without the generated artifact. Only `stone` carries
    /// `friction`, only `oak_door` carries `redstoneComponent`, only `stone` carries
    /// `suspiciousStewEffects` (an empty list would be a broken row), only `oak_door` carries a
    /// non-constant `walkPathLand` rule and only `oak_door` carries `placementFacing`. That pins
    /// each column's shape and the answer for a row written before the column existed; which
    /// block carries which answer here is not a claim about vanilla.
    ///
    /// The `v7` predicate columns follow the same split: `stone` carries all five predicates and
    /// no fire odds, `oak_door` carries the predicates and a fire pair, and `chest` carries none
    /// of them, so one document pins the present answer and the absent one. The `v8` class
    /// columns and the four document tables split the same way: `oak_door` carries all five class
    /// flags, `chest` carries none, and every table names a block this fixture already loads.
    fn fixture() -> String {
        r#"{"format":1,"extractor_version":8,
            "generated_by":"tools/block_behaviour_facts.py","minecraft":"1.21.1",
            "jar_sha1":"59353fb40c36d304f2035d51e7d6e6baa98dc05c",
            "blocks":[
              {"name":"stone","pushReaction":"normal","instrument":"basedrum",
               "blockEntityType":null,"containerSlots":0,"friction":0.98,
               "suspiciousStewEffects":[{"effect":"regeneration","duration":160}],
               "walkPathLand":{"rule":"constant","value":false},
               "canBeReplaced":false,"isFallingBlock":false,"isRedstoneConductor":true,
               "isSolidRender":true,"isSuffocating":true,"fireOdds":null,
               "blocksMotion":true,"shapeCheckBlock":false,"overridesUpdateShape":false,
               "randomizableContainer":false,"legacyIronGolemFloorBlocked":false},
              {"name":"chest","pushReaction":"normal","instrument":"bass",
               "blockEntityType":"minecraft:chest","containerSlots":27},
              {"name":"oak_door","pushReaction":"normal","instrument":"bass",
               "blockEntityType":null,"containerSlots":0,
               "openSound":"block.wooden_door.open","closeSound":"block.wooden_door.close",
               "redstoneComponent":true,
               "walkPathLand":{"rule":"property","property":"open"},
               "placementFacing":"horizontal",
               "canBeReplaced":false,"isFallingBlock":true,"isRedstoneConductor":false,
               "isSolidRender":false,"isSuffocating":false,"fireOdds":[5,20],
               "blocksMotion":true,"shapeCheckBlock":true,"overridesUpdateShape":true,
               "randomizableContainer":true,"legacyIronGolemFloorBlocked":true}],
            "items":[
              {"name":"apple","nutrition":4,"saturation":2.4,"composterChance":0.65,
               "burnTicks":0},
              {"name":"coal","nutrition":0,"saturation":0.0,"composterChance":null,
               "burnTicks":1600}],
            "basalt_columns_cannot_place_on":["minecraft:chest"],
            "blackstone_replacements":{"minecraft:stone":"minecraft:oak_door"},
            "boss_bar_colors":["pink","blue"],
            "chat_formattings":["black","white","reset"]}"#
            .to_string()
    }

    #[test]
    fn facts_loader_reads_both_sections_and_rejects_a_foreign_document() {
        let facts = BlockBehaviourFacts::parse(fixture().as_bytes()).expect("fixture parses");
        let chest = facts.block("chest").expect("chest row");
        assert_eq!(chest.container_slots, 27);
        assert_eq!(chest.block_entity_type, Some("minecraft:chest"));
        assert_eq!(chest.instrument, "bass");
        assert_eq!(facts.block("minecraft:chest").map(|f| f.container_slots), Some(27));
        assert!(facts.block("create:chest").is_none(), "modded ids have no vanilla fact");
        let door = facts.block("oak_door").expect("oak_door row");
        assert_eq!(door.open_sound, Some("block.wooden_door.open"));
        assert_eq!(door.close_sound, Some("block.wooden_door.close"));
        assert!(facts.block("chest").and_then(|f| f.open_sound).is_none());
        let coal = facts.item("coal").expect("coal row");
        assert_eq!(coal.burn_ticks, 1600);
        assert_eq!(facts.item("apple").map(|f| f.nutrition), Some(4));
        let apple_saturation = facts.item("apple").map(|f| f.saturation).unwrap_or_default();
        assert!((apple_saturation - 2.4).abs() < 1e-6);

        let edited = fixture().replace(
            "59353fb40c36d304f2035d51e7d6e6baa98dc05c",
            "0000000000000000000000000000000000000000",
        );
        assert!(BlockBehaviourFacts::parse(edited.as_bytes()).is_err(),
                "a document from another jar is not read as data");
        let edited = fixture().replace("tools/block_behaviour_facts.py", "hand-written");
        assert!(BlockBehaviourFacts::parse(edited.as_bytes()).is_err(),
                "a hand-written table is not read as data");
    }

    #[test]
    fn facts_loader_reads_friction_and_defaults_only_where_the_column_is_absent() {
        let facts = BlockBehaviourFacts::parse(fixture().as_bytes()).expect("fixture parses");
        // The row's own value, not the builder default.
        assert_eq!(facts.explicit_friction_of("stone"), Some(0.98));
        assert_eq!(facts.friction_of("stone"), 0.98);
        assert_eq!(facts.friction_of("minecraft:stone"), 0.98);
        // A row written before the column answers no value, and the accessor supplies
        // `BlockBehaviour.Properties`' default instead of inventing a slippery block.
        assert_eq!(facts.explicit_friction_of("chest"), None);
        assert_eq!(facts.friction_of("chest"), 0.6);
        assert_eq!(facts.explicit_friction_of("create:stone"), None);
        assert_eq!(facts.friction_of("create:stone"), 0.6);

        // A present value outside the vanilla range is a broken row, not a clamp.
        let edited = fixture().replace("\"friction\":0.98", "\"friction\":1.5");
        assert!(BlockBehaviourFacts::parse(edited.as_bytes()).is_err(),
                "friction above 1 is not a BlockBehaviour property");
    }

    #[test]
    fn facts_loader_reads_the_redstone_component_column() {
        let facts = BlockBehaviourFacts::parse(fixture().as_bytes()).expect("fixture parses");
        assert!(facts.is_redstone_component("oak_door"));
        assert!(facts.is_redstone_component("minecraft:oak_door"));
        // A row written before the column existed, and a container a comparator can read,
        // both answer "not a device" — the answer the redstone gate must not wake a pass on.
        assert!(!facts.is_redstone_component("stone"));
        assert!(!facts.is_redstone_component("chest"));
        // A modded id has no vanilla fact at all.
        assert!(!facts.is_redstone_component("create:oak_door"));
    }

    #[test]
    fn facts_loader_reads_the_suspicious_stew_effect_column() {
        let facts = BlockBehaviourFacts::parse(fixture().as_bytes()).expect("fixture parses");
        let effects = facts.suspicious_stew_effects("stone").expect("stone carries effects");
        assert_eq!(effects.len(), 1);
        assert_eq!(effects[0].effect, "regeneration");
        assert_eq!(effects[0].duration, 160);
        assert_eq!(facts.suspicious_stew_effects("minecraft:stone").map(|effects| effects.len()),
                   Some(1));
        // A block that is not a `SuspiciousEffectHolder` and a row written before the column
        // both answer "no effect", which is exactly the recipe's own input test.
        assert!(facts.suspicious_stew_effects("chest").is_none());
        assert!(facts.suspicious_stew_effects("create:stone").is_none());

        // A broken row is not "no effect": an empty list, a missing id and a duration outside
        // the tick range all fail the whole document.
        for (from, to) in [
            ("[{\"effect\":\"regeneration\",\"duration\":160}]", "[]"),
            ("[{\"effect\":\"regeneration\",\"duration\":160}]", "[{\"duration\":160}]"),
            ("[{\"effect\":\"regeneration\",\"duration\":160}]", "[{\"effect\":\"regeneration\"}]"),
            ("[{\"effect\":\"regeneration\",\"duration\":160}]",
             "[{\"effect\":\"regeneration\",\"duration\":0}]"),
            ("[{\"effect\":\"regeneration\",\"duration\":160}]",
             "[{\"effect\":\"regeneration\",\"duration\":-5}]"),
            ("[{\"effect\":\"regeneration\",\"duration\":160}]",
             "[{\"effect\":\"regeneration\",\"duration\":160},{\"effect\":\"regeneration\",\"duration\":80}]"),
        ] {
            let edited = fixture().replacen(from, to, 1);
            assert!(BlockBehaviourFacts::parse(edited.as_bytes()).is_err(),
                    "{to} is not a SuspiciousStewEffects list");
        }
    }

    #[test]
    fn facts_loader_reads_the_walk_path_land_column() {
        let facts = BlockBehaviourFacts::parse(fixture().as_bytes()).expect("fixture parses");
        assert_eq!(facts.walk_path_land("stone"), Some(WalkPathLand::Constant(false)));
        assert_eq!(facts.walk_path_land("minecraft:stone"), Some(WalkPathLand::Constant(false)));
        assert_eq!(facts.walk_path_land("oak_door"), Some(WalkPathLand::Property("open")));
        // A row written before the column and a modded id answer no rule at all.
        assert_eq!(facts.walk_path_land("chest"), None);
        assert_eq!(facts.walk_path_land("create:stone"), None);

        // The threshold rule and the vocabulary are read from the artifact's own words.
        let threshold = fixture().replacen("{\"rule\":\"property\",\"property\":\"open\"}",
                                           "{\"rule\":\"below\",\"property\":\"layers\",\"below\":5}", 1);
        let facts = BlockBehaviourFacts::parse(threshold.as_bytes()).expect("threshold parses");
        assert_eq!(facts.walk_path_land("oak_door"),
                   Some(WalkPathLand::Below { property: "layers", below: 5 }));

        for (from, to) in [
            ("{\"rule\":\"constant\",\"value\":false}", "{\"rule\":\"guessed\",\"value\":false}"),
            ("{\"rule\":\"constant\",\"value\":false}", "{\"rule\":\"constant\"}"),
            ("{\"rule\":\"property\",\"property\":\"open\"}", "{\"rule\":\"property\"}"),
            ("{\"rule\":\"property\",\"property\":\"open\"}", "{\"rule\":\"below\",\"property\":\"open\"}"),
            ("{\"rule\":\"property\",\"property\":\"open\"}",
             "{\"rule\":\"below\",\"property\":\"layers\",\"below\":-1}"),
        ] {
            let edited = fixture().replacen(from, to, 1);
            assert!(BlockBehaviourFacts::parse(edited.as_bytes()).is_err(),
                    "{to} is not a walkPathLand rule");
        }
    }

    #[test]
    fn facts_loader_reads_the_placement_facing_column() {
        let facts = BlockBehaviourFacts::parse(fixture().as_bytes()).expect("fixture parses");
        assert_eq!(facts.placement_facing("oak_door"), Some(PlacementFacing::Horizontal));
        assert_eq!(facts.placement_facing("minecraft:oak_door"),
                   Some(PlacementFacing::Horizontal));
        // A block without a `facing` property and a row written before the column answer no
        // facing at all, so a consumer never acts on a default.
        assert_eq!(facts.placement_facing("stone"), None);
        assert_eq!(facts.placement_facing("create:oak_door"), None);

        // Every token the extractor can write resolves; one it cannot is a broken row.
        for (token, expected) in [
            ("opposite_horizontal", PlacementFacing::OppositeHorizontal),
            ("right_horizontal", PlacementFacing::RightHorizontal),
            ("left_horizontal", PlacementFacing::LeftHorizontal),
            ("clicked_face", PlacementFacing::ClickedFace),
            ("vertical_up", PlacementFacing::VerticalUp),
            ("vertical_down", PlacementFacing::VerticalDown),
            ("fixed_north", PlacementFacing::Fixed("north")),
            ("probe_dependent", PlacementFacing::ProbeDependent),
            ("none", PlacementFacing::NoState),
        ] {
            let edited = fixture().replacen("\"placementFacing\":\"horizontal\"",
                                            &format!("\"placementFacing\":\"{token}\""), 1);
            let facts = BlockBehaviourFacts::parse(edited.as_bytes()).expect("token parses");
            assert_eq!(facts.placement_facing("oak_door"), Some(expected), "{token}");
        }
        let edited = fixture().replacen("\"placementFacing\":\"horizontal\"",
                                        "\"placementFacing\":\"sideways\"", 1);
        assert!(BlockBehaviourFacts::parse(edited.as_bytes()).is_err(),
                "a token outside the vocabulary is not a fact");
    }

    #[test]
    fn facts_loader_reads_the_v7_predicate_columns() {
        let facts = BlockBehaviourFacts::parse(fixture().as_bytes()).expect("fixture parses");
        // A present answer reads back, and the id's own spelling does not matter.
        assert!(!facts.can_be_replaced("stone"));
        assert!(!facts.can_be_replaced("minecraft:stone"));
        assert_eq!(facts.redstone_conductor_of("stone"), Some(true));
        assert_eq!(facts.redstone_conductor_of("minecraft:stone"), Some(true));
        assert_eq!(facts.solid_render_of("stone"), Some(true));
        assert!(facts.is_suffocating("stone"));
        assert!(!facts.is_falling_block("stone"));
        assert_eq!(facts.fire_odds("stone"), None);
        assert_eq!(facts.redstone_conductor_of("oak_door"), Some(false));
        assert_eq!(facts.solid_render_of("oak_door"), Some(false));
        assert!(!facts.is_suffocating("oak_door"));
        assert!(facts.is_falling_block("oak_door"));
        assert_eq!(facts.fire_odds("oak_door"), Some((5, 20)));
        assert_eq!(facts.fire_odds("minecraft:oak_door"), Some((5, 20)));

        // A row written before the columns answers "no fact" for the two predicates a caller
        // compares against a shape formula, and the answer a gate may act on for the rest. A
        // `false` here would claim every block fails the predicate, so absence is `None`.
        assert_eq!(facts.redstone_conductor_of("chest"), None);
        assert_eq!(facts.solid_render_of("chest"), None);
        assert!(!facts.is_suffocating("chest"));
        assert!(!facts.can_be_replaced("chest"));
        assert!(!facts.is_falling_block("chest"));
        assert_eq!(facts.fire_odds("chest"), None);

        // A modded id has no vanilla fact at all.
        for id in ["create:stone", "create:oak_door"] {
            assert_eq!(facts.redstone_conductor_of(id), None);
            assert_eq!(facts.solid_render_of(id), None);
            assert!(!facts.is_suffocating(id));
            assert!(!facts.can_be_replaced(id));
            assert!(!facts.is_falling_block(id));
            assert_eq!(facts.fire_odds(id), None);
        }
    }

    #[test]
    fn facts_loader_rejects_a_broken_v7_predicate_row() {
        // A predicate column that is neither a boolean nor `null` is a broken row: an answer
        // the loader cannot read is never an answer it defaults.
        for (from, to) in [
            ("\"isRedstoneConductor\":true", "\"isRedstoneConductor\":2"),
            ("\"isRedstoneConductor\":true", "\"isRedstoneConductor\":\"yes\""),
            ("\"isSolidRender\":true", "\"isSolidRender\":\"no\""),
        ] {
            let edited = fixture().replacen(from, to, 1);
            assert!(BlockBehaviourFacts::parse(edited.as_bytes()).is_err(),
                    "{to} is not a boolean predicate");
        }
        // The fire pair is two chances out of 1000, or `null`; every other shape is broken.
        for odds in ["[5]", "[5,20,30]", "5", "[5,-1]", "[5,1001]", "[5,20.5]", "[0,0]", "[\"a\",20]"] {
            let edited = fixture().replacen("\"fireOdds\":[5,20]", &format!("\"fireOdds\":{odds}"), 1);
            assert!(BlockBehaviourFacts::parse(edited.as_bytes()).is_err(),
                    "{odds} is not a FireBlock (ignite, burn) pair");
        }
        // `null` stays the "never ignites and never burns" answer, not a broken row.
        let edited = fixture().replacen("\"fireOdds\":[5,20]", "\"fireOdds\":null", 1);
        let facts = BlockBehaviourFacts::parse(edited.as_bytes()).expect("null parses");
        assert_eq!(facts.fire_odds("oak_door"), None);
    }

    /// The `v8` class columns: five per-block booleans, each read through the accessor a
    /// consumer calls, with the present/absent/modded split the earlier columns use.
    #[test]
    fn facts_loader_reads_the_v8_class_columns() {
        let facts = BlockBehaviourFacts::parse(fixture().as_bytes()).expect("fixture parses");
        // A present answer, under both spellings.
        assert_eq!(facts.blocks_motion_of("oak_door"), Some(true));
        assert_eq!(facts.blocks_motion_of("minecraft:oak_door"), Some(true));
        assert!(facts.shape_check_block("oak_door"));
        assert!(facts.shape_check_block("minecraft:oak_door"));
        assert_eq!(facts.overrides_update_shape_of("oak_door"), Some(true));
        assert!(facts.is_randomizable_container("oak_door"));
        assert_eq!(facts.legacy_iron_golem_floor_blocked("oak_door"), Some(true));
        // A row written before the columns answers "the class fact is not true of this block",
        // and `None` for the two accessors whose absence a caller must tell from `false`.
        assert_eq!(facts.blocks_motion_of("chest"), Some(false));
        assert!(!facts.shape_check_block("chest"));
        assert_eq!(facts.overrides_update_shape_of("chest"), Some(false));
        assert!(!facts.is_randomizable_container("chest"));
        assert_eq!(facts.legacy_iron_golem_floor_blocked("chest"), Some(false));
        // A modded id has no vanilla fact at all: the two `Option` accessors answer `None` and
        // the three plain predicates answer the "not true of this block" direction.
        for id in ["create:oak_door", "create:chest"] {
            assert_eq!(facts.blocks_motion_of(id), None);
            assert!(!facts.shape_check_block(id));
            assert_eq!(facts.overrides_update_shape_of(id), None);
            assert!(!facts.is_randomizable_container(id));
            assert_eq!(facts.legacy_iron_golem_floor_blocked(id), None);
        }
    }

    /// The four `v8` document tables: both spellings of a block id resolve, and the map answers
    /// the canonical replacement id the processor places.
    #[test]
    fn facts_loader_reads_the_v8_document_tables() {
        let facts = BlockBehaviourFacts::parse(fixture().as_bytes()).expect("fixture parses");
        // `CANNOT_PLACE_ON` membership, asked bare and prefixed.
        assert!(facts.basalt_columns_cannot_place_on("chest"));
        assert!(facts.basalt_columns_cannot_place_on("minecraft:chest"));
        assert!(!facts.basalt_columns_cannot_place_on("stone"));
        assert!(!facts.basalt_columns_cannot_place_on("create:chest"));
        // The blackstone map: input in either spelling, output always canonical.
        assert_eq!(facts.blackstone_replacement("stone"), Some("minecraft:oak_door"));
        assert_eq!(facts.blackstone_replacement("minecraft:stone"), Some("minecraft:oak_door"));
        assert_eq!(facts.blackstone_replacement("chest"), None);
        assert_eq!(facts.blackstone_replacement("create:stone"), None);
        // `BossBarColor.values()` order is the wire id.
        assert_eq!(facts.boss_bar_color_id("pink"), Some(0));
        assert_eq!(facts.boss_bar_color_id("blue"), Some(1));
        assert_eq!(facts.boss_bar_color_id("cyan"), None);
        // `ChatFormatting.values()` order, in both directions.
        assert_eq!(facts.chat_formatting_id("black"), Some(0));
        assert_eq!(facts.chat_formatting_id("reset"), Some(2));
        assert_eq!(facts.chat_formatting_id("purple"), None);
        assert_eq!(facts.chat_formatting_name(0), Some("black"));
        assert_eq!(facts.chat_formatting_name(2), Some("reset"));
        assert_eq!(facts.chat_formatting_name(3), None);
    }

    /// The four document tables are not additive: a document without one is rejected instead of
    /// answering an empty table, which is what would silently disable a feature, a processor or
    /// every colour.
    #[test]
    fn facts_loader_rejects_a_missing_or_broken_v8_document_table() {
        let table = |key: &str, body: &str| format!("\"{key}\":{body}");
        for (key, body) in [
            ("basalt_columns_cannot_place_on", "[\"minecraft:chest\"]"),
            ("blackstone_replacements", "{\"minecraft:stone\":\"minecraft:oak_door\"}"),
            ("boss_bar_colors", "[\"pink\",\"blue\"]"),
            ("chat_formattings", "[\"black\",\"white\",\"reset\"]"),
        ] {
            let present = table(key, body);
            assert!(fixture().contains(present.as_str()), "fixture carries {present}");
            // Rename the key rather than cutting it out, so the rest of the document stays valid
            // JSON and only the missing section can be what the loader rejects.
            let renamed = fixture()
                .replace(format!("\"{key}\":").as_str(), format!("\"{key}_absent\":").as_str());
            assert!(!renamed.contains(present.as_str()), "{key} was removed");
            assert!(
                BlockBehaviourFacts::parse(renamed.as_bytes()).is_err(),
                "a document without {key} is not data"
            );
        }
        // An empty table, a repeated name (the order *is* the ordinal) and a malformed row are
        // broken documents, not "no entries".
        for (from, to) in [
            (
                "\"basalt_columns_cannot_place_on\":[\"minecraft:chest\"]",
                "\"basalt_columns_cannot_place_on\":[]",
            ),
            (
                "\"basalt_columns_cannot_place_on\":[\"minecraft:chest\"]",
                "\"basalt_columns_cannot_place_on\":\"minecraft:chest\"",
            ),
            (
                "\"blackstone_replacements\":{\"minecraft:stone\":\"minecraft:oak_door\"}",
                "\"blackstone_replacements\":{}",
            ),
            (
                "\"blackstone_replacements\":{\"minecraft:stone\":\"minecraft:oak_door\"}",
                "\"blackstone_replacements\":{\"minecraft:stone\":null}",
            ),
            ("\"boss_bar_colors\":[\"pink\",\"blue\"]", "\"boss_bar_colors\":[\"pink\",\"pink\"]"),
            ("\"boss_bar_colors\":[\"pink\",\"blue\"]", "\"boss_bar_colors\":[0]"),
            ("\"boss_bar_colors\":[\"pink\",\"blue\"]", "\"boss_bar_colors\":[]"),
            ("\"chat_formattings\":[\"black\",\"white\",\"reset\"]", "\"chat_formattings\":[]"),
            (
                "\"chat_formattings\":[\"black\",\"white\",\"reset\"]",
                "\"chat_formattings\":[\"black\",\"\"]",
            ),
        ] {
            let edited = fixture().replacen(from, to, 1);
            assert!(BlockBehaviourFacts::parse(edited.as_bytes()).is_err(), "{to} is not data");
        }
    }

    /// The pinned artifact's `v8` answers, read through the accessors the consumers call.
    #[test]
    fn pinned_v8_artifact_carries_the_jar_answers() {
        if !block_behaviour_facts_test_ready() {
            return;
        }
        let facts = block_behaviour_facts().expect("artifact loaded");
        // `blocksMotion`: the families whose collision shape is not empty while the class
        // answers `false` are exactly what the hand-written synthesizer table got wrong — and
        // `bamboo` is the reverse, a block that table excluded and the class answers `true` for.
        for block in ["ladder", "lily_pad", "snow", "sea_pickle", "scaffolding", "azalea",
                      "flowering_azalea", "white_carpet"] {
            assert_eq!(facts.blocks_motion_of(block), Some(false), "{block} does not block motion");
        }
        for block in ["stone", "oak_planks", "oak_leaves", "oak_sign", "oak_slab", "bamboo"] {
            assert_eq!(facts.blocks_motion_of(block), Some(true), "{block} blocks motion");
        }
        // `SHAPE_CHECK_BLOCKS` is a code identity set, not a tag: the newer woods a fence tag
        // carries are deliberately absent.
        for block in ["nether_brick_fence", "oak_fence", "spruce_fence", "birch_fence",
                      "jungle_fence", "acacia_fence", "dark_oak_fence", "torch", "wall_torch",
                      "ladder", "iron_bars"] {
            assert!(facts.shape_check_block(block), "{block} is in SHAPE_CHECK_BLOCKS");
        }
        for block in ["stone", "crimson_fence", "warped_fence", "glass_pane", "soul_torch",
                      "redstone_torch", "oak_planks"] {
            assert!(!facts.shape_check_block(block), "{block} is not in SHAPE_CHECK_BLOCKS");
        }
        // `updateShape` is the identity for inert terrain and is specialized for anything that
        // watches a neighbour or a substrate.
        for block in ["stone", "dirt", "oak_planks", "iron_ore", "oak_log", "glass", "bedrock"] {
            assert_eq!(facts.overrides_update_shape_of(block), Some(false), "{block}");
        }
        for block in ["oak_leaves", "oak_slab", "oak_fence", "sand", "farmland", "dirt_path",
                      "magma_block", "oak_sapling"] {
            assert_eq!(facts.overrides_update_shape_of(block), Some(true), "{block}");
        }
        // `RandomizableContainer`: the block entities that spend a `LootTableSeed` draw. A
        // furnace and a brewing stand are containers that do not; a decorated pot is not a
        // container and does.
        for block in ["chest", "trapped_chest", "barrel", "shulker_box", "white_shulker_box",
                      "hopper", "dispenser", "dropper", "crafter", "decorated_pot"] {
            assert!(facts.is_randomizable_container(block), "{block} is randomizable");
        }
        for block in ["furnace", "blast_furnace", "brewing_stand", "ender_chest", "stone"] {
            assert!(!facts.is_randomizable_container(block), "{block} is not randomizable");
        }
        // `SpawnUtil`'s legacy floor blacklist: the class facts no block tag spans.
        for block in ["cobweb", "cactus", "glass_pane", "white_stained_glass_pane", "conduit",
                      "ice", "tnt", "glowstone", "beacon", "sea_lantern", "frosted_ice",
                      "tinted_glass", "glass", "red_stained_glass", "oak_leaves"] {
            assert_eq!(facts.legacy_iron_golem_floor_blocked(block), Some(true), "{block}");
        }
        for block in ["stone", "dirt_path", "hopper", "powder_snow", "moss_block"] {
            assert_eq!(facts.legacy_iron_golem_floor_blocked(block), Some(false), "{block}");
        }
        // `BasaltColumnsFeature.CANNOT_PLACE_ON`, asked bare and prefixed.
        for block in ["lava", "bedrock", "magma_block", "soul_sand", "nether_bricks",
                      "nether_brick_fence", "nether_brick_stairs", "nether_wart", "chest",
                      "spawner"] {
            assert!(facts.basalt_columns_cannot_place_on(block), "{block}");
            assert!(
                facts.basalt_columns_cannot_place_on(&format!("minecraft:{block}")),
                "minecraft:{block}"
            );
        }
        for block in ["stone", "netherrack", "basalt", "blackstone"] {
            assert!(!facts.basalt_columns_cannot_place_on(block), "{block}");
        }
        // `BlackstoneReplaceProcessor`'s map.
        for (input, output) in [
            ("cobblestone", "minecraft:blackstone"),
            ("mossy_cobblestone", "minecraft:blackstone"),
            ("stone", "minecraft:polished_blackstone"),
            ("stone_bricks", "minecraft:polished_blackstone_bricks"),
            ("mossy_stone_bricks", "minecraft:polished_blackstone_bricks"),
            ("cobblestone_stairs", "minecraft:blackstone_stairs"),
            ("cobblestone_slab", "minecraft:blackstone_slab"),
            ("cobblestone_wall", "minecraft:blackstone_wall"),
            ("chiseled_stone_bricks", "minecraft:chiseled_polished_blackstone"),
            ("cracked_stone_bricks", "minecraft:cracked_polished_blackstone_bricks"),
            ("iron_bars", "minecraft:chain"),
        ] {
            assert_eq!(facts.blackstone_replacement(input), Some(output), "{input}");
            assert_eq!(
                facts.blackstone_replacement(&format!("minecraft:{input}")),
                Some(output),
                "minecraft:{input}"
            );
        }
        for block in ["gold_block", "iron_bars_not_a_block"] {
            assert_eq!(facts.blackstone_replacement(block), None, "{block}");
        }
        // `BossBarColor.values()`: the ordinal is the `boss_event` colour id.
        for (color, id) in [("pink", 0u8), ("blue", 1), ("red", 2), ("green", 3), ("yellow", 4),
                            ("purple", 5), ("white", 6)] {
            assert_eq!(facts.boss_bar_color_id(color), Some(id), "{color}");
        }
        for color in ["cyan", "black", "reset", ""] {
            assert_eq!(facts.boss_bar_color_id(color), None, "{color}");
        }
        // `ChatFormatting.values()`: ids 0..=15 are the colours, 16..=20 are the format codes
        // and 21 is `reset`.
        for (name, id) in [("black", 0i32), ("dark_blue", 1), ("dark_purple", 5), ("gold", 6),
                           ("gray", 7), ("red", 12), ("white", 15), ("obfuscated", 16),
                           ("bold", 17), ("italic", 20), ("reset", 21)] {
            assert_eq!(facts.chat_formatting_id(name), Some(id), "{name}");
            assert_eq!(facts.chat_formatting_name(id as usize), Some(name), "{id}");
        }
        for name in ["purple", "light_blue", "dark_grey", "reset_", ""] {
            assert_eq!(facts.chat_formatting_id(name), None, "{name}");
        }
        assert_eq!(facts.chat_formatting_name(22), None);
    }

    #[test]
    fn pinned_v7_artifact_carries_the_jar_answers() {
        if !block_behaviour_facts_test_ready() {
            return;
        }
        let facts = block_behaviour_facts().expect("artifact loaded");
        // `canBeReplaced`: the exact set a placement may overwrite, and the blocks it may not.
        for block in ["air", "cave_air", "void_air", "water", "lava", "short_grass", "fern",
                      "tall_grass", "seagrass", "fire", "snow", "vine", "glow_lichen", "light",
                      "structure_void", "crimson_roots"] {
            assert!(facts.can_be_replaced(block), "{block} is replaceable in vanilla");
        }
        for block in ["stone", "oak_planks", "glass", "oak_slab", "bedrock", "cactus"] {
            assert!(!facts.can_be_replaced(block), "{block} is not replaceable in vanilla");
        }
        // The FallingBlock class: the three anvils, the concrete powders and the dragon egg
        // fall; suspicious sand and gravel are `BrushableBlock`s and never do.
        for block in ["sand", "red_sand", "gravel", "anvil", "chipped_anvil", "damaged_anvil",
                      "dragon_egg", "white_concrete_powder", "black_concrete_powder"] {
            assert!(facts.is_falling_block(block), "{block} is a FallingBlock");
        }
        for block in ["suspicious_sand", "suspicious_gravel", "stone", "sandstone", "dirt"] {
            assert!(!facts.is_falling_block(block), "{block} does not fall");
        }
        // `isRedstoneConductor` overrides the builder default to never for these and stays the
        // default (a full cube) for stone; mud and soul sand are the two `always` overrides.
        for block in ["glass", "tinted_glass", "glass_pane", "ice", "frosted_ice", "beacon",
                      "glowstone", "sea_lantern", "redstone_block", "tnt", "observer", "piston",
                      "sticky_piston", "oak_leaves", "white_stained_glass", "copper_grate"] {
            assert_eq!(facts.redstone_conductor_of(block), Some(false), "{block}");
        }
        for block in ["stone", "dirt", "oak_planks", "mud", "soul_sand"] {
            assert_eq!(facts.redstone_conductor_of(block), Some(true), "{block}");
        }
        // `isSolidRender`: the solid full-cube renderer, which these thin shapes are not.
        for block in ["glass", "chain", "lantern", "ladder", "hopper", "cauldron", "anvil",
                      "conduit", "lily_pad", "bamboo", "sea_pickle", "scaffolding"] {
            assert_eq!(facts.solid_render_of(block), Some(false), "{block}");
        }
        for block in ["stone", "dirt", "soul_sand", "glowstone", "tnt"] {
            assert_eq!(facts.solid_render_of(block), Some(true), "{block}");
        }
        // `isSuffocating`: a full cube suffocates, glass and thin shapes do not.
        for block in ["stone", "dirt", "ice", "beacon", "soul_sand"] {
            assert!(facts.is_suffocating(block), "{block}");
        }
        for block in ["glass", "oak_leaves", "cobweb", "torch", "ladder", "oak_slab"] {
            assert!(!facts.is_suffocating(block), "{block}");
        }
        // `FireBlock`'s pair, as `FireBlock.setFlammable` installed it.
        assert_eq!(facts.fire_odds("tnt"), Some((15, 100)));
        assert_eq!(facts.fire_odds("oak_planks"), Some((5, 20)));
        assert_eq!(facts.fire_odds("white_wool"), Some((30, 60)));
        assert_eq!(facts.fire_odds("short_grass"), Some((60, 100)));
        assert_eq!(facts.fire_odds("coal_block"), Some((5, 5)));
        assert_eq!(facts.fire_odds("stone"), None);
    }

    #[test]
    fn pinned_artifact_carries_the_jar_answers() {
        if !block_behaviour_facts_test_ready() {
            return;
        }
        let facts = block_behaviour_facts().expect("artifact loaded");
        // `Container.getContainerSize()` on the block entity each type creates.
        for (block, slots) in [("chest", 27u16), ("barrel", 27), ("hopper", 5),
                               ("furnace", 3), ("dispenser", 9), ("shulker_box", 27),
                               ("chiseled_bookshelf", 6), ("brewing_stand", 5)] {
            let fact = facts.block(block).unwrap_or_else(|| panic!("{block} row"));
            assert_eq!(fact.container_slots, slots, "{block}");
        }
        // A block entity that is not a `Container` answers 0 even though it has slots.
        for block in ["beacon", "campfire", "lectern", "stone"] {
            let fact = facts.block(block).unwrap_or_else(|| panic!("{block} row"));
            assert_eq!(fact.container_slots, 0, "{block}");
        }
        // `BlockEntityType` registry ids, including the shared families.
        assert_eq!(facts.block("chest").and_then(|f| f.block_entity_type),
                   Some("minecraft:chest"));
        assert_eq!(facts.block("soul_campfire").and_then(|f| f.block_entity_type),
                   Some("minecraft:campfire"));
        assert_eq!(facts.block("white_banner").and_then(|f| f.block_entity_type),
                   Some("minecraft:banner"));
        assert_eq!(facts.block("stone").and_then(|f| f.block_entity_type), None);
        // `PushReaction` and `NoteBlockInstrument` columns.
        assert_eq!(facts.block("torch").map(|f| f.push_reaction), Some("destroy"));
        assert_eq!(facts.block("white_glazed_terracotta").map(|f| f.push_reaction),
                   Some("push_only"));
        assert_eq!(facts.block("oak_planks").map(|f| f.instrument), Some("bass"));
        assert_eq!(facts.block("air").map(|f| f.instrument), Some("harp"));
        // `FoodProperties`, `COMPOSTABLES` and `getFuel`.
        assert_eq!(facts.item("cooked_beef").map(|f| f.nutrition), Some(8));
        assert_eq!(facts.item("wheat_seeds").and_then(|f| f.composter_chance), Some(0.3));
        assert_eq!(facts.item("coal").map(|f| f.burn_ticks), Some(1600));
        assert_eq!(facts.item("diamond").map(|f| f.burn_ticks), Some(0));
        // `BlockSetType` button & pressure-plate sounds and container open/close
        // sounds (extractor_version 4).
        for (block, open, close) in [
            ("oak_button", "block.wooden_button.click_on", "block.wooden_button.click_off"),
            ("bamboo_button", "block.bamboo_wood_button.click_on", "block.bamboo_wood_button.click_off"),
            ("stone_button", "block.stone_button.click_on", "block.stone_button.click_off"),
            ("stone_pressure_plate", "block.stone_pressure_plate.click_on", "block.stone_pressure_plate.click_off"),
            ("heavy_weighted_pressure_plate", "block.metal_pressure_plate.click_on", "block.metal_pressure_plate.click_off"),
            ("chest", "block.chest.open", "block.chest.close"),
            ("ender_chest", "block.ender_chest.open", "block.ender_chest.close"),
            ("barrel", "block.barrel.open", "block.barrel.close"),
            ("shulker_box", "block.shulker_box.open", "block.shulker_box.close"),
        ] {
            let fact = facts.block(block).unwrap_or_else(|| panic!("{block} row"));
            assert_eq!(fact.open_sound, Some(open), "{block} open_sound");
            assert_eq!(fact.close_sound, Some(close), "{block} close_sound");
        }
    }

    #[test]
    fn pinned_artifact_carries_the_block_friction() {
        if !block_behaviour_facts_test_ready() {
            return;
        }
        let facts = block_behaviour_facts().expect("artifact loaded");
        // `BlockBehaviour.Properties.friction(...)`: the five blocks that leave the
        // builder's `0.6F` default, read through the accessor a consumer calls.
        for (block, friction) in [("ice", 0.98f32), ("packed_ice", 0.98),
                                  ("frosted_ice", 0.98), ("blue_ice", 0.989),
                                  ("slime_block", 0.8)] {
            assert_eq!(facts.block(block).and_then(|f| f.friction), Some(friction), "{block}");
            assert_eq!(facts.friction_of(block), friction, "{block}");
        }
        // `getSpeedFactor` and `getJumpFactor` are different builder floats: soul sand and
        // honey answer their defaults there and the plain friction default here.
        for block in ["stone", "soul_sand", "honey_block", "oak_planks"] {
            assert_eq!(facts.explicit_friction_of(block), Some(0.6), "{block}");
            assert_eq!(facts.friction_of(block), 0.6, "{block}");
        }
        // The default is not a substitute for a block the artifact does carry.
        assert_eq!(facts.explicit_friction_of("not_a_block"), None);
        assert_eq!(facts.friction_of("not_a_block"), BEHAVIOUR_FACTS_DEFAULT_FRICTION);
    }

    #[test]
    fn pinned_artifact_carries_the_redstone_components() {
        if !block_behaviour_facts_test_ready() {
            return;
        }
        let facts = block_behaviour_facts().expect("artifact loaded");
        // `BlockStateBase.isSignalSource()`: every block whose state emits a signal.
        for block in ["redstone_wire", "redstone_block", "redstone_torch", "redstone_wall_torch",
                      "lever", "repeater", "comparator", "observer", "daylight_detector",
                      "target", "sculk_sensor", "calibrated_sculk_sensor", "tripwire_hook",
                      "lightning_rod", "jukebox", "lectern", "trapped_chest", "detector_rail",
                      "oak_button", "stone_button", "polished_blackstone_button",
                      "oak_pressure_plate", "stone_pressure_plate",
                      "light_weighted_pressure_plate", "heavy_weighted_pressure_plate"] {
            assert!(facts.is_redstone_component(block), "{block} emits a signal");
        }
        // The redstone device classes: every door, trapdoor, gate, piston, rail, bulb, hopper,
        // dispenser/dropper, crafter, note block, TNT, lamp, bell, tripwire, structure and
        // command block, and big dripleaf.
        for block in ["redstone_lamp", "piston", "sticky_piston", "powered_rail",
                      "activator_rail", "hopper", "dispenser", "dropper", "crafter",
                      "note_block", "tnt", "bell", "tripwire", "structure_block",
                      "command_block", "repeating_command_block", "chain_command_block",
                      "copper_bulb", "exposed_copper_bulb", "oxidized_copper_bulb",
                      "waxed_weathered_copper_bulb", "oak_door", "iron_door",
                      "waxed_oxidized_copper_door", "crimson_door", "oak_trapdoor",
                      "iron_trapdoor", "oak_fence_gate", "bamboo_fence_gate", "big_dripleaf"] {
            assert!(facts.is_redstone_component(block), "{block} is a redstone device");
        }
        // Plain blocks and comparator-readable containers are not devices: their placement
        // must not wake a redstone pass.
        for block in ["stone", "dirt", "oak_planks", "air", "water", "glass", "oak_log", "sand",
                      "chest", "ender_chest", "barrel", "furnace", "brewing_stand", "cake",
                      "composter", "cauldron", "beehive", "bee_nest", "shulker_box",
                      "decorated_pot", "chiseled_bookshelf", "respawn_anchor",
                      "end_portal_frame", "ice", "frosted_ice", "sponge", "cactus", "rail",
                      "piston_head", "moving_piston"] {
            assert!(!facts.is_redstone_component(block), "{block} is not a redstone device");
        }
    }

    #[test]
    fn pinned_artifact_carries_the_suspicious_stew_effects() {
        if !block_behaviour_facts_test_ready() {
            return;
        }
        let facts = block_behaviour_facts().expect("artifact loaded");
        // `SuspiciousEffectHolder.getSuspiciousEffects()`: every flower's one entry, with the
        // jar's effect and the jar's duration.
        for (block, effect, duration) in [
            ("oxeye_daisy", "regeneration", 160),
            ("cornflower", "jump_boost", 120),
            ("lily_of_the_valley", "poison", 240),
            ("wither_rose", "wither", 160),
            ("poppy", "night_vision", 100),
            ("torchflower", "night_vision", 100),
            ("dandelion", "saturation", 7),
            ("blue_orchid", "saturation", 7),
            ("allium", "fire_resistance", 80),
            ("azure_bluet", "blindness", 160),
            ("red_tulip", "weakness", 180),
            ("pink_tulip", "weakness", 180),
            ("orange_tulip", "weakness", 180),
            ("white_tulip", "weakness", 180),
        ] {
            let effects = facts.suspicious_stew_effects(block)
                .unwrap_or_else(|| panic!("{block} carries a stew effect"));
            assert_eq!(effects.len(), 1, "{block}");
            assert_eq!(effects[0].effect, effect, "{block}");
            assert_eq!(effects[0].duration, duration, "{block}");
        }
        // The recipe's own out-of-list answer: a mushroom, a sapling or a plain block is not a
        // holder, so the special crafting recipe must reject it.
        for block in ["red_mushroom", "brown_mushroom", "stone", "oak_sapling", "sunflower"] {
            assert!(facts.suspicious_stew_effects(block).is_none(), "{block}");
        }
        assert_eq!(facts.suspicious_stew_effects("minecraft:poppy").map(|e| e.len()), Some(1));
    }

    #[test]
    fn pinned_artifact_carries_the_land_path_rules() {
        if !block_behaviour_facts_test_ready() {
            return;
        }
        let facts = block_behaviour_facts().expect("artifact loaded");
        // `BlockStateBase.isPathfindable(LAND)`: the passable partial shapes and the fluids.
        for block in ["air", "amethyst_cluster", "azalea", "comparator", "daylight_detector",
                      "large_amethyst_bud", "medium_amethyst_bud", "small_amethyst_bud",
                      "moss_carpet", "white_carpet", "pitcher_crop", "sculk_shrieker",
                      "turtle_egg", "ladder", "water", "lava", "flowering_azalea"] {
            assert_eq!(facts.walk_path_land(block), Some(WalkPathLand::Constant(true)), "{block}");
        }
        // The solid shapes that block a path, including the moving piston the retired Rust
        // approximation had to special-case by name.
        for block in ["stone", "oak_planks", "oak_slab", "oak_stairs", "moving_piston",
                      "piston_head", "oak_fence"] {
            assert_eq!(facts.walk_path_land(block), Some(WalkPathLand::Constant(false)), "{block}");
        }
        // The two shapes that are not a constant: a gate's `open` state and snow's layers.
        for block in ["oak_door", "iron_door", "oak_trapdoor", "oak_fence_gate",
                      "crimson_fence_gate", "waxed_copper_trapdoor"] {
            assert_eq!(facts.walk_path_land(block), Some(WalkPathLand::Property("open")), "{block}");
        }
        assert_eq!(facts.walk_path_land("snow"),
                   Some(WalkPathLand::Below { property: "layers", below: 5 }));
        assert_eq!(facts.walk_path_land("create:stone"), None);
    }

    #[test]
    fn pinned_artifact_carries_the_placement_facings() {
        if !block_behaviour_facts_test_ready() {
            return;
        }
        let facts = block_behaviour_facts().expect("artifact loaded");
        // `getStateForPlacement` faces the player for a furnace-class block, and the retired
        // hand-written Rust list's whole membership answers the same.
        for block in ["furnace", "smoker", "blast_furnace", "stonecutter", "loom", "lectern",
                      "carved_pumpkin", "jack_o_lantern", "end_portal_frame", "bee_nest",
                      "beehive", "chiseled_bookshelf", "big_dripleaf", "small_dripleaf",
                      "white_glazed_terracotta", "black_glazed_terracotta", "vault"] {
            assert_eq!(facts.placement_facing(block),
                       Some(PlacementFacing::OppositeHorizontal), "{block}");
        }
        // The neighbouring formulas that must not be folded into it.
        assert_eq!(facts.placement_facing("anvil"), Some(PlacementFacing::RightHorizontal));
        assert_eq!(facts.placement_facing("oak_stairs"), Some(PlacementFacing::Horizontal));
        assert_eq!(facts.placement_facing("decorated_pot"), Some(PlacementFacing::Horizontal));
        assert_eq!(facts.placement_facing("dispenser"), Some(PlacementFacing::VerticalUp));
        assert_eq!(facts.placement_facing("piston"), Some(PlacementFacing::VerticalUp));
        assert_eq!(facts.placement_facing("observer"), Some(PlacementFacing::VerticalDown));
        assert_eq!(facts.placement_facing("shulker_box"), Some(PlacementFacing::ClickedFace));
        assert_eq!(facts.placement_facing("hopper"), Some(PlacementFacing::ProbeDependent));
        assert_eq!(facts.placement_facing("piston_head"),
                   Some(PlacementFacing::Fixed("north")));
        // A block whose default state carries no `facing` property has no placement facing.
        for block in ["stone", "oak_planks", "water", "jukebox"] {
            assert_eq!(facts.placement_facing(block), None, "{block}");
        }
        assert_eq!(facts.placement_facing("create:furnace"), None);
    }

    #[test]
    fn facts_path_follows_the_pack_tag() {
        let path = behaviour_facts_path().expect("pack path");
        let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        assert!(name.starts_with(BEHAVIOUR_FACTS_STEM), "{name}");
        assert!(name.ends_with(".json"), "{name}");
        assert_eq!(
            path.parent(),
            crate::block_registry::VersionAssetPaths::resolve().blocks.parent(),
            "the artifact lives beside the block pack it is ordered like"
        );
    }
}

// Pinned block sound-group facts (`assets/block_sound_facts_1211.json`).
//
// Vanilla owns the block sound groups in code, not in a datapack:
// `BlockState.getSoundGroup()` answers the `SoundType` a block's
// `BlockBehaviour.Properties` carries — a volume, a pitch and five `SoundEvent`s
// (break, step, place, hit, fall). The server used to have no table for it, so
// every block sounded like nothing; a hand-written per-block list is exactly the
// defect class the data-driven rule targets, because a partial copy cannot fail,
// it just answers wrongly for the blocks it forgot.
//
// `tools/block_sound_facts.py` reads the groups from the pinned jar's live
// registries and writes `assets/block_sound_facts_1211.json`; this loader is the
// only reader. Rows are keyed by bare registry name (`oak_planks`, not
// `minecraft:oak_planks`), the spelling every consumer here already has.
static BLOCK_SOUND_FACTS: OnceLock<Option<BlockSoundFacts>> = OnceLock::new();

/// The generator, pinned in the artifact header so a hand-written or stale file is
/// rejected instead of being read as data.
const SOUND_FACTS_GENERATOR: &str = "tools/block_sound_facts.py";
const BLOCK_SOUND_FACTS_FORMAT: u64 = 1;
const SOUND_FACTS_EXTRACTOR_VERSION: u64 = 1;
/// The 1.21.1 server jar every fact was read from, the same digest
/// `tools/vanilla_java.py` pins.
const BLOCK_SOUND_FACTS_JAR_SHA1: &str = "59353fb40c36d304f2035d51e7d6e6baa98dc05c";
const BLOCK_SOUND_FACTS_MINECRAFT: &str = "1.21.1";
const SOUND_FACTS_STEM: &str = "block_sound_facts";

/// One distinct `SoundType` signature: the volume/pitch scalars and the five
/// event names in vanilla's semantic order (break, place, step, hit, fall).
/// `assets/block_sound_facts_1211.json`'s `groups` rows are keyed by list index.
pub(crate) struct BlockSoundGroupFact {
    /// `SoundType.volume` — the group volume every consumer multiplies by its own
    /// factor (place `(vol+1)/2`, step `vol*0.15`, block-fall `vol*0.5`).
    pub(crate) volume: f32,
    /// `SoundType.pitch` — multiplied the same way (place `pitch*0.8`,
    /// block-fall `pitch*0.75`).
    pub(crate) pitch: f32,
    /// `getBreakSound()` — played client-side for level event 2001.
    pub(crate) break_sound: &'static str,
    /// `getPlaceSound()` — played server-side on block placement.
    pub(crate) place_sound: &'static str,
    /// `getStepSound()` — played for footsteps.
    pub(crate) step_sound: &'static str,
    /// `getHitSound()` — the mining-crack sound the client derives locally.
    pub(crate) hit_sound: &'static str,
    /// `getFallSound()` — the block-thud played when an entity lands on it.
    pub(crate) fall_sound: &'static str,
}

/// The loaded artifact: deduplicated group table plus the per-block index.
pub(crate) struct BlockSoundFacts {
    groups: Vec<BlockSoundGroupFact>,
    /// bare block name -> index into `groups`.
    blocks: std::collections::HashMap<&'static str, u16>,
}

impl BlockSoundFacts {
    /// The sound group for a block id, bare or `minecraft:`-prefixed. A name
    /// outside the `minecraft` namespace is a modded block and has no vanilla
    /// fact.
    pub(crate) fn group_of(&self, name: &str) -> Option<&BlockSoundGroupFact> {
        self.blocks
            .get(behaviour_fact_key(name)?)
            .and_then(|index| self.groups.get(*index as usize))
    }

    /// Parse one artifact document. Header fields are checked here, not at the
    /// call site, so every consumer gets the same fail-closed answer.
    fn parse(bytes: &[u8]) -> Result<BlockSoundFacts, String> {
        let doc = jparse(bytes).ok_or("not a JSON document")?;
        if crate::json::jnum(&doc, "format") != Some(BLOCK_SOUND_FACTS_FORMAT as f64) {
            return Err(format!(
                "format {:?} != {BLOCK_SOUND_FACTS_FORMAT}",
                crate::json::jnum(&doc, "format")
            ));
        }
        if crate::json::jnum(&doc, "extractor_version")
            != Some(SOUND_FACTS_EXTRACTOR_VERSION as f64)
        {
            return Err(format!(
                "extractor_version {:?} != {SOUND_FACTS_EXTRACTOR_VERSION}",
                crate::json::jnum(&doc, "extractor_version")
            ));
        }
        if crate::json::jstr(&doc, "generated_by").as_deref() != Some(SOUND_FACTS_GENERATOR) {
            return Err(format!(
                "generated_by {:?} != {SOUND_FACTS_GENERATOR}",
                crate::json::jstr(&doc, "generated_by")
            ));
        }
        if crate::json::jstr(&doc, "minecraft").as_deref() != Some(BLOCK_SOUND_FACTS_MINECRAFT) {
            return Err(format!(
                "minecraft {:?} != {BLOCK_SOUND_FACTS_MINECRAFT}",
                crate::json::jstr(&doc, "minecraft")
            ));
        }
        if crate::json::jstr(&doc, "jar_sha1").as_deref() != Some(BLOCK_SOUND_FACTS_JAR_SHA1) {
            return Err("jar_sha1 is not the pinned 1.21.1 server jar".to_string());
        }
        let group_rows = crate::json::jarr(&doc, "groups").ok_or("no groups array")?;
        let mut groups = Vec::with_capacity(group_rows.len());
        for row in group_rows {
            let volume = behaviour_number(row, "volume").ok_or("group row without volume")? as f32;
            let pitch = behaviour_number(row, "pitch").ok_or("group row without pitch")? as f32;
            // Vanilla's SoundType fields are plain floats; a negative or NaN
            // volume would emit a packet the client clamps anyway, but a row
            // that carries one is a broken extraction, not data.
            if !(0.0..=8.0).contains(&volume) || !volume.is_finite() {
                return Err(format!("group volume {volume} out of range"));
            }
            if !(0.0..=4.0).contains(&pitch) || !pitch.is_finite() {
                return Err(format!("group pitch {pitch} out of range"));
            }
            groups.push(BlockSoundGroupFact {
                volume,
                pitch,
                break_sound: leak_str(sound_fact_text(row, "break")?),
                place_sound: leak_str(sound_fact_text(row, "place")?),
                step_sound: leak_str(sound_fact_text(row, "step")?),
                hit_sound: leak_str(sound_fact_text(row, "hit")?),
                fall_sound: leak_str(sound_fact_text(row, "fall")?),
            });
        }
        if groups.is_empty()
            || groups.iter().any(|g| {
                g.break_sound.is_empty() || g.step_sound.is_empty() || g.hit_sound.is_empty()
            })
        {
            return Err("artifact groups section is empty or incomplete".to_string());
        }
        let mut blocks = std::collections::HashMap::new();
        for row in crate::json::jarr(&doc, "blocks").ok_or("no blocks array")? {
            let name = behaviour_text(row, "name").ok_or("block row without a name")?;
            let index = behaviour_number(row, "group").ok_or("block row without group")? as usize;
            if index >= groups.len() {
                return Err(format!("{name}: group index {index} out of range"));
            }
            if blocks.insert(leak_str(name), index as u16).is_some() {
                return Err("artifact repeats a block name".to_string());
            }
        }
        if blocks.is_empty() {
            return Err("artifact blocks section is empty".to_string());
        }
        Ok(BlockSoundFacts { groups, blocks })
    }
}

/// A required sound-name field. The extractor strips the `minecraft:` namespace,
/// so a value that still carries a namespace or a path separator is a broken row.
fn sound_fact_text(row: &J, key: &str) -> Result<String, String> {
    let value = behaviour_text(row, key).ok_or_else(|| format!("group row without {key}"))?;
    if value.is_empty() || value.contains(':') || value.contains('/') {
        return Err(format!(
            "group {key} sound {value:?} is not a bare event name"
        ));
    }
    Ok(value)
}

fn sound_facts_path() -> Option<std::path::PathBuf> {
    versioned_facts_path(SOUND_FACTS_STEM)
}

fn install_block_sound_facts() -> &'static Option<BlockSoundFacts> {
    BLOCK_SOUND_FACTS.get_or_init(|| {
        let Some(path) = sound_facts_path() else {
            eprintln!("megu-server: block sound facts: no block pack directory");
            return None;
        };
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) => {
                eprintln!(
                    "megu-server: block sound facts: {}: {error} (run \
                     `python3 {SOUND_FACTS_GENERATOR} --write`); block sounds are skipped",
                    path.display()
                );
                return None;
            }
        };
        match BlockSoundFacts::parse(&bytes) {
            Ok(facts) => Some(facts),
            Err(error) => {
                eprintln!(
                    "megu-server: block sound facts: {}: {error}; block sounds are skipped",
                    path.display()
                );
                None
            }
        }
    })
}

/// The pinned sound-group facts, or `None` when the artifact is absent or fails
/// its header (already logged). Callers skip the sound in that case.
pub(crate) fn block_sound_facts() -> Option<&'static BlockSoundFacts> {
    install_block_sound_facts().as_ref()
}

#[cfg(test)]
pub(crate) mod block_sound_facts_tests {
    use super::*;

    /// Test hook: `true` when the pinned artifact loaded, `false` (with one line
    /// naming the generator) when this checkout has no generated data.
    pub(crate) fn block_sound_facts_test_ready() -> bool {
        if block_sound_facts().is_some() {
            return true;
        }
        eprintln!(
            "skipping a sound-facts assertion: run `python3 {SOUND_FACTS_GENERATOR}          --write` to generate the pinned artifact"
        );
        false
    }

    /// A minimal provenance-valid document with two groups and three blocks.
    fn fixture() -> String {
        r#"{"format":1,"extractor_version":1,
            "generated_by":"tools/block_sound_facts.py","minecraft":"1.21.1",
            "jar_sha1":"59353fb40c36d304f2035d51e7d6e6baa98dc05c",
            "groups":[
              {"volume":1.0,"pitch":1.0,"break":"block.stone.break",
               "place":"block.stone.place","step":"block.stone.step",
               "hit":"block.stone.hit","fall":"block.stone.fall"},
              {"volume":0.9,"pitch":0.8,"break":"block.sand.break",
               "place":"block.sand.place","step":"block.sand.step",
               "hit":"block.sand.hit","fall":"block.sand.fall"}],
            "blocks":[
              {"name":"stone","group":0},
              {"name":"sand","group":1},
              {"name":"oak_planks","group":0}]}"#
            .to_string()
    }

    #[test]
    fn sound_facts_loader_reads_groups_and_rejects_a_foreign_document() {
        let facts = BlockSoundFacts::parse(fixture().as_bytes()).expect("fixture parses");
        let stone = facts.group_of("stone").expect("stone row");
        assert_eq!(stone.break_sound, "block.stone.break");
        assert_eq!(stone.place_sound, "block.stone.place");
        assert_eq!(stone.step_sound, "block.stone.step");
        assert_eq!(stone.hit_sound, "block.stone.hit");
        assert_eq!(stone.fall_sound, "block.stone.fall");
        assert_eq!(stone.volume, 1.0);
        let sand = facts
            .group_of("minecraft:sand")
            .expect("namespaced sand row");
        assert_eq!(sand.volume, 0.9);
        assert_eq!(sand.pitch, 0.8);
        assert_eq!(sand.break_sound, "block.sand.break");
        // `oak_planks` shares group 0 with `stone` in this fixture.
        assert_eq!(
            facts.group_of("oak_planks").map(|g| g.break_sound),
            Some("block.stone.break")
        );
        assert!(
            facts.group_of("create:sand").is_none(),
            "modded ids have no vanilla fact"
        );

        let edited = fixture().replace(
            "59353fb40c36d304f2035d51e7d6e6baa98dc05c",
            "0000000000000000000000000000000000000000",
        );
        assert!(
            BlockSoundFacts::parse(edited.as_bytes()).is_err(),
            "a document from another jar is not read as data"
        );
        let edited = fixture().replace("tools/block_sound_facts.py", "hand-written");
        assert!(
            BlockSoundFacts::parse(edited.as_bytes()).is_err(),
            "a hand-written table is not read as data"
        );
    }

    #[test]
    fn sound_facts_loader_rejects_broken_rows() {
        // A group index outside the groups array.
        let edited = fixture().replace("\"group\":1}", "\"group\":7}");
        assert!(BlockSoundFacts::parse(edited.as_bytes()).is_err());
        // A sound name that kept its namespace or carries a path separator.
        let edited = fixture().replace("block.stone.break", "minecraft:block.stone.break");
        assert!(BlockSoundFacts::parse(edited.as_bytes()).is_err());
        let edited = fixture().replace("block.stone.break", "block/stone/break");
        assert!(BlockSoundFacts::parse(edited.as_bytes()).is_err());
        // A duplicated block row.
        let edited = fixture().replace(
            "{\"name\":\"oak_planks\",\"group\":0}",
            "{\"name\":\"stone\",\"group\":0}",
        );
        assert!(BlockSoundFacts::parse(edited.as_bytes()).is_err());
    }

    #[test]
    fn pinned_artifact_carries_the_jar_answers() {
        if !block_sound_facts_test_ready() {
            return;
        }
        let facts = block_sound_facts().expect("artifact loaded");
        for (block, sound) in [
            ("stone", "block.stone.break"),
            ("oak_planks", "block.wood.break"),
            ("sand", "block.sand.break"),
            ("gravel", "block.gravel.break"),
            ("glass", "block.glass.break"),
            ("white_wool", "block.wool.break"),
            ("slime_block", "block.slime_block.break"),
            ("honey_block", "block.honey_block.break"),
            ("netherrack", "block.netherrack.break"),
            ("soul_sand", "block.soul_sand.break"),
            ("ice", "block.glass.break"),
            ("packed_ice", "block.glass.break"),
        ] {
            let group = facts
                .group_of(block)
                .unwrap_or_else(|| panic!("{block} row"));
            assert_eq!(group.break_sound, sound, "{block} break");
        }
        // The place column is the family's own event, not a copy of break.
        assert_eq!(
            facts.group_of("stone").map(|g| g.place_sound),
            Some("block.stone.place")
        );
        assert_eq!(
            facts.group_of("oak_planks").map(|g| g.fall_sound),
            Some("block.wood.fall")
        );
    }

    #[test]
    fn sound_facts_path_follows_the_pack_tag() {
        let path = sound_facts_path().expect("pack path");
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        assert!(name.starts_with(SOUND_FACTS_STEM), "{name}");
        assert!(name.ends_with(".json"), "{name}");
        assert_eq!(
            path.parent(),
            crate::block_registry::VersionAssetPaths::resolve()
                .blocks
                .parent(),
            "the artifact lives beside the block pack it is ordered like"
        );
    }
}

#[cfg(test)]
mod w23_datapack_worldgen_tests {
    use super::*;

    fn sample_entries_all_16() -> Vec<(String, String)> {
        vec![
            (
                "data/w23/worldgen/biome/lavender.json".into(),
                r#"{"temperature":0.7,"downfall":0.4,"effects":{"sky_color":7907327}}"#.into(),
            ),
            (
                "data/w23/worldgen/noise/ridge.json".into(),
                r#"{"firstOctave":-7,"amplitudes":[1.0,2.0]}"#.into(),
            ),
            (
                "data/w23/worldgen/density_function/flat.json".into(),
                r#"{"type":"minecraft:constant","argument":0.5}"#.into(),
            ),
            (
                "data/w23/worldgen/noise_settings/custom.json".into(),
                r#"{"noise":{"min_y":-64,"height":384,"size_horizontal":1,"size_vertical":2},"default_block":{"Name":"minecraft:stone"},"default_fluid":{"Name":"minecraft:water"},"noise_router":{}}"#.into(),
            ),
            (
                "data/w23/worldgen/configured_feature/ore.json".into(),
                r#"{"type":"minecraft:ore","config":{}}"#.into(),
            ),
            (
                "data/w23/worldgen/feature/alias_tree.json".into(),
                r#"{"type":"minecraft:tree","config":{}}"#.into(),
            ),
            (
                "data/w23/worldgen/placed_feature/ore_placed.json".into(),
                r#"{"feature":"w23:ore","placement":[]}"#.into(),
            ),
            (
                "data/w23/worldgen/configured_carver/cave.json".into(),
                r#"{"type":"minecraft:cave","config":{}}"#.into(),
            ),
            (
                "data/w23/worldgen/structure/shrine.json".into(),
                r##"{"type":"minecraft:jigsaw","biomes":"#minecraft:is_overworld","step":"surface_structures"}"##.into(),
            ),
            (
                "data/w23/worldgen/structure_set/shrines.json".into(),
                r#"{"structures":[{"structure":"w23:shrine","weight":1}],"placement":{"type":"minecraft:random_spread"}}"#.into(),
            ),
            (
                "data/w23/worldgen/template_pool/shrine_start.json".into(),
                r#"{"fallback":"minecraft:empty","elements":[]}"#.into(),
            ),
            (
                "data/w23/worldgen/processor_list/mossify.json".into(),
                r#"{"processors":[]}"#.into(),
            ),
            (
                "data/w23/worldgen/world_preset/sky.json".into(),
                r#"{"dimensions":{}}"#.into(),
            ),
            (
                "data/w23/worldgen/flat_level_generator_preset/stone.json".into(),
                r#"{"display":"minecraft:stone","settings":{}}"#.into(),
            ),
            (
                "data/w23/worldgen/multi_noise_biome_source_parameter_list/overworld.json".into(),
                r#"{"preset":"minecraft:overworld"}"#.into(),
            ),
            (
                "data/w23/dimension_type/sky_dim.json".into(),
                r#"{"min_y":-64,"height":384,"logical_height":384,"coordinate_scale":1.0}"#.into(),
            ),
            (
                "data/w23/dimension/sky_dim.json".into(),
                r#"{"type":"w23:sky_dim","generator":{"type":"minecraft:noise"}}"#.into(),
            ),
        ]
    }

    #[test]
    fn all_16_worldgen_registries_load_and_validate() {
        let mut regs = DatapackWorldgenRegistries::default();
        regs.read_pack_entries("pack_a", None, &sample_entries_all_16());
        assert_eq!(regs.total_entries(), 17);
        for kind in WorldgenRegistryKind::ALL {
            assert!(
                !regs.entries_raw(kind).is_empty(),
                "expected entries for {}",
                kind.dir_name()
            );
        }
        assert!(regs
            .get(WorldgenRegistryKind::ConfiguredFeature, "w23:alias_tree")
            .is_some());
        assert!(regs
            .get(WorldgenRegistryKind::DimensionType, "w23:sky_dim")
            .is_some());
    }

    #[test]
    fn pack_overlays_and_filter_block_apply_in_vanilla_order() {
        let mut regs = DatapackWorldgenRegistries::default();
        let low = vec![
            (
                "data/minecraft/worldgen/noise_settings/overworld.json".into(),
                r#"{"noise":{"min_y":-64,"height":384,"size_horizontal":1,"size_vertical":2},"default_block":{"Name":"minecraft:stone"},"default_fluid":{"Name":"minecraft:water"},"noise_router":{"v":1}}"#.into(),
            ),
            (
                "data/minecraft/worldgen/noise_settings/hidden.json".into(),
                r#"{"noise":{"min_y":-64,"height":384,"size_horizontal":1,"size_vertical":2},"default_block":{"Name":"minecraft:stone"},"default_fluid":{"Name":"minecraft:water"},"noise_router":{}}"#.into(),
            ),
        ];
        regs.read_pack_entries("low", None, &low);

        let mcmeta = r#"{
            "pack":{"pack_format":48,"description":"high"},
            "overlays":{"entries":[
                {"formats":48,"directory":"ovl48"},
                {"formats":47,"directory":"ovl47"}
            ]},
            "filter":{"block":[{"namespace":"minecraft","path":"worldgen/noise_settings/hidden"}]}
        }"#;
        let high = vec![
            (
                "data/minecraft/worldgen/noise_settings/overworld.json".into(),
                r#"{"noise":{"min_y":-64,"height":384,"size_horizontal":1,"size_vertical":2},"default_block":{"Name":"minecraft:stone"},"default_fluid":{"Name":"minecraft:water"},"noise_router":{"v":2}}"#.into(),
            ),
            (
                "ovl48/data/minecraft/worldgen/noise_settings/overworld.json".into(),
                r#"{"noise":{"min_y":-64,"height":384,"size_horizontal":1,"size_vertical":2},"default_block":{"Name":"minecraft:stone"},"default_fluid":{"Name":"minecraft:water"},"noise_router":{"v":48}}"#.into(),
            ),
            (
                "ovl47/data/minecraft/worldgen/noise_settings/overworld.json".into(),
                r#"{"noise":{"min_y":-64,"height":384,"size_horizontal":1,"size_vertical":2},"default_block":{"Name":"minecraft:stone"},"default_fluid":{"Name":"minecraft:water"},"noise_router":{"v":47}}"#.into(),
            ),
        ];
        regs.read_pack_entries("high", Some(mcmeta), &high);

        assert!(
            regs.get(WorldgenRegistryKind::NoiseSettings, "minecraft:hidden")
                .is_none(),
            "filter.block must hide lower-pack worldgen entry"
        );
        let winning = regs
            .get(WorldgenRegistryKind::NoiseSettings, "overworld")
            .unwrap_or_default();
        assert!(
            winning.contains("\"v\":48"),
            "format-48 overlay must override primary and ignore format-47 overlay: {winning}"
        );
    }

    #[test]
    fn invalid_worldgen_entries_fail_closed() {
        let mut regs = DatapackWorldgenRegistries::default();
        assert!(!regs.read_entry(
            "bad",
            "data/bad/dimension_type/misaligned.json",
            r#"{"min_y":-64,"height":300,"logical_height":300,"coordinate_scale":1.0}"#
        ));
        assert!(!regs.read_entry(
            "bad",
            "data/bad/worldgen/noise_settings/zero_h.json",
            r#"{"noise":{"min_y":0,"height":0,"size_horizontal":1,"size_vertical":1},"default_block":{},"default_fluid":{},"noise_router":{}}"#
        ));
        assert!(!regs.read_entry("bad", "data/bad/worldgen/biome/corrupt.json", "{not json"));
        assert_eq!(regs.total_entries(), 0);
    }

    #[test]
    fn reload_worldgen_registries_publishes_directory_pack() {
        let _guard = crate::world_guard();
        let root = std::env::temp_dir().join(format!(
            "megu-w23-wg-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let pack_file = root.join("alpha/data/w23/worldgen/configured_carver/canyon.json");
        if let Some(parent) = pack_file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(
            &pack_file,
            r#"{"type":"minecraft:canyon","config":{}}"#,
        );
        let total = reload_worldgen_registries(&root);
        assert_eq!(total, 1);
        assert!(datapack_worldgen_entry(
            WorldgenRegistryKind::ConfiguredCarver,
            "w23:canyon"
        )
        .is_some());
        assert_eq!(
            datapack_worldgen_entries(WorldgenRegistryKind::ConfiguredCarver).len(),
            1
        );
        assert_eq!(datapack_worldgen_summary().len(), 16);
        let _ = std::fs::remove_dir_all(&root);
        let _ = reload_worldgen_registries(&root);
    }
}
