// SPDX-License-Identifier: LGPL-3.0-or-later
//! Container windows, sign/command-block editors, recipe book and inventory wire encodes.

use super::*;

/// One `RecipeBookType`'s settings inside Vanilla's `RecipeBookSettings`
/// (`avt.a(vw)`): `isGuiOpen` and `isFilteringCraftable`. The book's *content*
/// is not per-type — see [`RecipeBookClientState`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecipeBookSettingsState {
    /// `RecipeBookSettings.isGuiOpen(book)` — the book panel is shown.
    pub gui_open: bool,
    /// `RecipeBookSettings.isFilteringCraftable(book)` — the "craftable only"
    /// toggle.
    pub filtering_craftable: bool,
}

/// Vanilla `RecipeBook`/`ClientRecipeBook` mirror.
///
/// `RecipeBook` owns one global `known` set (`unlocked`), one global
/// `highlight` set (`highlighted`) and one `RecipeBookSettings` row per
/// `RecipeBookType` (`crj`: `0` crafting, `1` furnace, `2` blast furnace,
/// `3` smoker) — which is exactly the split the clientbound `recipe` packet
/// (`aee`) carries: four settings rows plus one recipe list.
///
/// Every field here is transported. The unlocked/highlighted ids come from the
/// clientbound `recipe` packet; the book open/filter flags come from the same
/// packet's `RecipeBookSettings` (and, between server echoes, from the
/// serverbound `recipe_book_change_settings` this client sent).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecipeBookClientState {
    pub(in crate::live_session) books:
        [RecipeBookSettingsState; megu_client::protocol::RECIPE_BOOK_TYPE_COUNT],
    /// `RecipeBook.known` — every recipe id the server reported.
    pub unlocked: BTreeSet<String>,
    /// `RecipeBook.highlight` — the ids flagged as new by an `init` state.
    pub highlighted: BTreeSet<String>,
}

impl Default for RecipeBookClientState {
    fn default() -> Self {
        Self {
            books: [RecipeBookSettingsState::default();
                megu_client::protocol::RECIPE_BOOK_TYPE_COUNT],
            unlocked: BTreeSet::new(),
            highlighted: BTreeSet::new(),
        }
    }
}

impl RecipeBookClientState {
    /// Every book's settings, in `RecipeBookType` wire order.
    pub fn books(&self) -> &[RecipeBookSettingsState] {
        &self.books
    }

    /// One book's settings by its `RecipeBookType` ordinal (`crj`), `None`
    /// outside the four vanilla books.
    pub fn book(&self, book_type: i32) -> Option<&RecipeBookSettingsState> {
        usize::try_from(book_type)
            .ok()
            .and_then(|index| self.books.get(index))
    }

    /// Mutable [`Self::book`].
    pub fn book_mut(&mut self, book_type: i32) -> Option<&mut RecipeBookSettingsState> {
        usize::try_from(book_type)
            .ok()
            .and_then(|index| self.books.get_mut(index))
    }

    /// `ClientPacketListener.handleUpdateRecipes` — apply one clientbound
    /// `recipe` state transition. `RecipeBookSettings` is written for every
    /// state; `INIT` replaces both id sets, `ADD` inserts, `REMOVE` deletes
    /// (`RecipeBook.remove` never touches the highlight set).
    pub fn apply(&mut self, update: &WireRecipeBookUpdate) {
        for (index, book) in self.books.iter_mut().enumerate() {
            if let Some(settings) = update.settings.get(index) {
                book.gui_open = settings.open;
                book.filtering_craftable = settings.filtering;
            }
        }
        match update.state {
            0 => {
                self.unlocked = update.recipes.iter().cloned().collect();
                self.highlighted = update.highlights.iter().cloned().collect();
            }
            1 => self.unlocked.extend(update.recipes.iter().cloned()),
            2 => {
                for recipe in &update.recipes {
                    self.unlocked.remove(recipe);
                }
            }
            _ => {}
        }
    }

