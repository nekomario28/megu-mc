// SPDX-License-Identifier: LGPL-3.0-or-later
//! Small shared parsers and vanilla overlay/spawner scalars.

use super::*;

/// `minecraft:`-prefix a bare path, leaving a namespaced id untouched.
pub(in crate::live_session) fn namespaced_id(name: &str) -> Cow<'_, str> {
    if name.contains(':') {
        Cow::Borrowed(name)
    } else {
        Cow::Owned(format!("minecraft:{name}"))
    }
}

/// Block cell adjacent to `pos` on `face` (vanilla `Direction` ordinals
/// 0..=5: down, up, north, south, west, east — anything else leaves the
/// position unchanged).
pub(in crate::live_session) fn adjacent_block_pos(pos: [i32; 3], face: i32) -> [i32; 3] {
    let (dx, dy, dz) = match face {
        0 => (0, -1, 0),
        1 => (0, 1, 0),
        2 => (0, 0, -1),
        3 => (0, 0, 1),
        4 => (-1, 0, 0),
        5 => (1, 0, 0),
        _ => (0, 0, 0),
    };
    [pos[0] + dx, pos[1] + dy, pos[2] + dz]
}

pub(in crate::live_session) fn ground_surface_for_name(name: &str) -> GroundSurfaceKind {
    let name = block_state_base_name(name)
        .rsplit(':')
        .next()
        .unwrap_or(name);
    if name.contains("sand") || name.contains("terracotta") {
        GroundSurfaceKind::Sand
    } else if name.contains("snow") {
        GroundSurfaceKind::Snow
    } else if name.contains("gravel") {
        GroundSurfaceKind::Gravel
    } else if name.contains("mud") || name.contains("clay") {
        GroundSurfaceKind::MudOrShallowWater
    } else if name.contains("leaves") || name.contains("leaf_litter") {
        GroundSurfaceKind::FallenLeaves
    } else {
        GroundSurfaceKind::StoneOrWood
    }
}

pub(in crate::live_session) const COMP_MAX_DAMAGE: i32 = megu_proto::component_ids::MAX_DAMAGE as i32;
pub(in crate::live_session) const COMP_DAMAGE: i32 = megu_proto::component_ids::DAMAGE as i32;
pub(in crate::live_session) const COMP_CUSTOM_NAME: i32 = megu_proto::component_ids::CUSTOM_NAME as i32;
pub(in crate::live_session) const COMP_LORE: i32 = megu_proto::component_ids::LORE as i32;
pub(in crate::live_session) const COMP_ENCHANTMENTS: i32 = megu_proto::component_ids::ENCHANTMENTS as i32;
pub(in crate::live_session) const COMP_ENCHANTMENT_GLINT_OVERRIDE: i32 =
    megu_proto::component_ids::ENCHANTMENT_GLINT_OVERRIDE as i32;
pub(in crate::live_session) const COMP_FOOD: i32 = megu_proto::component_ids::FOOD as i32;
pub(in crate::live_session) const COMP_STORED_ENCHANTMENTS: i32 =
    megu_proto::component_ids::STORED_ENCHANTMENTS as i32;
pub(in crate::live_session) const COMP_DYED_COLOR: i32 = megu_proto::component_ids::DYED_COLOR as i32;

pub(in crate::live_session) const EFFICIENCY_ENCHANTMENT_ID: i32 = 8;

pub(in crate::live_session) const AQUA_AFFINITY_ENCHANTMENT_ID: i32 = 0;

