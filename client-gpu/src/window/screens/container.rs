// SPDX-License-Identifier: LGPL-3.0-or-later
//! Container screen mirror: slots, dynamic menus, workstation selectors and click lowering.

use super::*;

pub(in crate::window) fn merchant_offer_views(
    offers: &[megu_client::protocol::MerchantOfferEntry],
) -> Vec<MerchantOfferView> {
    offers
        .iter()
        .map(|offer| {
            let item_name = |id: i64| {
                crate::recipe_ingest::item_name_for_id(u32::try_from(id).unwrap_or_default())
            };
            let base_cost = offer.cost_a.count.max(1) as f32;
            let adjustment = (base_cost * offer.demand as f32 * offer.price_multiplier).floor();
            let effective = (base_cost + adjustment + offer.special_price as f32)
                .floor()
                .max(1.0)
                .min(u32::MAX as f32) as u32;
            let output = decode_merchant_result_slot(&offer.result_slot_wire)
                .map(|(item, _count)| item_name(i64::from(item)))
                .unwrap_or_else(|| "minecraft:air".to_owned());
            MerchantOfferView {
                input1: item_name(offer.cost_a.item),
                input2: offer.cost_b.as_ref().map(|cost| item_name(cost.item)),
                output,
                original_cost: offer.cost_a.count.max(0) as u32,
                effective_cost: effective,
                uses: offer.uses.max(0) as u32,
                max_uses: offer.max_uses.max(0) as u32,
                out_of_stock: offer.disabled || offer.uses >= offer.max_uses,
            }
        })
        .collect()
}

/// Decode the Protocol 767 result `Slot` from one merchant offer.
pub fn decode_merchant_result_slot(wire: &[u8]) -> Option<(i32, i32)> {
    let (stack, used) = decode_item_stack_components(wire).ok()?;
    (used == wire.len() && stack.count > 0).then_some((stack.item_id, stack.count))
}

pub(in crate::window) fn protocol_767_table() -> &'static megu_proto::ProtocolTable {
    static TABLE: std::sync::OnceLock<megu_proto::ProtocolTable> = std::sync::OnceLock::new();
    TABLE.get_or_init(megu_proto::ProtocolTable::v767_builtin)
}

pub(crate) fn decode_stack_component(
    stack: &ItemStackComponents,
    component_name: &str,
) -> Option<megu_proto::item_components::VerifiedComponent> {
    let table = protocol_767_table();
    let type_id = table.registry_id("minecraft:data_component_type", component_name)?;
    let patch = stack
        .added
        .iter()
        .find(|component| u32::try_from(component.type_id).ok() == Some(type_id))?;
    megu_proto::item_components::VerifiedComponent::decode(&megu_proto::RawComponent {
        type_id,
        data: patch.data.clone(),
    })
    .ok()
}

/// Vanilla `MobEffectInstance.getEffectName`: the localized `MobEffect`
/// display name plus the `enchantment.level.<n>` suffix (`getAmplifier() + 1`)
/// for amplifiers `1..=9`.
pub(in crate::window) fn effect_instance_name(
    assets: Option<&crate::vanilla_assets_bridge::VanillaRuntimeAssets>,
    name: &str,
    amplifier: u8,
) -> String {
    let Some(language) = assets.map(|assets| &assets.i18n.language) else {
        return name.to_owned();
    };
    let base = language.effect_display_name(&format!("minecraft:{name}"));
    if (1..=9).contains(&amplifier) {
        let key = format!("enchantment.level.{}", u16::from(amplifier) + 1);
        if let Some(level) = language.translate(&key) {
            return format!("{base} {level}");
        }
    }
    base
}

/// `LecternScreen.updateBook` → `BookViewScreen.BookAccess.fromItem`: the
/// page list of the stack in the lectern's synced slot. A non-book stack (or
/// an undecodable component) yields no pages, which leaves the empty page
/// frame vanilla shows for an empty lectern.
pub(in crate::window) fn lectern_book_pages(stack: Option<&ItemStackComponents>) -> Vec<String> {
    let Some(stack) = stack.filter(|stack| stack.count > 0) else {
        return Vec::new();
    };
    let item = protocol_767_table().registry_name("minecraft:item", stack.item_id.max(0) as u32);
    match item {
        Some("minecraft:written_book") => {
            match decode_stack_component(stack, "minecraft:written_book_content") {
                Some(megu_proto::item_components::VerifiedComponent::WrittenBookContent(book)) => {
                    book.pages
                        .iter()
                        .map(|page| {
                            WireReader::new(&page.text)
                                .read_nbt()
                                .map(|nbt| nbt.extract_text())
                                .unwrap_or_default()
                        })
                        .collect()
                }
                _ => Vec::new(),
            }
        }
        Some("minecraft:writable_book") => {
            match decode_stack_component(stack, "minecraft:writable_book_content") {
                Some(megu_proto::item_components::VerifiedComponent::WritableBookContent(
                    pages,
                )) => pages.into_iter().map(|page| page.text).collect(),
                _ => Vec::new(),
            }
        }
        _ => Vec::new(),
    }
}

pub(in crate::window) fn merchant_signature(offers: &[megu_client::protocol::MerchantOfferEntry]) -> u64 {
    let mut hash = FNV1A64_OFFSET_BASIS;
    let mut mix = |value: u64| {
        hash ^= value;
        hash = hash.wrapping_mul(FNV1A64_PRIME);
    };
    for offer in offers {
        mix(offer.cost_a.item as u64);
        mix(offer.cost_a.count as u64);
        mix(offer.cost_b.as_ref().map_or(0, |cost| cost.item as u64));
        mix(offer.cost_b.as_ref().map_or(0, |cost| cost.count as u64));
        mix(offer.uses as u64);
        mix(offer.max_uses as u64);
        mix(offer.special_price as u64);
        mix(offer.demand as u64);
        mix(offer.price_multiplier.to_bits() as u64);
        mix(u64::from(offer.disabled));
        for byte in &offer.result_slot_wire {
            mix(u64::from(*byte));
        }
    }
    hash
}

