// SPDX-License-Identifier: LGPL-3.0-or-later
//! Creative screen: catalogue, slot payloads and the inventory paper-doll preview.

use super::*;

/// First and last player-menu slot the creative screen mirrors.
///
/// Vanilla `InventoryMenu` indices: `0` crafting result, `1..=4` crafting grid,
/// `5..=8` armour, `9..=35` main inventory, `36..=44` hotbar, `45` offhand. The
/// picker menu never paints the five crafting slots, so `5` is the first.
pub(in crate::window) const CREATIVE_FIRST_SLOT: i16 = 5;

pub(in crate::window) const CREATIVE_LAST_SLOT: i16 = 45;

/// The creative screen's view of one physical pointer button; `None` for the
/// back/forward buttons vanilla's `GuiEventListener.mouseClicked` never sees.
pub(in crate::window) fn creative_mouse_button(
    button: MouseButton,
) -> Option<megu_ui::creative_screen::CreativeMouseButton> {
    match button {
        MouseButton::Left => Some(megu_ui::creative_screen::CreativeMouseButton::Left),
        MouseButton::Right => Some(megu_ui::creative_screen::CreativeMouseButton::Right),
        MouseButton::Middle => Some(megu_ui::creative_screen::CreativeMouseButton::Middle),
        _ => None,
    }
}

/// `(item_id, count)` for one creative stack: the empty slot is `(0, 0)`, the
/// exact shape `ServerboundSetCreativeModeSlotPacket`'s `Slot` encodes for
/// "no stack".
pub(in crate::window) fn creative_wire_stack(stack: Option<&megu_ui::creative_screen::CreativeItem>) -> (i32, i32) {
    stack.map_or((0, 0), |item| (item.item_id, item.count))
}

/// Canonical `minecraft:<path>` registry entries with their wire ids, in id
/// order — the names the creative catalog and its artifact section use.
pub(in crate::window) fn creative_registry_entries(
    table: &megu_proto::ProtocolTable,
    registry: &str,
) -> Vec<megu_ui::creative_screen::RegistryEntry> {
    table.registry(registry).map_or_else(Vec::new, |registry| {
        registry
            .entries()
            .map(|(id, name)| {
                megu_ui::creative_screen::RegistryEntry::new(name, id as i32)
            })
            .collect()
    })
}

/// Directories that may hold the creative-tab artifact, in probe order.
///
/// The jar-derived artifacts ship beside the game's `assets/` directory; the
/// executable's ancestors cover a packaged install, and the working directory
/// covers a checkout run.
pub(in crate::window) fn creative_artifact_dirs(config: &GpuCliConfig) -> Vec<std::path::PathBuf> {
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    if let Some(assets) = config.assets_dir.as_ref() {
        dirs.push(assets.clone());
    }
    if let Some(game_dir) = config.game_dir.as_ref() {
        dirs.push(game_dir.join("assets"));
    }
    // The checkout layout (`assets/` beside the crate) and the packaged layout
    // (`assets/` beside the executable) — the same two spellings
    // `world_facts::default_candidates` searches.
    dirs.push(std::path::PathBuf::from("assets"));
    dirs.push(std::path::PathBuf::from("../assets"));
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1).take(4) {
            dirs.push(ancestor.join("assets"));
        }
    }
    dirs
}

/// The catalog the host installs.
///
/// `CreativeCatalog::from_assets_dir` reads the jar-derived `creative_tabs`
/// section — the authoritative tab split, its ordering and its icons — and
/// carries no numeric ids, so every row is remapped from the wire item registry
/// through `set_item_id`. A checkout without the artifact falls back to
/// `from_registries`, which classifies the same registries with the same rules.
pub(in crate::window) fn creative_catalog(
    dirs: &[std::path::PathBuf],
    blocks: &[megu_ui::creative_screen::RegistryEntry],
    items: &[megu_ui::creative_screen::RegistryEntry],
) -> megu_ui::creative_screen::CreativeCatalog {
    let mut catalog = dirs
        .iter()
        .find_map(megu_ui::creative_screen::CreativeCatalog::from_assets_dir)
        .unwrap_or_else(|| {
            megu_ui::creative_screen::CreativeCatalog::from_registries(blocks, items)
        });
    for entry in items {
        catalog.set_item_id(&entry.name, entry.id);
    }
    catalog
}