    /// Apply one `recipe_book_change_settings` transition locally — the book's
    /// own open/filter flags, which a Vanilla server never echoes back.
    pub fn set_settings(&mut self, book_type: i32, is_open: bool, is_filtering: bool) -> bool {
        let Some(book) = self.book_mut(book_type) else {
            return false;
        };
        book.gui_open = is_open;
        book.filtering_craftable = is_filtering;
        true
    }

    /// `RecipeBook.removeHighlight` — the click that opens a recipe clears its
    /// "new" badge. Returns whether the id was highlighted.
    pub fn seen(&mut self, recipe: &str) -> bool {
        self.highlighted.remove(recipe)
    }
}

/// Vanilla 1.21.1 `LoomMenu.getSelectablePatterns(patternStack)` over
/// `catalog`, in tag-file order.
///
/// `pattern_item` is the namespaced id of the loom's pattern slot:
///
/// * empty slot — `#minecraft:no_item_required`, the shapes a loom offers with
///   no pattern item at all;
/// * a `*_banner_pattern` item — the tag that item's
///   `PROVIDES_BANNER_PATTERNS` names;
/// * anything else — no tag, so nothing (vanilla's
///   `getTag(...).orElse(List.of())`).
///
/// The order is the server's: `src/menus_and_items.rs::live_loom_patterns`
/// expands the same tag with `tag_expand_into` and keeps tag-file order, so
/// index `n` here is the pattern `container_button_click(n)` selects there.
pub fn loom_selectable_patterns(
    catalog: &BannerPatternCatalog,
    pattern_item: Option<&str>,
) -> Vec<String> {
    let Some(pattern_item) = pattern_item.filter(|item| !item.is_empty()) else {
        return catalog.expanded_members("no_item_required");
    };
    match loom_pattern_tag_for_item(pattern_item) {
        Some(tag) => catalog.expanded_members(&tag),
        None => Vec::new(),
    }
}

/// The items the stonecutter offers for `input`, in Vanilla 1.21.1
/// `StonecutterMenu.setupRecipeList` order.
///
/// Vanilla owner: `RecipeManager.getRecipesFor` filters the
/// `minecraft:stonecutting` recipes whose ingredient matches the input slot and
/// sorts them by `ItemStack.getDescriptionId()` (`block.minecraft.<path>`
/// before `item.minecraft.<path>`, then by path) and `setupRecipeList` maps each
/// to its result stack. Megu owner: this projection over the already-ingested
/// [`RecipeIndex`], reproducing the order
/// `src/menus_and_items.rs::live_stonecutter_recipes` builds for the server, so
/// `container_button_click(index)` selects the recipe the server would.
///
/// The server's builtin table (`wm_stonecut_recipes`) only *adds* rows the
/// loaded packs do not cover, and dedups — over a loaded vanilla datapack it is
/// a subset of the datapack set, so this list is index-identical there.
pub fn stonecutter_menu_recipes(index: &RecipeIndex, input: &str) -> Vec<String> {
    if input.is_empty() {
        return Vec::new();
    }
    let table = protocol_table();
    let mut offered: Vec<(bool, String, u64, u32)> = index
        .recipes
        .iter()
        .filter(|recipe| recipe.category == RecipeCategory::Stonecutting)
        .filter(|recipe| {
            recipe
                .inputs
                .iter()
                .any(|ingredient| index.ingredient_accepts(ingredient, input))
        })
        .filter_map(|recipe| recipe.outputs.first())
        .map(|output| {
            // `ItemStack.getDescriptionId()` sorts `block.minecraft.<path>`
            // before `item.minecraft.<path>`, so block-ness leads the key; the
            // registry id is `RecipeManager`'s final tiebreak.
            let is_block = table.registry_id("minecraft:block", &output.item).is_some();
            let item_id = table
                .registry_id("minecraft:item", &output.item)
                .map_or(u64::MAX, u64::from);
            (!is_block, output.item.clone(), item_id, output.count.max(1))
        })
        .collect();
    offered.sort();
    // The server drops duplicate `(result, count)` pairs after the sort
    // (`live_dp_stonecut_recipes`'s `dedup`).
    offered.dedup_by(|left, right| left.1 == right.1 && left.3 == right.3);
    offered.into_iter().map(|(_, item, _, _)| item).collect()
}

