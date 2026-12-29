// SPDX-License-Identifier: LGPL-3.0-or-later
//! Clean-room loader for visual assets not covered by the GUI sprite atlas.
//!
//! Assets are decoded from the player's own client JAR and resource packs
//! directly in memory. Later resource packs override earlier layers. Missing
//! entries use deterministic generated RGBA placeholders; no Mojang bytes are
//! included in this crate.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::title_branding::RgbaImage;
use crate::vanilla_jar::{
    AssetLayer, MAX_DECODED_RGBA_BYTES, check_png_budget, decode_asset_png, prioritized_packs,
};
use crate::world_facts;

const ASSET_PREFIX: &str = "assets/minecraft/textures/";
const MAX_TEXTURE_BYTES: usize = 8 * 1024 * 1024;
const MAX_TEXTURES: usize = 4096;

const EMPTY_SLOTS: &[(&str, &str)] = &[
    ("armor", "item/empty_armor_slot_chestplate.png"),
    ("helmet", "item/empty_armor_slot_helmet.png"),
    ("chestplate", "item/empty_armor_slot_chestplate.png"),
    ("leggings", "item/empty_armor_slot_leggings.png"),
    ("boots", "item/empty_armor_slot_boots.png"),
    ("shield", "item/empty_armor_slot_shield.png"),
    (
        "smithing_template",
        "item/empty_slot_smithing_template_armor_trim.png",
    ),
    (
        "smithing_template_netherite_upgrade",
        "item/empty_slot_smithing_template_netherite_upgrade.png",
    ),
    ("loom", "gui/sprites/container/loom/banner_slot.png"),
    ("loom_banner", "gui/sprites/container/loom/banner_slot.png"),
    ("loom_dye", "gui/sprites/container/loom/dye_slot.png"),
    (
        "loom_pattern",
        "gui/sprites/container/loom/pattern_slot.png",
    ),
];

// Brewing stand bottle and fuel silhouettes are drawn into the screen sheet.
const BREWING_SHEET: &str = "gui/container/brewing_stand.png";
const BREWING_SLOTS: &[(&str, u32, u32)] = &[("brewing_stand", 56, 51), ("brewing_fuel", 17, 17)];

/// Provenance of one entry stored in [`VanillaAtlasExtras`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtlasExtraSource {
    /// Decoded from a resource pack or the client JAR.
    Loaded,
    /// Deterministic placeholder synthesized by [`VanillaAtlasExtras::fallback`].
    ProceduralFallback,
}

/// Loaded sprite collection. Images are keyed by their path below the
/// `textures/` directory, including the `.png` suffix.
#[derive(Clone, Debug, Default)]
pub struct VanillaAtlasExtras {
    images: BTreeMap<String, RgbaImage>,
    loaded_paths: BTreeMap<String, ()>,
    /// Per-layer and per-batch load diagnostics: unreadable archives,
    /// rejected textures, and the procedural-placeholder census. The
    /// observable record AGENTS.md requires for the fallback path.
    pub notes: Vec<String>,
}

impl VanillaAtlasExtras {
    /// Loads all recognized sprites. Resource-pack paths are in ascending
    /// priority order; unpacked directories and ZIP/JAR archives are accepted.
    pub fn load(jar_path: Option<&Path>, resource_packs: &[PathBuf]) -> Self {
        let mut out = Self::fallback();
        let mut remaining = MAX_DECODED_RGBA_BYTES;
        for pack in prioritized_packs(resource_packs).iter().rev() {
            out.fold_layer(pack, true, &mut remaining);
        }
        match jar_path {
            Some(path) => out.fold_layer(path, false, &mut remaining),
            None => out.notes.push(
                "no client JAR supplied; atlas-extra textures come from resource \
                 packs or procedural placeholders"
                    .to_owned(),
            ),
        }
        if out.loaded_paths.is_empty() {
            out.notes.push(format!(
                "no archive supplied atlas-extra textures; all {} catalogued \
                 entries are procedural placeholders",
                out.images.len()
            ));
        } else if out.fallback_count() > 0 {
            out.notes.push(format!(
                "{} of {} atlas-extra textures unresolved; procedural \
                 placeholders shown (map decorations, banners, trims, \
                 mob-effect icons, paintings)",
                out.fallback_count(),
                out.images.len()
            ));
        }
        out
    }