/// Vanilla `ItemStack.hasFoil()` on a decoded 767 component patch.
///
/// Bytecode (1.21.1 client jar, `sha1 30c73b1c…bdef88`): `cuq.x` returns
/// `ENCHANTMENT_GLINT_OVERRIDE` (`kq.t`, component 18) when the stack has it,
/// else `cul.d_` = `cuq.A` = "`ENCHANTMENTS` (`kq.k`, component 9) is not
/// empty". `STORED_ENCHANTMENTS` (`kq.y`, component 23) is **not** part of that
/// predicate — it is read by `EnchantmentHelper`/tooltips only — and the only
/// `isFoil` override in the jar is `CompassItem` (`csy.d_`, "has
/// `LODESTONE_TRACKER`").
///
/// An enchanted book still glints in vanilla because the item *prototype* sets
/// `ENCHANTMENT_GLINT_OVERRIDE = true` (`cut.<clinit>` constructs
/// `EnchantedBookItem` with `kq.t`), and a patch that does not name component
/// 18 inherits its prototype. Megu has no item-prototype component table — that
/// is the missing `tools/vanilla_data` extractor — so component 23 stands in as
/// the per-stack signal for exactly the one item that carries it
/// (`minecraft:enchanted_book`), which reproduces the shipped glint instead of
/// dropping it.
pub fn item_stack_has_foil(stack: &ItemStackComponents) -> bool {
    if stack.item_id <= 0 || stack.count <= 0 {
        return false;
    }
    if let Some(patch) = stack
        .added
        .iter()
        .find(|patch| patch.type_id == COMP_ENCHANTMENT_GLINT_OVERRIDE)
    {
        return patch.data.first().is_some_and(|flag| *flag != 0);
    }
    // No override in the patch: `Item.isFoil` answers, and every component it
    // reads has to survive the patch. A removed override is not a veto — the
    // vanilla fallback simply runs.
    if stack.removed.contains(&COMP_ENCHANTMENTS) {
        return false;
    }
    if stack.added.iter().any(|patch| {
        patch.type_id == COMP_ENCHANTMENTS
            // First payload byte is the entry-count varint: any non-zero value
            // means at least one entry.
            && patch.data.first().is_some_and(|&count| count != 0)
    }) {
        return true;
    }
    !stack.removed.contains(&COMP_STORED_ENCHANTMENTS)
        && stack.added.iter().any(|patch| {
            patch.type_id == COMP_STORED_ENCHANTMENTS
                && patch.data.first().is_some_and(|&count| count != 0)
        })
}

/// Decoded `minecraft:dyed_color` (`int rgb, bool show_in_tooltip`) as linear
/// `0.0..=1.0`, or `None` when the stack carries no dye component.
pub fn item_stack_dyed_tint(stack: &ItemStackComponents) -> Option<[f32; 3]> {
    let patch = stack
        .added
        .iter()
        .find(|patch| patch.type_id == COMP_DYED_COLOR)?;
    let bytes: [u8; 4] = patch.data.get(..4)?.try_into().ok()?;
    let rgb = u32::from_be_bytes(bytes) & 0x00ff_ffff;
    let channel = |shift: u32| ((rgb >> shift) & 0xff) as f32 / 255.0;
    Some([channel(16), channel(8), channel(0)])
}

pub(in crate::live_session) fn component_varint(data: &[u8], pos: &mut usize) -> Option<i32> {
    let (value, len) = megu_core::varint::read_varint_i32(data.get(*pos..)?).ok()?;
    *pos += len;
    Some(value)
}

/// Decode an enchantment level from the component-preserving stack patches.
/// Protocol 767 enchantment registry ids are alphabetical; efficiency is 8
/// and aqua_affinity is 0.
pub(in crate::live_session) fn item_enchantment_level(
    stack: &ItemStackComponents,
    enchantment_id: i32,
) -> i32 {
    for patch in &stack.added {
        if patch.type_id != COMP_ENCHANTMENTS && patch.type_id != COMP_STORED_ENCHANTMENTS {
            continue;
        }
        let mut pos = 0usize;
        let Some(count) = component_varint(&patch.data, &mut pos) else {
            continue;
        };
        for _ in 0..count.clamp(0, 256) {
            let (Some(id), Some(level)) = (
                component_varint(&patch.data, &mut pos),
                component_varint(&patch.data, &mut pos),
            ) else {
                break;
            };
            if id == enchantment_id {
                return level.max(0);
            }
        }
    }
    0
}

