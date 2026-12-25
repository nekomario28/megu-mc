// SPDX-License-Identifier: LGPL-3.0-or-later

/// Push the live world border to one connection as `initialize_border` (`0x25`).
///
/// Vanilla sends the packet whenever a player starts listening to a level — the join
/// path (`play_protocol_session.rs`) and, here, every dimension move: `0x47 Respawn`
/// makes the client build a fresh `ClientLevel`, and the border it inherits is the
/// one this packet carries. The lerp is closed out first so an expired resize
/// reports a zero remaining time instead of a stale countdown.
fn send_initialize_border(me: &Arc<Client>) {
    let now = border_now_ms();
    let mut state = *world_border().lock().unwrap_or_else(|e| e.into_inner());
    state.finish_lerp(now);
    let (id, body) = encode_initialize_border_packet(&state, now);
    let _ = send_packet(
        &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
        id,
        body,
    );
}

/// Move one connected player to another dimension and rebuild the authoritative window.
///
/// The 0x47 Respawn packet names the destination through `spawn_info_dim`, so the client
/// re-interprets every following 0x27 chunk with the destination's section count and sky
/// light rules. The chunk set and the light sources are dimension-local, so they are only
/// dropped when the dimension actually changes; an End return to a different Overworld
/// position in the same dimension keeps the window and just streams the new centre.
fn switch_client_dimension(
    me: &Arc<Client>,
    new_dim: DimId,
    target: (f64, f64, f64, f32, f32),
    view: i32,
) {
    switch_client_dimension_with_data_kept(me, new_dim, target, view, 0x03);
}

fn switch_client_dimension_with_data_kept(
    me: &Arc<Client>,
    new_dim: DimId,
    target: (f64, f64, f64, f32, f32),
    view: i32,
    data_kept: u8,
) {
    player_dismount(me, false);
    wake_if_sleeping(me);
    close_live_menu(me, true, true);
    let had_furnace = me.open_furnace.lock().unwrap_or_else(|e| e.into_inner()).take().is_some();
    if had_furnace {
        let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x12, vec![2]);
    }
    // Retire everything the old world was tracking before the client drops its chunks.
    let mut seen = me.seen.lock().unwrap_or_else(|e| e.into_inner());
    // Serialize the transition with the connection thread's chunk pump.
    let mut ack = me.chunk_ack.lock().unwrap_or_else(|e| e.into_inner());
    if !seen.is_empty() {
        let removed: Vec<_> = seen.drain().collect();
        let _ = send_packet(
            &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
            0x42,
            remove_entities_payload(&removed),
        );
    }
    // A vanilla 1.21.1 client constructs a fresh `ClientLevel` on every `0x47`
    // Respawn even within the same dimension, so always clear cached chunks.
    me.chunks.lock().unwrap_or_else(|e| e.into_inner()).clear();
    me.gen_sources.lock().unwrap_or_else(|e| e.into_inner()).clear();
    me.chunk_warm.lock().unwrap_or_else(|e| e.into_inner()).clear();
    let teleport_id = {
        let mut teleport = me.teleport.lock().unwrap_or_else(|e| e.into_inner());
        let id = teleport.begin();
        ac_expect_teleport(me.eid);
        ac_note_tx_grant(me.eid, i64::from(id), megu_core::anticheat_v2::TxKind::Teleport);
        // Spawn eligibility reads this pair in the same lock order.
        let mut dim = me.dim.lock().unwrap_or_else(|e| e.into_inner());
        let mut p = me.pos.lock().unwrap_or_else(|e| e.into_inner());
        *dim = new_dim;
        *p = (target.0, target.1, target.2, target.3, target.4, true);
        id
    };
    drop(seen);
    *me.in_portal.lock().unwrap_or_else(|e| e.into_inner()) = false;
    *me.fall_from.lock().unwrap_or_else(|e| e.into_inner()) = target.1;
    *ack = ChunkFeedback::new(VANILLA_SEED_CHUNKS_PER_TICK);
    connection_limits::set_chunk_feedback_window(&mut ack, window_batch(view));
    let gm = *me.gm.lock().unwrap_or_else(|e| e.into_inner());
    let mut rp = spawn_info_dim(new_dim, gm);
    rp.push(data_kept);
    let abilities = sync_player_flying(me.eid, gm, None);
    let active_effs: Vec<(i32, i32, i32)> = me
        .effs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|e| e.left > 0)
        .map(|e| (e.id, e.amp, e.left))
        .collect();
    {
        let mut sock = me.sock.lock().unwrap_or_else(|e| e.into_inner());
        let _ = send_packet(&mut sock, 0x47, rp);
        let _ = send_packet(&mut sock, 0x38, abilities);
        let mut ge = vec![13u8]; // START_WAITING_CHUNKS
        ge.extend_from_slice(&0f32.to_be_bytes());
        let _ = send_packet(&mut sock, 0x22, ge);
        // Publish the position before any destination chunks. A client can
        // confirm this teleport before moving in the newly streamed world.
        let mut teleport = me.teleport.lock().unwrap_or_else(|e| e.into_inner());
        if teleport.preparing(teleport_id) {
            send_prepared_teleport(&mut sock, &mut teleport, target, teleport_id);
        }
        // Re-sync active status effects, world time, and destination weather
        // after 0x47 Respawn clears client dimension-scoped state.
        for &(eid2, amp, left) in &active_effs {
            let pk = entity_effect_pkt(me.eid, eid2, amp, left);
            let _ = send_packet(&mut sock, 0x76, pk);
        }
        let world_age = TICK_IDX.load(Ordering::Relaxed) as i64;
        let raw_time = (WORLD_TIME.load(Ordering::Relaxed) % 24_000) as i64;
        let day_time = if gamerule_live_value("doDaylightCycle") != 0 {
            raw_time
        } else {
            -raw_time.max(1)
        };
        let mut tm = Vec::with_capacity(16);
        tm.extend_from_slice(&world_age.to_be_bytes());
        tm.extend_from_slice(&day_time.to_be_bytes());
        let _ = send_packet(&mut sock, 0x64, tm);
        if new_dim == DimId::Overworld && RAINING.load(Ordering::Relaxed) > 0 {
            let mut rain_pkt = vec![1u8]; // BEGIN_RAINING
            rain_pkt.extend_from_slice(&0f32.to_be_bytes());
            let _ = send_packet(&mut sock, 0x22, rain_pkt);
            let mut rl = vec![7u8]; // RAIN_LEVEL_CHANGE
            rl.extend_from_slice(&1f32.to_be_bytes());
            let _ = send_packet(&mut sock, 0x22, rl);
            if THUNDERING.load(Ordering::Relaxed) > 0 {
                let mut tp = vec![8u8]; // THUNDER_LEVEL_CHANGE
                tp.extend_from_slice(&1f32.to_be_bytes());
                let _ = send_packet(&mut sock, 0x22, tp);
            }
        }
    }
    let _ = send_player_xp(me, |_| Ok(()));
    // The new level's border, before any destination chunk reaches the client.
    send_initialize_border(me);
    // The new level's chunks stream through the same per-tick sender every
    // player uses: `sendNextChunks` announces the respawn centre on its
    // first pass (`announce_center`), warms the destination frames, and the
    // sender locks were released above so this re-enters them cleanly.
    drop(ack);
    chunk_send_for_client(me, true);
    // `megu:claims_v1`: the destination dimension's claim snapshot, so an
    // overlay never keeps painting the source level's claims. A vanilla client
    // ignores the unknown plugin channel exactly as it ignores the rest of the
    // Megu family.
    send_claims_snapshot_to_client(me, new_dim);
    #[cfg(all(feature = "mod-suite", feature = "create-offload"))]
    aeronautics_portal_sync_for_client(me);
}

/// The dimension id MSP1 names on the wire. Registered dimensions use their
/// canonical id; an unregistered synthetic slot still gets a deterministic
/// fallback rather than an empty resource location.
fn seamless_dimension_wire_id(dim: DimId) -> String {
    let id = dim.dimension_id();
    if id.is_empty() {
        format!("megu:dim_{}", dim.raw())
    } else {
        id.to_string()
    }
}

/// Emit one `megu:portal_seamless_v1` packet to a client. Vanilla clients
/// ignore the unknown plugin channel; Megu clients fail closed in the shared
/// codec when the frame is malformed.
fn send_seamless_portal_packet(me: &Client, packet: &SeamlessPortalPacket) {
    debug_assert_eq!(SEAMLESS_PORTAL_CHANNEL, "megu:portal_seamless_v1");
    let mut body = Vec::with_capacity(SEAMLESS_PORTAL_CHANNEL.len() + 64);
    write_str(&mut body, SEAMLESS_PORTAL_CHANNEL);
    body.extend_from_slice(&encode_seamless_portal_packet(packet));
    let _ = send_packet(
        &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
        LIVE_MOD_S2C_CUSTOM_PAYLOAD_ID,
        body,
    );
}

/// Emit the MSP1 commit half of an authoritative dimension switch. The
/// vanilla respawn/chunk stream remains the compatibility path; this frame is
/// the seamless client's crossfade/momentum contract for the same transition.
fn send_seamless_dim_commit(
    me: &Client,
    target_dim: DimId,
    landing: (f64, f64, f64),
    entry_vel: [f64; 3],
    yaw: f32,
    pitch: f32,
) {
    static MSP1_TRANSFER_SEQ: AtomicU64 = AtomicU64::new(0);
    let commit = SeamlessDimCommit {
        transfer_id: MSP1_TRANSFER_SEQ.fetch_add(1, Ordering::Relaxed) + 1,
        target_dim_id: seamless_dimension_wire_id(target_dim),
        landing_pos: [landing.0, landing.1, landing.2],
        landing_vel: [
            entry_vel[0] as f32,
            entry_vel[1] as f32,
            entry_vel[2] as f32,
        ],
        landing_yaw: yaw,
        landing_pitch: pitch,
        crossfade_ms: seamless_portal::DEFAULT_CROSSFADE_MS,
        keep_momentum: true,
    };
    send_seamless_portal_packet(me, &SeamlessPortalPacket::CommitTransfer(commit));
}

// ---------------------------------------------------------------------------
// `megu:portal_seamless_v1` serverbound frames + proximity prefetch producer
// ---------------------------------------------------------------------------

/// How often (game ticks) a capable player's surroundings are rescanned for a
/// portal frame. 10 ticks = 0.5 s: the tracker's hysteresis band is 16/22
/// blocks, which no walkable speed crosses inside half a second, and a client
/// that never registered the channel is never scanned at all.
const PORTAL_PROXIMITY_SCAN_TICKS: u64 = 10;
/// Half-extent, in blocks, of the cube scanned around a capable player.
const PORTAL_PROXIMITY_SCAN_RADIUS: i32 = 8;
/// Upper bound on tracked players (`unbounded-global-registry`): the map is
/// swept on disconnect, and this is the backstop.
const PORTAL_PROXIMITY_MAX: usize = 4096;
/// Every capable player's proximity session, keyed by entity id. Bounded by
/// [`PORTAL_PROXIMITY_MAX`] and swept on disconnect.
static PORTAL_PROXIMITY: OnceLock<Mutex<HashMap<i32, PortalProximitySession>>> = OnceLock::new();
/// Gate ids this path mints start here. The aeronautics pair registrar mints
/// full-width hashes on the same channel, so the top bit reserves a disjoint
/// range for proximity gates and a `RemoveGate` can never address the other
/// producer's gate.
const PORTAL_PROXIMITY_GATE_BASE: u64 = 1 << 63;

