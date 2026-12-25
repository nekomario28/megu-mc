// SPDX-License-Identifier: LGPL-3.0-or-later
//! Clean-room native vanilla 1.21.1 GUI sprite atlas, 9-slice
//! tessellator and title panorama loader.
//!
//! When the player's *own* local vanilla client JAR is present, this
//! module reads the 1.21.1 GUI sprites **in memory** through
//! bounded ZIP reads — zero temp files, zero Mojang
//! assets in git — so the renderer can skin buttons, sliders, menu
//! chrome, the title panorama and HUD widgets with authentic textures:
//!
//! * Widgets under `assets/minecraft/textures/gui/sprites/widget/`
//! * Menu chrome under `assets/minecraft/textures/gui/`
//! * HUD sprites under `assets/minecraft/textures/gui/sprites/hud/`
//! * Title panorama faces
//!   `assets/minecraft/textures/gui/title/background/panorama_{0..5}.png`
//!
//! Resource-pack layers are supported exactly like Minecraft: every
//! supplied archive after the client JAR is a later pack in priority
//! order. A valid replacement image uses its own layer's scaling metadata.
//!
//! Everything fails closed: a missing JAR, malformed archive or
//! undecodable PNG is skipped with a note, never a panic, and
//! [`VanillaGuiAssets::has_widget_skin`] / [`VanillaGuiAssets::has_panorama`]
//! report cleanly so callers fall back to Megu's beveled vector UI.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use megu_client_mesh::glint::{
    glint_fade, glint_scroll, glint_speed_or_default, glint_strength_or_default, glint_uv,
    GlintVariant,
};
use megu_core::json::{JsonValue, parse_json};

use crate::item_visuals_3d::{apply_item_foil_rgba, ItemFoilParams, SpriteRgba};
use crate::title_branding::RgbaImage;
use crate::vanilla_jar::{
    AssetLayer, JarError, MAX_DECODED_RGBA_BYTES, MAX_VISUAL_ATLAS_DIM, check_png_budget,
    decode_asset_png, prioritized_packs,
};
use megu_ui::draw::VanillaContainerTextureId;

// ---------------------------------------------------------------------------
// Sprite catalog
// ---------------------------------------------------------------------------

/// One vanilla 1.21.1 GUI texture this module knows how to load.
///
/// `jar_entry` is the exact archive member path inside the client JAR
/// (or an overriding resource pack); `jar_mcmeta_entry` is the same
/// member with the `.mcmeta` suffix that carries `gui.scaling`
/// 9-slice border metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VanillaGuiSpriteId {
    /// `widget/button.png` — normal button skin.
    Button,
    /// `widget/button_highlighted.png` — hovered/focused button skin.
    ButtonHighlighted,
    /// `widget/button_disabled.png` — greyed-out button skin.
    ButtonDisabled,
    /// `widget/slider.png` — slider trough skin.
    Slider,
    /// `widget/slider_highlighted.png` — hovered slider trough skin.
    SliderHighlighted,
    /// `widget/slider_handle.png` — slider grab handle skin.
    SliderHandle,
    /// `widget/slider_handle_highlighted.png` — hovered grab handle skin.
    SliderHandleHighlighted,
    /// `widget/text_field.png` — edit-box skin.
    TextField,
    /// `widget/text_field_highlighted.png` — focused edit-box skin.
    TextFieldHighlighted,
    /// `container/slot.png` — recessed inventory slot frame.
    Slot,
    /// `menu_background.png` — tiled menu backdrop texture.
    MenuBackground,
    /// `menu_list_background.png` — tiled scrollable-list backdrop texture.
    MenuListBackground,
    /// `header_separator.png` — list header divider strip.
    HeaderSeparator,
    /// `footer_separator.png` — list footer divider strip.
    FooterSeparator,
    /// `inworld_menu_background.png` — tiled menu backdrop drawn instead of
    /// the title screen's `menu_background` while a world is loaded.
    InworldMenuBackground,
    /// `inworld_menu_list_background.png` — in-world scrollable-list backdrop.
    InworldMenuListBackground,
    /// `inworld_header_separator.png` — in-world list header divider strip.
    InworldHeaderSeparator,
    /// `inworld_footer_separator.png` — in-world list footer divider strip.
    InworldFooterSeparator,
    /// `hud/hotbar.png` — hotbar frame.
    Hotbar,
    /// `hud/hotbar_selection.png` — selected-slot highlight frame.
    HotbarSelection,
    /// `hud/crosshair.png` — center-screen crosshair.
    Crosshair,
    /// `hud/experience_bar_background.png` — XP bar trough.
    XpBarBg,
    /// `hud/experience_bar_progress.png` — XP bar fill.
    XpBarFill,
    /// `hud/heart/container.png` — empty heart slot.
    HeartContainer,
    /// `hud/heart/full.png` — full heart.
    HeartFull,
    /// `hud/heart/half.png` — half heart.
    HeartHalf,
    /// `hud/food_empty.png` — empty hunger shank.
    FoodEmpty,
    /// `hud/food_full.png` — full hunger shank.
    FoodFull,
    /// `hud/armor_empty.png` — empty armor plate.
    ArmorEmpty,
    /// `hud/armor_full.png` — full armor plate.
    ArmorFull,
    /// `title/background/panorama_0.png` — panorama cube face 0.
    Panorama0,
    /// `title/background/panorama_1.png` — panorama cube face 1.
    Panorama1,
    /// `title/background/panorama_2.png` — panorama cube face 2.
    Panorama2,
    /// `title/background/panorama_3.png` — panorama cube face 3.
    Panorama3,
    /// `title/background/panorama_4.png` — panorama cube face 4.
    Panorama4,
    /// `title/background/panorama_5.png` — panorama cube face 5.
    Panorama5,
    /// `widget/scroller.png` — scrollbar thumb.
    Scroller,
    /// `widget/scroller_background.png` — scrollbar track.
    ScrollerBackground,
}

/// Prefix shared by every catalogued Vanilla GUI texture entry.
const GUI_TEX_PREFIX: &str = "assets/minecraft/textures/gui/";

/// Exact JAR member name of vanilla's 2D item enchantment-glint (foil) sheet,
/// loaded alongside GUI sprites so pack overrides apply uniformly.
pub const ENCHANTED_GLINT_ITEM_JAR_ENTRY: &str =
    "assets/minecraft/textures/misc/enchanted_glint_item.png";

/// Split `assets/<namespace>/textures/gui/<relative>` into
/// `(namespace, relative)`.
///
/// Namespace-generic: a mod resource pack may ship
/// `assets/mymod/textures/gui/container/crate.png` and it is accepted like the
/// `minecraft` default. Relative paths never contain `..` (rejected by the
/// callers) and the namespace must be a modern resource-location namespace.
fn gui_texture_entry(name: &str) -> Option<(&str, &str)> {
    let rest = name.strip_prefix("assets/")?;
    let (namespace, rest) = rest.split_once('/')?;
    let relative = rest.strip_prefix("textures/gui/")?;
    if namespace.is_empty()
        || relative.is_empty()
        || !namespace.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_.-".contains(&byte)
        })
    {
        return None;
    }
    Some((namespace, relative))
}

/// `named_textures` key for one GUI texture: Vanilla keeps its legacy bare
/// relative path, other namespaces prefix the key (`mymod:container/crate.png`)
/// so unrelated packs cannot shadow each other.
fn gui_texture_key(namespace: &str, relative: &str) -> String {
    if namespace == "minecraft" {
        relative.to_owned()
    } else {
        format!("{namespace}:{relative}")
    }
}

/// Inverse of [`gui_texture_key`] into a full `assets/...` archive path.
fn gui_texture_full_path(key: &str) -> String {
    match key.split_once(':') {
        Some((namespace, relative)) if !namespace.is_empty() && !relative.is_empty() => {
            format!("assets/{namespace}/textures/gui/{relative}")
        }
        _ => format!("{GUI_TEX_PREFIX}{key}"),
    }
}

/// `PackSelectionScreen`'s placeholder icon, painted for a pack that ships no
/// `pack.png` (`PackSelectionScreen` blits `misc/unknown_pack` where the real
/// icon would go — never a blank cell).
pub const UNKNOWN_PACK_SPRITE_KEY: &str = "misc/unknown_pack";

/// `ServerSelectionList`'s placeholder icon for a server entry with no
/// `server-icon.png` (`misc/unknown_server`, the same `GuiGraphics.blit` path
/// vanilla takes when the icon bytes are absent or malformed).
pub const UNKNOWN_SERVER_SPRITE_KEY: &str = "misc/unknown_server";

/// Archive-root icon of the client JAR: vanilla's own `pack.png`, the icon of
/// the built-in `vanilla` pack.
pub const JAR_PACK_ICON_ENTRY: &str = "pack.png";

/// Sprite id the client JAR's own `pack.png` is bound under.
pub const PACK_ICON_VANILLA_KEY: &str = "pack_icon/vanilla";

/// Prefix of the per-pack icon ids the host binds (`pack_icon/<pack_id>`).
pub const PACK_ICON_KEY_PREFIX: &str = "pack_icon/";

/// Edge of the square pack icon cell `TransferableSelectionList` paints, in px.
pub const PACK_ICON_PX: u32 = 32;

/// Prefix shared by vanilla's empty-slot placeholder icons under
/// `textures/item/` (`InventoryMenu.EMPTY_ARMOR_SLOT_*`), which
/// `AbstractContainerScreen` blits into an armor slot that holds no item.
pub const EMPTY_ARMOR_SLOT_PREFIX: &str = "item/empty_armor_slot_";

/// Every empty-armor-slot placeholder id, in `InventoryMenu` slot order
/// (helmet, chestplate, leggings, boots) followed by the offhand
/// `EMPTY_ARMOR_SLOT_SHIELD`. These are the ids
/// `AbstractContainerScreen.renderSlot` resolves through
/// `Slot::getNoItemIcon`.
pub const EMPTY_ARMOR_SLOT_SPRITES: [&str; 5] = [
    "item/empty_armor_slot_helmet",
    "item/empty_armor_slot_chestplate",
    "item/empty_armor_slot_leggings",
    "item/empty_armor_slot_boots",
    "item/empty_armor_slot_shield",
];

/// Sprite id one archive entry outside `textures/gui/` is painted under, or
/// `None` for an entry no GUI painter asks for.
///
/// Vanilla's GUI painters take texture *paths*, and four of them live outside
/// the `textures/gui/` tree the rest of this module indexes:
///
/// * `textures/misc/unknown_pack.png` — [`UNKNOWN_PACK_SPRITE_KEY`].
/// * `textures/misc/unknown_server.png` — [`UNKNOWN_SERVER_SPRITE_KEY`].
/// * `textures/item/empty_armor_slot_<part>.png` — the
///   [`EMPTY_ARMOR_SLOT_PREFIX`] family, keyed `item/empty_armor_slot_<part>`.
/// * the archive-root `pack.png` — the client JAR *is* the default pack, so its
///   own icon is the `vanilla` pack's icon ([`PACK_ICON_VANILLA_KEY`]).
///
/// Only the `minecraft` namespace is accepted: these ids are vanilla constants,
/// and a pack cannot add a new `Screen.INWORLD_*` or slot-placeholder target.
/// The returned key is the sprite id painters ask for, not a path, so it never
/// round-trips through [`gui_texture_full_path`].
fn aux_sprite_key(name: &str) -> Option<String> {
    if name == JAR_PACK_ICON_ENTRY {
        return Some(PACK_ICON_VANILLA_KEY.to_owned());
    }
    let relative = name.strip_prefix("assets/minecraft/textures/")?;
    if relative == "misc/unknown_pack.png" {
        return Some(UNKNOWN_PACK_SPRITE_KEY.to_owned());
    }
    if relative == "misc/unknown_server.png" {
        return Some(UNKNOWN_SERVER_SPRITE_KEY.to_owned());
    }
    let slot = relative.strip_suffix(".png")?;
    let part = slot.strip_prefix(EMPTY_ARMOR_SLOT_PREFIX)?;
    if part.is_empty() || part.contains("..") || !part.is_ascii() {
        return None;
    }
    Some(slot.to_owned())
}

/// One rectangular region of a legacy `textures/gui/*.png` sheet that vanilla
/// paints as its own GUI sprite.
///
/// Vanilla crops these in code rather than through `.mcmeta`: `RecipeBookComponent`
/// blits its `(0, 0, 147, 166)` panel out of `recipe_book.png`, and
/// `AdvancementTab` blits the `(0, 0, 252, 140)` window out of
/// `advancements/window.png`, while the rest of each sheet is addressed by
/// `blitSprite` ids. The crop therefore belongs next to the sheet it cuts, the
/// same way [`VanillaContainerTextureId::panel_size`] carries vanilla's
/// container crop sizes.
struct SheetCrop {
    /// Sprite id painters ask for.
    key: &'static str,
    /// Source sheet, relative to `textures/gui/`.
    sheet: &'static str,
    /// `(x, y, width, height)` at vanilla 1x scale.
    rect: (u32, u32, u32, u32),
}

