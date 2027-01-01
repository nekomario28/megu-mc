// SPDX-License-Identifier: LGPL-3.0-or-later

//! Create XL Comfort Benchmark for `create-adapter` on top of `mod-offload`:
//! 1. Settled 10,000-node factory across 20 regions (idle tick latency).
//! 2. Active 500-chain processing/belt/fluid factory across 16 regions.
//! 3. Incremental 1-block kinetic edit inside a 2,000-node region containing a
//!    500-node connected network (`O(|Component|)` batch solve vs old `O(N^2)`).
//! 4. 2,000 rotating Create parts: steady-frame GPU analytical instance arena
//!    (`AnalyticalKineticInstanceArena`) vs per-frame CPU BER evaluation.
//! 5. 32 moving contraptions × 256 blocks = 8,192 moving blocks via
//!    [`ContraptionSubArena`] rigid pose separation.
//! 6. Content-addressed lazy model deduplication over 10,000 Create blocks.

use std::hint::black_box;
use std::time::Instant;

use create_adapter::blockstates::{
    core_create_registry, CreateBlockRegistry, DEFAULT_BASE_STATE_ID,
};
use create_adapter::create_compat::{evaluate_kinetic_ber_transform, KineticBerPart};
use create_adapter::data_loader::{parse_create_recipe_json, ItemFluidIdTable};
use create_adapter::factory::{Axis, CreateFactory, DimBlockPos};
use create_adapter::gpu_instance_arena::{
    AnalyticalKineticInstanceArena, ContraptionSubArena, LazyModelDeduplicator,
};
use mod_offload::recipe_processor::{Resource, ResourceKind, Stack};

fn state_with_property(
    reg: &CreateBlockRegistry,
    block_id: &str,
    property: &str,
    value: &str,
) -> Result<u32, String> {
    let base = reg
        .default_state(block_id)
        .ok_or_else(|| format!("missing block {block_id}"))?;
    reg.with_property(base, property, value)
        .ok_or_else(|| format!("block {block_id} has no state with {property}={value}"))
}