/// Malformed or unexpected `megu:portal_seamless_v1` C2S frames. The channel is
/// additive, so a bad frame is counted and the first one reported instead of
/// costing the player their session.
static SEAMLESS_PORTAL_C2S_REJECTS: AtomicU64 = AtomicU64::new(0);

/// One player's live proximity session.
struct PortalProximitySession {
    tracker: seamless_portal::PortalProximityTracker,
    /// Tick of the last block scan; the tracker is advanced on the same edges.
    last_scan_tick: u64,
    /// The gate registered for the current approach, so leaving range can
    /// retract exactly it.
    gate_id: Option<u64>,
}

/// The gate rectangle one scanned portal frame describes, minus the id that is
/// minted only when an approach actually starts.
struct PortalGateGeometry {
    source_dim: DimId,
    target_dim_id: String,
    frame: NetherPortalFrame,
    target_center: [f64; 3],
}

/// One scanned portal, ready to approach: the tracker's site plus the gate the
/// same frame describes.
struct PortalProximityTarget {
    site: seamless_portal::PortalSite,
    geometry: PortalGateGeometry,
}

static PORTAL_PROXIMITY_NEXT_GATE: AtomicU64 = AtomicU64::new(PORTAL_PROXIMITY_GATE_BASE);

fn portal_proximity() -> &'static Mutex<HashMap<i32, PortalProximitySession>> {
    PORTAL_PROXIMITY.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Drop a disconnected connection's proximity session and any approach it had
/// armed (`forget_per_eid_state` calls this).
fn portal_proximity_forget(eid: i32) {
    portal_proximity()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&eid);
}

/// C2S `megu:portal_seamless_v1`: the only clientbound-to-server frame on the
/// channel is `PrefetchAck` (standby-cache progress), which this server does not
/// need — the prefetch is the client's own chunk cache. A well-formed ack is
/// accepted and dropped; anything else is counted so a codec drift is visible
/// without spamming the log.
fn seamless_portal_c2s(client: &Client, payload: &[u8]) {
    let why = match megu_proto::seamless_portal::decode_seamless_portal_packet(payload) {
        Ok(SeamlessPortalPacket::PrefetchAck { .. }) => return,
        Ok(_) => "a clientbound variant".to_owned(),
        Err(error) => error.to_string(),
    };
    let rejects = SEAMLESS_PORTAL_C2S_REJECTS.fetch_add(1, Ordering::Relaxed) + 1;
    if rejects == 1 {
        eprintln!(
            "[spine] {} sent an unusable `megu:portal_seamless_v1` frame ({why}); ignoring it",
            client.name
        );
    }
}

/// The centre of one portal interior rectangle, in block-corner coordinates.
fn portal_frame_center(frame: NetherPortalFrame) -> [f64; 3] {
    [
        (f64::from(frame.min_x) + f64::from(frame.max_x) + 1.0) / 2.0,
        (f64::from(frame.min_y) + f64::from(frame.max_y) + 1.0) / 2.0,
        (f64::from(frame.min_z) + f64::from(frame.max_z) + 1.0) / 2.0,
    ]
}

/// The nearest complete nether portal within [`PORTAL_PROXIMITY_SCAN_RADIUS`]
/// blocks of `cell`, searched ring by ring so the first hit is the nearest and
/// the rest of the cube is never read.
fn portal_proximity_nearest_frame(dim: DimId, cell: (i32, i32, i32)) -> Option<NetherPortalFrame> {
    for ring in 0..=PORTAL_PROXIMITY_SCAN_RADIUS {
        for dy in -ring..=ring {
            for dx in -ring..=ring {
                for dz in -ring..=ring {
                    if dx.abs().max(dy.abs()).max(dz.abs()) != ring {
                        continue;
                    }
                    if let Some(frame) =
                        nether_portal_frame_at(dim, cell.0 + dx, cell.1 + dy, cell.2 + dz)
                    {
                        return Some(frame);
                    }
                }
            }
        }
    }
    None
}

/// Stable identity of one portal for the tracker's hysteresis: the dimension
/// plus the interior rectangle. Coordinates are mixed, not enumerated, so this
/// is a pure function of geometry — not a content table.
fn portal_proximity_site_key(dim: DimId, frame: NetherPortalFrame) -> u64 {
    let mut hash = (dim.raw() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    for value in [
        frame.min_x,
        frame.min_y,
        frame.min_z,
        frame.max_x,
        frame.max_y,
        frame.max_z,
    ] {
        hash ^= (value as u32 as u64).wrapping_mul(0xff51_afd7_ed55_8ccd);
        hash = hash.rotate_left(13);
    }
    hash ^ u64::from(frame.axis_x)
}

/// Build the approach target for one scanned frame: where the portal leads
/// (`seamless_portal::resolve_portal_destination` owns the coordinate rule), the
/// landing chunk the client must have resident first, and the gate rectangle the
/// same frame spans.
fn portal_proximity_target(
    dim: DimId,
    frame: NetherPortalFrame,
    yaw: f32,
    pitch: f32,
) -> Option<PortalProximityTarget> {
    let portal_pos = portal_frame_center(frame);
    // A `nether_portal` block only ever routes through the vanilla pair; a
    // dimension reached by a modded portal has no Nether mapping here, and the
    // mod's own gate registration owns it.
    if !matches!(dim, DimId::Overworld | DimId::Nether) {
        return None;
    }
    let (target_dim_id, target_spawn) = seamless_portal::resolve_portal_destination(
        dim.dimension_id(),
        portal_pos,
        &seamless_portal::PortalKind::Nether,
    );
    // Fail closed on a destination this server cannot name: the client would
    // have nowhere to prefetch into.
    DimId::parse_dimension_id(&target_dim_id)?;
    let landing_chunk = [
        (target_spawn[0].floor() as i32).div_euclid(16),
        (target_spawn[2].floor() as i32).div_euclid(16),
    ];
    // The landing chunk streams FIRST: ring 0 of the planner is the centre, so
    // the hint names the chunk the player actually arrives in, and the codec's
    // own radius cap bounds the rest of the plan.
    let prefetch_radius = seamless_portal::MAX_PREFETCH_RADIUS;
    let plan = seamless_portal::enumerate_prefetch_chunks(landing_chunk, prefetch_radius);
    let target_center_chunk = plan.first().copied().unwrap_or(landing_chunk);
    let hint = seamless_portal::PortalPrefetchHint {
        transfer_id: 0,
        target_dim_id: target_dim_id.clone(),
        target_center_chunk,
        prefetch_radius,
        portal_pos,
        target_spawn,
        target_yaw: yaw,
        target_pitch: pitch,
        // The crossfade's destination atmosphere is decided by the client from
        // the `minecraft:dimension_type` entries it already received
        // (`sky_color`/`fog_color`); this server never decodes those into a
        // colour table, so it sends the neutral value the codec sanitizes to
        // rather than inventing one. The hint's functional half — target
        // dimension, landing chunk, radius and spawn — is authoritative.
        target_sky_rgb: [0.0, 0.0, 0.0],
        target_fog_rgb: [0.0, 0.0, 0.0],
    };
    let site = seamless_portal::PortalSite {
        key: portal_proximity_site_key(dim, frame),
        hint,
    };
    Some(PortalProximityTarget {
        site,
        geometry: PortalGateGeometry {
            source_dim: dim,
            target_dim_id,
            frame,
            target_center: target_spawn,
        },
    })
}

/// The `MSP1` gate rectangle for one portal frame: a right-handed plane
/// (`right × up == normal`) spanning the interior, half extents from the frame
/// size, and the resolved destination as the far side. The destination
/// rectangle's own orientation is only known once the pair has actually been
/// traversed, so the gate mirrors the source frame with the identity in-plane
/// rotation and unit scale.
fn portal_proximity_gate_spec(
    gate_id: u64,
    geometry: &PortalGateGeometry,
) -> seamless_portal::SeamlessGateSpec {
    let (right, up, normal) = if geometry.frame.axis_x {
        ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0])
    } else {
        ([0.0, 0.0, -1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0])
    };
    let mut spec = seamless_portal::SeamlessGateSpec::new(
        gate_id,
        seamless_dimension_wire_id(geometry.source_dim),
        geometry.target_dim_id.clone(),
        portal_frame_center(geometry.frame),
        geometry.target_center,
    );
    spec.source_right = right;
    spec.source_up = up;
    spec.source_normal = normal;
    spec.half_width = (geometry.frame.width() as f32) / 2.0;
    spec.half_height = (geometry.frame.height() as f32) / 2.0;
    spec
}

/// Advance every capable player's portal proximity once per tick. Only players
/// who advertised `megu:portal_seamless_v1` are scanned, and only every
/// [`PORTAL_PROXIMITY_SCAN_TICKS`]; a vanilla client reaches the capability read
/// and nothing else, so the vanilla path is untouched. Entering the trigger band
/// sends `RegisterGate` + `PrefetchHint`, leaving the cancel band sends
/// `PrefetchCancel` + `RemoveGate`.
fn portal_proximity_capable(client: &Client) -> bool {
    client_supports_megu_channel(client.eid, SEAMLESS_PORTAL_CHANNEL)
}

/// Advance one capable player's proximity session and emit the frames the
/// tracker asks for. `frame` is the portal the caller found in range (or `None`).
/// Returns whether anything went on the wire.
///
/// This is the single owner of the capability gate: a client that never
/// advertised `megu:portal_seamless_v1` is untouched here — no session, no scan
/// result, no frame — which is what keeps the vanilla path identical.
fn portal_proximity_advance(
    client: &Client,
    dim: DimId,
    pos: (f64, f64, f64),
    yaw: f32,
    pitch: f32,
    frame: Option<NetherPortalFrame>,
    now: u64,
) -> bool {
    if !portal_proximity_capable(client) {
        return false;
    }
    let target =
        frame.and_then(|frame| portal_proximity_target(dim, frame, yaw, pitch));
    let action = {
        let mut map = portal_proximity().lock().unwrap_or_else(|e| e.into_inner());
        if !map.contains_key(&client.eid) && map.len() >= PORTAL_PROXIMITY_MAX {
            return false;
        }
        let session = map
            .entry(client.eid)
            .or_insert_with(|| PortalProximitySession {
                tracker: seamless_portal::PortalProximityTracker::new(true),
                last_scan_tick: now,
                gate_id: None,
            });
        session.last_scan_tick = now;
        session.tracker.update(
            [pos.0, pos.1, pos.2],
            target.as_ref().map(|target| &target.site),
            now,
        )
    };
    match action {
        seamless_portal::ProximityAction::None => false,
        seamless_portal::ProximityAction::StartPrefetch(hint) => {
            let Some(target) = target else {
                return false;
            };
            let gate_id = PORTAL_PROXIMITY_NEXT_GATE.fetch_add(1, Ordering::Relaxed);
            let spec = portal_proximity_gate_spec(gate_id, &target.geometry);
            if let Err(error) = spec.validate() {
                eprintln!(
                    "[spine] seamless portal gate {gate_id} refused for {}: {error}",
                    client.name
                );
                return false;
            }
            portal_proximity()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(client.eid)
                .and_modify(|session| session.gate_id = Some(gate_id));
            send_seamless_portal_packet(client, &SeamlessPortalPacket::RegisterGate(spec));
            send_seamless_portal_packet(client, &SeamlessPortalPacket::PrefetchHint(hint));
            true
        }
        seamless_portal::ProximityAction::CancelPrefetch(transfer_id) => {
            send_seamless_portal_packet(
                client,
                &SeamlessPortalPacket::PrefetchCancel { transfer_id },
            );
            let gate_id = portal_proximity()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_mut(&client.eid)
                .and_then(|session| session.gate_id.take());
            if let Some(gate_id) = gate_id {
                send_seamless_portal_packet(client, &SeamlessPortalPacket::RemoveGate { gate_id });
            }
            true
        }
    }
}

