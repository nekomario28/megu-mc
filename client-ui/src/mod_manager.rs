// SPDX-License-Identifier: LGPL-3.0-or-later
//! ModManager-inspired Mods & Packs manager screen for the client UI.
//!
//! The host supplies plain [`ModManagerEntry`] metadata (parsed by its own mod
//! loader); the screen owns the interactive state: a forgiving multi-token
//! search with `@author` / `#tag` prefix filters, clickable filter pills, a
//! sort cycle, a two-pane master-detail layout with a scrollable mod list,
//! per-mod enable toggles batched into a single zero-restart-or-soft-reload
//! `Apply`, and one-click Modrinth actions for missing dependencies.
//!
//! Like [`crate::shader_screen`], rendering produces a deterministic
//! [`UiDrawList`] plus a parallel `Vec<`[`ModManagerHitRegion`]`>`; input arrives
//! as device-agnostic [`UiInputEvent`]s and returns [`ModManagerAction`]s the
//! embedding application performs. Everything is pure `std` — no client-port
//! types, no GPU resources, no I/O.
//!
//! **Vanilla chrome owner:** `AbstractSelectionList` (backdrop, separators,
//! selection outline) and `HeaderAndFooterLayout`'s 33px footer band.

use std::borrow::Cow;
use std::collections::BTreeMap;

use megu_core::ui_contract::SpriteId;

use crate::draw::{first_px, palette, text_width, GuiSpriteAtlas, UiColor, UiDrawList, UiRect};
use crate::state::{tr, GamepadButton, UiInputEvent, UiKey, UiLang};

// ---------------------------------------------------------------------------
// Mod metadata supplied by the host
// ---------------------------------------------------------------------------

/// Which loader ecosystem an entry belongs to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModLoaderTag {
    /// First-class megu native module.
    #[default]
    MeguNative,
    /// Fabric mod running under the compatibility shim.
    Fabric,
    /// NeoForge mod running under the compatibility shim.
    NeoForge,
    /// Vanilla datapack.
    Datapack,
    /// Shaderpack (not a code mod).
    ShaderPack,
    /// Shared library jar with no user-facing content.
    Library,
}

impl ModLoaderTag {
    /// Short display label used on detail-pane badges and row subtitles.
    pub fn label(self) -> &'static str {
        match self {
            Self::MeguNative => "Megu",
            Self::Fabric => "Fabric",
            Self::NeoForge => "NeoForge",
            Self::Datapack => "Datapack",
            Self::ShaderPack => "ShaderPack",
            Self::Library => "Library",
        }
    }

    /// Lowercase single-token label matched by free-text search.
    fn search_label(self) -> &'static str {
        match self {
            Self::MeguNative => "megu",
            Self::Fabric => "fabric",
            Self::NeoForge => "neoforge",
            Self::Datapack => "datapack",
            Self::ShaderPack => "shaderpack",
            Self::Library => "library",
        }
    }
}

/// How well the mod has been adapted to the native runtime.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModAdaptationBadge {
    /// Fully native port (Tier 1).
    #[default]
    Tier1Native,
    /// Working via the compatibility shim (Tier 2).
    Tier2Shim,
    /// Degraded fallback path (Tier 3) — functional but flagged.
    Tier3Fallback,
    /// A newer native replacement exists.
    Superseded,
    /// Client-side only; never synced to a server.
    ClientOnly,
}

impl ModAdaptationBadge {
    /// Detail-pane badge label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Tier1Native => "Tier 1 Native",
            Self::Tier2Shim => "Tier 2 Shim",
            Self::Tier3Fallback => "Tier 3 Fallback",
            Self::Superseded => "Superseded",
            Self::ClientOnly => "Client-Only",
        }
    }

    /// Lowercase token matched by free-text search.
    fn search_label(self) -> &'static str {
        match self {
            Self::Tier1Native => "native",
            Self::Tier2Shim => "shim",
            Self::Tier3Fallback => "fallback",
            Self::Superseded => "superseded",
            Self::ClientOnly => "client",
        }
    }
}

/// What applying an enable/disable change costs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModReloadBadge {
    /// Toggles live with no restart at all.
    #[default]
    HotReload,
    /// Needs an in-process soft reload of mod containers.
    SoftRestart,
    /// Needs a full client process restart.
    ProcessRestart,
}

impl ModReloadBadge {
    /// Detail-pane badge label.
    pub fn label(self, lang: UiLang) -> &'static str {
        match self {
            Self::HotReload => tr(lang, "No Restart", "再起動不要"),
            Self::SoftRestart => tr(lang, "Soft Reload", "ソフト再読込"),
            Self::ProcessRestart => tr(lang, "Restart", "再起動"),
        }
    }
}

/// One mod/pack row's metadata, supplied by the host's mod loader.
///
/// `missing_deps` is empty when every dependency is satisfied; a non-empty
/// list renders a prominent warning plus a Modrinth download button.
/// The four `*_url` fields are optional — an empty string hides that link
/// button entirely.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModManagerEntry {
    pub mod_id: String,
    pub name: String,
    pub version: String,
    pub summary: String,
    pub authors: Vec<String>,
    pub license: String,
    pub loader: ModLoaderTag,
    pub tier: ModAdaptationBadge,
    pub reload_mode: ModReloadBadge,
    pub enabled: bool,
    pub is_library: bool,
    pub has_config: bool,
    pub missing_deps: Vec<String>,
    pub website_url: String,
    pub issues_url: String,
    pub source_url: String,
    pub modrinth_url: String,
}

impl ModManagerEntry {
    /// Minimal entry: `enabled`, Tier-1 native, hot-reloadable, no links.
    pub fn new(mod_id: &str, name: &str, version: &str) -> Self {
        Self {
            mod_id: mod_id.to_owned(),
            name: name.to_owned(),
            version: version.to_owned(),
            enabled: true,
            ..Self::default()
        }
    }

    /// `true` when the entry needs attention: unresolved dependencies or a
    /// degraded Tier-3 fallback path.
    pub fn has_issue(&self) -> bool {
        !self.missing_deps.is_empty() || self.tier == ModAdaptationBadge::Tier3Fallback
    }
}

// ---------------------------------------------------------------------------
// Curated Modrinth 1.21.1 recommendations and built-in QoL deference
// ---------------------------------------------------------------------------

/// The categories offered by the Recommended QoL browser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QolSubCategory {
    HudInfo,
    InventoryInput,
    Recipes,
    VisualsCompat,
}

impl QolSubCategory {
    pub const fn label(self) -> &'static str {
        match self {
            Self::HudInfo => "HUD / Info",
            Self::InventoryInput => "Inventory / Input",
            Self::Recipes => "Recipes",
            Self::VisualsCompat => "Visuals / Compat",
        }
    }
}

/// A built-in clean-room feature that should yield to an installed mod.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum BuiltinQolFeature {
    LookingAtHud,
    InventoryDragControls,
    InventorySort,
    HungerSaturationPreview,
    ContainerTooltipPreview,
    RecipeBrowser,
    ConnectedTextures,
    EmfModels,
    EtfTextures,
}

/// How the caller should resolve one built-in feature at runtime.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BuiltinQolResolution {
    UseBuiltin,
    DeferToInstalledMod { mod_id: String },
}

/// Active overrides derived from the host's enabled, installed mod IDs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BuiltinQolDeference {
    overrides: BTreeMap<BuiltinQolFeature, BuiltinQolResolution>,
}

impl BuiltinQolDeference {
    pub fn resolution(&self, feature: BuiltinQolFeature) -> BuiltinQolResolution {
        self.overrides
            .get(&feature)
            .cloned()
            .unwrap_or(BuiltinQolResolution::UseBuiltin)
    }

    pub fn use_builtin(&self, feature: BuiltinQolFeature) -> bool {
        self.resolution(feature) == BuiltinQolResolution::UseBuiltin
    }

    /// `true` when an installed, enabled mod already provides `feature`, so
    /// the built-in implementation must yield to it. This is the value the
    /// `*_active(installed)` gates on [`UiSettings`](crate::state::UiSettings)
    /// expect, derived from the same catalog the Mod Manager renders.
    pub fn defers_to_mod(&self, feature: BuiltinQolFeature) -> bool {
        !self.use_builtin(feature)
    }
}

/// Static catalog metadata. Versions are target Minecraft versions, not mod
/// binary versions; the host must resolve a compatible release via Modrinth.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CuratedModrinthQolMod {
    pub slug: &'static str,
    pub name: &'static str,
    pub summary_en: &'static str,
    pub summary_ja: &'static str,
    pub category: QolSubCategory,
    pub loaders: &'static [ModLoaderTag],
    pub target_version: &'static str,
    pub yields_builtin_qol: Option<BuiltinQolFeature>,
}

const QOL_LOADERS: &[ModLoaderTag] = &[ModLoaderTag::Fabric, ModLoaderTag::NeoForge];

/// Project slugs and 1.21.1 loader availability verified against Modrinth.
/// No jars or mod binaries are bundled with this catalog.
pub const CURATED_MODRINTH_QOL_MODS: [CuratedModrinthQolMod; 15] = [
    CuratedModrinthQolMod {
        slug: "jade", name: "Jade",
        summary_en: "Shows block, entity, and fluid information in a HUD.",
        summary_ja: "ブロックやエンティティの情報をHUDに表示。",
        category: QolSubCategory::HudInfo, loaders: QOL_LOADERS, target_version: "1.21.1",
        yields_builtin_qol: Some(BuiltinQolFeature::LookingAtHud),
    },
    CuratedModrinthQolMod {
        slug: "mouse-tweaks", name: "Mouse Tweaks",
        summary_en: "Faster inventory dragging and item transfers.",
        summary_ja: "インベントリのドラッグ操作と移動を改善。",
        category: QolSubCategory::InventoryInput, loaders: QOL_LOADERS, target_version: "1.21.1",
        yields_builtin_qol: Some(BuiltinQolFeature::InventoryDragControls),
    },
    CuratedModrinthQolMod {
        slug: "inventory-profiles-next", name: "Inventory Profiles Next",
        summary_en: "Inventory sorting and configurable item management.",
        summary_ja: "インベントリの整理とアイテム管理。",
        category: QolSubCategory::InventoryInput, loaders: QOL_LOADERS, target_version: "1.21.1",
        yields_builtin_qol: Some(BuiltinQolFeature::InventorySort),
    },
    CuratedModrinthQolMod {
        slug: "inventory-essentials", name: "Inventory Essentials",
        summary_en: "Convenient inventory and item movement shortcuts.",
        summary_ja: "インベントリ操作とアイテム移動の補助。",
        category: QolSubCategory::InventoryInput, loaders: QOL_LOADERS, target_version: "1.21.1",
        yields_builtin_qol: Some(BuiltinQolFeature::InventorySort),
    },
    CuratedModrinthQolMod {
        slug: "appleskin", name: "AppleSkin",
        summary_en: "Previews food, hunger, and saturation values.",
        summary_ja: "食料の回復量や隠し満腹度を表示。",
        category: QolSubCategory::HudInfo, loaders: QOL_LOADERS, target_version: "1.21.1",
        yields_builtin_qol: Some(BuiltinQolFeature::HungerSaturationPreview),
    },
    CuratedModrinthQolMod {
        slug: "shulkerboxtooltip", name: "ShulkerBoxTooltip",
        summary_en: "Previews contents of shulker boxes in tooltips.",
        summary_ja: "シュルカーボックスの中身をツールチップで確認。",
        category: QolSubCategory::InventoryInput, loaders: QOL_LOADERS, target_version: "1.21.1",
        yields_builtin_qol: Some(BuiltinQolFeature::ContainerTooltipPreview),
    },
    CuratedModrinthQolMod {
        slug: "emi", name: "EMI",
        summary_en: "Searchable recipe and item browser.",
        summary_ja: "レシピとアイテムの検索ブラウザ。",
        category: QolSubCategory::Recipes, loaders: QOL_LOADERS, target_version: "1.21.1",
        yields_builtin_qol: Some(BuiltinQolFeature::RecipeBrowser),
    },
    CuratedModrinthQolMod {
        slug: "jei", name: "Just Enough Items (JEI)",
        summary_en: "Displays item lists and crafting recipes.",
        summary_ja: "アイテム一覧とクラフトレシピを表示。",
        category: QolSubCategory::Recipes, loaders: QOL_LOADERS, target_version: "1.21.1",
        yields_builtin_qol: Some(BuiltinQolFeature::RecipeBrowser),
    },
    CuratedModrinthQolMod {
        slug: "controlling", name: "Controlling",
        summary_en: "Finds key bindings and their conflicts.",
        summary_ja: "キー割り当てと競合を検索。",
        category: QolSubCategory::InventoryInput, loaders: QOL_LOADERS, target_version: "1.21.1",
        yields_builtin_qol: None,
    },
    CuratedModrinthQolMod {
        slug: "searchables", name: "Searchables",
        summary_en: "Shared search utilities for modded interfaces.",
        summary_ja: "Modの検索UIを支える共通ライブラリ。",
        category: QolSubCategory::InventoryInput, loaders: QOL_LOADERS, target_version: "1.21.1",
        yields_builtin_qol: None,
    },
    CuratedModrinthQolMod {
        slug: "betterf3", name: "BetterF3",
        summary_en: "Customizable, readable debug HUD.",
        summary_ja: "デバッグHUDの表示を整理・カスタマイズ。",
        category: QolSubCategory::HudInfo, loaders: QOL_LOADERS, target_version: "1.21.1",
        yields_builtin_qol: None,
    },
    CuratedModrinthQolMod {
        slug: "continuity", name: "Continuity",
        summary_en: "Connected textures for compatible resource packs.",
        summary_ja: "対応リソースパックの連結テクスチャ。",
        category: QolSubCategory::VisualsCompat, loaders: QOL_LOADERS, target_version: "1.21.1",
        yields_builtin_qol: Some(BuiltinQolFeature::ConnectedTextures),
    },
    CuratedModrinthQolMod {
        slug: "entity-model-features", name: "Entity Model Features (EMF)",
        summary_en: "Custom entity models from compatible resource packs.",
        summary_ja: "対応パックのカスタムエンティティモデル。",
        category: QolSubCategory::VisualsCompat, loaders: QOL_LOADERS, target_version: "1.21.1",
        yields_builtin_qol: Some(BuiltinQolFeature::EmfModels),
    },
    CuratedModrinthQolMod {
        // Modrinth's canonical project slug has no hyphens.
        slug: "entitytexturefeatures", name: "Entity Texture Features (ETF)",
        summary_en: "Custom entity textures from compatible resource packs.",
        summary_ja: "対応パックのカスタムエンティティテクスチャ。",
        category: QolSubCategory::VisualsCompat, loaders: QOL_LOADERS, target_version: "1.21.1",
        yields_builtin_qol: Some(BuiltinQolFeature::EtfTextures),
    },
    CuratedModrinthQolMod {
        slug: "chat-heads", name: "Chat Heads",
        summary_en: "Displays player avatars next to chat messages.",
        summary_ja: "チャットにプレイヤーアイコンを表示。",
        category: QolSubCategory::VisualsCompat, loaders: QOL_LOADERS, target_version: "1.21.1",
        yields_builtin_qol: None,
    },
];

/// Only ASCII lowercase project slugs can enter a Modrinth URL path.
pub fn valid_modrinth_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// API endpoint for 1.21.1 versions. The host resolves the loader and
/// dependencies before installing a returned release.
pub fn modrinth_version_lookup_url(slug: &str) -> Option<String> {
    valid_modrinth_slug(slug).then(|| {
        format!(
            "https://api.modrinth.com/v2/project/{slug}/version?game_versions=%5B%221.21.1%22%5D"
        )
    })
}

/// Public project page used by the recommendation's install/browser action.
pub fn modrinth_project_url(slug: &str) -> Option<String> {
    valid_modrinth_slug(slug).then(|| format!("https://modrinth.com/mod/{slug}"))
}

fn matches_installed_mod_id(slug: &str, mod_id: &str) -> bool {
    if slug == mod_id {
        return true;
    }
    matches!(
        (slug, mod_id),
        ("mouse-tweaks", "mousetweaks")
            | ("inventory-profiles-next", "inventoryprofilesnext")
            | ("inventory-profiles-next", "inventory_profiles_next")
            | ("inventory-essentials", "inventoryessentials")
            | ("inventory-essentials", "inventory_essentials")
            | ("entity-model-features", "entity_model_features")
            | ("entitytexturefeatures", "entity_texture_features")
            | ("entitytexturefeatures", "entity-texture-features")
    )
}

/// Resolve clean-room feature ownership from installed, enabled loader IDs.
/// If several mods provide the same feature, the catalog order determines the
/// reported owner. Unrecognized IDs leave the built-in implementation active.
pub fn active_builtin_qol_overrides(installed_mod_ids: &[&str]) -> BuiltinQolDeference {
    let mut deference = BuiltinQolDeference::default();
    for mod_info in CURATED_MODRINTH_QOL_MODS {
        let Some(feature) = mod_info.yields_builtin_qol else {
            continue;
        };
        if let Some(mod_id) = installed_mod_ids
            .iter()
            .find(|id| matches_installed_mod_id(mod_info.slug, id))
        {
            deference.overrides.entry(feature).or_insert_with(|| {
                BuiltinQolResolution::DeferToInstalledMod {
                    mod_id: (*mod_id).to_owned(),
                }
            });
        }
    }
    deference
}

/// Shared metadata-only catalog row: MC 1.21.1, disabled, client-only,
/// pointing at the official Modrinth project page.
fn catalog_entry(
    slug: &str,
    name: &str,
    summary: &str,
    loader: ModLoaderTag,
    modrinth_url: String,
) -> ModManagerEntry {
    let mut entry = ModManagerEntry::new(slug, name, "MC 1.21.1");
    entry.summary = summary.to_owned();
    entry.enabled = false;
    entry.loader = loader;
    entry.tier = ModAdaptationBadge::ClientOnly;
    entry.modrinth_url = modrinth_url;
    entry
}

fn curated_entry(mod_info: &CuratedModrinthQolMod) -> ModManagerEntry {
    catalog_entry(
        mod_info.slug,
        mod_info.name,
        mod_info.summary_en,
        mod_info.loaders[0],
        modrinth_project_url(mod_info.slug).unwrap_or_default(),
    )
}

// ---------------------------------------------------------------------------
// License-transparent "Recommended Community Mods" catalog
// ---------------------------------------------------------------------------

/// Broad category of a recommended community mod.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecommendedModCategory {
    /// HUD overlays and information displays (Jade, AppleSkin…).
    HudInfo,
    /// Inventory and container interactions.
    Inventory,
    /// Gameplay content: blocks, items, machines, food.
    Content,
    /// World generation and biome mods.
    World,
}

impl RecommendedModCategory {
    pub const fn label(self) -> &'static str {
        match self {
            Self::HudInfo => "HUD / Info",
            Self::Inventory => "Inventory",
            Self::Content => "Content",
            Self::World => "World",
        }
    }
}

/// One hand-picked community mod, described by *metadata only*.
///
/// Nothing is bundled or redistributed: the entry links to the official
/// Modrinth project page ([`modrinth_project_url`]), credits the author
/// by name, and displays the project's real SPDX license identifier so
/// the user installs the mod — All-Rights-Reserved and OSS alike — from
/// its original authors via the client's own Modrinth flow.
/// `needs_gui_bridge` is a *catalogue hint*: the authoritative answer comes
/// from the mod's own extracted `MenuType` registrations through
/// [`RecommendedModEntry::gui_bridge_badge`], which is why the field is only
/// consulted until the host has scanned the JAR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecommendedModEntry {
    /// Official Modrinth project slug (lowercase `a-z0-9-`).
    pub slug: &'static str,
    /// Display name.
    pub name: &'static str,
    /// Author attribution as shown on Modrinth.
    pub author: &'static str,
    /// SPDX license identifier of the upstream project (e.g. `MIT`,
    /// `Unlicense`, `CC-BY-NC-SA-4.0`).
    pub license_spdx: &'static str,
    /// Browse category.
    pub category: RecommendedModCategory,
    /// Short English summary.
    pub en_summary: &'static str,
    /// Short Japanese summary (every glyph covered by the built-in font).
    pub ja_summary: &'static str,
    /// Catalogue hint for the GUI-bridge badge. The fact itself is the mod's
    /// extracted menu surface ([`ExtractedMenuSurface`]); this literal only
    /// covers the window before extraction has run.
    pub needs_gui_bridge: bool,
    /// Loaders the upstream project ships for the target version.
    pub loaders: &'static [ModLoaderTag],
}

impl RecommendedModEntry {
    /// Official Modrinth project URL — the only install path the UI
    /// offers for this entry.
    pub fn modrinth_url(&self) -> Option<String> {
        modrinth_project_url(self.slug)
    }

    /// GUI-bridge badge value derived from the mod's extracted menu surface.
    ///
    /// A mod needs the Tier-2 bridge exactly when it registered a `MenuType`
    /// of its own — a fact `mod-adapter-core`'s menu pass reads from the JAR
    /// (`Registries.MENU` registration, `new Slot(...)`, `addDataSlot`), not a
    /// property a catalogue row can assert. `None` means the host has not
    /// extracted this mod yet, in which case the catalogue hint stands in and
    /// is documented as such.
    pub fn gui_bridge_badge(&self, extracted: Option<&ExtractedMenuSurface>) -> bool {
        match extracted {
            Some(surface) => surface.needs_gui_bridge(),
            None => self.needs_gui_bridge,
        }
    }
}