/// Localized rows for the creative screen: every item's display name keyed by
/// its canonical id (the `getDescriptionId` spelling the screen's label lookup
/// uses), plus each tab's `itemGroup.*` title.
///
/// Vanilla owner: `Language`/`I18n` resolving `item.minecraft.<path>` and
/// `itemGroup.<name>` out of the loaded language file. Megu owner: the loaded
/// [`VanillaLanguageTable`], whose rows are the jar's own text.
pub(in crate::window) fn creative_translation_rows(
    language: &VanillaLanguageTable,
    items: &[megu_ui::creative_screen::RegistryEntry],
) -> Vec<(String, String)> {
    let mut rows: Vec<(String, String)> = Vec::with_capacity(
        items.len() + megu_ui::creative_screen::CreativeTab::ALL.len(),
    );
    for entry in items {
        rows.push((entry.name.clone(), language.item_display_name(&entry.name)));
    }
    for tab in megu_ui::creative_screen::CreativeTab::ALL {
        if let Some(text) = language.translate(tab.title_key()) {
            rows.push((tab.title_key().to_owned(), text.to_owned()));
        }
    }
    rows
}

pub fn vanilla_creative_catalog() -> Vec<megu_ui::creative_screen::CreativeItem> {
    static TABLE: std::sync::OnceLock<megu_proto::ProtocolTable> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(megu_proto::ProtocolTable::v767_builtin);
    let mut items = Vec::new();
    for item_id in 0.. {
        let Some(name) = table.registry_name("minecraft:item", item_id) else {
            break;
        };
        items.push(megu_ui::creative_screen::CreativeItem {
            item_id: item_id as i32,
            name: crate::recipe_ingest::humanize_id(name),
            count: 1,
        });
    }
    items
}

/// [`entity_rig_pose`] tail for an entity `WorldState` does not track —
/// today only the local player, whose `LocalPlayer` exists client-side
/// without an `add_entity` row. Its sleep/swing/use facts are client-owned
/// (the bed flag, the viewmodel swing clock, the predicted item-use
/// state), so they resolve from the session instead of `set_entity_data`;
/// the hand-held bits read the render mirror's equipment mask, the same
/// source the visual path's `tracked` row gives remotes.
pub(in crate::window) fn local_player_rig_pose_tail(
    live: &LiveSession,
    tracked: Option<&TrackedEntity>,
    pose: &mut EntityRigPose,
) {
    pose.sleeping = live.is_sleeping();
    pose.base.swing_progress = live.local_swing_progress();
    pose.using_item = live.is_using_item();
    pose.main_hand_item = tracked.is_some_and(|entity| entity.equipment_slots & 1 != 0);
    pose.offhand_item = tracked.is_some_and(|entity| entity.equipment_slots & 2 != 0);
}

/// Window-0 player-inventory armor slot indices in `HumanoidArmorLayer`'s
/// head→feet pass order, read off [`PLAYER_INVENTORY_SCHEMA`] rather than a
/// `5..=8` literal: the doll wears whatever the panel's armor column shows, so
/// a schema change moves both together.
pub(in crate::window) fn paper_doll_armor_slots() -> [i16; 4] {
    let mut slots = [0i16; 4];
    let mut next = 0usize;
    for slot in PLAYER_INVENTORY_SCHEMA.container_slots.iter() {
        if slot.kind != SlotKind::Armor || next >= slots.len() {
            continue;
        }
        slots[next] = slot.index;
        next += 1;
    }
    slots
}

/// `HumanoidArmorLayer.renderTrim`'s per-piece `ARMOR_SLOT_*` bitmask — the
/// same projection the world entity lane transports, so the trim shells and the
/// trim sprites can never disagree about which pieces carry a pattern.
pub(in crate::window) fn armor_trim_slot_mask(trims: &EntityArmorTrims) -> u8 {
    let bit = |trim: Option<ArmorTrim>, slot: u8| u8::from(trim.is_some()) * slot;
    bit(trims.head, ARMOR_SLOT_HEAD)
        | bit(trims.chest, ARMOR_SLOT_CHEST)
        | bit(trims.legs, ARMOR_SLOT_LEGS)
        | bit(trims.feet, ARMOR_SLOT_FEET)
}