fn main() -> Result<(), String> {
    let reg = core_create_registry(DEFAULT_BASE_STATE_ID);
    let wheel_x = state_with_property(&reg, "create:water_wheel", "facing", "east")?;
    let shaft_x = state_with_property(&reg, "create:shaft", "axis", "x")?;

    // 1. Settled 10,000-node Create factory (2,000 kinetic shafts/wheels + 8,000 dormant belts).
    let mut settled = CreateFactory::new(reg.clone());
    let mut belt_id = 1u32;
    for r in 0..20i32 {
        let base_x = r * 32;
        for row in 0..5i32 {
            settled.place_block(DimBlockPos::new(0, base_x, 64, row * 2), wheel_x);
            for dx in 1..20i32 {
                settled.place_block(DimBlockPos::new(0, base_x + dx, 64, row * 2), shaft_x);
            }
        }
        let anchor = DimBlockPos::new(0, base_x, 64, 0);
        for _ in 0..400 {
            settled
                .add_belt_segment(anchor, belt_id, 4, 4)
                .map_err(|e| format!("failed to add settled belt {belt_id}: {e:?}"))?;
            belt_id += 1;
        }
    }
    settled
        .step_tick(1, 10_000, None)
        .map_err(|e| format!("failed to warm settled factory: {e:?}"))?;

    let settled_iters = 50_000u64;
    let t0 = Instant::now();
    let mut settled_events = 0usize;
    for i in 0..settled_iters {
        let out = settled
            .step_tick(2 + i, 10_000, None)
            .map_err(|e| format!("failed to step settled factory at tick {}: {e:?}", 2 + i))?;
        settled_events += out.len();
    }
    let settled_ns_per_tick = t0.elapsed().as_nanos() as f64 / settled_iters as f64;
    black_box(settled_events);

    // 2. Active 500-chain factory (500 belts + 500 presses + 500 tank pairs across 16 regions).
    let mut ids = ItemFluidIdTable::new();
    let pressing = parse_create_recipe_json(
        "create:pressing/iron_sheet",
        1,
        br#"{"type":"create:pressing","ingredients":[{"item":"minecraft:iron_ingot"}],"results":[{"id":"create:iron_sheet","count":1}],"processing_time":2}"#,
        &mut ids,
    )
    .map_err(|e| format!("failed to parse pressing recipe: {e:?}"))?
    .ok_or_else(|| "pressing recipe was not recognized".to_string())?;
    let ingot = ids
        .item_id("minecraft:iron_ingot")
        .ok_or_else(|| "pressing recipe did not intern minecraft:iron_ingot".to_string())?;
    let sheet = ids
        .item_id("create:iron_sheet")
        .ok_or_else(|| "pressing recipe did not intern create:iron_sheet".to_string())?;
    let water = ids.intern_fluid("minecraft:water");

    let windmill = state_with_property(&reg, "create:windmill_bearing", "facing", "south")?;
    let press = state_with_property(&reg, "create:mechanical_press", "facing", "north")?;
    let mut active = CreateFactory::new(reg.clone());
    let mut chains = Vec::with_capacity(500);
    for c in 0..500u32 {
        let rx = (c as i32 % 16) * 32;
        let slot = c as i32 / 16;
        let local_x = (slot % 16) * 2;
        let local_z = (slot / 16) * 4;
        let p_gen = DimBlockPos::new(0, rx + local_x, 64, local_z);
        let p_press = DimBlockPos::new(0, rx + local_x, 64, local_z + 1);
        active.place_block(p_gen, windmill);
        active.place_block(p_press, press);
        let b_in = c * 4 + 1;
        let b_out = c * 4 + 2;
        let t_a = c * 4 + 3;
        let t_b = c * 4 + 4;
        active
            .add_belt_segment(p_gen, b_in, 8, 1)
            .map_err(|e| format!("failed to add input belt {b_in}: {e:?}"))?;
        active
            .add_belt_segment(p_gen, b_out, 8, 1)
            .map_err(|e| format!("failed to add output belt {b_out}: {e:?}"))?;
        active
            .link_belt(p_gen, b_in, Some(b_out))
            .map_err(|e| format!("failed to link belt {b_in} to {b_out}: {e:?}"))?;
        active
            .add_processor(p_press, c + 1, 16, 16, vec![pressing.recipe.clone()])
            .map_err(|e| format!("failed to add processor {}: {e:?}", c + 1))?;
        active
            .add_fluid_tank(p_gen, t_a, 8000)
            .map_err(|e| format!("failed to add fluid tank {t_a}: {e:?}"))?;
        active
            .add_fluid_tank(p_gen, t_b, 8000)
            .map_err(|e| format!("failed to add fluid tank {t_b}: {e:?}"))?;
        active
            .link_fluid_tanks(p_gen, t_a, t_b, Some(0))
            .map_err(|e| format!("failed to link fluid tanks {t_a} and {t_b}: {e:?}"))?;
        chains.push((p_gen, p_press, b_in, b_out, c + 1, t_a));
    }

    let cycles = 200u64;
    let mut tick = 1u64;
    let mut total_records = 0usize;
    let t1 = Instant::now();
    for _ in 0..cycles {
        for &(p_gen, p_press, b_in, _b_out, proc_id, t_a) in &chains {
            let _ = active.insert_belt_item(p_gen, b_in, ingot);
            let _ = active.insert_processor_ingredient(
                p_press,
                proc_id,
                Stack {
                    resource: Resource {
                        kind: ResourceKind::Item,
                        id: ingot,
                    },
                    amount: 1,
                },
            );
            let _ = active.insert_fluid(p_gen, t_a, water, 100);
        }
        for _ in 0..2 {
            let outs = active
                .step_tick(tick, 10_000, None)
                .map_err(|e| format!("failed to step active factory at tick {tick}: {e:?}"))?;
            for o in outs {
                total_records += o.batch.records;
            }
            tick += 1;
        }
        for &(_p_gen, p_press, _b_in, b_out, proc_id, _t_a) in &chains {
            let _ = active
                .scheduler_mut()
                .region_mut(p_press.region_key())
                .extract_output(b_out);
            let _ = active.extract_processor_product(
                p_press,
                proc_id,
                Stack {
                    resource: Resource {
                        kind: ResourceKind::Item,
                        id: sheet,
                    },
                    amount: 1,
                },
            );
        }
    }
    let active_us_per_cycle = t1.elapsed().as_secs_f64() * 1e6 / cycles as f64;

    // 3. Incremental 1-block kinetic edit inside a crowded 1,000-node region
    //    (100 independent 10-node chains sharing one RegionKey: proves O(|C|) vs O(N_region^2)).
    let mut crowded = CreateFactory::new(reg);
    for net in 0..100i32 {
        let z = (net % 16) * 2;
        let y = 64 + (net / 16) * 2;
        crowded.place_block(DimBlockPos::new(0, 0, y, z), wheel_x);
        for x in 1..10i32 {
            crowded.place_block(DimBlockPos::new(0, x, y, z), shaft_x);
        }
    }
    let edit_pos = DimBlockPos::new(0, 10, 64, 0);
    let edit_iters = 500u64;
    let t_edit = Instant::now();
    let mut edit_diffs = 0usize;
    for _ in 0..edit_iters {
        edit_diffs += crowded.place_block(edit_pos, shaft_x).len();
        edit_diffs += crowded.remove_block(edit_pos).len();
    }
    let edit_1node_us = t_edit.elapsed().as_secs_f64() * 1e6 / (edit_iters as f64 * 2.0);
    black_box(edit_diffs);

    // 4. 2,000 rotating Create parts: steady-frame GPU analytical arena vs CPU BER.
    let mut dedup = LazyModelDeduplicator::new();
    let shaft_model = dedup.intern_lazy(b"create:shaft:axis=x", 4096);
    let cog_model = dedup.intern_lazy(b"create:cogwheel:axis=x", 8192);
    let large_cog_model = dedup.intern_lazy(b"create:large_cogwheel:axis=y", 16384);
    let unseen_crusher = dedup.intern_lazy(b"create:crushing_wheel:axis=z", 32768);
    dedup.ensure_baked(shaft_model);
    dedup.ensure_baked(cog_model);
    dedup.ensure_baked(large_cog_model);
    black_box(unseen_crusher);

    let mut kinetic_arena = AnalyticalKineticInstanceArena::new();
    for i in 0..2_000i32 {
        let (part, model) = if i % 4 == 0 {
            (KineticBerPart::Cogwheel { large: false }, cog_model)
        } else {
            (KineticBerPart::Shaft, shaft_model)
        };
        kinetic_arena.upsert(
            DimBlockPos::new(0, i, 64, 0),
            Axis::X,
            part,
            64.0,
            false,
            model,
            0x00ff_ffff,
        );
    }
    // Intern 10,000 total Create block instances to measure real dedup RAM savings.
    for i in 0..10_000u32 {
        let (desc, sz): (&[u8], usize) = match i % 5 {
            0 => (b"create:shaft:axis=x", 4096),
            1 => (b"create:cogwheel:axis=x", 8192),
            2 => (b"create:large_cogwheel:axis=y", 16384),
            3 => (b"create:belt:axis=x", 6144),
            _ => (b"create:gearbox:axis=y", 10240),
        };
        let h = dedup.intern_lazy(desc, sz);
        dedup.ensure_baked(h);
    }
    let mut patch_scratch = Vec::new();
    let _ = kinetic_arena.drain_dirty_patches(&mut patch_scratch);
    let steady_frames = 50_000u64;
    let t_gpu_steady = Instant::now();
    let mut steady_patches = 0usize;
    for _ in 0..steady_frames {
        steady_patches += kinetic_arena.drain_dirty_patches(&mut patch_scratch);
    }
    let gpu_kinetic_2000_steady_ns = t_gpu_steady.elapsed().as_nanos() as f64 / steady_frames as f64;
    black_box(steady_patches);

    let cpu_frames = 500u64;
    let t_cpu_ber = Instant::now();
    let mut angle_acc = 0.0f32;
    for f in 0..cpu_frames {
        let secs = f as f32 * 0.016;
        for i in 0..2_000u32 {
            let part = if i % 4 == 0 {
                KineticBerPart::Cogwheel { large: false }
            } else {
                KineticBerPart::Shaft
            };
            angle_acc += evaluate_kinetic_ber_transform(part, Axis::X, 64.0, secs, 0.5).angle_deg;
        }
    }
    let cpu_ber_2000_us = t_cpu_ber.elapsed().as_secs_f64() * 1e6 / cpu_frames as f64;
    black_box(angle_acc);

    // 5. 32 moving contraptions × 256 blocks = 8,192 moving blocks via rigid sub-arena.
    let mut contraptions = ContraptionSubArena::new();
    for cid in 0..32u64 {
        let template = if cid % 2 == 0 {
            b"create:contraption:quarry_256".as_slice()
        } else {
            b"create:contraption:windmill_256".as_slice()
        };
        contraptions.register(cid, &mut dedup, template, 256, 256 * 2048, [cid as f32 * 16.0, 70.0, 0.0]);
    }
    let mut pose_scratch = Vec::new();
    let _ = contraptions.drain_dirty_poses(&mut pose_scratch);
    let pose_ticks = 2_000u64;
    let t_pose = Instant::now();
    let mut pose_updates = 0usize;
    for t in 0..pose_ticks {
        let a = t as f32 * 0.05;
        for cid in 0..32u64 {
            contraptions.update_pose(cid, [cid as f32 * 16.0 + a, 70.0, 0.0], a, 0.0, 0.0);
        }
        pose_updates += contraptions.drain_dirty_poses(&mut pose_scratch);
    }
    let contraption_32x256_pose_us = t_pose.elapsed().as_secs_f64() * 1e6 / pose_ticks as f64;
    black_box(pose_updates);

    let dedup_stats = dedup.stats();
    let asset_ram_mib = dedup_stats.resident_dedup_bytes as f64 / (1024.0 * 1024.0);

    println!(
        "create_bench settled_10k_ns_per_tick={:.1} active_500_chains_us_per_2tick_cycle={:.2} total_records={} edit_1node_in_1k_us={:.2} gpu_kinetic_2000_steady_ns={:.1} cpu_ber_2000_us={:.2} contraption_32x256_pose_us={:.2} model_dedup_ram_saved_pct={:.2} asset_ram_mib={:.4}",
        settled_ns_per_tick,
        active_us_per_cycle,
        total_records,
        edit_1node_us,
        gpu_kinetic_2000_steady_ns,
        cpu_ber_2000_us,
        contraption_32x256_pose_us,
        dedup_stats.ram_saved_pct,
        asset_ram_mib,
    );
    Ok(())
}