/// Decode an anonymous-NBT text component (title/subtitle/action-bar payloads)
/// into plain text via `NbtValue::extract_text`.
pub(crate) fn nbt_text(nbt_bytes: &[u8]) -> Option<String> {
    let text = WireReader::new(nbt_bytes).read_nbt().ok()?.extract_text();
    (!text.is_empty()).then_some(text)
}

/// `0xRRGGBB` → RGB triple. The wire decoder has already resolved the named
/// `ChatFormatting` colours to this packed form.
pub(in crate::live_session) fn packed_rgb(rgb: u32) -> [u8; 3] {
    [(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8]
}

/// `sign_update` C2S packet id for the negotiated protocol: `0x35` on
/// vanilla 1.21.1 / protocol 767, `0x3e` on 26.3 / protocol 777
/// (`proto/src/data_v767.rs` / `data_v777.rs` `sign_update` rows).
pub(in crate::live_session) fn sign_update_packet_id(version: megu_proto::ProtocolVersion) -> i32 {
    match version {
        megu_proto::ProtocolVersion::V26_3 => 0x3e,
        _ => 0x35,
    }
}

/// `ServerboundSignUpdatePacket` body: `Position` (packed `x:26|z:26|y:12`
/// big-endian `i64`), `is_front` bool, then the four lines as
/// VarInt-prefixed UTF-8 strings in row order.
pub(crate) fn encode_sign_update_payload(
    pos: (i32, i32, i32),
    is_front: bool,
    lines: &[String; 4],
) -> Vec<u8> {
    let mut payload = Vec::with_capacity(9 + 5 + 4 * 5);
    payload.extend_from_slice(&pack_position([pos.0, pos.1, pos.2]).to_be_bytes());
    payload.push(u8::from(is_front));
    for line in lines {
        write_string(&mut payload, line);
    }
    payload
}

pub(in crate::live_session) fn write_varlong(out: &mut Vec<u8>, value: i64) {
    let mut v = value as u64;
    loop {
        let mut byte = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if v == 0 {
            break;
        }
    }
}

pub(in crate::live_session) fn set_command_block_packet_id(
    version: megu_proto::ProtocolVersion,
) -> i32 {
    match version {
        megu_proto::ProtocolVersion::V26_3 => 0x37,
        _ => 0x30,
    }
}

pub(in crate::live_session) fn set_structure_block_packet_id(
    version: megu_proto::ProtocolVersion,
) -> i32 {
    match version {
        megu_proto::ProtocolVersion::V26_3 => 0x3c,
        _ => 0x34,
    }
}

pub(in crate::live_session) fn set_jigsaw_block_packet_id(
    version: megu_proto::ProtocolVersion,
) -> i32 {
    match version {
        megu_proto::ProtocolVersion::V26_3 => 0x3b,
        _ => 0x33,
    }
}

pub(in crate::live_session) fn jigsaw_generate_packet_id(
    version: megu_proto::ProtocolVersion,
) -> i32 {
    match version {
        megu_proto::ProtocolVersion::V26_3 => 0x1b,
        _ => 0x17,
    }
}

pub(in crate::live_session) fn encode_set_command_block_payload(
    pos: [i32; 3],
    command: &str,
    mode: i32,
    flags: u8,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + command.len());
    out.extend_from_slice(&pack_position(pos).to_be_bytes());
    write_string(&mut out, command);
    write_varint(&mut out, mode);
    out.push(flags);
    out
}