/// Non-registry menu id for the client-side window-0 player inventory —
/// `menu_schema` owns `0..=24` and this sentinel can never collide.
pub const PLAYER_INVENTORY_MENU_ID: u32 = u32::MAX;

/// Vanilla window-0 player inventory layout (46 slots): crafting output +
/// 2x2 grid + 4 armor + offhand as "container" slots, then the standard
/// 27+9 region `inventory_start = 9` describes.
pub(in crate::window) static PLAYER_INVENTORY_SLOTS: [SlotDef; 10] = [
    SlotDef::new(0, 154, 28, SlotKind::Output),
    SlotDef::new(1, 98, 18, SlotKind::Input),
    SlotDef::new(2, 116, 18, SlotKind::Input),
    SlotDef::new(3, 98, 36, SlotKind::Input),
    SlotDef::new(4, 116, 36, SlotKind::Input),
    SlotDef::new(5, 8, 8, SlotKind::Armor),
    SlotDef::new(6, 8, 26, SlotKind::Armor),
    SlotDef::new(7, 8, 44, SlotKind::Armor),
    SlotDef::new(8, 8, 62, SlotKind::Armor),
    SlotDef::new(45, 77, 62, SlotKind::Offhand),
];

/// The `E`-key screen's schema: vanilla's own 46-slot player inventory,
/// rendered by the same [`ContainerScreenState`] every server menu uses.
pub static PLAYER_INVENTORY_SCHEMA: MenuScreenSchema = MenuScreenSchema {
    menu_id: PLAYER_INVENTORY_MENU_ID,
    name: "minecraft:inventory",
    // `InventoryScreen` is the one container screen that also paints
    // `EffectRenderingInventoryScreen`'s effect column.
    screen: MenuScreenKind::Inventory,
    panel_w: 176.0,
    panel_h: 166.0,
    container_slots: &PLAYER_INVENTORY_SLOTS,
    has_player_inventory: true,
    inventory_start: 9,
    slot_count: 46,
    inventory_origin_x: 8,
    inventory_origin_y: 84,
    buttons: &[],
    property_bars: &[],
    recipe_book: Some(RecipeBookKind::Crafting),
};

/// The two opt-in inventory helpers (`seamless_qol.auto_replenish` /
/// `seamless_qol.quick_stack_nearby`), latched by
/// [`GpuApp::arm_builtin_qol_gates`] from the `client-ui` accessors that
/// already fold in the Mod Manager's deference classifier.
///
/// Both flags default to `false`: with them off the host sends exactly the
/// clicks the player made and mutates nothing, which is vanilla 1.21.1.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::window) struct InventoryHelperGates {
    /// Refill the selected hotbar slot from the inventory once it runs out.
    pub(in crate::window) auto_replenish: bool,
    /// Deposit every carried stack the open container already holds, on the
    /// inventory key's quick-stack pass.
    pub(in crate::window) quick_stack_nearby: bool,
}

impl GpuApp {
    /// `true` while `container_screen` is the window-0 player inventory.
    pub fn own_inventory_open(&self) -> bool {
        self.own_inventory_open
    }

    /// Slot count of the open container surface (own inventory or server
    /// screen), `None` when no surface is up.
    pub fn container_slot_count(&self) -> Option<usize> {
        self.container_screen
            .as_ref()
            .map(ContainerScreenState::slot_count)
    }

    /// One slot of the open container surface.
    pub fn container_slot(&self, index: usize) -> Option<UiItemStack> {
        self.container_screen.as_ref()?.slot(index).cloned()
    }

    /// Set the hovered container slot — the host-side mirror of
    /// [`ContainerScreenState::hover`] (cursor hover for mouse, and the
    /// path gamepad-style focus movement uses).
    pub fn set_container_hover(&mut self, slot: Option<usize>) {
        if let Some(screen) = &mut self.container_screen {
            screen.hover(slot);
        }
    }

    /// Open the client-side player inventory surface.
    pub fn open_player_inventory(&mut self) {
        self.open_own_inventory();
    }

    pub(in crate::window) fn localized_item_stack(
        assets: Option<&crate::vanilla_assets_bridge::VanillaRuntimeAssets>,
        item_id: i32,
        count: i32,
    ) -> UiItemStack {
        let numeric_id = item_id.max(0) as u32;
        let namespaced_id = crate::recipe_ingest::item_name_for_id(numeric_id);
        let display_name = assets
            .map(|assets| assets.i18n.language.item_display_name(&namespaced_id))
            .unwrap_or_else(|| namespaced_id.clone());
        UiItemStack::new(numeric_id, count.clamp(0, 255) as u8)
            .with_namespaced_id(namespaced_id)
            .with_name(display_name)
    }

    pub(in crate::window) fn localized_menu_title(&self, menu_id: u32, fallback: &str) -> String {
        let key = match menu_id {
            0..=5 => "container.chest",
            6 => "container.dispenser",
            7 => "container.crafter",
            8 => "container.repair",
            9 => "container.beacon",
            10 => "container.blast_furnace",
            11 => "container.brewing",
            12 => "container.crafting",
            13 => "container.enchant",
            14 => "container.furnace",
            15 => "container.grindstone",
            16 => "container.hopper",
            17 => "container.lectern",
            18 => "container.loom",
            19 => "container.villager",
            20 => "container.shulkerBox",
            21 => "container.upgrade",
            22 => "container.smoker",
            23 => "container.cartography_table",
            24 => "container.stonecutter",
            // `InventoryScreen.<init>` builds its title component from
            // `container.crafting` and `renderLabels` draws that title alone, so
            // window 0 is never titled `container.inventory` — that key is the
            // lower caption on the *other* screens.
            PLAYER_INVENTORY_MENU_ID => "container.crafting",
            _ => return fallback.to_owned(),
        };
        // The `E`-key inventory carries no `container.inventory` fallback either.
        let fallback = match menu_id {
            PLAYER_INVENTORY_MENU_ID => "Crafting",
            _ => fallback,
        };
        self.vanilla_runtime_assets
            .as_ref()
            .and_then(|assets| assets.i18n.language.translate(key))
            .map(str::to_owned)
            .unwrap_or_else(|| fallback.to_owned())
    }

