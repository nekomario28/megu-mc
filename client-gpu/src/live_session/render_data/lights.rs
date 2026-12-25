// SPDX-License-Identifier: LGPL-3.0-or-later
//! Per-frame render data: entity entries, shadows, lights, clouds and effects.

use super::*;

/// Namespaced block name of a block-state id — the kernel registry when
/// loaded, else the `BlockTable`'s per-state names (empty in builtin
/// fallback mode, so no names resolve there). Dynamic mod block-state
/// ids at or past the vanilla table resolve through the synced `MRS1`
/// `ClientModRegistry` when one is present.
pub(in crate::live_session) fn state_block_name<'a>(
    world: &'a WorldState,
    mod_registry: Option<&'a ClientModRegistry>,
    state: u32,
) -> Option<&'a str> {
    if let Some(registry) = &world.registry {
        if let Ok(name) = registry.state_name(state) {
            return Some(name);
        }
    }
    if let Some(name) = world.blocks.state_name(state) {
        return Some(name);
    }
    mod_registry.and_then(|registry| registry.block_state_name(state))
}

/// The vanilla `DyeColor` id a stained-glass block state encodes, `None` for
/// every other state.
///
/// `megu_core::dye_and_items` owns the dye-name/family table and the dye
/// registry ids, so this only maps a registry name onto that owner. Results are
/// memoized per state id: a section scan asks the same handful of palette
/// states once per cell, and the name resolution allocates.
pub(in crate::live_session) fn stained_glass_state_dye(
    state: u32,
    world: &WorldState,
    mod_registry: Option<&ClientModRegistry>,
    dye_of: &mut BTreeMap<u32, Option<u32>>,
) -> Option<u32> {
    if let Some(cached) = dye_of.get(&state) {
        return *cached;
    }
    let dye = state_block_name(world, mod_registry, state)
        .map(block_state_base_name)
        .and_then(parse_dye_family_item)
        .and_then(|(color, family)| {
            matches!(
                family,
                DyeFamily::StainedGlass | DyeFamily::StainedGlassPane
            )
            .then_some(u32::from(color.id()))
        });
    dye_of.insert(state, dye);
    dye
}

/// Append the two triangles of one unit-cube face of `block` to `out`, tagged
/// with the dye id the block's glass transmits. `axis` is the face normal's
/// axis and `sign` its direction; the caller has already proven the face is
/// exposed (no same-dye neighbour behind it).
pub(in crate::live_session) fn push_stained_caster_face(
    out: &mut Vec<StainedCasterVertex>,
    block: [i32; 3],
    axis: usize,
    sign: i32,
    dye: u32,
    max_vertices: usize,
) {
    const VERTICES_PER_FACE: usize = 6;
    if out.len() + VERTICES_PER_FACE > max_vertices {
        return;
    }
    let axis = axis.min(2);
    let u_axis = (axis + 1) % 3;
    let v_axis = (axis + 2) % 3;
    let plane = if sign > 0 { 1.0 } else { 0.0 };
    let corner = |u: f32, v: f32| {
        let mut point = block.map(|value| value as f32);
        point[axis] += plane;
        point[u_axis] += u;
        point[v_axis] += v;
        point
    };
    let quad = [
        corner(0.0, 0.0),
        corner(1.0, 0.0),
        corner(1.0, 1.0),
        corner(0.0, 1.0),
    ];
    for position in [quad[0], quad[1], quad[2], quad[0], quad[2], quad[3]] {
        out.push(StainedCasterVertex {
            position,
            color_idx: dye,
        });
    }
}

/// Point-light capacity of the WGSL `DynamicLights` UBO — the hard
/// ceiling every frame's gameplay light list is truncated to before it
/// merges with the server VFX1 lights on the same binding.
pub const MAX_DYNAMIC_LIGHTS: usize = 64;

/// One resolved dynamic-light material: linear color temperature, reach
/// and peak intensity, plus the depth of the organic sinusoidal flicker
/// applied per frame (`0.0` = steady emitters — lanterns, crystals).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DynamicLightSpec {
    /// Linear-space color temperature of the emitter.
    pub rgb: [f32; 3],
    /// Falloff reach in blocks (the UBO's `position_radius.w`).
    pub radius: f32,
    /// Peak brightness multiplier (the UBO's `color_intensity.w`).
    pub intensity: f32,
    /// `±` fraction of `intensity` the per-tick sine flicker sweeps.
    pub flicker: f32,
}

/// Map a resolved universal emitter back to the compact
/// [`DynamicLightSpec`] material summary [`item_dynamic_light_spec`]
/// returns: the `flicker` field carries the modulation depth
/// (`OpenFlame`/`SignalPulse` amplitude, `0.0` for steady emitters).
pub(in crate::live_session) fn spec_from_emitter(
    emitter: &ResolvedLightEmitter,
) -> DynamicLightSpec {
    DynamicLightSpec {
        rgb: emitter.rgb,
        radius: emitter.radius,
        intensity: emitter.intensity,
        flicker: match emitter.modulation {
            LightModulation::Steady => 0.0,
            LightModulation::OpenFlame { flicker_amplitude } => flicker_amplitude,
            LightModulation::SignalPulse { amplitude, .. } => amplitude,
        },
    }
}

/// Vanilla entity-type path -> declared light level for luminous mobs
/// and projectiles the shared resolver's vocabulary does not already
/// classify (blazes, magma cubes, glow squids and allays resolve
/// through generic `blaze`/`magma`/`glow`/`allay` tokens on their own).
pub(in crate::live_session) const VANILLA_ENTITY_LIGHT_LEVELS: &[(&str, u8)] = &[
    ("blaze", 14),
    ("magma_cube", 9),
    ("fireball", 15),
    ("dragon_fireball", 15),
    ("small_fireball", 10),
    ("end_crystal", 11),
    ("spectral_arrow", 9),
    ("glow_squid", 10),
];

pub(in crate::live_session) fn vanilla_entity_light_level(rig_name: &str) -> Option<u8> {
    let path = rig_name.rsplit(':').next().unwrap_or(rig_name);
    VANILLA_ENTITY_LIGHT_LEVELS
        .iter()
        .find(|(name, _)| *name == path)
        .map(|(_, level)| *level)
}