pub(in crate::live_session) fn component_patch(
    stack: &ItemStackComponents,
    type_id: i32,
) -> Option<&[u8]> {
    if stack.removed.contains(&type_id) {
        return None;
    }
    stack
        .added
        .iter()
        .find(|patch| patch.type_id == type_id)
        .map(|patch| patch.data.as_slice())
}

pub(in crate::live_session) fn component_varint_value(
    stack: &ItemStackComponents,
    type_id: i32,
) -> Option<i32> {
    let data = component_patch(stack, type_id)?;
    let mut pos = 0usize;
    component_varint(data, &mut pos)
}

pub(in crate::live_session) fn component_text_value(
    stack: &ItemStackComponents,
    type_id: i32,
) -> Option<String> {
    nbt_text(component_patch(stack, type_id)?)
}

pub(in crate::live_session) fn component_lore_values(stack: &ItemStackComponents) -> Vec<String> {
    let Some(data) = component_patch(stack, COMP_LORE) else {
        return Vec::new();
    };
    let mut reader = WireReader::new(data);
    let Ok(count) = reader.read_varint() else {
        return Vec::new();
    };
    let mut lore = Vec::new();
    for _ in 0..count.clamp(0, 256) {
        let before = reader.remaining();
        if before == 0 {
            break;
        }
        // Entries are optional anonymous NBT payloads: a zero byte denotes
        // absent; otherwise decode one component and use the reader's cursor
        // movement to reach the next entry.
        if reader.rest().first() == Some(&0) {
            let _ = reader.take(1);
            continue;
        }
        let Ok(value) = reader.read_nbt() else {
            break;
        };
        let text = value.extract_text();
        if !text.is_empty() {
            lore.push(text);
        }
    }
    lore
}

pub(in crate::live_session) fn item_prototype_max_damage(item_name: &str) -> Option<i32> {
    let path = item_name.rsplit(':').next().unwrap_or(item_name);
    for (tier, durability) in [
        ("netherite", 2031),
        ("diamond", 1561),
        ("iron", 250),
        ("stone", 131),
        ("golden", 32),
        ("wooden", 59),
    ] {
        if path.starts_with(&format!("{tier}_"))
            && ["sword", "pickaxe", "axe", "shovel", "hoe"]
                .iter()
                .any(|kind| path.ends_with(kind))
        {
            return Some(durability);
        }
    }
    for piece in ["helmet", "chestplate", "leggings", "boots"] {
        let Some(material) = path.strip_suffix(&format!("_{piece}")) else {
            continue;
        };
        let multiplier = match material {
            "leather" => 5,
            "chainmail" | "iron" => 15,
            "golden" => 7,
            "diamond" => 33,
            "netherite" => 37,
            _ => return None,
        };
        let base = match piece {
            "helmet" => 11,
            "chestplate" => 16,
            "leggings" => 15,
            _ => 13,
        };
        return Some(multiplier * base);
    }
    let value = match path {
        "shears" => 238,
        "flint_and_steel" | "fishing_rod" | "brush" | "wolf_armor" => 64,
        "carrot_on_a_stick" => 25,
        "warped_fungus_on_a_stick" => 100,
        "bow" => 384,
        "crossbow" => 465,
        "trident" => 250,
        "mace" => 500,
        "elytra" => 432,
        "shield" => 336,
        "turtle_shell" => 275,
        _ => return None,
    };
    Some(value)
}

pub(in crate::live_session) fn live_stack_summary(
    stack: &ItemStackComponents,
) -> Option<LiveHotbarStack> {
    if stack.item_id <= 0 || stack.count <= 0 {
        return None;
    }
    let item_name = crate::recipe_ingest::item_name_for_id(stack.item_id as u32);
    Some(LiveHotbarStack {
        max_damage: component_varint_value(stack, COMP_MAX_DAMAGE)
            .or_else(|| item_prototype_max_damage(&item_name)),
        damage: component_varint_value(stack, COMP_DAMAGE),
        custom_name: component_text_value(stack, COMP_CUSTOM_NAME),
        lore: component_lore_values(stack),
        enchanted: item_stack_has_foil(stack),
        count: stack.count,
        item_name,
    })
}