/// Advance every capable player's portal proximity once per tick. Only players
/// who advertised `megu:portal_seamless_v1` are scanned, and only every
/// [`PORTAL_PROXIMITY_SCAN_TICKS`]; a vanilla client reaches the capability read
/// and nothing else, so the vanilla path is untouched. Entering the trigger band
/// sends `RegisterGate` + `PrefetchHint`, leaving the cancel band sends
/// `PrefetchCancel` + `RemoveGate`.
fn seamless_portal_proximity_tick() {
    let clients = client_snapshot();
    if clients.is_empty() {
        return;
    }
    let now = TICK_IDX.load(Ordering::Relaxed);
    for client in clients {
        // The capability read comes first so an incapable connection never
        // pays for the scan.
        if !portal_proximity_capable(&client) {
            portal_proximity_forget(client.eid);
            continue;
        }
        let due = portal_proximity()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&client.eid)
            .is_none_or(|session| {
                now.saturating_sub(session.last_scan_tick) >= PORTAL_PROXIMITY_SCAN_TICKS
            });
        if !due {
            continue;
        }
        // Position and dimension are read before the session map is touched, so
        // the per-client locks always precede the map in the lock order.
        let dim = *client.dim.lock().unwrap_or_else(|e| e.into_inner());
        let (px, py, pz, yaw, pitch, _) = *client.pos.lock().unwrap_or_else(|e| e.into_inner());
        let frame = portal_proximity_nearest_frame(
            dim,
            (px.floor() as i32, py.floor() as i32, pz.floor() as i32),
        );
        portal_proximity_advance(&client, dim, (px, py, pz), yaw, pitch, frame, now);
    }
}

// ---------------------------------------------------------------------------
// Aeronautics portal coupling (mod-suite + create-offload)
// ---------------------------------------------------------------------------

/// `APS1` is the subworld-sync extension frame carrying one airship straddle.
/// The existing SW6D decoder rejects unknown magic and ignores the frame, so
/// current clients keep the base pose stream while portal-aware clients can
/// consume both halves of the hull. Everything after the header is fixed-width
/// big-endian numeric data; there are no attacker-controlled lengths.
#[cfg(all(feature = "mod-suite", feature = "create-offload"))]
const AERONAUTICS_PORTAL_STRADDLE_MAGIC: [u8; 4] = *b"APS1";
#[cfg(all(feature = "mod-suite", feature = "create-offload"))]
const AERONAUTICS_PORTAL_STRADDLE_VERSION: u8 = 1;

#[cfg(all(feature = "mod-suite", feature = "create-offload"))]
type AeronauticsPortalCellKey = (DimId, i32, i32, i32);

/// Upper bound on remembered endpoint cells: gate registration must not grow
/// the lookup map without limit (`unbounded-global-registry`).
#[cfg(all(feature = "mod-suite", feature = "create-offload"))]
const MAX_PORTAL_ENDPOINTS: usize = 4096;

/// Every interior cell of each confirmed gate endpoint, pointing at all gate
/// ids that endpoint participates in. Vanilla portal pairing is many-to-one,
/// so one destination frame can appear in several confirmed pairs.
#[cfg(all(feature = "mod-suite", feature = "create-offload"))]
fn aeronautics_portal_endpoint_gates() -> &'static Mutex<HashMap<AeronauticsPortalCellKey, Vec<u64>>> {
    static ENDPOINTS: OnceLock<Mutex<HashMap<AeronauticsPortalCellKey, Vec<u64>>>> = OnceLock::new();
    ENDPOINTS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Vertical-aperture geometry for one scanned nether-portal interior. For an
/// X-spanning portal `u=+X, v=+Y, n=+Z`; for a Z-spanning one `u=-Z` keeps the
/// basis right-handed (`u × v = +X`). The sign is a geometry convention, not a
/// content table, and the same basis feeds both the kernel and the MSP1 gate.
#[cfg(all(feature = "mod-suite", feature = "create-offload"))]
fn aeronautics_portal_plane_frame(frame: NetherPortalFrame) -> Option<mod_offload::portal_link::PortalPlaneFrame> {
    let centre_x = (f64::from(frame.min_x) + f64::from(frame.max_x) + 1.0) / 2.0;
    let centre_y = (f64::from(frame.min_y) + f64::from(frame.max_y) + 1.0) / 2.0;
    let centre_z = (f64::from(frame.min_z) + f64::from(frame.max_z) + 1.0) / 2.0;
    let (u, v) = if frame.axis_x {
        ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0])
    } else {
        ([0.0, 0.0, -1.0], [0.0, 1.0, 0.0])
    };
    mod_offload::portal_link::PortalPlaneFrame::new(
        [centre_x, centre_y, centre_z],
        u,
        v,
        f64::from(frame.width()) / 2.0,
        f64::from(frame.height()) / 2.0,
    )
    .ok()
}

#[cfg(all(feature = "mod-suite", feature = "create-offload"))]
fn aeronautics_portal_hash_bytes(mut hash: u64, bytes: &[u8]) -> u64 {
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(all(feature = "mod-suite", feature = "create-offload"))]
fn aeronautics_portal_endpoint_hash(dim: DimId, frame: NetherPortalFrame) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for value in [
        dim.raw() as i32,
        frame.min_x,
        frame.min_y,
        frame.min_z,
        frame.max_x,
        frame.max_y,
        frame.max_z,
        i32::from(frame.axis_x),
    ] {
        hash = aeronautics_portal_hash_bytes(hash, &value.to_be_bytes());
    }
    hash
}

/// Stable identity of one confirmed endpoint pair. Endpoint order is canonical
/// so crossing the same physical pair from either side replaces one gate rather
/// than accumulating a duplicate reverse record.
#[cfg(all(feature = "mod-suite", feature = "create-offload"))]
fn aeronautics_portal_gate_id(
    source_dim: DimId,
    source_frame: NetherPortalFrame,
    target_dim: DimId,
    target_frame: NetherPortalFrame,
) -> u64 {
    let a = aeronautics_portal_endpoint_hash(source_dim, source_frame);
    let b = aeronautics_portal_endpoint_hash(target_dim, target_frame);
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    hash = aeronautics_portal_hash_bytes(hash, &lo.to_be_bytes());
    aeronautics_portal_hash_bytes(hash, &hi.to_be_bytes())
}

#[cfg(all(feature = "mod-suite", feature = "create-offload"))]
fn aeronautics_portal_remember_endpoint(
    map: &mut HashMap<AeronauticsPortalCellKey, Vec<u64>>,
    dim: DimId,
    frame: NetherPortalFrame,
    gate_id: u64,
) {
    for x in frame.min_x..=frame.max_x {
        for y in frame.min_y..=frame.max_y {
            for z in frame.min_z..=frame.max_z {
                let key = (dim, x, y, z);
                if !map.contains_key(&key) && map.len() >= MAX_PORTAL_ENDPOINTS {
                    continue;
                }
                let ids = map.entry(key).or_default();
                if !ids.contains(&gate_id) {
                    ids.push(gate_id);
                }
            }
        }
    }
}

/// Convert the validated kernel gate into the MSP1 rectangle the client
/// already renders through. MSP1 expresses in-plane rotation as one yaw about
/// world Y, so only vertical portal apertures (horizontal `u`, vertical `v`)
/// are representable exactly; anything else is rejected rather than visually
/// approximated.
#[cfg(all(feature = "mod-suite", feature = "create-offload"))]
fn aeronautics_portal_gate_spec(
    gate: &mod_offload::portal_link::PortalGateLink,
    reverse: bool,
) -> Result<megu_proto::seamless_portal::SeamlessGateSpec, String> {
    let (src_dim_i32, dst_dim_i32, src_frame, dst_frame) = if reverse {
        (
            gate.target_dim,
            gate.source_dim,
            &gate.target_frame,
            &gate.source_frame,
        )
    } else {
        (
            gate.source_dim,
            gate.target_dim,
            &gate.source_frame,
            &gate.target_frame,
        )
    };
    let source_raw = u32::try_from(src_dim_i32).map_err(|_| "negative source dimension".to_string())?;
    let target_raw = u32::try_from(dst_dim_i32).map_err(|_| "negative target dimension".to_string())?;
    let source_dim = DimId::from_raw(source_raw);
    let target_dim = DimId::from_raw(target_raw);
    for frame in [src_frame, dst_frame] {
        if frame.u[1].abs() > 1.0e-6
            || frame.u[0].hypot(frame.u[2]) < 1.0 - 1.0e-6
            || (frame.v[1] - 1.0).abs() > 1.0e-6
        {
            return Err("gate aperture is not a vertical portal frame".to_string());
        }
    }
    let (su, tu) = (src_frame.u, dst_frame.u);
    let dot = (su[0] * tu[0] + su[2] * tu[2]).clamp(-1.0, 1.0);
    let cross_y = su[0] * tu[2] - su[2] * tu[0];
    let yaw_delta_deg = (-cross_y.atan2(dot).to_degrees()) as f32;
    let scale_ratio = if reverse && gate.scale > 0.0 {
        (1.0 / gate.scale) as f32
    } else {
        gate.scale as f32
    };
    let f32x3 = |v: [f64; 3]| [v[0] as f32, v[1] as f32, v[2] as f32];
    let spec = megu_proto::seamless_portal::SeamlessGateSpec {
        gate_id: gate.gate_id,
        source_dim: seamless_dimension_wire_id(source_dim),
        target_dim: seamless_dimension_wire_id(target_dim),
        source_center: src_frame.origin,
        source_normal: f32x3(src_frame.n),
        source_right: f32x3(src_frame.u),
        source_up: f32x3(src_frame.v),
        half_width: src_frame.half_u as f32,
        half_height: src_frame.half_v as f32,
        target_center: dst_frame.origin,
        target_normal: f32x3(dst_frame.n),
        yaw_delta_deg,
        scale_ratio,
        max_recursion: megu_proto::seamless_portal::DEFAULT_GATE_MAX_RECURSION,
    };
    spec.validate().map_err(|error| format!("MSP1 gate rejected: {error}"))?;
    Ok(spec)
}

/// Current gate table as one PLK1 frame. Removal of the last gate still has
/// to reach clients, so the empty table encodes explicitly instead of
/// collapsing into "no packet" (which would leave a stale gate cached).
#[cfg(all(feature = "mod-suite", feature = "create-offload"))]
fn aeronautics_portal_links_wire_bytes() -> Vec<u8> {
    aeronautics_bridge_portal_links_encoded()
        .unwrap_or_else(|| mod_offload::portal_link::PortalLinkTable::new().encode())
}

/// Carry the authoritative PLK1 table on the existing subworld channel. It is
/// one standalone frame distinguished by magic, exactly like SW6D: vanilla
/// clients ignore the unknown plugin channel and older Megu decoders reject
/// the non-SW6D payload without disturbing later pose frames.
#[cfg(all(feature = "mod-suite", feature = "create-offload"))]
fn send_aeronautics_portal_link_table(me: &Client) {
    let body = subworld_sync_custom_payload(&aeronautics_portal_links_wire_bytes());
    let _ = send_packet(
        &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
        LIVE_MOD_S2C_CUSTOM_PAYLOAD_ID,
        body,
    );
}

#[cfg(all(feature = "mod-suite", feature = "create-offload"))]
fn broadcast_aeronautics_portal_link_table() {
    for client in client_snapshot() {
        send_aeronautics_portal_link_table(&client);
    }
}