#[allow(clippy::too_many_arguments)]
pub(in crate::live_session) fn encode_set_structure_block_payload(
    pos: [i32; 3],
    action: i32,
    mode: i32,
    name: &str,
    offset: [i8; 3],
    size: [i8; 3],
    mirror: i32,
    rotation: i32,
    metadata: &str,
    integrity: f32,
    seed: i64,
    flags: u8,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(48 + name.len() + metadata.len());
    out.extend_from_slice(&pack_position(pos).to_be_bytes());
    write_varint(&mut out, action);
    write_varint(&mut out, mode);
    write_string(&mut out, name);
    out.push(offset[0].clamp(-48, 48) as u8);
    out.push(offset[1].clamp(-48, 48) as u8);
    out.push(offset[2].clamp(-48, 48) as u8);
    out.push(size[0].clamp(0, 48) as u8);
    out.push(size[1].clamp(0, 48) as u8);
    out.push(size[2].clamp(0, 48) as u8);
    write_varint(&mut out, mirror);
    write_varint(&mut out, rotation);
    write_string(&mut out, metadata);
    out.extend_from_slice(&integrity.clamp(0.0, 1.0).to_be_bytes());
    write_varlong(&mut out, seed);
    out.push(flags);
    out
}

#[allow(clippy::too_many_arguments)]
pub(in crate::live_session) fn encode_set_jigsaw_block_payload(
    pos: [i32; 3],
    name: &str,
    target: &str,
    pool: &str,
    final_state: &str,
    joint: &str,
    selection_priority: i32,
    placement_priority: i32,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(
        32 + name.len() + target.len() + pool.len() + final_state.len() + joint.len(),
    );
    out.extend_from_slice(&pack_position(pos).to_be_bytes());
    write_string(&mut out, name);
    write_string(&mut out, target);
    write_string(&mut out, pool);
    write_string(&mut out, final_state);
    write_string(&mut out, joint);
    write_varint(&mut out, selection_priority);
    write_varint(&mut out, placement_priority);
    out
}

pub(in crate::live_session) fn encode_jigsaw_generate_payload(
    pos: [i32; 3],
    levels: i32,
    keep_jigsaws: bool,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(14);
    out.extend_from_slice(&pack_position(pos).to_be_bytes());
    write_varint(&mut out, levels.clamp(0, 20));
    out.push(u8::from(keep_jigsaws));
    out
}

impl LiveSession {
    /// `block_entity_tag_query` (`0x01`) for the creative Ctrl-pick NBT clone.
    ///
    /// Vanilla queries the block entity's `saveWithFullMetadata` output through
    /// the debug stick's data path; the reply lands in `tag_query` (`0x6e`) and
    /// is carried on [`Self::picked_block_entity_tag`] for the pick to attach.
    /// Returns `false` when the bounded worker queue refused the packet.
    pub fn query_block_entity_tag(&mut self, pos: [i32; 3]) -> bool {
        self.tag_query_sequence = self.tag_query_sequence.wrapping_add(1);
        let transaction_id = self.tag_query_sequence;
        self.pending_tag_queries.insert(pos, transaction_id);
        self.send_cmd(WorkerCommand::BlockEntityTagQuery {
            transaction_id,
            pos,
        })
    }

    /// Take the block-entity NBT a Ctrl-pick collected for `pos`, if the server
    /// has answered by now.
    ///
    /// The reply lands on `WorldState::tag_query_responses` keyed by the
    /// transaction id this session issued for `pos`; the pending entry is
    /// consumed, so one query answers one pick.
    pub fn take_picked_block_entity_tag(&mut self, pos: [i32; 3]) -> Option<NbtValue> {
        let transaction_id = self.pending_tag_queries.remove(&pos)?;
        self.world
            .tag_query_responses
            .iter()
            .find(|(id, _)| *id == transaction_id)
            .and_then(|(_, nbt)| nbt.clone())
    }