    /// Localized container title with Vanilla key lookup and a stable
    /// English/schema fallback when no language pack was found.
    pub fn translated_container_title(&self, menu_id: u32) -> String {
        self.localized_menu_title(menu_id, "Container")
    }

    /// Close the window-0 inventory: `E` or `Escape`, with the vanilla
    /// `container_close(0)` notification when a session is live.
    pub(in crate::window) fn close_own_inventory(&mut self) {
        self.own_inventory_open = false;
        self.container_screen = None;
        self.close_runtime_menu();
        if let Some(live) = &mut self.live {
            live.container_close(0);
        }
        self.maybe_regrab();
    }

    /// Close whatever container surface is up: the own inventory, or the
    /// server-driven screen (sending its `container_close`).
    pub(in crate::window) fn close_container_surface(&mut self) -> bool {
        if self.own_inventory_open {
            self.close_own_inventory();
            return true;
        }
        if let Some(screen) = self.container_screen.take() {
            if let Some(live) = &mut self.live {
                live.container_close(screen.window_id);
            }
            self.maybe_regrab();
            return true;
        }
        false
    }

    /// Ghost-item guard: a `container_click` the worker queue refused
    /// (`Err(TrySendError::Full)`) never reaches the server, so the slot the
    /// screen already painted is a prediction nobody will confirm. Rebuild
    /// the surface from the authoritative `open_screen` / `player_inventory`
    /// mirror the moment the drop counter moves — before this frame draws —
    /// instead of leaving the stack stranded until the next server
    /// `state_id` bump (which may never come).
    fn resync_container_after_dropped_clicks(&mut self) {
        let dropped = self
            .live
            .as_ref()
            .map_or(0, |live| live.dropped_container_clicks);
        if dropped == self.seen_container_click_drops {
            return;
        }
        self.seen_container_click_drops = dropped;
        if self.own_inventory_open {
            // Window 0 has no server menu: `open_own_inventory` rebuilds the
            // 46 slots from `live.player_inventory`/`player_carried`.
            self.open_own_inventory();
        } else {
            // Dropping the surface makes `sync_container_screen` take its
            // `opened_now` path, which re-creates every slot and the cursor
            // from `live.open_screen` — predictions included, since a fresh
            // `ContainerScreenState` starts empty.
            self.container_screen = None;
        }
    }

    /// Mirror the open runtime menu's `DataSlot` values into its bars.
    ///
    /// `properties` is the session's `container_set_data` mirror for this
    /// window (`LiveSession::container_properties`, which survives an open
    /// packet that arrived *after* the values). Each pair is routed through
    /// [`megu_ui::gui_bridge::apply_dynamic_data_slot`] — the one authoritative
    /// `DataSlot → bar fill` mapping, computed by the same
    /// `ContainerScreenState::bar_fraction` the painter reads — and the fills it
    /// returns are kept for diagnostics/tests.
    fn sync_dynamic_menu_properties(&mut self, properties: &[(i16, i16)]) {
        // Take/put-back instead of cloning: the descriptor holds the menu's whole
        // slot and bar table, and this runs every frame.
        let Some(open) = self.dynamic_menu_open.take() else {
            return;
        };
        let Some(screen) = self.container_screen.as_mut() else {
            self.dynamic_menu_open = Some(open);
            return;
        };
        // Only the *runtime* screen on this window owns these bars: a vanilla
        // screen that reused the window id keeps its own `PropertyBarDef` table.
        if !screen.matches_dynamic_open(&open.menu_id, open.window_id) {
            self.dynamic_menu_open = Some(open);
            return;
        }
        let mut fills = Vec::new();
        for (property, value) in properties {
            fills.extend(megu_ui::gui_bridge::apply_dynamic_data_slot(
                screen, &open, *property, *value,
            ));
        }
        self.dynamic_menu_bar_fills = fills;
        self.dynamic_menu_open = Some(open);
    }

    /// Keep an open runtime menu screen alive when the session has no
    /// `open_screen` for it (a modded server may open the menu with only the
    /// `DMO1` descriptor). Returns `true` when the frame's screen is a runtime
    /// menu and was handled here.
    fn sync_dynamic_menu_screen(&mut self) -> bool {
        let Some(open) = self.dynamic_menu_open.take() else {
            return false;
        };
        if !self.container_screen.as_ref().is_some_and(|screen| {
            screen.matches_dynamic_open(&open.menu_id, open.window_id)
        }) {
            // The screen was closed by another path; drop the descriptor with
            // it so a stale bar table cannot drive a later vanilla screen.
            self.dynamic_menu_bar_fills.clear();
            return false;
        }
        let window = i32::from(open.window_id);
        self.dynamic_menu_open = Some(open);
        let properties: Vec<(i16, i16)> = self.live.as_ref().map_or_else(Vec::new, |live| {
            live.container_properties
                .iter()
                .filter(|((id, _), _)| *id == window)
                .map(|((_, property), value)| (*property, *value))
                .collect()
        });
        self.sync_dynamic_menu_properties(&properties);
        true
    }