/// Legacy sheets vanilla paints through a code-defined crop.
const GUI_SHEET_CROPS: [SheetCrop; 2] = [
    SheetCrop {
        key: "recipe_book/panel",
        sheet: "recipe_book.png",
        rect: (0, 0, 147, 166),
    },
    SheetCrop {
        key: "advancements/window",
        sheet: "advancements/window.png",
        rect: (0, 0, 252, 140),
    },
];

/// Every supported Vanilla 1.21.1 container background, kept separate
/// from `ALL_GUI_SPRITES` so its legacy public shape stays unchanged.
pub const ALL_CONTAINER_TEXTURES: [VanillaContainerTextureId; 22] = [
    VanillaContainerTextureId::Inventory,
    VanillaContainerTextureId::CraftingTable,
    VanillaContainerTextureId::Generic54,
    VanillaContainerTextureId::ShulkerBox,
    VanillaContainerTextureId::Dispenser,
    VanillaContainerTextureId::Hopper,
    VanillaContainerTextureId::Furnace,
    VanillaContainerTextureId::BlastFurnace,
    VanillaContainerTextureId::Smoker,
    VanillaContainerTextureId::EnchantingTable,
    VanillaContainerTextureId::Anvil,
    VanillaContainerTextureId::BrewingStand,
    VanillaContainerTextureId::Beacon,
    VanillaContainerTextureId::Grindstone,
    VanillaContainerTextureId::Loom,
    VanillaContainerTextureId::Stonecutter,
    VanillaContainerTextureId::CartographyTable,
    VanillaContainerTextureId::Smithing,
    VanillaContainerTextureId::Villager,
    VanillaContainerTextureId::Crafter,
    VanillaContainerTextureId::Horse,
    VanillaContainerTextureId::Book,
];

/// Workstation and HUD overlay textures loaded from the same local GUI
/// resource tree. Paths are relative to `textures/gui/`.
pub const VANILLA_WORKSTATION_SPRITES: &[&str] = &[
    "sprites/container/furnace/lit_progress.png",
    "sprites/container/furnace/burn_progress.png",
    "sprites/container/blast_furnace/lit_progress.png",
    "sprites/container/blast_furnace/burn_progress.png",
    "sprites/container/smoker/lit_progress.png",
    "sprites/container/smoker/burn_progress.png",
    "sprites/container/brewing_stand/fuel_length.png",
    "sprites/container/brewing_stand/bubbles.png",
    "sprites/container/brewing_stand/brew_progress.png",
    "sprites/container/enchanting_table/enchantment_slot.png",
    "sprites/container/enchanting_table/enchantment_slot_highlighted.png",
    "sprites/container/enchanting_table/enchantment_slot_disabled.png",
    "sprites/container/anvil/text_field.png",
    "sprites/container/anvil/text_field_disabled.png",
    "sprites/container/anvil/error.png",
    "sprites/container/beacon/button.png",
    "sprites/container/beacon/button_highlighted.png",
    "sprites/container/beacon/button_selected.png",
    "sprites/container/beacon/button_disabled.png",
    "sprites/container/beacon/confirm.png",
    "sprites/container/beacon/cancel.png",
    "sprites/container/crafter/disabled_slot.png",
    "sprites/container/crafter/powered_redstone.png",
    "sprites/container/crafter/unpowered_redstone.png",
    "sprites/container/villager/trade_arrow.png",
    "sprites/container/villager/trade_arrow_out_of_stock.png",
    "sprites/container/villager/experience_bar_background.png",
    "sprites/container/villager/experience_bar_current.png",
    "sprites/container/villager/experience_bar_result.png",
    "sprites/hud/heart/absorbing_full.png",
    "sprites/hud/heart/poisoned_full.png",
    "sprites/hud/heart/withered_full.png",
    "sprites/hud/heart/frozen_full.png",
    "sprites/hud/heart/hardcore_full.png",
    "sprites/hud/air.png",
    "sprites/hud/air_bursting.png",
    "sprites/boss_bar/pink_background.png",
    "sprites/boss_bar/pink_progress.png",
    "sprites/boss_bar/blue_background.png",
    "sprites/boss_bar/blue_progress.png",
    "sprites/boss_bar/red_background.png",
    "sprites/boss_bar/red_progress.png",
    "sprites/boss_bar/green_background.png",
    "sprites/boss_bar/green_progress.png",
    "sprites/boss_bar/yellow_background.png",
    "sprites/boss_bar/yellow_progress.png",
    "sprites/boss_bar/purple_background.png",
    "sprites/boss_bar/purple_progress.png",
    "sprites/boss_bar/white_background.png",
    "sprites/boss_bar/white_progress.png",
];

/// Every sprite id in deterministic catalog order — the same order
/// [`VanillaGuiAtlas`] packs shelves, so atlas output is stable.
pub const ALL_GUI_SPRITES: [VanillaGuiSpriteId; 38] = [
    VanillaGuiSpriteId::Button,
    VanillaGuiSpriteId::ButtonHighlighted,
    VanillaGuiSpriteId::ButtonDisabled,
    VanillaGuiSpriteId::Slider,
    VanillaGuiSpriteId::SliderHighlighted,
    VanillaGuiSpriteId::SliderHandle,
    VanillaGuiSpriteId::SliderHandleHighlighted,
    VanillaGuiSpriteId::TextField,
    VanillaGuiSpriteId::TextFieldHighlighted,
    VanillaGuiSpriteId::Slot,
    VanillaGuiSpriteId::MenuBackground,
    VanillaGuiSpriteId::MenuListBackground,
    VanillaGuiSpriteId::HeaderSeparator,
    VanillaGuiSpriteId::FooterSeparator,
    VanillaGuiSpriteId::InworldMenuBackground,
    VanillaGuiSpriteId::InworldMenuListBackground,
    VanillaGuiSpriteId::InworldHeaderSeparator,
    VanillaGuiSpriteId::InworldFooterSeparator,
    VanillaGuiSpriteId::Hotbar,
    VanillaGuiSpriteId::HotbarSelection,
    VanillaGuiSpriteId::Crosshair,
    VanillaGuiSpriteId::XpBarBg,
    VanillaGuiSpriteId::XpBarFill,
    VanillaGuiSpriteId::HeartContainer,
    VanillaGuiSpriteId::HeartFull,
    VanillaGuiSpriteId::HeartHalf,
    VanillaGuiSpriteId::FoodEmpty,
    VanillaGuiSpriteId::FoodFull,
    VanillaGuiSpriteId::ArmorEmpty,
    VanillaGuiSpriteId::ArmorFull,
    VanillaGuiSpriteId::Panorama0,
    VanillaGuiSpriteId::Panorama1,
    VanillaGuiSpriteId::Panorama2,
    VanillaGuiSpriteId::Panorama3,
    VanillaGuiSpriteId::Panorama4,
    VanillaGuiSpriteId::Panorama5,
    VanillaGuiSpriteId::Scroller,
    VanillaGuiSpriteId::ScrollerBackground,
];