    pub fn send_creative_mode_slot(&mut self, slot: i16, item_id: i32, count: i32) {
        let _ = self.send_cmd(WorkerCommand::CreativeModeSlot {
            slot,
            item_id,
            count,
        });
    }

    /// Queue one `edit_book` packet. Returns `true` only when this is a live
    /// play session and the bounded worker queue accepted the packet; callers
    /// keep the user's draft open on `false` so a full/closed queue never
    /// silently discards text.
    pub fn send_edit_book(&mut self, slot: i32, pages: Vec<String>, title: Option<String>) -> bool {
        matches!(self.status, SessionStatus::Playing)
            && self.send_cmd(WorkerCommand::EditBook { slot, pages, title })
    }

    /// The authoritative decoded stack for `slot` in `window_id`, if the
    /// server ever synced it: window `0` is the player's own inventory
    /// (`container_set_content` without an `open_screen`), every other id
    /// the matching open container. Container clicks forward this stack's
    /// component patch instead of a bare item/count pair, so enchantments,
    /// custom names, and durability survive a click round trip.
    pub fn authoritative_container_stack(
        &self,
        window_id: u8,
        slot: i16,
    ) -> Option<&ItemStackComponents> {
        let slot = i32::from(slot);
        if window_id == 0 {
            return self.player_inventory.get(&slot);
        }
        self.open_screen
            .as_ref()
            .filter(|screen| screen.window_id == i32::from(window_id))
            .and_then(|screen| screen.slots.get(&slot))
    }

    /// The authoritative carried (cursor) stack for `window_id`, mirroring
    /// [`Self::authoritative_container_stack`].
    pub fn authoritative_carried_stack(&self, window_id: u8) -> Option<&ItemStackComponents> {
        if window_id == 0 {
            return self.player_carried.as_ref();
        }
        self.open_screen
            .as_ref()
            .filter(|screen| screen.window_id == i32::from(window_id))
            .and_then(|screen| screen.carried.as_ref())
    }

    /// `container_click` — one window transaction; `changed`/`carried` are
    /// raw `Slot` wire blobs (build simple stacks via
    /// `megu_client::protocol::encode_slot_stack`). Returns `false` when the
    /// worker queue refused the command: the caller painted a prediction the
    /// server will never see, so it must restore its slots from
    /// [`Self::open_screen`] / [`Self::player_inventory`] instead of leaving
    /// ghost items on screen.
    #[allow(clippy::too_many_arguments)]
    pub fn container_click(
        &mut self,
        window_id: u8,
        state_id: i32,
        slot: i16,
        button: i8,
        mode: i32,
        changed: Vec<(i16, Vec<u8>)>,
        carried: Vec<u8>,
    ) -> bool {
        let queued = self.send_cmd(WorkerCommand::ContainerClick {
            window_id,
            state_id,
            slot,
            button,
            mode,
            changed,
            carried,
        });
        if !queued {
            self.dropped_container_clicks = self.dropped_container_clicks.wrapping_add(1);
        } else {
            // The click that consumes the ghost recipe ends the overlay.
            self.ghost_recipe = None;
        }
        queued
    }

    /// `container_button_click` — enchant-table-style button press.
    /// `container_id` is the menu's `int` id (VarInt on the wire).
    pub fn container_button_click(&mut self, container_id: i32, button_id: i32) -> bool {
        self.send_cmd(WorkerCommand::ContainerButtonClick {
            container_id,
            button_id,
        })
    }

    /// `seen_advancements` — announce the advancements screen opened on
    /// `tab` (`Some`) or closed (`None`), like vanilla's `L` key handler.
    /// The tab we announce is also remembered locally so the overlay can
    /// highlight it even before the server echoes a select packet.
    pub fn seen_advancements(&mut self, tab: Option<&str>) {
        if !matches!(self.status, SessionStatus::Playing) {
            return;
        }
        if let Some(tab) = tab {
            self.advancements_tab = Some(tab.to_owned());
        }
        let _ = self.send_cmd(WorkerCommand::SeenAdvancements {
            tab: tab.map(str::to_owned),
        });
    }