#[cfg(all(feature = "mod-suite", feature = "create-offload"))]
fn broadcast_aeronautics_portal_packet(packet: &SeamlessPortalPacket) {
    for client in client_snapshot() {
        send_seamless_portal_packet(&client, packet);
    }
}

/// Register a portal pair only after live travel geometry confirmed both real
/// frames. Vanilla does not bind a fixed destination at ignition time — the
/// destination search depends on the traveller's entry position — so inferring
/// a pair earlier would fabricate gate geometry. A traversal that reused or
/// materialised the destination is the first point where both ends are facts.
#[cfg(all(feature = "mod-suite", feature = "create-offload"))]
fn register_aeronautics_portal_gate_pair(
    source_dim: DimId,
    source_frame: NetherPortalFrame,
    target_dim: DimId,
    target_frame: NetherPortalFrame,
) {
    let (Some(source_plane), Some(target_plane)) = (
        aeronautics_portal_plane_frame(source_frame),
        aeronautics_portal_plane_frame(target_frame),
    ) else {
        return;
    };
    let gate_id = aeronautics_portal_gate_id(source_dim, source_frame, target_dim, target_frame);
    let Ok(link) = mod_offload::portal_link::PortalGateLink::new(
        gate_id,
        source_dim.raw() as i32,
        target_dim.raw() as i32,
        source_plane,
        target_plane,
    ) else {
        return;
    };
    if let Err(error) = aeronautics_bridge_upsert_portal_gate(link) {
        eprintln!("[aero] portal gate {gate_id}: {error}");
        return;
    }
    {
        let mut endpoints = aeronautics_portal_endpoint_gates()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        aeronautics_portal_remember_endpoint(&mut endpoints, source_dim, source_frame, gate_id);
        aeronautics_portal_remember_endpoint(&mut endpoints, target_dim, target_frame, gate_id);
    }
    broadcast_aeronautics_portal_link_table();
    let forward_spec = aeronautics_portal_gate_spec(&link, false);
    let reverse_spec = aeronautics_portal_gate_spec(&link, true);
    for client in client_snapshot() {
        let cdim = (*client.dim.lock().unwrap_or_else(|e| e.into_inner())).raw() as i32;
        if link.source_dim != cdim && link.target_dim != cdim {
            continue;
        }
        let oriented = if link.target_dim == cdim && link.source_dim != cdim {
            &reverse_spec
        } else {
            &forward_spec
        };
        match oriented {
            Ok(spec) => send_seamless_portal_packet(
                &client,
                &SeamlessPortalPacket::RegisterGate(spec.clone()),
            ),
            Err(error) => eprintln!("[aero] portal gate {gate_id} visual sync skipped: {error}"),
        }
    }
}

/// Drop every confirmed gate pair touching a portal cell that no longer scans
/// as a complete portal. Removal is keyed by real interior cells, so breaking
/// either endpoint retracts the physics gate and the client window together.
#[cfg(all(feature = "mod-suite", feature = "create-offload"))]
fn remove_aeronautics_portal_gates_at(dim: DimId, x: i32, y: i32, z: i32) {
    let ids: Vec<u64> = {
        let mut endpoints = aeronautics_portal_endpoint_gates()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut ids = endpoints.remove(&(dim, x, y, z)).unwrap_or_default();
        ids.sort_unstable();
        ids.dedup();
        for id in &ids {
            endpoints.retain(|_, gate_ids| {
                gate_ids.retain(|gate_id| gate_id != id);
                !gate_ids.is_empty()
            });
        }
        ids
    };
    if ids.is_empty() {
        return;
    }
    for gate_id in ids {
        aeronautics_bridge_remove_portal_gate(gate_id);
        broadcast_aeronautics_portal_packet(&SeamlessPortalPacket::RemoveGate { gate_id });
    }
    broadcast_aeronautics_portal_link_table();
}

#[cfg(all(feature = "mod-suite", feature = "create-offload"))]
fn aeronautics_portal_push_vec3(out: &mut Vec<u8>, values: [f64; 3]) {
    for value in values {
        out.extend_from_slice(&value.to_be_bytes());
    }
}

#[cfg(all(feature = "mod-suite", feature = "create-offload"))]
fn aeronautics_portal_push_clip(out: &mut Vec<u8>, clip: &mod_offload::portal_link::HalfSpaceClip) {
    out.extend_from_slice(&clip.dim.to_be_bytes());
    aeronautics_portal_push_vec3(out, clip.plane_point);
    aeronautics_portal_push_vec3(out, clip.keep_normal);
}

#[cfg(all(feature = "mod-suite", feature = "create-offload"))]
fn aeronautics_portal_push_pose(out: &mut Vec<u8>, pose: &mod_offload::portal_link::RigidBodyPose) {
    out.extend_from_slice(&pose.dim.to_be_bytes());
    aeronautics_portal_push_vec3(out, pose.pos);
    aeronautics_portal_push_vec3(out, pose.vel);
    aeronautics_portal_push_vec3(out, pose.omega);
    for value in pose.quat {
        out.extend_from_slice(&value.to_be_bytes());
    }
    aeronautics_portal_push_vec3(out, pose.half_extents);
}

/// Encode one fixed-size `APS1` straddle record: ship/gate identity, direction,
/// both half-space clips, and the mirrored rigid pose. The frame is bounded by
/// construction (262 bytes), so no length prefix or allocation attack surface
/// is introduced on the subworld channel.
#[cfg(all(feature = "mod-suite", feature = "create-offload"))]
fn encode_aeronautics_portal_straddle(straddle: &AirshipPortalStraddle) -> Vec<u8> {
    let mut out = Vec::with_capacity(262);
    out.extend_from_slice(&AERONAUTICS_PORTAL_STRADDLE_MAGIC);
    out.push(AERONAUTICS_PORTAL_STRADDLE_VERSION);
    out.extend_from_slice(&straddle.ship_id.to_be_bytes());
    out.extend_from_slice(&straddle.gate_id.to_be_bytes());
    out.push(u8::from(straddle.reverse));
    aeronautics_portal_push_clip(&mut out, &straddle.primary_clip);
    out.extend_from_slice(&straddle.mirror_dim.to_be_bytes());
    aeronautics_portal_push_pose(&mut out, &straddle.mirror_pose);
    aeronautics_portal_push_clip(&mut out, &straddle.mirror_clip);
    out
}

/// Send the portal half of subworld state to one client entering a level. The
/// authoritative gate list is read through its PLK1 encoding (the same artifact
/// persistence uses), converted to MSP1 gate records for clients, and every
/// straddle touching the client's level rides the existing subworld-sync
/// channel as an additive APS1 frame. With no gates the function is one lock
/// and emits nothing — exactly the vanilla-client/no-portal steady state.
#[cfg(all(feature = "mod-suite", feature = "create-offload"))]
fn aeronautics_portal_sync_for_client(me: &Client) {
    let Some(encoded) = aeronautics_bridge_portal_links_encoded() else {
        return;
    };
    let Ok(table) = mod_offload::portal_link::PortalLinkTable::decode(&encoded) else {
        eprintln!("[aero] portal link table did not round-trip for client sync");
        return;
    };
    send_aeronautics_portal_link_table(me);
    let dim = (*me.dim.lock().unwrap_or_else(|e| e.into_inner())).raw() as i32;
    for gate in table.gates() {
        if gate.source_dim != dim && gate.target_dim != dim {
            continue;
        }
        let reverse = gate.target_dim == dim && gate.source_dim != dim;
        match aeronautics_portal_gate_spec(gate, reverse) {
            Ok(spec) => send_seamless_portal_packet(me, &SeamlessPortalPacket::RegisterGate(spec)),
            Err(error) => eprintln!("[aero] portal gate {} visual sync skipped: {error}", gate.gate_id),
        }
    }
    for (ship_id, _ship_dim, _pos, _vel) in aeronautics_bridge_ship_summaries() {
        let Some(straddle) = aeronautics_bridge_portal_straddle(ship_id) else {
            continue;
        };
        if straddle.primary_clip.dim != dim && straddle.mirror_dim != dim {
            continue;
        }
        let payload = encode_aeronautics_portal_straddle(&straddle);
        let body = subworld_sync_custom_payload(&payload);
        let _ = send_packet(
            &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
            LIVE_MOD_S2C_CUSTOM_PAYLOAD_ID,
            body,
        );
    }
}

/// Live per-tick straddle fanout. Gate registration is event-driven and the
/// baseline is replayed on join/dimension entry; this sends only the moving
/// mirror state. Checking the PLK1 artifact first keeps a ship-rich world with
/// no portal gates at exact zero work, and each emitted frame reuses the
/// existing `megu:subworld_sync_v1` transport as an additive APS1 record.
#[cfg(all(feature = "mod-suite", feature = "create-offload"))]
fn aeronautics_portal_straddle_tick() -> usize {
    if aeronautics_bridge_portal_links_encoded().is_none() {
        return 0;
    }
    let clients = client_snapshot();
    let mut emitted = 0usize;
    for (ship_id, _ship_dim, _pos, _vel) in aeronautics_bridge_ship_summaries() {
        let Some(straddle) = aeronautics_bridge_portal_straddle(ship_id) else {
            continue;
        };
        let payload = encode_aeronautics_portal_straddle(&straddle);
        let body = subworld_sync_custom_payload(&payload);
        for client in &clients {
            let dim = (*client.dim.lock().unwrap_or_else(|e| e.into_inner())).raw() as i32;
            if straddle.primary_clip.dim != dim && straddle.mirror_dim != dim {
                continue;
            }
            let _ = send_packet(
                &mut client.sock.lock().unwrap_or_else(|e| e.into_inner()),
                LIVE_MOD_S2C_CUSTOM_PAYLOAD_ID,
                body.clone(),
            );
            emitted += 1;
        }
    }
    emitted
}

/// Camera basis angles for Minecraft's look vector convention
/// `[-sin(yaw)cos(pitch), -sin(pitch), cos(yaw)cos(pitch)]`.
#[cfg(all(feature = "mod-suite", feature = "create-offload"))]
fn aeronautics_portal_yaw_pitch(forward: [f64; 3]) -> (f32, f32) {
    let horizontal = forward[0].hypot(forward[2]);
    (
        (-forward[0]).atan2(forward[2]).to_degrees() as f32,
        (-forward[1]).atan2(horizontal).to_degrees() as f32,
    )
}

