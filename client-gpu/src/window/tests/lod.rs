// SPDX-License-Identifier: LGPL-3.0-or-later
//! `megu:lod_v1` client flow-control and receive-cap tests.

use super::*;
use crate::live_session::{insert_lod_server_column, MAX_LOD_SERVER_COLUMNS};
use crate::window::lod_requests::{
    max_req_radius, LodRequestTracker, LOD_REQ_MAX_ATTEMPTS, LOD_REQ_RETRY_TTL,
};
use megu_client::lod::LodFrame;
use megu_client_mesh::LodCell;
use megu_proto::lod_v1::{LOD_V1_MAX_RANGE_CHUNKS, LOD_V1_REQ_BURST, LOD_V1_REQ_PER_SEC};

fn probe_frame(cx: i32, cz: i32) -> LodFrame {
    LodFrame {
        cx,
        cz,
        resolution: usize::from(megu_proto::lod_v1::LOD_RES_COARSE),
        cells: vec![LodCell::EMPTY; 16],
    }
}

/// 200 FPS must not turn into a `REQ1` flood: pacing is time-based, with a
/// client burst inside the server bucket and a refill matching the server.
#[test]
fn req1_pacer_bounds_200fps_stream_to_server_rate() {
    assert!(
        LOD_V1_REQ_BURST / 2 >= LOD_V1_REQ_PER_SEC,
        "client burst (BURST/2) and refill (PER_SEC) must fit the server bucket"
    );
    let t0 = Instant::now();
    let mut tracker = LodRequestTracker::new(t0);
    // Drain the initial burst in one 200-FPS frame.
    let mut sent = 0;
    while tracker.try_send((sent, 0), t0) {
        sent += 1;
    }
    assert_eq!(sent as u32, LOD_V1_REQ_BURST / 2);
    assert!(!tracker.has_token(t0), "no token left at t0");

    // One second at 5 ms/frame (200 FPS) grants at most one second of refill.
    let mut in_one_second = 0;
    for frame in 1..=200 {
        let now = t0 + Duration::from_millis(frame * 5);
        if tracker.has_token(now) && tracker.try_send((1000 + frame as i32, 0), now) {
            in_one_second += 1;
        }
    }
    assert!(
        in_one_second as u32 <= LOD_V1_REQ_PER_SEC,
        "200 FPS sent {in_one_second} requests in 1s; server refills {LOD_V1_REQ_PER_SEC}"
    );
    assert!(
        in_one_second as u32 >= LOD_V1_REQ_PER_SEC - 2,
        "pacer must keep the horizon streaming near the server refill rate"
    );
}

/// A silently dropped `REQ1` becomes eligible again after the retry TTL,
/// bounded by an attempt cap and cool-down.
#[test]
fn req1_retry_ttl_repermits_unanswered_column() {
    let t0 = Instant::now();
    let mut tracker = LodRequestTracker::new(t0);
    let coord = (7, -9);
    assert!(tracker.try_send(coord, t0));
    // A fresh request for another column still goes out (pacer has burst).
    assert!(tracker.try_send((8, -9), t0));
    assert!(
        !tracker.try_send(coord, t0 + LOD_REQ_RETRY_TTL - Duration::from_millis(1)),
        "must wait the full retry TTL"
    );
    let mut t = t0;
    for attempt in 2..=LOD_REQ_MAX_ATTEMPTS {
        t += LOD_REQ_RETRY_TTL;
        assert!(
            tracker.try_send(coord, t),
            "attempt {attempt} after TTL expiry"
        );
    }
    assert!(
        !tracker.try_send(coord, t + LOD_REQ_RETRY_TTL * 2 - Duration::from_millis(1)),
        "attempt cap cools down before a fresh cycle"
    );
    assert!(tracker.try_send(coord, t + LOD_REQ_RETRY_TTL * 2));
}

/// Received columns and columns left behind by the camera are pruned from the
/// pending set, while unanswered in-horizon columns stay eligible.
#[test]
fn req1_sweep_drops_received_and_out_of_horizon_columns() {
    let t0 = Instant::now();
    let mut tracker = LodRequestTracker::new(t0);
    assert!(tracker.try_send((0, 0), t0));
    assert!(tracker.try_send((5, 0), t0));
    assert!(tracker.try_send((40, 0), t0));
    assert_eq!(tracker.len(), 3);
    let t1 = t0 + Duration::from_millis(600);
    tracker.sweep(t1, (0, 0), 10, |coord| coord == (0, 0));
    assert_eq!(tracker.len(), 1, "received and out-of-horizon entries pruned");
    assert!(
        tracker.try_send((5, 0), t0 + LOD_REQ_RETRY_TTL),
        "(5,0) stayed pending and retries after TTL"
    );
}

/// Client request radius never exceeds the server's shared Chebyshev limit.
#[test]
fn client_request_radius_is_clamped_to_server_range() {
    assert_eq!(max_req_radius(128, 16), 40);
    assert_eq!(max_req_radius(128, 64), LOD_V1_MAX_RANGE_CHUNKS);
    assert_eq!(max_req_radius(64, 32), 56);
    assert!(max_req_radius(64, 12) <= LOD_V1_MAX_RANGE_CHUNKS);
    assert_eq!(max_req_radius(64, 12), 36);
    assert_eq!(
        MAX_LOD_SERVER_COLUMNS,
        (2 * LOD_V1_MAX_RANGE_CHUNKS as usize + 1).pow(2),
        "ingest cap must cover the full server-accepted horizon"
    );
}

/// At the ingest cap, the farthest column from the player is evicted so a
/// closer new `LOD1` frame is never dropped.
#[test]
fn lod_server_columns_evicts_farthest_from_player() {
    let anchor = (0, 0);
    let cap = 3;
    let mut columns = HashMap::new();
    for cx in [10, 20, 30] {
        assert!(insert_lod_server_column(
            &mut columns,
            anchor,
            cap,
            (cx, 0),
            probe_frame(cx, 0)
        ));
    }
    assert!(insert_lod_server_column(
        &mut columns,
        anchor,
        cap,
        (5, 0),
        probe_frame(5, 0)
    ));
    assert!(columns.contains_key(&(5, 0)), "closer frame admitted");
    assert!(!columns.contains_key(&(30, 0)), "farthest frame evicted");
    assert_eq!(columns.len(), cap);
    assert!(
        !insert_lod_server_column(
            &mut columns,
            anchor,
            cap,
            (40, 0),
            probe_frame(40, 0)
        ),
        "a farther frame cannot displace closer residents"
    );
    // Updating an already-retained column never triggers eviction.
    assert!(insert_lod_server_column(
        &mut columns,
        anchor,
        cap,
        (20, 0),
        probe_frame(20, 0)
    ));
    assert_eq!(columns.len(), cap);
}