/// Share of the preview well the rig's bounds fill. Vanilla passes
/// `scale = 30` for the 70-pixel `InventoryScreen` well and `20` for the
/// 43-pixel creative one, i.e. `0.77` / `0.84` of the well height for a
/// 1.8-block player; Megu frames the rig at one shared share of whichever well
/// the screen publishes so both screens read like the jar's.
pub(in crate::window) const PAPER_DOLL_WELL_FILL: f32 = 0.8;

/// Floor for a degenerate extent, so the fit never divides by zero.
pub(in crate::window) const PAPER_DOLL_MIN_EXTENT: f32 = 0.05;

/// Orthographic clip matrix for the preview well.
///
/// Entity space is the rig's own (blocks, feet at `y = 0`, front toward `+Z`);
/// the well is `[x, y, w, h]` in device pixels. The rig's bounds are centred in
/// the well and scaled isotropically to [`PAPER_DOLL_WELL_FILL`] of it, which
/// is the framing vanilla gets from `renderEntityInInventory`'s
/// `translate(x, y, 50)` + `scale(scale, scale, -scale)` pair.
pub(in crate::window) fn paper_doll_view_proj(min: [f32; 3], max: [f32; 3], viewport_px: [f32; 4]) -> crate::Mat4 {
    let center = [
        (min[0] + max[0]) * 0.5,
        (min[1] + max[1]) * 0.5,
        (min[2] + max[2]) * 0.5,
    ];
    let extent = [
        (max[0] - min[0]).max(PAPER_DOLL_MIN_EXTENT),
        (max[1] - min[1]).max(PAPER_DOLL_MIN_EXTENT),
        (max[2] - min[2]).max(PAPER_DOLL_MIN_EXTENT),
    ];
    let width = viewport_px[2].max(1.0);
    let height = viewport_px[3].max(1.0);
    // Vanilla scales the model into the well with one isotropic `scale`, so
    // both axes take the tighter of the two fits.
    let scale = (width / extent[0]).min(height / extent[1]).max(1.0e-4) * PAPER_DOLL_WELL_FILL;
    // A generous z half-range keeps the rig's internal depth ordering inside
    // NDC whatever the body yaw does to its footprint.
    let half_depth = extent[2] * 0.5 + 1.0;
    [
        [2.0 * scale / width, 0.0, 0.0, 0.0],
        [0.0, 2.0 * scale / height, 0.0, 0.0],
        [0.0, 0.0, -0.5 / half_depth, 0.0],
        [
            -2.0 * scale * center[0] / width,
            -2.0 * scale * center[1] / height,
            0.5 + 0.5 * center[2] / half_depth,
            1.0,
        ],
    ]
}

/// Grow `bounds` by one mesh's vertex extent; `None` while no quad has been
/// seen, so a mesh that failed to build contributes nothing.
pub(in crate::window) fn paper_doll_extend_bounds(bounds: &mut Option<([f32; 3], [f32; 3])>, mesh: &ExtrudedMesh) {
    for quad in &mesh.quads {
        for point in quad.positions {
            if !point.iter().all(|value| value.is_finite()) {
                continue;
            }
            let (min, max) = bounds.get_or_insert((point, point));
            for (axis, value) in point.into_iter().enumerate() {
                min[axis] = min[axis].min(value);
                max[axis] = max[axis].max(value);
            }
        }
    }
}