/// Drain and commit rider eye crossings produced by the Aeronautics physics
/// pass. The bridge keeps the passenger attachment itself; this seam changes
/// only the player's dimension/pose through the normal anti-cheat-aware
/// dimension switch and never calls the vanilla dismount path. Returns the
/// number of riders committed, making a gate-free/empty tick observable as
/// exact zero work.
#[cfg(all(feature = "mod-suite", feature = "create-offload"))]
fn aeronautics_portal_transfer_tick() -> usize {
    let transfers = aeronautics_bridge_drain_portal_transfers();
    if transfers.is_empty() {
        return 0;
    }
    let gates = aeronautics_bridge_portal_links_encoded().and_then(|bytes| {
        mod_offload::portal_link::PortalLinkTable::decode(&bytes).ok()
    });
    let clients = client_snapshot();
    let mut committed = 0usize;
    for transfer in transfers {
        let Some(me) = clients.iter().find(|client| client.eid == transfer.player_eid).cloned() else {
            continue;
        };
        let Some(table) = gates.as_ref() else {
            continue;
        };
        let Some(gate) = table.gate(transfer.gate_id) else {
            continue;
        };
        let expected_target = if transfer.reverse { gate.source_dim } else { gate.target_dim };
        let from_dim = if transfer.reverse { gate.target_dim } else { gate.source_dim };
        if expected_target != transfer.target_dim {
            continue;
        }
        let Ok(target_raw) = u32::try_from(transfer.target_dim) else {
            continue;
        };
        let target_dim = DimId::from_raw(target_raw);
        let current_dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
        if current_dim.raw() as i32 != from_dim {
            // The crossing is stale: a respawn, command teleport or an earlier
            // transfer already moved the rider out of the aperture's source side.
            continue;
        }
        let (px, py, pz, _, _, _) = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
        let (lx, ly, lz) = *me.lastp.lock().unwrap_or_else(|e| e.into_inner());
        let entry_vel = [px - lx, py - ly, pz - lz];
        let eye_height = client_eye_y(&me, current_dim, px, py, pz) - py;
        let (yaw, pitch) = aeronautics_portal_yaw_pitch(transfer.target_forward);
        let landing = (
            transfer.target_eye[0],
            transfer.target_eye[1] - eye_height,
            transfer.target_eye[2],
        );
        let view = *me.view.lock().unwrap_or_else(|e| e.into_inner());
        switch_client_dimension(&me, target_dim, (landing.0, landing.1, landing.2, yaw, pitch), view);
        send_seamless_dim_commit(&me, target_dim, landing, entry_vel, yaw, pitch);
        committed += 1;
    }
    committed
}

/// The registry name of the block a nether portal's interior is made of.
const NETHER_PORTAL_BLOCK: &str = "minecraft:nether_portal";
/// The registry name of the block a completed end-portal ring fills with.
const END_PORTAL_BLOCK: &str = "minecraft:end_portal";
/// The registry name of the block a held end-gateway sits in.
const END_GATEWAY_BLOCK: &str = "minecraft:end_gateway";
/// The registry name of the block that frames a vanilla nether portal.
const NETHER_PORTAL_FRAME_BLOCK: &str = "minecraft:obsidian";

// The captured vanilla state ids of the portal blocks.
//
// These are a bootstrap fallback only: every live path resolves the states through
// `PortalStates` by registry *name*, so a datapack or mod-suite blockstate table that
// inserts states and renumbers everything after them cannot shift portal detection.
// The literals are consulted only while the block registry has not loaded yet, which is
// the state a unit test that runs before bootstrap sees.

/// `nether_portal` `axis=x`, the vanilla state a completed east-west frame fills with.
const CANONICAL_NETHER_PORTAL_AXIS_X: u32 = 5864;
/// `nether_portal` `axis=z`, the vanilla state a completed north-south frame fills with.
const CANONICAL_NETHER_PORTAL_AXIS_Z: u32 = 5865;
/// The single `end_portal` state.
const CANONICAL_END_PORTAL: u32 = 7406;
/// The single `end_gateway` state.
const CANONICAL_END_GATEWAY: u32 = 12514;

const PORTAL_FLAG_NETHER: u8 = 1 << 0;
const PORTAL_FLAG_END_PORTAL: u8 = 1 << 1;
const PORTAL_FLAG_END_GATEWAY: u8 = 1 << 2;

/// Which portal role each block state carries, resolved once from the block registry by
/// name and indexed by state id, so a predicate is one bounds check and one bit test
/// rather than a renumbering-prone numeric comparison.
struct PortalStates {
    /// One byte per state id: the `PORTAL_FLAG_*` bits that state's block carries.
    flags: Vec<u8>,
    /// The state a completed nether-portal interior fills with, per horizontal axis —
    /// the write side of detection, resolved through `axis=x`/`axis=z` so a renumbered
    /// table still writes the block its own registry calls `nether_portal`.
    nether_axis_x: u32,
    nether_axis_z: u32,
    end_portal: u32,
}

impl PortalStates {
    /// Resolve every portal state from the registry's names, once.
    fn resolve(reg: &block_registry::BReg) -> PortalStates {
        let mut flags = vec![0u8; reg.state_count()];
        for (st, flag) in flags.iter_mut().enumerate() {
            let state = st as u32;
            *flag = match reg.name_of(state) {
                NETHER_PORTAL_BLOCK => PORTAL_FLAG_NETHER,
                END_PORTAL_BLOCK => PORTAL_FLAG_END_PORTAL,
                END_GATEWAY_BLOCK => PORTAL_FLAG_END_GATEWAY,
                _ => 0,
            };
        }
        let axis = |value: &str| {
            reg.checked_state(NETHER_PORTAL_BLOCK, &[("axis".to_string(), value.to_string())])
        };
        // A registry whose nether portal lost its `axis` property still has the block;
        // fall back to its default state so a write never answers air.
        let default_nether = reg.state_of(NETHER_PORTAL_BLOCK, None);
        let nether = |state: Option<u32>| {
            state
                .filter(|_| default_nether != 0)
                .unwrap_or(default_nether)
        };
        PortalStates {
            nether_axis_x: nether(axis("x")),
            nether_axis_z: nether(axis("z")),
            end_portal: reg
                .checked_state(END_PORTAL_BLOCK, &[])
                .unwrap_or(CANONICAL_END_PORTAL),
            flags,
        }
    }

    fn has(&self, st: u32, flag: u8) -> bool {
        self.flags
            .get(st as usize)
            .is_some_and(|bits| bits & flag != 0)
    }
}

static PORTAL_STATES: OnceLock<PortalStates> = OnceLock::new();

/// The portal state table, resolved the first time the block registry answers.
fn portal_states() -> Option<&'static PortalStates> {
    if let Some(states) = PORTAL_STATES.get() {
        return Some(states);
    }
    let reg = block_registry::breg()?;
    Some(PORTAL_STATES.get_or_init(|| PortalStates::resolve(reg)))
}

/// One predicate over the resolved state table, with the captured vanilla table as the
/// pre-registry fallback.
fn is_portal_state(st: u32, flag: u8, fallback: fn(u32) -> bool) -> bool {
    portal_states().map_or_else(|| fallback(st), |states| states.has(st, flag))
}

/// Is `st` a nether portal interior state (`axis=x` or `axis=z`)?
fn is_nether_portal_state(st: u32) -> bool {
    is_portal_state(st, PORTAL_FLAG_NETHER, |state| {
        matches!(
            state,
            CANONICAL_NETHER_PORTAL_AXIS_X | CANONICAL_NETHER_PORTAL_AXIS_Z
        )
    })
}

/// Is `st` the end portal state a completed ring fills with?
fn is_end_portal_state(st: u32) -> bool {
    is_portal_state(st, PORTAL_FLAG_END_PORTAL, |state| {
        state == CANONICAL_END_PORTAL
    })
}

/// The state a completed nether-portal interior is filled with, per horizontal axis.
fn nether_portal_state_for(axis_x: bool) -> u32 {
    match portal_states() {
        Some(states) => {
            if axis_x {
                states.nether_axis_x
            } else {
                states.nether_axis_z
            }
        }
        None => {
            if axis_x {
                CANONICAL_NETHER_PORTAL_AXIS_X
            } else {
                CANONICAL_NETHER_PORTAL_AXIS_Z
            }
        }
    }
}

/// The state a completed end-portal ring is filled with.
fn end_portal_state() -> u32 {
    portal_states().map_or(CANONICAL_END_PORTAL, |states| states.end_portal)
}

/// Inclusive bounds of one contiguous nether-portal interior. `axis_x` is the
/// block state's `axis=x`/`axis=z` discriminator; the perpendicular horizontal
/// coordinate is one block thick by construction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct NetherPortalFrame {
    axis_x: bool,
    min_x: i32,
    min_y: i32,
    min_z: i32,
    max_x: i32,
    max_y: i32,
    max_z: i32,
}

type NetherPortalRank = (i128, i32, i32, i32);
type NetherPortalMatch = (NetherPortalRank, NetherPortalFrame, (i32, i32, i32));

impl NetherPortalFrame {
    fn width(self) -> i32 {
        if self.axis_x {
            self.max_x - self.min_x + 1
        } else {
            self.max_z - self.min_z + 1
        }
    }

    fn height(self) -> i32 {
        self.max_y - self.min_y + 1
    }
}

/// Is `st` the block `block` by registry name? A registry that has not loaded yet falls
/// back on the captured vanilla table, which can only name the vanilla portal blocks.
fn portal_state_is_named(st: u32, block: &str) -> bool {
    match block_registry::breg() {
        Some(reg) => reg.name_of(st) == block,
        None => block == NETHER_PORTAL_BLOCK && is_nether_portal_state(st),
    }
}

/// The horizontal axis a portal interior state spans: `true` for `axis=x`. A portal
/// block that declares no `axis` property (a mod's own) spans X, the vanilla default.
fn portal_state_axis_x(st: u32) -> bool {
    match block_registry::breg() {
        Some(reg) => reg.get_prop(st, "axis").as_deref() != Some("z"),
        None => st == CANONICAL_NETHER_PORTAL_AXIS_X,
    }
}

/// Recover the complete interior rectangle of a portal made of `portal_block` cells
/// framed by `frame_block`, around one interior cell.
///
/// Vanilla recovers the largest rectangle in the portal state's horizontal
/// axis and Y, bounded at 21 in both directions; a stray `setblock` portal
/// cell that is not a complete frame is not a valid destination. Frame
/// corners are deliberately not required: vanilla's shape test never reads
/// them.
///
/// Both blocks are registry *names*: a portal a pack frames with its own block resolves
/// like the vanilla obsidian one, and a renumbered blockstate table cannot shift the
/// scan.
fn portal_frame_at(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    portal_block: &str,
    frame_block: &str,
) -> Option<NetherPortalFrame> {
    let st = block_at_dim(dim, x, y, z);
    if !portal_state_is_named(st, portal_block) {
        return None;
    }
    let axis_x = portal_state_axis_x(st);
    let (ax, az) = if axis_x { (1, 0) } else { (0, 1) };
    let same = |px: i32, py: i32, pz: i32| block_at_dim(dim, px, py, pz) == st;

    let mut min_a = 0i32;
    while min_a > -20 && same(x + ax * (min_a - 1), y, z + az * (min_a - 1)) {
        min_a -= 1;
    }
    let mut max_a = 0i32;
    while max_a < 20 && same(x + ax * (max_a + 1), y, z + az * (max_a + 1)) {
        max_a += 1;
    }
    let mut min_dy = 0i32;
    while min_dy > -20 && same(x, y + min_dy - 1, z) {
        min_dy -= 1;
    }
    let mut max_dy = 0i32;
    while max_dy < 20 && same(x, y + max_dy + 1, z) {
        max_dy += 1;
    }

    let (min_x, max_x, min_z, max_z) = if axis_x {
        (x + min_a, x + max_a, z, z)
    } else {
        (x, x, z + min_a, z + max_a)
    };
    let frame = NetherPortalFrame {
        axis_x,
        min_x,
        min_y: y + min_dy,
        min_z,
        max_x,
        max_y: y + max_dy,
        max_z,
    };
    if !(2..=21).contains(&frame.width()) || !(3..=21).contains(&frame.height()) {
        return None;
    }
    for px in frame.min_x..=frame.max_x {
        for py in frame.min_y..=frame.max_y {
            for pz in frame.min_z..=frame.max_z {
                if block_at_dim(dim, px, py, pz) != st {
                    return None;
                }
            }
        }
    }

    let frame_cell = |px: i32, py: i32, pz: i32| {
        portal_state_is_named(block_at_dim(dim, px, py, pz), frame_block)
    };
    // Bottom and top frame rows span only the interior width. Side pillars
    // span only the interior height; the four corner cells are outside the
    // vanilla scan and may be absent or replaced by player builds.
    for off in 0..frame.width() {
        let (px, pz) = if axis_x {
            (frame.min_x + off, frame.min_z)
        } else {
            (frame.min_x, frame.min_z + off)
        };
        if !frame_cell(px, frame.min_y - 1, pz) || !frame_cell(px, frame.max_y + 1, pz) {
            return None;
        }
    }
    for py in frame.min_y..=frame.max_y {
        let (before_x, before_z) = if axis_x {
            (frame.min_x - 1, frame.min_z)
        } else {
            (frame.min_x, frame.min_z - 1)
        };
        let (after_x, after_z) = if axis_x {
            (frame.max_x + 1, frame.min_z)
        } else {
            (frame.min_x, frame.max_z + 1)
        };
        if !frame_cell(before_x, py, before_z) || !frame_cell(after_x, py, after_z) {
            return None;
        }
    }
    Some(frame)
}