/// Universal held/dropped item -> dynamic point light: every vanilla,
/// redstone and modded item resolves through
/// [`resolve_item_light_emitter`]'s data-driven spectrum/material
/// inference (zero per-mod tables). `item_name` accepts
/// `minecraft:torch` and bare `torch` alike; `declared_light_level` is the
/// stack's own declared luminance, which
/// [`LiveSession::declared_item_light_level`] reads from the loaded block
/// registry — this function holds no content of its own. `submerged`
/// quenches open flames (torches and campfires drown — enclosed lanterns and
/// carved pumpkins keep burning underwater, matching vanilla block
/// behavior). Returns `None` for non-glowing items and for emitters that
/// quench.
pub fn item_dynamic_light_spec(
    item_name: &str,
    declared_light_level: Option<u8>,
    submerged: bool,
) -> Option<DynamicLightSpec> {
    let emitter = resolve_item_light_emitter(item_name, declared_light_level, None, submerged)?;
    if emitter.quenches_underwater {
        return None;
    }
    Some(spec_from_emitter(&emitter))
}

/// `radius * intensity` reach-power heuristic used to pick the single
/// brightest candidate when one anchor offers several light sources
/// (mainhand vs offhand, mob glow vs held torch).
pub(in crate::live_session) fn brightest_emitter(
    a: Option<ResolvedLightEmitter>,
    b: Option<ResolvedLightEmitter>,
) -> Option<ResolvedLightEmitter> {
    let power = |e: &ResolvedLightEmitter| e.radius * e.intensity;
    match (a, b) {
        (Some(x), Some(y)) => Some(if power(&x) >= power(&y) { x } else { y }),
        (x, None) => x,
        (None, y) => y,
    }
}

/// Half-extent (blocks) of the placed luminous-block scan box —
/// `(2*8+1)^3` = 4,913 `get_block_state` reads per call, each a cheap
/// palette lookup that short-circuits before any resolver work.
pub(in crate::live_session) const PLACED_LIGHT_SCAN_RADIUS: i32 = 8;

/// Names of the redstone signal components whose registry luminance is
/// `0` in every state — wire, repeater, comparator and observer have no
/// `lit` luminance variants, so the scan cannot gate them on
/// `facts.luminance` the way lamps/torches/ores/bulbs are gated (their
/// lit states all carry `luminance > 0`). These are the only names the
/// scan feeds a synthesized `powered` property to; every other
/// luminance-0 cell is skipped before resolver work. Token-matched so
/// modded `*_wire`/`*_repeater`/`*_comparator`/`*_observer` names join
/// automatically.
pub(in crate::live_session) fn is_always_dark_signal_block(block_id: &str) -> bool {
    let path = block_state_base_name(block_id)
        .rsplit(':')
        .next()
        .unwrap_or(block_id);
    path.split('_')
        .any(|token| matches!(token, "wire" | "repeater" | "comparator" | "observer"))
}

/// One fully-resolved placed-block light inside the ±8 scan box. The
/// block-state-derived fields (world position, emitter, flicker phase)
/// freeze at scan time; only [`evaluate_modulated_intensity`] and the
/// camera distance re-run on the cached path, so steady-state frames
/// cost zero block/registry lookups.
#[derive(Clone, Copy, Debug)]
pub(in crate::live_session) struct CachedPlacedLight {
    pub(in crate::live_session) pos: [f32; 3],
    pub(in crate::live_session) emitter: ResolvedLightEmitter,
    pub(in crate::live_session) phase: f32,
}

/// Everything besides `tick_time_sec` (flicker re-evaluates every call)
/// and the sub-block camera position (distance re-measures every call)
/// that can change [`LiveSession::placed_block_light_candidates`]'s
/// output. `WorldState::section_mesh_revisions` alone cannot key the
/// cache — they bump only when the mesh lane re-derives artifacts,
/// which a bounded rebuild budget defers past the frame an edit landed
/// on — so the world mutation counters ride along: they bump
/// synchronously on every `apply_block_update*`, `apply_chunk` and
/// column unload, and the per-section `Option<u64>` revisions keep a
/// loaded-rev-0 section distinct from an unloaded (`None`) one.
#[derive(Clone, Default, PartialEq)]
pub(in crate::live_session) struct PlacedLightScanKey {
    /// Camera's integer block coordinate — the ±8 window anchor.
    pub(in crate::live_session) center_block: [i32; 3],
    /// Address of the `Registry` inside `WorldState::registry` —
    /// catches attach/detach of the whole `Option`.
    pub(in crate::live_session) registry_slot_ptr: usize,
    /// Heap pointer into the registry's interned name storage —
    /// catches in-place `Option<Registry>` replacement, which reuses
    /// the same slot address.
    pub(in crate::live_session) registry_name_ptr: usize,
    pub(in crate::live_session) registry_state_count: usize,
    /// `WorldState::state_count` palette bound (session/test reassigns
    /// it next to `registry`).
    pub(in crate::live_session) world_state_count: usize,
    pub(in crate::live_session) block_updates: u64,
    pub(in crate::live_session) chunks_decoded: u64,
    pub(in crate::live_session) chunks_unloaded: u64,
    /// `columns.len()` — catches direct `columns` inserts/removals and
    /// `reset_dimension`'s wholesale clear.
    pub(in crate::live_session) loaded_columns: usize,
    /// Per-section mesh revisions of the (always exactly eight)
    /// sections the ±8 box overlaps, in fixed `sy/sz/sx` scan order.
    pub(in crate::live_session) section_revs: [((i32, i32, i32), Option<u64>); 8],
}

/// Per-frame reused result of the ±8 placed-light scan.
#[derive(Default)]
pub(in crate::live_session) struct PlacedLightScanCache {
    pub(in crate::live_session) key: PlacedLightScanKey,
    pub(in crate::live_session) valid: bool,
    pub(in crate::live_session) entries: Vec<CachedPlacedLight>,
    pub(in crate::live_session) hits: u64,
    pub(in crate::live_session) misses: u64,
}

#[derive(Clone, Default, PartialEq)]
pub(in crate::live_session) struct NatureAmbienceScanKey {
    pub(in crate::live_session) center_block: [i32; 3],
    pub(in crate::live_session) block_table_ptr: usize,
    pub(in crate::live_session) nature_registry_ptr: usize,
    pub(in crate::live_session) state_count: usize,
    pub(in crate::live_session) block_updates: u64,
    pub(in crate::live_session) chunks_decoded: u64,
    pub(in crate::live_session) chunks_unloaded: u64,
    pub(in crate::live_session) loaded_columns: usize,
    pub(in crate::live_session) section_revs: [((i32, i32, i32), Option<u64>); 8],
}