impl VanillaGuiSpriteId {
    /// Exact JAR member name of this sprite's `.png`.
    pub const fn jar_entry(self) -> &'static str {
        match self {
            Self::Scroller => "assets/minecraft/textures/gui/sprites/widget/scroller.png",
            Self::ScrollerBackground => {
                "assets/minecraft/textures/gui/sprites/widget/scroller_background.png"
            }
            Self::Button => "assets/minecraft/textures/gui/sprites/widget/button.png",
            Self::ButtonHighlighted => {
                "assets/minecraft/textures/gui/sprites/widget/button_highlighted.png"
            }
            Self::ButtonDisabled => {
                "assets/minecraft/textures/gui/sprites/widget/button_disabled.png"
            }
            Self::Slider => "assets/minecraft/textures/gui/sprites/widget/slider.png",
            Self::SliderHighlighted => {
                "assets/minecraft/textures/gui/sprites/widget/slider_highlighted.png"
            }
            Self::SliderHandle => "assets/minecraft/textures/gui/sprites/widget/slider_handle.png",
            Self::SliderHandleHighlighted => {
                "assets/minecraft/textures/gui/sprites/widget/slider_handle_highlighted.png"
            }
            Self::TextField => "assets/minecraft/textures/gui/sprites/widget/text_field.png",
            Self::TextFieldHighlighted => {
                "assets/minecraft/textures/gui/sprites/widget/text_field_highlighted.png"
            }
            Self::Slot => "assets/minecraft/textures/gui/sprites/container/slot.png",
            Self::MenuBackground => "assets/minecraft/textures/gui/menu_background.png",
            Self::MenuListBackground => "assets/minecraft/textures/gui/menu_list_background.png",
            Self::HeaderSeparator => "assets/minecraft/textures/gui/header_separator.png",
            Self::FooterSeparator => "assets/minecraft/textures/gui/footer_separator.png",
            Self::InworldMenuBackground => {
                "assets/minecraft/textures/gui/inworld_menu_background.png"
            }
            Self::InworldMenuListBackground => {
                "assets/minecraft/textures/gui/inworld_menu_list_background.png"
            }
            Self::InworldHeaderSeparator => {
                "assets/minecraft/textures/gui/inworld_header_separator.png"
            }
            Self::InworldFooterSeparator => {
                "assets/minecraft/textures/gui/inworld_footer_separator.png"
            }
            Self::Hotbar => "assets/minecraft/textures/gui/sprites/hud/hotbar.png",
            Self::HotbarSelection => {
                "assets/minecraft/textures/gui/sprites/hud/hotbar_selection.png"
            }
            Self::Crosshair => "assets/minecraft/textures/gui/sprites/hud/crosshair.png",
            Self::XpBarBg => {
                "assets/minecraft/textures/gui/sprites/hud/experience_bar_background.png"
            }
            Self::XpBarFill => {
                "assets/minecraft/textures/gui/sprites/hud/experience_bar_progress.png"
            }
            Self::HeartContainer => "assets/minecraft/textures/gui/sprites/hud/heart/container.png",
            Self::HeartFull => "assets/minecraft/textures/gui/sprites/hud/heart/full.png",
            Self::HeartHalf => "assets/minecraft/textures/gui/sprites/hud/heart/half.png",
            Self::FoodEmpty => "assets/minecraft/textures/gui/sprites/hud/food_empty.png",
            Self::FoodFull => "assets/minecraft/textures/gui/sprites/hud/food_full.png",
            Self::ArmorEmpty => "assets/minecraft/textures/gui/sprites/hud/armor_empty.png",
            Self::ArmorFull => "assets/minecraft/textures/gui/sprites/hud/armor_full.png",
            Self::Panorama0 => "assets/minecraft/textures/gui/title/background/panorama_0.png",
            Self::Panorama1 => "assets/minecraft/textures/gui/title/background/panorama_1.png",
            Self::Panorama2 => "assets/minecraft/textures/gui/title/background/panorama_2.png",
            Self::Panorama3 => "assets/minecraft/textures/gui/title/background/panorama_3.png",
            Self::Panorama4 => "assets/minecraft/textures/gui/title/background/panorama_4.png",
            Self::Panorama5 => "assets/minecraft/textures/gui/title/background/panorama_5.png",
        }
    }

    /// Exact JAR member name of this sprite's `.png.mcmeta` sidecar
    /// (9-slice border metadata). Panorama faces carry no mcmeta in
    /// vanilla, but the path is still well-defined so a resource pack
    /// supplying one is honored uniformly.
    pub fn jar_mcmeta_entry(self) -> String {
        let mut out = String::with_capacity(self.jar_entry().len() + 7);
        out.push_str(self.jar_entry());
        out.push_str(".mcmeta");
        out
    }

    /// `true` for the six title panorama cube faces — they are kept as
    /// separate equal-size faces ([`PanoramaCube`]) rather than packed
    /// into the 2D widget atlas.
    pub const fn is_panorama_face(self) -> bool {
        matches!(
            self,
            Self::Panorama0
                | Self::Panorama1
                | Self::Panorama2
                | Self::Panorama3
                | Self::Panorama4
                | Self::Panorama5
        )
    }

    /// 0..=5 cube face index for panorama sprites, `None` otherwise.
    pub const fn panorama_face(self) -> Option<usize> {
        match self {
            Self::Panorama0 => Some(0),
            Self::Panorama1 => Some(1),
            Self::Panorama2 => Some(2),
            Self::Panorama3 => Some(3),
            Self::Panorama4 => Some(4),
            Self::Panorama5 => Some(5),
            _ => None,
        }
    }

    /// `true` for the four in-world backdrop tiles.
    ///
    /// `Screen.INWORLD_MENU_BACKGROUND` and friends only exist as `blit`
    /// targets: vanilla's fallback for a missing one is the flat
    /// `renderTransparentBackground` scrim the screens already fill, so these
    /// carry no clean-room pixel art of their own — a brown placeholder tile
    /// over a live world would be a visible lie rather than a fallback.
    pub const fn is_backdrop_tile(self) -> bool {
        matches!(
            self,
            Self::InworldMenuBackground
                | Self::InworldMenuListBackground
                | Self::InworldHeaderSeparator
                | Self::InworldFooterSeparator
        )
    }

    /// Vanilla sprite id this entry is painted under, for the entries vanilla
    /// addresses by id instead of through a `megu_core::ui_contract::SpriteId`.
    ///
    /// `Screen.renderMenuBackground` / `AbstractSelectionList
    /// .renderListBackground` select the `INWORLD_*` `ResourceLocation`s by
    /// `Minecraft.level != null`, and `GuiGraphics.blit` takes a texture path
    /// rather than a sprite id — so the in-world family is bound by name (its
    /// bare stem under `textures/gui/`) instead of a contract key that the
    /// shared `SpriteId` enum has no variant for.
    pub const fn named_sprite_key(self) -> Option<&'static str> {
        match self {
            Self::InworldMenuBackground => Some("inworld_menu_background"),
            Self::InworldMenuListBackground => Some("inworld_menu_list_background"),
            Self::InworldHeaderSeparator => Some("inworld_header_separator"),
            Self::InworldFooterSeparator => Some("inworld_footer_separator"),
            _ => None,
        }
    }

    /// Vanilla-default 9-slice border used when the JAR/pack supplies no
    /// `.mcmeta` `gui.scaling` block: widgets are stretched nine-slice
    /// skins in vanilla, while HUD icons and separators draw at native
    /// size (`None` = plain stretch).
    ///
    /// Every border here mirrors the unchanged default pack's own
    /// `.mcmeta` (`textures/gui/sprites/widget/*.png.mcmeta`), so a pack
    /// that replaces only the PNG is cut exactly like vanilla cuts it.
    pub const fn default_nine_slice_border(self) -> Option<NineSliceBorder> {
        match self {
            // `widget/button*.png.mcmeta`: 3 px border over a 200×20 skin.
            Self::Button | Self::ButtonHighlighted | Self::ButtonDisabled => {
                Some(NineSliceBorder::uniform(3))
            }
            // `widget/slider*.png.mcmeta` and `widget/text_field*.png.mcmeta`:
            // 1 px border over a 200×20 skin.
            Self::Slider
            | Self::SliderHighlighted
            | Self::TextField
            | Self::TextFieldHighlighted => Some(NineSliceBorder::uniform(1)),
            // `widget/slider_handle*.png.mcmeta`: left/top/right 2 px, bottom
            // 3 px over an 8×20 handle (the handle's shadow row).
            Self::SliderHandle | Self::SliderHandleHighlighted => Some(NineSliceBorder {
                left: 2,
                top: 2,
                right: 2,
                bottom: 3,
                logical_width: 0,
                logical_height: 0,
            }),
            // `widget/scroller*.png.mcmeta`: 1 px border over a 6×32 bar.
            Self::Scroller | Self::ScrollerBackground => Some(NineSliceBorder::uniform(1)),
            Self::Hotbar => Some(NineSliceBorder::uniform(3)),
            _ => None,
        }
    }

    /// The canonical `megu_core::ui_contract::SpriteId` this sprite
    /// skins, when one exists. Every widget-chrome sprite the contract
    /// enumerates maps; HUD icons, panorama faces and the clean-room
    /// `Panel`/tab/tooltip keys have no 1.21.1 sprite of their own and stay
    /// `None` (the tessellator falls back to vector chrome for them).
    #[must_use]
    pub const fn to_ui_contract(self) -> Option<megu_core::ui_contract::SpriteId> {
        use megu_core::ui_contract::SpriteId as S;
        match self {
            Self::Button => Some(S::Button),
            Self::ButtonHighlighted => Some(S::ButtonHighlighted),
            Self::ButtonDisabled => Some(S::ButtonDisabled),
            Self::Slider => Some(S::Slider),
            Self::SliderHighlighted => Some(S::SliderHighlighted),
            Self::SliderHandle => Some(S::SliderHandle),
            Self::SliderHandleHighlighted => Some(S::SliderHandleHighlighted),
            Self::TextField => Some(S::TextField),
            Self::TextFieldHighlighted => Some(S::TextFieldHighlighted),
            Self::Slot => Some(S::Slot),
            Self::MenuBackground => Some(S::MenuBackground),
            Self::MenuListBackground => Some(S::MenuListBackground),
            Self::ScrollerBackground => Some(S::ScrollerBackground),
            Self::Scroller => Some(S::Scroller),
            Self::HeaderSeparator => Some(S::HeaderSeparator),
            Self::FooterSeparator => Some(S::FooterSeparator),
            _ => None,
        }
    }

    /// Additional `SpriteId` key the same packed sprite skins.
    ///
    /// `SpriteId::Panel` is the clean-room beveled-panel key: vanilla has no
    /// single panel sprite, and `client-ui`'s panel painter resolves `Panel`,
    /// so `menu_background` — the 16×16 backdrop overlay that already skinned
    /// it before `SpriteId::MenuBackground` existed — keeps answering that
    /// key. Nothing else needs an alias.
    #[must_use]
    pub const fn ui_contract_alias(self) -> Option<megu_core::ui_contract::SpriteId> {
        match self {
            Self::MenuBackground => Some(megu_core::ui_contract::SpriteId::Panel),
            _ => None,
        }
    }

    /// `true` when `name` is a catalogued GUI texture or its `.mcmeta`
    /// sidecar under `assets/<namespace>/textures/gui/` (any resource
    /// namespace, `minecraft` included), or the vanilla 2D item foil sheet.
    fn is_catalog_entry(name: &str) -> bool {
        name == ENCHANTED_GLINT_ITEM_JAR_ENTRY
            || (!name.contains("..") && aux_sprite_key(name).is_some())
            || (gui_texture_entry(name).is_some()
                && !name.contains("..")
                && (name.ends_with(".png") || name.ends_with(".png.mcmeta")))
    }
}

// ---------------------------------------------------------------------------
// 9-slice border + .mcmeta parsing
// ---------------------------------------------------------------------------

/// Fixed-size unstretched border of a 9-slice sprite, in source pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NineSliceBorder {
    /// Unstretched left column width in px.
    pub left: u32,
    /// Unstretched top row height in px.
    pub top: u32,
    /// Unstretched right column width in px.
    pub right: u32,
    /// Unstretched bottom row height in px.
    pub bottom: u32,
    /// Logical sprite width declared by `.mcmeta` (`0` for vanilla defaults).
    pub logical_width: u32,
    /// Logical sprite height declared by `.mcmeta` (`0` for vanilla defaults).
    pub logical_height: u32,
}

impl NineSliceBorder {
    /// Same border on every side.
    pub const fn uniform(px: u32) -> Self {
        Self {
            left: px,
            top: px,
            right: px,
            bottom: px,
            logical_width: 0,
            logical_height: 0,
        }
    }

    /// Checked horizontal/vertical border sums fitting inside `width`/`height`.
    fn fits_within(&self, width: u32, height: u32) -> bool {
        self.left
            .checked_add(self.right)
            .is_some_and(|sum| sum <= width)
            && self
                .top
                .checked_add(self.bottom)
                .is_some_and(|sum| sum <= height)
    }

    /// Scale logical `.mcmeta` borders into source pixels for high-resolution
    /// packs while retaining the declared logical dimensions for consumers.
    fn scaled_to_source(&self, image_width: u32, image_height: u32) -> Option<Self> {
        if self.logical_width == 0 || self.logical_height == 0 {
            return self.fits_within(image_width, image_height).then_some(*self);
        }
        if image_width < self.logical_width
            || image_height < self.logical_height
            || !image_width.is_multiple_of(self.logical_width)
            || !image_height.is_multiple_of(self.logical_height)
        {
            return None;
        }
        let sx = image_width / self.logical_width;
        let sy = image_height / self.logical_height;
        let scaled = Self {
            left: self.left.checked_mul(sx)?,
            right: self.right.checked_mul(sx)?,
            top: self.top.checked_mul(sy)?,
            bottom: self.bottom.checked_mul(sy)?,
            logical_width: self.logical_width,
            logical_height: self.logical_height,
        };
        scaled
            .fits_within(image_width, image_height)
            .then_some(scaled)
    }

    /// `true` when no side stretches — the sprite draws as one quad.
    pub const fn is_zero(&self) -> bool {
        self.left == 0 && self.top == 0 && self.right == 0 && self.bottom == 0
    }

    /// Shrink both sides of each axis proportionally until the border fits
    /// the *source* sprite, so the 9-slice split never runs past the image
    /// it is cutting.
    ///
    /// The `.mcmeta` path already reports a non-fitting border as malformed
    /// ([`Self::scaled_to_source`]), but
    /// [`VanillaGuiSpriteId::default_nine_slice_border`] has no image at all
    /// and is chosen before the sprite is decoded. A resource pack that
    /// replaces `widget/button.png` with an image narrower than the vanilla
    /// 3+3 px border therefore reaches
    /// [`tessellate_nine_slice`] with `left + right > width`, which inverts
    /// the middle column's source UVs (`u_min + 0.75·du` past
    /// `u_max - 0.75·du`) and mirrors the stretched centre. Clamping here
    /// keeps `left + right <= width` and `top + bottom <= height`, the
    /// invariant every slice boundary is derived from.
    #[must_use]
    pub const fn clamped_to_source(self, width: u32, height: u32) -> Self {
        let (left, right) = clamp_pair(self.left, self.right, width);
        let (top, bottom) = clamp_pair(self.top, self.bottom, height);
        Self {
            left,
            top,
            right,
            bottom,
            logical_width: self.logical_width,
            logical_height: self.logical_height,
        }
    }
}

/// Split `total` into a `(first, second)` pair that keeps the original ratio
/// but never exceeds it.
const fn clamp_pair(first: u32, second: u32, total: u32) -> (u32, u32) {
    let sum = match first.checked_add(second) {
        Some(sum) => sum,
        None => return (0, 0),
    };
    if sum <= total || sum == 0 {
        return (first, second);
    }
    (
        (first as u64 * total as u64 / sum as u64) as u32,
        (second as u64 * total as u64 / sum as u64) as u32,
    )
}

/// Find `"key"` followed (after whitespace) by `:` in `text`; returns
/// the offset just past the colon. This is a forgiving mini-scanner for
/// the tiny `.mcmeta` shape, not a general JSON parser.
enum McmetaBorder {
    Missing,
    Stretch,
    Border(NineSliceBorder),
}

fn parse_nine_slice_border(mcmeta: &[u8]) -> Option<McmetaBorder> {
    let value = parse_json(std::str::from_utf8(mcmeta).ok()?).ok()?;
    let Some(scaling) = value.get("gui").and_then(|gui| gui.get("scaling")) else {
        return Some(McmetaBorder::Missing);
    };
    match scaling.get_str("type")? {
        "stretch" | "tile" => Some(McmetaBorder::Stretch),
        "nine_slice" => {
            let border = scaling.get("border")?;
            let uint = |number: &JsonValue| {
                let n = number.as_f64()?;
                ((0.0..=f64::from(u32::MAX)).contains(&n) && n.fract() == 0.0).then_some(n as u32)
            };
            let logical_width = scaling.get("width").and_then(uint)?;
            let logical_height = scaling.get("height").and_then(uint)?;
            if logical_width == 0 || logical_height == 0 {
                return None;
            }
            let mut parsed = if let Some(px) = uint(border) {
                NineSliceBorder::uniform(px)
            } else {
                border.as_object()?;
                let side = |name| border.get(name).map_or(Some(0), uint);
                NineSliceBorder {
                    left: side("left")?,
                    top: side("top")?,
                    right: side("right")?,
                    bottom: side("bottom")?,
                    logical_width: 0,
                    logical_height: 0,
                }
            };
            parsed.logical_width = logical_width;
            parsed.logical_height = logical_height;
            if !parsed.fits_within(logical_width, logical_height) {
                return None;
            }
            Some(McmetaBorder::Border(parsed))
        }
        _ => None,
    }
}

const MAX_GUI_SPRITE_BYTES: usize = 32 * 1024 * 1024;
const MAX_MCMETA_BYTES: usize = 64 * 1024;