/// [`portal_frame_at`] for the vanilla nether portal: a `nether_portal` interior framed
/// by obsidian, the shape every vanilla-sized hop scans for.
fn nether_portal_frame_at(dim: DimId, x: i32, y: i32, z: i32) -> Option<NetherPortalFrame> {
    portal_frame_at(
        dim,
        x,
        y,
        z,
        NETHER_PORTAL_BLOCK,
        NETHER_PORTAL_FRAME_BLOCK,
    )
}

/// Decode one overlay-local cell key back to its world position. `local_idx`
/// packs the global `MIN_Y` offset plus the low four bits of x/z, so the
/// arithmetic chunk coordinate reassembles negative positions exactly.
fn overlay_cell_pos(cx: i32, cz: i32, idx: u32) -> Option<(i32, i32, i32)> {
    if idx == u32::MAX {
        return None;
    }
    Some((
        cx * 16 + (idx & 15) as i32,
        (idx >> 8) as i32 + MIN_Y,
        cz * 16 + ((idx >> 4) & 15) as i32,
    ))
}

/// Find the closest complete portal already present in the destination
/// dimension. Portal blocks are never natural terrain, so every valid one is
/// an overlay/write-path cell; scanning only the chunks intersecting the
/// vanilla horizontal search square avoids evaluating generated terrain for
/// tens of thousands of columns on a dimension hop. The ordering is vanilla's
/// squared distance, then lowest Y; the remaining coordinates only make the
/// tie total and deterministic.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PortalSearchPolicy {
    horizontal_radius: i32,
    scale_xz: f64,
    landing_min_y_margin: i32,
    landing_max_y_margin: i32,
}

/// One portal routing rule: a player who stands in a portal of `portal_block` in `from`
/// arrives in `to`.
///
/// Vanilla's Overworld <-> Nether pair is two rows of this table, not a hardcoded
/// dimension ternary, so a mod or datapack connects *any* dimension pair by registering
/// a row: its own portal and frame blocks, its own horizontal coordinate ratio and its
/// own search radius. Registration is keyed on `from`, one link out of a dimension.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PortalLinkRule {
    /// The dimension the player enters the portal in.
    pub from: DimId,
    /// The dimension that portal leads to.
    pub to: DimId,
    /// Registry name of the block the player stands in to travel this link.
    pub portal_block: &'static str,
    /// Registry name of the block that frames the destination portal.
    pub frame_block: &'static str,
    /// Multiplier applied to the source block's X/Z when deriving the destination site:
    /// `source.coordinate_scale() / target.coordinate_scale()` for a scale-linked pair
    /// (1/8 into the Nether, 8 back out).
    pub coordinate_ratio: f64,
    /// Horizontal half-extent searched for an existing portal at the destination.
    pub search_radius: i32,
}

/// How many links a process may register. Bounded like the dimension registry: 255
/// dimension slots can never need more.
const MAX_PORTAL_LINKS: usize = 512;

/// The half-extent searched around a Nether site: a portal there is meant to be a short
/// walk from the scaled coordinate, and the Nether is dense.
const NETHER_PORTAL_SEARCH_RADIUS: i32 = 16;
/// The half-extent searched around an Overworld site — vanilla's 128 blocks.
const OVERWORLD_PORTAL_SEARCH_RADIUS: i32 = 128;

/// Registered portal links: the table a mod or datapack extends at runtime. The vanilla
/// rows live in [`default_portal_link`], so the registry holds only what data added.
static PORTAL_LINKS: OnceLock<RwLock<Vec<PortalLinkRule>>> = OnceLock::new();

/// Route a portal of `rule.from` to `rule.to`. Re-registering a `from` slot replaces its
/// previous link, so a datapack rescan cannot leave two rules competing for one source.
///
/// `false` when the rule is unusable — a non-finite or non-positive ratio, a
/// non-positive search radius, or a full table — and the previous link (or the vanilla
/// default) then still answers.
///
/// The consumer is the datapack/mod loader that replays a pack's declared links; until
/// it lands, the tests below are what drives this seam.
const _: fn(PortalLinkRule) -> bool = register_portal_link;
pub(crate) fn register_portal_link(rule: PortalLinkRule) -> bool {
    let usable =
        rule.coordinate_ratio.is_finite() && rule.coordinate_ratio > 0.0 && rule.search_radius > 0;
    if !usable {
        return false;
    }
    let mut links = portal_links().write().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = links.iter_mut().find(|link| link.from == rule.from) {
        *existing = rule;
        return true;
    }
    if links.len() >= MAX_PORTAL_LINKS {
        return false;
    }
    links.push(rule);
    true
}

/// The registered link table. It starts empty: the vanilla rows live in
/// [`default_portal_link`], so a read only has to look at what data added.
fn portal_links() -> &'static RwLock<Vec<PortalLinkRule>> {
    PORTAL_LINKS.get_or_init(|| RwLock::new(Vec::new()))
}

/// The link out of `from`: the registered one when a mod or datapack declared it, the
/// vanilla default otherwise.
fn portal_link(from: DimId) -> Option<PortalLinkRule> {
    let registered = portal_links()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|link| link.from == from)
        .copied();
    registered.or_else(|| default_portal_link(from))
}

/// The vanilla rows: the Overworld and the Nether are twins at an 8:1 horizontal ratio,
/// searched 16 blocks around a Nether site and 128 around an Overworld one. Every other
/// dimension — the End included — has no nether-portal twin, and each of them answers
/// `None` through this same table rather than through a dimension comparison.
fn default_portal_link(from: DimId) -> Option<PortalLinkRule> {
    let to = match from {
        DimId::Overworld => DimId::Nether,
        DimId::Nether => DimId::Overworld,
        _ => return None,
    };
    Some(PortalLinkRule {
        from,
        to,
        portal_block: NETHER_PORTAL_BLOCK,
        frame_block: NETHER_PORTAL_FRAME_BLOCK,
        coordinate_ratio: portal_coordinate_ratio(from.coordinate_scale(), to.coordinate_scale()),
        search_radius: default_portal_search_radius(to),
    })
}

/// The half-extent a hop *into* `target` searches without a registered link.
fn default_portal_search_radius(target: DimId) -> i32 {
    if target == DimId::Nether {
        NETHER_PORTAL_SEARCH_RADIUS
    } else {
        OVERWORLD_PORTAL_SEARCH_RADIUS
    }
}

/// Derive the shared portal search and landing policy from the source and
/// destination dimensions. A registered link owns the search radius and X/Z ratio;
/// an unlinked pair keeps the declared coordinate scales and the destination's default
/// radius, so inspecting a hypothetical hop still answers a usable policy.
fn portal_search_policy(source_dim: DimId, target_dim: DimId) -> PortalSearchPolicy {
    let (horizontal_radius, scale_xz) =
        match portal_link(source_dim).filter(|link| link.to == target_dim) {
            Some(link) => (link.search_radius, link.coordinate_ratio),
            None => (
                default_portal_search_radius(target_dim),
                portal_coordinate_ratio(
                    source_dim.coordinate_scale(),
                    target_dim.coordinate_scale(),
                ),
            ),
        };
    PortalSearchPolicy {
        horizontal_radius,
        scale_xz,
        landing_min_y_margin: 4,
        landing_max_y_margin: 8,
    }
}

/// Find the closest complete portal of `portal_block` framed by `frame_block` already
/// present in `dim`.
fn find_existing_portal(
    dim: DimId,
    nx: i32,
    ny: i32,
    nz: i32,
    policy: PortalSearchPolicy,
    portal_block: &str,
    frame_block: &str,
) -> Option<(NetherPortalFrame, (i32, i32, i32))> {
    let radius = policy.horizontal_radius;
    let (border_min_x, border_min_z, border_max_x, border_max_z) = world_border()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .bounds(border_now_ms());
    let min_x = nx.saturating_sub(radius).max(border_min_x.ceil() as i32);
    let max_x = nx.saturating_add(radius).min(border_max_x.floor() as i32);
    let min_z = nz.saturating_sub(radius).max(border_min_z.ceil() as i32);
    let max_z = nz.saturating_add(radius).min(border_max_z.floor() as i32);
    if min_x > max_x || min_z > max_z {
        return None;
    }
    let min_y = dim.min_y();
    let max_y = dim.min_y() + dim.height() - 1;
    let mut candidates = Vec::new();
    for cx in min_x.div_euclid(16)..=max_x.div_euclid(16) {
        for cz in min_z.div_euclid(16)..=max_z.div_euclid(16) {
            let key = (dim, cx, cz);
            {
                let guard = world().read(&key);
                let Some(cells) = guard.get(&key) else {
                    continue;
                };
                for (&idx, &st) in cells {
                    if portal_state_is_named(st, portal_block) {
                        candidates.push((cx, cz, idx));
                    }
                }
            }
        }
    }
    let mut best: Option<NetherPortalMatch> = None;
    for (cx, cz, idx) in candidates {
        let Some((x, y, z)) = overlay_cell_pos(cx, cz, idx) else {
            continue;
        };
        if x < min_x || x > max_x || z < min_z || z > max_z || y < min_y || y > max_y {
            continue;
        }
        let (dx, dy, dz) = (i128::from(x - nx), i128::from(y - ny), i128::from(z - nz));
        let dist = dx * dx + dy * dy + dz * dz;
        let rank = (dist, y, x, z);
        if best.as_ref().is_some_and(|(old, _, _)| *old <= rank) {
            continue;
        }
        // The shard guard is dropped before this recursive world read: holding
        // it while validating neighbouring cells can self-deadlock when a
        // writer is waiting on the same shard.
        let Some(frame) = portal_frame_at(dim, x, y, z, portal_block, frame_block) else {
            continue;
        };
        best = Some((rank, frame, (x, y, z)));
    }
    best.map(|(_, frame, pos)| (frame, pos))
}

/// `EntityType.PLAYER` dimensions. `Entity.getRelativePortalPosition` feeds
/// `PortalShape.getRelativePosition` the *entity's own* `EntityDimensions`, so
/// every portal number that depends on the traveller is a function of these two
/// values rather than a constant baked into the shape math.
const PLAYER_ENTITY_DIMENSIONS: (f64, f64) = (0.6, 1.8);
/// `EntityType.ITEM`: `sized(0.25f, 0.25f)`.
const ITEM_ENTITY_DIMENSIONS: (f64, f64) = (0.25, 0.25);
/// `EntityType.ARROW`: `sized(0.5f, 0.5f)`.
const ARROW_ENTITY_DIMENSIONS: (f64, f64) = (0.5, 0.5);
/// `EntityType.CHEST_MINECART`: `AbstractMinecart`'s `sized(0.98f, 0.7f)`.
const MINECART_ENTITY_DIMENSIONS: (f64, f64) = (0.98, 0.7);