/// Build one frame of the inventory paper doll: the player rig posed by the
/// well's cursor-tracked angles, its worn armor and trim shells, flattened into
/// the well's orthographic space.
///
/// Vanilla owner: `LivingEntityRenderer.render`'s model plus
/// `HumanoidArmorLayer`/`ElytraLayer`/`CapeLayer` over it, drawn by
/// `renderEntityInInventoryFollowsMouse`. Megu owner: the rig in
/// `megu_client_mesh::entity_rig` and the resolved
/// [`EntityVisualLayers`] the appearance atlas already hands the world lane —
/// this function only re-poses and re-frames them.
///
/// Returns `false` when nothing could be built (no quad survived), in which
/// case `out` is empty and the renderer draws no doll at all.
pub(in crate::window) fn build_inventory_paper_doll_draw(
    viewport_px: [f32; 4],
    view: PlayerPaperDollView,
    spec: EntityRigSpec,
    mut pose: EntityRigPose,
    layers: &EntityVisualLayers,
    out: &mut InventoryPaperDollDraw,
) -> bool {
    out.clear();
    out.viewport_px = viewport_px;
    // `renderEntityInInventoryFollowsMouse` overwrites the entity's body yaw,
    // yaw and pitch from the pointer, so the model turns under the cursor:
    // the body rides the rig orientation, the head keeps only the *relative*
    // yaw vanilla's `setupAnim` computes (`yRot - yBodyRot`), and the pitch is
    // the pointer's `xRot`.
    pose.base.head_yaw_deg = Mth::wrap_degrees_f32(view.head_yaw_deg - view.body_yaw_deg);
    pose.base.head_pitch_deg = view.head_pitch_deg;
    let mut rig = build_entity_rig_mesh_with_pose(spec, pose);
    rig.affine(entity_rig_orientation(view.body_yaw_deg), [0.0; 3], [0.0; 3]);
    let shells = crate::entity_overlay_pass::EntityArmorShells::from_rig(&rig);
    // `renderTrim`'s shells and `CapeLayer`'s cloak never ride the base draw —
    // the same split the world lane applies, so a helmet's skin cannot bleed
    // through its own trim and the cape sheet cannot be painted by the skin.
    let base = crate::entity_overlay_pass::without_layer_shells(rig);
    let mut bounds = None;
    paper_doll_extend_bounds(&mut bounds, &base);
    for overlay in crate::entity_overlay_pass::lit_overlays(layers) {
        paper_doll_extend_bounds(&mut bounds, shells.for_layer(overlay).unwrap_or(&base));
    }
    let Some((min, max)) = bounds else {
        return false;
    };
    out.view_proj = paper_doll_view_proj(min, max, viewport_px);
    let mut push_layer = |mesh: &ExtrudedMesh, uv_window: Option<[f32; 4]>, tint: [f32; 3]| {
        let window = uv_window.filter(|rect| {
            rect.iter().all(|value| value.is_finite()) && rect[0] <= rect[2] && rect[1] <= rect[3]
        });
        for quad in &mesh.quads {
            let positions = quad.positions;
            if !quad.normal.iter().all(|value| value.is_finite())
                || !positions.iter().flatten().all(|value| value.is_finite())
            {
                continue;
            }
            let uv = match window {
                Some([u0, v0, u1, v1]) => quad
                    .uv
                    .map(|[u, v]| [u0 + (u1 - u0) * u, v0 + (v1 - v0) * v]),
                None => quad.uv,
            };
            // `minecraft_mix_light`'s diffuse factor baked into the albedo: the
            // GUI entity preview has no light map, no fog and no block light, so
            // the fragment stage owns nothing but the atlas sample.
            let light = inventory_paper_doll_light(quad.normal);
            let tint = [tint[0] * light, tint[1] * light, tint[2] * light];
            let base_index = out.vertices.len() as u32;
            for (position, uv) in positions.into_iter().zip(uv) {
                out.vertices.push(InventoryPaperDollVertex {
                    position,
                    uv,
                    tint,
                });
            }
            out.indices.extend_from_slice(&[
                base_index,
                base_index + 1,
                base_index + 2,
                base_index,
                base_index + 2,
                base_index + 3,
            ]);
        }
    };
    // `LivingEntityRenderer.render`: the skin model first, then one pass per lit
    // layer (armor sheets, cape, per-piece trim) over the same rig.
    push_layer(&base, layers.base_uv, layers.base_tint.unwrap_or([1.0; 3]));
    for overlay in crate::entity_overlay_pass::lit_overlays(layers) {
        push_layer(
            shells.for_layer(overlay).unwrap_or(&base),
            Some(overlay.uv),
            overlay.tint,
        );
    }
    !out.is_empty()
}