fn procedural_core_sprites() -> BTreeMap<VanillaGuiSpriteId, RgbaImage> {
    ALL_GUI_SPRITES
        .into_iter()
        .filter(|id| !id.is_panorama_face() && !id.is_backdrop_tile())
        .map(|id| {
            let (width, height) = match id {
                VanillaGuiSpriteId::Button
                | VanillaGuiSpriteId::ButtonHighlighted
                | VanillaGuiSpriteId::ButtonDisabled
                | VanillaGuiSpriteId::Slider
                | VanillaGuiSpriteId::SliderHighlighted
                | VanillaGuiSpriteId::TextField
                | VanillaGuiSpriteId::TextFieldHighlighted => (32, 16),
                VanillaGuiSpriteId::Slot => (18, 18),
                _ => (16, 16),
            };
            let base = match id {
                VanillaGuiSpriteId::HeartFull | VanillaGuiSpriteId::HeartHalf => [190, 42, 48],
                VanillaGuiSpriteId::FoodEmpty | VanillaGuiSpriteId::FoodFull => [181, 96, 35],
                VanillaGuiSpriteId::ArmorEmpty | VanillaGuiSpriteId::ArmorFull => [160, 174, 190],
                VanillaGuiSpriteId::ButtonHighlighted | VanillaGuiSpriteId::SliderHighlighted => {
                    [115, 151, 68]
                }
                VanillaGuiSpriteId::ButtonDisabled => [85, 85, 85],
                VanillaGuiSpriteId::Crosshair => [235, 235, 235],
                _ => [104, 82, 57],
            };
            let mut rgba = vec![0; width as usize * height as usize * 4];
            for y in 0..height {
                for x in 0..width {
                    let edge = x == 0 || y == 0 || x + 1 == width || y + 1 == height;
                    let mark = match id {
                        VanillaGuiSpriteId::HeartFull | VanillaGuiSpriteId::HeartHalf => {
                            ((1..=2).contains(&(x % 8)) || (5..=6).contains(&(x % 8)))
                                && (3..=6).contains(&y)
                                || (2..=5).contains(&(x % 8)) && (6..=10).contains(&y)
                        }
                        VanillaGuiSpriteId::Crosshair => x == width / 2 || y == height / 2,
                        VanillaGuiSpriteId::HotbarSelection => edge || x == 1 || y == 1,
                        _ => true,
                    };
                    if !mark {
                        continue;
                    }
                    let shade = if edge {
                        0.55
                    } else if y < height / 3 {
                        1.2
                    } else {
                        1.0
                    };
                    let at = (y as usize * width as usize + x as usize) * 4;
                    rgba[at] = (base[0] as f32 * shade).min(255.0) as u8;
                    rgba[at + 1] = (base[1] as f32 * shade).min(255.0) as u8;
                    rgba[at + 2] = (base[2] as f32 * shade).min(255.0) as u8;
                    rgba[at + 3] = 255;
                }
            }
            (
                id,
                RgbaImage {
                    width,
                    height,
                    rgba,
                },
            )
        })
        .collect()
}

/// Everything [`load_vanilla_gui_from_jar_bytes`] /
/// [`load_vanilla_gui_from_path`] recovered: decoded sprites keyed by
/// catalog id (panorama faces included), plus parsed `.mcmeta` borders.
#[derive(Clone, Debug, Default)]
pub struct VanillaGuiAssets {
    /// Successfully decoded RGBA sprites; a missing key means the entry
    /// was absent or rejected — the renderer falls back per sprite.
    pub sprites: BTreeMap<VanillaGuiSpriteId, RgbaImage>,
    /// Every decoded PNG below `textures/gui/`, keyed by its resource
    /// path relative to that directory. This includes workstation screens
    /// and the full HUD/container sprite set, including assets added by
    /// later Vanilla versions without requiring a source edit.
    pub named_textures: BTreeMap<String, RgbaImage>,
    /// Decoded GUI sprites whose archive root is **not** `textures/gui/`,
    /// keyed by the sprite id painters ask for rather than by a path:
    /// `misc/unknown_pack`, the `item/empty_armor_slot_*` placeholders and the
    /// client JAR's own `pack.png` as `pack_icon/vanilla` (see
    /// [`aux_sprite_key`]). Vanilla reaches these by `GuiGraphics.blit` with a
    /// path constant, so they have no `textures/gui/`-relative key.
    pub aux_sprites: BTreeMap<String, RgbaImage>,
    /// Clean-room pixel-art images for the typed core sprites. These remain
    /// separate from `sprites`, preserving the meaning of "loaded from JAR".
    pub procedural_fallbacks: BTreeMap<VanillaGuiSpriteId, RgbaImage>,
    /// `.mcmeta`-declared 9-slice borders that survived all layers.
    /// Call [`VanillaGuiAssets::nine_slice_border`] for the effective
    /// border (metadata, else vanilla defaults).
    pub borders: BTreeMap<VanillaGuiSpriteId, NineSliceBorder>,
    /// Sprites whose winning image declares non-nine-slice scaling.
    pub stretch: BTreeSet<VanillaGuiSpriteId>,
    /// Decoded `textures/misc/enchanted_glint_item.png` (raw gamma RGBA8) for
    /// 2D item-icon foil passes, honoring resource-pack priority order.
    pub item_glint: Option<RgbaImage>,
    /// The client JAR the sprites came from, when one was read.
    pub source_jar: Option<PathBuf>,
    /// Every skipped/malformed source — a dropped entry can never look
    /// like a clean negative result.
    pub notes: Vec<String>,
}

impl VanillaGuiAssets {
    /// The no-JAR state: downloaded sprites stay absent, while typed core
    /// widgets receive clean-room pixel-art fallback images.
    pub fn fallback() -> Self {
        Self {
            procedural_fallbacks: procedural_core_sprites(),
            ..Self::default()
        }
    }

    /// Resolve a decoded sprite, falling back to clean-room pixel art.
    pub fn sprite_or_fallback(&self, id: VanillaGuiSpriteId) -> Option<&RgbaImage> {
        self.sprites
            .get(&id)
            .or_else(|| self.procedural_fallbacks.get(&id))
    }

    /// Look up any decoded GUI texture by a path relative to
    /// `assets/minecraft/textures/gui/`, for example
    /// `container/furnace.png` or `sprites/hud/heart/poisoned_full.png`.
    /// Non-Vanilla namespaces are keyed as `namespace:relative` (for example
    /// `mymod:container/crate.png`).
    pub fn named_texture(&self, relative_path: &str) -> Option<&RgbaImage> {
        self.named_textures.get(relative_path)
    }

    /// Borrow the loaded 2D item enchantment-glint sheet
    /// (`textures/misc/enchanted_glint_item.png`), when decoded from a pack or
    /// the client JAR.
    pub fn item_glint_sprite(&self) -> Option<SpriteRgba<'_>> {
        self.item_glint
            .as_ref()
            .map(|img| SpriteRgba::new(img.width, img.height, &img.rgba))
            .filter(|sprite| sprite.is_valid())
    }

    /// Composite vanilla's 2D enchantment-glint (foil) pass over `icon` when
    /// `enchanted` is `true` and [`Self::item_glint_sprite`] is loaded.
    ///
    /// Non-enchanted icons and missing glint sheets return `icon` unchanged
    /// (never synthesizing a fake glint texture); invalid icons return empty.
    pub fn render_gui_item_icon_with_foil(
        &self,
        icon: &SpriteRgba<'_>,
        enchanted: bool,
        params: ItemFoilParams,
    ) -> Vec<u8> {
        if !icon.is_valid() {
            return Vec::new();
        }
        if !enchanted {
            return icon.rgba.to_vec();
        }
        match self.item_glint_sprite() {
            Some(glint) => apply_item_foil_rgba(icon, &glint, params),
            None => icon.rgba.to_vec(),
        }
    }

    /// `true` when the normal-state button skin decoded — the flagship
    /// widget skin that decides "vanilla widgets available". Individual
    /// states/widgets can still be missing; check `sprites` per id.
    pub fn has_widget_skin(&self) -> bool {
        self.sprites.contains_key(&VanillaGuiSpriteId::Button)
    }

    /// `true` when all six panorama faces decoded as equal-size squares
    /// — the cubemap can be uploaded. Anything less falls back to the
    /// procedural title backdrop.
    pub fn has_panorama(&self) -> bool {
        self.panorama_face_size().is_some()
    }

    /// Catalog sprites still served by `procedural_fallbacks` — the count of
    /// the no-JAR placeholder path. `0` means every typed widget/HUD sprite
    /// decoded from the client JAR or a pack. Panorama faces and the in-world
    /// backdrop tiles carry no procedural image; their absence is reported
    /// through [`Self::has_panorama`] and [`Self::named_texture`] instead.
    pub fn procedural_sprite_count(&self) -> usize {
        ALL_GUI_SPRITES
            .iter()
            .filter(|id| {
                !id.is_panorama_face() && !id.is_backdrop_tile() && !self.sprites.contains_key(*id)
            })
            .count()
    }

    /// Shared face dimension when all six panorama faces are present,
    /// square and equal-size; `None` otherwise.
    fn panorama_face_size(&self) -> Option<u32> {
        let mut size = None;
        for id in ALL_GUI_SPRITES {
            if id.panorama_face().is_none() {
                continue;
            }
            let img = self.sprites.get(&id)?;
            if img.width == 0 || img.width != img.height {
                return None;
            }
            match size {
                None => size = Some(img.width),
                Some(s) if s != img.width => return None,
                _ => {}
            }
        }
        size
    }

    /// Assemble the validated six-face panorama cube for cubemap
    /// upload, cloning the decoded faces. `None` unless
    /// [`Self::has_panorama`] is `true`.
    pub fn panorama_cube(&self) -> Option<PanoramaCube> {
        let size = self.panorama_face_size()?;
        let faces: [Option<RgbaImage>; 6] = std::array::from_fn(|face| {
            let id = ALL_GUI_SPRITES
                .iter()
                .copied()
                .find(|id| id.panorama_face() == Some(face))?;
            self.sprites.get(&id).cloned()
        });
        let faces = faces.into_iter().collect::<Option<Vec<_>>>()?;
        let faces: [RgbaImage; 6] = faces.try_into().ok()?;
        Some(PanoramaCube { size, faces })
    }

    /// Effective 9-slice border for `id`: `.mcmeta` metadata wins, then
    /// vanilla widget defaults, then `None` (plain stretch sprite).
    pub fn nine_slice_border(&self, id: VanillaGuiSpriteId) -> Option<NineSliceBorder> {
        if self.stretch.contains(&id) {
            return None;
        }
        self.borders
            .get(&id)
            .copied()
            .or_else(|| id.default_nine_slice_border())
    }

    /// Build the GUI atlas used by the window, including container panels.
    pub fn build_atlas(&self) -> VanillaGuiAtlas {
        self.build_full_atlas()
    }

    /// Shelf-pack every decoded GUI texture, including named HUD and
    /// workstation resources, into one atlas.
    pub fn build_full_atlas(&self) -> VanillaGuiTextureAtlas {
        pack_gui_atlas(self, false)
    }

    /// Build a renderable atlas that fills missing typed sprites with the
    /// clean-room pixel-art set while keeping decoded JAR textures preferred.
    pub fn build_atlas_with_fallbacks(&self) -> VanillaGuiTextureAtlas {
        pack_gui_atlas(self, true)
    }
}

/// Six equal-size RGBA8 faces, ready for cubemap upload in face order
/// `0..=5` (the `panorama_{0..5}.png` naming order).
#[derive(Clone, Debug)]
pub struct PanoramaCube {
    /// Edge length shared by every face, in px.
    pub size: u32,
    /// Face images `0..=5`, each `size * size * 4` RGBA bytes.
    pub faces: [RgbaImage; 6],
}

/// Decode one PNG entry into [`RgbaImage`], validating the buffer size
/// against the header exactly like `title_branding` does.
fn decode_sprite_png(bytes: &[u8], remaining: usize) -> Result<RgbaImage, String> {
    check_png_budget(bytes, remaining)?;
    let (width, height, rgba) = decode_asset_png(bytes)?;
    Ok(RgbaImage {
        width,
        height,
        rgba,
    })
}

/// Crop the upper-left Vanilla panel area, scaling crop coordinates for
/// high-DPI resource packs. Only integral, uniform scale factors are
/// accepted; a malformed/truncated sheet fails closed.
fn container_panel_dims(id: VanillaContainerTextureId, image: &RgbaImage) -> Option<(u32, u32)> {
    let (panel_w, panel_h) = id.panel_size();
    let (sheet_w, sheet_h) = if id == VanillaContainerTextureId::Villager {
        (512, 256)
    } else {
        (256, 256)
    };
    let scale = if image.width.is_multiple_of(sheet_w)
        && image.height.is_multiple_of(sheet_h)
        && image.width / sheet_w == image.height / sheet_h
    {
        image.width / sheet_w
    } else if image.width >= panel_w && image.height >= panel_h {
        1
    } else {
        return None;
    };
    if scale == 0 {
        return None;
    }
    let width = panel_w.checked_mul(scale)?;
    let height = panel_h.checked_mul(scale)?;
    if width > image.width || height > image.height {
        return None;
    }
    Some((width, height))
}