    /// Mirror the live session's server-driven `open_screen` into a
    /// `ContainerScreenState`: the schema comes from `menu_schema` (all 25
    /// vanilla `0x33` menus), slots/carried refresh when `state_id` bumps,
    /// and the pointer is released while a screen is up (vanilla mouse
    /// behavior).
    pub(in crate::window) fn sync_container_screen(&mut self) {
        // Runtime menus arrive on their own channel, before the `open_screen`
        // mirror below runs.
        self.apply_mod_menu_frames();
        self.resync_container_after_dropped_clicks();
        // `F3 + H` advanced tooltips decorate the slot stacks below; the
        // client-ui tooltip renders lore, so the debug suffix rides there.
        let advanced_tooltips = self.input_router.debug_chords.advanced_tooltips;
        // Opt-in Shulker Box / Bundle tooltip peek: the container contents the
        // stack carries become tooltip rows — only while the player opted in
        // *and* no installed tooltip mod owns the feature, so a vanilla
        // tooltip stays bare.
        let container_tooltip_peek = self.ui.settings.qol.shulker_tooltip_peek
            && !self
                .ui
                .mod_manager
                .defers_to_mod(BuiltinQolFeature::ContainerTooltipPreview);
        let tooltip_lang = self.ui.lang();
        // Phase 1: resolve the schema + snapshot the shared state under an
        // immutable borrow of `self.live`.
        struct Snapshot {
            schema: &'static megu_ui::container_screen::MenuScreenSchema,
            window_id: u8,
            state_id: i32,
            properties: std::collections::BTreeMap<i16, i16>,
            title_nbt: Vec<u8>,
            title_text: Option<String>,
            merchant_signature: Option<u64>,
            merchant_offers: Option<Vec<MerchantOfferView>>,
        }
        let previous_merchant_signature = self.merchant_offer_signature;
        let snap = self.live.as_ref().and_then(|live| {
            let open = live.open_screen.as_ref()?;
            // Resolve all 25 Vanilla 1.21.1 menus (`0..=24`) directly through
            // `menu_schema`; modded `menu_type` ids outside that table fall
            // back to the closest generic 9×N grid sized by the server's
            // `container_set_content` count, instead of dropping the screen.
            let schema = u32::try_from(open.menu_type)
                .ok()
                .and_then(menu_schema)
                .or_else(|| menu_schema_or_generic(open.menu_type, open.content_slot_count))?;
            let window_id = u8::try_from(open.window_id).ok()?;
            let merchant_panel = live.world.merchant_panels.get(&window_id);
            let merchant_signature = merchant_panel.map(|panel| merchant_signature(&panel.offers));
            let merchant_offers = merchant_panel
                .filter(|_| {
                    previous_merchant_signature
                        != merchant_signature.map(|signature| (window_id, signature))
                })
                .map(|panel| merchant_offer_views(&panel.offers));
            Some(Snapshot {
                schema,
                window_id,
                state_id: open.state_id,
                properties: open.properties.clone(),
                title_nbt: open.title_nbt.clone(),
                title_text: open.title_text.clone(),
                merchant_signature,
                merchant_offers,
            })
        });
        // Phase 2: mutate `self.container_screen` / grab state freely.
        match snap {
            Some(Snapshot {
                schema,
                window_id,
                state_id,
                properties,
                title_nbt,
                title_text,
                merchant_signature,
                merchant_offers,
            }) => {
                // A modded menu's fallback grid is sized from the first
                // `container_set_content` count, so the resolved schema can
                // widen after the open packet. Rebuild the surface when that
                // happens: the `opened_now` path below re-creates every slot
                // from the live mirror.
                //
                // The identity test is `matches_open` (same `minecraft:menu`
                // row) or, for a runtime menu, `matches_dynamic_open` (same
                // `MenuType` id). A dynamic screen borrows the shared
                // `DYNAMIC_MENU_SHELL` layout static, so pointer identity would
                // match every runtime menu against every other one — the
                // resolved `MenuType` id is the only sound key.
                let dynamic_menu_id = self
                    .dynamic_menu_open
                    .as_ref()
                    .filter(|open| open.window_id == window_id)
                    .map(|open| open.menu_id.clone());
                if self.container_screen.as_ref().is_some_and(|screen| {
                    screen.window_id == window_id
                        && !screen.matches_open(schema, window_id)
                        && !dynamic_menu_id
                            .as_deref()
                            .is_some_and(|menu_id| screen.matches_dynamic_open(menu_id, window_id))
                }) {
                    self.container_screen = None;
                }
                let localized_title = title_text
                    .filter(|title| !title.trim().is_empty())
                    .or_else(|| {
                        WireReader::new(&title_nbt)
                            .read_nbt()
                            .ok()
                            .and_then(|nbt| component_label_from_nbt(&nbt))
                            .filter(|title| !title.trim().is_empty())
                    })
                    .unwrap_or_else(|| self.localized_menu_title(schema.menu_id, schema.name));
                // A server-opened window always replaces the local
                // inventory surface.
                self.own_inventory_open = false;
                let opened_now = !matches!(
                    &self.container_screen,
                    Some(screen) if screen.window_id == window_id
                );
                let rename_initial = if opened_now && schema.menu_id == 8 {
                    self.live
                        .as_ref()
                        .and_then(|live| live.open_screen.as_ref())
                        .and_then(|open| open.slots.get(&0))
                        .filter(|stack| stack.item_id != 0)
                        .map(|stack| {
                            crate::recipe_ingest::item_name_for_id(stack.item_id.max(0) as u32)
                        })
                } else {
                    None
                };
                if opened_now {
                    self.container_screen = Some(ContainerScreenState::new(
                        schema,
                        window_id,
                        state_id,
                        localized_title.clone(),
                    ));
                    self.set_cursor_grab(false);
                }
                // A runtime menu's bars are filled from the session's
                // `DataSlot` mirror through the shared mapping owner
                // (`apply_dynamic_data_slot`). Routed before the screen borrow
                // below, because the mapping needs `&mut self`.
                let dynamic_properties: Vec<(i16, i16)> = properties
                    .iter()
                    .map(|(property, value)| (*property, *value))
                    .collect();
                self.sync_dynamic_menu_properties(&dynamic_properties);
                let runtime_assets = self.vanilla_runtime_assets.as_ref();
                let Some(screen) = self.container_screen.as_mut() else {
                    return;
                };
                if let Some(name) = rename_initial {
                    screen.rename_text = name.chars().take(50).collect();
                }
                // A runtime menu's title came with its own descriptor; an
                // `open_screen` for the same window must not rename it.
                if screen.menu_resource_id().is_none() {
                    screen.title.clone_from(&localized_title);
                }
                // `container_set_data` updates (furnace burn/cook bars,
                // brewing progress, enchant hints) carry no `state_id` —
                // mirror the whole property map every frame so a mid-open
                // update reaches the rendered bars.
                screen.properties.clone_from(&properties);
                if let Some(offers) = merchant_offers {
                    screen.set_merchant_offers(offers);
                }
                self.merchant_offer_signature =
                    merchant_signature.map(|signature| (window_id, signature));
                if opened_now
                    || std::mem::take(&mut self.dynamic_menu_needs_content)
                    || screen.state_id != state_id
                    || self.container_tooltip_advanced != advanced_tooltips
                    || self.container_tooltip_peek != container_tooltip_peek
                {
                    screen.state_id = state_id;
                    self.container_tooltip_advanced = advanced_tooltips;
                    self.container_tooltip_peek = container_tooltip_peek;
                    if let Some(open) = self
                        .live
                        .as_ref()
                        .and_then(|live| live.open_screen.as_ref())
                    {
                        for (index, stack) in &open.slots {
                            if let Ok(index) = usize::try_from(*index) {
                                let mut localized = Self::localized_item_stack(
                                    runtime_assets,
                                    stack.item_id,
                                    stack.count,
                                );
                                if advanced_tooltips {
                                    localized = apply_advanced_tooltips(localized, Some(stack));
                                }
                                if container_tooltip_peek {
                                    localized.lore.extend(shulker_peek_lines(
                                        Some(stack),
                                        runtime_assets,
                                        tooltip_lang,
                                    ));
                                }
                                screen.set_slot(index, localized);
                            }
                        }
                        screen.set_cursor(open.carried.as_ref().map(|carried| {
                            let localized = Self::localized_item_stack(
                                runtime_assets,
                                carried.item_id,
                                carried.count,
                            );
                            if advanced_tooltips {
                                apply_advanced_tooltips(localized, Some(carried))
                            } else {
                                localized
                            }
                        }));
                        // `LecternScreen.updateBook`: the pages come from the
                        // synced slot, the visible page index from
                        // `DATA_PAGE` (`property 0`), which renders directly.
                        if screen.schema().screen == MenuScreenKind::BookView {
                            screen.set_book_pages(lectern_book_pages(open.slots.get(&0)));
                        }
                    }
                }
            }
            None => {
                self.merchant_offer_signature = None;
                if self.sync_dynamic_menu_screen() {
                    // A runtime menu opened by its `DMO1` descriptor alone: the
                    // session has no `open_screen` for this window, so the
                    // descriptor owns the screen until something else closes it.
                } else if self.own_inventory_open {
                    // Window-0 sync without an `open_screen`: refresh the
                    // local inventory's slots when `state_id` bumps.
                    let runtime_assets = self.vanilla_runtime_assets.as_ref();
                    if let (Some(live), Some(screen)) = (&self.live, &mut self.container_screen) {
                        if screen.state_id != live.player_inventory_state_id
                            || self.container_tooltip_advanced != advanced_tooltips
                            || self.container_tooltip_peek != container_tooltip_peek
                        {
                            screen.state_id = live.player_inventory_state_id;
                            self.container_tooltip_advanced = advanced_tooltips;
                            self.container_tooltip_peek = container_tooltip_peek;
                            for (index, stack) in &live.player_inventory {
                                if let Ok(index) = usize::try_from(*index) {
                                    let mut localized = Self::localized_item_stack(
                                        runtime_assets,
                                        stack.item_id,
                                        stack.count,
                                    );
                                    if advanced_tooltips {
                                        localized = apply_advanced_tooltips(localized, Some(stack));
                                    }
                                    if container_tooltip_peek {
                                        localized.lore.extend(shulker_peek_lines(
                                            Some(stack),
                                            runtime_assets,
                                            tooltip_lang,
                                        ));
                                    }
                                    screen.set_slot(index, localized);
                                }
                            }
                            screen.set_cursor(live.player_carried.as_ref().map(|carried| {
                                let localized = Self::localized_item_stack(
                                    runtime_assets,
                                    carried.item_id,
                                    carried.count,
                                );
                                if advanced_tooltips {
                                    apply_advanced_tooltips(localized, Some(carried))
                                } else {
                                    localized
                                }
                            }));
                        }
                    }
                } else if self.container_screen.take().is_some() {
                    self.maybe_regrab();
                }
            }
        }
        // `Player.hasInfiniteMaterials()` (`Abilities.instabuild`) is a
        // transported fact: the creative-mode abilities packet owns it, and
        // nothing in the screen may re-derive it from a menu id or a settings
        // flag. Stamp it on whichever surface is open, every frame, so a
        // game-mode change reaches the pick-key clone path
        // (`ContainerScreenState::click_mode`) and the clone drag on the very
        // next click.
        let infinite_materials = self
            .live
            .as_ref()
            .is_some_and(|live| live.player_abilities.instabuild());
        if let Some(screen) = self.container_screen.as_mut() {
            screen.set_infinite_materials(infinite_materials);
        }
        self.sync_workstation_selector_lists();
    }