    /// Procedural, deterministic defaults for every catalogued family.
    ///
    /// The catalogue is the jar's own, not a list here: every
    /// `SpriteSourceList` member in `assets/vanilla_graphics_facts_1211.json`'s
    /// `atlas_sources` that this loader recognises ([`asset_key`]) gets a
    /// placeholder, so a painting, effect icon, banner pattern or atlas-only
    /// HUD sprite a later Vanilla version adds appears without a source edit.
    /// The armor-trim material palettes are that atlas's
    /// `paletted_permutations` suffix list.
    ///
    /// Without the artifact the loader answers only the structural families
    /// below and reports the gap once: no invented catalogue stands in for a
    /// sprite list the jar never shipped.
    pub fn fallback() -> Self {
        let mut out = Self::default();
        let mut catalogued = 0usize;
        for (_atlas, members) in world_facts::atlases() {
            for member in members {
                let name = format!("{ASSET_PREFIX}{member}.png");
                let Some(key) = asset_key(&name) else {
                    continue;
                };
                if out.images.contains_key(key) {
                    continue;
                }
                out.images.insert(key.to_owned(), procedural(member));
                catalogued += 1;
            }
        }
        if catalogued == 0 {
            report_missing_atlas_catalogue();
        }
        let mut add = |key: String, seed: &str| {
            out.images.insert(key, procedural(seed));
        };
        // Map backgrounds are their own members (`textures/map/`), not sprites
        // of the map-decoration atlas.
        add("map/map_background.png".into(), "map_background");
        add(
            "map/map_background_checkerboard.png".into(),
            "map_checkerboard",
        );
        // The trim base palette every material permutation recolours.
        add(
            "trims/color_palettes/trim_palette.png".into(),
            "trim_palette",
        );
        for material in world_facts::atlas_permutations("armor_trims") {
            add(format!("trims/color_palettes/{material}.png"), material);
        }
        // Armor-trim *models* (`trims/models/armor/<pattern>[_leggings].png`) are
        // bound by the trim model pipeline, not by an atlas member, so
        // `atlas_sources` cannot enumerate them; their ids come from the
        // extracted `trim_patterns` section of `vanilla_world_facts_1211.json`.
        for id in world_facts::trim_patterns() {
            for suffix in ["", "_leggings"] {
                add(format!("trims/models/armor/{id}{suffix}.png"), id);
            }
        }
        // Empty-slot silhouettes are container `item/` members and
        // `container/loom/` GUI sprites, neither of which `atlas_sources`
        // enumerates (`blocks` omits its sprite lists, and the loom slots are
        // container chrome this loader keys by slot name).
        for &(id, path) in EMPTY_SLOTS {
            add(path.to_owned(), id);
        }
        for &(id, _, _) in BREWING_SLOTS {
            add(id.to_owned(), id);
        }
        out
    }

    /// Returns the painting image by normalized vanilla painting id.
    pub fn painting(&self, id: &str) -> Option<&RgbaImage> {
        self.get(&format!("painting/{}.png", normalize(id)))
    }
    /// Returns a status-effect icon.
    pub fn mob_effect(&self, id: &str) -> Option<&RgbaImage> {
        self.get(&format!("mob_effect/{}.png", normalize(id)))
    }
    /// Returns the ordinary map background.
    pub fn map_background(&self) -> Option<&RgbaImage> {
        self.get("map/map_background.png")
    }
    /// Returns a discrete map decoration sprite.
    pub fn map_decoration(&self, id: &str) -> Option<&RgbaImage> {
        let id = normalize(id);
        let id = match id.as_str() {
            "banner" => "white_banner",
            "mansion" => "woodland_mansion",
            "monument" => "ocean_monument",
            id => id,
        };
        self.get(&format!("map/decorations/{id}.png"))
    }
    /// Returns a banner pattern layer by pattern id.
    pub fn banner_pattern(&self, id: &str) -> Option<&RgbaImage> {
        self.get(&format!("entity/banner/{}.png", normalize(id)))
    }
    /// Returns a shield pattern layer by pattern id.
    pub fn shield_pattern(&self, id: &str) -> Option<&RgbaImage> {
        self.get(&format!("entity/shield/{}.png", normalize(id)))
    }
    /// Returns armor trim overlay (`leggings=true` selects leggings model).
    pub fn armor_trim(&self, pattern: &str, leggings: bool) -> Option<&RgbaImage> {
        self.get(&format!(
            "trims/models/armor/{}{}.png",
            normalize(pattern),
            if leggings { "_leggings" } else { "" }
        ))
    }
    /// Returns the trim base palette or a material palette.
    pub fn trim_palette(&self, material: &str) -> Option<&RgbaImage> {
        self.get(&format!("trims/color_palettes/{}.png", normalize(material)))
    }
    /// Returns boss bar background/progress for a color or notched count.
    pub fn boss_bar(&self, color: &str, progress: bool) -> Option<&RgbaImage> {
        let part = if progress { "progress" } else { "background" };
        let key = if let Some(n) = color.strip_prefix("notched_") {
            format!("gui/sprites/boss_bar/notched_{n}_{part}.png")
        } else {
            format!("gui/sprites/boss_bar/{}_{part}.png", normalize(color))
        };
        self.get(&key)
    }
    /// Returns an extended HUD/heart/toast sprite by its path below `gui/sprites/`.
    pub fn hud_extra(&self, id: &str) -> Option<&RgbaImage> {
        self.get(&format!("gui/sprites/{}.png", normalize_path(id)))
    }
    /// Returns an empty-slot silhouette by id.
    pub fn empty_slot_sprite(&self, id: &str) -> Option<&RgbaImage> {
        let id = normalize(id);
        if BREWING_SLOTS.iter().any(|(key, _, _)| *key == id) {
            return self.get(&id);
        }
        EMPTY_SLOTS
            .iter()
            .find(|(key, _)| *key == id)
            .and_then(|(_, path)| self.get(path))
    }
    /// Count of valid images loaded from archives or directories.
    pub fn from_jar_count(&self) -> usize {
        self.loaded_paths.len()
    }
    /// Count of available procedural fallback images.
    pub fn fallback_count(&self) -> usize {
        self.images.len().saturating_sub(self.loaded_paths.len())
    }
    /// Provenance of one sprite key (a path below `textures/`, including `.png`).
    pub fn source_of(&self, key: &str) -> Option<AtlasExtraSource> {
        if self.loaded_paths.contains_key(key) {
            Some(AtlasExtraSource::Loaded)
        } else if self.images.contains_key(key) {
            Some(AtlasExtraSource::ProceduralFallback)
        } else {
            None
        }
    }
    /// Generic texture lookup using a path below `textures/`.
    pub fn texture(&self, relative_path: &str) -> Option<&RgbaImage> {
        self.get(&format!(
            "{}.png",
            normalize_path(relative_path.trim_end_matches(".png"))
        ))
    }