fn crop_container_panel(id: VanillaContainerTextureId, image: &RgbaImage) -> Option<RgbaImage> {
    let (width, height) = container_panel_dims(id, image)?;
    let expected = (image.width as usize)
        .checked_mul(image.height as usize)?
        .checked_mul(4)?;
    if image.rgba.len() != expected {
        return None;
    }
    let mut rgba = vec![
        0;
        (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?
    ];
    for row in 0..height as usize {
        let src = row.checked_mul(image.width as usize)?.checked_mul(4)?;
        let dst = row.checked_mul(width as usize)?.checked_mul(4)?;
        let bytes = width as usize * 4;
        rgba[dst..dst + bytes].copy_from_slice(&image.rgba[src..src + bytes]);
    }
    Some(RgbaImage {
        width,
        height,
        rgba,
    })
}

/// Canvas edge vanilla draws every code-cropped GUI sheet on
/// (`recipe_book.png`, `advancements/window.png`), in source px.
const SHEET_CANVAS: u32 = 256;

/// Crop `rect` (vanilla 1x px) out of a legacy GUI sheet, scaling the crop for
/// high-DPI resource packs that replace the sheet at an integral multiple of
/// [`SHEET_CANVAS`]. Only integral, uniform scale factors are accepted; a
/// malformed or truncated sheet fails closed.
fn crop_sheet_region(image: &RgbaImage, rect: (u32, u32, u32, u32)) -> Option<RgbaImage> {
    let (x, y, width, height) = rect;
    if width == 0 || height == 0 {
        return None;
    }
    let expected = (image.width as usize)
        .checked_mul(image.height as usize)?
        .checked_mul(4)?;
    if image.rgba.len() != expected {
        return None;
    }
    let scale = if image.width.is_multiple_of(SHEET_CANVAS)
        && image.height.is_multiple_of(SHEET_CANVAS)
        && image.width / SHEET_CANVAS == image.height / SHEET_CANVAS
    {
        image.width / SHEET_CANVAS
    } else if image.width >= width && image.height >= height {
        1
    } else {
        return None;
    };
    if scale == 0 {
        return None;
    }
    let x = x.checked_mul(scale)?;
    let y = y.checked_mul(scale)?;
    let width = width.checked_mul(scale)?;
    let height = height.checked_mul(scale)?;
    if x.checked_add(width)? > image.width || y.checked_add(height)? > image.height {
        return None;
    }
    let mut rgba = vec![
        0;
        (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?
    ];
    for row in 0..height as usize {
        let src = (row + y as usize)
            .checked_mul(image.width as usize)?
            .checked_add(x as usize)?
            .checked_mul(4)?;
        let dst = row.checked_mul(width as usize)?.checked_mul(4)?;
        let bytes = width as usize * 4;
        rgba[dst..dst + bytes].copy_from_slice(image.rgba.get(src..src + bytes)?);
    }
    Some(RgbaImage {
        width,
        height,
        rgba,
    })
}

fn fold_layer(
    layer: Result<AssetLayer<'_>, JarError>,
    label: &str,
    out: &mut VanillaGuiAssets,
    remaining: &mut usize,
) {
    let mut layer = match layer {
        Ok(layer) => layer,
        Err(err) => {
            out.notes.push(format!("{label} unreadable: {err}"));
            return;
        }
    };
    let names = layer.names().to_vec();
    for name in names.iter().filter(|name| name.ends_with(".png")) {
        if name == ENCHANTED_GLINT_ITEM_JAR_ENTRY {
            if out.item_glint.is_some() {
                continue;
            }
            let image = layer
                .read(name, MAX_GUI_SPRITE_BYTES)
                .map_err(|err| err.to_string())
                .and_then(|bytes| decode_sprite_png(&bytes, *remaining));
            match image {
                Ok(image) => {
                    *remaining -= image.rgba.len();
                    out.item_glint = Some(image);
                }
                Err(error) => {
                    out.notes
                        .push(format!("{label}:{name}: item glint texture rejected: {error}"));
                }
            }
            continue;
        }
        if let Some(key) = aux_sprite_key(name) {
            if out.aux_sprites.contains_key(&key) {
                continue;
            }
            let image = layer
                .read(name, MAX_GUI_SPRITE_BYTES)
                .map_err(|err| err.to_string())
                .and_then(|bytes| decode_sprite_png(&bytes, *remaining));
            match image {
                Ok(image) => {
                    *remaining -= image.rgba.len();
                    out.aux_sprites.insert(key, image);
                }
                Err(error) => out
                    .notes
                    .push(format!("{label}:{name}: GUI sprite rejected: {error}")),
            }
            continue;
        }
        let Some((namespace, relative)) = gui_texture_entry(name) else {
            continue;
        };
        let key = gui_texture_key(namespace, relative);
        if out.named_textures.contains_key(&key) {
            continue;
        }
        let typed = ALL_GUI_SPRITES
            .iter()
            .copied()
            .find(|id| id.jar_entry() == name);
        // Keep both public catalogs, but decode an overlapping PNG once.
        let copies = if typed.is_some() { 2 } else { 1 };
        let image = layer
            .read(name, MAX_GUI_SPRITE_BYTES)
            .map_err(|err| err.to_string())
            .and_then(|bytes| decode_sprite_png(&bytes, *remaining / copies));
        let image = match image {
            Ok(image) => image,
            Err(error) => {
                out.notes
                    .push(format!("{label}:{name}: GUI texture rejected: {error}"));
                continue;
            }
        };
        if ALL_CONTAINER_TEXTURES
            .iter()
            .copied()
            .find(|id| id.path() == relative)
            .is_some_and(|id| container_panel_dims(id, &image).is_none())
        {
            out.notes.push(format!(
                "{label}:{name}: container panel dimensions invalid"
            ));
            continue;
        }
        *remaining -= image.rgba.len() * copies;
        if let Some(id) = typed {
            out.sprites.insert(id, image.clone());
            let meta = id.jar_mcmeta_entry();
            if names.binary_search(&meta).is_ok() {
                match layer
                    .read(&meta, MAX_MCMETA_BYTES)
                    .ok()
                    .and_then(|b| parse_nine_slice_border(&b))
                {
                    Some(McmetaBorder::Border(border)) => {
                        if let Some(scaled) = border.scaled_to_source(image.width, image.height) {
                            out.borders.insert(id, scaled);
                        } else {
                            out.notes.push(format!(
                                "{label}:{meta}: nine-slice borders do not fit sprite dimensions"
                            ));
                        }
                    }
                    Some(McmetaBorder::Stretch) => {
                        out.stretch.insert(id);
                    }
                    Some(McmetaBorder::Missing) => {}
                    None => out
                        .notes
                        .push(format!("{label}:{meta}: malformed GUI scaling metadata")),
                }
            }
        }
        out.named_textures.insert(key, image);
    }
}

/// Load the base JAR and then each pack in increasing priority order.
pub fn load_vanilla_gui_from_jar_bytes(
    jar_bytes: &[u8],
    resource_pack_layers: &[&[u8]],
) -> VanillaGuiAssets {
    let wanted = VanillaGuiSpriteId::is_catalog_entry;
    let mut out = VanillaGuiAssets::fallback();
    let mut remaining = MAX_DECODED_RGBA_BYTES;
    for (i, bytes) in prioritized_packs(resource_pack_layers)
        .iter()
        .enumerate()
        .rev()
    {
        fold_layer(
            AssetLayer::from_bytes(bytes, true, wanted),
            &format!("pack[{i}]"),
            &mut out,
            &mut remaining,
        );
    }
    fold_layer(
        AssetLayer::from_bytes(jar_bytes, false, wanted),
        "client.jar",
        &mut out,
        &mut remaining,
    );
    if out.sprites.is_empty() {
        out.notes.push(
            "client.jar supplied no GUI sprites; every typed widget/HUD sprite \
             is a procedural placeholder"
                .to_owned(),
        );
    }
    out
}

/// Load GUI textures from a local client JAR and a priority-ordered pack stack.
pub fn load_vanilla_gui_from_path(
    jar_path: &Path,
    resource_pack_paths: &[PathBuf],
) -> VanillaGuiAssets {
    load_gui_stack(Some(jar_path), resource_pack_paths)
}

pub fn load_gui_stack(jar: Option<&Path>, packs: &[PathBuf]) -> VanillaGuiAssets {
    let wanted = VanillaGuiSpriteId::is_catalog_entry;
    let mut out = VanillaGuiAssets::fallback();
    let mut remaining = MAX_DECODED_RGBA_BYTES;
    for path in prioritized_packs(packs).iter().rev() {
        fold_layer(
            AssetLayer::open(path, true, wanted),
            &path.display().to_string(),
            &mut out,
            &mut remaining,
        );
    }
    match jar {
        Some(path) => {
            let layer = AssetLayer::open(path, false, wanted);
            if layer.is_ok() {
                out.source_jar = Some(path.to_owned());
            }
            fold_layer(layer, &path.display().to_string(), &mut out, &mut remaining);
        }
        None => out.notes.push(
            "no client JAR supplied; GUI sprites, widgets and panorama stay \
             procedural or absent"
                .to_owned(),
        ),
    }
    // A JAR that opened but contributed no catalog sprite is just as
    // degraded as no JAR at all — say so instead of letting the
    // `procedural_fallbacks` images pass as loaded assets.
    if jar.is_some() && out.sprites.is_empty() {
        out.notes.push(
            "client JAR supplied no GUI sprites; widgets, HUD icons and the \
             title panorama are procedural or absent"
                .to_owned(),
        );
    }
    out
}

// ---------------------------------------------------------------------------
// Single-atlas shelf packer
// ---------------------------------------------------------------------------

/// One sprite's placement inside [`VanillaGuiAtlas`]: normalized UVs of
/// the *inner* (un-padded) rect plus its pixel size and effective
/// 9-slice border.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SpriteAtlasEntry {
    /// `[u_min, v_min]` normalized to atlas dimensions.
    pub uv_min: [f32; 2],
    /// `[u_max, v_max]` normalized to atlas dimensions.
    pub uv_max: [f32; 2],
    /// Sprite pixel width (unpadded).
    pub width: u32,
    /// Sprite pixel height (unpadded).
    pub height: u32,
    /// Effective 9-slice border in source px, when the sprite is
    /// nine-sliced (mcmeta or vanilla widget default).
    pub nine_slice_border: Option<NineSliceBorder>,
}

impl SpriteAtlasEntry {
    /// Effective 9-slice border as `[left, top, right, bottom]`, zeroed when
    /// the sprite draws as a plain stretch quad.
    #[must_use]
    pub fn border_sides(self) -> [u32; 4] {
        let border = self.nine_slice_border.unwrap_or_default();
        [border.left, border.top, border.right, border.bottom]
    }

    /// The `megu_ui::draw` placement this entry bridges into — the shape
    /// `UiCommand::Sprite` tessellation resolves against.
    #[must_use]
    pub fn to_gui_entry(self) -> megu_ui::draw::GuiSpriteEntry {
        megu_ui::draw::GuiSpriteEntry {
            uv_min: self.uv_min,
            uv_max: self.uv_max,
            width: self.width,
            height: self.height,
            nine_slice_border: self.border_sides(),
        }
    }
}

/// Compatibility name for the complete GUI atlas used by the window.
pub type VanillaGuiAtlas = VanillaGuiTextureAtlas;

/// Full named GUI atlas used for workstation, HUD and other textures that
/// do not have a legacy [`VanillaGuiSpriteId`] entry.
#[derive(Clone, Debug, Default)]
pub struct VanillaGuiTextureAtlas {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub entries: Vec<(VanillaGuiSpriteId, SpriteAtlasEntry)>,
    pub named_entries: Vec<(String, SpriteAtlasEntry)>,
}

impl VanillaGuiTextureAtlas {
    /// Look up one typed sprite's placement.
    pub fn entry(&self, id: VanillaGuiSpriteId) -> Option<&SpriteAtlasEntry> {
        self.entries
            .iter()
            .find(|(key, _)| *key == id)
            .map(|(_, entry)| entry)
    }

    /// Build the UI bridge with both widget sprites and container panels.
    /// Container menu IDs resolve to the matching cropped background UV;
    /// unavailable textures remain absent and keep the caller's fallback.
    #[must_use]
    pub fn to_gui_sprite_atlas(&self) -> megu_ui::draw::GuiSpriteAtlas {
        let mut entries = self
            .entries
            .iter()
            .filter_map(|(id, entry)| {
                id.to_ui_contract()
                    .map(|sprite| (sprite, entry.to_gui_entry()))
            })
            .collect::<Vec<_>>();
        // Every packed sprite's secondary contract key ([`ui_contract_alias`])
        // carries the same placement, so a painter that resolves the alias
        // (today `Panel` → `menu_background`) draws the real 1.21.1 pixels.
        entries.extend(self.entries.iter().filter_map(|(id, entry)| {
            id.ui_contract_alias()
                .map(|sprite| (sprite, entry.to_gui_entry()))
        }));
        let container_panels = (0..=24)
            .chain(std::iter::once(u32::MAX))
            .filter_map(|menu_id| {
                let id = VanillaContainerTextureId::for_menu_id(menu_id)?;
                let entry = self
                    .named_entries
                    .iter()
                    .find(|(name, _)| name == id.path())?
                    .1;
                Some((
                    menu_id,
                    megu_ui::draw::GuiSpriteEntry {
                        uv_min: entry.uv_min,
                        uv_max: entry.uv_max,
                        width: entry.width,
                        height: entry.height,
                        nine_slice_border: [0; 4],
                    },
                ))
            })
            .collect();
        let mut atlas = megu_ui::draw::GuiSpriteAtlas::from_packed_with_container_panels(
            self.width,
            self.height,
            self.rgba.clone(),
            entries,
            container_panels,
        );
        // Backdrop tiles vanilla addresses by texture id instead of through a
        // contract `SpriteId` (`Screen.INWORLD_*`): their named entry is
        // skipped by the packer as `already_typed`, so the typed placement is
        // what re-binds the name every painter asks for.
        for (id, entry) in &self.entries {
            if let Some(key) = id.named_sprite_key() {
                atlas.insert_named_sprite(key, entry.to_gui_entry());
            }
        }
        atlas
    }

    /// Build the UI sprite atlas with widget chrome, container panels, AND
    /// Vanilla's logical HUD / named sprite bindings (`hud/*`, `container/*`,
    /// `widget/*`, etc.) — the same bindings the live window installs.
    #[must_use]
    pub fn to_gui_sprite_atlas_with_hud(&self) -> megu_ui::draw::GuiSpriteAtlas {
        use megu_ui::draw::hud_sprite_ids as hud;
        let mut atlas = self.to_gui_sprite_atlas();
        const TYPED_HUD: &[(&str, VanillaGuiSpriteId)] = &[
            (hud::HOTBAR, VanillaGuiSpriteId::Hotbar),
            (hud::HOTBAR_SELECTION, VanillaGuiSpriteId::HotbarSelection),
            (hud::CROSSHAIR, VanillaGuiSpriteId::Crosshair),
            (hud::EXPERIENCE_BAR_BACKGROUND, VanillaGuiSpriteId::XpBarBg),
            (hud::EXPERIENCE_BAR_PROGRESS, VanillaGuiSpriteId::XpBarFill),
            (hud::HEART_CONTAINER, VanillaGuiSpriteId::HeartContainer),
            (hud::HEART_FULL, VanillaGuiSpriteId::HeartFull),
            (hud::HEART_HALF, VanillaGuiSpriteId::HeartHalf),
            (hud::FOOD_EMPTY, VanillaGuiSpriteId::FoodEmpty),
            (hud::FOOD_FULL, VanillaGuiSpriteId::FoodFull),
            (hud::ARMOR_EMPTY, VanillaGuiSpriteId::ArmorEmpty),
            (hud::ARMOR_FULL, VanillaGuiSpriteId::ArmorFull),
        ];
        for (key, id) in TYPED_HUD {
            if let Some(entry) = self.entry(*id) {
                atlas.insert_named_sprite(*key, entry.to_gui_entry());
            }
        }
        for (name, entry) in &self.named_entries {
            let relative = name.strip_suffix(".png").unwrap_or(name);
            let key = relative.strip_prefix("sprites/").unwrap_or(relative);
            if key.is_empty() {
                continue;
            }
            atlas.insert_named_sprite(key, entry.to_gui_entry());
        }
        atlas
    }
}

/// Smallest atlas edge emitted for an empty sprite set — a valid 1x1
/// transparent texture.
const EMPTY_ATLAS_DIM: u32 = 1;
/// Maximum atlas edge: the PNG decoder's own 4096 px cap bounds every
/// source sprite, and shelf packing never needs more than 8192.
const MAX_ATLAS_DIM: u32 = MAX_VISUAL_ATLAS_DIM;

/// Smallest power of two ≥ `v`, clamped to `[1, MAX_ATLAS_DIM]`.
fn next_pow2_clamped(v: u32) -> u32 {
    v.max(1).next_power_of_two().clamp(1, MAX_ATLAS_DIM)
}

/// Shelf-pack `assets`' non-panorama sprites in catalog order.
fn pack_gui_atlas(assets: &VanillaGuiAssets, include_fallbacks: bool) -> VanillaGuiTextureAtlas {
    let container_crops: BTreeMap<String, RgbaImage> = ALL_CONTAINER_TEXTURES
        .iter()
        .filter_map(|id| {
            let source = assets.named_textures.get(id.path())?;
            Some((id.path().to_owned(), crop_container_panel(*id, source)?))
        })
        .collect();
    // Code-defined sheet crops sit alongside the container crops so their
    // images outlive the borrowed sprite list below.
    let sheet_crops: Vec<(&str, RgbaImage)> = GUI_SHEET_CROPS
        .iter()
        .filter_map(|crop| {
            let source = assets.named_textures.get(crop.sheet)?;
            Some((crop.key, crop_sheet_region(source, crop.rect)?))
        })
        .collect();
    let mut sprites: Vec<(Option<VanillaGuiSpriteId>, Option<String>, &RgbaImage)> =
        ALL_GUI_SPRITES
            .iter()
            .filter(|id| !id.is_panorama_face())
            .filter_map(|id| {
                assets
                    .sprites
                    .get(id)
                    .or_else(|| {
                        include_fallbacks
                            .then(|| assets.procedural_fallbacks.get(id))
                            .flatten()
                    })
                    .map(|img| (Some(*id), None, img))
            })
            .collect();
    sprites.extend(assets.named_textures.iter().filter_map(|(name, image)| {
        let full_name = gui_texture_full_path(name);
        let already_typed = ALL_GUI_SPRITES.iter().any(|id| id.jar_entry() == full_name);
        if already_typed {
            return None;
        }
        let packed_image = container_crops.get(name).unwrap_or(image);
        Some((None, Some(name.clone()), packed_image))
    }));
    // Sprites vanilla addresses outside `textures/gui/` keep the id painters
    // ask for (`misc/unknown_pack`, `item/empty_armor_slot_*`, …) rather than a
    // path-shaped key.
    sprites.extend(
        assets
            .aux_sprites
            .iter()
            .map(|(key, image)| (None, Some(key.clone()), image)),
    );
    // Code-defined sheet crops come last: their ids overlap the sheet's own
    // path key (`advancements/window`), and the last binding wins — the crop is
    // what vanilla paints as the window panel.
    sprites.extend(
        sheet_crops
            .iter()
            .map(|(key, image)| (None, Some((*key).to_owned()), image)),
    );
    if sprites.is_empty() {
        return VanillaGuiTextureAtlas {
            width: EMPTY_ATLAS_DIM,
            height: EMPTY_ATLAS_DIM,
            rgba: vec![0; (EMPTY_ATLAS_DIM * EMPTY_ATLAS_DIM * 4) as usize],
            entries: Vec::new(),
            named_entries: Vec::new(),
        };
    }

    // Cell size includes the 1 px extruded gutter on every side.
    let cell_area: u64 = sprites
        .iter()
        .map(|(_, _, img)| u64::from(img.width + 2) * u64::from(img.height + 2))
        .sum();
    let widest_cell = sprites
        .iter()
        .map(|(_, _, img)| img.width + 2)
        .max()
        .unwrap_or(2);
    let side = (cell_area as f64).sqrt().ceil() as u32;
    let atlas_w = next_pow2_clamped(side.max(widest_cell).max(2));
    let height_limit = MAX_ATLAS_DIM.min((MAX_DECODED_RGBA_BYTES / (atlas_w as usize * 4)) as u32);

    // Shelf-pack: deterministic catalog order, new shelf when a cell
    // would cross the right edge.
    struct Placed<'a> {
        id: Option<VanillaGuiSpriteId>,
        name: Option<String>,
        img: &'a RgbaImage,
        cell_x: u32,
        cell_y: u32,
    }
    let mut placed = Vec::with_capacity(sprites.len());
    let mut x = 0u32;
    let mut y = 0u32;
    let mut shelf_h = 0u32;
    for (id, name, img) in &sprites {
        let cw = img.width + 2;
        let ch = img.height + 2;
        if cw > atlas_w || ch > height_limit {
            continue;
        }
        let (next_x, next_y, next_shelf) = if x + cw > atlas_w {
            (0, y + shelf_h, 0)
        } else {
            (x, y, shelf_h)
        };
        if next_y + next_shelf.max(ch) > height_limit {
            continue;
        }
        (x, y, shelf_h) = (next_x, next_y, next_shelf);
        placed.push(Placed {
            id: *id,
            name: name.clone(),
            img,
            cell_x: x,
            cell_y: y,
        });
        x += cw;
        shelf_h = shelf_h.max(ch);
    }
    let atlas_h = (y + shelf_h).max(EMPTY_ATLAS_DIM);
    let mut rgba = vec![0u8; atlas_w as usize * atlas_h as usize * 4];

    let mut entries = Vec::with_capacity(placed.len());
    let mut named_entries = Vec::with_capacity(placed.len().saturating_sub(ALL_GUI_SPRITES.len()));
    for p in &placed {
        let img = p.img;
        let ix = p.cell_x + 1;
        let iy = p.cell_y + 1;
        // Inner blit.
        for row in 0..img.height {
            let src = (row * img.width * 4) as usize;
            let dst = ((iy + row) * atlas_w + ix) as usize * 4;
            rgba[dst..dst + img.width as usize * 4]
                .copy_from_slice(&img.rgba[src..src + img.width as usize * 4]);
        }
        // Extrude rows: copy the first/last inner row into the gutter.
        for row in [p.cell_y, iy + img.height] {
            let src_row = if row == p.cell_y {
                iy
            } else {
                iy + img.height - 1
            };
            let src = (src_row * atlas_w + ix) as usize * 4;
            let dst = (row * atlas_w + ix) as usize * 4;
            rgba.copy_within(src..src + img.width as usize * 4, dst);
        }
        // Extrude columns across the full cell height (fills corners).
        for row in p.cell_y..p.cell_y + img.height + 2 {
            let base = (row * atlas_w) as usize * 4;
            let left_dst = base + p.cell_x as usize * 4;
            let left_src = base + ix as usize * 4;
            rgba.copy_within(left_src..left_src + 4, left_dst);
            let right_src = base + (ix + img.width - 1) as usize * 4;
            let right_dst = base + (ix + img.width) as usize * 4;
            rgba.copy_within(right_src..right_src + 4, right_dst);
        }
        let aw = atlas_w as f32;
        let ah = atlas_h as f32;
        let entry = SpriteAtlasEntry {
            uv_min: [ix as f32 / aw, iy as f32 / ah],
            uv_max: [(ix + img.width) as f32 / aw, (iy + img.height) as f32 / ah],
            width: img.width,
            height: img.height,
            nine_slice_border: p.id.and_then(|id| assets.nine_slice_border(id)),
        };
        if let Some(id) = p.id {
            entries.push((id, entry));
        } else if let Some(name) = &p.name {
            named_entries.push((name.clone(), entry));
        }
    }

    VanillaGuiTextureAtlas {
        width: atlas_w,
        height: atlas_h,
        rgba,
        entries,
        named_entries,
    }
}

