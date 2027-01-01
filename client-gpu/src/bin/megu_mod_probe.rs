// SPDX-License-Identifier: LGPL-3.0-or-later
//! Real-crate Generic Mod Parity Probe (`megu_mod_probe`).
//!
//! Exercises completely unknown, arbitrary-namespace synthetic Mod JARs across
//! `mod-adapter-core`, `megu-client`, `megu-client-mesh`, `megu-kernel`, and
//! `megu-client-gpu` and emits a structured JSON trace consumed by
//! `tools/mod_parity/diff_engine.py`.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use megu_client::protocol::{DecodedChunk, DecodedLightData, DecodedSection, DimensionMeta};
use megu_client::world::{BiomeTintKind, BlockTable, WorldState};
use megu_client_gpu::live_session::{
    compute_live_mod_sync_diff, live_mod_sync_root_hash, LiveModSyncEntry,
};
use megu_client_gpu::vanilla_i18n_data::VanillaLanguageTable;
use megu_client_gpu::vanilla_jar::{load_mod_jar_layers, vanilla_jar_texture_layer};
use megu_client_mesh::atlas::AtlasBuilder;
use megu_client_mesh::vanilla_block_models::VanillaBlockModelCatalog;
use megu_client_mesh::{
    mesh_section, ALL_FACES, Block, Direction, FLUID_TINTED, Light, OPAQUE, SAME_STATE_CULL,
    Section, TINTED, TRANSLUCENT, WATERLOGGED,
};
use megu_core::coords::{BlockPos, DimIndex, SectionKey};
use megu_core::json::{parse_json, JsonValue};
use megu_kernel::{LightEdit, LightEngine, LightFact, LightKind};
use megu_proto::mod_wire::{
    decode_mrs1_frame, encode_mrs1_frame_v3, Mrs1BlockStateEntry, Mrs1Registry, Mrs1VisualFacts,
    MRS1_FLAG_SAME_STATE_CULL, MRS1_LAYER_CUTOUT, MRS1_LAYER_CUTOUT_MIPPED, MRS1_LAYER_TRANSLUCENT,
    MRS1_OCC_HAS_COLLISION, MRS1_TINT_FOLIAGE, MRS1_TINT_NONE,
};
use mod_adapter_core::auto_adapter::{auto_adapt_jar, extract_mod_data, AutoAdaptOptions};
use mod_adapter_core::capability_bus::{
    BlockCoord, FaceDirection, SimpleEnergyBuffer, SimpleFluidTank, SimpleSlotInventory,
};
use mod_adapter_core::hard_mod_primitives::{
    classify_mod_compat_by_signals, EngineCompatDisposition, ModCompatSignals,
};
use mod_adapter_core::mod_sync::{
    decode_sync_manifest, encode_sync_manifest, validate_download_url, ModSyncEntry, SyncManifest,
    SyncPolicy,
};
use mod_adapter_core::neoforge_wire::{
    decode_frozen_registry_payload, encode_frozen_registry_payload,
    frozen_registry_snapshot_from_entries,
};
use mod_adapter_core::substrate_connector::{
    plan_hybrid_mod_lanes, HybridModDescriptor, HybridModLane, UniversalModSubstrate,
};
use mod_offload::kernel_router::UniversalKernelKind;
use mod_offload::recipe_processor::Stack;