/// Namespace-agnostic `SurfaceKind` for one resolved block-state name.
///
/// Vanilla owner: `#minecraft:climbable` — the tag `LivingEntity.onClimbable`
/// reads — plus the per-block friction/behaviour classes `megu-kernel`'s
/// [`SurfaceKind`] models (`Slipperiness`, `SlimeBlock`/`HoneyBlock` bounces,
/// cobweb, powder snow). Megu owner: this function, and it owns no name list of
/// its own:
///
/// * climb tag membership comes from [`megu_core::block_flags_lut`], whose
///   `FLAG_CLIMBABLE` bit is the datapack-verbatim `#minecraft:climbable`
///   table (`datapacks/vanilla/data/minecraft/tags/block/climbable.json`);
/// * the tag cannot say *which* of the three climb physics a member uses, so
///   the `Ladder`/`Scaffolding`/`Vine` class — and every non-climb friction
///   family, which is a `Block` override rather than a tag — resolves through
///   the same path-segment rule `client-app`'s `family_surface_kind` applies
///   (CLN-1). Modded analogues therefore classify identically
///   (`create:andesite_ladder`, `foo:brass_scaffolding`,
///   `bar:cave_vines_plant`) without a mod id ever being spelled here.
///
/// Tag-transport debt (shared with CLN-1): the client still has no
/// `update_tags` ingestion, so a modded block that is climbable only through
/// its own `minecraft:climbable` tag data relies on the segment rule; when
/// block tags reach `WorldState` this is the single seam to consult them.
pub(in crate::live_session) fn surface_kind_by_name(name: &str) -> SurfaceKind {
    let path = name.rsplit(':').next().unwrap_or(name);
    let base = path.split('[').next().unwrap_or(path);
    if megu_core::block_flags_lut::classify_name(name) & megu_core::block_flags_lut::FLAG_CLIMBABLE
        != 0
    {
        // The tag's three physical classes: a ladder hangs on any wall, a
        // scaffold lifts, a vine only climbs while pressed against a wall.
        return if any_segment_starts_with(base, "ladder") {
            SurfaceKind::Ladder
        } else if any_segment_starts_with(base, "scaffold") {
            SurfaceKind::Scaffolding
        } else {
            SurfaceKind::Vine
        };
    }
    // Modded analogues of a climbable the tag table does not name.
    if any_segment_starts_with(base, "ladder") {
        SurfaceKind::Ladder
    } else if any_segment_starts_with(base, "scaffold") {
        SurfaceKind::Scaffolding
    } else if has_vine_segment(base) {
        SurfaceKind::Vine
    } else if base.ends_with("blue_ice") {
        SurfaceKind::BlueIce
    } else if base.ends_with("packed_ice") {
        SurfaceKind::PackedIce
    } else if base == "ice" || base.ends_with("_ice") {
        SurfaceKind::Ice
    } else if base.ends_with("slime_block") {
        SurfaceKind::Slime
    } else if base.ends_with("honey_block") {
        SurfaceKind::Honey
    } else if base.ends_with("soul_sand") {
        SurfaceKind::SoulSand
    } else if any_segment_starts_with(base, "cobweb") || base.ends_with("_web") {
        SurfaceKind::Cobweb
    } else if base == "powder_snow" {
        // Vanilla's per-block override with no modded naming convention, so it
        // stays exact (the CLN-1 judgement, kept here for parity with `sim.rs`).
        SurfaceKind::PowderSnow
    } else {
        SurfaceKind::Normal
    }
}

/// Mod-spelling path split: `rope_ladder_top` and `rope-ladder-top` are the
/// same segments (the CLN-1 family rule).
pub(in crate::live_session) fn any_segment_starts_with(path: &str, prefix: &str) -> bool {
    path.split(['_', '-'])
        .any(|segment| segment.starts_with(prefix))
}

/// A whole `vine`/`vines` segment, so `divine` and `vined_wood` stay `Normal`.
pub(in crate::live_session) fn has_vine_segment(path: &str) -> bool {
    path.split(['_', '-'])
        .any(|segment| segment == "vine" || segment == "vines")
}