    /// `container_close` — client-initiated close; also clears the tracked
    /// open screen when it matches `window_id`.
    pub fn container_close(&mut self, window_id: u8) {
        if self
            .open_screen
            .as_ref()
            .is_some_and(|screen| screen.window_id == i32::from(window_id))
        {
            self.open_screen = None;
        }
        self.crafter_disabled_slots
            .retain(|(id, _), _| *id != window_id);
        let _ = self.send_cmd(WorkerCommand::ContainerClose { window_id });
    }

    /// Queue the anvil rename text (`0x2a`); protocol 767 accepts at most
    /// 150 Unicode scalar values.
    pub fn rename_item(&self, name: &str) -> bool {
        let bounded: String = name.chars().take(150).collect();
        self.send_cmd(WorkerCommand::RenameItem(bounded))
    }

    /// Queue a merchant offer selection (`0x2f`). Negative indices are
    /// rejected because they cannot identify a row in the open offer list.
    pub fn select_trade(&self, index: i32) -> bool {
        index >= 0 && self.send_cmd(WorkerCommand::SelectTrade { index })
    }

    /// Queue beacon effect IDs (`0x2e` in Protocol 767), preserving the
    /// protocol's optional primary and secondary effect representation.
    pub fn set_beacon(&self, primary: Option<i32>, secondary: Option<i32>) -> bool {
        self.send_cmd(WorkerCommand::SetBeacon { primary, secondary })
    }

    /// Dispatch one typed workstation action to its Protocol 767 packet
    /// emitter. The UI remains responsible for producing a valid action;
    /// each packet method still enforces its own wire bounds.
    pub fn dispatch_workstation_action(
        &mut self,
        action: &megu_ui::container_screen::WorkstationAction,
    ) -> bool {
        use megu_ui::container_screen::WorkstationAction;
        match action {
            WorkstationAction::RenameItem(text) => self.rename_item(text),
            WorkstationAction::SetBeacon { primary, secondary } => {
                self.set_beacon(*primary, *secondary)
            }
            WorkstationAction::SelectTrade(index) => self.select_trade(*index),
            WorkstationAction::ClickButton(button_id) => {
                let Some(container_id) = self.open_screen.as_ref().map(|screen| screen.window_id)
                else {
                    return false;
                };
                self.send_cmd(WorkerCommand::ContainerButtonClick {
                    container_id,
                    button_id: *button_id,
                })
            }
            // Recipe book: `recipe_book_change_settings` /
            // `recipe_book_seen_recipe` / `place_recipe`. All three keep the
            // book's local mirror in step with the packet they send.
            WorkstationAction::RecipeBookSettings {
                book_type,
                open,
                filtering,
            } => self.send_recipe_book_change_settings(*book_type, *open, *filtering),
            WorkstationAction::SeenRecipe(recipe) => self.send_recipe_book_seen_recipe(recipe),
            WorkstationAction::PlaceRecipe {
                window_id,
                recipe,
                make_all,
            } => self.send_place_recipe(*window_id, recipe, *make_all),
            WorkstationAction::ToggleCrafterSlot { slot, disabled } => {
                if !(0..9).contains(slot) {
                    return false;
                }
                let Some(window_id) = self.open_screen.as_ref().map(|screen| screen.window_id)
                else {
                    return false;
                };
                // Protocol 767 `container_slot_state_changed` (`0x10`): `state = true` enables the slot.
                self.send_cmd(WorkerCommand::ContainerSlotStateChanged {
                    slot_id: *slot,
                    window_id,
                    state: !*disabled,
                })
            }
        }
    }