fn j_esc(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn check_entry(
    out: &mut String,
    first: &mut bool,
    id: &str,
    ok: bool,
    failure_cat: &str,
    expected: &str,
    actual: &str,
    detail: &str,
) {
    if !*first {
        out.push(',');
    }
    *first = false;
    out.push_str("{\"id\":");
    j_esc(id, out);
    out.push_str(&format!(",\"ok\":{ok},\"failure_category\":"));
    j_esc(failure_cat, out);
    out.push_str(",\"expected\":");
    j_esc(expected, out);
    out.push_str(",\"actual\":");
    j_esc(actual, out);
    out.push_str(",\"detail\":");
    j_esc(detail, out);
    out.push('}');
}

fn has_east_face_at(quads: &[megu_client_mesh::Quad], x: u8, y: u8, z: u8) -> bool {
    let target_x = f32::from(x) + 1.0;
    let cy = f32::from(y) + 0.5;
    let cz = f32::from(z) + 0.5;
    quads.iter().any(|q| {
        if q.direction != Direction::East {
            return false;
        }
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        let mut min_z = f32::INFINITY;
        let mut max_z = f32::NEG_INFINITY;
        let mut on_plane = true;
        for p in &q.positions {
            if (p[0] - target_x).abs() > 0.05 {
                on_plane = false;
            }
            min_y = min_y.min(p[1]);
            max_y = max_y.max(p[1]);
            min_z = min_z.min(p[2]);
            max_z = max_z.max(p[2]);
        }
        on_plane && cy >= min_y && cy <= max_y && cz >= min_z && cz <= max_z
    })
}

fn read_nibble(sec: &[u8], x: usize, y: usize, z: usize) -> u8 {
    let idx = (y << 8) | (z << 4) | x;
    let byte = sec[idx >> 1];
    if idx & 1 == 0 {
        byte & 0x0f
    } else {
        (byte >> 4) & 0x0f
    }
}

fn empty_decoded_chunk(cx: i32, cz: i32, section_count: usize) -> DecodedChunk {
    let sections = (0..section_count)
        .map(|_| DecodedSection {
            non_air: 0,
            states: Box::new([0u32; 4096]),
            biomes: [0u32; 64],
        })
        .collect();
    DecodedChunk {
        cx,
        cz,
        sections,
        light: DecodedLightData {
            sky_mask: Vec::new(),
            block_mask: Vec::new(),
            empty_sky_mask: Vec::new(),
            empty_block_mask: Vec::new(),
            sky_arrays: Vec::new(),
            block_arrays: Vec::new(),
        },
        block_entities: Vec::new(),
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 4 {
        eprintln!("usage: megu_mod_probe <corpus_spec.json> <vanilla_jar_or_empty> <out.json>");
        std::process::exit(2);
    }
    let spec_path = Path::new(&args[1]);
    let vanilla_jar_arg = args[2].as_str();
    let out_path = Path::new(&args[3]);

    let spec_text = fs::read_to_string(spec_path).expect("read corpus spec");
    let spec = parse_json(&spec_text).expect("parse corpus spec");

    let mods_dir = PathBuf::from(
        spec.get("mods_dir")
            .and_then(JsonValue::as_str)
            .expect("mods_dir"),
    );
    let security_dir = PathBuf::from(
        spec.get("security_dir")
            .and_then(JsonValue::as_str)
            .expect("security_dir"),
    );

    let mut out = String::with_capacity(64 * 1024);
    out.push_str("{\"schema\":\"megu-mod-probe/1\"");

    // ------------------------------------------------------------------
    // 1. loader_meta: Fabric / NeoForge / Forge / Jar-in-Jar via auto_adapt_jar
    // ------------------------------------------------------------------
    out.push_str(",\"loader_meta\":{");
    let adapt_opts = AutoAdaptOptions::default();
    let expected_mods = spec
        .get("expected_mods")
        .and_then(JsonValue::as_array)
        .map(|s| s.to_vec())
        .unwrap_or_default();
    let mut mod_jar_paths: Vec<PathBuf> = Vec::new();
    let mut lm_first = true;
    for item in &expected_mods {
        let mod_id = item.get("mod_id").and_then(JsonValue::as_str).unwrap_or("");
        let jar_str = item.get("jar").and_then(JsonValue::as_str).unwrap_or("");
        let jar_path = PathBuf::from(jar_str);
        mod_jar_paths.push(jar_path.clone());
        if !lm_first {
            out.push(',');
        }
        lm_first = false;
        j_esc(mod_id, &mut out);
        match auto_adapt_jar(&jar_path, &adapt_opts) {
            Ok(res) => {
                let got_id = res.mod_id().unwrap_or("");
                let nested: Vec<String> = res
                    .descriptor
                    .as_ref()
                    .map(|d| d.nested_mod_ids().into_iter().map(str::to_owned).collect())
                    .unwrap_or_default();
                let loader_str = res
                    .descriptor
                    .as_ref()
                    .map(|d| format!("{:?}", d.loader))
                    .unwrap_or_else(|| "None".to_owned());
                out.push_str(":{\"ok\":true,\"mod_id\":");
                j_esc(got_id, &mut out);
                out.push_str(",\"loader\":");
                j_esc(&loader_str, &mut out);
                out.push_str(",\"nested_mod_ids\":[");
                for (ni, n) in nested.iter().enumerate() {
                    if ni > 0 {
                        out.push(',');
                    }
                    j_esc(n, &mut out);
                }
                out.push_str("],\"error\":\"\"}");
            }
            Err(err) => {
                out.push_str(":{\"ok\":false,\"mod_id\":\"\",\"loader\":\"\",\"nested_mod_ids\":[],\"error\":");
                j_esc(&err, &mut out);
                out.push('}');
            }
        }
    }
    out.push('}');

    // ------------------------------------------------------------------
    // 2. mod_assets_2d: Vanilla + load_mod_jar_layers + collision & non-clobber
    // ------------------------------------------------------------------
    let mut layers = Vec::new();
    let mut vanilla_stone_before: Option<(u32, u32, [u8; 4])> = None;
    let vanilla_jar_path = (!vanilla_jar_arg.is_empty()).then(|| PathBuf::from(vanilla_jar_arg));
    if let Some(vjar) = vanilla_jar_path.as_deref() {
        if let Ok((vlayer, _)) = vanilla_jar_texture_layer(vjar) {
            if let Some((w, h, px)) = vlayer.sprites.get("minecraft:block/stone") {
                if px.len() >= 4 {
                    vanilla_stone_before = Some((*w, *h, [px[0], px[1], px[2], px[3]]));
                }
            }
            layers.push(vlayer);
        }
    }
    let (mod_layers, _mod_report) = load_mod_jar_layers(&mods_dir);
    layers.extend(mod_layers);

    // Composite sprites in layer priority order (lowest -> highest), matching live_session
    let mut composite_sprites: BTreeMap<String, (u32, u32, [u8; 4])> = BTreeMap::new();
    for layer in &layers {
        for (k, (w, h, px)) in &layer.sprites {
            if px.len() >= 4 {
                composite_sprites.insert(k.clone(), (*w, *h, [px[0], px[1], px[2], px[3]]));
            }
        }
    }

    out.push_str(",\"mod_textures\":{");
    let expected_tex = spec
        .get("expected_textures")
        .and_then(JsonValue::as_object)
        .map(|s| s.to_vec())
        .unwrap_or_default();
    let mut tex_first = true;
    for (k, _) in &expected_tex {
        if let Some((w, h, rgba)) = composite_sprites.get(k) {
            if !tex_first {
                out.push(',');
            }
            tex_first = false;
            j_esc(k, &mut out);
            out.push_str(&format!(
                ":{{\"w\":{w},\"h\":{h},\"sample_rgba\":[{},{},{},{}]}}",
                rgba[0], rgba[1], rgba[2], rgba[3]
            ));
        }
    }
    out.push('}');

    // Vanilla non-clobber verification
    let vanilla_stone_after = composite_sprites.get("minecraft:block/stone").copied();
    let vanilla_intact = match (vanilla_stone_before, vanilla_stone_after) {
        (Some(a), Some(b)) => a == b,
        (None, _) => true, // No local vanilla jar provided
        (Some(_), None) => false,
    };
    out.push_str(&format!(
        ",\"vanilla_non_clobber\":{{\"ok\":{vanilla_intact},\"detail\":",
    ));
    j_esc(
        &format!("before={vanilla_stone_before:?} after={vanilla_stone_after:?}"),
        &mut out,
    );
    out.push('}');

    // Mod translations (en_us and ja_jp)
    out.push_str(",\"mod_translations\":{");
    let expected_i18n = spec
        .get("expected_translations")
        .and_then(JsonValue::as_object)
        .map(|s| s.to_vec())
        .unwrap_or_default();
    let mut loc_first = true;
    for (locale, kv_val) in &expected_i18n {
        if !loc_first {
            out.push(',');
        }
        loc_first = false;
        j_esc(locale, &mut out);
        out.push_str(":{");
        let base_jar = vanilla_jar_path
            .as_deref()
            .unwrap_or_else(|| mod_jar_paths[0].as_path());
        if let Ok(table) =
            VanillaLanguageTable::load(base_jar, None, None, locale, &mod_jar_paths, &[])
        {
            let mut k_first = true;
            if let Some(obj) = kv_val.as_object() {
                for (tk, _) in obj {
                    if let Some(val) = table.translate(tk) {
                        if !k_first {
                            out.push(',');
                        }
                        k_first = false;
                        j_esc(tk, &mut out);
                        out.push(':');
                        j_esc(val, &mut out);
                    }
                }
            }
        }
        out.push('}');
    }
    out.push('}');

    // ------------------------------------------------------------------
    // 3. mod_models_3d: bake arbitrary-namespace variants & multipart blockstates
    // ------------------------------------------------------------------
    let mut catalog_layers: Vec<Vec<(String, String)>> = Vec::new();
    for layer in &layers {
        let mut entries = Vec::new();
        for (id, text) in &layer.blockstates {
            if let Some((ns, path)) = id.split_once(':') {
                entries.push((format!("assets/{ns}/blockstates/{path}.json"), text.clone()));
            }
        }
        for (id, text) in &layer.models {
            if let Some((ns, path)) = id.split_once(':') {
                entries.push((format!("assets/{ns}/models/{path}.json"), text.clone()));
            }
        }
        if !entries.is_empty() {
            catalog_layers.push(entries);
        }
    }
    let catalog = VanillaBlockModelCatalog::new(catalog_layers);
    let sprite_keys: BTreeSet<String> = composite_sprites.keys().cloned().collect();

    out.push_str(",\"mod_models\":{");
    let expected_bs = spec
        .get("expected_blockstates")
        .and_then(JsonValue::as_array)
        .map(|s| s.to_vec())
        .unwrap_or_default();
    let mut bm_first = true;
    for item in &expected_bs {
        let st = item.get("state").and_then(JsonValue::as_str).unwrap_or("");
        if !bm_first {
            out.push(',');
        }
        bm_first = false;
        let quads = catalog.bake_state_quads_at(st, [0, 64, 0]).unwrap_or_default();
        let mut bad_uv = 0usize;
        let mut bad_norm = 0usize;
        let mut missing: BTreeSet<String> = BTreeSet::new();
        for q in &quads {
            if !q.uv.iter().all(|p| {
                p[0].is_finite()
                    && p[1].is_finite()
                    && p[0] >= -0.01
                    && p[0] <= 16.01
                    && p[1] >= -0.01
                    && p[1] <= 16.01
            }) {
                bad_uv += 1;
            }
            let n2 = q.normal[0] * q.normal[0] + q.normal[1] * q.normal[1] + q.normal[2] * q.normal[2];
            if !n2.is_finite() || n2 < 0.25 {
                bad_norm += 1;
            }
            let norm_tex = if q.texture.contains(':') {
                q.texture.to_string()
            } else {
                format!("minecraft:{}", q.texture)
            };
            if !q.texture.is_empty() && !sprite_keys.contains(&norm_tex) {
                missing.insert(norm_tex);
            }
        }
        j_esc(st, &mut out);
        out.push_str(&format!(
            ":{{\"quad_count\":{},\"bad_uv_quads\":{},\"bad_normal_quads\":{},\"missing_textures\":[",
            quads.len(),
            bad_uv,
            bad_norm
        ));
        for (mi, mt) in missing.iter().enumerate() {
            if mi > 0 {
                out.push(',');
            }
            j_esc(mt, &mut out);
        }
        out.push_str("]}");
    }
    out.push('}');

    // ------------------------------------------------------------------
    // 4. mod_btable_3d: dynamic state IDs (all 3 bands), StoredSection, 3D culling & lighting
    // ------------------------------------------------------------------
    out.push_str(",\"mod_btable_3d\":[");
    let mut bt_first = true;
    let block_table =
        BlockTable::load_for_game_dir(Path::new("."), Some(Path::new("assets/blocks_1211.json")));
    let mut world = WorldState::new_without_registry(DimensionMeta::default(), block_table);
    let sid_band_low: u32 = 26_685; // Between STATE_COUNT (26684) and 0x8000 (32768)
    let sid_band_mid: u32 = 32_768; // Exact 0x8000 boundary
    let sid_band_high: u32 = 1_000_042; // Generic sparse 1M+ band
    let sid_cutout: u32 = 1_000_043; // Non-opaque crystal grate (opacity=0)
    let sid_emissive: u32 = 1_000_044; // Emissive glow lantern (lum=14, opacity=0)
    let installed = world.install_dynamic_mod_registry_states(&[
        (sid_band_low, "synth_alpha:ruby_ore".to_owned(), 15),
        (sid_band_mid, "synth_beta:shared_ore".to_owned(), 15),
        (sid_band_high, "synth_gamma:bronze_block".to_owned(), 15),
        (sid_cutout, "synth_alpha:crystal_grate".to_owned(), 0),
        (sid_emissive, "synth_beta:glow_lantern".to_owned(), (14 << 4) | 0),
    ]);
    check_entry(
        &mut out,
        &mut bt_first,
        "install_all_dynamic_bands",
        installed == 5,
        "dynamic_state_band_bug",
        "5",
        &installed.to_string(),
        &format!("Installed {installed}/5 dynamic mod states across all 3 ID bands"),
    );

    // Load empty chunk (0,0) with dynamic states pre-populated AND via apply_block_update
    let mut chunk = empty_decoded_chunk(0, 0, 24);
    // y=64 -> section 8 (min_y=-64 => (64 - (-64))/16 = 8), local y=0
    chunk.sections[8].states[1] = sid_band_low; // (1, 64, 0)
    chunk.sections[8].states[2] = sid_band_mid; // (2, 64, 0)
    chunk.sections[8].states[3] = sid_band_high; // (3, 64, 0)
    chunk.sections[8].non_air = 3;
    let chunk_ok = world.apply_chunk(chunk).is_ok();

    let got_low_chunk = world.get_block_state(1, 64, 0);
    let upd_low_ok = world.apply_block_update([1, 65, 0], sid_band_low).is_ok();
    let got_low_upd = world.get_block_state(1, 65, 0);
    check_entry(
        &mut out,
        &mut bt_first,
        "dynamic_band_below_0x8000_roundtrip",
        chunk_ok && upd_low_ok && got_low_chunk == Some(sid_band_low) && got_low_upd == Some(sid_band_low),
        "dynamic_state_band_bug",
        &format!("Some({sid_band_low})"),
        &format!("chunk={got_low_chunk:?} upd={got_low_upd:?}"),
        "Dynamic mod state ID 26685 (STATE_COUNT..0x8000) roundtrips through apply_chunk and apply_block_update",
    );

    let got_mid_chunk = world.get_block_state(2, 64, 0);
    let upd_mid_ok = world.apply_block_update([2, 65, 0], sid_band_mid).is_ok();
    let got_mid_upd = world.get_block_state(2, 65, 0);
    check_entry(
        &mut out,
        &mut bt_first,
        "dynamic_band_above_0x8000_roundtrip",
        chunk_ok && upd_mid_ok && got_mid_chunk == Some(sid_band_mid) && got_mid_upd == Some(sid_band_mid),
        "dynamic_state_band_bug",
        &format!("Some({sid_band_mid})"),
        &format!("chunk={got_mid_chunk:?} upd={got_mid_upd:?}"),
        "Dynamic mod state ID 32768 (0x8000) roundtrips through apply_chunk and apply_block_update",
    );

    let got_hi_chunk = world.get_block_state(3, 64, 0);
    let upd_hi_ok = world.apply_block_update([3, 65, 0], sid_band_high).is_ok();
    let got_hi_upd = world.get_block_state(3, 65, 0);
    check_entry(
        &mut out,
        &mut bt_first,
        "dynamic_band_1m_roundtrip",
        chunk_ok && upd_hi_ok && got_hi_chunk == Some(sid_band_high) && got_hi_upd == Some(sid_band_high),
        "dynamic_state_band_bug",
        &format!("Some({sid_band_high})"),
        &format!("chunk={got_hi_chunk:?} upd={got_hi_upd:?}"),
        "Dynamic mod state ID 1000042 (1M+ band) roundtrips through apply_chunk and apply_block_update",
    );

    // 3D black-hole culling test with real BlockTable::mesh_block + mesh_section
    let mut bt2 =
        BlockTable::load_for_game_dir(Path::new("."), Some(Path::new("assets/blocks_1211.json")));
    bt2.install_dynamic_mod_states(&[
        (sid_band_low, "synth_alpha:ruby_ore".to_owned(), 15),
        (sid_cutout, "synth_alpha:crystal_grate".to_owned(), 0),
        (sid_emissive, "synth_beta:glow_lantern".to_owned(), (14 << 4) | 0),
    ]);
    let lit = Light::new(0, 15);
    let stone_blk = bt2.mesh_block(1);
    let mod_opaque_blk = bt2.mesh_block(sid_band_low);
    let mod_cutout_blk = bt2.mesh_block(sid_cutout);

    let mut sec_cutout = Section::filled(Block::AIR, lit);
    sec_cutout.set(8, 8, 8, stone_blk, lit);
    sec_cutout.set(9, 8, 8, mod_cutout_blk, lit);
    let keeps_face = has_east_face_at(&mesh_section(&sec_cutout.view()), 8, 8, 8);
    check_entry(
        &mut out,
        &mut bt_first,
        "mod_cutout_no_black_hole_cull",
        keeps_face,
        "mod_false_opaque_black_hole",
        "face_present",
        if keeps_face { "face_present" } else { "face_culled" },
        "Vanilla stone adjacent to non-opaque mod block keeps shared face (no 3D black hole)",
    );

    let mut sec_opaque = Section::filled(Block::AIR, lit);
    sec_opaque.set(8, 8, 8, stone_blk, lit);
    sec_opaque.set(9, 8, 8, mod_opaque_blk, lit);
    let culls_face = !has_east_face_at(&mesh_section(&sec_opaque.view()), 8, 8, 8);
    check_entry(
        &mut out,
        &mut bt_first,
        "mod_opaque_culls_neighbor_face",
        culls_face,
        "mod_false_opaque_black_hole",
        "face_culled",
        if culls_face { "face_culled" } else { "face_present" },
        "Vanilla stone adjacent to opaque mod block culls hidden shared face",
    );

    // Mod emissive block light propagation across chunk seam
    let em_fact = bt2.dynamic_light_fact(sid_emissive);
    let mut light_ok = false;
    let mut light_actual = format!("fact={em_fact:?}");
    if let Some(lf) = em_fact {
        if lf.emission == 14 && lf.opacity == 0 {
            let mut eng = LightEngine::new(-64, 384, true).expect("light engine");
            let air = LightFact { opacity: 0, emission: 0, occlusion: [0; 6] };
            let c0 = vec![air; eng.cells_per_chunk()];
            let c1 = vec![air; eng.cells_per_chunk()];
            let _ = eng.load_chunk(0, 0, &c0);
            let _ = eng.load_chunk(1, 0, &c1);
            let _ = eng.apply_edits(&[LightEdit { x: 15, y: 64, z: 8, fact: lf }]);
            let sec_idx = ((64i32 - (-64i32)) / 16 + 1) as usize;
            if let Ok(blk_c1) = eng.section(1, 0, LightKind::Block, sec_idx) {
                let lv = read_nibble(&blk_c1, 0, 0, 8);
                light_ok = lv == 13;
                light_actual = format!("emission={} seam_light={lv}", lf.emission);
            }
        }
    }
    check_entry(
        &mut out,
        &mut bt_first,
        "mod_emissive_light_propagates",
        light_ok,
        "mod_light_blackout",
        "emission=14 seam_light=13",
        &light_actual,
        "Emissive mod block (glow_lantern, lum=14) propagates light=13 across chunk seam",
    );

    // Adversarial Bug Check 1: dynamic mod state ID 26685 (STATE_COUNT..0x8000) arriving BEFORE MRS1
    let pre_bt =
        BlockTable::load_for_game_dir(Path::new("."), Some(Path::new("assets/blocks_1211.json")));
    let mut pre_world = WorldState::new_without_registry(DimensionMeta::default(), pre_bt);
    let mut pre_chunk = empty_decoded_chunk(0, 0, 24);
    pre_chunk.sections[8].states[5] = sid_band_low; // (5, 64, 0)
    pre_chunk.sections[8].non_air = 1;
    let pre_chunk_ok = pre_world.apply_chunk(pre_chunk).is_ok();
    let pre_got_chunk = pre_world.get_block_state(5, 64, 0);
    let pre_upd_res = pre_world.apply_block_update([5, 65, 0], sid_band_low);
    let pre_got_upd = pre_world.get_block_state(5, 65, 0);
    check_entry(
        &mut out,
        &mut bt_first,
        "pre_mrs1_band_below_0x8000_no_clamp",
        pre_chunk_ok
            && pre_got_chunk == Some(sid_band_low)
            && pre_upd_res.is_ok()
            && pre_got_upd == Some(sid_band_low),
        "dynamic_state_band_bug",
        &format!("Some({sid_band_low})"),
        &format!("chunk={pre_got_chunk:?} upd_ok={} upd={pre_got_upd:?}", pre_upd_res.is_ok()),
        "Mod state 26685 arriving before MRS1 must not clamp to 26683 (heavy_core) or fail PalettedSection::set",
    );

    // Adversarial Bug Check 2: waterlogged dynamic mod block states must carry WATERLOGGED|FLUID_TINTED & never OPAQUE
    let sid_wl_cutout: u32 = 1_000_045;
    let sid_wl_opaque_facts: u32 = 1_000_046;
    bt2.install_dynamic_mod_states(&[
        (sid_wl_cutout, "synth_alpha:crystal_grate[waterlogged=true]".to_owned(), 0),
        (sid_wl_opaque_facts, "synth_alpha:ruby_slab[waterlogged=true]".to_owned(), 15),
    ]);
    let wl_a = bt2.mesh_block(sid_wl_cutout);
    let wl_b = bt2.mesh_block(sid_wl_opaque_facts);
    let wl_ok = (wl_a.flags & (WATERLOGGED | FLUID_TINTED)) == (WATERLOGGED | FLUID_TINTED)
        && wl_a.fluid_tint == 0x3f76e4
        && (wl_b.flags & (WATERLOGGED | FLUID_TINTED)) == (WATERLOGGED | FLUID_TINTED)
        && (wl_b.flags & OPAQUE) == 0
        && (wl_b.occlusion & ALL_FACES) == 0;
    check_entry(
        &mut out,
        &mut bt_first,
        "mod_waterlogged_block_sets_fluid_flags",
        wl_ok,
        "mod_waterlogged_missing_fluid",
        "WATERLOGGED|FLUID_TINTED & !OPAQUE",
        &format!("a_flags=0x{:x} b_flags=0x{:x} b_occ=0x{:x}", wl_a.flags, wl_b.flags, wl_b.occlusion),
        "Waterlogged dynamic mod states must render water and never become opaque full cubes",
    );

    // Adversarial Bug Check 3: PackedAtlas::tile_rect must NOT fall back to bare Vanilla sprite for foreign mod namespace
    let mut ab = AtlasBuilder::new();
    let _ = ab.add("block/stone", 16, 16, vec![128u8; 16 * 16 * 4]);
    let packed = ab.build().expect("atlas build");
    let vanilla_hits = packed.tile_rect("minecraft:block/stone").is_some();
    let foreign_misses = packed.tile_rect("synth_alpha:block/stone").is_none();
    check_entry(
        &mut out,
        &mut bt_first,
        "atlas_foreign_namespace_no_vanilla_fallback",
        vanilla_hits && foreign_misses,
        "namespace_collision",
        "vanilla=Some foreign=None",
        &format!("vanilla={vanilla_hits} foreign_is_none={foreign_misses}"),
        "Missing foreign mod texture synth_alpha:block/stone must never silently fall back to bare Vanilla block/stone",
    );

    // MRS1 v3 lossless roundtrip + translucent/tinted/partial-slab/foliage-tint BlockTable E2E
    let sid_amber: u32 = 1_000_050;
    let sid_tinted: u32 = 1_000_051;
    let sid_slab: u32 = 1_000_052;
    let sid_leaves: u32 = 1_000_053;
    let mrs3_reg = Mrs1Registry {
        base_block_state_id: 1_000_050,
        base_item_id: 50_000,
        block_states: vec![
            Mrs1BlockStateEntry { state_id: sid_amber, block_id: "synth_alpha:amber_glass".into(), properties: vec![] },
            Mrs1BlockStateEntry { state_id: sid_tinted, block_id: "synth_alpha:dark_tinted_glass".into(), properties: vec![] },
            Mrs1BlockStateEntry { state_id: sid_slab, block_id: "synth_alpha:ruby_slab".into(), properties: vec![("type".into(), "bottom".into())] },
            Mrs1BlockStateEntry { state_id: sid_leaves, block_id: "synth_alpha:maple_leaves".into(), properties: vec![] },
        ],
        items: BTreeMap::from([(50_000, "synth_alpha:ruby_ingot".into())]),
    };
    let mrs3_fb = [0u8, 15u8, 0u8, 1u8];
    let mrs3_vf = [
        Mrs1VisualFacts { visual_flags: MRS1_LAYER_TRANSLUCENT | MRS1_FLAG_SAME_STATE_CULL, occlusion_mask: MRS1_OCC_HAS_COLLISION, tint_lane: MRS1_TINT_NONE },
        Mrs1VisualFacts { visual_flags: MRS1_LAYER_TRANSLUCENT | MRS1_FLAG_SAME_STATE_CULL, occlusion_mask: MRS1_OCC_HAS_COLLISION, tint_lane: MRS1_TINT_NONE },
        Mrs1VisualFacts { visual_flags: MRS1_LAYER_CUTOUT_MIPPED, occlusion_mask: 0x01 | MRS1_OCC_HAS_COLLISION, tint_lane: MRS1_TINT_NONE },
        Mrs1VisualFacts { visual_flags: MRS1_LAYER_CUTOUT, occlusion_mask: MRS1_OCC_HAS_COLLISION, tint_lane: MRS1_TINT_FOLIAGE },
    ];
    let mrs3_wire_ok = encode_mrs1_frame_v3(&mrs3_reg, &mrs3_fb, &mrs3_vf)
        .and_then(|bytes| decode_mrs1_frame(&bytes))
        .is_ok_and(|dec| {
            dec.version == 3
                && dec.facts_bytes == mrs3_fb
                && dec.visual_facts == mrs3_vf
                && {
                    let rows: Vec<_> = dec
                        .block_states
                        .iter()
                        .zip(&dec.facts_bytes)
                        .zip(&dec.visual_facts)
                        .map(|((e, &fb), &vf)| (e.state_id, e.block_id.clone(), fb, vf.visual_flags, vf.occlusion_mask, vf.tint_lane))
                        .collect();
                    bt2.install_dynamic_mod_states_v3(&rows) == 4
                }
        });
    let amber_b = bt2.mesh_block(sid_amber);
    let tinted_b = bt2.mesh_block(sid_tinted);
    let tinted_lf = bt2.dynamic_light_fact(sid_tinted);
    let mut sec_tinted = Section::filled(Block::AIR, lit);
    sec_tinted.set(8, 8, 8, stone_blk, lit);
    sec_tinted.set(9, 8, 8, tinted_b, lit);
    let tinted_keeps_face = has_east_face_at(&mesh_section(&sec_tinted.view()), 8, 8, 8);
    check_entry(
        &mut out,
        &mut bt_first,
        "mrs1_v3_translucent_and_tinted_no_black_hole",
        mrs3_wire_ok
            && (amber_b.flags & (TRANSLUCENT | SAME_STATE_CULL)) == (TRANSLUCENT | SAME_STATE_CULL)
            && (tinted_b.flags & TRANSLUCENT) != 0
            && (tinted_b.occlusion & ALL_FACES) == 0
            && tinted_keeps_face
            && tinted_lf.is_some_and(|lf| lf.opacity == 15),
        "mrs1_v3_translucent_bug",
        "v3_wire && TRANSLUCENT && no_black_hole && opacity=15",
        &format!("wire={mrs3_wire_ok} amber=0x{:x} tinted=0x{:x} keeps={tinted_keeps_face}", amber_b.flags, tinted_b.flags),
        "MRS1 v3 preserves translucent/tinted_glass (opacity=15 without black-hole neighbor culling)",
    );

    let slab_b = bt2.mesh_block(sid_slab);
    let leaves_b = bt2.mesh_block(sid_leaves);
    let leaves_tint = bt2.biome_tint_kind(sid_leaves);
    check_entry(
        &mut out,
        &mut bt_first,
        "mrs1_v3_partial_slab_and_foliage_tint",
        mrs3_wire_ok
            && (slab_b.flags & OPAQUE) == 0
            && (slab_b.occlusion & ALL_FACES) == 0x01
            && (leaves_b.flags & TINTED) != 0
            && (leaves_b.occlusion & ALL_FACES) == 0
            && leaves_tint == Some(BiomeTintKind::Foliage),
        "mrs1_v3_partial_or_tint_bug",
        "slab_occ=0x01 && leaves_tint=Foliage",
        &format!("slab_occ=0x{:x} leaves_flags=0x{:x} tint={leaves_tint:?}", slab_b.occlusion, leaves_b.flags),
        "MRS1 v3 preserves partial-face slab occlusion (DOWN only) and mod foliage biome tint",
    );
    out.push(']');

    // ------------------------------------------------------------------
    // 5. mod_data_gameplay: data/<ns>/ recipe, legacy recipes/, loot_table, c: common tags
    // ------------------------------------------------------------------
    out.push_str(",\"mod_data_gameplay\":[");
    let mut dt_first = true;
    let alpha_bytes = fs::read(mods_dir.join("synth_alpha-1.2.3.jar")).unwrap_or_default();
    let beta_bytes = fs::read(mods_dir.join("synth_beta-2.0.1.jar")).unwrap_or_default();
    let gamma_bytes = fs::read(mods_dir.join("synth_gamma-0.9.0.jar")).unwrap_or_default();

    let alpha_data = extract_mod_data(&alpha_bytes, "synth_alpha-1.2.3.jar");
    let beta_data = extract_mod_data(&beta_bytes, "synth_beta-2.0.1.jar");
    let gamma_data = extract_mod_data(&gamma_bytes, "synth_gamma-0.9.0.jar");

    let alpha_recipe_ok = alpha_data
        .as_ref()
        .is_ok_and(|b| !b.recipes.is_empty() && !b.loot_tables.is_empty());
    check_entry(
        &mut out,
        &mut dt_first,
        "recipe_1211_singular_dir",
        alpha_recipe_ok,
        "mod_data_drop",
        "recipes>=1 && loot_tables>=1",
        &match &alpha_data {
            Ok(b) => format!("recipes={} loot={}", b.recipes.len(), b.loot_tables.len()),
            Err(e) => format!("err={e}"),
        },
        "1.21.1 singular data/<ns>/recipe + loot_table extracted generically",
    );

    let gamma_recipe_ok = gamma_data.as_ref().is_ok_and(|b| !b.recipes.is_empty());
    check_entry(
        &mut out,
        &mut dt_first,
        "recipe_legacy_plural_dir",
        gamma_recipe_ok,
        "mod_data_drop",
        "recipes>=1",
        &match &gamma_data {
            Ok(b) => format!("recipes={}", b.recipes.len()),
            Err(e) => format!("err={e}"),
        },
        "Legacy plural data/<ns>/recipes/ extracted generically",
    );

    let c_ingots_ok = alpha_data
        .as_ref()
        .is_ok_and(|b| b.tags.keys().any(|k| k.starts_with("c:") && k.contains("ingots")));
    let c_gems_ok = beta_data
        .as_ref()
        .is_ok_and(|b| b.tags.keys().any(|k| k.starts_with("c:") && k.contains("gems")));
    check_entry(
        &mut out,
        &mut dt_first,
        "common_c_tags_ingots_gems",
        c_ingots_ok && c_gems_ok,
        "mod_common_tag_drop",
        "c:ingots && c:gems",
        &format!("ingots={c_ingots_ok} gems={c_gems_ok}"),
        "NeoForge/Fabric 1.21.1 c: common item tags extracted from unknown mods",
    );
    out.push(']');

    // ------------------------------------------------------------------
    // 6. mod_wire_sync: MSY1/MSH1, unsafe URL rejection, neoforge_wire registry roundtrip
    // ------------------------------------------------------------------
    out.push_str(",\"mod_wire_sync\":[");
    let mut wr_first = true;
    let fake_sha = "a".repeat(64);
    let manifest = SyncManifest {
        entries: vec![
            ModSyncEntry {
                mod_id: "synth_alpha".to_owned(),
                file_name: "synth_alpha-1.2.3.jar".to_owned(),
                download_url: "https://cdn.modrinth.com/data/synth_alpha/synth_alpha-1.2.3.jar".to_owned(),
                sha256_hex: fake_sha.clone(),
                size_bytes: alpha_bytes.len().max(1) as u64,
            },
            ModSyncEntry {
                mod_id: "synth_beta".to_owned(),
                file_name: "synth_beta-2.0.1.jar".to_owned(),
                download_url: "https://cdn.modrinth.com/data/synth_beta/synth_beta-2.0.1.jar".to_owned(),
                sha256_hex: "b".repeat(64),
                size_bytes: beta_bytes.len().max(1) as u64,
            },
        ],
    };
    let msy_ok = encode_sync_manifest(&manifest)
        .and_then(|bytes| decode_sync_manifest(&bytes))
        .is_ok_and(|decoded| decoded == manifest);
    let live_entries: Vec<LiveModSyncEntry> = manifest
        .entries
        .iter()
        .map(|e| LiveModSyncEntry {
            mod_id: e.mod_id.clone(),
            file_name: e.file_name.clone(),
            download_url: e.download_url.clone(),
            sha256_hex: e.sha256_hex.clone(),
            size_bytes: e.size_bytes,
        })
        .collect();
    let diff_same = compute_live_mod_sync_diff(&live_entries, &live_entries);
    let diff_add = compute_live_mod_sync_diff(&live_entries[..1], &live_entries);
    let root_a = live_mod_sync_root_hash(&live_entries);
    let mut rev = live_entries.clone();
    rev.reverse();
    let root_b = live_mod_sync_root_hash(&rev);
    check_entry(
        &mut out,
        &mut wr_first,
        "msy1_manifest_roundtrip_and_diff",
        msy_ok && diff_same.matches() && diff_add.added.len() == 1 && root_a == root_b,
        "mod_wire_mismatch",
        "roundtrip && order_independent_hash",
        &format!("msy={msy_ok} same={} add={} hash_eq={}", diff_same.matches(), diff_add.added.len(), root_a == root_b),
        "MSY1 manifest wire roundtrip, content diff, and order-independent MSH1 root hash",
    );

    let policy = SyncPolicy::default();
    let http_rejected = validate_download_url("http://evil.example/mod.jar", &policy).is_err();
    let file_rejected = validate_download_url("file:///etc/passwd", &policy).is_err();
    let untrusted_rejected = validate_download_url("https://untrusted.example/mod.jar", &policy).is_err();
    check_entry(
        &mut out,
        &mut wr_first,
        "msy1_rejects_unsafe_url",
        http_rejected && file_rejected && untrusted_rejected,
        "mod_wire_unsafe_url",
        "all_3_rejected",
        &format!("http={http_rejected} file={file_rejected} untrusted={untrusted_rejected}"),
        "MSY1 SyncPolicy rejects http://, file://, and untrusted CDN URLs fail-closed",
    );

    let reg_names = vec![
        "synth_alpha:ruby_ore".to_owned(),
        "synth_beta:shared_ore".to_owned(),
        "synth_gamma:bronze_block".to_owned(),
    ];
    let nf_ok = frozen_registry_snapshot_from_entries("minecraft:block", &reg_names)
        .and_then(|snap| {
            let wire = encode_frozen_registry_payload(&snap)?;
            let dec = decode_frozen_registry_payload(&wire).ok_or("decode failed")?;
            Ok(dec == snap)
        })
        .unwrap_or(false);
    check_entry(
        &mut out,
        &mut wr_first,
        "neoforge_registry_wire_roundtrip",
        nf_ok,
        "mod_wire_mismatch",
        "true",
        &nf_ok.to_string(),
        "NeoForge FrozenRegistryPayload roundtrips arbitrary unknown mod namespaces",
    );
    out.push(']');

    // ------------------------------------------------------------------
    // 7. mod_isolation_sec: fail-closed traversal & corrupt JAR rejection
    // ------------------------------------------------------------------
    out.push_str(",\"mod_isolation_sec\":[");
    let mut sc_first = true;
    let evil_jar = security_dir.join("synth_evil_traversal.jar");
    let corrupt_jar = security_dir.join("synth_corrupt.jar");
    let (sec_layers, sec_report) = load_mod_jar_layers(&security_dir);
    let evil_no_sprite_leak = sec_layers
        .iter()
        .all(|l| l.sprites.keys().all(|k| !k.contains("..") && !k.contains("outside")));
    let evil_adapt_safe = match auto_adapt_jar(&evil_jar, &adapt_opts) {
        Err(_) => true,
        Ok(res) => !res.security_threats.is_empty() || !res.blockers.is_empty() || res.requires_fallback(),
    };
    check_entry(
        &mut out,
        &mut sc_first,
        "reject_path_traversal_jar",
        evil_no_sprite_leak && evil_adapt_safe,
        "security_traversal_bypass",
        "no_leak && flagged_or_rejected",
        &format!("no_sprite_leak={evil_no_sprite_leak} adapt_safe={evil_adapt_safe}"),
        "Path-traversal ZIP entries never leak into resource pack layers and are flagged/rejected",
    );

    let corrupt_layer_rejected = sec_report
        .rejected
        .iter()
        .any(|(p, _)| p.file_name().and_then(|n| n.to_str()) == Some("synth_corrupt.jar"));
    let corrupt_adapt_rejected = match auto_adapt_jar(&corrupt_jar, &adapt_opts) {
        Err(_) => true,
        Ok(res) => !res.blockers.is_empty() || res.requires_fallback(),
    };
    check_entry(
        &mut out,
        &mut sc_first,
        "reject_corrupt_jar",
        corrupt_layer_rejected && corrupt_adapt_rejected,
        "security_corrupt_bypass",
        "rejected_by_both",
        &format!("layer_rej={corrupt_layer_rejected} adapt_rej={corrupt_adapt_rejected}"),
        "Corrupt non-ZIP JAR is rejected cleanly by both asset loader and auto-adapter without panic",
    );
    out.push(']');

    // ------------------------------------------------------------------
    // 8. mod_substrate_connect: UniversalModSubstrate (ModSpineHost +
    //    BlockCapabilityBus + mod_offload RecipeProcessor + signal compat)
    // ------------------------------------------------------------------
    out.push_str(",\"mod_substrate_connect\":[");
    let mut sb_first = true;
    let mut substrate = UniversalModSubstrate::new();
    let watch_sec = SectionKey::from_block_pos(DimIndex::OVERWORLD, 2, 64, 3);
    let bind_ok = if let Ok(ref bundle) = alpha_data {
        let rep = substrate.bind_mod_bundle("synth_alpha", bundle, Some(watch_sec));
        let has_kernels = rep.kernels.contains(&UniversalKernelKind::DueProcessMachine)
            && rep.kernels.contains(&UniversalKernelKind::ConservationTransfer);
        substrate.notify_block_changed(DimIndex::OVERWORLD, BlockPos::new(2, 64, 3));
        let wakes = substrate.drain_wakes_for("synth_alpha").len();
        let machine_events = rep
            .machine_id
            .and_then(|mid| {
                let first_in = bundle.recipes.first()?.recipe.inputs.first()?;
                substrate
                    .insert_and_run_machine(
                        mid,
                        Stack {
                            resource: first_in.resource,
                            amount: first_in.amount.max(1),
                        },
                        1000,
                    )
                    .ok()
            })
            .map(|evs| evs.len())
            .unwrap_or(0);
        has_kernels && wakes == 1 && machine_events >= 1
    } else {
        false
    };
    check_entry(
        &mut out,
        &mut sb_first,
        "unknown_mod_auto_binds_spine_and_offload_kernel",
        bind_ok,
        "substrate_autobind_bug",
        "kernels && o1_wakeup && due_event_recipe",
        &bind_ok.to_string(),
        "Unknown mod JAR auto-binds to mod_offload DueProcessMachine + O(1) ModSpineHost wakeup",
    );

    // Cross-mod atomic Item (with Data Components) + Fluid + Energy transfer via BlockCapabilityBus
    let pos_a = BlockCoord::new("minecraft:overworld", 10, 64, 10);
    let pos_b = BlockCoord::new("minecraft:overworld", 11, 64, 10);
    let mut inv_a = SimpleSlotInventory::new(1, 64);
    inv_a.set_slot(
        0,
        Some(UniversalModSubstrate::probe_component_item_stack(
            "synth_alpha:ruby_ingot",
            8,
            vec![0xDE, 0xAD, 0xBE, 0xEF],
        )),
    );
    substrate.register_item_endpoint(pos_a.clone(), Box::new(inv_a));
    substrate.register_item_endpoint(pos_b.clone(), Box::new(SimpleSlotInventory::new(1, 64)));
    let moved_items = substrate.transfer_item_between(
        &pos_a,
        Some(FaceDirection::East),
        &pos_b,
        Some(FaceDirection::West),
        8,
    );
    let mut tank_a = SimpleFluidTank::new(4000);
    tank_a.set_fluid(Some(UniversalModSubstrate::probe_fluid_stack("synth_alpha:liquid_ruby", 1000)));
    substrate.register_fluid_endpoint(pos_a.clone(), Box::new(tank_a));
    substrate.register_fluid_endpoint(pos_b.clone(), Box::new(SimpleFluidTank::new(4000)));
    let moved_mb = substrate.transfer_fluid_between(&pos_a, None, &pos_b, None, 750);
    let mut bat_a = SimpleEnergyBuffer::new(10_000);
    bat_a.set_stored(4000);
    substrate.register_energy_endpoint(pos_a.clone(), Box::new(bat_a));
    substrate.register_energy_endpoint(pos_b.clone(), Box::new(SimpleEnergyBuffer::new(10_000)));
    let moved_fe = substrate.transfer_energy_between(&pos_a, None, &pos_b, None, 1500);
    check_entry(
        &mut out,
        &mut sb_first,
        "cross_mod_capability_bus_item_fluid_energy",
        moved_items == 8 && moved_mb == 750 && moved_fe == 1500,
        "substrate_cross_mod_transfer_bug",
        "items=8 mb=750 fe=1500",
        &format!("items={moved_items} mb={moved_mb} fe={moved_fe}"),
        "Cross-mod atomic Item+Fluid+Energy transfers between unknown mods succeed via BlockCapabilityBus",
    );

    let sig_render = classify_mod_compat_by_signals(&ModCompatSignals {
        render_engine_dominant: true,
        ..Default::default()
    });
    let sig_logistics = classify_mod_compat_by_signals(&ModCompatSignals {
        logistics_network_machine: true,
        ..Default::default()
    });
    let sig_generic = classify_mod_compat_by_signals(&ModCompatSignals::default());
    let sig_ok = matches!(sig_render, EngineCompatDisposition::NativeAccelerated { .. })
        && matches!(sig_logistics, EngineCompatDisposition::NativeGameplayPrimitive { .. })
        && sig_generic == EngineCompatDisposition::StandardModAdapter;
    check_entry(
        &mut out,
        &mut sb_first,
        "signal_driven_compat_classifier_zero_mod_names",
        sig_ok,
        "substrate_signal_classifier_bug",
        "NativeAccelerated && NativeGameplayPrimitive && StandardModAdapter",
        &sig_ok.to_string(),
        "Behavioral signal classifier routes unknown mods without relying on hardcoded mod IDs",
    );
    out.push(']');

    // ------------------------------------------------------------------
    // 9. mod_hybrid_tiering: Per-Mod Hybrid Lane assignment & unique ownership
    // ------------------------------------------------------------------
    out.push_str(",\"mod_hybrid_tiering\":[");
    let mut hy_first = true;
    let mixed_pack = vec![
        HybridModDescriptor {
            mod_id: "synth_perf_mod".into(),
            superseded_by_native: true,
            native_substrate_eligible: false,
            wasm_liftable: false,
            requires_jvm: true,
        },
        HybridModDescriptor {
            mod_id: "synth_alpha".into(),
            superseded_by_native: false,
            native_substrate_eligible: true,
            wasm_liftable: false,
            requires_jvm: false,
        },
        HybridModDescriptor {
            mod_id: "synth_lifted_wasm".into(),
            superseded_by_native: false,
            native_substrate_eligible: false,
            wasm_liftable: true,
            requires_jvm: false,
        },
        HybridModDescriptor {
            mod_id: "synth_jvm_complex".into(),
            superseded_by_native: false,
            native_substrate_eligible: false,
            wasm_liftable: false,
            requires_jvm: true,
        },
        // Duplicate entry must never cause double execution
        HybridModDescriptor {
            mod_id: "synth_alpha".into(),
            superseded_by_native: false,
            native_substrate_eligible: false,
            wasm_liftable: false,
            requires_jvm: true,
        },
    ];
    let lanes = plan_hybrid_mod_lanes(&mixed_pack, true, true);
    let lanes_no_jvm = plan_hybrid_mod_lanes(&mixed_pack, false, true);
    let hybrid_ok = lanes.len() == 4
        && lanes.get("synth_perf_mod") == Some(&HybridModLane::SupersededNative)
        && lanes.get("synth_alpha") == Some(&HybridModLane::NativeSubstrate)
        && lanes.get("synth_lifted_wasm") == Some(&HybridModLane::WasmZeroJvm)
        && lanes.get("synth_jvm_complex") == Some(&HybridModLane::JvmIsolated)
        && lanes_no_jvm.get("synth_jvm_complex") == Some(&HybridModLane::Unsupported)
        && lanes_no_jvm.get("synth_alpha") == Some(&HybridModLane::NativeSubstrate);
    check_entry(
        &mut out,
        &mut hy_first,
        "per_mod_hybrid_lane_assignment_unique_ownership",
        hybrid_ok,
        "hybrid_tier_bug",
        "4_unique_lanes_fastest_safe",
        &format!("len={} ok={hybrid_ok}", lanes.len()),
        "Mixed pack assigns each mod to fastest safe lane (Superseded/Native/WASM/JVM) with zero double-exec",
    );
    out.push(']');

    out.push('}');
    if let Some(parent) = out_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(out_path, out).expect("write mod probe json");
}