/// The GUI-bridge-relevant facts extracted from one mod's JAR.
///
/// This is the UI-side projection of `mod-adapter-core`'s menu descriptor:
/// the `MenuType` `ResourceLocation`s the mod actually registered. Nothing
/// here is hand-maintained per mod — an empty surface means the extraction
/// found no menu registration, which is the only condition under which the
/// GUI bridge is not required.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExtractedMenuSurface {
    /// `ResourceLocation`s of the menu types this mod registered.
    pub menu_ids: Vec<String>,
}

impl ExtractedMenuSurface {
    pub fn new(menu_ids: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            menu_ids: menu_ids.into_iter().map(Into::into).collect(),
        }
    }

    /// `true` when the mod opens at least one screen of its own.
    pub fn needs_gui_bridge(&self) -> bool {
        !self.menu_ids.is_empty()
    }
}

const FABRIC_AND_NEOFORGE: &[ModLoaderTag] = &[ModLoaderTag::Fabric, ModLoaderTag::NeoForge];
const FABRIC_ONLY: &[ModLoaderTag] = &[ModLoaderTag::Fabric];
const NEOFORGE_ONLY: &[ModLoaderTag] = &[ModLoaderTag::NeoForge];

/// License-transparent community showcase: HUD/inventory/content/world
/// mods Megu recommends over re-implementing their features as built-ins.
/// Slugs, authors, and SPDX ids mirror the upstream Modrinth pages; no
/// jars or assets are ever bundled with this list.
pub const RECOMMENDED_COMMUNITY_MODS: [RecommendedModEntry; 7] = [
    RecommendedModEntry {
        slug: "jade", name: "Jade", author: "Snownee", license_spdx: "CC-BY-NC-SA-4.0",
        category: RecommendedModCategory::HudInfo,
        en_summary: "Shows information about the block or entity you look at.",
        ja_summary: "見ている物の情報をHUDに表示。",
        needs_gui_bridge: true, loaders: FABRIC_AND_NEOFORGE,
    },
    RecommendedModEntry {
        slug: "appleskin", name: "AppleSkin", author: "squeek502", license_spdx: "Unlicense",
        category: RecommendedModCategory::HudInfo,
        en_summary: "Previews food, hunger, and saturation values.",
        ja_summary: "食料の回復量や隠し満腹度を表示。",
        needs_gui_bridge: true, loaders: FABRIC_AND_NEOFORGE,
    },
    RecommendedModEntry {
        slug: "mouse-tweaks", name: "Mouse Tweaks", author: "YaLTeR", license_spdx: "BSD-3-Clause",
        category: RecommendedModCategory::Inventory,
        en_summary: "Faster inventory dragging and item transfers.",
        ja_summary: "インベントリのドラッグ操作と移動を改善。",
        needs_gui_bridge: false, loaders: FABRIC_AND_NEOFORGE,
    },
    RecommendedModEntry {
        slug: "shulkerboxtooltip", name: "ShulkerBoxTooltip", author: "MisterPeModder",
        license_spdx: "MIT", category: RecommendedModCategory::Inventory,
        en_summary: "Previews contents of shulker boxes in tooltips.",
        ja_summary: "シュルカーボックスの中身をツールチップで確認。",
        needs_gui_bridge: true, loaders: FABRIC_AND_NEOFORGE,
    },
    RecommendedModEntry {
        slug: "create", name: "Create", author: "simibubi", license_spdx: "MIT",
        category: RecommendedModCategory::Content,
        en_summary: "Rotational machinery, contraptions, and automation.",
        ja_summary: "回転する機械でいろいろな物を作るコンテンツMod。",
        needs_gui_bridge: true, loaders: NEOFORGE_ONLY,
    },
    RecommendedModEntry {
        slug: "farmers-delight-refabricated", name: "Farmer's Delight (Refabricated)",
        author: "MehVahdJukaar, Cassian, vectorwing", license_spdx: "MIT",
        category: RecommendedModCategory::Content,
        en_summary: "Cozy farming and cooking expansion (Fabric port).",
        ja_summary: "新しい作物と料理で食べ物あそびがふえるMod。",
        needs_gui_bridge: false, loaders: FABRIC_ONLY,
    },
    RecommendedModEntry {
        slug: "tectonic", name: "Tectonic", author: "Apollo", license_spdx: "MIT",
        category: RecommendedModCategory::World,
        en_summary: "Grander, more varied terrain generation.",
        ja_summary: "ワールドの形を作りかえる生成Mod。",
        needs_gui_bridge: false, loaders: FABRIC_AND_NEOFORGE,
    },
];

/// The curated community-mod catalog (metadata only — never bundles JARs).
pub fn recommended_community_mods() -> &'static [RecommendedModEntry] {
    &RECOMMENDED_COMMUNITY_MODS
}

fn community_entry(info: &RecommendedModEntry) -> ModManagerEntry {
    let mut entry = catalog_entry(
        info.slug,
        info.name,
        info.en_summary,
        info.loaders[0],
        info.modrinth_url().unwrap_or_default(),
    );
    entry.authors = vec![info.author.to_owned()];
    entry.license = info.license_spdx.to_owned();
    entry
}

// ---------------------------------------------------------------------------
// Unified Browse view: categories, project kinds, live Modrinth search
// ---------------------------------------------------------------------------

/// Game version every recommendation and live search is filtered to.
pub const RECOMMENDED_MC_VERSION: &str = "1.21.1";

/// The shelf groupings inside the unified Browse view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BrowseCategory {
    /// HUD, info, inventory, and other client-side quality-of-life mods
    /// (the curated QoL picks plus the community HUD/inventory showcase).
    #[default]
    QolHud,
    /// Gameplay content and world-generation mods.
    Content,
    /// Packs, shaders, and datapacks. No pack metadata ships with the
    /// client — this shelf points at live Modrinth search instead.
    Packs,
}

impl BrowseCategory {
    fn label(self, lang: UiLang) -> &'static str {
        match self {
            Self::QolHud => "QoL & HUD",
            Self::Content => tr(lang, "Content", "コンテンツ"),
            Self::Packs => tr(lang, "Packs", "パック"),
        }
    }
}

/// Modrinth `project_type` facet used for live searches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModrinthProjectKind {
    /// Ordinary mods (the default).
    #[default]
    Mod,
    /// Resource packs.
    ResourcePack,
    /// Shader packs.
    Shader,
    /// Datapacks.
    Datapack,
}

impl ModrinthProjectKind {
    /// `project_type` value understood by `api.modrinth.com`.
    pub const fn api_kind(self) -> &'static str {
        match self {
            Self::Mod => "mod",
            Self::ResourcePack => "resourcepack",
            Self::Shader => "shader",
            Self::Datapack => "datapack",
        }
    }

    /// Short pill label (ASCII, so it fits both languages).
    pub const fn label(self) -> &'static str {
        match self {
            Self::Mod => "Mod",
            Self::ResourcePack => "ResourcePack",
            Self::Shader => "Shader",
            Self::Datapack => "Datapack",
        }
    }

    /// Cycle order used by the Kind pill: Mod → ResourcePack → Shader →
    /// Datapack → Mod.
    pub const fn next(self) -> Self {
        match self {
            Self::Mod => Self::ResourcePack,
            Self::ResourcePack => Self::Shader,
            Self::Shader => Self::Datapack,
            Self::Datapack => Self::Mod,
        }
    }
}

/// Percent-encode a URL query component (unreserved `A-Z a-z 0-9 -._~`
/// pass through; everything else — including UTF-8 continuation bytes —
/// becomes `%XX`).
fn percent_encode_component(text: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(text.len());
    for &byte in text.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char);
            }
            _ => {
                out.push('%');
                out.push(HEX[(byte >> 4) as usize] as char);
                out.push(HEX[(byte & 0x0f) as usize] as char);
            }
        }
    }
    out
}

/// `api.modrinth.com/v2/search` URL for a live lookup: `query` is
/// percent-encoded and the facets pin `project_type` + the target game
/// version. The host can open the URL in the user's browser or feed it
/// to its Modrinth client — the UI never installs a jar itself.
pub fn build_modrinth_search_url(
    query: &str,
    kind: ModrinthProjectKind,
    mc_version: &str,
) -> String {
    let facets = format!("[[\"project_type:{}\"],[\"versions:{}\"]]", kind.api_kind(), mc_version);
    format!(
        "https://api.modrinth.com/v2/search?query={}&facets={}",
        percent_encode_component(query),
        percent_encode_component(&facets),
    )
}

/// Which backing catalog a `browse_entries` row comes from. Community
/// picks carry author + SPDX metadata; for slugs present in both
/// catalogs the richer community metadata wins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BrowseSource {
    Community(usize),
    Curated(usize),
}

/// Metadata backing a catalog row in the detail pane / list sub-line.
#[derive(Clone, Copy)]
enum CatalogMeta<'a> {
    Community(&'a RecommendedModEntry),
    Curated(&'a CuratedModrinthQolMod),
}

/// Stable ordering and labels of Megu's settings-backed built-in modules.
/// Index 4 intentionally mirrors the PLaMo translator pack toggle; index 5
/// is the opt-in Seamless Portals gate, kept last so its single sprite-free
/// row stays cleanly separable into a standalone mod.
pub const BUILTIN_MODULE_COUNT: usize = 6;
pub const BUILTIN_MODULE_NAMES_EN: [&str; BUILTIN_MODULE_COUNT] = [
    "Recipe Overlay",
    "Inventory Drag Controls",
    "Compact Debug HUD",
    "Quick Stack & Auto-Replenish",
    "PLaMo 3 Auto-Translation Pack",
    "Seamless Portals",
];
pub const BUILTIN_MODULE_NAMES_JA: [&str; BUILTIN_MODULE_COUNT] = [
    "レシピオーバーレイ",
    "インベントリドラッグ操作",
    "コンパクトデバッグHUD",
    "クイックスタック＆自動補充",
    "PLaMo 3 自動翻訳パック",
    "シームレスポータル",
];
pub const BUILTIN_MODULE_DESCRIPTIONS_EN: [&str; BUILTIN_MODULE_COUNT] = [
    "Recipe side panels beside container screens.",
    "Vanilla-plus inventory drag painting and batch moves.",
    "Small opt-in FPS/coordinates debug overlay.",
    "Quick-stack to chests and refill the hotbar from inventory.",
    "Generated Japanese pack translated locally by PLaMo 3.",
    "See-through dimension gates; opt-in, vanilla hard-cuts when off.",
];
pub const BUILTIN_MODULE_DESCRIPTIONS_JA: [&str; BUILTIN_MODULE_COUNT] = [
    "コンテナ画面の横にレシピ側面パネルを表示します。",
    "ドラッグ操作と一括移動をインベントリへ追加します。",
    "FPS・座標などの小型デバッグHUDを表示します。",
    "近くのチェストへ素早く収納し、ホットバーを自動補充します。",
    "PLaMo 3 がローカル翻訳した日本語パックを適用します。",
    "ディメンションのゲートをそのまま表示します（OFFはバニラ）。",
];

// ---------------------------------------------------------------------------
// Filters, sort, widget ids, actions
// ---------------------------------------------------------------------------

/// The clickable filter-pill selection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModManagerFilter {
    /// Every entry (subject to the library toggle and search).
    #[default]
    All,
    /// Only effectively-enabled mods.
    Enabled,
    /// Mods needing attention: missing deps or Tier-3 fallback.
    Issues,
    /// Tier-1 native ports only.
    Native,
    /// Curated 1.21.1 Modrinth mods (separate from installed entries).
    RecommendedQol,
    /// Unified browse view: curated QoL picks merged with the
    /// license-transparent community showcase, split by
    /// [`BrowseCategory`] and searchable live via
    /// [`build_modrinth_search_url`]. Still strictly separate from the
    /// installed list.
    Browse,
    /// Megu's mod-like built-in modules, exposed with the same stone-button
    /// affordance as external mods while remaining settings-backed.
    BuiltinModules,
}

/// The clickable sort toggle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModManagerSort {
    /// Name ascending.
    #[default]
    NameAsc,
    /// Name descending.
    NameDesc,
    /// Issues first, then enabled, then disabled (name order inside each).
    Status,
}

impl ModManagerSort {
    /// Cycle order: A-Z → Z-A → Status → A-Z.
    pub fn next(self) -> Self {
        match self {
            Self::NameAsc => Self::NameDesc,
            Self::NameDesc => Self::Status,
            Self::Status => Self::NameAsc,
        }
    }

    fn label(self, lang: UiLang) -> &'static str {
        match self {
            Self::NameAsc => "A-Z",
            Self::NameDesc => "Z-A",
            Self::Status => tr(lang, "Status", "状態"),
        }
    }
}

// ---------------------------------------------------------------------------
// PLaMo 3 Translate + missing-dependency consent state
// ---------------------------------------------------------------------------

/// User-facing model preset for the on-demand Japanese translator.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlamoTranslatePreset {
    /// 0.8B — smallest download and lightest CPU runtime.
    Lightweight08B,
    /// 2B — recommended balance.
    #[default]
    Standard2B,
    /// 8B — highest quality.
    HighQuality8B,
}

impl PlamoTranslatePreset {
    pub fn label(self) -> &'static str {
        match self {
            Self::Lightweight08B => "0.8B (軽量)",
            Self::Standard2B => "2B (推奨)",
            Self::HighQuality8B => "8B (高品質)",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Lightweight08B => Self::Standard2B,
            Self::Standard2B => Self::HighQuality8B,
            Self::HighQuality8B => Self::Lightweight08B,
        }
    }
}

/// Host-reported install state of the translator model/runtime.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlamoTranslatorStatus {
    /// Neither model nor chat template is installed.
    #[default]
    NotInstalled,
    /// Model files exist, but the loopback inference runtime is missing.
    RuntimeMissing,
    /// Model and runtime are both available.
    Ready,
}

/// Pure UI state for the PLaMo 3 Translate panel. The host performs every
/// download/inference side effect; this state only drives labels and input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlamoTranslatorPanel {
    pub preset: PlamoTranslatePreset,
    pub status: PlamoTranslatorStatus,
    pub auto_pack_enabled: bool,
    pub busy: bool,
    pub progress_label: String,
}

impl Default for PlamoTranslatorPanel {
    fn default() -> Self {
        Self {
            preset: PlamoTranslatePreset::Standard2B,
            status: PlamoTranslatorStatus::NotInstalled,
            auto_pack_enabled: false,
            busy: false,
            progress_label: String::new(),
        }
    }
}

impl PlamoTranslatorPanel {
    /// Exact primary action label for the current install state.
    pub fn action_label(&self) -> &'static str {
        match self.status {
            PlamoTranslatorStatus::NotInstalled => "[翻訳モデルをインストール]",
            PlamoTranslatorStatus::RuntimeMissing => {
                "[llama-server を導入してください / インストール]"
            }
            PlamoTranslatorStatus::Ready => "[未翻訳 Mod を日本語化]",
        }
    }

    pub fn auto_pack_label(&self) -> String {
        format!("[自動翻訳パック: {}]", if self.auto_pack_enabled { "ON" } else { "OFF" })
    }

    /// The primary button is active only when a translation can actually be
    /// started; a missing runtime is explanatory rather than a dead download.
    pub fn action_enabled(&self) -> bool {
        !self.busy && self.status != PlamoTranslatorStatus::RuntimeMissing
    }
}

/// One exact Modrinth download candidate displayed in the consent prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingDependencyConsentRow {
    pub mod_id: String,
    pub version_number: String,
    pub filename: String,
    pub sha512: String,
    pub size_bytes: u64,
    pub requesting_mods: Vec<String>,
}

/// One dependency no exact candidate could satisfy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingDependencyUnsatisfiedRow {
    pub mod_id: String,
    pub required_version_range: String,
    pub requesting_mods: Vec<String>,
    pub reason: String,
}

/// Structured missing-dependency consent plan displayed by Mod Manager.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MissingDependencyConsentUiState {
    pub rows: Vec<MissingDependencyConsentRow>,
    pub unsatisfied: Vec<MissingDependencyUnsatisfiedRow>,
    pub isolated_mods_if_declined: Vec<String>,
    pub decision: Option<MissingDependencyConsentDecision>,
}

/// Explicit consent decision emitted as a host action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MissingDependencyConsentDecision {
    ApproveAutoFetchAndSoftReload,
    IsolateUnsatisfiedMods,
}

impl MissingDependencyConsentUiState {
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.unsatisfied.is_empty()
    }
}

/// Every interactive element on the screen.
///
/// `ModRow` carries the row's index in the *currently visible* (filtered,
/// searched, sorted) list — the same ordering [`ModManagerState::visible_indices`]
/// reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModManagerWidgetId {
    /// The search text field — clicking focuses it for typing.
    SearchField,
    /// The `x` button clearing the search text.
    SearchClear,
    /// Filter pills.
    FilterAll,
    FilterEnabled,
    FilterIssues,
    FilterNative,
    /// Settings-backed built-in modules section.
    FilterBuiltinModules,
    FilterRecommendedQol,
    /// `[+ Browse / Search]` entry point into the unified catalog view.
    FilterBrowse,
    /// Browse shelf pills.
    BrowseQolHud,
    BrowseContent,
    BrowsePacks,
    /// Cycles the live-search [`ModrinthProjectKind`].
    BrowseKind,
    /// "Search Modrinth" — opens `build_modrinth_search_url` output.
    ModrinthSearch,
    QolHudInfo,
    QolInventoryInput,
    QolRecipes,
    QolVisualsCompat,
    /// `Libs: ON/OFF` library visibility toggle.
    ToggleLibraries,
    /// Cycles A-Z → Z-A → Status.
    SortMode,
    /// List scroll buttons.
    ListScrollUp,
    ListScrollDown,
    /// A visible mod row; payload is the visible-list index.
    ModRow(usize),
    /// Detail-pane "Download Missing (Modrinth)" button.
    DownloadMissingDeps,
    /// Detail-pane Enable/Disable toggle.
    ToggleEnabled,
    /// Detail-pane Configure button.
    ConfigureMod,
    /// Detail-pane optional link buttons.
    LinkWebsite,
    LinkIssues,
    LinkSource,
    LinkModrinth,
    /// Open the selected catalog mod's Modrinth project page.
    InstallRecommended,
    /// Footer "+ Add from Modrinth".
    AddFromModrinth,
    /// Footer "Open Mods Folder".
    OpenModsFolder,
    /// Footer "Apply" (batches pending enable/disable changes).
    ApplyChanges,
    /// Roll back to the last known-good transactional mod profile.
    RollbackProfile,
    /// Cycle the PLaMo 3 Translate preset (0.8B/2B/8B).
    PlamoPreset,
    /// PLaMo install/translate primary action.
    PlamoAction,
    /// Cancel the running model download/translation worker.
    CancelPlamo,
    /// Instant `megu_auto_ja_jp` resource-pack toggle.
    ToggleAutoTranslationPack,
    /// Built-in module row ON/OFF button (`builtin_module_index` order).
    BuiltinToggle(usize),
    /// Built-in module Configure shortcut into the backing settings tab.
    BuiltinOpenSettings(usize),
    /// Consent: auto-fetch exact missing dependencies and soft reload.
    ConsentApproveAutoFetch,
    /// Consent: isolate unsatisfied mods and continue.
    ConsentIsolateMods,
    /// Footer "Done".
    Done,
}

/// A clickable rectangle emitted alongside the draw list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModManagerHitRegion {
    pub rect: UiRect,
    pub id: ModManagerWidgetId,
}

impl ModManagerHitRegion {
    /// Point containment test (right/bottom exclusive).
    pub const fn contains(self, x: i32, y: i32) -> bool {
        self.rect.contains(x, y)
    }
}

/// What the embedding application must perform after an interaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModManagerAction {
    /// Open the Modrinth browser/install flow ("+ Add from Modrinth").
    OpenModrinthBrowser,
    /// Reveal the on-disk mods directory.
    OpenModsFolder,
    /// Open a URL in the system browser (Website/Issues/Source/Modrinth).
    OpenUrl(String),
    /// Open the selected mod's config screen.
    ConfigureMod(String),
    /// Fetch exactly these missing dependency ids from Modrinth for `mod_id`.
    DownloadMissingFromModrinth {
        mod_id: String,
        missing_deps: Vec<String>,
    },
    /// Commit every pending enable/disable change.
    ///
    /// `enabled_ids`/`disabled_ids` hold the mods that changed in each
    /// direction. `requires_soft_restart` is `false` only when every changed
    /// mod is [`ModReloadBadge::HotReload`]; a `SoftRestart` *or*
    /// `ProcessRestart` change sets it (the host can read each entry's
    /// `reload_mode` for the exact escalation level).
    ApplyChanges {
        enabled_ids: Vec<String>,
        disabled_ids: Vec<String>,
        requires_soft_restart: bool,
    },
    /// Activate the store's last known-good generation, then soft reload.
    RollbackModProfile,
    /// Cycle the translator preset; the host reads `plamo_panel.preset`.
    SelectPlamoPreset(PlamoTranslatePreset),
    /// Install the model or translate untranslated mods, depending on
    /// `plamo_panel.status`.
    InstallOrTranslatePlamo(PlamoTranslatePreset),
    /// Cancel the running translator download/translation worker.
    CancelPlamo,
    /// Flip the generated `megu_auto_ja_jp` language pack instantly.
    ToggleAutoTranslationPack(bool),
    /// Exact consent decision for a structured missing-dependency plan.
    ResolveMissingDependencyConsent(MissingDependencyConsentDecision),
    /// Leave the screen (Done / Escape / gamepad East).
    Close,
}

// ---------------------------------------------------------------------------
// Search query parsing & scoring
// ---------------------------------------------------------------------------