/// Vanilla `PortalShape.getRelativePosition` for an entity of `dimensions`
/// (width, height): horizontal right/up are fractions of the frame size after
/// subtracting the entity's dimensions, while forward remains a signed offset
/// from the one-block-deep portal plane's centre. Keeping these three
/// quantities is what preserves the entry position inside frames of different
/// sizes.
fn portal_relative_position(
    frame: NetherPortalFrame,
    pos: (f64, f64, f64),
    dimensions: (f64, f64),
) -> (f64, f64, f64) {
    let (entity_width, entity_height) = dimensions;
    let (along_min, along_pos, forward_min, forward_pos) = if frame.axis_x {
        (frame.min_x as f64, pos.0, frame.min_z as f64, pos.2)
    } else {
        (frame.min_z as f64, pos.2, frame.min_x as f64, pos.0)
    };
    let width = f64::from(frame.width()) - entity_width;
    let right = if width > 0.0 {
        ((along_pos - (along_min + entity_width / 2.0)) / width).clamp(0.0, 1.0)
    } else {
        0.5
    };
    let height = f64::from(frame.height()) - entity_height;
    let up = if height > 0.0 {
        ((pos.1 - frame.min_y as f64) / height).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let forward = forward_pos - (forward_min + 0.5);
    (right, up, forward)
}

/// Apply a relative portal position to a destination frame, mirroring
/// `NetherPortalBlock.createDimensionTransition`. The returned position is
/// the entity centre horizontally and feet vertically.
fn portal_position_in_frame(
    frame: NetherPortalFrame,
    relative: (f64, f64, f64),
    dimensions: (f64, f64),
) -> (f64, f64, f64) {
    let (entity_width, entity_height) = dimensions;
    let width = f64::from(frame.width());
    let height = f64::from(frame.height());
    let right = entity_width / 2.0 + (width - entity_width).max(0.0) * relative.0;
    let up = (height - entity_height).max(0.0) * relative.1;
    // The portal plane is one block deep while the entity is at least 0.25
    // wide. Keep the preserved forward offset whenever it fits, but clamp the
    // centre into the collision-free part of that plane instead of embedding
    // the hitbox in the obsidian/frame side the entity entered from. The half
    // width is capped so an entity wider than the plane still yields a valid
    // clamp range instead of panicking on `min > max`.
    let half = (entity_width / 2.0).min(0.5);
    let forward = (0.5 + relative.2).clamp(half, 1.0 - half);
    if frame.axis_x {
        (
            frame.min_x as f64 + right,
            frame.min_y as f64 + up,
            frame.min_z as f64 + forward,
        )
    } else {
        (
            frame.min_x as f64 + forward,
            frame.min_y as f64 + up,
            frame.min_z as f64 + right,
        )
    }
}

/// `NetherPortalBlock.createDimensionTransition`'s motion term: when the exit
/// portal's axis is perpendicular to the entry portal's, vanilla rotates the
/// traveller 90 degrees and turns its delta movement with it — the bytecode is
/// `new Vec3(delta.z, delta.y, -delta.x)` next to `yRot + 90`.
fn portal_rotate_motion(motion: [f64; 3], perpendicular: bool) -> [f64; 3] {
    if perpendicular {
        [motion[2], motion[1], -motion[0]]
    } else {
        motion
    }
}

/// `PortalShape.SAFE_TRAVEL_MAX_ENTITY_XY` (`eqe.f`, `float 4.0f`): the widest or
/// tallest traveller `findCollisionFreePosition` will search for. The bytecode's
/// guard is a float `fcmpl 4.0f` that returns the candidate position untouched
/// before any box arithmetic runs, so an oversized entity is never moved.
const SAFE_TRAVEL_MAX_ENTITY_XY: f32 = 4.0;
/// `PortalShape.SAFE_TRAVEL_MAX_VERTICAL_DELTA` (`eqe.g`, `double 1.0`): the height
/// of the probe shape the free-position search hands to `Level.findFreePosition`.
/// It is the only vertical extent the search may look through, which is why a
/// landing can be nudged at most one block up or down.
const SAFE_TRAVEL_MAX_VERTICAL_DELTA: f64 = 1.0;
/// `findCollisionFreePosition`'s `inflate(1.0E-6)` on the probe shape: the probe is
/// grown by a hair so a position exactly on a block face still counts as touching.
const PORTAL_SEARCH_EPSILON: f64 = 1.0e-6;

/// One axis-aligned box as `[min, max]`, the form `BReg::collision_boxes` already
/// returns, so a block's collision shape and the probe are the same kind of value.
type PortalBox = ([f64; 3], [f64; 3]);

/// `AABB.ofSize(centre, dx, dy, dz)` (`ewx.a(Lexc;DDD;)`).
fn portal_box_of_size(centre: [f64; 3], dx: f64, dy: f64, dz: f64) -> PortalBox {
    (
        [
            centre[0] - dx / 2.0,
            centre[1] - dy / 2.0,
            centre[2] - dz / 2.0,
        ],
        [
            centre[0] + dx / 2.0,
            centre[1] + dy / 2.0,
            centre[2] + dz / 2.0,
        ],
    )
}

/// `AABB.expandTowards(dx, dy, dz)` (`ewx.b(DDD)`): grows only towards the sign of
/// each delta, so a positive delta moves the max face and leaves the min alone.
fn portal_box_expand_towards(b: PortalBox, d: [f64; 3]) -> PortalBox {
    (
        [
            b.0[0] + d[0].min(0.0),
            b.0[1] + d[1].min(0.0),
            b.0[2] + d[2].min(0.0),
        ],
        [
            b.1[0] + d[0].max(0.0),
            b.1[1] + d[1].max(0.0),
            b.1[2] + d[2].max(0.0),
        ],
    )
}

/// `AABB.inflate(dx, dy, dz)` (`ewx.c(DDD)`, and `inflate(D)` for `ewx.g`): grows
/// both faces of every axis.
fn portal_box_inflate(b: PortalBox, d: [f64; 3]) -> PortalBox {
    (
        [b.0[0] - d[0], b.0[1] - d[1], b.0[2] - d[2]],
        [b.1[0] + d[0], b.1[1] + d[1], b.1[2] + d[2]],
    )
}

/// `AABB.intersects(AABB)` (`ewx.c(Lewx;)`): strict overlap, so two boxes that only
/// share a face do not collide.
fn portal_box_overlaps(a: PortalBox, b: PortalBox) -> bool {
    a.0[0] < b.1[0]
        && a.1[0] > b.0[0]
        && a.0[1] < b.1[1]
        && a.1[1] > b.0[1]
        && a.0[2] < b.1[2]
        && a.1[2] > b.0[2]
}

/// `AABB` minus `cut` as the boxes that survive, which is what
/// `Shapes.join(probe, obstacles, BooleanOp.ONLY_FIRST)` (`exs.a(Lexv;Lexv;Lexg;`) does
/// to a shape union: the cut box removes its own volume from `a` and leaves the six
/// axis slabs around it. A slab thinner than the probe's own `1.0E-6` inflation is
/// dropped: vanilla builds its shapes on a voxel grid far coarser than that inflation,
/// so such a sliver collapses there and is not a position vanilla would answer with.
fn portal_box_subtract(a: PortalBox, cut: PortalBox) -> Vec<PortalBox> {
    if !portal_box_overlaps(a, cut) {
        return vec![a];
    }
    let clamp = |lo: f64, hi: f64, value: f64| value.max(lo).min(hi);
    let x0 = clamp(a.0[0], a.1[0], cut.0[0]);
    let x1 = clamp(a.0[0], a.1[0], cut.1[0]);
    let y0 = clamp(a.0[1], a.1[1], cut.0[1]);
    let y1 = clamp(a.0[1], a.1[1], cut.1[1]);
    let z0 = clamp(a.0[2], a.1[2], cut.0[2]);
    let z1 = clamp(a.0[2], a.1[2], cut.1[2]);
    let mut out = Vec::with_capacity(6);
    let mut keep = |min: [f64; 3], max: [f64; 3]| {
        let thick = (0..3).all(|axis| max[axis] - min[axis] > PORTAL_SEARCH_EPSILON);
        if thick {
            out.push((min, max));
        }
    };
    // Outside the cut on X: full height and depth.
    keep([a.0[0], a.0[1], a.0[2]], [x0, a.1[1], a.1[2]]);
    keep([x1, a.0[1], a.0[2]], [a.1[0], a.1[1], a.1[2]]);
    // Within the cut's X span: the slabs below and above it.
    keep([x0, a.0[1], a.0[2]], [x1, y0, a.1[2]]);
    keep([x0, y1, a.0[2]], [x1, a.1[1], a.1[2]]);
    // Within its X and Y span: the slabs in front of and behind it.
    keep([x0, y0, a.0[2]], [x1, y1, z0]);
    keep([x0, y0, z1], [x1, y1, a.1[2]]);
    out
}

/// `VoxelShape.closestPointTo(Vec3)` (`exv.a(Lexc;)`) for one box: the query clamped
/// into it, which is the nearest point of the box when the query is outside and the
/// query itself when it is inside. `max`/`min` rather than `clamp` so a non-finite query
/// propagates instead of panicking on a hot arrival path.
fn portal_box_closest_point(b: PortalBox, p: [f64; 3]) -> [f64; 3] {
    [
        p[0].max(b.0[0]).min(b.1[0]),
        p[1].max(b.0[1]).min(b.1[1]),
        p[2].max(b.0[2]).min(b.1[2]),
    ]
}

/// `CollisionGetter.getBlockCollisions(Entity, AABB)` (`dcg.e(bsr;Lewx;)`) in `dim`:
/// every block collision box that overlaps `sweep`, in world coordinates. A cell whose
/// chunk is not loaded contributes nothing, which is `findFreePosition`'s
/// `getChunkSource().hasChunkAt` filter (`dcg.b(Lexv;)`): an unloaded destination has
/// no collision data to answer with, and vanilla does not invent any.
fn portal_block_collision_boxes(dim: DimId, sweep: PortalBox) -> Vec<PortalBox> {
    let Some(reg) = block_registry::breg() else {
        return Vec::new();
    };
    // One cell of slack on every side: a collision shape (fence, wall, gate) may reach
    // past its own cell, so the visit window is the floor span grown by one — the same
    // window the step-collision reader uses.
    let lo = |axis: usize| sweep.0[axis].floor() as i32 - 1;
    let hi = |axis: usize| sweep.1[axis].floor() as i32 + 1;
    let top = dim.min_y() + dim.height() - 1;
    let mut out = Vec::new();
    for by in lo(1).max(dim.min_y())..=hi(1).min(top) {
        for bz in lo(2)..=hi(2) {
            for bx in lo(0)..=hi(0) {
                let Some(st) = portal_state_at(dim, (bx, by, bz)) else {
                    continue;
                };
                for (min, max) in reg.collision_boxes(st) {
                    let world: PortalBox = (
                        [bx as f64 + min[0], by as f64 + min[1], bz as f64 + min[2]],
                        [bx as f64 + max[0], by as f64 + max[1], bz as f64 + max[2]],
                    );
                    if portal_box_overlaps(sweep, world) {
                        out.push(world);
                    }
                }
            }
        }
    }
    out
}

/// `CollisionGetter.findFreePosition` (`dcg.a(bsr;Lexv;Lexc;DDD)`): the point of
/// `probe` closest to `target` once every colliding block shape is carved out of it.
/// Each block box is grown by half the search radius on its own axis first (the
/// `Optional.map(aabb -> aabb.inflate(x / 2, y / 2, z / 2))` in the bytecode), so the
/// free region is the set of positions where the whole hitbox fits rather than where
/// its centre point does. `None` is that method's `Optional.empty()`: nothing in the
/// search box is clear.
fn portal_find_free_position(
    dim: DimId,
    probe: PortalBox,
    target: [f64; 3],
    radius: [f64; 3],
) -> Option<[f64; 3]> {
    let sweep = portal_box_inflate(probe, radius);
    let mut free = vec![probe];
    for obstacle in portal_block_collision_boxes(dim, sweep) {
        let grown = portal_box_inflate(
            obstacle,
            [radius[0] / 2.0, radius[1] / 2.0, radius[2] / 2.0],
        );
        let mut remaining = Vec::with_capacity(free.len() + 6);
        for region in free {
            remaining.extend(portal_box_subtract(region, grown));
        }
        if remaining.is_empty() {
            return None;
        }
        free = remaining;
    }
    let mut best: Option<(f64, [f64; 3])> = None;
    for region in free {
        let at = portal_box_closest_point(region, target);
        let dx = at[0] - target[0];
        let dy = at[1] - target[1];
        let dz = at[2] - target[2];
        let distance = dx * dx + dy * dy + dz * dz;
        // `closestPointTo` keeps the first minimum; the union order is the block scan
        // order, so ties resolve the same way a re-run does.
        if best.is_none_or(|(old, _)| distance < old) {
            best = Some((distance, at));
        }
    }
    best.map(|(_, at)| at)
}

/// `PortalShape.findCollisionFreePosition` (`eqe.a(Lexc;Laqu;Lbsr;Lbsu;)`), the tail of
/// `NetherPortalBlock.getExitPortal`: the position a traveller would land on, moved to
/// the nearest spot its own hitbox fits. The probe is `AABB.ofSize(pos + height / 2,
/// width, 0, width)` grown one `SAFE_TRAVEL_MAX_VERTICAL_DELTA` upwards, inflated by
/// `1.0E-6` and searched `width` horizontally and `height` vertically
/// (`SAFE_TRAVEL_MAX_ENTITY_XY` caps both), and the answer is lowered by `height / 2`
/// again because the probe is centred on the hitbox while the caller gets its feet.
/// An entity wider or taller than the cap, or a search box with no clear point, keeps
/// the candidate position — the bytecode's early `return pos` and its
/// `Optional.orElse(pos)`.
fn portal_find_collision_free_position(
    dim: DimId,
    pos: (f64, f64, f64),
    dimensions: (f64, f64),
) -> (f64, f64, f64) {
    let (width, height) = dimensions;
    if !width.is_finite() || !height.is_finite() {
        return pos;
    }
    if width as f32 > SAFE_TRAVEL_MAX_ENTITY_XY || height as f32 > SAFE_TRAVEL_MAX_ENTITY_XY {
        return pos;
    }
    let half = height / 2.0;
    let centre = [pos.0, pos.1 + half, pos.2];
    let probe = portal_box_inflate(
        portal_box_expand_towards(
            portal_box_of_size(centre, width, 0.0, width),
            [0.0, SAFE_TRAVEL_MAX_VERTICAL_DELTA, 0.0],
        ),
        [PORTAL_SEARCH_EPSILON; 3],
    );
    match portal_find_free_position(dim, probe, centre, [width, height, width]) {
        Some(hit) => (hit[0], hit[1] - half, hit[2]),
        None => pos,
    }
}

/// `BaseFireBlock.onPlace` + `PortalShape.findEmptyPortalShape`: fire appearing
/// inside a complete obsidian frame ignites the portal — the whole interior
/// becomes nether_portal blocks whose `axis` matches the frame's horizontal
/// span. Frame rules (vanilla): the interior is a solid rectangle of
/// replaceable cells (air, fire, grass...) at least 2 wide and 3 tall and at
/// most 21 on a side; the bottom row, top row and both pillars are obsidian,
/// while `PortalShape` never reads the four corners. Portals cannot form in
/// the End, so the check is a no-op there. Called on every fire write —
/// flint & steel, `/setblock`, spread, fireball impact.
fn try_ignite_nether_portal(reg: &block_registry::BReg, dim: DimId, x: i32, y: i32, z: i32) -> bool {
    if dim == DimId::End {
        return false;
    }
    let obsidian = name_to_state("obsidian").unwrap_or(u32::MAX);
    if obsidian == u32::MAX {
        return false;
    }
    let empty = |st: u32| {
        reg.is_replaceable(st)
            || is_nether_portal_state(st)
            || matches!(reg.name_of(st), "minecraft:fire" | "minecraft:soul_fire")
    };
    // axis 0: the frame spans X (portal[axis=x]); axis 1: it spans Z.
    for axis in 0..2 {
        let (ax, az) = if axis == 0 { (1, 0) } else { (0, 1) };
        // Walk out from the fire cell along the frame axis until a non-empty
        // cell stops the scan; that cell is a frame wall and must be obsidian.
        let mut lo = -1i32;
        while empty(block_at_dim(dim, x + ax * lo, y, z + az * lo)) {
            lo -= 1;
            if lo < -22 {
                break;
            }
        }
        let mut hi = 1i32;
        while empty(block_at_dim(dim, x + ax * hi, y, z + az * hi)) {
            hi += 1;
            if hi > 22 {
                break;
            }
        }
        if hi - lo - 1 < 2 || hi - lo - 1 > 21 {
            continue;
        }
        // Same scan vertically: interior must be at least 3 tall, capped at 21.
        let mut ylo = y - 1;
        while empty(block_at_dim(dim, x, ylo, z)) {
            ylo -= 1;
            if ylo < y - 22 {
                break;
            }
        }
        let mut yhi = y + 1;
        while empty(block_at_dim(dim, x, yhi, z)) {
            yhi += 1;
            if yhi > y + 22 {
                break;
            }
        }
        if yhi - ylo - 1 < 3 || yhi - ylo - 1 > 21 {
            continue;
        }
        // Verify the complete rectangle: every interior cell empty, every
        // non-corner border cell obsidian. `PortalShape` reads the bottom row,
        // the top row and the two pillars only — the four frame corners are
        // never tested, so a frame with any corner missing (or filled with a
        // non-obsidian block) still ignites.
        let mut ok = true;
        'rect: for off in lo..=hi {
            for yy in ylo..=yhi {
                let st = block_at_dim(dim, x + ax * off, yy, z + az * off);
                let interior = off > lo && off < hi && yy > ylo && yy < yhi;
                if (off == lo || off == hi) && (yy == ylo || yy == yhi) {
                    continue;
                }
                if interior {
                    if !empty(st) {
                        ok = false;
                        break 'rect;
                    }
                } else if st != obsidian {
                    ok = false;
                    break 'rect;
                }
            }
        }
        if !ok {
            continue;
        }
        let portal = nether_portal_state_for(axis == 0);
        for off in lo + 1..hi {
            for yy in ylo + 1..yhi {
                let (bx, bz) = (x + ax * off, z + az * off);
                set_block_dim(dim, bx, yy, bz, portal);
                note_block_update_dim(dim, bx, yy, bz, portal);
            }
        }
        return true;
    }
    // Opt-in custom shapes (`MEGU_CUSTOM_PORTAL_SHAPES=1`, default off for
    // strict Vanilla rectangle parity): when the rectangle check failed, the
    // predicate-driven detector admits arches, circles, hearts and
    // crying-obsidian frames and ignites their interior cells.
    let cfg = megu_server_files::custom_portal::CustomPortalConfig {
        enabled: std::env::var("MEGU_CUSTOM_PORTAL_SHAPES")
            .map(|v| matches!(v.trim(), "1" | "true" | "yes" | "on"))
            .unwrap_or(false),
        ..Default::default()
    };
    if !cfg.enabled {
        return false;
    }
    let Some(shape) = megu_server_files::custom_portal::detect_any_custom_portal(
        [x, y, z],
        &cfg,
        |cx, cy, cz| empty(block_at_dim(dim, cx, cy, cz)),
        |cx, cy, cz| {
            let st = block_at_dim(dim, cx, cy, cz);
            st == obsidian
                || (cfg.allow_crying_obsidian
                    && reg.name_of(st) == "minecraft:crying_obsidian")
        },
    ) else {
        return false;
    };
    let portal = nether_portal_state_for(
        !matches!(
            shape.plane,
            megu_server_files::custom_portal::PortalPlane::VerticalZ
        ),
    );
    for [bx, by, bz] in &shape.interior {
        set_block_dim(dim, *bx, *by, *bz, portal);
        note_block_update_dim(dim, *bx, *by, *bz, portal);
    }
    true
}