    /// Feed the open workstation's paged selector the entry list its button
    /// indices address.
    ///
    /// Vanilla owner of both lists: `StonecutterMenu.setupRecipeList` (run from
    /// `slotsChanged` on the input slot) and `LoomMenu.updateSelectablePatterns`
    /// (run from `slotsChanged` on the banner/dye/pattern slots). Megu owner:
    /// [`crate::live_session::stonecutter_menu_recipes`] and
    /// [`crate::live_session::loom_selectable_patterns`], which build the same
    /// order the server's `live_stonecutter_recipes` / `live_loom_patterns` do
    /// for the `container_button_click` index. The projection re-runs only when
    /// the menu, its first three slots or the loaded recipe set change.
    pub(in crate::window) fn sync_workstation_selector_lists(&mut self) {
        let Some(screen) = self.container_screen.as_ref() else {
            self.workstation_selector_signature = None;
            return;
        };
        let menu_id = screen.schema().menu_id;
        if menu_id != 18 && menu_id != 24 {
            self.workstation_selector_signature = None;
            return;
        }
        let slots = [0usize, 1, 2].map(|index| {
            screen
                .slot(index)
                .filter(|stack| !stack.is_empty())
                .map_or(0, |stack| stack.item_id)
        });
        let signature = (
            menu_id,
            screen.window_id,
            slots,
            self.ui.recipe_browser.index.recipes.len(),
        );
        if self.workstation_selector_signature == Some(signature) {
            return;
        }
        self.workstation_selector_signature = Some(signature);
        match menu_id {
            18 => {
                // `LoomMenu.slotsChanged` only lights the grid while both the
                // banner and the dye are in place; the pattern slot then picks
                // the tag (`no_item_required` when empty).
                let entries = if slots[0] == 0 || slots[1] == 0 {
                    Vec::new()
                } else {
                    let catalog =
                        crate::live_session::banner_pattern_catalog(&self.session_paths);
                    let pattern_item = (slots[2] != 0)
                        .then(|| crate::recipe_ingest::item_name_for_id(slots[2]));
                    crate::live_session::loom_selectable_patterns(
                        &catalog,
                        pattern_item.as_deref(),
                    )
                };
                if let Some(screen) = self.container_screen.as_mut() {
                    screen.set_loom_patterns(entries);
                }
            }
            _ => {
                let input = crate::recipe_ingest::item_name_for_id(slots[0]);
                let entries = if slots[0] == 0 {
                    Vec::new()
                } else {
                    crate::live_session::stonecutter_menu_recipes(
                        &self.ui.recipe_browser.index,
                        &input,
                    )
                };
                if let Some(screen) = self.container_screen.as_mut() {
                    screen.set_stonecutter_recipes(entries);
                }
            }
        }
    }