    fn get(&self, key: &str) -> Option<&RgbaImage> {
        self.images.get(key)
    }
    fn fold_layer(&mut self, path: &Path, pack: bool, remaining: &mut usize) {
        let flat = pack && path.is_dir() && !path.join("assets").is_dir();
        let key = |name: &str| {
            if flat {
                let full = format!("{ASSET_PREFIX}{name}");
                asset_key(&full).map(str::to_owned)
            } else {
                asset_key(name).map(str::to_owned)
            }
        };
        let mut layer = match AssetLayer::open(path, pack, |name| key(name).is_some()) {
            Ok(layer) => layer,
            Err(error) => {
                self.notes.push(format!(
                    "{}: atlas-extra layer unreadable: {error}",
                    path.display()
                ));
                return;
            }
        };
        let mut rejected = 0usize;
        for name in layer.names().to_vec() {
            let Some(key) = key(&name) else { continue };
            if self.loaded_paths.len() >= MAX_TEXTURES || self.loaded_paths.contains_key(&key) {
                continue;
            }
            let Ok(bytes) = layer.read(&name, MAX_TEXTURE_BYTES) else {
                rejected += 1;
                continue;
            };
            match decode(&bytes, *remaining) {
                Ok(image) => {
                    *remaining -= image.rgba.len();
                    if key == BREWING_SHEET && !self.insert_brewing_slots(&image, remaining) {
                        rejected += 1;
                        continue;
                    }
                    self.images.insert(key.clone(), image);
                    self.loaded_paths.insert(key, ());
                }
                Err(_) => rejected += 1,
            }
        }
        if rejected > 0 {
            self.notes.push(format!(
                "{}: {rejected} atlas-extra textures unreadable or rejected; \
                 procedural placeholders remain",
                path.display()
            ));
        }
    }
    fn insert_brewing_slots(&mut self, image: &RgbaImage, remaining: &mut usize) -> bool {
        if image.width < 256 || !image.width.is_multiple_of(256) || image.width != image.height {
            return false;
        }
        let scale = image.width / 256;
        let size = 16 * scale;
        let row_bytes = size as usize * 4;
        let slot_bytes = row_bytes * size as usize;
        if slot_bytes * BREWING_SLOTS.len() > *remaining {
            return false;
        }
        for &(name, x, y) in BREWING_SLOTS {
            let mut rgba = Vec::with_capacity(slot_bytes);
            for row in y * scale..y * scale + size {
                let start = (row * image.width + x * scale) as usize * 4;
                rgba.extend_from_slice(&image.rgba[start..start + row_bytes]);
            }
            self.images.insert(
                name.to_owned(),
                RgbaImage {
                    width: size,
                    height: size,
                    rgba,
                },
            );
            self.loaded_paths.insert(name.to_owned(), ());
            *remaining -= slot_bytes;
        }
        true
    }
}

