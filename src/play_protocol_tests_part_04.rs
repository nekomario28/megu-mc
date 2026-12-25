// SPDX-License-Identifier: LGPL-3.0-or-later

#[cfg(test)]
mod chunk_warm_delivery_tests {
    use super::*;

    /// The post-`Uncached` state the warm pass must not retire: emitters are
    /// recorded (neighbour light reads them) but no frame was cached, so the
    /// column still owes the sender a build probe.
    #[test]
    fn uncached_resolution_rearms_the_column_for_a_frame_rebuild() {
        let mut warm_state = HashMap::new();
        let mut gen = GenSources::new();
        let c = (4, -7);
        let emitters = vec![((1, 2, 3), 15u8)];
        let outcome = FrameOutcome::Uncached {
            packet: vec![0x27],
            own_emitters: emitters.clone(),
        };
        harvest_warm_outcome(&mut warm_state, &mut gen, DimId::Overworld, c, &outcome, 100);
        assert_eq!(gen.get(&c), Some(&emitters));
        let entry = warm_state
            .get(&c)
            .expect("an uncached frame still owes the sender a build");
        assert!(entry.ticket.is_none());
        assert_eq!(entry.attempted, Some(100));
        // Emitters alone must not satisfy the probe gate: inside the retry
        // cadence the column defers, past it the cache is probed again —
        // the arm the old `gen`-skip defeated.
        assert!(!warm_probe_due(warm_state.get(&c), 100 + WARM_RETRY_TICKS - 1));
        assert!(warm_probe_due(warm_state.get(&c), 100 + WARM_RETRY_TICKS));
    }

    #[test]
    fn cached_resolution_leaves_no_rebuild_debt() {
        let mut warm_state = HashMap::new();
        let mut gen = GenSources::new();
        harvest_warm_outcome(
            &mut warm_state,
            &mut gen,
            DimId::Overworld,
            (1, 2),
            &FrameOutcome::Cached {
                frame: Arc::from([]),
                own_emitters: Vec::new(),
                compression: None,
            },
            7,
        );
        assert!(warm_state.is_empty());
        assert_eq!(gen.get(&(1, 2)), Some(&Vec::new()));
        // A declined or failed build resolves `None` and is filtered by the
        // caller before this helper; with no entry the next pass probes
        // fresh — the column is owed a verification, never assumed resolved.
        assert!(warm_probe_due(None, 8));
    }

    /// The eviction-before-first-send guard, at the state-machine level: a
    /// warm column must ALWAYS have a scheduled re-validation — a live ticket
    /// or a `WARM_RETRY_TICKS` recheck — unless it has left the warm set.
    /// `gen` emitters are recorded on hits and builds and outlive the cache
    /// entry, so they are never consulted: the old gate read
    /// `emitters_known == true` as "the lookup hit, resolved" and skipped the
    /// probe forever, which is exactly how a `ChunkPacketCache` eviction
    /// stranded a gen-covered column in `pendingChunks`.
    #[test]
    fn every_warm_state_keeps_a_scheduled_revalidation() {
        // A verified cache Hit leaves the recheck tombstone: deferred inside
        // the cadence, due past it — the probe that would notice an
        // eviction.
        let mut warm_state = HashMap::new();
        let c = (3, -9);
        rearm_warm_recheck(&mut warm_state, DimId::Overworld, c, 100);
        let entry = warm_state.get(&c).expect("a hit still owes re-validation");
        assert!(entry.ticket.is_none());
        assert!(!warm_probe_due(Some(entry), 100 + WARM_RETRY_TICKS - 1));
        assert!(warm_probe_due(Some(entry), 100 + WARM_RETRY_TICKS));

        // The re-probe misses (the frame was evicted): the Miss arm queues a
        // build, and a declined pool leaves the same recheck tombstone — the
        // debt persists until a frame actually lands.
        warm_state.insert(
            c,
            ChunkWarmEntry {
                dim: DimId::Overworld,
                attempted: Some(110),
                ticket: None,
                gen_ticket: None,
                ready: None,
            },
        );
        assert!(!warm_probe_due(warm_state.get(&c), 110 + WARM_RETRY_TICKS - 1));
        assert!(warm_probe_due(warm_state.get(&c), 110 + WARM_RETRY_TICKS));

        // A gen-only entry (never frame-probed yet) is due immediately even at tick 0.
        let unprobed = ChunkWarmEntry {
            dim: DimId::Overworld,
            attempted: None,
            ticket: None,
            gen_ticket: None,
            ready: None,
        };
        assert!(warm_probe_due(Some(&unprobed), 0));

        // No record at all — first sight, post-retain re-entry, or the tick
        // after a `Cached`/failed harvest — is always due, emitters or not.
        // Under the old gate `warm_probe_due(None, true, _)` returned false
        // and the column never probed again.
        assert!(warm_probe_due(None, 0));
        assert!(warm_probe_due(None, u64::MAX));

        // An in-flight ticket always defers. The job's generation tag is
        // deliberately stale so the worker declines before touching the
        // world — the ticket only has to exist, not produce a frame.
        let ticket = chunk_frame_pool()
            .request(
                (DimId::Overworld, i32::MAX, i32::MAX, false, u64::MAX),
                FrameJob {
                    plan: ChunkFramePlan {
                        key: (DimId::Overworld, i32::MAX, i32::MAX, false),
                        generation: u64::MAX,
                        revision: 0,
                        entities: Vec::new(),
                    },
                    gen: GenSources::new(),
                    compression: None,
                    gen_ticket: None,
                },
            )
            .expect("the delivery pool accepts within its cap");
        let inflight = ChunkWarmEntry {
            dim: DimId::Overworld,
            attempted: Some(0),
            ticket: Some(ticket),
            gen_ticket: None,
            ready: None,
        };
        assert!(!warm_probe_due(Some(&inflight), u64::MAX));
    }
}