impl GpuApp {
    /// Install the creative screen's process-wide catalog and localized labels,
    /// once per process.
    ///
    /// Vanilla owner: `CreativeModeTabs`' thirteen registrations (each
    /// `accept`s an ordered item list) and `CreativeModeInventoryScreen`'s
    /// `getTabTitle`. Megu owner: `megu_ui::creative_screen`, which carries no
    /// registry copy — the tab split comes from the jar-derived
    /// `creative_tabs` section of `assets/vanilla_world_facts_1211.json`, and
    /// every numeric id from the `minecraft:item` wire registry. When the
    /// artifact is absent the catalog falls back to registry classification,
    /// which is the same rule the artifact was generated from.
    pub(in crate::window) fn ensure_creative_assets(&mut self) {
        if self.creative_assets_installed {
            return;
        }
        self.creative_assets_installed = true;
        let table = protocol_767_table();
        let blocks = creative_registry_entries(table, "minecraft:block");
        let items = creative_registry_entries(table, "minecraft:item");
        let dirs = creative_artifact_dirs(&self.config);
        megu_ui::creative_screen::set_creative_catalog(creative_catalog(&dirs, &blocks, &items));
        if let Some(language) = self
            .vanilla_runtime_assets
            .as_ref()
            .map(|assets| &assets.i18n.language)
        {
            megu_ui::creative_screen::set_creative_translations(creative_translation_rows(
                language, &items,
            ));
        }
    }

    pub(in crate::window) fn open_creative_inventory(&mut self) {
        if !self.live.as_ref().is_some_and(|live| live.game_mode == 1) {
            return;
        }
        self.ensure_creative_assets();
        let slots: Vec<(i16, Option<megu_ui::creative_screen::CreativeItem>)> =
            (CREATIVE_FIRST_SLOT..=CREATIVE_LAST_SLOT)
                .map(|slot| (slot, self.creative_slot_item(slot)))
                .collect();
        let mut state = megu_ui::creative_screen::CreativeInventoryState::default();
        state.sync_player_inventory(slots);
        self.creative_inventory = Some(state);
        self.creative_drag_button = None;
        self.own_inventory_open = false;
        self.container_screen = None;
        self.close_runtime_menu();
        self.clear_gameplay_controls();
        self.set_cursor_grab(false);
    }

    /// One player-menu slot as the creative screen shows it.
    ///
    /// The mirror speaks the catalog's id language (`minecraft:<path>`), so a
    /// stack the server sent and a stack the catalog lists for the same item
    /// compare equal.
    fn creative_slot_item(&self, slot: i16) -> Option<megu_ui::creative_screen::CreativeItem> {
        let stack = self
            .live
            .as_ref()?
            .player_inventory
            .get(&i32::from(slot))?;
        let item_id = stack.item_id.max(0);
        (stack.count > 0).then(|| megu_ui::creative_screen::CreativeItem {
            item_id,
            name: crate::recipe_ingest::item_name_for_id(item_id as u32),
            count: stack.count,
        })
    }

    /// Publish this frame's inputs into the creative screen before it paints.
    ///
    /// Vanilla owner: `CreativeModeInventoryScreen` reading the frame's window,
    /// pointer and `hasPermissions`, plus `AbstractContainerMenu` broadcasting
    /// the player menu's contents. Megu owner: the state's `set_viewport` /
    /// `set_cursor` / `set_operator_access` / `sync_player_inventory` — the
    /// screen never re-derives a coordinate space or an inventory of its own.
    pub(in crate::window) fn sync_creative_screen(&mut self, space: GuiSpace) {
        let logical_w = space.logical_w().max(0.0) as u32;
        let logical_h = space.logical_h().max(0.0) as u32;
        let (mouse_x, mouse_y) = self.mouse_pos;
        let cursor = space.to_logical_point(mouse_x, mouse_y);
        // `CreativeModeInventoryScreen.hasPermissions` — the Operator Utilities
        // tab is a permission *and* an options toggle.
        let operator_access = self
            .live
            .as_ref()
            .is_some_and(|live| live.permission_level >= 2)
            && megu_ui::container_screen::operator_items_tab_visible(
                true,
                &self.ui.settings.vanilla,
            );
        let slots: Vec<(i16, Option<megu_ui::creative_screen::CreativeItem>)> =
            (CREATIVE_FIRST_SLOT..=CREATIVE_LAST_SLOT)
                .map(|slot| (slot, self.creative_slot_item(slot)))
                .collect();
        let Some(state) = self.creative_inventory.as_mut() else {
            return;
        };
        state.set_viewport(logical_w, logical_h);
        state.set_cursor(Some(cursor));
        state.set_operator_access(operator_access);
        state.sync_player_inventory(slots);
    }

