// SPDX-License-Identifier: LGPL-3.0-or-later
// Wave 5D performance regressions, spliced into `mod perf_opt_tests` in `main.rs`
// under `#[cfg(test)]`.

/// The frame's outer `VarInt` comes first but its width depends on the body it
/// prefixes. The old shape wrote the body and then `resize` + `copy_within`'d it
/// right by `prefix_len` — a full-frame `memmove` of every compressed packet,
/// which on the chunk lane is a second pass over ~100 KiB on the delivery thread.
///
/// Two properties are pinned: the bytes are identical to a hand-built
/// prefix-in-front-of-body frame, and the encoder stays inside the single
/// allocation it reserved up front (a `reserve`/`resize` after the fact would
/// have regrown it), which is what makes "the payload never moved" observable.
#[test]
fn compressed_frame_prefix_is_written_first_with_no_payload_memmove() {
    let medium = vec![0x5au8; 300];
    let large = vec![0xa5u8; 64 * 1024];
    for raw in [b"\x01hello".as_slice(), &medium[..], &large[..]] {
        for threshold in [0usize, 6, 256, 4096] {
            let frame = connection_limits::encode_compressed_frame(raw, threshold);
            let mut rest = frame.as_slice();
            let declared = read_protocol_i32(&mut rest).unwrap() as usize;
            assert_eq!(declared, rest.len(), "the prefix covers the body");
            let body = rest.to_vec();
            let mut rebuilt = Vec::new();
            write_varint(&mut rebuilt, body.len() as i64);
            rebuilt.extend_from_slice(&body);
            assert_eq!(frame, rebuilt, "prefix-then-body bytes are unchanged");
            assert_eq!(
                frame.capacity(),
                body.len() + 5,
                "one allocation for prefix + body: no regrow, so no payload move"
            );
            assert_eq!(
                connection_limits::decode_compressed_frame(&body, threshold, usize::MAX).unwrap(),
                raw,
                "round trip at threshold {threshold}"
            );
        }
    }
}

/// The chunk encode's heightmap walk resolves each cell from one snapshot of the
/// chunk's published sections, edit overlay and surface band, in `block_at_dim`'s
/// order. Pin that `chunk_cell_from_snapshot` agrees cell-for-cell with
/// `block_at_dim` across generated terrain columns.
#[cfg(megu_vanilla_data)]
#[test]
fn map_chunk_heightmap_snapshot_is_byte_identical_to_per_cell_block_at() {
    let _g = world_guard();
    let reg = breg();
    let min_y = DimId::Overworld.min_y();
    let max_y = min_y + DimId::Overworld.height() - 1;
    for (cx, cz) in [(0, 0), (-3, 7)] {
        let mut gen = GenSources::new();
        let _ = map_chunk(cx, cz, DimId::Overworld, &mut gen);
        let overlay = WORLD
            .get_or_init(ShardedChunks::new)
            .get_cloned(&(DimId::Overworld, cx, cz))
            .unwrap_or_default();
        let store = section_store();
        let snap_sections = if store_is_current(store) {
            store.map.get_cloned(&(DimId::Overworld, cx, cz))
        } else {
            None
        };
        let snap_band = band_for(DimId::Overworld, cx, cz);
        for lz in (0..16).step_by(4) {
            for lx in (0..16).step_by(4) {
                let (bx, bz) = (cx * 16 + lx, cz * 16 + lz);
                for kind in [HeightmapKind::WorldSurface, HeightmapKind::MotionBlocking] {
                    let via_snap = heightmap_scan_top(reg, min_y, max_y, max_y, kind, |y| {
                        chunk_cell_from_snapshot(
                            DimId::Overworld,
                            bx,
                            y,
                            bz,
                            snap_sections.as_ref(),
                            &overlay,
                            snap_band.as_deref(),
                        )
                    });
                    let via_cell = heightmap_scan_top(reg, min_y, max_y, max_y, kind, |y| {
                        block_at_dim(DimId::Overworld, bx, y, bz)
                    });
                    assert_eq!(
                        via_snap, via_cell,
                        "chunk ({cx}, {cz}) col ({bx}, {bz}) {kind:?} heightmap mismatch"
                    );
                }
            }
        }
    }
}

/// `worker_budget` is the single owner of the cores-minus-reserve rule: an
/// explicit env count wins verbatim, and the default is `cores - reserve`
/// clamped into `1..=max` — the clamp is what keeps a 2-core host from
/// spawning zero workers and a big host from exceeding an arm's ceiling.
#[test]
fn worker_budget_clamps_the_default_arm_into_one_and_max() {
    if std::env::var_os("MEGU_GEN_JOBS").is_some()
        || std::env::var_os("MEGU_GEN_WORKERS").is_some()
    {
        return;
    }
    for (max, reserve) in [(8usize, 0usize), (16, 2), (14, 2), (1, 2)] {
        let budget = worldgen::worker_budget(max, reserve);
        assert!(budget >= 1, "({max}, {reserve}) -> {budget} is at least one worker");
        assert!(budget <= max, "({max}, {reserve}) -> {budget} respects the ceiling");
    }
    for jobs in [worldgen::terrain_jobs(), worldgen::worldgen_parallel_jobs()] {
        assert!(jobs >= 1, "a parallel arm never reports zero workers");
    }
}

/// [`worldgen::PopulateMode`] is the whole dispatch gate now: the old
/// `std::any::type_name_of_val(&populate).contains("feature::populate")` string
/// match silently lost the worker-wave arm whenever the driver's type name was
/// spelled differently, and no test could reach it without fabricating a
/// callable. Pin the new contract from the driver's side — the batch a call
/// arms is visible to the callback while it runs, so a driver can observe
/// exactly which arm its caller claimed.
///
/// `PopulateMode::Parallel` must arm `a3a_dispatch` with the pending chunks;
/// `PopulateMode::Serial` must leave it unarmed. Both arms still claim every
/// chunk exactly once, so the returned decorated count is the same.
#[cfg(megu_vanilla_data)]
#[test]
fn populate_mode_is_the_only_parallel_dispatch_gate() {
    // The gate also needs a worker pool; a single-core host runs the serial arm
    // for both modes and the difference is not observable.
    if worldgen::terrain_jobs() <= 1 {
        return;
    }
    let _guard = world_guard();
    let _gen_guard = worldgen::lock_gen_for_tests();
    // A 2x2 block of unpopulated chunks: `list.len() >= 2` and `pending >= 2`
    // are both required before a batch is armed.
    let order = [(0, 0), (1, 0), (0, 1), (1, 1)];
    for (mode, armed) in [
        (worldgen::PopulateMode::Parallel, true),
        (worldgen::PopulateMode::Serial, false),
    ] {
        let mut g = worldgen::Gen::load(0, crate::name_to_state).expect("pinned pack");
        let mut seen: Option<Option<usize>> = None;
        let mut probe = |g: &mut worldgen::Gen, _: i32, _: i32| {
            if seen.is_none() {
                seen = Some(g.a3a_dispatch.as_ref().map(Vec::len));
            }
        };
        let executed = g.populate_in_order(order, &mut probe, mode);
        assert_eq!(executed, order.len(), "{mode:?} decorates each chunk once");
        assert_eq!(
            seen,
            Some(if armed { Some(order.len()) } else { None }),
            "{mode:?}: the worker-wave batch is {}armed",
            if armed { "" } else { "not " }
        );
        // Whatever the driver did with it, the hand-off never outlives its call.
        assert!(g.a3a_dispatch.is_none(), "{mode:?} leaves no pending batch");
    }
}