/// Resolve the vanilla `SurfaceKind` for the block at `pos`.
///
/// The name comes from the same three-tier resolver the kinetic/BER paths use
/// ([`state_block_name`]: version-pack registry, then the `BlockTable`'s own
/// per-state names, then the synced `MRS1` mod registry), so a modded or
/// dynamic block state classifies by its real `namespace:name` instead of
/// falling through to `Normal`. Resolution goes strictly through the loaded
/// block registry (`state_block_name` → `surface_kind_by_name`) with no
/// hardcoded numeric block-state IDs.
pub(in crate::live_session) fn surface_kind(
    world: &WorldState,
    mod_registry: Option<&ClientModRegistry>,
    pos: [i32; 3],
) -> SurfaceKind {
    let Some(state_id) = world.get_block_state(pos[0], pos[1], pos[2]) else {
        return SurfaceKind::Normal;
    };
    state_block_name(world, mod_registry, state_id)
        .map_or(SurfaceKind::Normal, surface_kind_by_name)
}

/// Edge of vanilla's `OverlayTexture` sheet (`gqc`, `private static final int
/// e = 16`).
pub const VANILLA_OVERLAY_TEXTURE_SIZE: u32 = 16;

/// `gqc.a` — the `u` column that carries no white tint (`NO_WHITE_U`).
pub const VANILLA_OVERLAY_NO_WHITE_U: u8 = 0;

/// `gqc.b` — the `v` row a hurt entity samples (`RED_OVERLAY_V`).
pub const VANILLA_OVERLAY_RED_V: u8 = 3;

/// `gqc.c` — the `v` row an unhurt entity samples (`WHITE_OVERLAY_V`).
pub const VANILLA_OVERLAY_WHITE_V: u8 = 10;

/// `gqc.v(boolean)`: a hurt entity reads row 3, everything else row 10.
pub const fn vanilla_overlay_v(hurt: bool) -> u8 {
    if hurt {
        VANILLA_OVERLAY_RED_V
    } else {
        VANILLA_OVERLAY_WHITE_V
    }
}

/// `gqc.u(float)`: `(int)(whiteOverlayProgress * 15.0f)` — truncating, so a
/// progress of `1.0` lands on the last column and anything past it clamps.
pub fn vanilla_overlay_u(white_overlay_progress: f32) -> u8 {
    let scaled = if white_overlay_progress.is_finite() {
        white_overlay_progress.clamp(0.0, 1.0) * 15.0
    } else {
        0.0
    };
    scaled as u8
}

/// `gqc.a(int, int)` — `u | (v << 16)`, the packed overlay UV the entity
/// fragments sample with `texelFetch`.
pub const fn vanilla_overlay_pack(u: u8, v: u8) -> u32 {
    (u as u32) | ((v as u32) << 16)
}

/// `gqc.d` — `NO_OVERLAY` (`pack(0, 10)`), the value that leaves an entity
/// exactly as vanilla's `entity` shader drew it.
pub const VANILLA_OVERLAY_NONE: u32 =
    vanilla_overlay_pack(VANILLA_OVERLAY_NO_WHITE_U, VANILLA_OVERLAY_WHITE_V);

/// Vanilla's `getOverlayCoords` tuple: `pack(u(white_overlay_progress),
/// v(hurt))`.
pub fn vanilla_overlay_coords(hurt: bool, white_overlay_progress: f32) -> u32 {
    vanilla_overlay_pack(
        vanilla_overlay_u(white_overlay_progress),
        vanilla_overlay_v(hurt),
    )
}