    /// Where the survival tab's 3-D player preview belongs, and the
    /// cursor-tracked angles it must be drawn with.
    ///
    /// Vanilla owner: `CreativeModeInventoryScreen.renderBg`'s
    /// `renderEntityInInventoryFollowsMouse` well
    /// (`leftPos + 73, topPos + 6, 32 × 43`). Megu owner: the screen's
    /// `player_preview_rect` / `paper_doll_view`, which this window republishes
    /// so the renderer never re-derives the well. `None` unless the survival
    /// tab is the open tab.
    #[doc(hidden)]
    pub fn creative_paper_doll(
        &self,
    ) -> Option<(
        megu_ui::draw::UiRect,
        megu_ui::container_screen::PlayerPaperDollView,
    )> {
        let state = self
            .creative_inventory
            .as_ref()
            .filter(|state| state.tab == megu_ui::creative_screen::CreativeTab::SurvivalInventory)?;
        let (viewport_w, viewport_h) = state.viewport();
        Some((
            state.player_preview_rect(viewport_w, viewport_h),
            state.paper_doll_view(),
        ))
    }

    /// Where the open screen's 3-D player preview belongs, in physical device
    /// pixels, plus the cursor-tracked angles it must be drawn with.
    ///
    /// Vanilla owner: `InventoryScreen.renderBg`'s
    /// `renderEntityInInventoryFollowsMouse` well (`26..75, 8..78`) and
    /// `CreativeModeInventoryScreen.renderBg`'s survival-tab well
    /// (`leftPos + 73, topPos + 6, 32 × 43`). Megu owner: the screens'
    /// [`ContainerScreenState::inventory_paper_doll_rect_device`] /
    /// [`ContainerScreenState::inventory_paper_doll_view`] and
    /// [`Self::creative_paper_doll`], which this seam only *chooses* between —
    /// it never re-derives a well rect or an angle. `None` for every screen
    /// without a preview (chests, the creative content tabs, the HUD).
    #[doc(hidden)]
    pub fn active_inventory_paper_doll(
        &self,
        space: GuiSpace,
    ) -> Option<([f32; 4], megu_ui::container_screen::PlayerPaperDollView)> {
        // `CreativeModeInventoryScreen.renderBg` first: while the creative
        // screen is up it replaces the container screen entirely.
        if let Some((rect, view)) = self.creative_paper_doll() {
            let device = space.to_device_rect(rect);
            return Some((
                [
                    device.x as f32,
                    device.y as f32,
                    device.w as f32,
                    device.h as f32,
                ],
                view,
            ));
        }
        let screen = self.container_screen.as_ref()?;
        let rect = screen.inventory_paper_doll_rect_device(space)?;
        let view = screen.inventory_paper_doll_view(space.logical_w(), space.logical_h())?;
        Some((rect, view))
    }

    /// Build this frame's inventory paper doll and hand it to the renderer.
    ///
    /// Vanilla owner: `InventoryScreen.renderBg` /
    /// `CreativeModeInventoryScreen.renderBg`, which call
    /// `renderEntityInInventoryFollowsMouse` for the local player entity. Megu
    /// owner: [`Self::active_inventory_paper_doll`] picks the well, the live
    /// session supplies the same facts the world entity lane reads (window-0
    /// armor slots, the client information's skin parts), the appearance atlas
    /// resolves the skin and armor sheets, and
    /// [`GpuRenderer::set_inventory_paper_doll`] draws it.
    ///
    /// `None` reaches the renderer whenever no preview is up, so a closed
    /// inventory never leaves last frame's doll inside the panel.
    pub(in crate::window) fn sync_inventory_paper_doll(&mut self, [w, h]: [u32; 2]) {
        if self.stage_inventory_paper_doll([w, h]) {
            return;
        }
        self.paper_doll_draw.clear();
        if let Some(active) = self.active.as_mut() {
            active.renderer.set_inventory_paper_doll(None);
        }
    }