// ---------------------------------------------------------------------------
// Pixel-exact 9-slice tessellator
// ---------------------------------------------------------------------------

/// One textured UI quad: `pos` is `(x, y, w, h)` in logical UI px and
/// `uv` is `(u_min, v_min, u_max, v_max)` — the same quad shape
/// `tessellate_draw_list`/`UI_QUAD_WGSL` consume.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TexturedUiQuad {
    /// Destination `(x, y, w, h)`.
    pub pos: [f32; 4],
    /// Atlas UV `(u_min, v_min, u_max, v_max)`.
    pub uv: [f32; 4],
}

/// Tessellate `entry`'s sprite into `dest = (x, y, w, h)` as up to nine
/// quads — four fixed-pixel corners, four edges stretched on one axis,
/// and a center stretched on both — so vanilla button corners never
/// distort at any destination size.
///
/// When `w < left + right` or `h < top + bottom` the two borders of
/// that axis are scaled down uniformly (corners keep their full source
/// texel span), so the emitted quads still tile `dest` exactly with no
/// overlap. Degenerate (zero-area) slices are skipped; a sprite with no
/// border emits a single stretched quad. Return order is row-major:
/// top row, middle row, bottom row, left-to-right within each row.
pub fn tessellate_nine_slice(dest: [f32; 4], entry: &SpriteAtlasEntry) -> Vec<TexturedUiQuad> {
    let [x, y, w, h] = dest;
    // A caller-built entry can still carry a border wider than its own source
    // sprite; clamp before any slice boundary is derived so the middle
    // column/row UVs stay monotone (see `NineSliceBorder::clamped_to_source`).
    let Some(b) = entry
        .nine_slice_border
        .filter(|b| !b.is_zero())
        .map(|b| b.clamped_to_source(entry.width, entry.height))
    else {
        return vec![TexturedUiQuad {
            pos: [x, y, w, h],
            uv: [
                entry.uv_min[0],
                entry.uv_min[1],
                entry.uv_max[0],
                entry.uv_max[1],
            ],
        }];
    };

    let src_w = entry.width.max(1) as f32;
    let src_h = entry.height.max(1) as f32;
    let du = entry.uv_max[0] - entry.uv_min[0];
    let dv = entry.uv_max[1] - entry.uv_min[1];

    // Uniformly shrink each axis' borders when the destination cannot
    // fit them; each side keeps its whole source texel span.
    let scale_x = if b.left + b.right > 0 {
        (w / (b.left + b.right) as f32).min(1.0)
    } else {
        1.0
    };
    let scale_y = if b.top + b.bottom > 0 {
        (h / (b.top + b.bottom) as f32).min(1.0)
    } else {
        1.0
    };
    let dl = b.left as f32 * scale_x;
    let dr = b.right as f32 * scale_x;
    let dt = b.top as f32 * scale_y;
    let db = b.bottom as f32 * scale_y;

    // Destination column/row boundaries (always tile `dest` exactly).
    let px = [x, x + dl, x + w - dr, x + w];
    let py = [y, y + dt, y + h - db, y + h];
    // Source UV boundaries split at the *real* border texels.
    let pu = [
        entry.uv_min[0],
        entry.uv_min[0] + du * (b.left as f32 / src_w),
        entry.uv_max[0] - du * (b.right as f32 / src_w),
        entry.uv_max[0],
    ];
    let pv = [
        entry.uv_min[1],
        entry.uv_min[1] + dv * (b.top as f32 / src_h),
        entry.uv_max[1] - dv * (b.bottom as f32 / src_h),
        entry.uv_max[1],
    ];

    let mut out = Vec::with_capacity(9);
    for row in 0..3 {
        let (qy, qh) = (py[row], py[row + 1] - py[row]);
        if qh <= 0.0 {
            continue;
        }
        for col in 0..3 {
            let (qx, qw) = (px[col], px[col + 1] - px[col]);
            if qw <= 0.0 {
                continue;
            }
            out.push(TexturedUiQuad {
                pos: [qx, qy, qw, qh],
                uv: [pu[col], pv[row], pu[col + 1], pv[row + 1]],
            });
        }
    }
    out
}