/// One texel of the generated `OverlayTexture` sheet, as the RGBA the `entity`
/// fragment stage multiplies its own sample by.
///
/// Vanilla builds the sheet in `gqc`'s constructor rather than loading an
/// image, so the formula *is* the asset: rows `0..8` are `0xB20000FF`
/// (`A=0xB2, R=0xFF` — red at `178/255`) for every column, and rows `8..16`
/// are `0xFFFFFF` with `A = (int)((1 - (u/15)·0.75) · 255)` — white ramping
/// from opaque at column 0 to `63/255` at column 15, which is the creeper
/// flash's fade. Both branches reproduce the constructor exactly.
pub fn vanilla_overlay_texel(u: u8, v: u8) -> [f32; 4] {
    let u = u.min(15);
    if v < 8 {
        // `0xB20000FF` — ABGR, so alpha 0xB2 and red 0xFF.
        [1.0, 0.0, 0.0, 178.0 / 255.0]
    } else {
        let alpha = (((1.0 - (u as f32 / 15.0) * 0.75) * 255.0).clamp(0.0, 255.0)) as u8;
        [1.0, 1.0, 1.0, f32::from(alpha) / 255.0]
    }
}

/// `SpawnerRenderer.renderEntityInSpawner`'s `float f = 0.53125F`.
pub const VANILLA_SPAWNER_MINIATURE_SCALE: f32 = 0.53125;

/// `poseStack.translate(0.5, 0.0, 0.5)` before the spin.
pub const VANILLA_SPAWNER_MINIATURE_ANCHOR: [f32; 3] = [0.5, 0.0, 0.5];

/// `poseStack.translate(0.0, 0.4, 0.0)` after the model is fitted.
pub const VANILLA_SPAWNER_MINIATURE_LIFT: f32 = 0.4;

/// `poseStack.translate(0.0, -0.2, 0.0)` after the spin.
pub const VANILLA_SPAWNER_MINIATURE_DROP: f32 = -0.2;

/// `Axis.XP.rotationDegrees(-30.0F)` — the isometric tilt every spinning
/// spawner miniature is shown at.
pub const VANILLA_SPAWNER_MINIATURE_TILT_DEG: f32 = -30.0;

/// The `* 10.0F` the renderer applies to the lerped spin before
/// `Axis.YP.rotationDegrees`.
pub const VANILLA_SPAWNER_SPIN_DEGREES_PER_UNIT: f32 = 10.0;

/// `SpawnerRenderer`'s fitted scale: `0.53125` unless the model is wider or
/// taller than one block, in which case the base scale divides by the larger
/// dimension so a tall mob still fits inside the cage.
pub fn vanilla_spawner_miniature_scale(bb_width: f32, bb_height: f32) -> f32 {
    let largest = bb_width.max(bb_height);
    if largest.is_finite() && largest > 1.0 {
        VANILLA_SPAWNER_MINIATURE_SCALE / largest
    } else {
        VANILLA_SPAWNER_MINIATURE_SCALE
    }
}

/// `Axis.YP.rotationDegrees((float)Mth.lerp(partialTicks, spinO, spin) * 10F)`
/// in degrees.
///
/// `Mth.lerp(double, double, double)` is `start + (end - start) * delta`, and
/// `BaseSpawner.clientTick` advances the pair, so the miniature keeps turning
/// between ticks instead of stepping once per tick.
pub fn vanilla_spawner_spin_degrees(spin: f64, spin_previous: f64, partial_ticks: f32) -> f32 {
    let delta = f64::from(partial_ticks);
    let lerped = if spin.is_finite() && spin_previous.is_finite() && delta.is_finite() {
        spin_previous + (spin - spin_previous) * delta
    } else {
        spin_previous
    };
    (lerped as f32) * VANILLA_SPAWNER_SPIN_DEGREES_PER_UNIT
}

/// Strips a `minecraft:` namespace, leaving the registry path.
pub(in crate::live_session) fn registry_path(name: &str) -> &str {
    name.split_once(':').map_or(name, |(_, path)| path)
}

/// The item id `minecraft:<path>` has in `items`, if the registry binds it.
pub(in crate::live_session) fn item_id_of(
    items: &megu_proto::table::Registry,
    path: &str,
) -> Option<i32> {
    items
        .id(&format!("minecraft:{path}"))
        .map(|id| i32::try_from(id).unwrap_or(0))
        .filter(|id| *id > 0)
}