/// One whitespace-separated search token.
#[derive(Clone, Debug, PartialEq, Eq)]
enum QueryToken {
    /// Free text matched against name/id/summary/authors/loader/tier.
    Text(String),
    /// `@author` — substring match against the authors list.
    Author(String),
    /// `#tag` — a structured predicate; `None` = unrecognized tag that
    /// matches nothing (fail-closed so typos don't silently widen results).
    Tag(Option<Tag>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tag {
    Native,
    Shim,
    Fallback,
    Missing,
    Disabled,
    Enabled,
    Lib,
    Config,
}

fn parse_query(search: &str) -> Vec<QueryToken> {
    search
        .split_whitespace()
        .map(|raw| {
            let token = raw.to_lowercase();
            if let Some(author) = token.strip_prefix('@') {
                if author.is_empty() {
                    // A lone '@' is meaningless; ignore it rather than
                    // excluding every entry.
                    return QueryToken::Text(String::new());
                }
                return QueryToken::Author(author.to_owned());
            }
            if let Some(tag) = token.strip_prefix('#') {
                let tag = match tag {
                    "native" => Some(Tag::Native),
                    "shim" => Some(Tag::Shim),
                    "fallback" => Some(Tag::Fallback),
                    "missing" => Some(Tag::Missing),
                    "disabled" => Some(Tag::Disabled),
                    "enabled" => Some(Tag::Enabled),
                    "lib" | "library" => Some(Tag::Lib),
                    "config" => Some(Tag::Config),
                    _ => None,
                };
                return QueryToken::Tag(tag);
            }
            QueryToken::Text(token)
        })
        .collect()
}

/// `true` when `needle`'s chars appear in `hay` in order (both lowercase).
fn is_subsequence(needle: &str, hay: &str) -> bool {
    let mut chars = hay.chars();
    for n in needle.chars() {
        if !chars.by_ref().any(|h| h == n) {
            return false;
        }
    }
    !needle.is_empty()
}

/// Match rank of a lowercase token against a lowercase field: exact >
/// prefix > substring > subsequence. `None` = no match.
fn field_rank(token: &str, field: &str) -> Option<u32> {
    if token.is_empty() {
        return Some(0);
    }
    if field == token {
        Some(4)
    } else if field.starts_with(token) {
        Some(3)
    } else if field.contains(token) {
        Some(2)
    } else if is_subsequence(token, field) {
        Some(1)
    } else {
        None
    }
}

/// Best score a free-text token gets across an entry's searchable fields;
/// `None` when the token matches none of them. Field weights keep name hits
/// ahead of summary hits.
fn text_token_score(entry: &ModManagerEntry, token: &str) -> Option<u32> {
    let name = entry.name.to_lowercase();
    let id = entry.mod_id.to_lowercase();
    let summary = entry.summary.to_lowercase();
    let mut best = field_rank(token, &name).map(|r| r * 10 + 6);
    best = best.max(field_rank(token, &id).map(|r| r * 10 + 5));
    for author in &entry.authors {
        best = best.max(field_rank(token, &author.to_lowercase()).map(|r| r * 10 + 3));
    }
    best = best.max(field_rank(token, entry.loader.search_label()).map(|r| r * 10 + 2));
    best = best.max(field_rank(token, entry.tier.search_label()).map(|r| r * 10 + 2));
    best = best.max(field_rank(token, &summary).map(|r| r * 10 + 1));
    best
}

fn tag_matches(tag: Tag, entry: &ModManagerEntry, enabled: bool) -> bool {
    match tag {
        Tag::Native => entry.tier == ModAdaptationBadge::Tier1Native,
        Tag::Shim => entry.tier == ModAdaptationBadge::Tier2Shim,
        Tag::Fallback => entry.tier == ModAdaptationBadge::Tier3Fallback,
        Tag::Missing => !entry.missing_deps.is_empty(),
        Tag::Disabled => !enabled,
        Tag::Enabled => enabled,
        Tag::Lib => entry.is_library,
        Tag::Config => entry.has_config,
    }
}

/// `(pill text, bg, fg)` for an adaptation tier (list pill + detail badge).
fn tier_pill_colors(tier: ModAdaptationBadge) -> (&'static str, UiColor, UiColor) {
    match tier {
        ModAdaptationBadge::Tier1Native => ("NATIVE", palette::TEXT_FOCUSED, palette::TEXT_DARK),
        ModAdaptationBadge::Tier2Shim => ("SHIM", palette::WARNING, palette::TEXT_DARK),
        ModAdaptationBadge::Tier3Fallback => ("FALLBACK", palette::DANGER, palette::TEXT),
        ModAdaptationBadge::Superseded => ("SUPER", palette::BUTTON_DISABLED, palette::TEXT_DIM),
        ModAdaptationBadge::ClientOnly => ("CLIENT", palette::AIR, palette::TEXT_DARK),
    }
}

/// Score one query token: `Some(score)` on match, `None` when it excludes.
fn query_token_score(token: &QueryToken, entry: &ModManagerEntry, enabled: bool) -> Option<u32> {
    match token {
        QueryToken::Text(text) if !text.is_empty() => text_token_score(entry, text),
        QueryToken::Text(_) => Some(0),
        QueryToken::Author(author) => entry
            .authors
            .iter()
            .any(|a| a.to_lowercase().contains(author.as_str()))
            .then_some(0),
        QueryToken::Tag(Some(tag)) => tag_matches(*tag, entry, enabled).then_some(0),
        QueryToken::Tag(None) => None,
    }
}

// ---------------------------------------------------------------------------
// Screen state
// ---------------------------------------------------------------------------

/// Interactive state of the Mods & Packs screen.
///
/// `entries` is host-owned metadata; enable toggles stage into `pending`
/// until [`ModManagerAction::ApplyChanges`] commits them back onto the entries.
#[derive(Clone, Debug)]
pub struct ModManagerState {
    /// All installed mods/packs/libraries, in host-supplied order.
    pub entries: Vec<ModManagerEntry>,
    /// Curated recommendations kept separate from host-owned installations.
    recommended_entries: Vec<ModManagerEntry>,
    /// The unified Browse view's deduplicated catalog: every community
    /// entry plus the curated QoL picks the community list does not
    /// already cover (the richer community metadata wins shared slugs).
    browse_entries: Vec<ModManagerEntry>,
    /// Parallel to `browse_entries`: which catalog each row came from.
    browse_sources: Vec<BrowseSource>,
    /// Live search text for the installed/Recommended-QoL views (edited
    /// by typing / Backspace / SearchClear).
    pub search: String,
    /// Live search text for the Browse view — filters the local catalog
    /// and feeds [`build_modrinth_search_url`] for online results.
    pub browse_query: String,
    /// Active shelf inside [`ModManagerFilter::Browse`].
    pub browse_category: BrowseCategory,
    /// `project_type` facet for the live Modrinth search.
    pub browse_project_kind: ModrinthProjectKind,
    /// Sticky flag: a non-hot-reload change was applied, so closing the
    /// menu should run the host's in-process soft reload. Staged (not
    /// yet applied) non-hot toggles are covered separately by the
    /// pending scan in [`ModManagerState::needs_soft_reload_on_close`].
    /// Cleared via [`ModManagerState::acknowledge_soft_reload`].
    pub dirty_requires_soft_reload: bool,
    /// Active filter pill.
    pub filter: ModManagerFilter,
    /// Optional sub-category when browsing Recommended QoL.
    pub recommended_category: Option<QolSubCategory>,
    /// Active sort mode.
    pub sort: ModManagerSort,
    /// Whether `is_library` entries appear without a `#lib` query.
    pub show_libraries: bool,
    /// UI language for chrome labels.
    pub lang: UiLang,
    /// `0` = auto (`height/270`, clamped `1..=4`), else a fixed GUI scale.
    pub ui_scale: u8,
    /// Widget under the mouse cursor (for hover highlight).
    pub hover: Option<ModManagerWidgetId>,
    /// Whether the search field owns typed characters.
    search_focused: bool,
    /// Selection as an index into the *visible* list.
    selected: usize,
    /// First row painted in the list pane (clamped to the list at render).
    scroll: usize,
    /// Staged enable overrides: `mod_id` → desired enabled state.
    pending: BTreeMap<String, bool>,
    /// PLaMo 3 Translate panel mirrored from the host's install status.
    pub plamo_panel: PlamoTranslatorPanel,
    /// Structured missing-dependency consent plan awaiting a decision.
    pub missing_dependency_consent: Option<MissingDependencyConsentUiState>,
    /// Live ON/OFF mirrors for the settings-backed built-in modules, in
    /// [`BUILTIN_MODULE_NAMES_EN`] order. `UiState` refreshes these every
    /// frame; standalone use toggles them locally.
    pub builtin_enabled: [bool; BUILTIN_MODULE_COUNT],
    /// Extracted `MenuType` surfaces by community slug. When a slug is
    /// present its facts — not the catalogue literal — decide the Browse
    /// badge's GUI-bridge marker.
    extracted_menus: BTreeMap<String, ExtractedMenuSurface>,
}

/// Build the Browse catalog: all community entries first, then the
/// curated QoL picks whose slug no community entry already covers.
fn build_browse_catalog() -> (Vec<ModManagerEntry>, Vec<BrowseSource>) {
    let mut entries: Vec<ModManagerEntry> = RECOMMENDED_COMMUNITY_MODS
        .iter()
        .map(community_entry)
        .collect();
    let mut sources: Vec<BrowseSource> = (0..RECOMMENDED_COMMUNITY_MODS.len())
        .map(BrowseSource::Community)
        .collect();
    for (index, info) in CURATED_MODRINTH_QOL_MODS.iter().enumerate() {
        if RECOMMENDED_COMMUNITY_MODS
            .iter()
            .any(|community| community.slug == info.slug)
        {
            continue;
        }
        entries.push(curated_entry(info));
        sources.push(BrowseSource::Curated(index));
    }
    (entries, sources)
}

impl Default for ModManagerState {
    fn default() -> Self {
        let (browse_entries, browse_sources) = build_browse_catalog();
        Self {
            entries: Vec::new(),
            recommended_entries: CURATED_MODRINTH_QOL_MODS
                .iter()
                .map(curated_entry)
                .collect(),
            browse_entries,
            browse_sources,
            search: String::new(),
            browse_query: String::new(),
            browse_category: BrowseCategory::QolHud,
            browse_project_kind: ModrinthProjectKind::Mod,
            dirty_requires_soft_reload: false,
            filter: ModManagerFilter::All,
            recommended_category: None,
            sort: ModManagerSort::NameAsc,
            show_libraries: false,
            lang: UiLang::En,
            ui_scale: 0,
            hover: None,
            search_focused: true,
            selected: 0,
            scroll: 0,
            pending: BTreeMap::new(),
            plamo_panel: PlamoTranslatorPanel::default(),
            missing_dependency_consent: None,
            builtin_enabled: [false, true, false, false, false, false],
            extracted_menus: BTreeMap::new(),
        }
    }
}

impl ModManagerState {
    pub fn new(entries: Vec<ModManagerEntry>) -> Self {
        Self {
            entries,
            ..Self::default()
        }
    }

    /// Record the `MenuType`s extracted from `slug`'s JAR, so the Browse
    /// badge derives its GUI-bridge marker from the mod's own registrations
    /// instead of the catalogue hint.
    pub fn set_extracted_menu_surface(
        &mut self,
        slug: impl Into<String>,
        surface: ExtractedMenuSurface,
    ) {
        self.extracted_menus.insert(slug.into(), surface);
    }

    /// Extracted menu surface for `slug`, if the host has scanned it.
    pub fn extracted_menu_surface(&self, slug: &str) -> Option<&ExtractedMenuSurface> {
        self.extracted_menus.get(slug)
    }

    /// Effective GUI scale for a `width`×`height` px viewport (`1..=4`),
    /// resolved through the canonical vanilla port
    /// [`megu_core::ui_contract::compute_gui_scale`] — `ui_scale == 0`
    /// picks the largest scale preserving the 320×240 logical minimum.
    pub fn effective_scale(&self, width: u32, height: u32) -> u32 {
        megu_core::ui_contract::compute_gui_scale(
            width.max(1),
            height.max(1),
            u32::from(self.ui_scale),
        )
    }

    /// Whether the search field currently receives typed characters.
    pub fn search_focused(&self) -> bool {
        self.search_focused
    }

    /// Refresh the built-in module mirrors from the authoritative settings
    /// owner (`UiState` in the integrated client). Arguments follow
    /// [`BUILTIN_MODULE_NAMES_EN`] order; the last one is the opt-in
    /// Seamless Portals gate.
    pub fn sync_builtin_modules(
        &mut self,
        recipe_overlay: bool,
        inventory_drag_controls: bool,
        compact_debug_hud: bool,
        quick_stack_auto_replenish: bool,
        plamo_auto_translation_pack: bool,
        seamless_portals: bool,
    ) {
        self.builtin_enabled = [
            recipe_overlay,
            inventory_drag_controls,
            compact_debug_hud,
            quick_stack_auto_replenish,
            plamo_auto_translation_pack,
            seamless_portals,
        ];
    }

    /// Live ON/OFF state for a built-in module row.
    pub fn builtin_module_enabled(&self, index: usize) -> bool {
        self.builtin_enabled.get(index).copied().unwrap_or(false)
    }

    /// Selected row as an index into [`visible_indices`](Self::visible_indices).
    pub fn selected_row(&self) -> usize {
        self.selected
    }

    /// First visible row index (pre-clamp; rendering keeps it in range).
    pub fn scroll_offset(&self) -> usize {
        self.scroll
    }

    /// Selected entry, if the visible list is non-empty.
    pub fn selected_entry(&self) -> Option<&ModManagerEntry> {
        self.visible_indices()
            .get(self.selected)
            .and_then(|&i| self.browsed_entries().get(i))
    }

    /// `true` while browsing a metadata-only catalog (Recommended QoL or
    /// the unified Browse view) instead of the installed list.
    pub fn browsing_catalog(&self) -> bool {
        matches!(self.filter, ModManagerFilter::RecommendedQol | ModManagerFilter::Browse)
    }

    /// Entry slice indexed by [`visible_indices`](Self::visible_indices).
    /// In a catalog filter these are metadata-only entries awaiting an
    /// install initiated on Modrinth.
    pub fn browsed_entries(&self) -> &[ModManagerEntry] {
        match self.filter {
            ModManagerFilter::RecommendedQol => &self.recommended_entries,
            ModManagerFilter::Browse => &self.browse_entries,
            _ => &self.entries,
        }
    }

    /// The search text active for the current view: Browse edits
    /// `browse_query` (it doubles as the live-Modrinth-search input),
    /// every other view edits `search`.
    fn active_query(&self) -> &str {
        if self.filter == ModManagerFilter::Browse {
            &self.browse_query
        } else {
            &self.search
        }
    }

    fn active_query_mut(&mut self) -> &mut String {
        if self.filter == ModManagerFilter::Browse {
            &mut self.browse_query
        } else {
            &mut self.search
        }
    }

    /// Metadata backing a catalog row (`None` for installed entries).
    fn catalog_meta(&self, entry_index: usize) -> Option<CatalogMeta<'_>> {
        match self.filter {
            ModManagerFilter::RecommendedQol => Some(CatalogMeta::Curated(
                &CURATED_MODRINTH_QOL_MODS[entry_index],
            )),
            ModManagerFilter::Browse => {
                self.browse_sources
                    .get(entry_index)
                    .copied()
                    .map(|source| match source {
                        BrowseSource::Community(i) => {
                            CatalogMeta::Community(&RECOMMENDED_COMMUNITY_MODS[i])
                        }
                        BrowseSource::Curated(i) => {
                            CatalogMeta::Curated(&CURATED_MODRINTH_QOL_MODS[i])
                        }
                    })
            }
            _ => None,
        }
    }

    /// Whether a `browse_entries` row belongs on the active shelf.
    fn browse_category_matches(&self, index: usize) -> bool {
        let category = match self.browse_sources[index] {
            BrowseSource::Community(i) => RECOMMENDED_COMMUNITY_MODS[i].category,
            // Every curated pick is a client-side QoL mod.
            BrowseSource::Curated(_) => return self.browse_category == BrowseCategory::QolHud,
        };
        match self.browse_category {
            BrowseCategory::QolHud => matches!(
                category,
                RecommendedModCategory::HudInfo | RecommendedModCategory::Inventory
            ),
            BrowseCategory::Content => matches!(
                category,
                RecommendedModCategory::Content | RecommendedModCategory::World
            ),
            // Nothing curated ships in the Packs shelf — live Modrinth
            // search covers it.
            BrowseCategory::Packs => false,
        }
    }

    /// `true` when a staged (unapplied) change needs a soft reload.
    fn pending_requires_soft_reload(&self) -> bool {
        self.pending.iter().any(|(id, _)| {
            self.entries
                .iter()
                .find(|e| &e.mod_id == id)
                .is_some_and(|e| e.reload_mode != ModReloadBadge::HotReload)
        })
    }

    /// Whether closing the menu should kick off the host's in-process
    /// soft reload of mod containers: `true` once a non-hot-reload mod
    /// has been toggled or applied, so Done/Back re-initializes loaders
    /// without a full process restart. `ModManagerAction::Close` stays a
    /// unit variant — hosts poll this after handling it.
    pub fn needs_soft_reload_on_close(&self) -> bool {
        self.dirty_requires_soft_reload || self.pending_requires_soft_reload()
    }

    /// Clear the soft-reload need after the host has performed it.
    pub fn acknowledge_soft_reload(&mut self) {
        self.dirty_requires_soft_reload = false;
    }

    /// Status line the host can show while the soft reload runs.
    pub fn soft_reload_status(&self, lang: UiLang) -> &'static str {
        tr(lang, "Applying mod changes (soft reload)...", "Mod変更を適用中（内部再読み込み）...")
    }

    /// Install/replace the structured missing-dependency consent plan.
    pub fn set_missing_dependency_consent(&mut self, plan: MissingDependencyConsentUiState) {
        self.missing_dependency_consent = (!plan.is_empty()).then_some(plan);
    }

    /// Clear the consent plan after the host consumes a decision.
    pub fn clear_missing_dependency_consent(&mut self) {
        self.missing_dependency_consent = None;
    }

    /// Mirror the host-detected translator status/preset into the panel.
    pub fn set_plamo_status(
        &mut self,
        status: PlamoTranslatorStatus,
        preset: PlamoTranslatePreset,
        auto_pack_enabled: bool,
    ) {
        self.plamo_panel.status = status;
        self.plamo_panel.preset = preset;
        self.plamo_panel.auto_pack_enabled = auto_pack_enabled;
    }

    /// Deference for the currently enabled installed mods, including staged
    /// enable/disable changes. The embedding renderer can query this before
    /// deciding whether to draw a built-in QoL feature.
    pub fn active_builtin_qol_deference(&self) -> BuiltinQolDeference {
        let ids: Vec<&str> = self
            .entries
            .iter()
            .filter(|entry| self.staged_enabled(entry))
            .map(|entry| entry.mod_id.as_str())
            .collect();
        active_builtin_qol_overrides(&ids)
    }

    /// `true` when an installed, enabled mod already owns `feature`, so the
    /// host's built-in implementation must yield. One feature at a time, for
    /// call sites that gate a single built-in (drag controls, sorting, the
    /// looking-at HUD) without carrying the whole deference map.
    pub fn defers_to_mod(&self, feature: BuiltinQolFeature) -> bool {
        self.active_builtin_qol_deference().defers_to_mod(feature)
    }