/// One 2D GUI item enchantment-glint (foil) overlay quad for a slot rect.
///
/// Because `GLINT_TEXTURING(8.0f)` applies a 10° Z-roll after scaling and
/// before translating by `(-f, f1)`, the four quad corners carry distinct
/// transformed UVs in `[top-left, top-right, bottom-right, bottom-left]` order.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GuiItemFoilQuad {
    /// Destination slot rect `(x, y, w, h)` in logical UI pixels.
    pub pos: [f32; 4],
    /// Glint-matrix-transformed UVs for `[TL, TR, BR, BL]`.
    pub uv_corners: [[f32; 2]; 4],
    /// Fragment fade (`Options.glintStrength`, clamped to `[0, 1]`).
    pub fade: f32,
}

/// Build the 2D GUI enchantment-glint overlay quad for an item slot at `dest`
/// (`[x, y, w, h]`), driven by [`megu_client_mesh::glint`]'s
/// `GLINT_TEXTURING(8.0f)` matrix.
///
/// Returns `None` for degenerate/non-finite rects or when `glint_strength`
/// evaluates to `0.0`, keeping non-glinting or zero-strength draws zero-cost.
pub fn build_gui_item_foil_quad(
    dest: [f32; 4],
    elapsed_millis: u64,
    glint_speed: f32,
    glint_strength: f32,
) -> Option<GuiItemFoilQuad> {
    let [x, y, w, h] = dest;
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0
    {
        return None;
    }
    let fade = glint_fade(glint_strength_or_default(glint_strength), 1.0);
    if fade <= 0.0 {
        return None;
    }
    let scroll = glint_scroll(elapsed_millis, glint_speed_or_default(glint_speed));
    let scale = GlintVariant::Item.scale();
    let corners = [[0.0f32, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
    let uv_corners = std::array::from_fn(|i| glint_uv(corners[i], scroll, scale));
    Some(GuiItemFoilQuad {
        pos: dest,
        uv_corners,
        fade,
    })
}

// ---------------------------------------------------------------------------
// Title panorama camera helper
// ---------------------------------------------------------------------------

/// Gentle panorama yaw speed: one full revolution every 120 s — the
/// slow drift of the vanilla title backdrop.
const PANORAMA_YAW_DEG_PER_SEC: f64 = 3.0;
/// Subtle pitch nod: ±10° peak, ~12.6 s period.
const PANORAMA_PITCH_AMPLITUDE_DEG: f64 = 10.0;
/// Pitch wave angular rate (rad/s).
const PANORAMA_PITCH_RATE: f64 = 0.5;

/// Smooth title-panorama camera angles `(yaw_deg, pitch_deg)`: a slow
/// yaw spin wrapped to `[0, 360)` plus a bounded sinusoidal pitch nod.
/// Finite and bounded for arbitrary `elapsed_secs` — `NaN`/infinite or
/// negative input maps to the `t = 0` pose.
pub fn panorama_yaw_pitch(elapsed_secs: f32) -> (f32, f32) {
    if !elapsed_secs.is_finite() || elapsed_secs < 0.0 {
        return (0.0, 0.0);
    }
    let t = f64::from(elapsed_secs);
    let yaw = (t * PANORAMA_YAW_DEG_PER_SEC).rem_euclid(360.0) as f32;
    let pitch = ((t * PANORAMA_PITCH_RATE).sin() * PANORAMA_PITCH_AMPLITUDE_DEG) as f32;
    (yaw, pitch)
}

// ---------------------------------------------------------------------------
// Synthetic JAR fixtures (crate-wide)
// ---------------------------------------------------------------------------

#[cfg(test)]
pub(crate) mod test_fixtures {
    use super::*;

    /// Minimal stored-mode ZIP writer for synthetic JAR fixtures: local headers,
    /// central directory, EOCD — the layout `AssetLayer` indexes, with no
    /// compression so the fixture needs no deflate.
    pub(crate) fn fixture_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let local_offset = out.len() as u32;
        let crc = megu_core::hash::crc32_ieee(data);
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let central_offset = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&central_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// A synthetic 1.21.1 client JAR carrying every GUI sprite family the atlas has
/// to supply — every container panel, both code-cropped sheets, the pack/armor
/// placeholders — plus the four in-world backdrop tiles, built from the same
/// tables the loader reads.
///
/// One solid 256×256 PNG stands in for every sheet: vanilla draws each legacy
/// sheet (`container/*`, `recipe_book.png`, `advancements/window.png`) on that
/// canvas, and every crop the atlas takes is scaled from it.
pub(crate) fn fixture_gui_jar() -> Vec<u8> {
    let canvas = megu_ui::draw::encode_png_rgba(256, 256, &[90u8, 120, 150, 255].repeat(256 * 256));
    let wide = megu_ui::draw::encode_png_rgba(512, 256, &[90u8, 120, 150, 255].repeat(512 * 256));
    let mut names: Vec<(String, bool)> = Vec::new();
    for id in ALL_CONTAINER_TEXTURES {
        let path = id.path();
        names.push((format!("{GUI_TEX_PREFIX}{path}"), path.contains("villager")));
    }
    for crop in GUI_SHEET_CROPS {
        names.push((format!("{GUI_TEX_PREFIX}{}", crop.sheet), false));
    }
    for sprite in ALL_GUI_SPRITES {
        if sprite.is_backdrop_tile()
            || matches!(
                sprite,
                VanillaGuiSpriteId::MenuBackground | VanillaGuiSpriteId::MenuListBackground
            )
        {
            names.push((sprite.jar_entry().to_owned(), false));
        }
    }
    for key in [UNKNOWN_PACK_SPRITE_KEY, UNKNOWN_SERVER_SPRITE_KEY] {
        names.push((format!("assets/minecraft/textures/{key}.png"), false));
    }
    for sprite in EMPTY_ARMOR_SLOT_SPRITES {
        names.push((format!("assets/minecraft/textures/{sprite}.png"), false));
    }
    let entries: Vec<(&str, &[u8])> = names
        .iter()
        .map(|(name, is_wide)| {
            (
                name.as_str(),
                if *is_wide { wide.as_slice() } else { canvas.as_slice() },
            )
        })
        .collect();
    fixture_stored_zip(&entries)
}
}

#[cfg(test)]
mod tests {
    use super::test_fixtures::{fixture_gui_jar, fixture_stored_zip as stored_zip};
    use super::{
        GUI_TEX_PREFIX, VANILLA_WORKSTATION_SPRITES, VanillaGuiSpriteId, gui_texture_entry,
        gui_texture_full_path, gui_texture_key, load_vanilla_gui_from_jar_bytes,
    };

    /// A 9-slice entry with exact, independently chosen UV bounds.
    fn slice_entry(
        width: u32,
        height: u32,
        border: super::NineSliceBorder,
    ) -> super::SpriteAtlasEntry {
        super::SpriteAtlasEntry {
            uv_min: [0.0, 0.0],
            uv_max: [1.0, 1.0],
            width,
            height,
            nine_slice_border: Some(border),
        }
    }

    /// Every emitted quad must tile `dest` exactly and keep its source UV span
    /// monotone. A border wider than its own source sprite used to invert the
    /// middle column (`u1 > u2`), which mirrored and bled the stretched centre.
    fn assert_monotone_and_exact(dest: [f32; 4], quads: &[super::TexturedUiQuad]) {
        let mut covered = 0.0f32;
        for quad in quads {
            assert!(
                quad.pos[2] > 0.0 && quad.pos[3] > 0.0,
                "degenerate quad {quad:?}"
            );
            assert!(
                quad.uv[0] <= quad.uv[2] && quad.uv[1] <= quad.uv[3],
                "inverted source UV span {quad:?}"
            );
            assert!(
                quad.pos[0] >= dest[0] - 1.0e-4
                    && quad.pos[1] >= dest[1] - 1.0e-4
                    && quad.pos[0] + quad.pos[2] <= dest[0] + dest[2] + 1.0e-4
                    && quad.pos[1] + quad.pos[3] <= dest[1] + dest[3] + 1.0e-4,
                "quad escapes dest {dest:?}: {quad:?}"
            );
            covered += quad.pos[2] * quad.pos[3];
        }
        assert!(
            (covered - dest[2] * dest[3]).abs() <= 1.0e-3,
            "quads must tile dest exactly: covered {covered} vs {}",
            dest[2] * dest[3]
        );
    }

    #[test]
    fn nine_slice_border_clamps_to_the_source_sprite() {
        // The vanilla 3 px default against a pack's 4 px replacement: 3+3 > 4,
        // so each side scales to `3 * 4 / 6 = 2` and the pair still fits.
        let clamped = super::NineSliceBorder::uniform(3).clamped_to_source(4, 4);
        assert_eq!((clamped.left, clamped.right), (2, 2));
        assert_eq!((clamped.top, clamped.bottom), (2, 2));
        // A border that already fits is untouched.
        assert_eq!(
            super::NineSliceBorder::uniform(3).clamped_to_source(200, 20),
            super::NineSliceBorder::uniform(3)
        );
        // Asymmetric borders keep their ratio (4:8 across a 6 px source is 2:4)
        // and each axis stays inside its own total.
        let asymmetric = super::NineSliceBorder {
            left: 4,
            top: 1,
            right: 8,
            bottom: 5,
            logical_width: 0,
            logical_height: 0,
        };
        let shrunk = asymmetric.clamped_to_source(6, 3);
        assert_eq!((shrunk.left, shrunk.right), (2, 4));
        assert!(
            shrunk.top + shrunk.bottom <= 3,
            "vertical pair {} exceeds the 3 px source",
            shrunk.top + shrunk.bottom
        );
        // Zero total means zero sides on that axis, never a division by zero.
        let empty = super::NineSliceBorder::uniform(0).clamped_to_source(0, 0);
        assert_eq!((empty.left, empty.right), (0, 0));
    }

    #[test]
    fn nine_slice_vanilla_button_splits_into_nine_exact_quads() {
        // 200×20 vanilla button skin, 3 px corners, drawn at its native size.
        let entry = slice_entry(200, 20, super::NineSliceBorder::uniform(3));
        let quads = super::tessellate_nine_slice([10.0, 20.0, 200.0, 20.0], &entry);
        assert_eq!(quads.len(), 9);
        assert_monotone_and_exact([10.0, 20.0, 200.0, 20.0], &quads);
        // Corner quads keep the 3 px source span on both axes.
        assert_eq!(quads[0].pos, [10.0, 20.0, 3.0, 3.0]);
        assert_eq!(quads[1].pos, [13.0, 20.0, 194.0, 3.0]);
        // The centre row is the interior source span, not an inverted one.
        assert!((quads[4].uv[0] - 3.0 / 200.0).abs() < 1.0e-6);
        assert!((quads[4].uv[2] - 197.0 / 200.0).abs() < 1.0e-6);
    }

    #[test]
    fn nine_slice_survives_a_sprite_narrower_than_its_default_border() {
        // A pack replacing `widget/button.png` with 4×18 px and no `.mcmeta`:
        // the unclamped 3+3 border would emit `u1 = 0.75 > u2 = 0.25`.
        let raw = super::NineSliceBorder::uniform(3);
        let entry = slice_entry(4, 18, raw);
        for dest in [
            [0.0, 0.0, 40.0, 20.0],
            [0.0, 0.0, 3.0, 3.0],
            [5.0, 7.0, 200.0, 20.0],
        ] {
            assert_monotone_and_exact(dest, &super::tessellate_nine_slice(dest, &entry));
        }
        assert_eq!(
            raw.clamped_to_source(4, 18).left,
            2,
            "the loader stores the clamped border"
        );
    }

    #[test]
    fn nine_slice_squashes_borders_when_the_destination_is_too_small() {
        // 200 px wide source into a 4 px destination: the corners shrink
        // uniformly and the middle column collapses instead of overlapping.
        let entry = slice_entry(200, 20, super::NineSliceBorder::uniform(3));
        for dest in [
            [0.0, 0.0, 4.0, 4.0],
            [0.0, 0.0, 5.0, 20.0],
            [0.0, 0.0, 6.0, 6.0],
        ] {
            let quads = super::tessellate_nine_slice(dest, &entry);
            assert_monotone_and_exact(dest, &quads);
        }
    }

    /// Solid 2x2 RGBA PNG so loaded pixels are checkable byte for byte.
    fn solid_png(color: [u8; 4]) -> Vec<u8> {
        megu_ui::draw::encode_png_rgba(2, 2, &color.repeat(4))
    }

    /// The `gui` atlas document vanilla ships: a directory sprite source over
    /// `textures/gui/sprites`, which is what makes every GUI sprite data
    /// rather than a catalog entry.
    fn gui_atlas_document() -> Vec<u8> {
        br#"{"sources":[{"type":"directory","source":"gui","prefix":"sprites/"}]}"#.to_vec()
    }

    /// Discovery is the archive index, not a path list: a JAR whose GUI
    /// textures appear in neither `ALL_GUI_SPRITES` nor
    /// `VANILLA_WORKSTATION_SPRITES` still loads them, mod namespaces
    /// included. Any hand-maintained table would find nothing here.
    #[test]
    fn jar_index_discovery_outruns_the_published_catalogs() {
        let uncatalogued = [
            "assets/minecraft/textures/gui/sprites/custom/foo.png",
            "assets/minecraft/textures/gui/container/custom_panel.png",
            "assets/mymod/textures/gui/sprites/custom/bar.png",
        ];
        for path in uncatalogued {
            assert!(
                !super::ALL_GUI_SPRITES
                    .iter()
                    .any(|id| id.jar_entry() == path),
                "{path} must not be a typed catalog entry"
            );
            let full = path
                .split_once("/textures/gui/")
                .map(|(_, relative)| format!("{GUI_TEX_PREFIX}{relative}"))
                .expect("fixture path carries the gui root");
            assert!(
                !VANILLA_WORKSTATION_SPRITES
                    .iter()
                    .any(|known| format!("{GUI_TEX_PREFIX}{known}") == full),
                "{path} must not be a workstation catalog entry"
            );
        }

        let foo = solid_png([10, 20, 30, 255]);
        let panel = solid_png([40, 50, 60, 255]);
        let bar = solid_png([70, 80, 90, 255]);
        let atlas = gui_atlas_document();
        let jar = stored_zip(&[
            ("assets/minecraft/atlases/gui.json", atlas.as_slice()),
            (uncatalogued[0], foo.as_slice()),
            (uncatalogued[1], panel.as_slice()),
            (uncatalogued[2], bar.as_slice()),
        ]);

        let assets = load_vanilla_gui_from_jar_bytes(&jar, &[]);
        assert_eq!(
            assets.named_textures.len(),
            3,
            "every assets/<ns>/textures/gui/** PNG is discovered"
        );
        assert!(
            assets.sprites.is_empty(),
            "no typed catalog id is present in this jar"
        );
        assert!(!assets.has_widget_skin());
        // The jar carries GUI textures but no typed catalog sprite, so every
        // widget/HUD lookup stays procedural — the fallback-diagnostics note
        // is the expected sole entry.
        assert_eq!(
            assets.notes.len(),
            1,
            "only the procedural-placeholder note is expected: {:?}",
            assets.notes
        );
        assert!(
            assets.notes[0].contains("procedural placeholder"),
            "notes: {:?}",
            assets.notes
        );
        for (key, color) in [
            ("sprites/custom/foo.png", [10, 20, 30, 255]),
            ("container/custom_panel.png", [40, 50, 60, 255]),
            ("mymod:sprites/custom/bar.png", [70, 80, 90, 255]),
        ] {
            let image = assets
                .named_texture(key)
                .unwrap_or_else(|| panic!("{key} must be discovered"));
            assert_eq!((image.width, image.height), (2, 2), "{key} dimensions");
            let first = [image.rgba[0], image.rgba[1], image.rgba[2], image.rgba[3]];
            assert_eq!(first, color, "{key} pixels");
        }
    }

    /// An unreadable client JAR is observable, never a silent blank success:
    /// the failure is named in `notes`, nothing is invented in `sprites`, and
    /// the clean-room pixel art stays separately keyed.
    #[test]
    fn unreadable_jar_is_reported_instead_of_invented() {
        let assets = load_vanilla_gui_from_jar_bytes(&b""[..], &[]);
        assert!(assets.sprites.is_empty(), "no sprite may be synthesized");
        assert!(assets.named_textures.is_empty());
        assert!(assets.source_jar.is_none());
        assert!(!assets.has_widget_skin());
        assert!(
            assets.notes.iter().any(|note| note.contains("client.jar")),
            "the unreadable base layer must be reported: {:?}",
            assets.notes
        );
        assert!(
            assets
                .sprite_or_fallback(VanillaGuiSpriteId::Button)
                .is_some(),
            "typed pixel-art fallbacks stay available and separate"
        );
    }

    #[test]
    fn gui_texture_scan_accepts_any_resource_namespace() {
        // Vanilla's default namespace keeps working.
        assert!(VanillaGuiSpriteId::is_catalog_entry(
            "assets/minecraft/textures/gui/container/furnace.png"
        ));
        // A mod namespace under the same `textures/gui/` layout is accepted
        // (both the workstation layout and the `sprites/` HUD layout).
        assert!(VanillaGuiSpriteId::is_catalog_entry(
            "assets/mymod/textures/gui/container/crate.png"
        ));
        assert!(VanillaGuiSpriteId::is_catalog_entry(
            "assets/mymod/textures/gui/sprites/hud/sync.png.mcmeta"
        ));
        // Rejections stay: wrong root, traversal, non-image extensions and
        // malformed namespaces.
        assert!(!VanillaGuiSpriteId::is_catalog_entry(
            "assets/mymod/textures/block/stone.png"
        ));
        assert!(!VanillaGuiSpriteId::is_catalog_entry(
            "assets/mymod/textures/gui/container/../crate.png"
        ));
        assert!(!VanillaGuiSpriteId::is_catalog_entry(
            "assets/mymod/textures/gui/container/crate.json"
        ));
        assert!(!VanillaGuiSpriteId::is_catalog_entry(
            "assets/MyMod/textures/gui/container/crate.png"
        ));
    }

    #[test]
    fn gui_texture_keys_keep_vanilla_shape_and_round_trip() {
        assert_eq!(
            gui_texture_entry("assets/minecraft/textures/gui/sprites/hud/heart/full.png"),
            Some(("minecraft", "sprites/hud/heart/full.png"))
        );
        assert_eq!(
            gui_texture_entry("assets/mymod/textures/gui/container/crate.png"),
            Some(("mymod", "container/crate.png"))
        );
        // Vanilla keys stay bare (legacy lookup); mod keys are namespaced.
        assert_eq!(
            gui_texture_key("minecraft", "sprites/hud/heart/full.png"),
            "sprites/hud/heart/full.png"
        );
        assert_eq!(
            gui_texture_key("mymod", "container/crate.png"),
            "mymod:container/crate.png"
        );
        // Atlas packing can recover the source archive path for both forms.
        assert_eq!(
            gui_texture_full_path("sprites/hud/heart/full.png"),
            format!("{GUI_TEX_PREFIX}sprites/hud/heart/full.png")
        );
        assert_eq!(
            gui_texture_full_path("mymod:container/crate.png"),
            "assets/mymod/textures/gui/container/crate.png"
        );
    }

    #[test]
    fn jar_loads_enchanted_glint_item_with_pack_override_and_applies_gui_foil() {
        let base_glint = solid_png([80, 40, 120, 255]);
        let pack_glint = solid_png([200, 100, 240, 255]);
        let jar = stored_zip(&[(super::ENCHANTED_GLINT_ITEM_JAR_ENTRY, base_glint.as_slice())]);
        let pack = stored_zip(&[(super::ENCHANTED_GLINT_ITEM_JAR_ENTRY, pack_glint.as_slice())]);

        let assets = load_vanilla_gui_from_jar_bytes(&jar, &[pack.as_slice()]);
        assert!(
            assets.named_textures.is_empty(),
            "misc/enchanted_glint_item.png must stay separate from textures/gui/"
        );
        let loaded = assets
            .item_glint_sprite()
            .expect("item glint sheet must decode");
        assert_eq!((loaded.width, loaded.height), (2, 2));
        assert_eq!(
            &loaded.rgba[0..4],
            &[200, 100, 240, 255],
            "higher-priority resource pack must override client.jar glint"
        );

        let icon_rgba = [32u8, 32, 32, 255, 0, 0, 0, 0];
        let icon = super::SpriteRgba::new(2, 1, &icon_rgba);
        let params = super::ItemFoilParams::new(1_000);
        assert_eq!(
            assets.render_gui_item_icon_with_foil(&icon, false, params),
            icon_rgba,
            "non-enchanted icon must bypass foil"
        );
        let foiled = assets.render_gui_item_icon_with_foil(&icon, true, params);
        assert!(foiled[2] > icon_rgba[2], "enchanted icon must receive glint lift");
        assert_eq!(&foiled[4..8], &[0, 0, 0, 0], "transparent pixel stays masked");
    }

    #[test]
    fn gui_item_foil_quad_tracks_vanilla_item_glint_matrix() {
        assert!(super::build_gui_item_foil_quad([0.0, 0.0, 0.0, 16.0], 0, 0.5, 0.75).is_none());
        assert!(super::build_gui_item_foil_quad([0.0, 0.0, 16.0, 16.0], 0, 0.5, 0.0).is_none());

        let q0 = super::build_gui_item_foil_quad([10.0, 20.0, 16.0, 16.0], 0, 0.5, 0.75)
            .expect("valid slot quad");
        let q1 = super::build_gui_item_foil_quad([10.0, 20.0, 16.0, 16.0], 2_000, 0.5, 0.75)
            .expect("scrolled slot quad");
        assert_eq!(q0.pos, [10.0, 20.0, 16.0, 16.0]);
        assert!((q0.fade - 0.75).abs() < 1.0e-6);
        // At t = 0, top-left UV (0, 0) stays at (0, 0) and top-right (1, 0) rolls by 10° at scale 8.0.
        assert!((q0.uv_corners[0][0]).abs() < 1.0e-6);
        assert!((q0.uv_corners[0][1]).abs() < 1.0e-6);
        assert!(q0.uv_corners[1][0] > 7.8 && q0.uv_corners[1][1] > 1.3);
        // U scrolls negatively and V scrolls positively with elapsed_millis.
        assert!(q1.uv_corners[0][0] < q0.uv_corners[0][0]);
        assert!(q1.uv_corners[0][1] > q0.uv_corners[0][1]);
    }

    /// The in-world backdrop family is bound by the vanilla ids the screens ask
    /// for (`Screen.INWORLD_*`), not through a contract `SpriteId` it has no
    /// variant for.
    #[test]
    fn inworld_backdrops_bind_under_their_vanilla_ids() {
        let assets = load_vanilla_gui_from_jar_bytes(&fixture_gui_jar(), &[]);
        let atlas = assets.build_full_atlas().to_gui_sprite_atlas();
        for key in [
            "inworld_menu_background",
            "inworld_menu_list_background",
            "inworld_header_separator",
            "inworld_footer_separator",
        ] {
            let entry = atlas
                .named_sprite(key)
                .unwrap_or_else(|| panic!("{key} must be bound"));
            assert!(entry.width > 0 && entry.height > 0, "{key}: {entry:?}");
            assert!(
                atlas.has_named_sprite(key),
                "{key} must be reachable by name"
            );
        }
        // The title-screen family keeps its contract-sprite bindings.
        assert!(atlas.has(megu_core::ui_contract::SpriteId::MenuBackground));
        assert!(atlas.has(megu_core::ui_contract::SpriteId::MenuListBackground));
    }
}