/// The tallest Y a portal interior's floor may occupy in `dim`.
///
/// `PortalForcer.createPortal` bounds every candidate with
/// `min(level.getMaxBuildHeight(), level.getMinBuildHeight() + level.getHeight()) - 1`
/// and drops any frame whose top passes it (`floor + 4 > ceiling`). The
/// `dimension_type.logical_height` fences that same window — `min_y + height` versus
/// `min_y + logical_height` — which is what keeps a portal off the Nether's bedrock
/// roof: 0 + 128 - 1 = 127 there, with 255 the `height` window would have allowed.
/// A 2x3 interior's top frame row sits at `floor + 3`, so the floor ceiling is
/// `ceiling - 4`: 123 in the Nether.
fn portal_floor_ceiling(dim: DimId) -> i32 {
    let min_y = crate::worldgen::min_y_dim(dim);
    let top = (min_y + crate::worldgen::height_dim(dim))
        .min(min_y + crate::worldgen::dim_logical_height(dim));
    top - 1 - 4
}

fn find_safe_portal_site(
    dim: DimId,
    bx: i32,
    by: i32,
    bz: i32,
    policy: PortalSearchPolicy,
) -> Option<(i32, i32, i32)> {
    let radius = policy.horizontal_radius;
    let min_y = crate::worldgen::min_y_dim(dim) + 1;
    let max_y = portal_floor_ceiling(dim);
    let obsidian = name_to_state("obsidian").unwrap_or(2354);
    let y0 = by.clamp(min_y, max_y);
    let is_solid_floor = |st: u32| {
        crate::block_registry::breg().map_or(st != 0, |reg| reg.is_solid(st) && !reg.is_liquid(st))
    };
    let is_replaceable_interior = |st: u32| {
        crate::block_registry::breg()
            .map_or(st == 0, |reg| reg.is_replaceable(st) && !reg.is_liquid(st))
    };
    for ring in 0i32..=radius {
        for dz in -ring..=ring {
            for dx in -ring..=ring {
                if dx.abs().max(dz.abs()) != ring {
                    continue;
                }
                let (x, z) = (bx + dx, bz + dz);
                for dy in 0..=16 {
                    for y in [y0 - dy, y0 + dy] {
                        if y < min_y || y > max_y {
                            continue;
                        }
                        let floor_ok =
                            (-1..=2).all(|ox| is_solid_floor(block_at_dim(dim, x + ox, y - 1, z)));
                        let clear = (0..=1).all(|ox| {
                            (0..=2)
                                .all(|oy| is_replaceable_interior(block_at_dim(dim, x + ox, y + oy, z)))
                        });
                        let frame_clear = [-1, 2].into_iter().all(|ox| {
                            (0..=2).all(|oy| {
                                let state = block_at_dim(dim, x + ox, y + oy, z);
                                is_replaceable_interior(state) || state == obsidian
                            })
                        });
                        if floor_ok && clear && frame_clear {
                            return Some((x, y, z));
                        }
                    }
                }
            }
        }
    }
    None
}