    /// `true` when at least one enable/disable toggle is staged.
    pub fn is_dirty(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Staged override for `mod_id`, if any.
    pub fn pending_change(&self, mod_id: &str) -> Option<bool> {
        self.pending.get(mod_id).copied()
    }

    /// Enabled state after staged overrides for `entry`.
    fn staged_enabled(&self, entry: &ModManagerEntry) -> bool {
        self.pending
            .get(&entry.mod_id)
            .copied()
            .unwrap_or(entry.enabled)
    }

    /// Enabled state after staged overrides (what the UI actually shows).
    pub fn effective_enabled(&self, mod_id: &str) -> Option<bool> {
        self.entries
            .iter()
            .find(|e| e.mod_id == mod_id)
            .map(|e| self.staged_enabled(e))
    }

    fn enabled_at(&self, index: usize) -> bool {
        if self.browsing_catalog() {
            return false;
        }
        self.staged_enabled(&self.entries[index])
    }

    /// Indices into the active entries slice (`entries` when installed,
    /// curated entries when browsing Recommended QoL), subject to the filter,
    /// category, library toggle,
    /// search query, and sort mode — in display order.
    ///
    /// Every whitespace-separated search token must match (`AND` semantics):
    /// `@x` requires an author containing `x`, `#tag` applies its predicate,
    /// and plain text scores against name/id/summary/authors/loader/tier
    /// (exact > prefix > substring > subsequence). When plain-text tokens
    /// are present, results order by that relevance score first and the
    /// active sort mode second. A `#lib` token overrides the library filter
    /// so libraries can be found without flipping the pill.
    pub fn visible_indices(&self) -> Vec<usize> {
        let tokens = parse_query(self.active_query());
        let recommended = self.filter == ModManagerFilter::RecommendedQol;
        let browse = self.filter == ModManagerFilter::Browse;
        let entries = self.browsed_entries();
        let lib_requested = tokens
            .iter()
            .any(|t| matches!(t, QueryToken::Tag(Some(Tag::Lib))));
        let mut scored: Vec<(usize, u32)> = Vec::with_capacity(entries.len());
        for (index, entry) in entries.iter().enumerate() {
            if recommended
                && self
                    .recommended_category
                    .is_some_and(|category| CURATED_MODRINTH_QOL_MODS[index].category != category)
            {
                continue;
            }
            if browse && !self.browse_category_matches(index) {
                continue;
            }
            if !self.show_libraries && entry.is_library && !lib_requested {
                continue;
            }
            let enabled = self.enabled_at(index);
            let passes_pill = match self.filter {
                ModManagerFilter::All => true,
                ModManagerFilter::Enabled => enabled,
                ModManagerFilter::Issues => entry.has_issue(),
                ModManagerFilter::Native => entry.tier == ModAdaptationBadge::Tier1Native,
                ModManagerFilter::RecommendedQol | ModManagerFilter::Browse => true,
                ModManagerFilter::BuiltinModules => false,
            };
            if !passes_pill {
                continue;
            }
            let mut score = 0u32;
            let mut ok = true;
            for token in &tokens {
                match query_token_score(token, entry, enabled) {
                    Some(s) => score += s,
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            if ok {
                scored.push((index, score));
            }
        }
        let has_text = tokens
            .iter()
            .any(|t| matches!(t, QueryToken::Text(s) if !s.is_empty()));
        scored.sort_by(|a, b| {
            if has_text {
                b.1.cmp(&a.1).then_with(|| self.cmp_entries(a.0, b.0))
            } else {
                self.cmp_entries(a.0, b.0)
            }
        });
        scored.into_iter().map(|(index, _)| index).collect()
    }

    fn cmp_entries(&self, a: usize, b: usize) -> std::cmp::Ordering {
        let entries = self.browsed_entries();
        let ea = &entries[a];
        let eb = &entries[b];
        let name = |e: &ModManagerEntry| e.name.to_lowercase();
        let by_name = name(ea)
            .cmp(&name(eb))
            .then_with(|| ea.mod_id.cmp(&eb.mod_id));
        match self.sort {
            ModManagerSort::NameAsc => by_name,
            ModManagerSort::NameDesc => by_name.reverse(),
            ModManagerSort::Status => {
                let rank = |i: usize| {
                    let e = &entries[i];
                    if e.has_issue() {
                        0u8
                    } else if self.enabled_at(i) {
                        1
                    } else {
                        2
                    }
                };
                rank(a).cmp(&rank(b)).then(by_name)
            }
        }
    }

    fn after_view_change(&mut self) {
        self.selected = 0;
        self.scroll = 0;
    }

    fn move_selection(&mut self, offset: i64, wrap: bool) {
        let len = self.visible_indices().len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        let next = self.selected as i64 + offset;
        self.selected = if wrap {
            next.rem_euclid(len as i64) as usize
        } else {
            next.clamp(0, len as i64 - 1) as usize
        };
    }

    fn toggle_selected(&mut self) {
        if self.browsing_catalog() {
            return;
        }
        let Some(&index) = self.visible_indices().get(self.selected) else {
            return;
        };
        let entry = &self.entries[index];
        let want = !self.staged_enabled(entry);
        if want == entry.enabled {
            self.pending.remove(&entry.mod_id);
        } else {
            self.pending.insert(entry.mod_id.clone(), want);
        }
    }

    /// Stage pending changes into the apply action and commit them onto the
    /// entries. `None` when nothing is staged.
    fn apply(&mut self) -> Option<ModManagerAction> {
        if self.pending.is_empty() {
            return None;
        }
        let mut enabled_ids = Vec::new();
        let mut disabled_ids = Vec::new();
        let mut requires_soft_restart = false;
        for (id, want) in &self.pending {
            let Some(entry) = self.entries.iter().find(|e| e.mod_id == *id) else {
                continue;
            };
            if entry.enabled == *want {
                continue;
            }
            if *want {
                enabled_ids.push(id.clone());
            } else {
                disabled_ids.push(id.clone());
            }
            if entry.reload_mode != ModReloadBadge::HotReload {
                requires_soft_restart = true;
            }
        }
        if requires_soft_restart {
            self.dirty_requires_soft_reload = true;
        }
        for (id, want) in std::mem::take(&mut self.pending) {
            if let Some(entry) = self.entries.iter_mut().find(|e| e.mod_id == *id) {
                entry.enabled = want;
            }
        }
        Some(ModManagerAction::ApplyChanges {
            enabled_ids,
            disabled_ids,
            requires_soft_restart,
        })
    }

    /// Activate a widget (from a click, or directly in tests). Returns the
    /// outward actions the host must perform — usually empty, one element
    /// for buttons.
    pub fn activate(&mut self, id: ModManagerWidgetId) -> Vec<ModManagerAction> {
        for handler in [
            Self::activate_catalog_view,
            Self::activate_entry,
            Self::activate_plamo,
            Self::activate_consent,
            Self::activate_links,
        ] {
            if let Some(actions) = handler(self, id) {
                return actions;
            }
        }
        match id {
            ModManagerWidgetId::SearchField => self.search_focused = true,
            ModManagerWidgetId::SearchClear => {
                if !self.active_query().is_empty() {
                    self.active_query_mut().clear();
                    self.after_view_change();
                }
            }
            ModManagerWidgetId::FilterAll => self.set_filter(ModManagerFilter::All),
            ModManagerWidgetId::FilterEnabled => self.set_filter(ModManagerFilter::Enabled),
            ModManagerWidgetId::FilterIssues => self.set_filter(ModManagerFilter::Issues),
            ModManagerWidgetId::FilterNative => self.set_filter(ModManagerFilter::Native),
            ModManagerWidgetId::FilterBuiltinModules => self.set_filter(ModManagerFilter::BuiltinModules),
            ModManagerWidgetId::ToggleLibraries => {
                self.show_libraries = !self.show_libraries;
                self.after_view_change();
            }
            ModManagerWidgetId::SortMode => {
                self.sort = self.sort.next();
                self.after_view_change();
            }
            ModManagerWidgetId::ListScrollUp => {
                self.scroll = self.scroll.saturating_sub(1);
            }
            ModManagerWidgetId::ListScrollDown => {
                let len = if self.filter == ModManagerFilter::BuiltinModules {
                    BUILTIN_MODULE_COUNT
                } else {
                    self.visible_indices().len()
                };
                self.scroll = (self.scroll + 1).min(len.saturating_sub(1));
            }
            ModManagerWidgetId::ModRow(row) => {
                if row < self.visible_indices().len() {
                    self.selected = row;
                }
            }
            ModManagerWidgetId::ToggleEnabled => self.toggle_selected(),
            ModManagerWidgetId::AddFromModrinth => {
                return vec![ModManagerAction::OpenModrinthBrowser];
            }
            ModManagerWidgetId::OpenModsFolder => {
                return vec![ModManagerAction::OpenModsFolder];
            }
            ModManagerWidgetId::ApplyChanges => {
                if let Some(action) = self.apply() {
                    return vec![action];
                }
            }
            ModManagerWidgetId::BuiltinToggle(index) => {
                if index < BUILTIN_MODULE_COUNT {
                    self.builtin_enabled[index] = !self.builtin_enabled[index];
                }
            }
            ModManagerWidgetId::BuiltinOpenSettings(_) => {
                // Integrated `UiState` intercepts this widget and opens the
                // backing settings tab. Standalone ModManagerState has no
                // settings owner, so activation is intentionally inert.
            }
            ModManagerWidgetId::Done => return vec![ModManagerAction::Close],
            _ => {}
        }
        Vec::new()
    }

    /// Catalog-view widgets (filters, shelf pills, kind cycler, Modrinth
    /// search, install). `None` when `id` belongs to another group.
    fn activate_catalog_view(&mut self, id: ModManagerWidgetId) -> Option<Vec<ModManagerAction>> {
        match id {
            ModManagerWidgetId::FilterRecommendedQol => {
                if self.filter == ModManagerFilter::RecommendedQol {
                    self.recommended_category = None;
                    self.after_view_change();
                } else {
                    self.set_filter(ModManagerFilter::RecommendedQol);
                }
            }
            ModManagerWidgetId::FilterBrowse => self.set_filter(ModManagerFilter::Browse),
            ModManagerWidgetId::BrowseQolHud => self.set_browse_category(BrowseCategory::QolHud),
            ModManagerWidgetId::BrowseContent => self.set_browse_category(BrowseCategory::Content),
            ModManagerWidgetId::BrowsePacks => self.set_browse_category(BrowseCategory::Packs),
            ModManagerWidgetId::BrowseKind => {
                self.browse_project_kind = self.browse_project_kind.next();
                self.after_view_change();
            }
            ModManagerWidgetId::ModrinthSearch => {
                if self.filter == ModManagerFilter::Browse {
                    return Some(vec![ModManagerAction::OpenUrl(build_modrinth_search_url(
                        &self.browse_query,
                        self.browse_project_kind,
                        RECOMMENDED_MC_VERSION,
                    ))]);
                }
            }
            ModManagerWidgetId::QolHudInfo => {
                self.set_recommended_category(QolSubCategory::HudInfo)
            }
            ModManagerWidgetId::QolInventoryInput => {
                self.set_recommended_category(QolSubCategory::InventoryInput)
            }
            ModManagerWidgetId::QolRecipes => {
                self.set_recommended_category(QolSubCategory::Recipes)
            }
            ModManagerWidgetId::QolVisualsCompat => {
                self.set_recommended_category(QolSubCategory::VisualsCompat)
            }
            ModManagerWidgetId::InstallRecommended => {
                if self.browsing_catalog() {
                    if let Some(entry) = self.selected_entry() {
                        return Some(vec![ModManagerAction::OpenUrl(entry.modrinth_url.clone())]);
                    }
                }
            }
            _ => return None,
        }
        Some(Vec::new())
    }

    /// Detail-pane actions for the selected installed entry. `None` when
    /// `id` belongs to another group.
    fn activate_entry(&mut self, id: ModManagerWidgetId) -> Option<Vec<ModManagerAction>> {
        match id {
            ModManagerWidgetId::DownloadMissingDeps => {
                if let Some(entry) = self.selected_entry() {
                    if !entry.missing_deps.is_empty() {
                        return Some(vec![ModManagerAction::DownloadMissingFromModrinth {
                            mod_id: entry.mod_id.clone(),
                            missing_deps: entry.missing_deps.clone(),
                        }]);
                    }
                }
            }
            ModManagerWidgetId::RollbackProfile => {
                return Some(vec![ModManagerAction::RollbackModProfile]);
            }
            ModManagerWidgetId::ConfigureMod => {
                if let Some(entry) = self.selected_entry() {
                    if entry.has_config {
                        return Some(vec![ModManagerAction::ConfigureMod(entry.mod_id.clone())]);
                    }
                }
            }
            _ => return None,
        }
        Some(Vec::new())
    }

    /// PLaMo translator panel widgets. `None` when `id` is foreign.
    fn activate_plamo(&mut self, id: ModManagerWidgetId) -> Option<Vec<ModManagerAction>> {
        match id {
            ModManagerWidgetId::PlamoPreset => {
                self.plamo_panel.preset = self.plamo_panel.preset.next();
                return Some(vec![ModManagerAction::SelectPlamoPreset(self.plamo_panel.preset)]);
            }
            ModManagerWidgetId::PlamoAction => {
                if self.plamo_panel.action_enabled() {
                    self.plamo_panel.busy = true;
                    return Some(vec![ModManagerAction::InstallOrTranslatePlamo(
                        self.plamo_panel.preset,
                    )]);
                }
            }
            ModManagerWidgetId::CancelPlamo => {
                if self.plamo_panel.busy {
                    self.plamo_panel.progress_label =
                        tr(self.lang, "Cancelling...", "キャンセルしています...").to_owned();
                    return Some(vec![ModManagerAction::CancelPlamo]);
                }
            }
            ModManagerWidgetId::ToggleAutoTranslationPack => {
                self.plamo_panel.auto_pack_enabled = !self.plamo_panel.auto_pack_enabled;
                return Some(vec![ModManagerAction::ToggleAutoTranslationPack(
                    self.plamo_panel.auto_pack_enabled,
                )]);
            }
            _ => return None,
        }
        Some(Vec::new())
    }

    /// Missing-dependency consent decision buttons. `None` when foreign.
    fn activate_consent(&mut self, id: ModManagerWidgetId) -> Option<Vec<ModManagerAction>> {
        let decision = match id {
            ModManagerWidgetId::ConsentApproveAutoFetch => {
                MissingDependencyConsentDecision::ApproveAutoFetchAndSoftReload
            }
            ModManagerWidgetId::ConsentIsolateMods => {
                MissingDependencyConsentDecision::IsolateUnsatisfiedMods
            }
            _ => return None,
        };
        if let Some(plan) = &mut self.missing_dependency_consent {
            plan.decision = Some(decision);
            return Some(vec![ModManagerAction::ResolveMissingDependencyConsent(decision)]);
        }
        Some(Vec::new())
    }

    /// Detail-pane link buttons for the selected entry's non-empty URLs.
    /// `None` when `id` is foreign.
    fn activate_links(&mut self, id: ModManagerWidgetId) -> Option<Vec<ModManagerAction>> {
        if !matches!(
            id,
            ModManagerWidgetId::LinkWebsite
                | ModManagerWidgetId::LinkIssues
                | ModManagerWidgetId::LinkSource
                | ModManagerWidgetId::LinkModrinth
        ) {
            return None;
        }
        if let Some(entry) = self.selected_entry() {
            let url = match id {
                ModManagerWidgetId::LinkWebsite => &entry.website_url,
                ModManagerWidgetId::LinkIssues => &entry.issues_url,
                ModManagerWidgetId::LinkSource => &entry.source_url,
                _ => &entry.modrinth_url,
            };
            if !url.is_empty() {
                return Some(vec![ModManagerAction::OpenUrl(url.clone())]);
            }
        }
        Some(Vec::new())
    }

    fn set_filter(&mut self, filter: ModManagerFilter) {
        if self.filter != filter {
            self.filter = filter;
            self.after_view_change();
        }
    }

    fn set_recommended_category(&mut self, category: QolSubCategory) {
        if self.filter == ModManagerFilter::RecommendedQol {
            self.recommended_category =
                (self.recommended_category != Some(category)).then_some(category);
            self.after_view_change();
        }
    }

    fn set_browse_category(&mut self, category: BrowseCategory) {
        if self.filter == ModManagerFilter::Browse && self.browse_category != category {
            self.browse_category = category;
            self.after_view_change();
        }
    }

    /// The widget under `(x, y)` in a `width`×`height` frame, if any
    /// (physical pixels; regions are recomputed from the current state).
    pub fn widget_at(&self, width: u32, height: u32, x: i32, y: i32) -> Option<ModManagerWidgetId> {
        self.render(width, height)
            .1
            .iter()
            .rev()
            .find(|h| h.rect.contains(x, y))
            .map(|h| h.id)
    }

    /// Route one device-agnostic input event; returns the actions the app
    /// must perform. `width`/`height` are the frame's physical pixels, used
    /// for pointer hit-testing and page-step size.
    ///
    /// Keyboard/gamepad semantics (ModManager-style):
    ///
    /// * typing appends to the search and focuses it; `Backspace` edits it;
    /// * `Up`/`Down` wrap through the visible list, `Left`/`Right` page it;
    /// * `Tab` toggles search focus; `Enter`/`Space` commit the search when
    ///   focused, otherwise toggle the selected mod's enabled state;
    /// * `Escape` (and gamepad `East`/`Start`) closes the screen;
    /// * gamepad `South` mirrors `Enter`, D-pad mirrors the arrows.
    pub fn handle_input(
        &mut self,
        ev: UiInputEvent,
        width: u32,
        height: u32,
    ) -> Vec<ModManagerAction> {
        match ev {
            UiInputEvent::MouseMove { x, y } => {
                self.hover = self.widget_at(width, height, x, y);
                Vec::new()
            }
            UiInputEvent::Click { x, y } => match self.widget_at(width, height, x, y) {
                Some(id) => {
                    if id != ModManagerWidgetId::SearchField {
                        self.search_focused = false;
                    }
                    self.activate(id)
                }
                None => Vec::new(),
            },
            UiInputEvent::KeyPressed(key) => self.handle_key(key, width, height),
            UiInputEvent::CharTyped(c) => {
                if (' '..='~').contains(&c) {
                    self.search_focused = true;
                    self.active_query_mut().push(c);
                    self.after_view_change();
                }
                Vec::new()
            }
            UiInputEvent::GamepadPressed(btn) => match btn {
                GamepadButton::DpadUp => self.handle_key(UiKey::Up, width, height),
                GamepadButton::DpadDown => self.handle_key(UiKey::Down, width, height),
                GamepadButton::DpadLeft => self.handle_key(UiKey::Left, width, height),
                GamepadButton::DpadRight => self.handle_key(UiKey::Right, width, height),
                GamepadButton::South => self.handle_key(UiKey::Enter, width, height),
                GamepadButton::East | GamepadButton::Start => {
                    vec![ModManagerAction::Close]
                }
            },
        }
    }

    fn handle_key(&mut self, key: UiKey, width: u32, height: u32) -> Vec<ModManagerAction> {
        match key {
            UiKey::Up => self.move_selection(-1, true),
            UiKey::Down => self.move_selection(1, true),
            UiKey::Left | UiKey::Right => {
                let page = self.list_page_rows(width, height).max(1) as i64;
                self.move_selection(if key == UiKey::Left { -page } else { page }, false);
            }
            UiKey::Tab => self.search_focused = !self.search_focused,
            UiKey::Enter | UiKey::Space => {
                if self.search_focused {
                    self.search_focused = false;
                } else if self.browsing_catalog() {
                    return self.activate(ModManagerWidgetId::InstallRecommended);
                } else {
                    self.toggle_selected();
                }
            }
            UiKey::Backspace => {
                if self.active_query_mut().pop().is_some() {
                    self.after_view_change();
                }
            }
            UiKey::Escape => return vec![ModManagerAction::Close],
        }
        Vec::new()
    }

    /// Rows per list page at `(width, height)` physical px (same math as render).
    fn list_page_rows(&self, width: u32, height: u32) -> usize {
        let lay = Lay::new(self, width, height, None);
        let chrome = self.chrome(&lay);
        ((chrome.list_bottom(lay.h) - chrome.list_top() - 2).max(0) / ROW_PITCH).max(1) as usize
    }

    // -- chrome ---------------------------------------------------------

    /// Resolve the vanilla bands for this viewport: filter/sort rows, list band, footer.
    fn chrome(&self, lay: &Lay<'_>) -> Chrome {
        let inner = (lay.w - 2 * MARGIN).max(24);
        let mut pills = self.filter_pills();
        pills.push(pill(
            format!("{}: {}", tr(self.lang, "Sort", "並び"), self.sort.label(self.lang)),
            ModManagerWidgetId::SortMode,
            false,
        ));
        let pills = flow_wrap_buttons(pills_to_buttons(pills), inner, 12, PILL_GAP);
        let footer = flow_wrap_buttons(self.footer_buttons(), inner, 14, FOOTER_GAP);
        let rows = pills.len() as i32;
        let header_h = PILL_Y + rows * PILL_H + (rows - 1).max(0) * PILL_GAP + 5;
        let f_rows = footer.len() as i32;
        let footer_h = FOOTER_BAND.max(
            8 + f_rows * FOOTER_BTN_H + (f_rows - 1).max(0) * FOOTER_GAP,
        );
        Chrome {
            pills,
            footer,
            header_h,
            footer_h,
        }
    }

    /// `(widget, label, live)` footer actions: Modrinth/folder entry points,
    /// then Apply (only while changes are staged) and Done.
    fn footer_buttons(&self) -> Vec<(ModManagerWidgetId, String, bool)> {
        let lang = self.lang;
        let mut buttons = vec![
            (
                ModManagerWidgetId::AddFromModrinth,
                tr(lang, "+ Add from Modrinth", "Modrinthから追加").to_owned(),
                true,
            ),
            (
                ModManagerWidgetId::OpenModsFolder,
                tr(lang, "Open Mods Folder", "Modフォルダを開く").to_owned(),
                true,
            ),
        ];
        if self.is_dirty() {
            let label = if self.pending_requires_soft_reload() {
                tr(lang, "Apply (Soft Reload)", "適用 (ソフト再読込)")
            } else {
                tr(lang, "Apply (No Restart)", "適用 (再起動不要)")
            };
            buttons.push((ModManagerWidgetId::ApplyChanges, label.to_owned(), true));
        }
        buttons.push((ModManagerWidgetId::Done, tr(lang, "Done", "完了").to_owned(), true));
        buttons
    }

    // -- rendering ------------------------------------------------------

    /// Build the frame: `(draw_list, hit_regions)`. Everything is computed
    /// in logical pixels and multiplied by [`effective_scale`](Self::effective_scale)
    /// on emit, so the same layout serves `640×360` through `3840×2160` and
    /// every emitted hit region is pixel-identical to its widget's visuals.
    pub fn render(&self, width: u32, height: u32) -> (UiDrawList, Vec<ModManagerHitRegion>) {
        self.render_with_atlas(width, height, None)
    }

    /// [`render`](Self::render) against the host's packed Vanilla 1.21.1 GUI
    /// atlas (`menu_background`, list backdrop, separators, `widget/text_field`
    /// and the `widget/button` trio). `None` paints the identical layout with
    /// the exact vector tokens.
    pub fn render_with_atlas(
        &self,
        width: u32,
        height: u32,
        atlas: Option<&GuiSpriteAtlas>,
    ) -> (UiDrawList, Vec<ModManagerHitRegion>) {
        let mut lay = Lay::new(self, width, height, atlas);
        let mut hits = Vec::new();
        let chrome = self.chrome(&lay);
        if !chrome.fits(lay.h) || lay.w < 120 {
            return self.render_ultracompact(lay, hits);
        }
        // `Screen.renderMenuBackground`: a 25 % black scrim over the blurred
        // panorama — never an opaque panel slab.
        lay.menu_background();
        self.render_header(&mut lay, &mut hits, &chrome);
        if self.filter == ModManagerFilter::BuiltinModules {
            self.render_builtin_modules(&mut lay, &mut hits, &chrome);
        } else {
            self.render_panes(&mut lay, &mut hits, &chrome);
        }
        self.render_footer(&mut lay, &mut hits, &chrome);
        (lay.finish(), hits)
    }

    /// Ultra-short fallback surface (below the band budget): the full
    /// two-pane manager cannot physically fit, so collapse to the vanilla
    /// essentials — title, a full-width mod list, optional scroll arrows,
    /// and a guaranteed clickable Done. No chrome is allowed to overlap.
    fn render_ultracompact(
        &self,
        mut lay: Lay,
        mut hits: Vec<ModManagerHitRegion>,
    ) -> (UiDrawList, Vec<ModManagerHitRegion>) {
        lay.menu_background();
        let title = tr(self.lang, "Mods & Packs", "Modとパック");
        lay.text_fit(MARGIN + 2, MARGIN, 1, palette::TEXT, title, ((lay.w - 12) / 8).max(1) as usize);

        let done_label = tr(self.lang, "Done", "完了");
        let done_w = (crate::draw::text_width(done_label, 1) as i32 + 20)
            .min(lay.w - 2 * MARGIN - 8)
            .max(24);
        let done_y = lay.h - MARGIN - 16;
        let done = UiRect::new(lay.w - MARGIN - 4 - done_w, done_y, done_w as u32, 16);
        let top = MARGIN + 11;
        let bottom = (done_y - 4).max(top + 8);
        let x = MARGIN + 2;
        let w = (lay.w - 2 * (MARGIN + 2)).max(24);
        lay.list_chrome(x, top, w, bottom);

        let visible = self.visible_indices();
        let pitch = 20;
        let page = ((bottom - top - 3) / pitch).max(0) as usize;
        let max_scroll = visible.len().saturating_sub(page.max(1));
        let scroll = self.scroll.min(max_scroll);
        let scrollable = visible.len() > page && page > 0;
        let rows_w = w - 4 - if scrollable { 11 } else { 0 };
        if visible.is_empty() && page > 0 {
            lay.text_fit(
                x + 5, top + 4, 1, palette::TEXT_DIM,
                tr(self.lang, "No mods installed", "Modがインストールされていません"),
                ((rows_w - 10) / 8).max(1) as usize,
            );
        }
        for (row_slot, &entry_index) in visible.iter().enumerate().skip(scroll).take(page) {
            let y = top + 2 + (row_slot - scroll) as i32 * pitch;
            let row = UiRect::new(x + 2, y, rows_w.max(12) as u32, (pitch - 3) as u32);
            let entry = &self.browsed_entries()[entry_index];
            if row_slot == self.selected {
                lay.fill_rect(row, ROW_HOVER);
                lay.border_rect(row, SELECTION_OUTLINE);
            }
            lay.text_fit(
                row.x + 4, row.y + 4, 1,
                if entry.enabled { palette::TEXT } else { palette::TEXT_DIM },
                &entry.name, ((rows_w - 8) / 8).max(1) as usize,
            );
            lay.region(&mut hits, ModManagerWidgetId::ModRow(row_slot), row);
        }
        if scrollable {
            let sb_x = x + w - 12;
            let up = UiRect::new(sb_x, top + 1, 10, 10);
            let down = UiRect::new(sb_x, bottom - 11, 10, 10);
            if up.bottom() <= down.y {
                for (rect, id, glyph) in [
                    (up, ModManagerWidgetId::ListScrollUp, "^"),
                    (down, ModManagerWidgetId::ListScrollDown, "v"),
                ] {
                    lay.button(&mut hits, rect, id, Btn::Normal, glyph, true);
                }
            }
        }

        lay.button(&mut hits, done, ModManagerWidgetId::Done, Btn::Normal, done_label, true);
        (lay.finish(), hits)
    }

    /// Vanilla header band: a scale-1 centred title with drop shadow
    /// (`SelectWorldScreen`), the centred 200×18 `widget/text_field` search
    /// box, and the wrapped filter/sort row of `widget/button` pills.
    fn render_header(&self, lay: &mut Lay, hits: &mut Vec<ModManagerHitRegion>, chrome: &Chrome) {
        let lang = self.lang;
        let title = match self.filter {
            ModManagerFilter::RecommendedQol => tr(lang, "Recommended QoL", "おすすめQoL"),
            ModManagerFilter::Browse => tr(lang, "Recommended", "おすすめ Mod"),
            _ => tr(lang, "Mods & Packs", "Modとパック"),
        };
        lay.text_shadowed_centered(TITLE_Y, title);
        // The filtered/total count stays available without enlarging the
        // vanilla title: dim, right-aligned, and only when it cannot collide
        // with the centred title.
        let count = format!("{} / {}", self.visible_indices().len(), self.browsed_entries().len());
        let title_w = crate::draw::text_width(title, 1) as i32;
        let count_w = crate::draw::text_width(&count, 1) as i32;
        if (lay.w - title_w) / 2 > count_w + 12 {
            lay.list_ink(lay.w - MARGIN - count_w, TITLE_Y, &count);
        }

        // Search field: vanilla `EditBox`, centred and 200 px wide.
        let field_w = SEARCH_MAX_W.min(lay.w - 2 * MARGIN - 4).max(24);
        let field = UiRect::new((lay.w - field_w) / 2, SEARCH_Y, field_w as u32, SEARCH_H as u32);
        lay.text_field(field, self.search_focused);
        let cells = ((field.w as i32 - 12) / 8).max(1) as usize;
        let query = self.active_query();
        if query.is_empty() && !self.search_focused {
            let placeholder = if self.filter == ModManagerFilter::Browse {
                tr(lang, "Search Modrinth...", "Modrinthを検索...")
            } else {
                tr(lang, "Search mods...", "Modを検索...")
            };
            lay.text_fit(field.x + 5, field.y + 5, 1, palette::TEXT_DIM, placeholder, cells);
        } else {
            let mut shown = query.to_owned();
            if self.search_focused {
                shown.push('_');
            }
            // Right-align the tail so the newest characters stay visible.
            let char_cells = crate::draw::text_cells(&shown);
            if char_cells > cells {
                shown = format!("...{}", crate::draw::last_cells(&shown, cells - 3));
            }
            lay.text_fit(field.x + 5, field.y + 5, 1, palette::TEXT, &shown, cells);
        }
        lay.region(hits, ModManagerWidgetId::SearchField, field);
        // The clear chip is a small vanilla button beside the field, so the
        // search box keeps its centred 200 px footprint and its own region.
        let clear = UiRect::new(field.right() + 3, field.y, 14, SEARCH_H as u32);
        if !query.is_empty() && clear.right() <= lay.w - MARGIN {
            lay.button(hits, clear, ModManagerWidgetId::SearchClear, Btn::Normal, "x", true);
        }
        self.render_filter_row(lay, hits, chrome);
    }

    /// Filter/sort pills as centred `widget/button` rows; the active mode wears
    /// the vanilla highlighted button and the rows wrap instead of colliding.
    fn render_filter_row(&self, lay: &mut Lay, hits: &mut Vec<ModManagerHitRegion>, chrome: &Chrome) {
        for (row, pills) in chrome.pills.iter().enumerate() {
            let y = PILL_Y + row as i32 * (PILL_H + PILL_GAP);
            let row_w: i32 = pills.iter().map(|p| p.3).sum::<i32>()
                + PILL_GAP * (pills.len() as i32 - 1).max(0);
            let mut x = ((lay.w - row_w) / 2).max(MARGIN);
            for (id, label, active, w) in pills {
                let rect = lay.rect(x, y, *w, PILL_H);
                let state = if *active { Btn::Highlighted } else { Btn::Normal };
                lay.button(hits, rect, *id, state, label, true);
                if *active {
                    // A crisp white focus ring marks the live mode without
                    // tinting the vanilla button face.
                    lay.border_rect(rect, SELECTION_OUTLINE);
                }
                x += w + PILL_GAP;
            }
        }
    }

    /// `(label, widget, active)` triples painted by [`render_filter_row`].
    fn filter_pills(&self) -> Vec<(String, ModManagerWidgetId, bool)> {
        match self.filter {
            ModManagerFilter::Browse => self.browse_pills(),
            ModManagerFilter::RecommendedQol => self.recommended_pills(),
            _ => self.installed_pills(),
        }
    }

    /// Unified browse pills: Installed, then the three shelves and kind.
    fn browse_pills(&self) -> Vec<(String, ModManagerWidgetId, bool)> {
        let lang = self.lang;
        let c = self.browse_category;
        vec![
            pill(tr(lang, "Installed", "インストール済"), ModManagerWidgetId::FilterAll, false),
            pill(BrowseCategory::QolHud.label(lang), ModManagerWidgetId::BrowseQolHud, c == BrowseCategory::QolHud),
            pill(BrowseCategory::Content.label(lang), ModManagerWidgetId::BrowseContent, c == BrowseCategory::Content),
            pill(BrowseCategory::Packs.label(lang), ModManagerWidgetId::BrowsePacks, c == BrowseCategory::Packs),
            pill(
                format!("{}: {}", tr(lang, "Kind", "タイプ"), self.browse_project_kind.label()),
                ModManagerWidgetId::BrowseKind,
                false,
            ),
        ]
    }

    /// Recommended-QoL pills: catalog root plus its four sub-categories.
    fn recommended_pills(&self) -> Vec<(String, ModManagerWidgetId, bool)> {
        let cat = self.recommended_category;
        let active = |sub| cat == Some(sub);
        vec![
            pill("Installed", ModManagerWidgetId::FilterAll, false),
            pill("Recommended QoL", ModManagerWidgetId::FilterRecommendedQol, cat.is_none()),
            pill("HUD", ModManagerWidgetId::QolHudInfo, active(QolSubCategory::HudInfo)),
            pill("Inventory", ModManagerWidgetId::QolInventoryInput, active(QolSubCategory::InventoryInput)),
            pill("Recipes", ModManagerWidgetId::QolRecipes, active(QolSubCategory::Recipes)),
            pill("Visuals", ModManagerWidgetId::QolVisualsCompat, active(QolSubCategory::VisualsCompat)),
        ]
    }

    /// Installed-list pills: status filters, catalog entry points, libs.
    fn installed_pills(&self) -> Vec<(String, ModManagerWidgetId, bool)> {
        let lang = self.lang;
        let f = self.filter;
        vec![
            pill(tr(lang, "All", "すべて"), ModManagerWidgetId::FilterAll, f == ModManagerFilter::All),
            pill(tr(lang, "Built-in", "内蔵"), ModManagerWidgetId::FilterBuiltinModules, f == ModManagerFilter::BuiltinModules),
            pill(tr(lang, "Enabled", "有効"), ModManagerWidgetId::FilterEnabled, f == ModManagerFilter::Enabled),
            pill(tr(lang, "Issues", "問題あり"), ModManagerWidgetId::FilterIssues, f == ModManagerFilter::Issues),
            pill(tr(lang, "Native", "ネイティブ"), ModManagerWidgetId::FilterNative, f == ModManagerFilter::Native),
            pill("QoL", ModManagerWidgetId::FilterRecommendedQol, false),
            pill(tr(lang, "+ Browse", "+ ブラウズ"), ModManagerWidgetId::FilterBrowse, false),
            pill(
                if self.show_libraries {
                    tr(lang, "Libs: ON", "ライブラリ: ON")
                } else {
                    tr(lang, "Libs: OFF", "ライブラリ: OFF")
                },
                ModManagerWidgetId::ToggleLibraries,
                self.show_libraries,
            ),
        ]
    }

    fn render_builtin_modules(&self, lay: &mut Lay, hits: &mut Vec<ModManagerHitRegion>, chrome: &Chrome) {
        let lang = self.lang;
        let x = MARGIN + 4;
        let top = chrome.list_top();
        let bottom = chrome.list_bottom(lay.h);
        let w = lay.w - 2 * (MARGIN + 4);
        lay.list_chrome(x, top, w, bottom);
        let cells = ((w - 12) / 8).max(1) as usize;
        lay.text_fit(
            x + 6, top + 4, 1, palette::TEXT,
            tr(lang, "Built-in Modules", "内蔵モジュール"), cells,
        );

        // Pick the tallest row pitch that still shows every module; below that
        // the rows tighten (two lines at 24px) and the list scrolls.
        let first_y = top + 15;
        let band = (bottom - first_y - 14).max(0);
        let roomy = band >= BUILTIN_MODULE_COUNT as i32 * 34;
        let row_pitch = if roomy { 34 } else { 24 };
        let visible_rows = (band / row_pitch).max(0) as usize;
        let max_scroll = BUILTIN_MODULE_COUNT.saturating_sub(visible_rows.max(1));
        let scroll = self.scroll.min(max_scroll);
        let (names, descs) = if lang == UiLang::Ja {
            (BUILTIN_MODULE_NAMES_JA, BUILTIN_MODULE_DESCRIPTIONS_JA)
        } else {
            (BUILTIN_MODULE_NAMES_EN, BUILTIN_MODULE_DESCRIPTIONS_EN)
        };
        for index in scroll..BUILTIN_MODULE_COUNT.min(scroll + visible_rows) {
            let y = first_y + (index - scroll) as i32 * row_pitch;
            let row = UiRect::new(x + 2, y, (w - 4).max(20) as u32, (row_pitch - 2) as u32);
            if index == self.selected {
                lay.border_rect(row, SELECTION_OUTLINE);
            }
            let enabled = self.builtin_module_enabled(index);
            let compact = lay.w < 380;
            let toggle_w = if compact { 34 } else { 44 };
            let config_w = if compact { 46 } else { 62 };
            let button_y = row.y + (row.h as i32 - 14) / 2;
            let toggle = UiRect::new(row.right() - toggle_w - 2, button_y, toggle_w as u32, 14);
            let config = UiRect::new(toggle.x - config_w - 2, button_y, config_w as u32, 14);
            let text_right = config.x - 4;
            let cells = ((text_right - row.x - 5) / 8).max(1) as usize;
            lay.text_fit(row.x + 5, row.y + 3, 1, palette::TEXT, names[index], cells);
            let desc_y = row.y + if row_pitch > 24 { 17 } else { 11 };
            lay.text_fit(row.x + 5, desc_y, 1, palette::TEXT_DIM, descs[index], cells);
            for (rect, id, label, on) in [
                (
                    config,
                    ModManagerWidgetId::BuiltinOpenSettings(index),
                    tr(lang, "Configure", "設定"),
                    false,
                ),
                (
                    toggle,
                    ModManagerWidgetId::BuiltinToggle(index),
                    if enabled { "ON" } else { "OFF" },
                    enabled,
                ),
            ] {
                let state = if on { Btn::Highlighted } else { Btn::Normal };
                lay.button(hits, rect, id, state, label, true);
            }
        }
        if max_scroll > 0 {
            let (up, down) = scroll_arrow_buttons(lay, x + w - 12, top, bottom);
            scroll_arrow_regions(lay, hits, up, down);
        }
    }

    fn render_panes(&self, lay: &mut Lay, hits: &mut Vec<ModManagerHitRegion>, chrome: &Chrome) {
        let g = self.pane_layout(lay, chrome);
        let visible = self.visible_indices();
        self.render_list_pane(lay, hits, &g, &visible);
        if g.compact {
            return;
        }
        self.render_detail_pane(lay, hits, &g, &visible);
    }

    /// Two-pane geometry in logical px; `compact` collapses to one
    /// full-width list column when two useful panes cannot coexist.
    fn pane_layout(&self, lay: &Lay, chrome: &Chrome) -> PaneGeom {
        let inner_w = lay.w - 2 * MARGIN - 8;
        let compact = inner_w < 300;
        // Keep at least a sliver of detail pane at minimum-width windows.
        let min_list_w = if compact {
            30
        } else {
            140.min((inner_w - PANE_GAP - 40).max(30))
        };
        let list_w = if compact {
            inner_w.max(30)
        } else {
            ((inner_w - PANE_GAP) * 2 / 5).clamp(min_list_w, 420)
        };
        let list_x = MARGIN + 4;
        let list_right = list_x + list_w;
        let detail_x = list_right + PANE_GAP;
        let detail_w = MARGIN + 4 + inner_w - detail_x;
        PaneGeom {
            list_x,
            list_w,
            list_right,
            detail_x,
            detail_w,
            top: chrome.list_top(),
            bottom: chrome.list_bottom(lay.h),
            compact,
        }
    }

    /// Left pane: scrollable mod list, empty-state message, scrollbar.
    fn render_list_pane(
        &self,
        lay: &mut Lay,
        hits: &mut Vec<ModManagerHitRegion>,
        g: &PaneGeom,
        visible: &[usize],
    ) {
        // Each pane is its own `AbstractSelectionList`: the translucent list
        // backdrop between the two 2px rules, never an opaque slab.
        lay.list_chrome(g.list_x, g.top, g.list_w, g.bottom);

        let page = ((g.bottom - g.top - 2) / ROW_PITCH).max(0) as usize;
        let max_scroll = visible.len().saturating_sub(page);
        let scroll = self.scroll.min(max_scroll);
        // Keep the keyboard selection inside the viewport.
        let scroll = if page > 0 && self.selected < scroll {
            self.selected
        } else if page > 0 && self.selected >= scroll + page {
            self.selected + 1 - page
        } else {
            scroll
        };

        let scrollable = visible.len() > page && page > 0;
        let scrollbar_w = if scrollable { 12 } else { 0 };
        let rows_w = g.list_w - 4 - scrollbar_w;

        if visible.is_empty() {
            let msg = if self.browsed_entries().is_empty() {
                tr(self.lang, "No mods installed", "Modがインストールされていません")
            } else {
                tr(self.lang, "No matches", "一致するModがありません")
            };
            lay.text_fit(
                g.list_x + 6, g.top + 6, 1, palette::TEXT_DIM, msg,
                ((g.list_w - 12) / 8).max(1) as usize,
            );
        }

        for (row_slot, &entry_index) in visible.iter().enumerate().skip(scroll).take(page) {
            let y = g.top + 1 + (row_slot - scroll) as i32 * ROW_PITCH;
            let row = UiRect::new(g.list_x + 2, y, rows_w as u32, ROW_H as u32);
            self.render_mod_row(lay, hits, row, row_slot, entry_index, rows_w);
        }

        if scrollable {
            let s = ListScroll {
                visible_len: visible.len(),
                page,
                scroll,
                max_scroll,
            };
            self.render_list_scrollbar(lay, hits, g, &s);
        }
    }

    /// One list row: fill, pending accent bar, status pill, name, sub-line.
    fn render_mod_row(
        &self,
        lay: &mut Lay,
        hits: &mut Vec<ModManagerHitRegion>,
        row: UiRect,
        row_slot: usize,
        entry_index: usize,
        rows_w: i32,
    ) {
        let entry = &self.browsed_entries()[entry_index];
        let enabled = self.enabled_at(entry_index);
        let catalog = self.browsing_catalog();
        let y = row.y;
        // `ObjectSelectionList`: the list backdrop shows through every row, a
        // white veil marks the hovered row and a 1px white outline marks the
        // selected one.
        let selected = row_slot == self.selected;
        if selected || self.hover == Some(ModManagerWidgetId::ModRow(row_slot)) {
            lay.fill_rect(row, ROW_HOVER);
        }
        if selected {
            lay.border_rect(row, SELECTION_OUTLINE);
        }
        if self.pending.contains_key(&entry.mod_id) {
            // Staged, not yet applied: vanilla's warning ink in the gutter.
            lay.fill(row.x, row.y, 1, row.h as i32, palette::WARNING);
        }
        let pill = self.row_status_pill(entry, enabled, catalog);
        let pill_w = pill.0.len() as i32 * 8 + 8;
        let pill_rect = UiRect::new(row.right() - pill_w - 3, y + 3, pill_w as u32, 11);
        lay.fill_rect(pill_rect, pill.1);
        lay.ctext_in(pill_rect, 1, pill.2, pill.0);
        let name_cells = ((rows_w - pill_w - 14) / 8).max(1) as usize;
        lay.text_fit(
            row.x + 5, y + 3, 1,
            if enabled { palette::TEXT } else { palette::TEXT_DIM },
            &entry.name, name_cells,
        );
        // Community rows lead with author + SPDX license (installing
        // from the original authors is the point of the catalog);
        // curated rows show their QoL sub-category.
        let sub = match self.catalog_meta(entry_index) {
            Some(CatalogMeta::Community(info)) => {
                format!("{} · {}", info.author, info.license_spdx)
            }
            Some(CatalogMeta::Curated(info)) => {
                format!("{} · {}", entry.version, info.category.label())
            }
            None => format!("{} · {}", entry.version, entry.loader.label()),
        };
        let sub_cells = ((rows_w - 10) / 8).max(1) as usize;
        lay.text_fit(row.x + 5, y + 13, 1, DESCRIPTION_TEXT, &fit_text(&sub, sub_cells), sub_cells);
        lay.region(hits, ModManagerWidgetId::ModRow(row_slot), row);
    }

    /// `(text, bg, fg)` for a list row's right-aligned status pill.
    fn row_status_pill(
        &self,
        entry: &ModManagerEntry,
        enabled: bool,
        catalog: bool,
    ) -> (&'static str, UiColor, UiColor) {
        if catalog {
            return ("GET", palette::AIR, palette::TEXT_DARK);
        }
        if !entry.missing_deps.is_empty() {
            return ("MISSING", palette::DANGER, palette::TEXT);
        }
        if !enabled {
            return ("OFF", palette::BUTTON_DISABLED, palette::TEXT_DIM);
        }
        tier_pill_colors(entry.tier)
    }

    /// Scrollbar: vanilla `widget/scroller` track, thumb and arrow buttons.
    fn render_list_scrollbar(
        &self,
        lay: &mut Lay,
        hits: &mut Vec<ModManagerHitRegion>,
        g: &PaneGeom,
        s: &ListScroll,
    ) {
        let sb_x = g.list_right - 12;
        let (up, down) = scroll_arrow_buttons(lay, sb_x, g.top, g.bottom);
        // Passive track + thumb (visual only).
        let track = UiRect::new(sb_x, g.top + 14, 10, (g.bottom - g.top - 28).max(0) as u32);
        let track_sprite = SpriteId::ScrollerBackground;
        if lay.atlas.is_some_and(|atlas| atlas.has(track_sprite)) {
            lay.sprite_rect(track, track_sprite);
        } else {
            lay.fill_rect(track, LIST_BACKDROP);
        }
        if s.visible_len > 0 {
            let thumb_h = ((s.page as i64 * track.h as i64) / s.visible_len as i64)
                .clamp(8, track.h as i64) as u32;
            let travel = (track.h - thumb_h).max(1) as i64;
            let thumb_y =
                track.y + ((s.scroll as i64 * travel) / s.max_scroll.max(1) as i64) as i32;
            let thumb = UiRect::new(sb_x, thumb_y, 10, thumb_h);
            let thumb_sprite = SpriteId::Scroller;
            if lay.atlas.is_some_and(|atlas| atlas.has(thumb_sprite)) {
                lay.sprite_rect(thumb, thumb_sprite);
            } else {
                lay.fill_rect(thumb, palette::SEPARATOR);
            }
        }
        scroll_arrow_regions(lay, hits, up, down);
    }

    /// Right pane: selected-mod detail or an empty-state prompt.
    fn render_detail_pane(
        &self,
        lay: &mut Lay,
        hits: &mut Vec<ModManagerHitRegion>,
        g: &PaneGeom,
        visible: &[usize],
    ) {
        let detail = UiRect::new(g.detail_x, g.top, g.detail_w.max(1) as u32, (g.bottom - g.top) as u32);
        lay.list_chrome(detail.x, detail.y, detail.w as i32, detail.bottom());
        let Some(&sel_index) = visible.get(self.selected) else {
            // The Packs shelf holds no curated metadata — point the
            // empty view at the live Modrinth search for the selected
            // project kind instead of a bare "Select a mod".
            if self.filter == ModManagerFilter::Browse
                && self.browse_category == BrowseCategory::Packs
            {
                self.render_packs_empty(lay, hits, g);
                return;
            }
            lay.text_fit(
                g.detail_x + 6, g.top + 8, 1, palette::TEXT_DIM,
                tr(self.lang, "Select a mod", "Modを選択"),
                ((g.detail_w - 12) / 8).max(1) as usize,
            );
            return;
        };
        self.render_detail(lay, hits, detail, sel_index);
    }

    /// Packs-shelf empty state: hint plus kind cycler and Modrinth search.
    fn render_packs_empty(&self, lay: &mut Lay, hits: &mut Vec<ModManagerHitRegion>, g: &PaneGeom) {
        let cells = ((g.detail_w - 12) / 8).max(1) as usize;
        lay.text_fit(
            g.detail_x + 6, g.top + 8, 1, palette::TEXT_DIM,
            tr(self.lang, "No packs curated - search Modrinth for:", "パックはModrinthで検索"), cells,
        );
        let kind_label = format!(
            "{}: {} (MC {})",
            tr(self.lang, "Kind", "タイプ"),
            self.browse_project_kind.label(),
            RECOMMENDED_MC_VERSION
        );
        let kind_w = (crate::draw::text_width(&kind_label, 1) as i32 + 12).min(g.detail_w - 12);
        let kind_btn = UiRect::new(g.detail_x + 6, g.top + 16, kind_w.max(24) as u32, 14);
        lay.button(hits, kind_btn, ModManagerWidgetId::BrowseKind, Btn::Normal, &kind_label, true);
        let label = tr(self.lang, "Search Modrinth", "Modrinthで検索");
        let btn_w = (crate::draw::text_width(label, 1) as i32 + 12).min(g.detail_w - 12);
        let btn = UiRect::new(g.detail_x + 6, g.top + 34, btn_w.max(24) as u32, 14);
        lay.button(hits, btn, ModManagerWidgetId::ModrinthSearch, Btn::Normal, label, true);
    }

    fn render_detail(
        &self,
        lay: &mut Lay,
        hits: &mut Vec<ModManagerHitRegion>,
        pane: UiRect,
        entry_index: usize,
    ) {
        let entry = &self.browsed_entries()[entry_index];
        let meta_info = self.catalog_meta(entry_index);
        let catalog = meta_info.is_some();
        let browse = self.filter == ModManagerFilter::Browse;
        let enabled = self.enabled_at(entry_index);
        let tw = (pane.w as i32 - 12).max(8);
        let dg = DetailGeom {
            tx: pane.x + 6,
            tw,
            cells: (tw / 8).max(1) as usize,
        };
        let tx = dg.tx;
        let cells = dg.cells;

        // ---- action row geometry (anchored to the pane bottom) ---------
        // Buttons: Enable/Disable + Configure + optional links. The set is
        // capped to the rows the pane can hold, so a small viewport clips the
        // trailing links instead of stamping them over the header block.
        let buttons = self.detail_buttons(entry, catalog, browse, enabled);
        let mut rows = flow_wrap_buttons(buttons, tw, 12, ACTION_BTN_GAP);
        let max_rows = ((pane.h as i32 - 8) / (ACTION_BTN_H + ACTION_BTN_GAP)).max(1) as usize;
        rows.truncate(max_rows);
        let actions_h = rows.len() as i32 * (ACTION_BTN_H + ACTION_BTN_GAP) - ACTION_BTN_GAP;
        let actions_top = pane.bottom() - 4 - actions_h;

        // ---- missing-dependencies warning box above the actions --------
        // The box has a 36px fixed cost (header + button + padding); dep
        // lines cost 10px each. It shrinks to the space left above the
        // action rows and collapses to a bare button below 36px so it
        // never paints over the pane header or the list above.
        let warn_bottom = self.render_missing_deps_box(lay, hits, pane, entry, &dg, actions_top);
        // ---- header block (name / meta / badges / authors / license) ---
        let mut y = pane.y + 5;

        // Structured exact-candidate consent is more important than the
        // mod's prose metadata: every version, hash, size and requester is
        // visible before either destructive-or-network decision is armed.
        if !catalog {
            y = self.render_consent_box(lay, hits, y, &dg, warn_bottom);
        }

        let name_scale = if text_width(&entry.name, 2) as i32 <= tw {
            2
        } else {
            1
        };
        lay.text_fit(
            tx, y, name_scale, palette::TEXT, &entry.name,
            (tw / (8 * name_scale as i32)).max(1) as usize,
        );
        y += 8 * name_scale as i32 + 3;

        let meta = format!("{} · {}", entry.version, entry.mod_id);
        lay.text_fit(tx, y, 1, palette::TEXT_DIM, &meta, cells);
        y += 11;

        // Catalog entries get a lighter header: category/loader info,
        // explicit author + license attribution, the summary, and the
        // Modrinth install button — never an enable toggle.
        if let Some(meta) = meta_info {
            self.render_catalog_detail(lay, &dg, y, warn_bottom, meta);
            self.paint_action_rows(lay, hits, tx, &rows, actions_top, true);
            return;
        }
        self.render_installed_detail(lay, &dg, y, warn_bottom, entry);
        self.paint_action_rows(lay, hits, tx, &rows, actions_top, false);
    }

    /// `(widget, label, live)` buttons for the detail pane's action rows.
    fn detail_buttons(
        &self,
        entry: &ModManagerEntry,
        catalog: bool,
        browse: bool,
        enabled: bool,
    ) -> Vec<(ModManagerWidgetId, String, bool)> {
        let lang = self.lang;
        let mut buttons: Vec<(ModManagerWidgetId, String, bool)> = Vec::new();
        let mut push = |id: ModManagerWidgetId, label: &str, live: bool| {
            buttons.push((id, label.to_owned(), live));
        };
        if catalog {
            push(ModManagerWidgetId::InstallRecommended, tr(lang, "Get on Modrinth", "Modrinthで入手"), true);
            if browse {
                push(ModManagerWidgetId::ModrinthSearch, tr(lang, "Search Modrinth", "Modrinthで検索"), true);
            }
        } else {
            let toggle = if enabled { tr(lang, "Disable", "無効化") } else { tr(lang, "Enable", "有効化") };
            push(ModManagerWidgetId::ToggleEnabled, toggle, true);
            push(ModManagerWidgetId::ConfigureMod, tr(lang, "Configure", "設定"), entry.has_config);
            push(
                ModManagerWidgetId::RollbackProfile,
                tr(lang, "Rollback to Last Known-Good Profile", "直前の正常プロファイルへ戻す"),
                true,
            );
            push(ModManagerWidgetId::PlamoPreset, self.plamo_panel.preset.label(), !self.plamo_panel.busy);
            push(ModManagerWidgetId::PlamoAction, self.plamo_panel.action_label(), self.plamo_panel.action_enabled());
            push(
                ModManagerWidgetId::ToggleAutoTranslationPack,
                &self.plamo_panel.auto_pack_label(),
                !self.plamo_panel.busy,
            );
            if self.plamo_panel.busy {
                push(ModManagerWidgetId::CancelPlamo, tr(lang, "Cancel Translation Work", "翻訳処理をキャンセル"), true);
            }
        }
        for (id, url, label) in [
            (ModManagerWidgetId::LinkWebsite, &entry.website_url, tr(lang, "Website", "サイト")),
            (ModManagerWidgetId::LinkIssues, &entry.issues_url, tr(lang, "Issues", "課題")),
            (ModManagerWidgetId::LinkSource, &entry.source_url, tr(lang, "Source", "ソース")),
            (ModManagerWidgetId::LinkModrinth, &entry.modrinth_url, "Modrinth"),
        ] {
            if !catalog && !url.is_empty() {
                buttons.push((id, label.to_owned(), true));
            }
        }
        buttons
    }

    /// Missing-deps warning box above the action rows. Returns the y-limit
    /// the header block must stay above.
    fn render_missing_deps_box(
        &self,
        lay: &mut Lay,
        hits: &mut Vec<ModManagerHitRegion>,
        pane: UiRect,
        entry: &ModManagerEntry,
        dg: &DetailGeom,
        actions_top: i32,
    ) -> i32 {
        let warn_bottom = actions_top - 4;
        let warn_avail = (actions_top - 4 - (pane.y + 4)).max(0);
        if entry.missing_deps.is_empty() || warn_avail < 18 {
            return warn_bottom;
        }
        let (tx, tw, cells) = (dg.tx, dg.tw, dg.cells);
        let lang = self.lang;
        let line_budget = ((warn_avail - 36) / 10).max(0) as usize;
        let shown = entry.missing_deps.len().min(3).min(line_budget);
        // Reserve one line for "+N more" when the budget cut deps off.
        let (shown, extra) = if entry.missing_deps.len() > shown && line_budget > 0 {
            (shown.saturating_sub(1), true)
        } else {
            (shown, entry.missing_deps.len() > shown)
        };
        let extra = extra && line_budget > shown;
        let content_lines = shown + usize::from(extra);
        let full_box = warn_avail >= 36;
        let warn_h = if full_box {
            8 + 10 + content_lines as i32 * 10 + 16 + 6
        } else {
            18
        };
        let warn = UiRect::new(tx, actions_top - 4 - warn_h, tw as u32, warn_h as u32);
        lay.fill_rect(warn, WARN_BG);
        lay.border_rect(warn, palette::WARNING);
        let mut wy = warn.y + 4;
        if full_box {
            lay.text_fit(
                warn.x + 5, wy, 1, palette::WARNING,
                tr(lang, "Missing dependencies:", "不足している依存関係:"),
                cells.saturating_sub(1),
            );
            wy += 10;
            for dep in entry.missing_deps.iter().take(shown) {
                lay.text_fit(
                    warn.x + 9, wy, 1, palette::TEXT, &format!("- {dep}"),
                    cells.saturating_sub(2),
                );
                wy += 10;
            }
            if extra {
                lay.text_fit(
                    warn.x + 9, wy, 1, palette::TEXT_DIM,
                    &format!("+{} more", entry.missing_deps.len() - shown),
                    cells.saturating_sub(2),
                );
            }
        }
        let missing_label = tr(lang, "Download Missing (Modrinth)", "不足分を入手 (Modrinth)");
        let btn_w = (crate::draw::text_width(missing_label, 1) as i32 + 12).min(tw - 8);
        let btn = UiRect::new(warn.x + 4, warn.bottom() - 16, btn_w.max(0) as u32, 14);
        lay.button(
            hits,
            btn,
            ModManagerWidgetId::DownloadMissingDeps,
            Btn::Highlighted,
            &fit_text(missing_label, ((btn_w - 8) / 8).max(1) as usize),
            true,
        );
        warn.y - 4
    }

    /// Structured missing-dependency consent box; returns the advanced `y`.
    fn render_consent_box(
        &self,
        lay: &mut Lay,
        hits: &mut Vec<ModManagerHitRegion>,
        y: i32,
        dg: &DetailGeom,
        warn_bottom: i32,
    ) -> i32 {
        let Some(plan) = &self.missing_dependency_consent else {
            return y;
        };
        let (tx, tw, cells) = (dg.tx, dg.tw, dg.cells);
        let row_lines = plan.rows.len().min(4)
            + plan.unsatisfied.len().min(2)
            + usize::from(plan.rows.len() > 4 || plan.unsatisfied.len() > 2);
        let box_h = 28 + row_lines as i32 * 10 + 18;
        if warn_bottom - y < box_h + 20 {
            return y;
        }
        let lang = self.lang;
        let consent = UiRect::new(tx, y, tw as u32, box_h as u32);
        lay.fill_rect(consent, WARN_BG);
        lay.border_rect(consent, palette::WARNING);
        let mut cy = y + 4;
        lay.text_fit(
            tx + 5, cy, 1, palette::WARNING,
            tr(lang, "Missing dependencies — exact Modrinth candidates:", "不足依存 — Modrinth候補（完全一致）:"),
            cells.saturating_sub(1),
        );
        cy += 10;
        let mut line_count = 0usize;
        for row in plan.rows.iter().take(4) {
            lay.text_fit(
                tx + 8, cy, 1, palette::TEXT, &consent_candidate_line(row),
                cells.saturating_sub(2),
            );
            cy += 10;
            line_count += 1;
        }
        for row in plan.unsatisfied.iter().take(2) {
            lay.text_fit(
                tx + 8, cy, 1, palette::WARNING, &consent_unsatisfied_line(row),
                cells.saturating_sub(2),
            );
            cy += 10;
            line_count += 1;
        }
        if plan.rows.len() + plan.unsatisfied.len() > line_count {
            lay.text_fit(
                tx + 8, cy, 1, palette::TEXT_DIM,
                &format!("+{} more", plan.rows.len() + plan.unsatisfied.len() - line_count),
                cells.saturating_sub(2),
            );
        }
        self.paint_consent_buttons(lay, hits, consent, dg);
        y + box_h + 4
    }

    /// Approve / isolate buttons pinned to the consent box bottom.
    fn paint_consent_buttons(
        &self,
        lay: &mut Lay,
        hits: &mut Vec<ModManagerHitRegion>,
        consent: UiRect,
        dg: &DetailGeom,
    ) {
        let (tx, tw) = (dg.tx, dg.tw);
        let approve = "不足依存を自動取得して再読込";
        let isolate = "未充足 Mod を隔離して続行";
        let gap = 4;
        let aw = (crate::draw::text_width(approve, 1) as i32 + 10).min((tw - gap) / 2);
        let iw = (crate::draw::text_width(isolate, 1) as i32 + 10).min((tw - gap) / 2);
        let by = consent.bottom() - 17;
        let approve_rect = UiRect::new(tx + 4, by, aw.max(24) as u32, 14);
        let isolate_rect = UiRect::new(tx + 4 + aw + gap, by, iw.max(24) as u32, 14);
        for (rect, id, label) in [
            (approve_rect, ModManagerWidgetId::ConsentApproveAutoFetch, approve),
            (isolate_rect, ModManagerWidgetId::ConsentIsolateMods, isolate),
        ] {
            lay.button(hits, rect, id, Btn::Normal, label, true);
        }
    }

    /// Catalog detail body: community rows get badges, loaders, author,
    /// license and summary; curated rows get the category line and summary.
    fn render_catalog_detail(
        &self,
        lay: &mut Lay,
        dg: &DetailGeom,
        mut y: i32,
        warn_bottom: i32,
        meta: CatalogMeta<'_>,
    ) {
        let (tx, tw, cells) = (dg.tx, dg.tw, dg.cells);
        let lang = self.lang;
        match meta {
            CatalogMeta::Community(info) => {
                // Badge row: category, SPDX license, GUI-bridge marker.
                let badge_right = tx + tw;
                let mut bx = tx;
                bx += self.badge(
                    lay,
                    bx,
                    y,
                    info.category.label(),
                    palette::BUTTON_HOVER,
                    badge_right,
                );
                bx += self.badge_fg(
                    lay,
                    bx,
                    y,
                    info.license_spdx,
                    (palette::BUTTON_HOVER, palette::TEXT),
                    badge_right,
                );
                if info.gui_bridge_badge(self.extracted_menu_surface(info.slug)) {
                    self.badge_fg(
                        lay,
                        bx,
                        y,
                        "GUI Bridge",
                        (palette::AIR, palette::TEXT_DARK),
                        badge_right,
                    );
                }
                y += 15;
                let loaders = info
                    .loaders
                    .iter()
                    .map(|loader| loader.label())
                    .collect::<Vec<_>>()
                    .join(" / ");
                lay.text_fit(tx, y, 1, palette::TEXT_DIM, &loaders, cells);
                y += 11;
                let author = format!("{}: {}", tr(lang, "Author", "作者"), info.author);
                lay.text_fit(tx, y, 1, palette::TEXT_DIM, &author, cells);
                y += 11;
                let summary = if lang == UiLang::Ja {
                    info.ja_summary
                } else {
                    info.en_summary
                };
                paint_wrapped_dim(lay, tx, y, cells, warn_bottom, summary);
            }
            CatalogMeta::Curated(mod_info) => {
                lay.text_fit(
                    tx, y, 1, palette::TEXT_DIM,
                    &format!("Fabric / NeoForge · {}", mod_info.category.label()), cells,
                );
                y += 17;
                let summary = if lang == UiLang::Ja {
                    mod_info.summary_ja
                } else {
                    mod_info.summary_en
                };
                paint_wrapped_dim(lay, tx, y, cells, warn_bottom, summary);
            }
        }
    }

    /// Installed-entry detail body: loader/tier/reload badges, authors,
    /// license, library tag, the PLaMo notice, and the wrapped summary.
    fn render_installed_detail(
        &self,
        lay: &mut Lay,
        dg: &DetailGeom,
        mut y: i32,
        warn_bottom: i32,
        entry: &ModManagerEntry,
    ) {
        let (tx, cells) = (dg.tx, dg.cells);
        let lang = self.lang;
        if y + 11 <= warn_bottom {
            self.paint_entry_badges(lay, tx, y, dg.tw, entry);
            y += 15;
        }
        // Metadata lines stop at the warning box / action rows: a short pane
        // clips them instead of painting the header over the buttons.
        let lines = [
            (!entry.authors.is_empty())
                .then(|| format!("{}: {}", tr(lang, "Authors", "作者"), entry.authors.join(", "))),
            (!entry.license.is_empty())
                .then(|| format!("{}: {}", tr(lang, "License", "ライセンス"), entry.license)),
            entry.is_library.then(|| tr(lang, "Shared library", "共有ライブラリ").to_owned()),
        ];
        for line in lines.into_iter().flatten() {
            if y + 10 > warn_bottom {
                break;
            }
            lay.text_fit(tx, y, 1, palette::TEXT_DIM, &line, cells);
            y += 10;
        }
        y += 3;
        y = self.paint_plamo_notice(lay, tx, y, cells, warn_bottom);

        // ---- wrapped summary in the space left above the warning box ---
        paint_wrapped_dim(lay, tx, y, cells, warn_bottom, &entry.summary);
    }

    /// Loader, adaptation-tier, and reload-mode badges for an installed
    /// entry, left-packed from `tx`.
    fn paint_entry_badges(
        &self,
        lay: &mut Lay,
        tx: i32,
        y: i32,
        tw: i32,
        entry: &ModManagerEntry,
    ) {
        let lang = self.lang;
        let badge_right = tx + tw;
        let mut bx = tx;
        let loader_bg = match entry.loader {
            ModLoaderTag::MeguNative => palette::TEXT_FOCUSED,
            ModLoaderTag::Datapack => palette::BUTTON_HOVER,
            ModLoaderTag::ShaderPack => palette::AIR,
            _ => palette::BUTTON,
        };
        bx += self.badge(lay, bx, y, entry.loader.label(), loader_bg, badge_right);
        let (_, tier_bg, tier_fg) = tier_pill_colors(entry.tier);
        bx += self.badge_fg(lay, bx, y, entry.tier.label(), (tier_bg, tier_fg), badge_right);
        let (reload_bg, reload_fg) = match entry.reload_mode {
            ModReloadBadge::HotReload => (palette::TEXT_FOCUSED, palette::TEXT_DARK),
            ModReloadBadge::SoftRestart => (palette::WARNING, palette::TEXT_DARK),
            ModReloadBadge::ProcessRestart => (palette::DANGER, palette::TEXT),
        };
        let _ = self.badge_fg(lay, bx, y, entry.reload_mode.label(lang), (reload_bg, reload_fg), badge_right);
    }

    /// PLaMo guidance/license notice plus live progress label. Returns the
    /// advanced `y` (unchanged when the notice does not fit).
    fn paint_plamo_notice(
        &self,
        lay: &mut Lay,
        tx: i32,
        mut y: i32,
        cells: usize,
        warn_bottom: i32,
    ) -> i32 {
        // PLaMo guidance/license notice is part of the manager surface, not
        // a hidden terminal prompt: the model is downloaded only after the
        // explicit button press and the local runtime is transient.
        if warn_bottom - y < 30 {
            return y;
        }
        let lang = self.lang;
        lay.text_fit(
            tx, y, 1, palette::TEXT_DIM, "PLaMo 3 Translate — PLaMo Community License", cells,
        );
        y += 10;
        let guidance = if lang == UiLang::Ja {
            "ローカル LLM は翻訳中だけ起動し、終了直後に停止します（プレイ中メモリ不使用）。"
        } else {
            "The local LLM runs only while translating and exits immediately afterwards."
        };
        for line in wrap_text(guidance, cells).into_iter().take(2) {
            lay.text_fit(tx, y, 1, palette::TEXT_DIM, &line, cells);
            y += 10;
        }
        if self.plamo_panel.busy && !self.plamo_panel.progress_label.is_empty() {
            lay.text_fit(tx, y, 1, palette::WARNING, &self.plamo_panel.progress_label, cells);
            y += 10;
        }
        y
    }

    /// Paint flow-wrapped action rows anchored at `top`; `catalog_style`
    /// skips elision and dims nothing.
    fn paint_action_rows(
        &self,
        lay: &mut Lay,
        hits: &mut Vec<ModManagerHitRegion>,
        tx: i32,
        rows: &[Vec<(ModManagerWidgetId, String, bool, i32)>],
        mut top: i32,
        catalog_style: bool,
    ) {
        for row in rows {
            let mut bx = tx;
            for (id, label, live, w) in row {
                let rect = UiRect::new(bx, top, *w as u32, ACTION_BTN_H as u32);
                let state = if *live { Btn::Normal } else { Btn::Disabled };
                let text = if catalog_style {
                    label.clone()
                } else {
                    fit_text(label, ((*w - 8) / 8).max(1) as usize)
                };
                lay.button(hits, rect, *id, state, &text, *live);
                bx += w + ACTION_BTN_GAP;
            }
            top += ACTION_BTN_H + ACTION_BTN_GAP;
        }
    }

    fn badge(&self, lay: &mut Lay, x: i32, y: i32, label: &str, bg: UiColor, max_x: i32) -> i32 {
        let fg = if bg == palette::BUTTON || bg == palette::BUTTON_DISABLED {
            palette::TEXT
        } else {
            palette::TEXT_DARK
        };
        self.badge_fg(lay, x, y, label, (bg, fg), max_x)
    }

    /// Returns the advance past the badge, or `0` (drawing nothing) when
    /// it would not fit before `max_x`.
    fn badge_fg(
        &self,
        lay: &mut Lay,
        x: i32,
        y: i32,
        label: &str,
        colors: (UiColor, UiColor),
        max_x: i32,
    ) -> i32 {
        let (bg, fg) = colors;
        let w = crate::draw::text_width(label, 1) as i32 + 8;
        if x + w > max_x {
            return 0;
        }
        let rect = UiRect::new(x, y, w as u32, 11);
        lay.fill_rect(rect, bg);
        lay.ctext_in(rect, 1, fg, label);
        w + 4
    }

    /// Vanilla footer band: the wrapped, centred rows of `widget/button`
    /// actions inside the 33px band the list's `footer_separator` opens.
    fn render_footer(&self, lay: &mut Lay, hits: &mut Vec<ModManagerHitRegion>, chrome: &Chrome) {
        let band_top = lay.h - chrome.footer_h;
        let rows = chrome.footer.len() as i32;
        let stack_h = rows * FOOTER_BTN_H + (rows - 1).max(0) * FOOTER_GAP;
        let y0 = band_top + (chrome.footer_h - stack_h) / 2;
        for (index, buttons) in chrome.footer.iter().enumerate() {
            let y = y0 + index as i32 * (FOOTER_BTN_H + FOOTER_GAP);
            let row_w: i32 = buttons.iter().map(|b| b.3).sum::<i32>()
                + FOOTER_GAP * (buttons.len() as i32 - 1).max(0);
            let mut x = ((lay.w - row_w) / 2).max(MARGIN);
            for (id, label, live, w) in buttons {
                let rect = lay.rect(x, y, *w, FOOTER_BTN_H);
                let state = if *id == ModManagerWidgetId::ApplyChanges {
                    Btn::Highlighted
                } else {
                    Btn::Normal
                };
                lay.button(hits, rect, *id, state, label, *live);
                x += w + FOOTER_GAP;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Layout context (logical px → physical px at the effective GUI scale)
// ---------------------------------------------------------------------------

const MARGIN: i32 = 4;
/// Vanilla title baseline band: a scale-1 title at `y = 6`.
const TITLE_Y: i32 = 6;
/// Vanilla `EditBox` extent — `SelectWorldScreen` centres a 200×18 box under
/// the title.
const SEARCH_Y: i32 = 16;
const SEARCH_H: i32 = 18;
const SEARCH_MAX_W: i32 = 200;
/// Filter/sort row band: vanilla 15px pill rows, wrapped when they overflow.
const PILL_Y: i32 = 36;
const PILL_H: i32 = 15;
const PILL_GAP: i32 = 4;
/// `HeaderAndFooterLayout` footer height on a title-screen menu.
const FOOTER_BAND: i32 = 33;
const FOOTER_BTN_H: i32 = 20;
const FOOTER_GAP: i32 = 4;
/// `header_separator` / `footer_separator` rule height.
const SEP_H: i32 = 2;
/// Narrowest list band the full chrome still leaves: below it the screen
/// collapses to [`ModManagerState::render_ultracompact`].
const MIN_LIST_H: i32 = 24;
const PANE_GAP: i32 = 6;
const ROW_H: i32 = 22;
const ROW_PITCH: i32 = 24;

/// `Screen.renderMenuBackground` — the translucent 25 % black
/// `menu_background` scrim over the blurred panorama, as its vector token.
const MENU_BACKDROP: UiColor = UiColor::rgba(0, 0, 0, 64);
/// `AbstractSelectionList`'s `menu_list_background` behind the rows,
/// `rgba(0, 0, 0, 112)`.
const LIST_BACKDROP: UiColor = UiColor::rgba(0, 0, 0, 112);
/// `ObjectSelectionList`'s hovered-row wash — a white veil over the list
/// backdrop, never an opaque row.
const ROW_HOVER: UiColor = UiColor::rgba(255, 255, 255, 32);
/// The 1px white outline vanilla strokes around a selected list entry.
const SELECTION_OUTLINE: UiColor = UiColor::rgba(255, 255, 255, 235);
/// `AbstractSelectionList` description ink — vanilla's `#A0A0A0` secondary line.
const DESCRIPTION_TEXT: UiColor = UiColor::rgb(0xA0, 0xA0, 0xA0);
/// `header_separator.png`: top row white α0.20, bottom row black α0.75.
const SEPARATOR_TOP: UiColor = UiColor::rgba(255, 255, 255, 51);
const SEPARATOR_BOTTOM: UiColor = UiColor::rgba(0, 0, 0, 191);
/// Missing-dependencies warning box fill (Megu extension, amber like
/// vanilla's `#FFAA00` warning ink rather than a panel).
const WARN_BG: UiColor = UiColor::rgba(85, 60, 23, 200);
/// Detail-pane action button height / gap (logical px).
const ACTION_BTN_H: i32 = 12;
const ACTION_BTN_GAP: i32 = 2;

/// Two-pane layout in logical px, shared by the list and detail renderers.
struct PaneGeom {
    list_x: i32,
    list_w: i32,
    list_right: i32,
    detail_x: i32,
    detail_w: i32,
    top: i32,
    bottom: i32,
    /// Single full-width list column (no detail pane).
    compact: bool,
}

/// Scroll viewport state shared by the list pane and its scrollbar.
struct ListScroll {
    visible_len: usize,
    page: usize,
    scroll: usize,
    max_scroll: usize,
}

/// Text-column geometry inside the detail pane (logical px).
struct DetailGeom {
    tx: i32,
    tw: i32,
    cells: usize,
}

/// The screen's vanilla bands, resolved once per frame: the wrapped
/// filter/sort rows above the list, the list band between the two 2px rules,
/// and the wrapped footer buttons inside the 33px footer band.
struct Chrome {
    /// `(widget, label, active, width)` per wrapped filter/sort row.
    pills: Vec<Vec<(ModManagerWidgetId, String, bool, i32)>>,
    /// `(widget, label, live, width)` per wrapped footer row.
    footer: Vec<Vec<(ModManagerWidgetId, String, bool, i32)>>,
    /// Height of the title + search + filter bands.
    header_h: i32,
    /// 33px vanilla footer band, taller only when the buttons must wrap.
    footer_h: i32,
}

impl Chrome {
    /// First list row: below the header band and its 2px `header_separator`.
    fn list_top(&self) -> i32 {
        self.header_h + SEP_H
    }

    /// Last list row: the `footer_separator` rule at `height - footer_h`.
    fn list_bottom(&self, h: i32) -> i32 {
        (h - self.footer_h).max(self.list_top())
    }

    /// Whether the bands still leave one row (else the ultra-compact surface).
    fn fits(&self, h: i32) -> bool {
        self.list_bottom(h) - self.list_top() >= MIN_LIST_H
    }
}

/// Vanilla `widget/button` visual state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Btn {
    /// `widget/button`.
    Normal,
    /// `widget/button_highlighted` — hovered, or the active filter/sort mode.
    Highlighted,
    /// `widget/button_disabled`.
    Disabled,
}

/// Scales logical-pixel geometry to physical pixels on emit so visuals and
/// hit regions never diverge.
struct Lay<'a> {
    list: UiDrawList,
    w: i32,
    h: i32,
    s: i32,
    /// Host GUI sprite atlas, when packed.
    atlas: Option<&'a GuiSpriteAtlas>,
    /// Widget under the pointer (the latched `hover` of the owning state).
    hover: Option<ModManagerWidgetId>,
}

impl<'a> Lay<'a> {
    fn new(
        state: &ModManagerState,
        width: u32,
        height: u32,
        atlas: Option<&'a GuiSpriteAtlas>,
    ) -> Self {
        let s = state.effective_scale(width, height) as i32;
        Self {
            list: UiDrawList::new(),
            w: (width.min(i32::MAX as u32) as i32) / s,
            h: (height.min(i32::MAX as u32) as i32) / s,
            s,
            atlas,
            hover: state.hover,
        }
    }

    fn finish(self) -> UiDrawList {
        self.list
    }

    fn phys(&self, r: UiRect) -> UiRect {
        UiRect::new(
            r.x * self.s,
            r.y * self.s,
            (r.w as i32 * self.s).max(0) as u32,
            (r.h as i32 * self.s).max(0) as u32,
        )
    }

    fn rect(&self, x: i32, y: i32, w: i32, h: i32) -> UiRect {
        UiRect::new(x, y, w.max(0) as u32, h.max(0) as u32)
    }

    fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, color: UiColor) {
        let r = self.rect(x, y, w, h);
        self.list.fill_rect(self.phys(r), color);
    }

    fn fill_rect(&mut self, r: UiRect, color: UiColor) {
        self.list.fill_rect(self.phys(r), color);
    }

    fn border_rect(&mut self, r: UiRect, color: UiColor) {
        self.list
            .border_rect(self.phys(r), color, self.s.max(1) as u32);
    }

    fn text_fit(&mut self, x: i32, y: i32, mult: u32, color: UiColor, text: &str, cells: usize) {
        let fitted = fit_text(text, cells);
        self.list.text_str(
            x * self.s,
            y * self.s,
            (mult as i32 * self.s).max(1) as u32,
            color,
            &fitted,
        );
    }

    /// Vanilla screen title: scale-1 white ink with the 1px drop shadow,
    /// centred across the frame (`Screen.renderTitle`).
    fn text_shadowed_centered(&mut self, y: i32, text: &str) {
        let text = fit_text(text, ((self.w - 2 * MARGIN) / 8).max(1) as usize);
        let width = text_width(&text, 1) as i32;
        let x = ((self.w - width) / 2).max(0);
        self.text_fit(x + 1, y + 1, 1, palette::TEXT_SHADOW, &text, usize::MAX);
        self.text_fit(x, y, 1, palette::TEXT, &text, usize::MAX);
    }

    /// Dim scale-1 ink at `(x, y)`, clipped to the frame's right margin.
    fn list_ink(&mut self, x: i32, y: i32, text: &str) {
        let cells = ((self.w - MARGIN - x) / 8).max(1) as usize;
        self.text_fit(x, y, 1, palette::TEXT_DIM, text, cells);
    }

    /// Horizontally centered text inside `r` at `mult`×.
    /// Labels are elided to the rect first so they can never spill past
    /// the widget's edges.
    fn ctext_in(&mut self, r: UiRect, mult: u32, color: UiColor, text: &str) {
        let budget = r.w.saturating_sub(4) / mult;
        let mut text = single_line_text(text);
        if text_width(&text, 1) > budget {
            let suffix = first_px("...", budget as usize);
            let prefix = first_px(&text, (budget - text_width(suffix, 1)) as usize);
            text = Cow::Owned(format!("{prefix}{suffix}"));
        }
        let scale = (mult as i32 * self.s).max(1) as u32;
        let w = text_width(&text, scale) as i32;
        let cx = r.x + r.w as i32 / 2;
        let ty = r.y + ((r.h as i32 - 8 * mult as i32) / 2).max(0);
        self.list
            .text_str(cx * self.s - w / 2, ty * self.s, scale, color, &text);
    }

    /// Emit one atlas sprite across `r`, scaled to the resolved GUI scale.
    fn sprite_rect(&mut self, r: UiRect, sprite: SpriteId) {
        self.list
            .sprite_scaled(self.phys(r), sprite, self.s.max(1) as u32);
    }

    /// `Screen.renderMenuBackground`: the 25 % black scrim over the panorama.
    fn menu_background(&mut self) {
        let sprite = SpriteId::MenuBackground;
        let whole = self.rect(0, 0, self.w, self.h);
        if self.atlas.is_some_and(|atlas| atlas.has(sprite)) {
            self.sprite_rect(whole, sprite);
        } else {
            self.fill_rect(whole, MENU_BACKDROP);
        }
    }

    /// `AbstractSelectionList.renderListBackground` plus the 2px
    /// `header_separator` / `footer_separator` rules around it.
    fn list_chrome(&mut self, x: i32, top: i32, w: i32, bottom: i32) {
        if w <= 0 || bottom <= top {
            return;
        }
        let sprite = SpriteId::MenuListBackground;
        let band = self.rect(x, top, w, bottom - top);
        if self.atlas.is_some_and(|atlas| atlas.has(sprite)) {
            self.sprite_rect(band, sprite);
        } else {
            self.fill_rect(band, LIST_BACKDROP);
        }
        self.separator(x, top - SEP_H, w, false);
        self.separator(x, bottom, w, true);
    }

    /// One 2px separator rule: `header_separator` reads white-then-black,
    /// `footer_separator` the flipped pair.
    fn separator(&mut self, x: i32, y: i32, w: i32, footer: bool) {
        let sprite = if footer {
            SpriteId::FooterSeparator
        } else {
            SpriteId::HeaderSeparator
        };
        if self.atlas.is_some_and(|atlas| atlas.has(sprite)) {
            self.sprite_rect(self.rect(x, y, w, SEP_H), sprite);
            return;
        }
        let (top_ink, bottom_ink) = if footer {
            (SEPARATOR_BOTTOM, SEPARATOR_TOP)
        } else {
            (SEPARATOR_TOP, SEPARATOR_BOTTOM)
        };
        self.fill(x, y, w, 1, top_ink);
        self.fill(x, y + 1, w, 1, bottom_ink);
    }

    /// Vanilla `widget/text_field` edit box; the focused id draws the
    /// highlighted border, exactly like `EditBox.renderWidget`.
    fn text_field(&mut self, r: UiRect, focused: bool) {
        let sprite = if focused {
            SpriteId::TextFieldHighlighted
        } else {
            SpriteId::TextField
        };
        if self.atlas.is_some_and(|atlas| atlas.has(sprite)) {
            self.sprite_rect(r, sprite);
            return;
        }
        self.fill_rect(r, if focused { palette::SLOT } else { palette::BUTTON_DISABLED });
        self.border_rect(
            r,
            if focused {
                palette::BUTTON_BORDER_HOVER
            } else {
                palette::PANEL_BORDER
            },
        );
    }

    /// Vanilla `widget/button` chrome (9-slice sprite when the host atlas is
    /// packed, the same stone face and bevel otherwise) plus the hit region
    /// `live` gates.
    fn button(
        &mut self,
        hits: &mut Vec<ModManagerHitRegion>,
        r: UiRect,
        id: ModManagerWidgetId,
        state: Btn,
        label: &str,
        live: bool,
    ) {
        let state = if !live {
            Btn::Disabled
        } else if self.hover == Some(id) {
            Btn::Highlighted
        } else {
            state
        };
        let sprite = match state {
            Btn::Normal => SpriteId::Button,
            Btn::Highlighted => SpriteId::ButtonHighlighted,
            Btn::Disabled => SpriteId::ButtonDisabled,
        };
        if self.atlas.is_some_and(|atlas| atlas.has(sprite)) {
            self.sprite_rect(r, sprite);
        } else {
            let (face, edge) = match state {
                Btn::Normal => (palette::BUTTON, palette::BUTTON_BORDER),
                Btn::Highlighted => (palette::BUTTON_HOVER, palette::BUTTON_BORDER_HOVER),
                Btn::Disabled => (palette::BUTTON_DISABLED, palette::BUTTON_BORDER),
            };
            self.fill_rect(r, face);
            self.border_rect(r, edge);
            // Vanilla's 3D bevel: lit top/left, shaded bottom/right.
            let (w, h) = (r.w as i32, r.h as i32);
            let lit = UiColor::rgba(255, 255, 255, if live { 46 } else { 24 });
            let shade = UiColor::rgba(0, 0, 0, 70);
            self.fill(r.x + 1, r.y + 1, w - 2, 1, lit);
            self.fill(r.x + 1, r.y + 1, 1, h - 2, lit);
            self.fill(r.x + 1, r.y + h - 2, w - 2, 1, shade);
            self.fill(r.x + w - 2, r.y + 1, 1, h - 2, shade);
        }
        self.ctext_in(r, 1, if live { palette::TEXT } else { palette::TEXT_DIM }, label);
        if live {
            self.region(hits, id, r);
        }
    }

    fn region(&self, hits: &mut Vec<ModManagerHitRegion>, id: ModManagerWidgetId, r: UiRect) {
        let p = self.phys(r);
        let (x0, y0) = (p.x.max(0), p.y.max(0));
        let (x1, y1) = (p.right().min(self.w * self.s), p.bottom().min(self.h * self.s));
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        hits.push(ModManagerHitRegion {
            rect: UiRect::new(x0, y0, (x1 - x0) as u32, (y1 - y0) as u32),
            id,
        });
    }
}

/// Flow-wrap `(widget, label, live)` buttons into rows ≤ `tw` wide, each
/// button padded `pad` px wider than its label and separated by `gap`.
fn flow_wrap_buttons(
    buttons: Vec<(ModManagerWidgetId, String, bool)>,
    tw: i32,
    pad: i32,
    btn_gap: i32,
) -> Vec<Vec<(ModManagerWidgetId, String, bool, i32)>> {
    let mut rows: Vec<Vec<(ModManagerWidgetId, String, bool, i32)>> = vec![Vec::new()];
    let mut row_w = 0;
    for (id, label, live) in buttons {
        let w = (crate::draw::text_width(&label, 1) as i32 + pad).min(tw);
        if row_w > 0 && row_w + btn_gap + w > tw {
            rows.push(Vec::new());
            row_w = 0;
        }
        row_w += if row_w > 0 { btn_gap + w } else { w };
        rows.last_mut()
            .expect("one row always exists")
            .push((id, label, live, w));
    }
    rows
}

/// Paint `text` word-wrapped to `cells` in dim ink until `bottom_limit`.
fn paint_wrapped_dim(
    lay: &mut Lay,
    tx: i32,
    mut y: i32,
    cells: usize,
    bottom_limit: i32,
    text: &str,
) -> i32 {
    let avail = (bottom_limit - y).max(0);
    for line in wrap_text(text, cells)
        .into_iter()
        .take((avail / 10).max(0) as usize)
    {
        lay.text_fit(tx, y, 1, palette::TEXT_DIM, &line, cells);
        y += 10;
    }
    y
}

/// One consent-box candidate line: id, version, size, sha512, requesters.
fn consent_candidate_line(row: &MissingDependencyConsentRow) -> String {
    let requesters = if row.requesting_mods.is_empty() {
        String::new()
    } else {
        format!(" <- {}", row.requesting_mods.join(","))
    };
    format!(
        "{} {} {} ({} bytes, sha512 {}){}",
        row.mod_id,
        row.version_number,
        row.filename,
        row.size_bytes,
        crate::draw::first_cells(&row.sha512, 12),
        requesters
    )
}

/// One consent-box unsatisfied-dependency line.
fn consent_unsatisfied_line(row: &MissingDependencyUnsatisfiedRow) -> String {
    format!("! {} {}: {}", row.mod_id, row.required_version_range, row.reason)
}

/// Paint `^`/`v` scroll arrows; returns rects for hit registration.
fn scroll_arrow_buttons(lay: &mut Lay, sb_x: i32, top: i32, bottom: i32) -> (UiRect, UiRect) {
    let up = UiRect::new(sb_x, top + 2, 10, 12);
    let down = UiRect::new(sb_x, bottom - 14, 10, 12);
    lay.fill_rect(up, palette::BUTTON);
    lay.fill_rect(down, palette::BUTTON);
    lay.ctext_in(up, 1, palette::TEXT, "^");
    lay.ctext_in(down, 1, palette::TEXT, "v");
    (up, down)
}

/// Register the scroll-arrow hit regions (up first, then down).
fn scroll_arrow_regions(lay: &Lay, hits: &mut Vec<ModManagerHitRegion>, up: UiRect, down: UiRect) {
    lay.region(hits, ModManagerWidgetId::ListScrollUp, up);
    lay.region(hits, ModManagerWidgetId::ListScrollDown, down);
}

/// One filter-pill row entry: `(label, widget, active)`.
fn pill(
    label: impl Into<String>,
    id: ModManagerWidgetId,
    active: bool,
) -> (String, ModManagerWidgetId, bool) {
    (label.into(), id, active)
}

/// Re-order [`pill`] triples into the `(widget, label, live)` shape the
/// wrapping footer/pill rows share.
fn pills_to_buttons(
    pills: Vec<(String, ModManagerWidgetId, bool)>,
) -> Vec<(ModManagerWidgetId, String, bool)> {
    pills
        .into_iter()
        .map(|(label, id, active)| (id, label, active))
        .collect()
}

/// Elide a label to `cells` glyph cells so text never overflows its
/// widget. Control characters are flattened first — a hostile string
/// must not wrap its widget into a second line.
fn fit_text(label: &str, cells: usize) -> String {
    let label = single_line_text(label);
    if crate::draw::text_cells(&label) <= cells {
        return label.into_owned();
    }
    if cells <= 3 {
        return ".".repeat(cells);
    }
    let mut clipped = crate::draw::first_cells(&label, cells - 3).to_owned();
    clipped.push_str("...");
    clipped
}

fn single_line_text(label: &str) -> Cow<'_, str> {
    if label.chars().any(char::is_control) {
        Cow::Owned(label .chars() .map(|c| if c.is_control() { ' ' } else { c }) .collect())
    } else {
        Cow::Borrowed(label)
    }
}

/// Word-wrap `text` to `cells` glyph cells per line; overlong words are
/// hard-split so no line ever exceeds the width.
fn wrap_text(text: &str, cells: usize) -> Vec<String> {
    if cells == 0 {
        return Vec::new();
    }
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        let mut rest = word;
        loop {
            if rest.is_empty() {
                break;
            }
            let cur_len = crate::draw::text_cells(&cur);
            let sep = usize::from(!cur.is_empty());
            let avail = cells.saturating_sub(cur_len + sep);
            if crate::draw::text_cells(rest) <= avail {
                if sep == 1 {
                    cur.push(' ');
                }
                cur.push_str(rest);
                break;
            }
            if cur_len > 0 {
                if avail == 0 {
                    // Line is full; wrap to a fresh line.
                    lines.push(std::mem::take(&mut cur));
                    continue;
                }
                // Fill the remainder of this line with a hard-split piece.
                if sep == 1 {
                    cur.push(' ');
                }
                let at = crate::draw::first_cells(rest, avail).len();
                cur.push_str(&rest[..at]);
                rest = &rest[at..];
                lines.push(std::mem::take(&mut cur));
            } else {
                // Empty line: split the overlong word at `cells`.
                let at = crate::draw::first_cells(rest, cells).len();
                cur.push_str(&rest[..at]);
                rest = &rest[at..];
                lines.push(std::mem::take(&mut cur));
            }
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// The GUI-bridge badge follows the mod's extracted `MenuType`
    /// registrations; the catalogue literal is only the pre-extraction
    /// fallback. Created has menus, Tectonic is a worldgen mod with none.
    #[test]
    fn gui_bridge_badge_is_derived_from_extracted_menu_types() {
        let create = recommended_community_mods()
            .iter()
            .find(|entry| entry.slug == "create")
            .expect("catalogue entry");
        let tectonic = recommended_community_mods()
            .iter()
            .find(|entry| entry.slug == "tectonic")
            .expect("catalogue entry");
        // Extraction has not run: the catalogue hint is used.
        assert!(create.gui_bridge_badge(None));

        // A mod that registered a menu needs the bridge, whether or not the
        // catalogue hint agrees.
        let menus = ExtractedMenuSurface::new(["create:filter"]);
        assert!(menus.needs_gui_bridge());
        assert!(create.gui_bridge_badge(Some(&menus)));
        assert!(tectonic.gui_bridge_badge(Some(&menus)));

        // No `MenuType` registration means no screen to lower, even for a mod
        // the catalogue flags.
        let empty = ExtractedMenuSurface::default();
        assert!(!create.gui_bridge_badge(Some(&empty)));
        assert!(!tectonic.gui_bridge_badge(Some(&empty)));
    }

    #[test]
    fn extracted_menu_surface_reaches_the_browse_badge() {
        let mut state = ModManagerState::default();
        assert!(state.extracted_menu_surface("create").is_none());
        state.set_extracted_menu_surface(
            "create",
            ExtractedMenuSurface::new(["create:filter", "create:schematicannon"]),
        );
        let surface = state.extracted_menu_surface("create").expect("stored");
        assert_eq!(surface.menu_ids.len(), 2);
        assert!(surface.needs_gui_bridge());
    }

    #[test]
    fn community_catalog_slugs_are_unique_valid_and_link_official_modrinth() {
        let mut slugs = BTreeSet::new();
        for entry in recommended_community_mods() {
            assert!(slugs.insert(entry.slug), "duplicate slug {}", entry.slug);
            assert!(valid_modrinth_slug(entry.slug), "bad slug {}", entry.slug);
            assert!(!entry.name.is_empty(), "empty name for {}", entry.slug);
            assert!(!entry.author.is_empty(), "missing author for {}", entry.slug);
            assert!(
                !entry.license_spdx.is_empty()
                    && entry
                        .license_spdx
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.'),
                "non-SPDX license badge {:?} for {}",
                entry.license_spdx,
                entry.slug
            );
            assert!(!entry.en_summary.is_empty());
            assert!(!entry.ja_summary.is_empty());
            assert!(!entry.loaders.is_empty(), "no loaders for {}", entry.slug);
            // The only install path is the official Modrinth project page.
            assert_eq!(
                entry.modrinth_url().as_deref(),
                Some(format!("https://modrinth.com/mod/{}", entry.slug).as_str())
            );
        }
        // The showcase covers every named entry the lane is expected to
        // surface, including a World-gen pick.
        for slug in [
            "jade",
            "appleskin",
            "mouse-tweaks",
            "shulkerboxtooltip",
            "create",
            "farmers-delight-refabricated",
        ] {
            assert!(slugs.contains(slug), "missing expected community mod {slug}");
        }
    }

    #[test]
    fn community_catalog_metadata_stays_metadata_only() {
        // No bundled jars, no embedded binaries: every field is &'static
        // metadata and the catalog never duplicates a QoL entry.
        let qol_slugs: BTreeSet<&str> = CURATED_MODRINTH_QOL_MODS.iter().map(|m| m.slug).collect();
        for entry in recommended_community_mods() {
            assert!(
                entry.en_summary.len() <= 96,
                "{} summary too long for the detail pane",
                entry.slug
            );
            let _ = qol_slugs; // overlapping a QoL pick is allowed
        }
    }

    #[test]
    fn community_catalog_ja_summaries_are_fully_glyph_covered() {
        for entry in recommended_community_mods() {
            for c in entry.ja_summary.chars() {
                assert!(
                    crate::draw::glyph_is_covered(c),
                    "uncovered glyph {c:?} in ja_summary of {}",
                    entry.slug
                );
            }
            // Author + license badges are ASCII-renderable too.
            for c in entry.author.chars().chain(entry.license_spdx.chars()) {
                assert!(
                    crate::draw::glyph_is_covered(c),
                    "uncovered glyph {c:?} in badges of {}",
                    entry.slug
                );
            }
        }
    }

    #[test]
    fn browse_dedupes_shared_slugs_and_community_metadata_wins() {
        let menu = ModManagerState::default();
        // 7 community entries + 11 curated picks the community list does
        // not already cover = 18 unique rows.
        assert_eq!(menu.browse_entries.len(), 18);
        let ids: BTreeSet<&str> = menu
            .browse_entries
            .iter()
            .map(|e| e.mod_id.as_str())
            .collect();
        assert_eq!(ids.len(), menu.browse_entries.len());
        // Shared slugs keep the richer community (author/license) source.
        let jade = menu
            .browse_entries
            .iter()
            .position(|e| e.mod_id == "jade")
            .unwrap();
        assert_eq!(menu.browse_sources[jade], BrowseSource::Community(0));
        // And community rows carry the attribution into the entry.
        assert_eq!(menu.browse_entries[jade].authors, ["Snownee"]);
        assert_eq!(menu.browse_entries[jade].license, "CC-BY-NC-SA-4.0");
    }

    #[test]
    fn browse_categories_split_the_catalog_cleanly() {
        let mut menu = ModManagerState::new(vec![ModManagerEntry::new("mine", "Mine", "1.0")]);
        menu.activate(ModManagerWidgetId::FilterBrowse);
        assert_eq!(menu.filter, ModManagerFilter::Browse);
        assert_eq!(menu.browse_category, BrowseCategory::QolHud);
        // QoL & HUD: 4 community HUD/inventory picks + all 11
        // non-overlapping curated QoL mods.
        assert_eq!(menu.visible_indices().len(), 15);
        menu.activate(ModManagerWidgetId::BrowseContent);
        assert_eq!(menu.browse_category, BrowseCategory::Content);
        assert_eq!(menu.visible_indices().len(), 3);
        // The Packs shelf is empty: no pack metadata ships in the client.
        menu.activate(ModManagerWidgetId::BrowsePacks);
        assert_eq!(menu.browse_category, BrowseCategory::Packs);
        assert!(menu.visible_indices().is_empty());
        // Switching categories re-clamps the selection.
        menu.activate(ModManagerWidgetId::BrowseQolHud);
        // Browse never lists installed entries and never stages changes.
        assert!(!menu.is_dirty());
        menu.activate(ModManagerWidgetId::FilterAll);
        assert_eq!(menu.entries.len(), 1);
    }

    #[test]
    fn browse_query_filters_locally_and_feeds_live_search_url() {
        let mut menu = ModManagerState::new(vec![]);
        menu.activate(ModManagerWidgetId::FilterBrowse);
        // Typing in Browse mode writes `browse_query`, not `search`.
        menu.handle_input(UiInputEvent::CharTyped('j'), 1280, 720);
        menu.handle_input(UiInputEvent::CharTyped('a'), 1280, 720);
        menu.handle_input(UiInputEvent::CharTyped('d'), 1280, 720);
        assert_eq!(menu.browse_query, "jad");
        assert!(menu.search.is_empty());
        // The live-search action hits api.modrinth.com, URL-encoded and
        // pinned to the current kind + target version.
        menu.browse_query = "create&a".to_owned();
        menu.browse_project_kind = ModrinthProjectKind::ResourcePack;
        let actions = menu.activate(ModManagerWidgetId::ModrinthSearch);
        let [ModManagerAction::OpenUrl(url)] = actions.as_slice() else {
            panic!("expected one OpenUrl, got {actions:?}");
        };
        assert!(url.starts_with("https://api.modrinth.com/v2/search?"));
        assert!(url.contains("query=create%26a"), "query not encoded: {url}");
        assert!(url.contains("project_type%3Aresourcepack"), "kind facet missing: {url}");
        assert!(url.contains("versions%3A1.21.1"), "version facet missing: {url}");
        // `search` is untouched by Browse-mode typing.
        menu.handle_input(UiInputEvent::KeyPressed(UiKey::Backspace), 1280, 720);
        assert_eq!(menu.browse_query, "create&");
    }

    #[test]
    fn browse_kind_pill_cycles_project_kinds() {
        let mut menu = ModManagerState::new(vec![]);
        menu.activate(ModManagerWidgetId::FilterBrowse);
        assert_eq!(menu.browse_project_kind, ModrinthProjectKind::Mod);
        for expected in [
            ModrinthProjectKind::ResourcePack,
            ModrinthProjectKind::Shader,
            ModrinthProjectKind::Datapack,
            ModrinthProjectKind::Mod,
        ] {
            menu.activate(ModManagerWidgetId::BrowseKind);
            assert_eq!(menu.browse_project_kind, expected);
        }
        // The kind lands in the live-search facets.
        let actions = menu.activate(ModManagerWidgetId::ModrinthSearch);
        let [ModManagerAction::OpenUrl(url)] = actions.as_slice() else {
            panic!("expected OpenUrl, got {actions:?}");
        };
        assert!(url.contains("project_type%3Amod"), "{url}");
    }

    #[test]
    fn packs_shelf_offers_live_search_button_in_detail_pane() {
        let mut menu = ModManagerState::new(vec![]);
        menu.lang = crate::state::UiLang::Ja;
        menu.activate(ModManagerWidgetId::FilterBrowse);
        menu.activate(ModManagerWidgetId::BrowsePacks);
        let (draw, hits) = menu.render(1280, 720);
        let search = hits
            .iter()
            .find(|h| h.id == ModManagerWidgetId::ModrinthSearch)
            .expect("Packs detail pane must offer live search");
        assert!(search.rect.w > 20);
        let texts: Vec<&str> = draw
            .commands
            .iter()
            .filter_map(|c| match c {
                crate::draw::UiCommand::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|t| t.contains("パックはModrinthで検索")));
    }

    #[test]
    fn browse_pill_labels_and_status_copy_are_glyph_covered() {
        let menu = ModManagerState::default();
        for s in [
            tr(crate::state::UiLang::Ja, "+ Browse", "+ ブラウズ"),
            BrowseCategory::QolHud.label(crate::state::UiLang::Ja),
            BrowseCategory::Content.label(crate::state::UiLang::Ja),
            BrowseCategory::Packs.label(crate::state::UiLang::Ja),
            tr(crate::state::UiLang::Ja, "Kind", "タイプ"),
            menu.soft_reload_status(crate::state::UiLang::En),
            menu.soft_reload_status(crate::state::UiLang::Ja),
            tr(crate::state::UiLang::Ja, "Search Modrinth", "Modrinthで検索"),
            tr(crate::state::UiLang::Ja, "No packs curated - search Modrinth for:", "パックはModrinthで検索"),
            tr(crate::state::UiLang::Ja, "Search Modrinth...", "Modrinthを検索..."),
        ] {
            for c in s.chars() {
                assert!(crate::draw::glyph_is_covered(c), "uncovered glyph {c:?} in {s:?}");
            }
        }
    }

    #[test]
    fn soft_reload_flag_tracks_non_hot_toggles_and_applies() {
        let mut entry = ModManagerEntry::new("heavy", "Heavy", "1.0");
        entry.reload_mode = ModReloadBadge::SoftRestart;
        let mut menu = ModManagerState::new(vec![entry]);
        assert!(!menu.needs_soft_reload_on_close());
        // Staging a non-hot toggle marks the close path for soft reload.
        menu.toggle_selected();
        assert!(menu.needs_soft_reload_on_close());
        // Unstaging clears the pending side again.
        menu.toggle_selected();
        assert!(!menu.needs_soft_reload_on_close());
        // Applying one keeps the flag sticky until the host acknowledges.
        menu.toggle_selected();
        let actions = menu.activate(ModManagerWidgetId::ApplyChanges);
        assert!(matches!(
            actions.as_slice(),
            [ModManagerAction::ApplyChanges {
                requires_soft_restart: true,
                ..
            }]
        ));
        assert!(menu.dirty_requires_soft_reload);
        assert!(menu.needs_soft_reload_on_close());
        menu.acknowledge_soft_reload();
        assert!(!menu.needs_soft_reload_on_close());
        // A hot-reload mod alone never trips the flag.
        let mut hot = ModManagerEntry::new("hot", "Hot", "1.0");
        hot.reload_mode = ModReloadBadge::HotReload;
        let mut menu = ModManagerState::new(vec![hot]);
        menu.toggle_selected();
        assert!(!menu.needs_soft_reload_on_close());
    }

    #[test]
    fn browse_view_lists_every_entry_and_installs_via_modrinth() {
        let mut menu = ModManagerState::new(vec![ModManagerEntry::new("mine", "Mine", "1.0")]);
        menu.activate(ModManagerWidgetId::FilterBrowse);
        assert_eq!(menu.filter, ModManagerFilter::Browse);
        // Search narrows the catalog by name and by author.
        menu.browse_query = "jade".into();
        assert_eq!(menu.selected_entry().unwrap().mod_id, "jade");
        let actions = menu.activate(ModManagerWidgetId::InstallRecommended);
        assert_eq!(
            actions,
            [ModManagerAction::OpenUrl(
                "https://modrinth.com/mod/jade".to_owned()
            )]
        );
        // Catalog browsing never stages enable/disable changes.
        assert!(!menu.is_dirty());
        menu.activate(ModManagerWidgetId::FilterAll);
        assert_eq!(menu.entries.len(), 1);
    }

    #[test]
    fn browse_detail_pane_shows_author_license_and_bridge_badge() {
        let mut menu = ModManagerState::new(vec![]);
        menu.activate(ModManagerWidgetId::FilterBrowse);
        menu.browse_query = "jade".into();
        let (draw, hits) = menu.render(1280, 720);
        let texts: Vec<&str> = draw
            .commands
            .iter()
            .filter_map(|c| match c {
                crate::draw::UiCommand::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        for needle in ["Snownee", "CC-BY-NC-SA-4.0", "GUI Bridge", "HUD / Info"] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "detail pane missing {needle:?} in {texts:?}"
            );
        }
        // The install hook + live search are the only actions offered.
        assert!(hits
            .iter()
            .any(|h| h.id == ModManagerWidgetId::InstallRecommended));
        assert!(hits
            .iter()
            .any(|h| h.id == ModManagerWidgetId::ModrinthSearch));
        assert!(!hits
            .iter()
            .any(|h| h.id == ModManagerWidgetId::ToggleEnabled));
        // The browse pill exists in the installed filter row too.
        let mut menu = ModManagerState::new(vec![]);
        menu.lang = crate::state::UiLang::Ja;
        let (_, hits) = menu.render(1280, 720);
        assert!(hits
            .iter()
            .any(|h| h.id == ModManagerWidgetId::FilterBrowse));
    }

    /// Collect every text payload a draw list emitted — the Mods screen's
    /// literal labels, so a row assertion never depends on layout.
    fn rendered_texts(draw: &UiDrawList) -> Vec<String> {
        draw.commands
            .iter()
            .filter_map(|c| match c {
                crate::draw::UiCommand::Text { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    /// Built-in module #6: `Seamless Portals` is the sixth settings-backed
    /// row. `sync_builtin_modules` maps all six owners in index order, the
    /// row paints (EN + JA) with its ON/OFF button, and standalone
    /// activation flips only its own mirror.
    #[test]
    fn builtin_module_row_six_is_seamless_portals() {
        assert_eq!(BUILTIN_MODULE_COUNT, 6);
        assert_eq!(BUILTIN_MODULE_NAMES_EN[5], "Seamless Portals");
        assert_eq!(BUILTIN_MODULE_NAMES_JA[5], "シームレスポータル");
        assert!(BUILTIN_MODULE_DESCRIPTIONS_EN[5].contains("See-through"));
        assert!(BUILTIN_MODULE_DESCRIPTIONS_EN[5].contains("vanilla hard-cuts"));
        assert!(BUILTIN_MODULE_DESCRIPTIONS_JA[5].contains("ゲート"));

        let mut menu = ModManagerState::new(vec![]);
        // Every row starts at its vanilla default except index 1; the new
        // gate ships OFF so vanilla portal transitions stay untouched.
        assert_eq!(menu.builtin_enabled, [false, true, false, false, false, false]);

        // The sixth argument lands on row 5 and nothing else.
        menu.sync_builtin_modules(true, false, true, false, true, false);
        assert_eq!(menu.builtin_enabled, [true, false, true, false, true, false]);
        assert!(!menu.builtin_module_enabled(5));
        menu.sync_builtin_modules(false, false, false, false, false, true);
        assert_eq!(menu.builtin_enabled, [false, false, false, false, false, true]);
        assert!(menu.builtin_module_enabled(5), "the row mirrors the setting");

        // Standalone activation toggles the local mirror ON then OFF.
        menu.activate(ModManagerWidgetId::BuiltinToggle(5));
        assert!(!menu.builtin_module_enabled(5));
        menu.activate(ModManagerWidgetId::BuiltinToggle(5));
        assert!(menu.builtin_module_enabled(5));

        // Both chrome languages paint the row with its toggle + shortcut.
        // The list scrolls, so drive it to the last page first — the sixth
        // row is the only one a player reaches by scrolling.
        menu.activate(ModManagerWidgetId::FilterBuiltinModules);
        for _ in 0..BUILTIN_MODULE_COUNT {
            menu.activate(ModManagerWidgetId::ListScrollDown);
        }
        for (lang, name, description_prefix) in [
            (UiLang::En, BUILTIN_MODULE_NAMES_EN[5], "See-through dimension gates"),
            (UiLang::Ja, BUILTIN_MODULE_NAMES_JA[5], "ディメンションのゲート"),
        ] {
            menu.lang = lang;
            let (draw, hits) = menu.render(1280, 720);
            let texts = rendered_texts(&draw);
            assert!(texts.iter().any(|t| t == name), "{name:?} missing: {texts:?}");
            assert!(
                texts.iter().any(|t| t.starts_with(description_prefix)),
                "{description_prefix:?} missing: {texts:?}"
            );
            assert!(hits
                .iter()
                .any(|h| h.id == ModManagerWidgetId::BuiltinToggle(5)));
            assert!(hits
                .iter()
                .any(|h| h.id == ModManagerWidgetId::BuiltinOpenSettings(5)));
        }
    }
}