    /// Queue one crafter disabled-state transition (`0x10`). Only grid
    /// slots 0..=8 are valid in the 1.21.1 menu.
    pub fn set_crafter_slot_disabled(
        &mut self,
        window_id: u8,
        slot_id: i32,
        disabled: bool,
    ) -> bool {
        if !(0..9).contains(&slot_id) {
            return false;
        }
        if !self.send_cmd(WorkerCommand::ContainerSlotStateChanged {
            slot_id,
            window_id: i32::from(window_id),
            state: !disabled,
        }) {
            return false;
        }
        self.crafter_disabled_slots
            .insert((window_id, slot_id), disabled);
        true
    }

    /// Toggle and send one crafter grid slot; returns the new disabled state
    /// only when the worker accepted the packet.
    pub fn toggle_crafter_slot(&mut self, window_id: u8, slot_id: i32) -> Option<bool> {
        if !(0..9).contains(&slot_id) {
            return None;
        }
        let next = !self
            .crafter_disabled_slots
            .get(&(window_id, slot_id))
            .copied()
            .unwrap_or(false);
        self.set_crafter_slot_disabled(window_id, slot_id, next)
            .then_some(next)
    }

    /// `place_recipe` — the recipe browser `+` / recipe-book grid-fill request for
    /// `recipe` in window `window_id` (`0` is the window-0 player
    /// inventory's 2×2 grid). `make_all` is vanilla's shift-click flag
    /// (fill as many times as ingredients allow).
    ///
    /// Every request is recorded in [`Self::place_recipe_requests`] (the
    /// bounded UI-visible log that proves the dispatch path executed);
    /// the return value is whether the worker queue actually accepted it.
    /// Requests while not `Playing` are refused with `false` and not logged.
    pub fn send_place_recipe(&mut self, window_id: u8, recipe: &str, make_all: bool) -> bool {
        if !matches!(self.status, SessionStatus::Playing) {
            return false;
        }
        if self.place_recipe_requests.len() < 64 {
            self.place_recipe_requests
                .push((window_id, recipe.to_owned(), make_all));
        }
        self.send_cmd(WorkerCommand::PlaceRecipe {
            window_id,
            recipe: recipe.to_owned(),
            make_all,
        })
    }

    /// `recipe_book_change_settings` — the vanilla book toggle/filter button
    /// for `book_type` (`RecipeBookType` ordinal). The local
    /// [`Self::recipe_book`] settings are updated first because a Vanilla
    /// server never echoes these flags back; the packet only persists them for
    /// the next join. Returns whether the worker queue accepted it.
    pub fn send_recipe_book_change_settings(
        &mut self,
        book_type: i32,
        is_open: bool,
        is_filtering: bool,
    ) -> bool {
        if !matches!(self.status, SessionStatus::Playing) {
            return false;
        }
        if !self
            .recipe_book
            .set_settings(book_type, is_open, is_filtering)
        {
            return false;
        }
        if self.recipe_book_settings_requests.len() < 64 {
            self.recipe_book_settings_requests
                .push((book_type, is_open, is_filtering));
        }
        self.send_cmd(WorkerCommand::RecipeBookChangeSettings {
            book_type,
            open: is_open,
            filtering: is_filtering,
        })
    }

    /// `recipe_book_seen_recipe` — clear one recipe's "new" badge and tell the
    /// server it was seen (`RecipeBook.removeHighlight` +
    /// `ServerboundRecipeBookSeenRecipePacket`). Returns whether the worker
    /// queue accepted it.
    pub fn send_recipe_book_seen_recipe(&mut self, recipe: &str) -> bool {
        if !matches!(self.status, SessionStatus::Playing) {
            return false;
        }
        self.recipe_book.seen(recipe);
        if self.recipe_book_seen_requests.len() < 64 {
            self.recipe_book_seen_requests.push(recipe.to_owned());
        }
        self.send_cmd(WorkerCommand::RecipeBookSeenRecipe {
            recipe: recipe.to_owned(),
        })
    }

    /// Take the validated `transfer` reconnect target, if one arrived.
    pub fn take_pending_transfer(&mut self) -> Option<TransferTarget> {
        self.pending_transfer.take()
    }

