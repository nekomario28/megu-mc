// SPDX-License-Identifier: LGPL-3.0-or-later
//! Offline CLI probe and worldgen diagnostic subcommands extracted out of `main()`.
use super::*;

trait CliOk<T> {
    fn cli_ok(self, msg: &str) -> Result<T, String>;
}

impl<T> CliOk<T> for Option<T> {
    fn cli_ok(self, msg: &str) -> Result<T, String> {
        self.ok_or_else(|| msg.to_string())
    }
}

impl<T, E: std::fmt::Display> CliOk<T> for Result<T, E> {
    fn cli_ok(self, msg: &str) -> Result<T, String> {
        self.map_err(|e| format!("{msg}: {e}"))
    }
}

pub(crate) fn run_worldgen_cli_probes(probe_args: &[String]) -> Result<bool, String> {
    if probe_args
        .first()
        .is_some_and(|arg| arg == "--worldgen-cell")
    {
        // The terrain stage of one cell, with the aquifer's mark flag: the pair a
        // `NoiseBasedChunkGenerator`/`WorldCarver` mark is decided from. `fluid` is
        // `true` when the state carries a fluid and `mark` when
        // `Aquifer.shouldScheduleFluidUpdate()` held after the call that produced it.
        assert_eq!(
            probe_args.len(),
            6,
            "usage: --worldgen-cell <overworld|nether|end> <seed> <x> <y> <z>"
        );
        let preset = worldgen::NoisePreset::parse(&probe_args[1])
            .cli_ok("implemented biome source: overworld, nether or end")?;
        let seed = probe_args[2].parse::<i64>().cli_ok("signed 64-bit seed")? as u64;
        let coordinate = |i: usize| probe_args[i].parse::<i32>().cli_ok("block coordinate");
        let (x, y, z) = (coordinate(3)?, coordinate(4)?, coordinate(5)?);
        let reg = block_registry::breg().cli_ok("block registry")?;
        let mut generator =
            worldgen::Gen::load_preset(seed, name_to_state, preset).cli_ok("load noise preset")?;
        let cols = generator.cols(x >> 4, z >> 4).cli_ok("chunk columns")?;
        let density = generator.block_density(&cols, x, y, z);
        let state = generator.terrain_cell(&cols, x, y, z);
        let mark = generator.aq_schedule_fluid_update();
        // The two questions vanillas fill asks separately: what the aquifer answered, and
        // whether that answer carried `shouldScheduleFluidUpdate`. `fill=` is the answer with
        // the density the fill used (the carver asks with 0.0), so a cell where the surface
        // material wins can still be told apart from one the aquifer never reached.
        let fill = generator.aq_state(x, y, z, density);
        let mark_fill = generator.aq_schedule_fluid_update();
        println!(
            "{} density={density} fill={} mark_fill={mark_fill} mark={mark}",
            reg.name_of(state),
            fill.map_or("null".to_string(), |st| format!(
                "{}/{}(sched={})",
                reg.name_of(st),
                reg.fluid_name(st),
                st
            )),
        );
        return Ok(true);
    }
    if probe_args
        .first()
        .is_some_and(|arg| arg == "--worldgen-biome")
    {
        assert_eq!(
            probe_args.len(),
            6,
            "usage: --worldgen-biome <overworld|nether|end> <seed> <quart-x> <quart-y> <quart-z>"
        );
        let preset = worldgen::NoisePreset::parse(&probe_args[1])
            .cli_ok("implemented biome source: overworld, nether or end")?;
        let seed = probe_args[2].parse::<i64>().cli_ok("signed 64-bit seed")? as u64;
        let coordinate = |i: usize| probe_args[i].parse::<i32>().cli_ok("quart coordinate");
        let mut generator =
            worldgen::Gen::load_preset(seed, name_to_state, preset).cli_ok("load noise preset")?;
        let (_, leaf) = generator
            .biome_quart(coordinate(3)?, coordinate(4)?, coordinate(5)?, None)
            .cli_ok("sample biome")?;
        println!(
            "{}",
            generator.biome_name_of_leaf(leaf).cli_ok("biome identity")?
        );
        return Ok(true);
    }
    if probe_args
        .first()
        .is_some_and(|arg| arg == "--worldgen-template")
    {
        assert!(
            probe_args.len() == 2 || probe_args.len() == 4 || probe_args.len() == 5,
            "usage: --worldgen-template <compressed-nbt-path> [mirror-index rotation-index [processor-list-json-for-air-preview]]"
        );
        let bytes = std::fs::read(&probe_args[1]).cli_ok("read compressed template")?;
        let (_, root) = nbt::read_gzip(&bytes, 16 * 1024 * 1024).cli_ok("decode template NBT")?;
        let reg = block_registry::breg().cli_ok("block registry")?;
        let template = structure_template::Template::load(&root, reg).cli_ok("load template")?;
        let mirror = structure_transform::Mirror::from_index(
            probe_args
                .get(2)
                .map(|s| s.parse().cli_ok("mirror index"))
                .transpose()?.unwrap_or(0),
        )
        .cli_ok("mirror index 0..=2")?;
        let rotation = structure_transform::Rotation::from_index(
            probe_args
                .get(3)
                .map(|s| s.parse().cli_ok("rotation index"))
                .transpose()?.unwrap_or(0),
        )
        .cli_ok("rotation index 0..=3")?;
        println!(
            "size={:?} palettes={} entities={}",
            template.size,
            template.palettes.len(),
            template.entities.len()
        );
        let layout = template
            .block_layout(reg)
            .cli_ok("serialize template layout")?;
        let digest: String = generation_math::sha256(&layout)
            .iter()
            .map(|v| format!("{v:02x}"))
            .collect();
        println!("loaded_layout_sha256={digest}");
        let bounds =
            structure_transform::bounds(template.size, (0, 0, 0), (0, 0, 0), mirror, rotation);
        println!(
            "transformed_bounds={bounds:?} preview_blocks={}",
            template
                .transformed_blocks(0, mirror, rotation, (0, 0, 0), (0, 0, 0))
                .cli_ok("transform template blocks")?
                .len()
        );
        if let Some(path) = probe_args.get(4) {
            let bytes = std::fs::read(path).cli_ok("read processor-list JSON")?;
            let config = jparse(&bytes).cli_ok("processor-list JSON")?;
            let processors = structure_template::Processor::list(&config, reg)
                .cli_ok("supported template processors and required children")?;
            let air = reg.checked_state("minecraft:air", &[]).cli_ok("air state")?;
            let processed = template
                .process_blocks(
                    0,
                    structure_template::Placement {
                        origin: (0, 0, 0),
                        pivot: (0, 0, 0),
                        mirror,
                        rotation,
                    },
                    &processors,
                    reg,
                    |_| air,
                    |p| {
                        generation_math::Lcg::new(
                            generation_math::hash_block_pos(p.0, p.1, p.2) as u64
                        )
                        .next_f32()
                    },
                )
                .cli_ok("process template preview")?;
            let mut preview = template.clone();
            preview.palettes = vec![processed];
            let digest: String =
                generation_math::sha256(&preview.block_layout(reg).cli_ok("processed layout")?)
                    .iter()
                    .map(|v| format!("{v:02x}"))
                    .collect();
            println!("processor_preview_world=minecraft:air random=position_seeded writes=0");
            println!(
                "processed_pre_placement_blocks={} layout_sha256={digest}",
                preview.palettes[0].len()
            );
        }
        for info in &template.entities {
            println!(
                "entity pos={:?} block_pos={:?} nbt_type={}",
                structure_transform::entity(info.pos, mirror, rotation, (0, 0, 0)),
                info.block_pos,
                info.nbt.id()
            );
        }
        return Ok(true);
    }
    if probe_args
        .first()
        .is_some_and(|arg| arg == "--worldgen-structure-candidates")
    {
        assert_eq!(
            probe_args.len(),
            4,
            "usage: --worldgen-structure-candidates <seed> <chunk-x> <chunk-z>"
        );
        let seed = probe_args[1].parse::<i64>().cli_ok("signed 64-bit seed")? as u64;
        let x = probe_args[2].parse::<i32>().cli_ok("chunk x")?;
        let z = probe_args[3].parse::<i32>().cli_ok("chunk z")?;
        let mut sets: Vec<_> = worldgen::Gen::dp_files("structure_set")
            .into_iter()
            .collect();
        assert!(!sets.is_empty(), "structure-set datapack unavailable");
        sets.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, bytes) in sets {
            let config = jparse(&bytes).cli_ok("structure-set JSON")?;
            let p = config.get("placement").cli_ok("structure-set placement")?;
            let integer = |field| -> Result<i32, String> {
                match p.get(field) {
                    Some(J::Num(v))
                        if v.fract() == 0.0 && *v >= i32::MIN as f64 && *v <= i32::MAX as f64 =>
                    {
                        Ok(*v as i32)
                    }
                    _ => Err(format!("invalid {field} in {name}")),
                }
            };
            match p.get("type").map(J::str) {
                Some("minecraft:random_spread") => {}
                Some("minecraft:concentric_rings") => {
                    let points = structure_placement::concentric_rings(
                        seed,
                        integer("distance")?,
                        integer("spread")?,
                        integer("count")?,
                        |_, _| None,
                    )
                    .cli_ok("valid concentric rings")?;
                    println!("{name}\t{points:?}\tpreferred_biome_relocation_unchecked=true\tbiome_and_pieces_unchecked=true");
                    continue;
                }
                other => return Err(format!("unsupported placement type {other:?} in {name}")),
            }
            let spread = match p.get("spread_type").map(J::str).unwrap_or("linear") {
                "linear" => structure_placement::Spread::Linear,
                "triangular" => structure_placement::Spread::Triangular,
                other => return Err(format!("unknown spread type {other} in {name}")),
            };
            let method = match p
                .get("frequency_reduction_method")
                .map(J::str)
                .unwrap_or("default")
            {
                "default" => structure_placement::FrequencyReduction::Default,
                "legacy_type_1" => structure_placement::FrequencyReduction::LegacyType1,
                "legacy_type_2" => structure_placement::FrequencyReduction::LegacyType2,
                "legacy_type_3" => structure_placement::FrequencyReduction::LegacyType3,
                other => return Err(format!("unknown frequency method {other} in {name}")),
            };
            let frequency = match p.get("frequency") {
                None => 1.0,
                Some(J::Num(v)) if (0.0..=1.0).contains(v) => *v as f32,
                _ => return Err(format!("invalid placement frequency in {name}")),
            };
            let salt = integer("salt")?;
            let placement = structure_placement::RandomSpread::new(
                integer("spacing")?,
                integer("separation")?,
                salt,
                spread,
            )
            .cli_ok("valid random-spread parameters")?;
            let candidate = placement.candidate(seed, x, z);
            println!("{name}\t{},{}\tfrequency={}\texclusion_unchecked={}\tbiome_and_pieces_unchecked=true", candidate.0, candidate.1,
                method.allows(seed, salt, candidate.0, candidate.1, frequency), p.get("exclusion_zone").is_some());
        }
        return Ok(true);
    }
    if probe_args
        .first()
        .is_some_and(|arg| arg.starts_with("--fabric-probe") || arg.starts_with("--fabric-trample"))
    {
        #[cfg(feature = "fabric-probe")]
        {
            if let Err(error) = java_compat::run(&probe_args) {
                eprintln!("[fabric-probe] {error}");
                std::process::exit(1);
            }
            return Ok(true);
        }
        #[cfg(not(feature = "fabric-probe"))]
        {
            eprintln!("Rebuild with --features fabric-probe to run the diagnostic");
            std::process::exit(1);
        }
    }

    if probe_args
        .first()
        .is_some_and(|arg| arg == "--paletted-bench")
    {
        run_paletted_bench();
        return Ok(true);
    }

    // quick profile: MEGU_WG_PROFILE=n generates n^2 chunks then exits
    if let Ok(n) = std::env::var("MEGU_WG_PROFILE") {
        let seed: u64 = std::env::var("MEGU_SEED")
            .ok()
            .map(|v| {
                worldgen::parse_world_seed(&v)
                    .cli_ok("MEGU_SEED must be a signed long or its unsigned bit pattern")
            })
            .transpose()?
            .unwrap_or(0);
        let preset = std::env::var("MEGU_WG_PRESET").unwrap_or_else(|_| "overworld".into());
        let preset =
            worldgen::NoisePreset::parse(&preset).cli_ok("implemented offline noise preset")?;
        if preset != worldgen::NoisePreset::Overworld
            && (std::env::var_os("MEGU_WG_LEAF_RUNTIME_DUMP").is_some()
                || std::env::var_os("MEGU_WG_DIAG_LOAD_WORLD").is_some())
        {
            eprintln!("[wg] dimension-specific tick/save diagnostics are not implemented");
            std::process::exit(2);
        }
        if !worldgen::init_preset(seed, name_to_state, preset) {
            eprintln!("[wg] load failed");
            return Ok(true);
        }
        let n: i32 = n.parse().unwrap_or(4);
        let t0 = Instant::now();
        for cx in 0..n {
            for cz in 0..n {
                let Some(c) = worldgen::chunk_cols(cx, cz) else {
                    continue;
                };
                let _ = c.surface(0, 0);
            }
        }
        eprintln!(
            "[wgprof] {}x{} chunks in {:?} ({:.1} ms/chunk)",
            n,
            n,
            t0.elapsed(),
            t0.elapsed().as_secs_f64() * 1000.0 / (n * n) as f64
        );
        {
            let c = worldgen::EVAL_COUNT.swap(0, std::sync::atomic::Ordering::Relaxed);
            if c > 0 {
                eprintln!(
                    "[wgprof] eval_c calls: {} ({:.0} per chunk)",
                    c,
                    c as f64 / (n * n) as f64
                );
            }
        }
        if std::env::var_os("MEGU_DFSTATS").is_some() {
            eprint!("{}", worldgen::df_stats());
        }
        if let Ok(spec) = std::env::var("MEGU_DFDUMP") {
            worldgen::dfdump(&spec);
        }
        if let Ok(spec) = std::env::var("MEGU_BIOME_DUMP") {
            worldgen::biome_dump(&spec);
        }
        if let Ok(spec) = std::env::var("MEGU_HM_DUMP") {
            generation_context::hm_dump(&spec, feature::populate);
        }
        if let Ok(spec) = std::env::var("MEGU_BIOME_AT") {
            worldgen::biome_at_dump(&spec);
        }
        if let Ok(path) = std::env::var("MEGU_WG_DUMP") {
            if std::env::var("MEGU_WG_DIAG_LOAD_WORLD").as_deref() == Ok("1") {
                load_world().cli_ok("load diagnostic world save")?;
            }
            // Offline block dump for parity diffs: `MEGU_WG_DUMP_N` chunks per
            // side from (0,0), each section in the send layout `(ly<<8)|(lz<<4)|lx`.
            // `tools/carver_diff.py` reads it against a vanilla region file.
            let n: i32 = std::env::var("MEGU_WG_DUMP_N")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(6);
            let ox: i32 = std::env::var("MEGU_WG_DUMP_X")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let oz: i32 = std::env::var("MEGU_WG_DUMP_Z")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            // Which window a dump covers. Default `world` = the **world** window from
            // `dimension_type`: the Nether and the End store 16 sections while their
            // terrain covers 8, and a comparison has to look at the same rectangle on
            // both sides. `noise` reproduces the pre-split 0/128 dump, which is what the
            // existing `nat-4242-nether-*` rows were captured in (and therefore what the
            // reader of those rows expects): `tools/port_triage.py
            // --height-window noise` sets it together with the triage window, so the dump
            // length and the compared window cannot disagree.
            let (lo, hi) = match std::env::var("MEGU_WG_DUMP_WINDOW").as_deref() {
                Err(std::env::VarError::NotPresent) | Ok("world") => {
                    (worldgen::world_min_y(), worldgen::world_max_y())
                }
                Ok("noise") => (worldgen::min_y(), worldgen::max_y()),
                other => {
                    eprintln!(
                        "[wgdump] invalid MEGU_WG_DUMP_WINDOW {other:?}; expected world or noise"
                    );
                    std::process::exit(2);
                }
            };
            let dump_workers = gen_workers();
            // `MEGU_POP_WAVE_COLORED=1` reorders population across the wave, which is faster
            // but produces a different world: measured on the 256ch dump, strict order hashes
            // 9497a3d1b10829d6 and colored 9c56075ba8aca067. A dump is the input a parity SHA
            // is taken from, so say so loudly instead of letting a speed run be mistaken for a
            // vanilla-order capture.
            if worldgen::Gen::pop_wave_colored() {
                eprintln!(
                    "[wgdump] WARNING MEGU_POP_WAVE_COLORED=1: non-vanilla population order; \
                     this dump is NOT a strict-order parity capture (SHA will differ)"
                );
            }
            let dump_round = (dump_workers > 1).then(crate::feature::starts_round_begin);
            // The owner shares the round's start cache too: it computes the same starts while
            // the feature layer runs, and recomputing them per chunk was the rest of the
            // duplicated cost (measured: 9.72 s with the workers-only sharing against 7.16 s
            // when the owner shared as well, on the 64-chunk full dump).
            if let Some(round) = dump_round {
                let _ = worldgen::with_gen(|g| g.starts_round = Some(round));
            }
            if let Ok(order_path) = std::env::var("MEGU_POP_ORDER") {
                let fail = |message: String| -> ! {
                    eprintln!("[wgdump] population plan: {message}");
                    std::process::exit(2);
                };
                if std::env::var_os("MEGU_POP_REGION").is_some() {
                    fail("MEGU_POP_ORDER and MEGU_POP_REGION are mutually exclusive".into());
                }
                let text = std::fs::read_to_string(&order_path)
                    .unwrap_or_else(|error| fail(format!("{order_path}: {error}")));
                let allow_extra = match std::env::var("MEGU_POP_ORDER_SCOPE").as_deref() {
                    Err(std::env::VarError::NotPresent) | Ok("exact") => false,
                    Ok("recorded") => true,
                    other => fail(format!(
                        "invalid MEGU_POP_ORDER_SCOPE {other:?}; expected exact or recorded"
                    )),
                };
                let plan = worldgen::parse_population_order(&text, ox, oz, n, allow_extra)
                    .unwrap_or_else(|error| fail(error));
                // The terrain stage runs before the plan, not lazily inside it. Vanilla's
                // `SURFACE` precedes `CARVERS`/`FEATURES` for a chunk, and the marks that
                // stage files have to be in the chunk's `postProcessing` bucket *before* that
                // chunk is promoted - and a promotion happens inside the plan, at the end of
                // the populate that completes its 3x3. Building the rows here (on the same
                // scratch generators the dump uses) is also what makes the marks independent
                // of the worker count: they are decided by the terrain pass, not by whichever
                // section the dump happens to ask for first.
                prefetch_terrain_group(&plan.order, lo, hi, dump_workers, dump_round);
                let requested = plan.order.len();
                let executed = worldgen::with_gen(|g| {
                    g.populate_plan(plan, feature::populate, worldgen::PopulateMode::Parallel)
                })
                    .unwrap_or_else(|| fail("generator not initialized".into()));
                if executed != requested {
                    fail(format!("{executed} of {requested} chunks executed; plan overlaps prior population (use MEGU_WG_PROFILE=0)"));
                }
                eprintln!(
                    "[wgdump] population plan {order_path}: {executed} source chunks executed (scope={})",
                    if allow_extra { "recorded" } else { "exact" }
                );
            }
            let mut out: Vec<u8> = Vec::new();
            let t1 = Instant::now();
            // The request box, in the dump's own order (dz outer, dx inner). One group of
            // chunks has its base terrain built in parallel before the serial section loop
            // touches it; the feature pass stays in that loop, in this order.
            let keys: Vec<(i32, i32)> = (0..n)
                .flat_map(|dz| (0..n).map(move |dx| (ox + dx, oz + dz)))
                .collect();
            // `keys.chunks(group_size)` needs a non-zero size: both arms are
            // bounded below by `terrain_group(..) = (workers * 2).max(1) >= 1`,
            // and the parallel arm's own `dump_workers * 20` (>= 20) is only
            // clamped up from there. The cap of 512 chunks bounds one parallel
            // arm's `out` tail at 512 * sections * 16 KiB, which is why the
            // group size, not the worker count, decides that peak.
            let group_size = (dump_workers * 64).clamp(64, 512);
            let mut prefetched_keys: HashSet<(i32, i32)> = HashSet::new();
            let mut t_pref_ns = 0u128;
            let mut t_pop_ns = 0u128;
            let mut t_take_ns = 0u128;
            let mut t_mat_ns = 0u128;
            for chunk_group in keys.chunks(group_size) {
                // Prefetch each group plus its 1-chunk decoration halo (deduplicated
                // across groups) so carvers and features read 100% prefetched base rows
                // instead of falling back to single-cell density/aquifer evaluation.
                let mut to_prefetch: Vec<(i32, i32)> =
                    Vec::with_capacity(chunk_group.len().saturating_mul(2));
                for &(cx, cz) in chunk_group {
                    for dz in -1..=1 {
                        for dx in -1..=1 {
                            let k = (cx + dx, cz + dz);
                            if prefetched_keys.insert(k) {
                                to_prefetch.push(k);
                            }
                        }
                    }
                }
                let tp0 = Instant::now();
                prefetch_terrain_group(&to_prefetch, lo, hi, dump_workers, dump_round);
                t_pref_ns += tp0.elapsed().as_nanos();
                let tp1 = Instant::now();
                let sec_count = ((hi - lo).max(0) / 16 + 1) as usize;
                let top_aligned = lo + (sec_count as i32) * 16;
                let batches = worldgen::with_gen(|g| {
                    g.ensure_populated_batch(chunk_group, crate::feature::populate, worldgen::PopulateMode::Parallel);
                    t_pop_ns += tp1.elapsed().as_nanos();
                    let tp2 = Instant::now();
                    let b = g.take_columns_sections_batch(
                        chunk_group,
                        lo,
                        top_aligned,
                        crate::feature::populate,
                    );
                    t_take_ns += tp2.elapsed().as_nanos();
                    b
                })
                .unwrap_or_default();
                let tp3 = Instant::now();
                let chunk_bytes = sec_count * 4096 * 4;
                if dump_workers > 1 && batches.len() > 1 {
                    let batch_count = batches.len();
                    let out_base = out.len();
                    out.resize(out_base + batch_count * chunk_bytes, 0);
                    let mut slots: Vec<Option<worldgen::ColumnSectionBatch>> =
                        batches.into_iter().map(Some).collect();
                    let per = batch_count
                        .div_ceil(dump_workers.min(batch_count))
                        .max(1);
                    let out_tail = &mut out[out_base..];
                    worldgen::bg_scope!(|s| {
                        for (sslice, bslice) in slots
                            .chunks_mut(per)
                            .zip(out_tail.chunks_mut(per * chunk_bytes))
                        {
                            s.spawn(move || {
                                for (slot, chunk_dst) in
                                    sslice.iter_mut().zip(bslice.chunks_exact_mut(chunk_bytes))
                                {
                                    if let Some(batch) = slot.take() {
                                        let (rows_list, _, _) = batch.into_parts();
                                        let mut off = 0usize;
                                        for (_sy, rows) in rows_list {
                                            let sec_dst = &mut chunk_dst[off..off + 4096 * 4];
                                            write_le_rows(sec_dst, &rows);
                                            off += 4096 * 4;
                                        }
                                    }
                                }
                            });
                        }
                    });
                } else {
                    for batch in batches {
                        let (rows_list, _, _) = batch.into_parts();
                        for (_sy, rows) in rows_list {
                            let base = out.len();
                            out.resize(base + SECTION_CELLS * 4, 0);
                            write_le_rows(&mut out[base..], &rows);
                        }
                    }
                }
                t_mat_ns += tp3.elapsed().as_nanos();
            }
            if worldgen::m3_on() {
                eprintln!(
                    "[wgdump-prof] prefetch={:.1}ms populate={:.1}ms take={:.1}ms mat={:.1}ms",
                    t_pref_ns as f64 / 1e6,
                    t_pop_ns as f64 / 1e6,
                    t_take_ns as f64 / 1e6,
                    t_mat_ns as f64 / 1e6,
                );
            }
            if let Some(round) = dump_round {
                let _ = worldgen::with_gen(|g| g.starts_round = None);
                crate::feature::starts_round_end(round);
            }
            if let Err(err) = std::fs::write(&path, &out) {
                eprintln!("[wgdump] write {path} failed: {err}");
            }
            if let Ok(canon_path) = std::env::var("MEGU_WG_DUMP_CANON") {
                // Canonical state strings, one per non-air cell, for a comparison that can see
                // a property: the binary dump above is numeric and a name-level diff hides a
                // stair facing the wrong way.
                let reg = crate::block_registry::breg().cli_ok("block registry required")?;
                let mut text = String::new();
                let chunk_span = (hi - lo + 1) as usize * 256;
                for dz in 0..n {
                    for dx in 0..n {
                        let base = ((dz * n + dx) as usize) * chunk_span;
                        let (cx, cz) = (ox + dx, oz + dz);
                        let mut rows: Vec<(i32, i32, i32, String)> = Vec::new();
                        let mut sy = lo;
                        let mut offset = base;
                        while sy <= hi {
                            for ly in 0..16 {
                                let y = sy + ly;
                                for lz in 0..16 {
                                    for lx in 0..16 {
                                        let st = out
                                            .get(offset * 4..offset * 4 + 4)
                                            .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
                                            .unwrap_or(0);
                                        offset += 1;
                                        if st == 0 {
                                            continue;
                                        }
                                        rows.push((
                                            cx * 16 + lx,
                                            y,
                                            cz * 16 + lz,
                                            reg.canonical_state(st),
                                        ));
                                    }
                                }
                            }
                            sy += 16;
                        }
                        rows.sort();
                        text.push_str(&format!(
                            "# chunk {cx},{cz} min_y {lo} height {} cells {}\n",
                            hi - lo + 1,
                            rows.len()
                        ));
                        for (x, y, z, state) in rows {
                            text.push_str(&format!("{x}\t{y}\t{z}\t{state}\n"));
                        }
                    }
                }
                if let Err(err) = std::fs::write(&canon_path, text) {
                    eprintln!("[wgdump] write {canon_path} failed: {err}");
                }
                eprintln!("[wgdump] canonical states -> {canon_path}");
            }
            if let Ok(tick_path) = std::env::var("MEGU_WG_LEAF_TICKS") {
                let reg =
                    crate::block_registry::breg().cli_ok("block registry required for tick dump")?;
                let ticks = worldgen::with_gen(|g| {
                    g.generated_leaf_ticks()
                        .iter()
                        .map(|(p, st)| format!("{}\t{}\t{}\t{}\n", p.0, p.1, p.2, reg.name_of(*st)))
                        .collect::<String>()
                })
                .cli_ok("generator required for tick dump")?;
                std::fs::write(tick_path, ticks).cli_ok("write generated leaf tick dump")?;
            }
            if let Ok(path) = std::env::var("MEGU_WG_FLUID_TICKS") {
                let ticks = worldgen::take_generated_fluid_ticks()
                    .iter()
                    .map(|(p, id)| format!("{}\t{}\t{}\t{id}\n", p.0, p.1, p.2))
                    .collect::<String>();
                std::fs::write(path, ticks).cli_ok("write generated fluid tick dump")?;
            }
            if let Ok(runtime_path) = std::env::var("MEGU_WG_LEAF_RUNTIME_DUMP") {
                if std::env::var_os("MEGU_POP_ORDER").is_none() {
                    eprintln!("[wgdump] leaf runtime diagnostic requires MEGU_POP_ORDER");
                    std::process::exit(2);
                }
                let steps: u64 = std::env::var("MEGU_WG_LEAF_RUNTIME_STEPS")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .filter(|n| *n > 0 && *n <= 10_000)
                    .cli_ok("leaf runtime diagnostic needs 1..=10000 steps")?;
                let halo: i32 = std::env::var("MEGU_WG_LEAF_RUNTIME_HALO")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .filter(|n| (0..=3).contains(n))
                    .unwrap_or(0);
                let warm: CoordSet<_> = (ox - halo..ox + n + halo)
                    .flat_map(|x| (oz - halo..oz + n + halo).map(move |z| (x, z)))
                    .collect();
                {
                    let mut region = region().lock_unpoison();
                    region.hot = warm.clone();
                    region.warm = warm;
                    region.sig = None;
                }
                let fluid_seeds = std::env::var("MEGU_WG_DIAG_FLUID_SEEDS").ok();
                let fluid_native = std::env::var("MEGU_WG_DIAG_FLUID_NATIVE").as_deref() == Ok("1");
                let production_fluid =
                    std::env::var("MEGU_WG_DIAG_PRODUCTION_FLUID").as_deref() == Ok("1");
                let full_tick = std::env::var("MEGU_WG_DIAG_FULL_TICK").as_deref() == Ok("1");
                if full_tick {
                    for x in ox..ox + n {
                        for z in oz..oz + n {
                            forceloaded()
                                .insert((x, z));
                        }
                    }
                }
                let mut fluid_diagnostic = GeneratedFluidOwner::new();
                if let Some(path) = &fluid_seeds {
                    let input = std::fs::read_to_string(path).cli_ok("read diagnostic fluid seeds")?;
                    for line in input.lines() {
                        let p: Vec<i32> = line
                            .split_whitespace()
                            .map(|v| v.parse().cli_ok("fluid seed coordinate"))
                            .collect::<Result<Vec<i32>, _>>()?;
                        assert_eq!(p.len(), 3, "fluid seed requires x y z");
                        let state = block_at_dim(DimId::Overworld, p[0], p[1], p[2]);
                        assert!(
                            (80..=111).contains(&state),
                            "fluid seed must be a liquid block"
                        );
                        if fluid_native {
                            let Some(kind) = fluid_from_block(state) else {
                                continue;
                            };
                            fluid_diagnostic.schedule((p[0], p[1], p[2]), kind, 1, true);
                        } else {
                            set_block_dim(DimId::Overworld, p[0], p[1], p[2], state);
                        }
                    }
                }
                for i in 1..=steps {
                    if full_tick {
                        game_tick(|_, tick| tick());
                    } else {
                        TICK_IDX.store(i, Ordering::Relaxed);
                        scheduled_block_tick();
                        if production_fluid {
                            generated_fluid_tick();
                        }
                    }
                    if !full_tick && fluid_seeds.is_some() {
                        if fluid_native {
                            let eligible = region_guard().warm.clone();
                            fluid_diagnostic
                                .tick(i as i64, &eligible)
                                .cli_ok("native fluid diagnostic")?;
                        } else {
                            water_tick();
                            if i.is_multiple_of(server_ticks(FLUID_TICK_GT)) {
                                lava_tick();
                            }
                        }
                    }
                }
                if std::env::var("MEGU_WG_DIAG_SAVE_WORLD").as_deref() == Ok("1") {
                    save_world();
                }
                for dz in 0..n {
                    for dx in 0..n {
                        let edits = world().read(&(DimId::Overworld, ox + dx, oz + dz));
                        if let Some(chunk) = overworld_edits(&edits, ox + dx, oz + dz) {
                            for (&index, &state) in chunk {
                                assert!(
                                    (index as usize) < 24 * 4096,
                                    "overlay outside diagnostic height"
                                );
                                let cell = ((dz * n + dx) as usize * (24 * 4096)) + index as usize;
                                let offset = cell * 4;
                                if offset + 4 <= out.len() {
                                    out[offset..offset + 4].copy_from_slice(&state.to_le_bytes());
                                }
                            }
                        }
                    }
                }
                std::fs::write(runtime_path, &out).cli_ok("write leaf runtime diagnostic dump")?;
                eprintln!(
                    "[wgdump] runtime diagnostic: {steps} steps; fluid seeds={} native={fluid_native} production_fluid={production_fluid} full_tick={full_tick}",
                    fluid_seeds.is_some()
                );
            }
            eprintln!(
                "[wgdump] {} chunks -> {} ({} bytes) in {:?}",
                n * n,
                path,
                out.len(),
                t1.elapsed()
            );
            // M3 P1a: the load-independent counters for this run, printed after the binary's
            // own phase time so a measurement line and its attribution travel together.
            // Empty unless `MEGU_M3_PROFILE`/`FEAT_PROFILE` is on.
            let m3 = worldgen::m3_report();
            if !m3.is_empty() {
                eprint!("{m3}");
            }
        }
        if let Ok(path) = std::env::var("MEGU_WG_DUMP_HM") {
            let n: i32 = std::env::var("MEGU_WG_DUMP_N")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(6);
            let ox: i32 = std::env::var("MEGU_WG_DUMP_X")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let oz: i32 = std::env::var("MEGU_WG_DUMP_Z")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let terrain_only = std::env::var("MEGU_WG_DUMP_HM_TERRAIN").is_ok();
            crate::generation_context::heightmap_dump(&path, n, ox, oz, terrain_only);
        }
        if std::env::var("WGD2").is_ok() {
            for name in [
                "minecraft:overworld/ridges",
                "minecraft:overworld/ridges_folded",
                "minecraft:overworld/jaggedness",
                "minecraft:overworld/erosion",
                "noise:jagged",
                "noise:ridge",
                "minecraft:overworld/continents",
                "minecraft:overworld/offset",
                "minecraft:overworld/depth",
                "minecraft:overworld/factor",
                "minecraft:overworld/jaggedness",
                "minecraft:overworld/sloped_cheese",
                "minecraft:shift_x",
                "minecraft:overworld/caves/noodle",
                "minecraft:overworld/caves/entrances",
                "minecraft:overworld/caves/pillars",
                "minecraft:overworld/caves/spaghetti_2d",
                "minecraft:overworld/caves/spaghetti_roughness_function",
            ] {
                for x in [0i32, 200, 1000] {
                    eprintln!(
                        "{} x={} -> {:?}",
                        name,
                        x,
                        worldgen::debug_eval(name, x, 0, 0)
                    );
                }
            }
        }
        if std::env::var("WGD3").is_ok() {
            for y in (-60..=80i32).step_by(8) {
                let d = worldgen::density_at(0, y, 0).unwrap_or(0.0);
                eprintln!("y={} d={:.4}", y, d);
            }
        }
        if std::env::var("WGSURF").is_ok() {
            for x in [-256i32, -128, -64, -32, 0, 32, 64, 128, 256, 400] {
                for z in [-256i32, -128, 0, 128, 256, 400] {
                    let Some(c) = worldgen::chunk_cols(x >> 4, z >> 4) else {
                        continue;
                    };
                    eprintln!(
                        "SURF {x},{z},{}",
                        c.surface((x & 15) as usize, (z & 15) as usize)
                    );
                }
            }
        }
        if std::env::var("WGD").is_ok() {
            for x in [-64i32, -32, 0, 32, 64, 200, 500] {
                let Some(c) = worldgen::chunk_cols(x >> 4, 0) else {
                    continue;
                };
                eprintln!(
                    "x={} surf={} d@y60={:.4} d@y70={:.4} d@y0={:.4}",
                    x,
                    c.surface((x & 15) as usize, 0),
                    worldgen::density_in(&c, x, 60, 0),
                    worldgen::density_in(&c, x, 70, 0),
                    worldgen::density_in(&c, x, 0, 0)
                );
            }
        }
        if std::env::var("WGBPROF").is_ok() {
            let t0 = Instant::now();
            for cx in 0..n {
                for cz in 0..n {
                    for sec in 0..24 {
                        let _ = worldgen::biome_section(cx, sec * 16 - 64, cz);
                    }
                }
            }
            eprintln!("[wgbprof] {}x{} chunks x24 sec in {:?}", n, n, t0.elapsed());
        }
        if std::env::var("WGCOL").is_ok() {
            // dump vertical strips of state ids around the surface for sample coords
            for x in [
                -2000i32, -1500, -1200, -900, -640, -500, -200, -64, 0, 64, 200, 400, 900, 1400,
                2000,
            ] {
                for z in [0i32] {
                    let cc = match worldgen::chunk_cols(x >> 4, z >> 4) {
                        Some(c) => c,
                        None => continue,
                    };
                    let surf = cc.surface((x & 15) as usize, (z & 15) as usize);
                    let mut strip = String::new();
                    for y in (surf - 6..=surf + 1)
                        .rev()
                        .chain((-8..=4).rev())
                        .chain((-64..=-58).rev())
                    {
                        let st = wg2_block(x, y, z).unwrap_or(99999);
                        strip.push_str(&format!("{}:{} ", y, st));
                    }
                    eprintln!("COL {},{} surf={} | {}", x, z, surf, strip);
                }
            }
        }
        if std::env::var("WGBIOME").is_ok() {
            // climate parameters and biome at one quart position, seed 123
            if let Some((b, t)) = worldgen::biome_debug(123, 123, 123) {
                eprintln!("biome @123,123,123 = {} params {:?}", b, t);
            }
            const BCH: [&str; 64] = [
                "bd", "bj", "bl", "bc", "bf", "cg", "co", "cf", "df", "do", "dd", "df", "dl", "de",
                "ds", "dc", "eb", "eh", "em", "eb", "ff", "fo", "fo", "fp", "fr", "gr", "is", "jp",
                "jg", "lo", "lc", "ms", "md", "mf", "nw", "oc", "ob", "op", "os", "pl", "rv", "sv",
                "sp", "si", "sb", "sp", "ss", "st", "ss", "sj", "pk", "ss", "sp", "sw", "ta", "te",
                "tv", "wo", "wf", "wf", "wg", "wh", "ws", "wb",
            ];
            let _ = BCH;
            for z in -64..64i32 {
                let mut row = String::new();
                for x in -64..64i32 {
                    let b = worldgen::biome_at(x, 16, z).unwrap_or(-1);
                    row.push(match b {
                        39 => '.',                                       // plains
                        21 | 20 | 4 => 'F',                              // forest/flower/birch
                        54 | 47 | 37 | 38 => 'T',                        // taiga family
                        14 => 'D',                                       // desert
                        41 | 42 => 'S',                                  // savanna
                        35 | 13 | 9 | 11 | 12 | 29 | 22 | 57 | 6 => '~', // oceans
                        40 | 24 => '|',                                  // river
                        3 | 8 => '#',                                    // beach
                        45 | 25 | 23 | 46 | 26 | 50 | 27 => '^',         // snowy/peaks
                        0 | 19 | 63 => 'M',                              // badlands
                        16 | 28 | 49 | 1 => 'J',                         // jungle
                        53 | 31 => 'W',                                  // swamp/mangrove
                        32 => 'm',                                       // meadow
                        5 => 'C',                                        // cherry grove
                        33 => 'u',                                       // mushroom
                        30 | 15 | 10 => '!',                             // lush/dripstone/deepdark
                        _ => '?',
                    });
                }
                eprintln!("{}", row);
            }
        }
        if std::env::var("WGFEAT").is_ok() {
            // scan a few chunks: count feature-layer overrides by state, and
            // print above-surface columns to verify trees/vegetation appear
            use std::collections::HashMap;
            let mut hist: HashMap<u32, usize> = HashMap::new();
            let t0 = std::time::Instant::now();
            let mut n = 0usize;
            for cx in -4..=4 {
                for cz in -4..=4 {
                    for lx in 0..16i32 {
                        for lz in 0..16i32 {
                            let (x, z) = (cx * 16 + lx, cz * 16 + lz);
                            let Some(cc) = worldgen::chunk_cols(cx, cz) else {
                                continue;
                            };
                            let top = cc.wtop((x & 15) as usize, (z & 15) as usize);
                            for y in top - 2..top + 24 {
                                if let Some(st) =
                                    worldgen::feature_state(x, y, z, feature::populate)
                                {
                                    *hist.entry(st).or_default() += 1;
                                    n += 1;
                                }
                            }
                        }
                    }
                }
            }
            eprintln!("[feat] {} overrides in {:?}", n, t0.elapsed());
            let mut top: Vec<(u32, usize)> = hist.into_iter().collect();
            top.sort_by_key(|e| std::cmp::Reverse(e.1));
            for (st, c) in top.iter().take(25) {
                let nm = crate::block_registry::breg()
                    .map(|r| r.name_of(*st).to_string())
                    .unwrap_or_default();
                eprintln!("[feat]   {} x{} (id {})", nm, c, st);
            }
            // a surface column: find a log and print its column
            'outer: for cx in -4..=4 {
                for cz in -4..=4 {
                    for lx in 0..16i32 {
                        for lz in 0..16i32 {
                            let (x, z) = (cx * 16 + lx, cz * 16 + lz);
                            let Some(cc) = worldgen::chunk_cols(cx, cz) else {
                                continue;
                            };
                            let top = cc.wtop((x & 15) as usize, (z & 15) as usize);
                            for y in top..top + 20 {
                                let st = wg2_block(x, y, z).unwrap_or(99999);
                                let n = crate::block_registry::breg()
                                    .map(|r| r.name_of(st).to_string())
                                    .unwrap_or_default();
                                if n.contains("log") {
                                    eprintln!("[feat] LOG @{},{} surf={}", x, z, top);
                                    for yy in top - 3..top + 10 {
                                        let nm = crate::block_registry::breg()
                                            .map(|r| {
                                                r.name_of(wg2_block(x, yy, z).unwrap_or(99999))
                                                    .to_string()
                                            })
                                            .unwrap_or_default();
                                        eprintln!("[feat]   y={} {}", yy, nm);
                                    }
                                    break 'outer;
                                }
                            }
                        }
                    }
                }
            }
        }
        // heightmap preview: # mountain, : land, . water-edge, ~ ocean
        if std::env::var("WGMAP").is_ok() {
            for z in -256..256 {
                let mut row = String::new();
                for x in -256..256 {
                    let Some(c) = worldgen::chunk_cols(x >> 4, z >> 4) else {
                        continue;
                    };
                    let s = c.surface((x & 15) as usize, (z & 15) as usize);
                    row.push(if s > 100 {
                        '#'
                    } else if s > 63 {
                        ':'
                    } else if s > 57 {
                        '.'
                    } else {
                        '~'
                    });
                }
                eprintln!("{}", row);
            }
        }
        return Ok(true);
    }
    Ok(false)
}