    /// Drain the actions a container click queued beyond its primary one.
    pub(in crate::window) fn flush_container_pending_actions(&mut self) {
        let pending = self
            .container_screen
            .as_mut()
            .map(ContainerScreenState::take_pending_actions)
            .unwrap_or_default();
        for action in pending {
            self.dispatch_workstation_action(action);
        }
    }

    pub(in crate::window) fn container_mouse_input(&mut self, state: ElementState, button: MouseButton) -> bool {
        // Read the modifiers before the screen borrow: `shift_held` takes the
        // whole `Window`, and the recipe book's `make_all` flag is the vanilla
        // shift-click.
        let shift = self.shift_held();
        let Some(screen) = &mut self.container_screen else {
            return false;
        };
        let (mx, my) = self.mouse_pos;
        let (w, h) = self
            .active
            .as_ref()
            .map(|a| (a.size.width as f32, a.size.height as f32))
            .unwrap_or((0.0, 0.0));
        let button_id: i8 = match button {
            MouseButton::Left => 0,
            MouseButton::Right => 1,
            MouseButton::Middle => 2,
            _ => return true,
        };
        match state {
            ElementState::Pressed => {
                // recipe overlay overlay widgets (search, grid, bookmarks,
                // detail slots) outrank container slots — same rule as
                // recipe browser: sidebar clicks never touch the hovered slot.
                if self.ui.settings.qol.recipe_overlay_enabled {
                    if let Some(id) = self
                        .recipe_overlay_regions
                        .iter()
                        .find(|r| r.contains(mx, my))
                        .map(|r| r.id)
                    {
                        let actions = self.ui.recipe_browser.activate_region(id);
                        for action in &actions {
                            self.dispatch_recipe_browser_action(action);
                        }
                        return true;
                    }
                }
                // One coordinate owner for the whole screen: the panel, the
                // station controls, the slot hit test and the click routing
                // all resolve in `GuiSpace`'s GUI units, so a click lands on
                // the well it visually points at at every gui scale.
                let Some(space) = GuiSpace::from_physical(w, h, self.ui.effective_scale(h as u32))
                else {
                    return true;
                };
                let (lx, ly) = space.to_logical_point(mx, my);
                let viewport = (space.logical_w(), space.logical_h());
                let before = (
                    screen.rename_focused,
                    screen.beacon_primary,
                    screen.beacon_secondary,
                    screen.selected_trade_index,
                );
                let workstation_action =
                    screen.click_at_device_mods(space, mx, my, button_id, shift);
                let after = (
                    screen.rename_focused,
                    screen.beacon_primary,
                    screen.beacon_secondary,
                    screen.selected_trade_index,
                );
                let layout = screen.layout(viewport.0, viewport.1);
                let panel = layout.panel;
                let rename_hit = screen
                    .rename_input_rect(viewport.0, viewport.1)
                    .is_some_and(|rect| rect.contains(lx, ly));
                // The same button rects the painter draws swallow a control
                // click that produced no workstation action (beacon tiers,
                // merchant rows, recipe cells), so it never falls through to
                // the slot underneath.
                let station_control_hit = layout.buttons.iter().any(|b| b.rect.contains(lx, ly));
                if let Some(action) = workstation_action {
                    self.dispatch_workstation_action(action);
                    return true;
                }
                if before != after || rename_hit || station_control_hit {
                    return true;
                }
                if let Some(slot_index) = screen.slot_at_device(space, mx, my) {
                    if button_id == 2 {
                        // `AbstractContainerScreen.mouseClicked` resolves the
                        // pick key inside the screen: an empty cursor clones
                        // the hovered stack at `getMaxStackSize()`, a filled
                        // one starts the kind-2 clone drag. Both gate on
                        // `Player.hasInfiniteMaterials()`, which
                        // `sync_container_screen` feeds from the abilities
                        // packet — so survival gets a vanilla no-op here.
                        let clone_action = if screen
                            .cursor
                            .as_ref()
                            .is_some_and(|stack| !stack.is_empty())
                        {
                            screen.drag_start(slot_index, 2)
                        } else {
                            screen.click_mode(slot_index, 2, 0)
                        };
                        if let Some(action) = clone_action {
                            if let Some(live) = &mut self.live {
                                Self::forward_click_action(live, action);
                            }
                        }
                        return true;
                    }
                    if screen.schema().menu_id == 7
                        && (0..9).contains(&slot_index)
                        && screen.cursor.is_none()
                        && screen
                            .slot(slot_index as usize)
                            .is_some_and(|stack| stack.is_empty())
                    {
                        if let Some(live) = &mut self.live {
                            live.toggle_crafter_slot(screen.window_id, i32::from(slot_index));
                        }
                        return true;
                    }
                    if button_id == 0
                        && self.gui_modifiers & 3 == 0
                        && self.last_container_click.is_some_and(|(at, previous)| {
                            // Vanilla `AbstractContainerScreen.mouseClicked`:
                            // `Util.getMillis() - this.lastClickTime < 250L`.
                            previous == slot_index && at.elapsed() < Duration::from_millis(250)
                        })
                    {
                        self.last_container_click = None;
                        if let Some(action) = screen.click_mode(slot_index, 0, 6) {
                            if let Some(live) = &mut self.live {
                                Self::forward_click_action(live, action);
                            }
                        }
                    } else if screen
                        .cursor
                        .as_ref()
                        .is_some_and(|stack| !stack.is_empty())
                        && self.gui_modifiers & 3 == 0
                        && matches!(button_id, 0 | 1)
                    {
                        if let Some(action) = screen.drag_start(slot_index, button_id) {
                            if let Some(live) = &mut self.live {
                                Self::forward_click_action(live, action);
                            }
                        }
                    } else if screen
                        .cursor
                        .as_ref()
                        .is_some_and(|stack| !stack.is_empty())
                        && self.gui_modifiers & 3 == 0
                        && !panel.contains(lx, ly)
                    {
                        if let Some(action) = screen.drag_start(-999, button_id) {
                            if let Some(live) = &mut self.live {
                                Self::forward_click_action(live, action);
                            }
                        }
                    } else if let Some(action) =
                        screen.click_with_shift(slot_index, button_id, self.gui_modifiers & 3 != 0)
                    {
                        self.last_container_click = Some((Instant::now(), slot_index));
                        if let Some(live) = &mut self.live {
                            Self::forward_click_action(live, action);
                        }
                    }
                } else if let Some(hit) = layout.buttons.iter().find(|b| b.rect.contains(lx, ly)) {
                    let id = hit.id;
                    if let Some(action) = screen.button_click(id) {
                        if let Some(live) = &mut self.live {
                            let _ = live.container_button_click(
                                i32::from(action.window_id),
                                action.button_id,
                            );
                            live.play_ui_click();
                        }
                    }
                } else if !panel.contains(lx, ly) {
                    let action = if screen
                        .cursor
                        .as_ref()
                        .is_some_and(|stack| !stack.is_empty())
                        && self.gui_modifiers & 3 == 0
                        && matches!(button_id, 0 | 1)
                    {
                        screen.drag_start(-999, button_id)
                    } else {
                        screen.click_mode(-999, button_id, 0)
                    };
                    if let Some(action) = action {
                        if let Some(live) = &mut self.live {
                            Self::forward_click_action(live, action);
                        }
                    }
                }
            }
            ElementState::Released => {
                if let Some(action) = screen.drag_end() {
                    if let Some(live) = &mut self.live {
                        Self::forward_click_action(live, action);
                    }
                }
            }
        }
        true
    }