fn asset_key(name: &str) -> Option<&str> {
    if !name.starts_with(ASSET_PREFIX)
        || !name.ends_with(".png")
        || name.contains('\\')
        || name
            .split('/')
            .any(|p| p == ".." || p == "." || p.is_empty())
    {
        return None;
    }
    let key = name.strip_prefix(ASSET_PREFIX)?;
    let recognized = key.starts_with("painting/")
        || key.starts_with("mob_effect/")
        || key.starts_with("map/")
        || key.starts_with("trims/models/armor/")
        || key.starts_with("trims/color_palettes/")
        || key.starts_with("entity/banner/")
        || key.starts_with("entity/shield/")
        || key.starts_with("gui/sprites/boss_bar/")
        || key.starts_with("gui/sprites/hud/")
        || key.starts_with("gui/sprites/toast/")
        || key == BREWING_SHEET
        || key == "font/ascii.png"
        || EMPTY_SLOTS.iter().any(|(_, path)| *path == key);
    recognized.then_some(key)
}

/// One line, once per process: an artifact without `atlas_sources` is a defect
/// — the extended sprites then have no catalogue at all — not a variant, and
/// it is never filled in with a list from this file.
fn report_missing_atlas_catalogue() {
    use std::sync::OnceLock;
    static REPORTED: OnceLock<()> = OnceLock::new();
    if REPORTED.set(()).is_ok() {
        eprintln!(
            "megu-client: atlas extras: {} carries no atlas_sources; painting, effect, map, \
             banner/shield and HUD placeholders are unavailable until it is regenerated with \
             tools/vanilla_graphics_facts.py",
            megu_client::visual_facts::ARTIFACT
        );
    }
}
fn decode(bytes: &[u8], remaining: usize) -> Result<RgbaImage, String> {
    check_png_budget(bytes, remaining)?;
    let (width, height, rgba) = decode_asset_png(bytes)?;
    Ok(RgbaImage {
        width,
        height,
        rgba,
    })
}
fn normalize(id: &str) -> String {
    id.trim().to_ascii_lowercase().replace([' ', '-'], "_")
}
fn normalize_path(id: &str) -> String {
    id.trim()
        .trim_start_matches('/')
        .replace('\\', "/")
        .split('/')
        .filter(|part| !part.is_empty() && *part != "." && *part != "..")
        .collect::<Vec<_>>()
        .join("/")
}
fn procedural(seed: &str) -> RgbaImage {
    let mut hash = 0x811c9dc5u32;
    for byte in seed.bytes() {
        hash = (hash ^ u32::from(byte)).wrapping_mul(0x01000193);
    }
    let a = [
        48 + (hash & 0x7f) as u8,
        48 + ((hash >> 8) & 0x7f) as u8,
        48 + ((hash >> 16) & 0x7f) as u8,
        255,
    ];
    let b = [a[0] / 2, a[1] / 2, a[2] / 2, 255];
    let mut rgba = Vec::with_capacity(16 * 16 * 4);
    for y in 0..16 {
        for x in 0..16 {
            rgba.extend_from_slice(if ((x / 4 + y / 4) & 1) == 0 { &a } else { &b });
        }
    }
    RgbaImage {
        width: 16,
        height: 16,
        rgba,
    }
}

/// Replaces each trim pixel exactly matching one of the eight source palette
/// stops with the material color at that stop. Unmatched pixels are preserved
/// byte-for-byte rather than warped to the nearest stop.
pub fn recolor_armor_trim(
    trim_rgba: &[u8],
    base_palette: &[u8],
    material_palette: &[u8],
) -> Option<Vec<u8>> {
    if !trim_rgba.len().is_multiple_of(4) || base_palette.len() < 32 || material_palette.len() < 32
    {
        return None;
    }
    let mut out = Vec::with_capacity(trim_rgba.len());
    for pixel in trim_rgba.as_chunks::<4>().0 {
        if pixel[3] == 0 {
            out.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        // Vanilla trim permutation is an exact palette replacement, not a
        // nearest-color remap. Unknown/custom pixels survive unchanged.
        let Some(stop) = (0..8).find(|stop| {
            let offset = stop * 4;
            pixel[..3] == base_palette[offset..offset + 3]
        }) else {
            out.extend_from_slice(pixel);
            continue;
        };
        let offset = stop * 4;
        let material = &material_palette[offset..offset + 4];
        let alpha = u16::from(pixel[3]);
        out.extend_from_slice(&material[..3]);
        out.push(((alpha * u16::from(material[3]) + 127) / 255) as u8);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_of_reports_loaded_fallback_and_missing() {
        let mut extras = VanillaAtlasExtras::fallback();
        let bg = "map/map_background.png";
        assert_eq!(
            extras.source_of(bg),
            Some(AtlasExtraSource::ProceduralFallback)
        );
        assert_eq!(extras.source_of("trims/models/armor/nonexistent.png"), None);
        extras.loaded_paths.insert(bg.to_owned(), ());
        assert_eq!(extras.source_of(bg), Some(AtlasExtraSource::Loaded));
    }
}