#[derive(Default)]
pub(in crate::live_session) struct NatureAmbienceScanCache {
    pub(in crate::live_session) key: NatureAmbienceScanKey,
    pub(in crate::live_session) valid: bool,
    pub(in crate::live_session) leaf_blocks: Vec<[f32; 3]>,
    pub(in crate::live_session) blossom_blocks: Vec<[f32; 3]>,
    pub(in crate::live_session) evergreen_blocks: Vec<[f32; 3]>,
    pub(in crate::live_session) rain_exposed_water: Vec<[f32; 3]>,
    pub(in crate::live_session) waterfall_bases: Vec<([f32; 3], f32)>,
    pub(in crate::live_session) hits: u64,
    pub(in crate::live_session) misses: u64,
    pub(in crate::live_session) block_reads: u64,
}

/// Per-state resolution memo for one scan pass: `facts`, the
/// always-dark signal classification and the resolver output are all
/// pure functions of `(state, registry)`, so a state repeated across
/// thousands of cells resolves exactly once.
#[derive(Clone, Copy)]
pub(in crate::live_session) struct PlacedStateEval {
    pub(in crate::live_session) emitter: ResolvedLightEmitter,
    pub(in crate::live_session) torch: bool,
    pub(in crate::live_session) wall_torch: bool,
}

/// How one overlapping section supplies block states to the scan.
/// `Skip` covers cells `get_block_state` would answer `None` for
/// (missing column or missing section payload); `Uniform`/`Dense`
/// cover real palettes. Sections wholly outside the dimension's
/// height range fold into `Uniform(0)` upstream, matching
/// `get_block_state`'s out-of-range `Some(0)` air sentinel.
#[derive(Clone, Copy)]
pub(in crate::live_session) enum PlacedSectionStates<'a> {
    Skip,
    Uniform(u32),
    Dense(&'a megu_kernel::PalettedSection),
}

/// The (always exactly two) section coordinates and section-local cell
/// ranges a ±[`PLACED_LIGHT_SCAN_RADIUS`] window covers along one
/// axis: the span `c-8..=c+8` is exactly 17 cells, so the
/// `div_euclid(16)` of its endpoints can only ever be adjacent
/// sections — `(lo_s, lo.rem..=15)` then `(lo_s+1, 0..=hi.rem)`.
pub(in crate::live_session) fn placed_scan_axis(
    c: i32,
) -> [(i32, std::ops::RangeInclusive<i32>); 2] {
    let lo = c.wrapping_sub(PLACED_LIGHT_SCAN_RADIUS);
    let hi = c.wrapping_add(PLACED_LIGHT_SCAN_RADIUS);
    [
        (lo.div_euclid(16), lo.rem_euclid(16)..=15),
        (lo.div_euclid(16).wrapping_add(1), 0..=hi.rem_euclid(16)),
    ]
}

/// Resolve one block state into its cacheable placed-light evaluation
/// (base emitter before the per-cell wall-torch mount adjustment), or
/// `None` when the state cannot emit — the exact gate sequence the
/// uncached per-cell path applied.
pub(in crate::live_session) fn placed_state_eval(
    state: u32,
    registry: &megu_kernel::Registry,
) -> Option<PlacedStateEval> {
    let facts = registry.facts(state).ok()?;
    if facts.is_air != 0 {
        return None;
    }
    let name = registry.state_name(state).unwrap_or_default();
    let signal = is_always_dark_signal_block(name);
    if facts.luminance == 0 && !signal {
        return None;
    }
    // `properties` carries only what the per-state facts table can
    // prove: waterlog status and — for the always-luminance-0 signal
    // components — the `powered` cue the resolver needs (the registry
    // keeps no per-state property strings, so an unpowered wire reads
    // as its faint powered glow).
    let mut props: [(&str, &str); 2] = [("", ""); 2];
    let mut prop_len = 0usize;
    if facts.is_waterlogged != 0 {
        props[prop_len] = ("waterlogged", "true");
        prop_len += 1;
    }
    if signal {
        props[prop_len] = ("powered", "true");
        prop_len += 1;
    }
    let input = BlockLightInput {
        block_id: name,
        properties: &props[..prop_len],
        registry_luminance: facts.luminance,
        texture_rgba: None,
        submerged: facts.is_waterlogged != 0,
    };
    let emitter = resolve_block_light_emitter(&input)?;
    if emitter.quenches_underwater {
        return None;
    }
    Some(PlacedStateEval {
        emitter,
        torch: torch_flame_kind(name).is_some(),
        wall_torch: name.contains("wall"),
    })
}

/// Emit `(dist², light)` pairs for cached placed-light entries with the
/// live `tick_time_sec` and sub-block camera — the per-frame work both
/// the hit and miss paths share.
pub(in crate::live_session) fn push_cached_placed_lights(
    entries: &[CachedPlacedLight],
    camera: [f32; 3],
    tick_time_sec: f32,
    out: &mut Vec<(f32, megu_client_mesh::vfx_engine::DynamicColoredLight)>,
) {
    use megu_client_mesh::vfx_engine::DynamicColoredLight;
    out.reserve(entries.len());
    for entry in entries {
        let intensity = evaluate_modulated_intensity(&entry.emitter, tick_time_sec, entry.phase);
        if !intensity.is_finite() || intensity <= 0.0 {
            continue;
        }
        let delta = [
            entry.pos[0] - camera[0],
            entry.pos[1] - camera[1],
            entry.pos[2] - camera[2],
        ];
        out.push((
            delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2],
            DynamicColoredLight {
                pos: entry.pos,
                rgb: entry.emitter.rgb,
                radius: entry.emitter.radius,
                intensity,
                ttl_ticks: 2,
                priority: 1,
            },
        ));
    }
}

