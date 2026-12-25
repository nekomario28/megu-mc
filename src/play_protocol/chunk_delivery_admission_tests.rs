// SPDX-License-Identifier: LGPL-3.0-or-later
use super::*;

/// One production send pass: the tick pump's own lock order (`seen → ack →
/// chunks → gen`, with `view` sampled first) and its
/// `chunk_send_pass_locked` selection. The warm pass is skipped so the
/// fixture observes admission and delivery, not prefetch timing.
fn send_pass(client: &Arc<Client>, dim: DimId, window: ChunkWindow) {
    let view = *client.view.lock().unwrap_or_else(|e| e.into_inner());
    let mut seen = client.seen.lock().unwrap_or_else(|e| e.into_inner());
    let mut ack = client.chunk_ack.lock().unwrap_or_else(|e| e.into_inner());
    let mut sent = client.chunks.lock().unwrap_or_else(|e| e.into_inner());
    let mut gen = client.gen_sources.lock().unwrap_or_else(|e| e.into_inner());
    let mut unsent = megu_core::coords::CoordSet::default();
    for c in window.unsent(&sent) {
        unsent.insert(c);
    }
    let ready = megu_core::coords::CoordMap::default();
    let mut csock = ChunkSock::Locked(&client.sock);
    chunk_send_pass_locked(
        client,
        &mut csock,
        &mut seen,
        &mut ack,
        &mut sent,
        &mut gen,
        dim,
        window,
        false,
        true,
        false,
        (0.0, 0.0),
        view,
        &ready,
        &unsent,
    );
}

/// Build one column's frame on the calling thread — the same inline build
/// `cached_chunk_frame` runs — so the next pass resolves it from the shared
/// cache instead of the delivery pool.
fn build_frame(client: &Arc<Client>, dim: DimId, (cx, cz): (i32, i32)) {
    let compression = with_sock(&client.sock, |s| socket_compression(s));
    let mut gen = client.gen_sources.lock().unwrap_or_else(|e| e.into_inner());
    let _ = cached_chunk_frame(compression, &mut gen, dim, cx, cz, false);
}

fn pending(client: &Client) -> Vec<(i32, i32)> {
    // `ChunkFeedback` exposes membership, not the set; the window bounds
    // what can be pending, so probe it.
    let window = ChunkWindow::at(0.0, 0.0, 10);
    let ack = client.chunk_ack.lock().unwrap_or_else(|e| e.into_inner());
    let mut out: Vec<(i32, i32)> = window
        .unsent(&HashSet::new())
        .filter(|c| ack.pending_contains(*c))
        .collect();
    out.sort_unstable();
    out
}

fn held(client: &Client) -> HashSet<(i32, i32)> {
    client
        .chunks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

fn chunk_stall_counts() -> (u64, u64) {
    (
        CHUNK_STALL_REPORTED.load(Ordering::Relaxed),
        CHUNK_STALL_FORCED.load(Ordering::Relaxed),
    )
}

/// A registered-world fixture: vanilla data, a fresh generator and cold
/// chunk caches, plus the peer stream kept alive for the whole test (a
/// dropped peer would fail the batch writes the assertions read).
fn prepare() -> Option<(Arc<Client>, DimId, std::net::TcpStream)> {
    if crate::test_support::isolated_world_test() {
        return None;
    }
    crate::test_support::require_vanilla_data();
    assert!(worldgen::init(0, crate::name_to_state), "overworld");
    let dim = DimId::Overworld;
    clear_chunk_caches_for_tests();
    chunk_packet_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    let (client, peer) = crate::effect_tests::client_pair();
    Some((Arc::new(client), dim, peer))
}

/// The singleplayer regression: the login burst delivered the spawn ring and
/// then the tick pump never sent the negotiated view again, because a column
/// whose 3x3 emitters were not all cached in the connection-local `gen` was
/// refused `markChunkPendingToSend` forever. Admission is the column's own
/// availability now, and a column past radius 0 both enters `pendingChunks`
/// and streams once its frame exists.
#[test]
fn window_chunks_beyond_the_login_ring_enter_pending_and_stream() {
    let _world = WORLD_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _gen_guard = crate::worldgen::lock_gen_for_tests();
    let Some((client, dim, _peer)) = prepare() else {
        return;
    };
    let window = ChunkWindow::at(0.0, 0.0, 2);
    assert_eq!(window_batch(window.radius), 45);

    // Pass one: every frame cache cold, `gen` empty — the state that used
    // to starve the window. Every owed column is admitted anyway.
    *client.gen_sources.lock().unwrap_or_else(|e| e.into_inner()) = GenSources::new();
    TICK_IDX.fetch_add(1, Ordering::Relaxed);
    send_pass(&client, dim, window);
    assert!(
        pending(&client).contains(&(2, 0)),
        "a radius-2 column must enter pendingChunks with no neighbour emitters cached, got {:?}",
        pending(&client)
    );
    assert!(pending(&client).contains(&(0, 0)));
    assert!(
        held(&client).is_empty(),
        "nothing is delivered before a frame exists"
    );

    // Vanilla's first Chunk Batch Received clamps the pace to 64/tick, so a
    // single pass may cover the whole window instead of the nearest nine.
    client
        .chunk_ack
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .acknowledge(&64.0f32.to_be_bytes())
        .expect("chunk batch acknowledgement");

    // One frame exists, for a column past the radius-1 ring: it resolves and
    // reaches the wire, which is exactly what the old gate prevented.
    build_frame(&client, dim, (2, 0));
    TICK_IDX.fetch_add(1, Ordering::Relaxed);
    send_pass(&client, dim, window);
    let sent = held(&client);
    assert!(
        sent.contains(&(2, 0)),
        "the built out-of-burst column streams, got {sent:?}"
    );
    let still_owed = pending(&client);
    assert!(
        !still_owed.contains(&(2, 0)),
        "a delivered column leaves pendingChunks"
    );
}

/// The bounded wait: a column whose frame never lands from the delivery pool
/// is reported once past `CHUNK_STALL_TICKS` and forced inline, so a missing
/// neighbour emitter can delay a chunk but never starve it. The counters are
/// the observable half of that fallback.
#[test]
fn stalled_window_chunk_is_reported_and_forced_after_the_bounded_wait() {
    let _world = WORLD_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _gen_guard = crate::worldgen::lock_gen_for_tests();
    let Some((client, dim, _peer)) = prepare() else {
        return;
    };
    let window = ChunkWindow::at(0.0, 0.0, 0);

    *client.gen_sources.lock().unwrap_or_else(|e| e.into_inner()) = GenSources::new();
    TICK_IDX.fetch_add(1, Ordering::Relaxed);
    send_pass(&client, dim, window);
    let (reported, forced) = chunk_stall_counts();
    assert!(
        held(&client).is_empty(),
        "an unresolved column does not go out yet"
    );

    // Past the threshold the same pass reports the stall and escalates.
    TICK_IDX.fetch_add(CHUNK_STALL_TICKS + 1, Ordering::Relaxed);
    send_pass(&client, dim, window);
    let (reported_after, forced_after) = chunk_stall_counts();
    assert!(
        reported_after > reported,
        "a column owed past {CHUNK_STALL_TICKS} ticks is reported"
    );
    assert!(
        forced_after > forced,
        "the stalled column is forced to build inline"
    );
    assert!(
        !held(&client).is_empty(),
        "the forced build delivers the chunk instead of starving it"
    );
}