/// Drop one trailing `s` — the plural crop block paths (`carrots`,
/// `potatoes`, `beetroots`) against their singular item ids.
pub(in crate::live_session) fn singular(path: &str) -> Option<&str> {
    if let Some(prefix) = path.strip_suffix("oes") {
        if !prefix.is_empty() {
            return Some(&path[..prefix.len() + 1]);
        }
    }
    path.strip_suffix('s')
        .filter(|stripped| !stripped.is_empty())
}

/// The item a middle-click on `block_path` clones.
///
/// Vanilla owner: `BlockState#getCloneItemStack`, whose default is
/// `new ItemStack(this.asItem())`; every other answer here is the *shape* a
/// vanilla block class overrides, resolved through the item registry rather
/// than a copy of it:
///
/// * `<plant>_wall_sign` / `<plant>_wall_hanging_sign` / `<colour>_wall_banner`
///   — `WallSignBlock`/`WallHangingSignBlock`/`WallBannerBlock` have no item of
///   their own (their `asItem()` is air), and the floor-standing block of the
///   same wood/colour is what the player gets;
/// * `wall_<x>` — `WallTorchBlock` (and `wall_redstone_torch`, the soul
///   variant's floor block) likewise clone the standing block;
/// * `redstone_wire`, `tripwire` — `RedStoneWireBlock`/`TripWireBlock` clone the
///   placeable item (`redstone`, `string`) that creates the block;
/// * crops — `CropBlock#getCloneItemStack` answers `getBaseSeedId()`, so the
///   seed shapes are probed *before* the block's own item: `<crop>_seeds`,
///   `<crop-singular>_seeds`, `<stem>_seeds` (`melon_stem`→`melon_seeds`, and
///   the `attached_` twin), then the singular item (`carrots`→`carrot`,
///   `potatoes`→`potato`). `wheat` is both a block and an item, and vanilla
///   hands over `wheat_seeds` — which is why the order matters;
/// * `potted_<x>` — the plant inside the pot, per this lane's brief. Vanilla
///   `FlowerPotBlock#getCloneItemStack` answers the *pot*; the per-plant answer
///   needs a `getCloneItemStack` extractor that does not exist yet, so this is
///   recorded debt rather than parity (`tools/vanilla_world_facts.py` carries no
///   clone-item section);
/// * blocks with no item at all (`water`, `lava`, `fire`) — `None`, because
///   vanilla picks air and adds nothing.
pub fn clone_item_for_block(table: &megu_proto::ProtocolTable, block_path: &str) -> Option<i32> {
    let items = table.registry("minecraft:item")?;
    let path = registry_path(block_path);
    let mut candidates: Vec<Cow<'_, str>> = Vec::with_capacity(9);
    // `CropBlock#getCloneItemStack` answers `getBaseSeedId()`, which is the
    // crop's seed item, not the block's own item: `wheat` is *both* a block and
    // the wheat item, and vanilla hands over `wheat_seeds`, so the seed shapes
    // are probed before the exact item match.
    candidates.push(Cow::Owned(format!("{path}_seeds")));
    if let Some(stem) = singular(path) {
        candidates.push(Cow::Owned(format!("{stem}_seeds")));
    }
    let stem_path = path
        .strip_prefix("attached_")
        .unwrap_or(path)
        .strip_suffix("_stem")
        .unwrap_or(path.strip_prefix("attached_").unwrap_or(path));
    if stem_path != path {
        candidates.push(Cow::Owned(format!("{stem_path}_seeds")));
    }
    // `Block#getCloneItemStack`'s default: the block's own item.
    candidates.push(Cow::Borrowed(path));
    // `WallTorchBlock`/`WallRedstoneTorchBlock`: the standing block.
    if let Some(rest) = path.strip_prefix("wall_") {
        candidates.push(Cow::Borrowed(rest));
    }
    // `FlowerPotBlock`: the plant inside the pot (see the parity note above).
    if let Some(rest) = path.strip_prefix("potted_") {
        candidates.push(Cow::Borrowed(rest));
    }
    for (suffix, replacement) in [
        ("_wall_hanging_sign", "_hanging_sign"),
        ("_wall_sign", "_sign"),
        ("_wall_banner", "_banner"),
        ("_wall_torch", "_torch"),
        ("_wall_skull", "_skull"),
        ("_wall_head", "_head"),
        ("_wall_fan", "_fan"),
    ] {
        if let Some(stem) = path.strip_suffix(suffix) {
            candidates.push(Cow::Owned(format!("{stem}{replacement}")));
        }
    }
    // `RedStoneWireBlock`/`TripWireBlock`: the item that places the block.
    if path == "redstone_wire" {
        candidates.push(Cow::Borrowed("redstone"));
    } else if path == "tripwire" {
        candidates.push(Cow::Borrowed("string"));
    }
    // Plural crop blocks (`carrots`, `potatoes`) against their singular items.
    if let Some(stem) = singular(path) {
        candidates.push(Cow::Owned(stem.to_owned()));
    }
    candidates
        .iter()
        .find_map(|candidate| item_id_of(items, candidate))
}