/// The eviction guard end to end: a warm `Hit` leaves the recheck tombstone,
/// a real `ChunkPacketCache` LRU eviction then re-arms a pool build on the
/// retry cadence, and the rebuilt frame resolves the way `select_batch`'s
/// cache-only lookup needs it — the column is never left gen-covered but
/// uncached. Runs the production `warm_chunk_frames` against a client
/// fixture and the shared cache, not a helper simulation.
#[cfg(all(test, megu_vanilla_data))]
mod chunk_warm_eviction_tests {
    use super::*;

    #[test]
    fn evicted_unsent_frame_rearms_and_rebuilds_instead_of_stranding() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        crate::test_support::require_vanilla_data();
        let _guard = WORLD_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _gen_guard = crate::worldgen::lock_gen_for_tests();
        assert!(worldgen::init(0, crate::name_to_state), "overworld");
        let dim = DimId::Overworld;
        clear_chunk_caches_for_tests();
        chunk_packet_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();

        // The warm halo of the window's only unsent column: `(0, 0)` unsent,
        // its eight neighbours already delivered.
        let columns = [
            (-1, -1),
            (-1, 0),
            (-1, 1),
            (0, -1),
            (0, 0),
            (0, 1),
            (1, -1),
            (1, 0),
            (1, 1),
        ];
        let target = (0i32, 0i32);

        // Reach the state the warm pass converges to — every halo column's
        // frame cached under the revision the client's fully-covered `gen`
        // implies — by driving the same inline build `run_frame_job`
        // performs, synchronously. Unsettled live light makes `map_chunk_sig`
        // read neighbour emitters, so revisions move while coverage grows;
        // looping until a probe pass sees all Hits is the convergence the
        // async warm loop reaches over several ticks.
        let mut seed_gen = GenSources::new();
        for _ in 0..20 {
            let mut probe = seed_gen.clone();
            let mut all_hit = true;
            for &(cx, cz) in &columns {
                all_hit &= matches!(
                    chunk_frame_lookup(None, &mut probe, dim, cx, cz, false),
                    ChunkFrameLookup::Hit(_)
                );
            }
            if all_hit {
                break;
            }
            for &(cx, cz) in &columns {
                let _ = cached_chunk_frame(None, &mut seed_gen, dim, cx, cz, false);
            }
        }
        {
            let mut probe = seed_gen.clone();
            for &(cx, cz) in &columns {
                assert!(
                    matches!(
                        chunk_frame_lookup(None, &mut probe, dim, cx, cz, false),
                        ChunkFrameLookup::Hit(_)
                    ),
                    "warm column ({cx}, {cz}) must be cached at the covered revision"
                );
            }
        }

        let (client, _peer) = crate::effect_tests::client_pair();
        *client.gen_sources.lock().unwrap_or_else(|e| e.into_inner()) = seed_gen;
        {
            let mut sent = client.chunks.lock().unwrap_or_else(|e| e.into_inner());
            for &(cx, cz) in &columns {
                if (cx, cz) != target {
                    sent.insert((cx, cz));
                }
            }
        }
        let window = ChunkWindow::at(0.0, 0.0, 0);