    /// Wheel scroll inside the three menus whose sidebar pages — the villager
    /// trade list, the loom pattern grid and the stonecutter recipe grid.
    /// Returns whether the notch was consumed.
    ///
    /// The row window belongs to `ContainerScreenState::scroll_loom_grid` /
    /// `scroll_stonecutter_grid`, which clamp to `len.div_ceil(4) - visible`
    /// rows for both four-column grids. Re-deriving that here is what let the
    /// loom page by three columns and scroll one row past the end, blanking the
    /// grid.
    pub(in crate::window) fn scroll_container_selector(&mut self, steps: i32) -> bool {
        if steps == 0 {
            return false;
        }
        let Some(screen) = &mut self.container_screen else {
            return false;
        };
        match screen.schema().menu_id {
            // `Mouse-wheel down` (negative `steps`) advances the list.
            19 => screen.scroll_merchant(-steps),
            18 => screen.scroll_loom_grid(-steps),
            24 => screen.scroll_stonecutter_grid(-steps),
            _ => return false,
        }
        true
    }

    /// Inventory Drag Controls style wheel transfer: while a container owns the pointer,
    /// each wheel notch quick-moves the hovered stack. Vanilla grabbed-wheel
    /// hotbar selection remains the fallback when the feature is disabled, and
    /// an installed drag-controls mod owns the interaction outright (the Mod
    /// Manager's deference classifier decides, not a list kept here).
    pub(in crate::window) fn container_scroll_tweak(&mut self, steps: i32) -> bool {
        if steps == 0 {
            return false;
        }
        let drag_controls_active = self.ui.settings.builtin_inventory_drag_controls_active(
            self.ui
                .mod_manager
                .defers_to_mod(BuiltinQolFeature::InventoryDragControls),
        );
        if !drag_controls_active {
            return false;
        }
        let Some(screen) = &mut self.container_screen else {
            return false;
        };
        let Some(slot) = screen.hovered_slot else {
            return false;
        };
        let Some(live) = &mut self.live else {
            return false;
        };
        for _ in 0..steps.unsigned_abs().min(64) {
            if let Some(action) = screen.click_mode(slot as i16, 0, 1) {
                Self::forward_click_action(live, action);
            } else {
                break;
            }
        }
        true
    }

    /// While a container screen is open: hover highlight, plus vanilla
    /// quick-craft (`mode = 5`) slot painting while the left button is held
    /// after a `DragState` has been armed.
    pub(in crate::window) fn container_cursor_moved(&mut self) {
        if self.container_suspended_for_recipe {
            return;
        }
        let Some(screen) = &mut self.container_screen else {
            return;
        };
        let (mx, my) = self.mouse_pos;
        let (w, h) = self
            .active
            .as_ref()
            .map(|a| (a.size.width as f32, a.size.height as f32))
            .unwrap_or((0.0, 0.0));
        // Hover uses the same `GuiSpace` mapping as painting and clicking: the
        // physical pointer is divided by the frame's integer GUI scale before
        // it is compared against the GUI-unit slot rects.
        let hovered = GuiSpace::from_physical(w, h, self.ui.effective_scale(h as u32))
            .and_then(|space| screen.slot_at_device(space, mx, my));
        screen.hover(hovered.map(|index| usize::from(index.max(0) as u16)));
        if !self.container_suspended_for_recipe && (self.gui_left_held || self.gui_right_held) {
            if let Some(DragState { slots, .. }) = screen.drag_mode.as_ref() {
                // The drag is armed: entering a new slot paints it into the
                // quick-craft set (`click_mode` mode 5 handles dedup).
                if let Some(slot_index) = hovered {
                    if !slots.contains(&slot_index) {
                        if let Some(action) =
                            screen.drag_over(slot_index, if self.gui_right_held { 1 } else { 0 })
                        {
                            if let Some(live) = &mut self.live {
                                Self::forward_click_action(live, action);
                            }
                        }
                    }
                }
            }
        }
        // recipe overlay overlay hover: the tooltip anchor and `hovered_item`
        // read `overlay_mouse`/`hover`, fed from the last frame's hit
        // regions (stale-rect clicks are rejected in `activate` anyway).
        let overlay_on = self.ui.settings.qol.recipe_overlay_enabled;
        let browser = &mut self.ui.recipe_browser;
        browser.overlay_mouse = overlay_on.then_some((mx, my));
        browser.hover = overlay_on
            .then(|| {
                self.recipe_overlay_regions
                    .iter()
                    .find(|r| r.contains(mx, my))
                    .map(|r| r.id)
            })
            .flatten();
    }