    /// [`Self::sync_inventory_paper_doll`]'s body: `true` once a doll was built
    /// and handed to the renderer, `false` for every screen without a preview
    /// (and for a session whose vanilla entity atlas never loaded).
    fn stage_inventory_paper_doll(&mut self, [w, h]: [u32; 2]) -> bool {
        let Some((viewport_px, view)) = GuiSpace::from_physical(
            w as f32,
            h as f32,
            self.ui.effective_scale(h),
        )
        .and_then(|space| self.active_inventory_paper_doll(space))
        else {
            return false;
        };
        let Some(spec) =
            megu_client_mesh::entity_rig::classify_entity_rig(PLAYER_ENTITY_TYPE_ID)
        else {
            return false;
        };
        let uuid = self.local_player_uuid();
        let (equipment, trims) = self.paper_doll_equipment();
        // `HumanoidArmorLayer.renderTrim` binds one pattern × material sprite
        // per worn piece; the atlas synthesizes a sprite the first time it is
        // worn, so stage, then re-pack (and re-upload) at most once.
        let staged = match self.entity_appearance.as_mut() {
            Some(appearance) => appearance.stage_worn_armor_trims(&equipment, &trims),
            None => 0,
        };
        if staged > 0 {
            if let Some(appearance) = self.entity_appearance.as_mut() {
                appearance.flush_armor_trims();
            }
            // The re-pack moved every composite placement, so the resolved UV
            // windows below only match the atlas once it is uploaded again.
            self.upload_entity_appearance_if_dirty();
        }
        let query = EntityAppearanceQuery {
            uuid: Some(uuid),
            entity_name: Some("player"),
            equipment: equipment.clone(),
            armor_trims: trims,
            ..Default::default()
        };
        let Some(layers) = self
            .entity_appearance
            .as_ref()
            .map(|appearance| appearance.resolve_entity(&query))
        else {
            // A lane whose vanilla atlas never loaded paints nothing: the
            // fallback texel is not a substitute for the player's skin.
            return false;
        };
        let mut pose = EntityRigPose::from(EntityPose::default());
        pose.base.slim_arms = layers.slim_arms;
        // `PlayerRenderer.setModelProperties` (`gpo` 79-100): the announced
        // `client_information` owns the `PlayerModelPart` mask and the main
        // hand, exactly like the first-person viewmodel and the world lane.
        pose.player_parts_mask =
            ContainerScreenState::paper_doll_skin_parts_mask(&self.ui.settings.vanilla);
        pose.base.enable_skin_3d_layers = spec.is_player;
        pose.armor_slots = equipment.armor_slot_mask();
        pose.elytra_equipped = equipment.chest_slot_has_elytra();
        pose.armor_trim_slots = armor_trim_slot_mask(&trims);
        // `HumanoidArmorLayer` only runs with a resolved layer, and the rig only
        // grows the shells when it does.
        pose.armor_visible = layers.overlays.iter().any(|layer| {
            matches!(
                layer.kind,
                EntityOverlayKind::ArmorLayer1 | EntityOverlayKind::ArmorLayer2
            )
        });
        if let Some(live) = self.live.as_ref() {
            let options = live.client_information_options();
            pose.main_hand_left = options.main_hand == 0;
        }
        // `ItemInHandLayer`: the stack the hotbar mirror announces as in hand.
        pose.main_hand_item = self
            .ui
            .hud
            .hotbar
            .get(self.selected_hotbar_slot())
            .is_some_and(|name| name.as_deref().is_some_and(|name| !name.is_empty()));
        build_inventory_paper_doll_draw(
            viewport_px,
            view,
            spec,
            pose,
            &layers,
            &mut self.paper_doll_draw,
        );
        let draw = &self.paper_doll_draw;
        if let Some(active) = self.active.as_mut() {
            active.renderer.set_inventory_paper_doll(Some(draw));
        }
        true
    }