        // Pass one: every warm column Hits — and each Hit must leave a
        // recheck tombstone, not retire the column. Emitters stay recorded:
        // the column is gen-covered while its frame is only *currently*
        // cached, which is exactly what the old gate mistook for resolved.
        warm_chunk_frames(
            &client,
            dim,
            window,
            false,
            true,
            (0.0, 0.0),
            &mut megu_core::coords::CoordSet::default(),
        );
        {
            let warm = client.chunk_warm.lock().unwrap_or_else(|e| e.into_inner());
            let entry = warm
                .get(&target)
                .expect("a verified hit still owes re-validation");
            assert!(entry.ticket.is_none(), "a hit arms no build");
        }
        assert!(
            client
                .gen_sources
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&target),
            "the hit keeps the emitters the eviction will outlive"
        );

        // Evict for real: fill the shared cache past capacity with
        // foreign-dimension filler so the LRU drops every warm frame — the
        // same pressure other clients' builds exert in production.
        let generation = current_gen_seq();
        {
            let mut cache = chunk_packet_cache()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for i in 0..connection_limits::CHUNK_PACKET_CACHE_CAP {
                cache.insert(
                    generation,
                    (DimId::End, 10_000 + i as i32, 0, false),
                    0,
                    Vec::new(),
                    vec![0u8; 8],
                );
            }
            // The fillers landed under the live generation — a generation
            // bump would have cleared the map wholesale instead, which is a
            // different mechanism than the LRU eviction under test.
            assert!(
                cache
                    .frame(generation, (DimId::End, 10_000, 0, false), 0, None)
                    .is_some(),
                "filler frames must share the live generation"
            );
        }
        // The stranded precondition, asserted: `gen` still records the
        // column's emitters while the shared cache no longer holds the
        // frame — `select_batch`'s Hit-only resolve would Miss forever
        // without the re-arm.
        {
            let mut gen = client.gen_sources.lock().unwrap_or_else(|e| e.into_inner());
            assert!(gen.contains_key(&target), "the column stays gen-covered");
            assert!(
                matches!(
                    chunk_frame_lookup(None, &mut gen, dim, target.0, target.1, false),
                    ChunkFrameLookup::Miss(_)
                ),
                "the eviction must actually drop the frame"
            );
        }

        // Past the recheck cadence the warm pass must notice the eviction:
        // the probe misses and a rebuild is queued — the arm the old
        // gen-skip defeated. The neighbours re-arm alongside; only the
        // target's resolution is asserted.
        TICK_IDX.fetch_add(WARM_RETRY_TICKS + 1, Ordering::Relaxed);
        warm_chunk_frames(
            &client,
            dim,
            window,
            false,
            true,
            (0.0, 0.0),
            &mut megu_core::coords::CoordSet::default(),
        );
        let ticket = {
            let warm = client.chunk_warm.lock().unwrap_or_else(|e| e.into_inner());
            warm.get(&target)
                .and_then(|e| e.ticket.clone())
                .expect("an evicted frame re-arms a build on the retry cadence")
        };
        let outcome = ticket
            .wait_timeout(Duration::from_secs(60))
            .expect("the rebuild resolves")
            .expect("the rebuild succeeds");
        assert!(
            matches!(&*outcome, FrameOutcome::Cached { .. }),
            "a static world rebuilds cacheable"
        );

        // The next pass harvests the ticket and re-verifies: the frame is
        // back in the shared cache, so the sender's cache-only resolve hits
        // — the column is no longer pending forever.
        warm_chunk_frames(
            &client,
            dim,
            window,
            false,
            true,
            (0.0, 0.0),
            &mut megu_core::coords::CoordSet::default(),
        );
        {
            let mut gen = client.gen_sources.lock().unwrap_or_else(|e| e.into_inner());
            assert!(
                matches!(
                    chunk_frame_lookup(None, &mut gen, dim, target.0, target.1, false),
                    ChunkFrameLookup::Hit(_)
                ),
                "the rebuilt frame resolves — the column is not stranded pending"
            );
        }
        {
            let warm = client.chunk_warm.lock().unwrap_or_else(|e| e.into_inner());
            let entry = warm
                .get(&target)
                .expect("the re-verified column keeps its recheck");
            assert!(entry.ticket.is_none());
        }
    }
}