    /// Opt-in inventory helpers (`seamless_qol.auto_replenish` /
    /// `seamless_qol.quick_stack_nearby`).
    ///
    /// `auto_replenish` refills the selected hotbar slot the frame its stack
    /// runs out, through the container screen's vanilla hotbar-swap mode so
    /// the server stays the inventory's owner. `quick_stack_nearby` runs from
    /// the inventory key's quick-stack pass (see `WindowInputEvent::SortInventory`).
    ///
    /// Both are guarded twice: the latched gate here, and an early return
    /// before any click is built, so a vanilla session sends nothing.
    pub(in crate::window) fn run_inventory_helpers(&mut self) {
        let gates = self.inventory_helpers;
        if !gates.auto_replenish && !gates.quick_stack_nearby {
            return;
        }
        // The refill rides the hotbar-swap click, which needs the open
        // inventory surface the click model belongs to.
        if self.container_screen.is_none() {
            return;
        }
        let plan = match self.live.as_ref() {
            Some(live) => {
                live.plan_auto_replenish(gates.auto_replenish, self.depleted_hotbar_item.as_deref())
            }
            None => None,
        };
        let Some((from_slot, hotbar_index)) = plan else {
            return;
        };
        self.depleted_hotbar_item = None;
        let Some(live) = self.live.as_mut() else {
            return;
        };
        let Some(screen) = self.container_screen.as_mut() else {
            return;
        };
        if let Some(action) = screen.click_mode(from_slot, hotbar_index as i8, 2) {
            Self::forward_click_action(live, action);
        }
    }

    /// Opt-in Quick Stack pass over the open container: every player stack
    /// whose item the container already holds is quick-moved into it through
    /// the vanilla shift-click mode. Returns the number of stacks deposited
    /// (`0` while the gate is off or nothing matches).
    pub(in crate::window) fn quick_stack_open_container(&mut self) -> usize {
        if !self.inventory_helpers.quick_stack_nearby {
            return 0;
        }
        if self.container_screen.is_none() {
            return 0;
        }
        let slots = match self.live.as_ref() {
            Some(live) => live.plan_quick_stack(self.inventory_helpers.quick_stack_nearby),
            None => Vec::new(),
        };
        if slots.is_empty() {
            return 0;
        }
        let Some(live) = self.live.as_mut() else {
            return 0;
        };
        let Some(screen) = self.container_screen.as_mut() else {
            return 0;
        };
        let mut deposited = 0usize;
        for slot in slots {
            if let Some(action) = screen.click_mode(slot, 0, 1) {
                Self::forward_click_action(live, action);
                deposited += 1;
            }
        }
        deposited
    }

    pub(in crate::window) fn build_container_overlay(&mut self, [w, h]: [u32; 2], space: Option<GuiSpace>) {
        // Server-driven container screen draws above the HUD — the
        // `Overlay` layer in the retained cache. The whole frame goes through
        // `GuiSpace` so the panel is laid out in vanilla's GUI units and only
        // the finished command list is scaled to device pixels.
        let Some(space) = space else {
            return;
        };
        // The active locale is a frame input like the pointer: every container
        // label (`container.inventory`, the book's search hint, tooltips) and
        // the recipe-book tab row read it, so it lands on the screen before the
        // painter runs instead of staying frozen on `UiLang::En`.
        let lang = self.ui.lang();
        if let Some(screen) = self
            .container_screen
            .as_mut()
            .filter(|_| !self.container_suspended_for_recipe)
        {
            screen.set_ui_language(lang);
            // The tooltip anchor and the cooldown wipe are frame inputs from
            // the same owners the HUD reads: the physical pointer mapped in by
            // `GuiSpace`, and the live session's cooldown fractions.
            let (mx, my) = self.mouse_pos;
            let (lx, ly) = space.to_logical_point(mx, my);
            screen.set_pointer(lx, ly);
            screen.set_item_cooldowns(&self.ui.hud.item_cooldowns);
            // `EffectRenderingInventoryScreen.getScreenEffects` reads the
            // player's live instances; the inventory column paints them,
            // unfiltered, in the world's tick-rate units.
            screen.set_active_effects(&self.ui.hud.active_effects, self.ui.hud.server_tick_rate);
            let is_op = self
                .live
                .as_ref()
                .is_some_and(|live| live.permission_level >= 2);
            let _show_operator_tab =
                screen.shows_operator_items_tab(is_op, &self.ui.settings.vanilla);
            screen.render_device(
                space,
                self.own_inventory_open.then_some(u32::MAX),
                &self.gui_sprite_atlas,
                &mut self.ui_overlay_list,
            );
            // recipe overlay side overlay: bookmark column left, search+grid
            // right — only when the QoL toggle is on and both columns
            // fit without overlapping the container panel.
            if self.ui.settings.qol.recipe_overlay_enabled {
                let panel = screen.panel_rect_device(space);
                if let Some((overlay, regions)) = self.ui.recipe_browser.render_overlay(w, h, panel)
                {
                    self.ui_overlay_list.commands.extend(overlay.commands);
                    self.recipe_overlay_regions = regions;
                } else {
                    self.recipe_overlay_regions.clear();
                }
            } else {
                self.recipe_overlay_regions.clear();
            }
        }
    }
}