    /// The local player's worn armor, in `HumanoidArmorLayer`'s head→feet
    /// order, read from the window-0 player menu the open screen paints.
    ///
    /// The inventory menu is the authority while it is up, so the doll wears
    /// what the panel's armor slots show instead of whatever a remote
    /// `set_equipment` packet last said. `None` entries are empty slots.
    fn paper_doll_equipment(&self) -> (EntityEquipmentSlots, EntityArmorTrims) {
        let live = self.live.as_ref();
        let [head, chest, legs, feet] = paper_doll_armor_slots();
        let stack = |slot: i16| live.and_then(|live| live.player_inventory.get(&i32::from(slot)));
        let piece = |slot: i16| stack(slot).and_then(equipment_item_for);
        let trim = |slot: i16| stack(slot).and_then(armor_trim_for);
        (
            EntityEquipmentSlots {
                head: piece(head),
                chest: piece(chest),
                legs: piece(legs),
                feet: piece(feet),
            },
            EntityArmorTrims {
                head: trim(head),
                chest: trim(chest),
                legs: trim(legs),
                feet: trim(feet),
            },
        )
    }

    /// Close the creative screen through the one path that also drops the
    /// carried stack and re-grabs the pointer.
    pub fn close_creative_inventory(&mut self) -> bool {
        if self.creative_inventory.take().is_none() {
            return false;
        }
        self.creative_drag_button = None;
        self.maybe_regrab();
        true
    }

    /// Every mouse button, modifier, drag and release the creative panel sees.
    ///
    /// Vanilla owner: `CreativeModeInventoryScreen.mouseClicked` /
    /// `mouseDragged` / `mouseReleased`, whose outcomes the server applies from
    /// `ServerboundSetCreativeModeSlotPacket` (`0x32`). Megu owner: the
    /// screen's `handle_mouse_*` returning [`CreativeMouseAction`]s, dispatched
    /// here.
    pub(in crate::window) fn creative_mouse_input(&mut self, element: ElementState, button: MouseButton) -> bool {
        let Some(creative_button) = creative_mouse_button(button) else {
            return false;
        };
        let (width, height) = self
            .active
            .as_ref()
            .map_or((0, 0), |active| (active.size.width, active.size.height));
        let Some(space) = GuiSpace::from_physical(width as f32, height as f32, self.ui.effective_scale(height))
        else {
            return true;
        };
        let (mouse_x, mouse_y) = self.mouse_pos;
        let pos = space.to_logical_point(mouse_x, mouse_y);
        let shift = self.shift_held();
        let ctrl = control_held(self.gui_modifiers, self.modifiers);
        // The press/release split is `GuiEventListener.mouseClicked` vs
        // `mouseReleased`; the armed button is published after the borrow of the
        // model ends so a drag keeps delivering the same `dragMode`.
        let pressed = element == ElementState::Pressed;
        let actions = match self.creative_inventory.as_mut() {
            Some(state) if pressed => state.handle_mouse_click(pos, creative_button, shift, ctrl),
            Some(state) => state.handle_mouse_release(pos, creative_button),
            None => return false,
        };
        self.creative_drag_button = if pressed {
            Some(button)
        } else if self.creative_drag_button == Some(button) {
            None
        } else {
            self.creative_drag_button
        };
        self.dispatch_creative_mouse_actions(actions);
        true
    }

    /// Vanilla `fpl.mouseDragged`: the scroller follows the pointer while its
    /// press is held, and a press on a player slot quick-crafts across every
    /// slot the pointer crosses.
    pub(in crate::window) fn creative_cursor_moved(&mut self) {
        let Some(button) = self.creative_drag_button else {
            return;
        };
        let Some(creative_button) = creative_mouse_button(button) else {
            return;
        };
        let (width, height) = self
            .active
            .as_ref()
            .map_or((0, 0), |active| (active.size.width, active.size.height));
        let Some(space) = GuiSpace::from_physical(width as f32, height as f32, self.ui.effective_scale(height))
        else {
            return;
        };
        let (mouse_x, mouse_y) = self.mouse_pos;
        let pos = space.to_logical_point(mouse_x, mouse_y);
        let Some(state) = self.creative_inventory.as_mut() else {
            return;
        };
        let actions = state.handle_mouse_drag(pos, creative_button);
        self.dispatch_creative_mouse_actions(actions);
    }
}