///   `AbstractMinecart` subtype's own item path matches its entity path
///   (`MinecartChest.getPickResult` → `getDropItem()` → `chest_minecart`);
/// * `<x>_boat` / `<x>_chest_boat` → `oak_<…>`: `Boat.getPickResult` answers the
///   variant's item, and an entity snapshot carries no wood type here, so the
///   vanilla default variant (`BoatEntity.Type.OAK`) is the honest answer;
/// * `leash_knot` → `lead`: the one entity whose item shares no registry path
///   with it (`LeashFenceKnotEntity#getPickResult`), and the one literal here —
///   the pick-result extractor that would publish it as data does not exist, so
///   this is recorded debt rather than a table.
pub fn clone_item_for_entity(table: &megu_proto::ProtocolTable, entity_path: &str) -> Option<i32> {
    let items = table.registry("minecraft:item")?;
    let path = registry_path(entity_path);
    if let Some(id) = item_id_of(items, &format!("{path}_spawn_egg")) {
        return Some(id);
    }
    if let Some(id) = item_id_of(items, path) {
        return Some(id);
    }
    if path == "boat" || path.ends_with("_boat") {
        return item_id_of(items, &format!("oak_{path}"));
    }
    if path == "leash_knot" {
        return item_id_of(items, "lead");
    }
    None
}

/// The mob a `mob_spawner` block entity displays, from its raw NBT.
///
/// Vanilla owner: `BaseSpawner.getOrCreateDisplayEntity`, which builds the
/// miniature from `SpawnData.entity` and falls back to the first
/// `SpawnPotentials` entry. Both spellings are honoured, and a payload that
/// names no entity yields `None` so the lane draws nothing rather than
/// guessing a mob.
pub fn parse_spawner_mob_id(nbt: &[u8]) -> Option<String> {
    if nbt.is_empty() {
        return None;
    }
    let value = WireReader::new(nbt).read_nbt().ok()?;
    let NbtValue::Compound(root) = value else {
        return None;
    };
    // `SpawnData: { entity: { id: "minecraft:zombie" } }`, then the same shape
    // nested one level deeper under `SpawnPotentials: [{ data: { entity } }]`.
    let entity_id = |compound: &std::collections::HashMap<String, NbtValue>| -> Option<String> {
        let NbtValue::Compound(entity) = compound.get("entity")? else {
            return None;
        };
        let NbtValue::String(id) = entity.get("id")? else {
            return None;
        };
        Some(id.clone())
    };
    if let Some(NbtValue::Compound(spawn_data)) = root.get("SpawnData") {
        if let Some(id) = entity_id(spawn_data) {
            return Some(id);
        }
    }
    if let Some(NbtValue::List(potentials)) = root.get("SpawnPotentials") {
        for entry in potentials {
            let NbtValue::Compound(entry) = entry else {
                continue;
            };
            let Some(NbtValue::Compound(data)) = entry.get("data") else {
                continue;
            };
            if let Some(id) = entity_id(data) {
                return Some(id);
            }
        }
    }
    // A 1.21 server may inline the entity instead of wrapping it in
    // `SpawnData`; the display entity is then the top-level `entity`.
    entity_id(&root)
}