    /// Take the pending `open_sign_editor` request the window turns into
    /// a `UiState::sign_editor` session: `(block_pos, is_front)`.
    pub fn take_pending_sign_editor(&mut self) -> Option<((i32, i32, i32), bool)> {
        self.pending_sign_editor.take()
    }

    /// Drain pending `open_book` hand instructions in arrival order. The
    /// window resolves each against the live inventory because the packet
    /// itself carries only the hand enum.
    pub fn drain_open_book_hands(&mut self) -> Vec<u8> {
        self.pending_open_book_hands.drain(..).collect()
    }

    /// Queue the sign-edit screen's `sign_update` packet: packed block
    /// position + front/back flag + the four lines, encoded by the
    /// worker and sent via `send_raw`. Returns whether the worker queue
    /// accepted the command.
    pub fn send_update_sign(
        &self,
        pos: (i32, i32, i32),
        is_front: bool,
        lines: [String; 4],
    ) -> bool {
        self.send_cmd(WorkerCommand::UpdateSign {
            pos,
            is_front,
            lines,
        })
    }

    /// Queue `set_command_block` for the command block editor screen.
    pub fn send_set_command_block(
        &self,
        pos: [i32; 3],
        command: String,
        mode: i32,
        flags: u8,
    ) -> bool {
        self.send_cmd(WorkerCommand::SetCommandBlock {
            pos,
            command,
            mode,
            flags,
        })
    }

    /// Queue `set_structure_block` for the structure block editor screen.
    #[allow(clippy::too_many_arguments)]
    pub fn send_set_structure_block(
        &self,
        pos: [i32; 3],
        action: i32,
        mode: i32,
        name: String,
        offset: [i8; 3],
        size: [i8; 3],
        mirror: i32,
        rotation: i32,
        metadata: String,
        integrity: f32,
        seed: i64,
        flags: u8,
    ) -> bool {
        self.send_cmd(WorkerCommand::SetStructureBlock {
            pos,
            action,
            mode,
            name,
            offset,
            size,
            mirror,
            rotation,
            metadata,
            integrity,
            seed,
            flags,
        })
    }

    /// Queue `set_jigsaw_block` for the jigsaw block editor screen.
    #[allow(clippy::too_many_arguments)]
    pub fn send_set_jigsaw_block(
        &self,
        pos: [i32; 3],
        name: String,
        target: String,
        pool: String,
        final_state: String,
        joint: String,
        selection_priority: i32,
        placement_priority: i32,
    ) -> bool {
        self.send_cmd(WorkerCommand::SetJigsawBlock {
            pos,
            name,
            target,
            pool,
            final_state,
            joint,
            selection_priority,
            placement_priority,
        })
    }

    /// Queue `jigsaw_generate` for the jigsaw block editor screen.
    pub fn send_jigsaw_generate(&self, pos: [i32; 3], levels: i32, keep_jigsaws: bool) -> bool {
        self.send_cmd(WorkerCommand::JigsawGenerate {
            pos,
            levels,
            keep_jigsaws,
        })
    }

    pub(in crate::live_session) fn decode_container_slot_payload(
        raw_payload: &[u8],
        slot_count: i32,
        mut insert_slot: impl FnMut(i32, ItemStackComponents),
    ) -> Option<ItemStackComponents> {
        let mut offset = 0usize;
        for index in 0..slot_count {
            let tail = &raw_payload[offset.min(raw_payload.len())..];
            match decode_item_stack_components(tail) {
                Ok((stack, consumed)) => {
                    offset += consumed;
                    insert_slot(index, stack);
                }
                Err(_) => break,
            }
        }
        // The carried item follows the slot array.
        if offset < raw_payload.len() {
            decode_item_stack_components(&raw_payload[offset..])
                .ok()
                .map(|(carried, _)| carried)
        } else {
            None
        }
    }
}