impl LiveSession {
    pub(in crate::live_session) fn update_nature_ambience_sites(&mut self) {
        let center = self.nature_env.origin.map(|v| v.floor() as i32);
        let mut section_revs = [((0, 0, 0), None); 8];
        let mut slot = 0;
        for (sy, _) in placed_scan_axis(center[1]) {
            for (sz, _) in placed_scan_axis(center[2]) {
                for (sx, _) in placed_scan_axis(center[0]) {
                    section_revs[slot] = (
                        (sx, sy, sz),
                        self.world.section_mesh_revision(SectionCoord(sx, sy, sz)),
                    );
                    slot += 1;
                }
            }
        }
        let key = NatureAmbienceScanKey {
            center_block: center,
            block_table_ptr: &self.world.blocks as *const BlockTable as usize,
            nature_registry_ptr: &self.nature_mod_registry as *const NatureModRegistry as usize,
            state_count: self.world.state_count,
            block_updates: self.world.block_updates,
            chunks_decoded: self.world.chunks_decoded,
            chunks_unloaded: self.world.chunks_unloaded,
            loaded_columns: self.world.columns.len(),
            section_revs,
        };
        let mut cache = self.nature_ambience_scan.borrow_mut();
        if cache.valid && cache.key == key {
            cache.hits += 1;
            return;
        }
        let manual_sites = |current: &[[f32; 3]], scanned: &[[f32; 3]]| {
            current
                .iter()
                .copied()
                .filter(|site| !scanned.contains(site))
                .collect::<Vec<_>>()
        };
        let manual_leaves = manual_sites(&self.nature_env.leaf_blocks, &cache.leaf_blocks);
        let manual_blossoms = manual_sites(&self.nature_env.blossom_blocks, &cache.blossom_blocks);
        let manual_evergreens =
            manual_sites(&self.nature_env.evergreen_blocks, &cache.evergreen_blocks);
        let manual_water = manual_sites(
            &self.nature_env.rain_exposed_water,
            &cache.rain_exposed_water,
        );
        let manual_waterfalls: Vec<_> = self
            .nature_env
            .waterfall_bases
            .iter()
            .copied()
            .filter(|site| !cache.waterfall_bases.contains(site))
            .collect();
        {
            cache.misses += 1;
            let [cx, cy, cz] = center;
            let min_y = i64::from(self.world.dimension.min_y);
            let max_y = min_y + i64::from(self.world.dimension.height);
            let min_sy = self.world.dimension.min_section_y();
            let max_sy = min_sy + self.world.dimension.section_count() as i32;
            let mut leaves = Vec::new();
            let mut blossoms = Vec::new();
            let mut evergreens = Vec::new();
            let mut water = Vec::new();
            let waterfalls = Vec::new();
            let mut reads = 0u64;
            for (sy, ys) in placed_scan_axis(cy) {
                for (sz, zs) in placed_scan_axis(cz) {
                    for (sx, xs) in placed_scan_axis(cx) {
                        let Some(section) = (sy >= min_sy && sy < max_sy)
                            .then(|| {
                                self.world
                                    .columns
                                    .get(&(sx, sz))
                                    .and_then(|c| c.sections.get((sy - min_sy) as usize))
                            })
                            .flatten()
                        else {
                            continue;
                        };
                        let uniform = section.palette.uniform_state();
                        if let Some(state) = uniform {
                            let Some(name) = self.world.blocks.state_name(state) else {
                                continue;
                            };
                            let path = block_state_base_name(name)
                                .rsplit(':')
                                .next()
                                .unwrap_or(name);
                            let block_center = |s: i32, r: &std::ops::RangeInclusive<i32>| {
                                s.wrapping_mul(16)
                                    .wrapping_add(8.clamp(*r.start(), *r.end()))
                            };
                            let pos = [
                                block_center(sx, &xs) as f32 + 0.5,
                                block_center(sy, &ys) as f32 + 0.5,
                                block_center(sz, &zs) as f32 + 0.5,
                            ];
                            if path.contains("leaves") {
                                if path.contains("blossom")
                                    || path.contains("sakura")
                                    || path.contains("cherry")
                                {
                                    if blossoms.len() < 256 {
                                        blossoms.push(pos);
                                    }
                                } else if path.contains("spruce")
                                    || path.contains("pine")
                                    || path.contains("conifer")
                                {
                                    if evergreens.len() < 256 {
                                        evergreens.push(pos);
                                    }
                                } else if leaves.len() < 256 {
                                    leaves.push(pos);
                                }
                            }
                            if (path.contains("water")
                                || self.world.blocks.fluid_cell(state).kind.is_some())
                                && water.len() < 256
                            {
                                water.push([pos[0], pos[1] + 0.5, pos[2]]);
                            }
                            // Uniform air/stone and other irrelevant sections
                            // terminate here; uniform emitters contribute one
                            // representative anchor without expanding 4096 cells.
                            continue;
                        }
                        let mut dense = [0u32; SECTION_CELLS];
                        if uniform.is_none() {
                            section.palette.unpack_into(&mut dense);
                        }
                        for ly in ys.clone() {
                            let y = sy.wrapping_mul(16).wrapping_add(ly);
                            if i64::from(y) < min_y || i64::from(y) >= max_y {
                                continue;
                            }
                            for lz in zs.clone() {
                                let z = sz.wrapping_mul(16).wrapping_add(lz);
                                for lx in xs.clone() {
                                    let x = sx.wrapping_mul(16).wrapping_add(lx);
                                    let state = match uniform {
                                        Some(state) => state,
                                        None => {
                                            reads += 1;
                                            dense[section_index(
                                                lx as usize,
                                                ly as usize,
                                                lz as usize,
                                            )]
                                        }
                                    };
                                    let Some(name) = self.world.blocks.state_name(state) else {
                                        continue;
                                    };
                                    let path = block_state_base_name(name)
                                        .rsplit(':')
                                        .next()
                                        .unwrap_or(name);
                                    let pos = [x as f32 + 0.5, y as f32 + 0.5, z as f32 + 0.5];
                                    if path.contains("leaves") {
                                        if path.contains("blossom")
                                            || path.contains("sakura")
                                            || path.contains("cherry")
                                        {
                                            if blossoms.len() < 256 {
                                                blossoms.push(pos);
                                            }
                                        } else if path.contains("spruce")
                                            || path.contains("pine")
                                            || path.contains("conifer")
                                        {
                                            if evergreens.len() < 256 {
                                                evergreens.push(pos);
                                            }
                                        } else if leaves.len() < 256 {
                                            leaves.push(pos);
                                        }
                                    }
                                    if (path.contains("water")
                                        || self.world.blocks.fluid_cell(state).kind.is_some())
                                        && water.len() < 256
                                    {
                                        reads += 1;
                                        let above =
                                            self.world.get_block_state(x, y.saturating_add(1), z);
                                        if above.is_none_or(|sid| self.world.blocks.is_air(sid)) {
                                            water.push([
                                                x as f32 + 0.5,
                                                y as f32 + 1.0,
                                                z as f32 + 0.5,
                                            ]);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            cache.block_reads = cache.block_reads.wrapping_add(reads);
            cache.leaf_blocks = leaves;
            cache.blossom_blocks = blossoms;
            cache.evergreen_blocks = evergreens;
            cache.rain_exposed_water = water;
            cache.waterfall_bases = waterfalls;
            cache.key = key;
            cache.valid = true;
        }
        self.nature_env.leaf_blocks = manual_leaves;
        self.nature_env
            .leaf_blocks
            .extend_from_slice(&cache.leaf_blocks);
        self.nature_env.blossom_blocks = manual_blossoms;
        self.nature_env
            .blossom_blocks
            .extend_from_slice(&cache.blossom_blocks);
        self.nature_env.evergreen_blocks = manual_evergreens;
        self.nature_env
            .evergreen_blocks
            .extend_from_slice(&cache.evergreen_blocks);
        self.nature_env.rain_exposed_water = manual_water;
        self.nature_env
            .rain_exposed_water
            .extend_from_slice(&cache.rain_exposed_water);
        self.nature_env.waterfall_bases = manual_waterfalls;
        self.nature_env
            .waterfall_bases
            .extend_from_slice(&cache.waterfall_bases);
    }

    /// Nature site scan cache telemetry: `(hits, misses, dense state reads)`.
    pub fn nature_ambience_scan_stats(&self) -> (u64, u64, u64) {
        let cache = self.nature_ambience_scan.borrow();
        (cache.hits, cache.misses, cache.block_reads)
    }

    /// Advance the retained nature-ambience particle sim by `dt_sec` using
    /// `nature_env` plus the live `season_ambience`. The pack's own
    /// `enabled`/`nature_ambience` toggles gate spawning, so a default
    /// (vanilla) config ticks existing particles out silently.
    pub fn step_nature_ambience(&mut self, dt_sec: f32) {
        self.update_nature_ambience_sites();
        self.nature_env.season = self.season_ambience;
        tick_nature_ambience(
            &mut self.nature_ambience,
            &self.vanilla_plus_cfg.nature,
            &self.nature_env,
            dt_sec,
        );
    }

    /// Current VFX1 dynamic colored lights for the frame's light UBO.
    pub fn dynamic_colored_lights(&self) -> Vec<megu_client_mesh::vfx_engine::DynamicColoredLight> {
        // The pose's own look vector, not a second derivation of it: this is
        // the same basis `RenderFramePose` hands the camera and the crosshair.
        let forward = self.pose.map_or([0.0, 0.0, 1.0], |p| {
            RenderFramePose::look_vector(p.yaw, p.pitch).map(|axis| axis as f32)
        });
        self.vfx.frame_output(forward).lights
    }

    /// `true` while the local player's eye block contains fluid — quenches
    /// held open-flame dynamic lights and feeds the tactile wetness/drip
    /// tracker (vanilla eye height 1.62 above the feet pose).
    pub fn player_eye_submerged(&self) -> bool {
        self.pose.is_some_and(|pose| {
            self.world
                .fluid_cell_at(
                    pose.feet[0].floor() as i32,
                    (pose.feet[1] + 1.62).floor() as i32,
                    pose.feet[2].floor() as i32,
                )
                .kind
                .is_some()
        })
    }

    /// This frame's gameplay-driven dynamic lights for the 64-light WGSL
    /// UBO: the local player's brightest held emitter (mainhand/offhand,
    /// open flames quenched while the eyes are submerged), remote-entity
    /// held glow from `entity_equipment`, naturally luminous mobs,
    /// burning entities (metadata flag bit `0x01`), spectral-glow
    /// entities (bit `0x40`), dropped glowing item stacks and every
    /// placed luminous block inside an 8-block scan box — all resolved
    /// through the universal `client-port` resolver, intensity-modulated
    /// via [`evaluate_modulated_intensity`], sorted nearest-first to
    /// `camera` and truncated to [`MAX_DYNAMIC_LIGHTS`].
    /// The Video tab `Dynamic Lights` toggle gates this at the call
    /// site (`video.dynamic_lights`), not here — World Effects owns the
    /// nature ambience (leaves/ripples/splashes), never the torch and
    /// entity lights.
    pub fn collect_dynamic_lights(
        &self,
        camera: [f32; 3],
    ) -> Vec<megu_client_mesh::vfx_engine::DynamicColoredLight> {
        use megu_client_mesh::vfx_engine::DynamicColoredLight;
        let tick_time_sec = self.world_time_ticks() as f32 / 20.0;
        let mut candidates: Vec<(f32, DynamicColoredLight)> = Vec::new();
        let mut push = |pos: [f32; 3], emitter: ResolvedLightEmitter, phase: f32| {
            let intensity = evaluate_modulated_intensity(&emitter, tick_time_sec, phase);
            if !intensity.is_finite() || intensity <= 0.0 {
                return;
            }
            let delta = [pos[0] - camera[0], pos[1] - camera[1], pos[2] - camera[2]];
            candidates.push((
                delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2],
                DynamicColoredLight {
                    pos,
                    rgb: emitter.rgb,
                    radius: emitter.radius,
                    intensity,
                    // Rebuilt every frame — a two-tick TTL only matters if
                    // a consumer ever feeds these through the VFX engine.
                    ttl_ticks: 2,
                    priority: 1,
                },
            ));
        };
        // Local player: brightest of mainhand (window-0 container slot
        // 36 + selected hotbar index) and offhand (slot 45), anchored at
        // the held-item flame tip — a hand's width forward and right of
        // the eye at `feet + 1.48`, so a carried torch lights the wall
        // the player faces rather than their own head.
        if let Some(pose) = self.pose {
            let submerged = self.player_eye_submerged();
            let held = [36 + self.hud.selected_slot.min(8) as i32, 45]
                .into_iter()
                .filter_map(|slot| self.player_inventory.get(&slot))
                .filter(|stack| stack.item_id > 0 && stack.count > 0)
                .fold(None, |best, stack| {
                    brightest_emitter(best, self.held_item_emitter(stack, submerged))
                });
            if let Some(emitter) = held {
                // Vanilla convention: yaw 0 faces +z; the horizontal
                // forward/right pair puts the tip slightly ahead and to
                // the player's right hand. Both axes come from the pose's
                // look vector, so the light cannot drift off the view.
                let look = RenderFramePose::look_vector(pose.yaw, 0.0);
                let forward = [look[0], look[2]];
                let right = [-look[2], look[0]];
                push(
                    [
                        (pose.feet[0] + 0.35 * forward[0] + 0.25 * right[0]) as f32,
                        (pose.feet[1] + 1.48) as f32,
                        (pose.feet[2] + 0.35 * forward[1] + 0.25 * right[1]) as f32,
                    ],
                    emitter,
                    0.0,
                );
            }
        }
        // Remote entities: luminous mobs, burning entities, dropped glow
        // items and equipment-held emitters — one light per entity, the
        // brightest candidate winning. The entity's own center-cell fluid
        // check quenches held open flames underwater just like the local
        // player's eye check.
        for (eid, rig, pos, _tracked) in self.entity_render_entries() {
            if Some(eid) == self.player_entity_id {
                continue;
            }
            let center = [
                pos[0] as f32,
                (pos[1] + f64::from(rig.height) * 0.5) as f32,
                pos[2] as f32,
            ];
            let submerged = self
                .world
                .fluid_cell_at(
                    center[0].floor() as i32,
                    center[1].floor() as i32,
                    center[2].floor() as i32,
                )
                .kind
                .is_some();
            let flags = self
                .entity_metadata
                .get(&eid)
                .and_then(|meta| meta.flags)
                .unwrap_or(0);
            let mut emitter = resolve_entity_light_emitter(
                rig.name,
                flags & 0x01 != 0,
                flags & 0x40 != 0,
                vanilla_entity_light_level(rig.name),
                None,
            );
            // `minecraft:item` drops carry their stack in metadata index 8.
            if rig.name == "minecraft:item" {
                emitter = brightest_emitter(
                    emitter,
                    self.entity_metadata
                        .get(&eid)
                        .and_then(|meta| meta.item_stack.as_ref())
                        .and_then(|stack| self.held_item_emitter(stack, submerged)),
                );
            }
            // Vanilla equipment slots 0/1 = mainhand/offhand — remote
            // players and item-carrying mobs glow with what they hold.
            for slot in 0u8..=1 {
                emitter = brightest_emitter(
                    emitter,
                    self.entity_equipment
                        .get(&(eid, slot))
                        .and_then(|stack| self.held_item_emitter(stack, submerged)),
                );
            }
            if let Some(emitter) = emitter {
                // Golden-ratio phase decorrelates the flicker between
                // nearby flames so they never pulse in lockstep.
                push(center, emitter, eid as f32 * 0.618_034);
            }
        }
        // Placed luminous blocks near the camera: every cell reporting
        // `facts.luminance > 0` (vanilla or modded — the registry name
        // feeds the universal token inference) plus powered-looking
        // signal components, resolved through the shared block emitter
        // resolver so modded lamps/conduits glow without a mod table.
        candidates.extend(self.placed_block_light_candidates(camera, tick_time_sec));
        candidates.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        candidates.truncate(MAX_DYNAMIC_LIGHTS);
        candidates.into_iter().map(|(_, light)| light).collect()
    }

    /// Resolve a held/dropped stack into a universal light emitter: the
    /// item's declared luminance comes from
    /// [`Self::declared_item_light_level`] (the loaded block registry), and
    /// the resolver's generic vocabulary is the only other source for a
    /// modded non-block item. Quenched open flames report `None`.
    pub(in crate::live_session) fn held_item_emitter(
        &self,
        stack: &ItemStackComponents,
        submerged: bool,
    ) -> Option<ResolvedLightEmitter> {
        if stack.item_id <= 0 || stack.count <= 0 {
            return None;
        }
        let name = crate::recipe_ingest::item_name_for_id(stack.item_id as u32);
        let declared = self.declared_item_light_level(&name);
        resolve_item_light_emitter(&name, declared, None, submerged)
            .filter(|emitter| !emitter.quenches_underwater)
    }

    /// Declared light level for a held/dropped item id, from the facts
    /// already loaded — never from a per-item table:
    ///
    /// 1. the live block registry's own luminance for the item's block form,
    ///    which covers every vanilla and modded block item alike
    ///    (`minecraft:torch` -> 14, a modded `*:plasma_lamp` -> its own
    ///    `emitLight`);
    /// 2. otherwise the first `_`-separated path segment that names a
    ///    registered block or fluid with a luminance, so a container inherits
    ///    what it holds (`minecraft:lava_bucket` -> `minecraft:lava` = 15);
    /// 3. otherwise `None`. Vanilla defines no held-item luminance to copy,
    ///    so an item-only emitter (a rod, a powder) stays dark instead of
    ///    inventing a level here — the resolver's generic token vocabulary
    ///    still lights glow/gem/crystal-class modded items.
    pub(in crate::live_session) fn declared_item_light_level(&self, item_name: &str) -> Option<u8> {
        let registry = self.world.registry.as_ref()?;
        let block_level = |name: &str| {
            registry
                .default_state(name)
                .ok()
                .and_then(|state| registry.facts(state).ok())
                .map(|facts| facts.luminance)
                .filter(|level| *level > 0)
        };
        if let Some(level) = block_level(item_name) {
            return Some(level);
        }
        let path = item_name.rsplit(':').next().unwrap_or(item_name);
        path.split('_')
            .filter(|segment| !segment.is_empty())
            .find_map(|segment| block_level(&format!("minecraft:{segment}")))
    }

    /// The 8-block Manhattan-free box scan of placed luminous blocks,
    /// served from [`PlacedLightScanCache`]: while the camera stays in
    /// the same block and no overlapping section/block mutation lands,
    /// the frame's only work is re-modulating cached emitters — zero
    /// `get_block_state` palette reads, zero registry lookups, zero
    /// resolver calls. A miss re-scans section-by-section over the
    /// (always exactly eight) overlapping sections: uniform/all-air
    /// sections collapse to a single state evaluation and every
    /// repeated state resolves once through a per-scan memo, so even
    /// the miss path never re-runs `is_always_dark_signal_block` per
    /// cell. Torch families anchor at the exact
    /// [`torch_flame_world_offset`] flame tip (wall torches infer their
    /// mount side from solid neighbors); every other emitter anchors at
    /// the resolver's block-local emission origin.
    pub(in crate::live_session) fn placed_block_light_candidates(
        &self,
        camera: [f32; 3],
        tick_time_sec: f32,
    ) -> Vec<(f32, megu_client_mesh::vfx_engine::DynamicColoredLight)> {
        let mut out = Vec::new();
        if self.world.registry.is_none() {
            return out;
        }
        let center = [
            camera[0].floor() as i32,
            camera[1].floor() as i32,
            camera[2].floor() as i32,
        ];
        let key = self.placed_light_scan_key(center);
        let mut cache = self.placed_light_scan.borrow_mut();
        if cache.valid && cache.key == key {
            cache.hits += 1;
            push_cached_placed_lights(&cache.entries, camera, tick_time_sec, &mut out);
            return out;
        }
        cache.misses += 1;
        let entries = self.scan_placed_lights(center);
        push_cached_placed_lights(&entries, camera, tick_time_sec, &mut out);
        cache.key = key;
        cache.entries = entries;
        cache.valid = true;
        out
    }

    /// `(hits, misses)` for the placed-block light scan cache — proves
    /// the steady-state frame path serves from
    /// [`PlacedLightScanCache`] without touching the world.
    pub fn placed_light_cache_stats(&self) -> (u64, u64) {
        let cache = self.placed_light_scan.borrow();
        (cache.hits, cache.misses)
    }

    /// Build the [`PlacedLightScanKey`] for `center`: the registry
    /// identity, the synchronous world mutation counters and the eight
    /// overlapping sections' mesh revisions.
    pub(in crate::live_session) fn placed_light_scan_key(
        &self,
        center: [i32; 3],
    ) -> PlacedLightScanKey {
        let (slot_ptr, name_ptr, state_count) =
            self.world.registry.as_ref().map_or((0, 0, 0), |registry| {
                (
                    registry as *const megu_kernel::Registry as usize,
                    registry
                        .state_name(0)
                        .ok()
                        .map_or(0usize, |name| name.as_ptr() as usize),
                    registry.state_count(),
                )
            });
        let mut section_revs = [((0, 0, 0), None); 8];
        let mut slot = 0usize;
        for (sy, _) in placed_scan_axis(center[1]) {
            for (sz, _) in placed_scan_axis(center[2]) {
                for (sx, _) in placed_scan_axis(center[0]) {
                    section_revs[slot] = (
                        (sx, sy, sz),
                        self.world.section_mesh_revision(SectionCoord(sx, sy, sz)),
                    );
                    slot += 1;
                }
            }
        }
        PlacedLightScanKey {
            center_block: center,
            registry_slot_ptr: slot_ptr,
            registry_name_ptr: name_ptr,
            registry_state_count: state_count,
            world_state_count: self.world.state_count,
            block_updates: self.world.block_updates,
            chunks_decoded: self.world.chunks_decoded,
            chunks_unloaded: self.world.chunks_unloaded,
            loaded_columns: self.world.columns.len(),
            section_revs,
        }
    }

    /// Re-scan the ±8 box around `center` into frozen
    /// [`CachedPlacedLight`] entries. Iterates sections in `sy/sz/sx`
    /// then cells `ly/lz/lx` order — the same global y-then-z-then-x
    /// sequence the uncached triple loop produced, so candidate order
    /// (and therefore the stable nearest-first sort's tie-breaking in
    /// [`Self::collect_dynamic_lights`]) is bit-identical.
    pub(in crate::live_session) fn scan_placed_lights(
        &self,
        center: [i32; 3],
    ) -> Vec<CachedPlacedLight> {
        let mut entries = Vec::new();
        let Some(registry) = self.world.registry.as_ref() else {
            return entries;
        };
        let [cx, cy, cz] = center;
        // `min_y`/`height` are server-controlled i32s; widen before
        // adding so hostile values cannot overflow.
        let min_y = i64::from(self.world.dimension.min_y);
        let max_y = min_y + i64::from(self.world.dimension.height);
        let min_sy = self.world.dimension.min_section_y();
        let max_sy = min_sy + self.world.dimension.section_count() as i32;
        let mut evals: HashMap<u32, Option<PlacedStateEval>> = HashMap::new();
        for (sy, ys) in placed_scan_axis(cy) {
            for (sz, zs) in placed_scan_axis(cz) {
                for (sx, xs) in placed_scan_axis(cx) {
                    let source = if sy < min_sy || sy >= max_sy {
                        // Wholly outside the dimension's height window:
                        // `get_block_state` answers `Some(0)` for every
                        // cell before any column lookup.
                        PlacedSectionStates::Uniform(0)
                    } else {
                        match self
                            .world
                            .columns
                            .get(&(sx, sz))
                            .and_then(|col| col.sections.get((sy - min_sy) as usize))
                        {
                            Some(sec) => match sec.palette.uniform_state() {
                                Some(state) => PlacedSectionStates::Uniform(state),
                                None => PlacedSectionStates::Dense(&sec.palette),
                            },
                            None => PlacedSectionStates::Skip,
                        }
                    };
                    let mut dense = [0u32; SECTION_CELLS];
                    match source {
                        PlacedSectionStates::Skip => continue,
                        PlacedSectionStates::Uniform(_) => {}
                        PlacedSectionStates::Dense(palette) => {
                            palette.unpack_into(&mut dense);
                        }
                    }
                    for ly in ys.clone() {
                        let y = sy.wrapping_mul(16).wrapping_add(ly);
                        // Mirrors `get_block_state`'s y-window check:
                        // inside it a missing section reads `None`
                        // (skipped upstream), outside it reads the
                        // `Some(0)` air sentinel.
                        let in_dim = i64::from(y) >= min_y && i64::from(y) < max_y;
                        for lz in zs.clone() {
                            let z = sz.wrapping_mul(16).wrapping_add(lz);
                            for lx in xs.clone() {
                                let x = sx.wrapping_mul(16).wrapping_add(lx);
                                let state = if in_dim {
                                    match source {
                                        PlacedSectionStates::Uniform(state) => state,
                                        PlacedSectionStates::Dense(_) => {
                                            dense[section_index(
                                                lx as usize,
                                                ly as usize,
                                                lz as usize,
                                            )]
                                        }
                                        PlacedSectionStates::Skip => unreachable!(),
                                    }
                                } else {
                                    0
                                };
                                let eval = evals
                                    .entry(state)
                                    .or_insert_with(|| placed_state_eval(state, registry));
                                let Some(eval) = eval else {
                                    continue;
                                };
                                let eval = *eval;
                                let mut emitter = eval.emitter;
                                // Torch flames burn at the tip, not the
                                // block origin — the wall mount is a
                                // per-cell neighbor query, so only the
                                // base emitter is memoized.
                                if eval.torch {
                                    let wall_facing = if eval.wall_torch {
                                        self.torch_wall_facing(x, y, z, registry)
                                    } else {
                                        None
                                    };
                                    emitter.local_origin = torch_flame_world_offset(wall_facing);
                                }
                                let pos = [
                                    x as f32 + emitter.local_origin[0],
                                    y as f32 + emitter.local_origin[1],
                                    z as f32 + emitter.local_origin[2],
                                ];
                                // Position-keyed phase keeps neighbours
                                // out of sync.
                                let phase =
                                    (x.wrapping_mul(31) ^ y.wrapping_mul(57) ^ z.wrapping_mul(13))
                                        as f32
                                        * 0.618_034;
                                entries.push(CachedPlacedLight {
                                    pos,
                                    emitter,
                                    phase,
                                });
                            }
                        }
                    }
                }
            }
        }
        entries
    }

    /// Wall-mount inference for `*_wall_torch` cells: the first solid
    /// horizontal neighbour is the wall, and the facing code handed to
    /// [`torch_flame_world_offset`] points the opposite way (`0` north,
    /// `1` south, `2` west, `3` east — the wall torch leans away from
    /// its mount).
    pub(in crate::live_session) fn torch_wall_facing(
        &self,
        x: i32,
        y: i32,
        z: i32,
        registry: &megu_kernel::Registry,
    ) -> Option<u8> {
        // (offset, facing): wall at +x -> faces west(2), -x -> east(3),
        // +z -> north(0), -z -> south(1).
        const MOUNTS: [([i32; 3], u8); 4] = [
            ([1, 0, 0], 2),
            ([-1, 0, 0], 3),
            ([0, 0, 1], 0),
            ([0, 0, -1], 1),
        ];
        MOUNTS.iter().find_map(|(offset, facing)| {
            let solid = self
                .world
                .get_block_state(x + offset[0], y + offset[1], z + offset[2])
                .and_then(|state| registry.facts(state).ok())
                .is_some_and(|facts| facts.blocks_motion != 0 || facts.is_solid_render != 0);
            solid.then_some(*facing)
        })
    }

    /// Collect this scene's stained-glass shadow casters: one unit-cube face
    /// per *exposed* face of every stained-glass block in the loaded columns,
    /// tagged with the vanilla `DyeColor` id the block name encodes.
    ///
    /// `megu_core::dye_and_items` owns the colour/family table, so no dye list
    /// lives here; a face shared with a block of the same dye is interior and
    /// is skipped, which makes a solid window cast only its outer shell.
    ///
    /// Vanilla has no colour-transmission shadow channel — this pass is a Megu
    /// enhancement (`MEGU_STAINED_GLASS_SHADOW_COLOR_WGSL`) and the caller only
    /// runs it on the `MeguNatural` + enhanced-shadow opt-in. Dynamic (modded)
    /// states live in the world's sparse overlay, so they read as the palette's
    /// air here and cast nothing.
    pub fn stained_glass_casters_into(
        &self,
        out: &mut Vec<StainedCasterVertex>,
        max_vertices: usize,
    ) {
        out.clear();
        let world = &self.world;
        let registry = self.mod_registry.as_ref();
        let min_section = world.dimension.min_section_y();
        // `EDGE` is a `usize` in `client-port`; the neighbour walk is signed.
        let edge = i32::try_from(EDGE).unwrap_or(16);
        // One name resolution per distinct state — a section scan asks the same
        // handful of palette states once per cell.
        let mut dye_of: BTreeMap<u32, Option<u32>> = BTreeMap::new();
        // Reuse the last chunk column across the boundary probes instead of
        // re-hashing the column map per cell.
        let mut column_cache = None;
        for (&(cx, cz), column) in &world.columns {
            for (index, section) in column.sections.iter().enumerate() {
                if out.len() >= max_vertices {
                    return;
                }
                // Palette-level gate: a section whose palette holds no
                // stained-glass state skips the 4096-cell scan entirely. A
                // `Direct` palette answers `true` and falls through to the
                // scan, which is the conservative direction.
                if !section.palette.any_palette_entry(|state| {
                    stained_glass_state_dye(state, world, registry, &mut dye_of).is_some()
                }) {
                    continue;
                }
                let Ok(section_y) = i32::try_from(index) else {
                    continue;
                };
                let base_y = min_section.saturating_add(section_y).saturating_mul(16);
                for ly in 0..EDGE {
                    for lz in 0..EDGE {
                        for lx in 0..EDGE {
                            let Ok(state) = section.palette.get(section_index(lx, ly, lz)) else {
                                continue;
                            };
                            let Some(dye) =
                                stained_glass_state_dye(state, world, registry, &mut dye_of)
                            else {
                                continue;
                            };
                            let block = [
                                cx.saturating_mul(16).saturating_add(lx as i32),
                                base_y.saturating_add(ly as i32),
                                cz.saturating_mul(16).saturating_add(lz as i32),
                            ];
                            for axis in 0..3 {
                                for sign in [-1i32, 1] {
                                    // An in-section neighbour reads this
                                    // palette directly; only the section's six
                                    // outer shells pay a world probe.
                                    let mut local = [lx as i32, ly as i32, lz as i32];
                                    local[axis] += sign;
                                    let neighbor_dye =
                                        if local.iter().all(|value| (0..edge).contains(value)) {
                                            let cell = section_index(
                                                local[0] as usize,
                                                local[1] as usize,
                                                local[2] as usize,
                                            );
                                            section.palette.get(cell).ok().and_then(|state| {
                                                stained_glass_state_dye(
                                                    state,
                                                    world,
                                                    registry,
                                                    &mut dye_of,
                                                )
                                            })
                                        } else {
                                            let mut neighbor = block;
                                            neighbor[axis] = neighbor[axis].saturating_add(sign);
                                            world
                                                .get_block_state_column_cached(
                                                    neighbor[0],
                                                    neighbor[1],
                                                    neighbor[2],
                                                    &mut column_cache,
                                                )
                                                .and_then(|neighbor_state| {
                                                    stained_glass_state_dye(
                                                        neighbor_state,
                                                        world,
                                                        registry,
                                                        &mut dye_of,
                                                    )
                                                })
                                        };
                                    // A face backed by the same dye is interior:
                                    // a solid window casts only its shell.
                                    if neighbor_dye == Some(dye) {
                                        continue;
                                    }
                                    push_stained_caster_face(
                                        out,
                                        block,
                                        axis,
                                        sign,
                                        dye,
                                        max_vertices,
                                    );
                                    if out.len() >= max_vertices {
                                        return;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
