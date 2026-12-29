// SPDX-License-Identifier: LGPL-3.0-or-later
use super::*;
use megu_core::crypto::sha1;

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

/// FIPS-197 Appendix B vector for the block cipher, plus a CFB8 round-trip
/// across a message longer than one feedback register.
#[test]
fn aes128_fips197_vector_and_cfb8_stream_roundtrip() {
    let key: [u8; 16] = unhex("000102030405060708090a0b0c0d0e0f")
        .try_into()
        .unwrap();
    let block: [u8; 16] = unhex("00112233445566778899aabbccddeeff")
        .try_into()
        .unwrap();
    assert_eq!(
        hex(&megu_core::crypto::aes128_encrypt_block(&key, &block)),
        "69c4e0d86a7b0430d8cdb78070b4c55a"
    );

    // CFB8: Minecraft's key == IV == shared secret; stream across 200 bytes.
    let secret: [u8; 16] = unhex("8e8e9d1a5df24b7a9b3b8e31f0a4c2d5")
        .try_into()
        .unwrap();
    let mut enc = Aes128Cfb8::new(&secret, &secret);
    let mut dec = Aes128Cfb8::new(&secret, &secret);
    let mut msg: Vec<u8> = (0..200u32)
        .map(|i| (i.wrapping_mul(31).wrapping_add(7)) as u8)
        .collect();
    let plain = msg.clone();
    // Split the encrypt stream at an odd boundary to prove byte-at-a-time
    // feedback keeps state exactly.
    enc.encrypt(&mut msg[..37]);
    enc.encrypt(&mut msg[37..]);
    assert_ne!(msg, plain);
    dec.decrypt(&mut msg);
    assert_eq!(msg, plain);

    // Encryptor state and decryptor state are independent halves of a pair.
    let mut a = Aes128Cfb8::new(&secret, &secret);
    let mut b = Aes128Cfb8::new(&secret, &secret);
    let mut ping = *b"hello cipher";
    a.encrypt(&mut ping);
    b.decrypt(&mut ping);
    assert_eq!(&ping, b"hello cipher");
}

/// wiki.vg / vanilla `BigInteger(digest).toString(16)` vectors, including the
/// negative two's-complement case.
#[test]
fn minecraft_sha1_server_hash_matches_official_positive_and_negative_vectors() {
    assert_eq!(
        mc_server_hash("Notch", &[], &[]),
        "4ed1f46bbe04bc756bcb17c0c7ce3e4632f06a48"
    );
    assert_eq!(
        mc_server_hash("jeb_", &[], &[]),
        "-7c9d5b0044c130109a5d7b5fb5c317c02b4e28c1"
    );
    assert_eq!(
        mc_server_hash("simon", &[], &[]),
        "88e16a1019277b15d58faf0541e11910eb756f6"
    );
    // The real login hash concatenates id || secret || key DER.
    assert_eq!(
        mc_server_hash("", &[0x01, 0x02], &[0xaa, 0xbb]),
        megu_core::crypto::sha1_signed_hex(&sha1(&[0x01, 0x02, 0xaa, 0xbb]))
    );
}

/// Velocity `velocity:player_info` verification: valid HMAC-SHA256 payload
/// decodes, a flipped byte or wrong secret rejects.
#[test]
fn velocity_modern_forwarding_hmac_sha256_verifies_valid_and_rejects_tampered() {
    // RFC 4231 HMAC-SHA256 cases pin the MAC itself before any packet logic.
    assert_eq!(
        hmac_sha256(&[0x0b; 20], b"Hi There"),
        unhex("b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7")[..]
    );
    assert_eq!(
        hmac_sha256(b"Jefe", b"what do ya want for nothing?"),
        unhex("5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843")[..]
    );

    let secret = b"forwarding-secret!";
    let uuid: [u8; 16] = unhex("00112233445566778899aabbccddeeff")
        .try_into()
        .unwrap();
    let mut body = Vec::new();
    write_varint(&mut body, 4); // forwarding version
    write_str(&mut body, "203.0.113.7");
    body.extend_from_slice(&uuid);
    write_str(&mut body, "Steve");
    write_varint(&mut body, 1); // one property
    write_str(&mut body, "textures");
    write_str(&mut body, "aGVsbG8=");
    body.push(1);
    write_str(&mut body, "c2ln");
    let mut payload = hmac_sha256(secret, &body).to_vec();
    payload.extend_from_slice(&body);

    let player = verify_velocity_forwarding(secret, &payload).unwrap();
    assert_eq!(player.version, 4);
    assert_eq!(player.forwarded_ip, "203.0.113.7");
    assert_eq!(player.uuid, uuid);
    assert_eq!(player.username, "Steve");
    assert_eq!(
        player.properties,
        vec![ForwardedProperty {
            name: "textures".into(),
            value: "aGVsbG8=".into(),
            signature: Some("c2ln".into()),
        }]
    );

    // Any tamper - one flipped byte anywhere in the body - must reject.
    for pos in [0, 32, 40, payload.len() - 1] {
        let mut bad = payload.clone();
        bad[pos] ^= 0x80;
        assert!(
            verify_velocity_forwarding(secret, &bad).is_err(),
            "tamper at {pos} accepted"
        );
    }
    assert!(verify_velocity_forwarding(b"wrong-secret", &payload).is_err());
    assert!(verify_velocity_forwarding(secret, &payload[..40]).is_err());
    assert!(verify_velocity_forwarding(&[], &payload).is_err());

    // An out-of-range version with a *valid* tag rejects after the MAC passes.
    let mut v5 = Vec::new();
    write_varint(&mut v5, 5);
    let mut tagged = hmac_sha256(secret, &v5).to_vec();
    tagged.extend_from_slice(&v5);
    assert!(verify_velocity_forwarding(secret, &tagged).is_err());
}

/// Round-trip the login encryption codecs, and prove a panicking handler is
/// a counted, cleaned-up disconnect rather than a crash.
#[test]
fn connection_crash_isolation_catches_panic_and_runs_cleanup() {
    // `ISOLATED_CONNECTION_DISCONNECTS` is asserted as `before + 1` below
    // and by `w4_isolated_connection_*` — concurrent runs break both.
    let req = encode_encryption_request("", &[0x30; 5], &[9, 8, 7, 6], true);
    assert_eq!(
        decode_encryption_request(&req),
        Some(("".to_string(), vec![0x30; 5], vec![9, 8, 7, 6], true))
    );
    let resp = encode_encryption_response(&[1; 128], &[2; 128]);
    assert_eq!(
        decode_encryption_response(&resp),
        Some((vec![1; 128], vec![2; 128]))
    );
    assert!(decode_encryption_response(&resp[..resp.len() - 1]).is_none());

    let before = ISOLATED_CONNECTION_DISCONNECTS.load(Ordering::SeqCst);
    let cleaned = AtomicU64::new(0);
    let out: Option<u8> = run_isolated_connection(
        "203.0.113.9",
        || -> u8 { panic!("synthetic handler bug") },
        || {
            cleaned.fetch_add(1, Ordering::SeqCst);
        },
    );
    assert_eq!(out, None);
    assert_eq!(cleaned.load(Ordering::SeqCst), 1);
    assert_eq!(
        ISOLATED_CONNECTION_DISCONNECTS.load(Ordering::SeqCst),
        before + 1
    );

    // A handler that returns normally runs no cleanup and yields its value.
    let ok = run_isolated_connection("fine", || 7u8, || panic!("cleanup on success"));
    assert_eq!(ok, Some(7));
}

/// `hasJoined` parsing through the injected transport: profile fields,
/// 204 rejection, IP pin in the URL, malformed bodies.
#[test]
fn mojang_has_joined_transport_parses_profile_and_rejects() {
    let body = r#"{"id":"00112233445566778899aabbccddeeff","name":"Notch","properties":[{"name":"textures","value":"AA==","signature":"BB=="}]}"#;
    let seen_url = std::cell::RefCell::new(String::new());
    let profile = verify_mojang_has_joined_transport(
        "Notch",
        "-7c9d5b0044c130109a5d7b5fb5c317c02b4e28c1",
        Some("203.0.113.7"),
        &|url| {
            *seen_url.borrow_mut() = url.to_string();
            Ok(Some(body.to_string()))
        },
    )
    .unwrap();
    assert_eq!(
        profile.uuid,
        unhex("00112233445566778899aabbccddeeff")[..]
    );
    assert_eq!(profile.name, "Notch");
    assert_eq!(profile.properties.len(), 1);
    assert_eq!(profile.properties[0].signature.as_deref(), Some("BB=="));
    let seen_url = seen_url.into_inner();
    assert!(seen_url.contains("username=Notch"));
    assert!(seen_url.contains("serverId=-7c9d5b0044c130109a5d7b5fb5c317c02b4e28c1"));
    assert!(seen_url.contains("ip=203.0.113.7"));

    // 204 -> not joined.
    assert!(verify_mojang_has_joined_transport("Steve", "h", None, &|_| Ok(None)).is_err());
    // Transport error propagates.
    assert!(
        verify_mojang_has_joined_transport("Steve", "h", None, &|_| Err("offline".into()))
            .is_err()
    );
    // Malformed JSON / bad id both reject.
    for bad in [
        "not json",
        r#"{"id":"zz","name":"Steve"}"#,
        r#"{"id":"00112233445566778899aabbccddeeff"}"#,
    ] {
        let text = bad.to_string();
        assert!(
            verify_mojang_has_joined_transport("Steve", "h", None, &|_| Ok(Some(text.clone())))
                .is_err(),
            "accepted {bad}"
        );
    }
}

// ---------- OPS-2: delta WAL + tick-fault quarantine ----------

fn ops2_temp_dir(tag: &str) -> std::path::PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "megu-ops2-{tag}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn ops2_block(x: i32, y: i32, z: i32, state: u32) -> DeltaWalRecord {
    DeltaWalRecord::BlockSet {
        dim: DimId::Overworld,
        x,
        y,
        z,
        state,
    }
}

/// Append -> checkpoint -> post-checkpoint writes: recovery replays only
/// what the last marker did not already cover, and every record round-trips
/// byte-exact.
#[test]
fn ops2_dwal_recovers_only_post_checkpoint_records_and_roundtrips_fields() {
    // Touches process-global server state; serialized on the world guard.


    let dir = ops2_temp_dir("wal-replay");
    let path = dir.join("delta.wal");
    let block = ops2_block(12, -4, 700, 0x00ab_cdef);
    let snap = DeltaWalRecord::PlayerSnapshot {
        uuid: [0x5a; 16],
        dim: DimId::Nether,
        pos: [1.5, 64.25, -2.5],
        hp: 18.5,
        food: 17,
        xp: 123_456,
    };
    let slot = DeltaWalRecord::ContainerSlot {
        dim: DimId::End,
        x: -9,
        y: 70,
        z: 33,
        slot: 12,
        item_id: 881,
        count: 13,
    };
    {
        let mut wal = DeltaWalJournal::open(&path).unwrap();
        assert_eq!(wal.next_seq(), 1);
        assert_eq!(wal.append_and_flush(&block).unwrap(), 1);
        assert_eq!(wal.append_and_flush(&snap).unwrap(), 2);
        wal.append_checkpoint(41).unwrap();
        wal.append_and_flush(&slot).unwrap();
    }
    let report = recover_after_checkpoint(&path).unwrap();
    assert_eq!(report.checkpoint_seq, Some(41));
    assert_eq!(report.last_committed_seq, 4);
    assert_eq!(report.records, vec![slot.clone()]);
    assert_eq!(report.truncated_tail_bytes, 0);

    // A WAL with no marker replays every intact frame.
    let plain = dir.join("plain.wal");
    {
        let mut wal = DeltaWalJournal::open(&plain).unwrap();
        wal.append_and_flush(&block).unwrap();
        wal.append_and_flush(&snap).unwrap();
    }
    let report = recover_after_checkpoint(&plain).unwrap();
    assert_eq!(report.checkpoint_seq, None);
    assert_eq!(report.records, vec![block, snap]);

    // A missing WAL recovers as nothing to do.
    let report = recover_after_checkpoint(&dir.join("absent.wal")).unwrap();
    assert!(report.records.is_empty() && report.checkpoint_seq.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A crash-torn trailing frame is reported and skipped while every prior
/// CRC-verified frame stays intact; corrupt magic, CRC or length mid-stream
/// fails closed.
#[test]
fn ops2_dwal_tolerates_torn_tail_and_fails_closed_on_corruption() {
    // Touches process-global server state; serialized on the world guard.


    let dir = ops2_temp_dir("wal-torn");
    let path = dir.join("delta.wal");
    let r1 = ops2_block(1, 2, 3, 0xbeef);
    let r2 = ops2_block(4, 5, 6, 0xfeed);
    {
        let mut wal = DeltaWalJournal::open(&path).unwrap();
        wal.append_checkpoint(3).unwrap();
        wal.append_and_flush(&r1).unwrap();
        wal.append_and_flush(&r2).unwrap();
    }
    let intact_len = std::fs::metadata(&path).unwrap().len();

    // Simulate a crash mid-append: half a frame header at EOF.
    let torn = b"DWAL\x00\x00\x00";
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(torn)
        .unwrap();
    let report = recover_after_checkpoint(&path).unwrap();
    assert_eq!(report.truncated_tail_bytes, torn.len());
    assert_eq!(report.records, vec![r1.clone(), r2.clone()]);

    // Reopen truncates the torn tail so appends never sit behind garbage.
    {
        let mut wal = DeltaWalJournal::open(&path).unwrap();
        wal.append_checkpoint(4).unwrap();
    }
    assert_eq!(
        std::fs::metadata(&path).unwrap().len(),
        intact_len + (DWAL_FRAME_MIN + 9) as u64 // tag(1) + u64 checkpoint_seq(8)
    );

    // A torn tail can also stop mid-payload: full header, partial record.
    let mut partial = Vec::new();
    partial.extend_from_slice(&DWAL_MAGIC);
    partial.extend_from_slice(&99u64.to_be_bytes());
    partial.extend_from_slice(&60u32.to_be_bytes()); // claims 60 payload bytes
    partial.extend_from_slice(&[7u8; 12]); // only 12 arrived
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(&partial)
        .unwrap();
    let report = recover_after_checkpoint(&path).unwrap();
    assert_eq!(report.truncated_tail_bytes, partial.len());
    assert_eq!(report.checkpoint_seq, Some(4));
    assert!(report.records.is_empty());

    // Mid-stream corruption fails closed: flip one bit inside frame #1's
    // payload. The torn tail behind it is not what makes this an error.
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[DWAL_HEADER_LEN + 5] ^= 0x40;
    std::fs::write(&path, &bytes).unwrap();
    let wal_err = recover_after_checkpoint(&path).unwrap_err();
    assert!(wal_err.contains("crc"), "{wal_err}");

    // Bad magic mid-stream fails closed too. Restore the payload bit, then
    // corrupt the first byte of frame #2's magic (frame #1 is a checkpoint
    // marker: tag(1) + u64(8) payload -> 16 + 9 + 4 = 29 bytes long).
    bytes[DWAL_HEADER_LEN + 5] ^= 0x40;
    bytes[DWAL_FRAME_MIN + 9] = b'X';
    std::fs::write(&path, &bytes).unwrap();
    let err = recover_after_checkpoint(&path).unwrap_err();
    assert!(err.contains("magic"), "{err}");

    // A forged length over the record cap fails closed even at EOF.
    let mut forged = Vec::new();
    forged.extend_from_slice(&DWAL_MAGIC);
    forged.extend_from_slice(&1u64.to_be_bytes());
    forged.extend_from_slice(&((MAX_WAL_RECORD_BYTES as u32) + 1).to_be_bytes());
    forged.extend_from_slice(&[0u8; 8]);
    std::fs::write(&path, &forged).unwrap();
    assert!(recover_after_checkpoint(&path).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

/// After a successful full save, the WAL shrinks to the fresh anchor marker
/// atomically; sequence numbers keep climbing across the rotation.
#[test]
fn ops2_dwal_compact_after_checkpoint_truncates_and_keeps_monotonic_seq() {
    // Touches process-global server state; serialized on the world guard.


    let dir = ops2_temp_dir("wal-compact");
    let path = dir.join("delta.wal");
    let rec = ops2_block(1, 2, 3, 5);
    let mut wal = DeltaWalJournal::open(&path).unwrap();
    wal.append_and_flush(&rec).unwrap(); // seq 1
    wal.append_checkpoint(10).unwrap(); // seq 2
    wal.append_and_flush(&rec).unwrap(); // seq 3
    wal.compact_after_checkpoint(10).unwrap(); // anchor = seq 4
    let report = recover_after_checkpoint(&path).unwrap();
    assert_eq!(report.checkpoint_seq, Some(10));
    assert!(report.records.is_empty());
    assert_eq!(report.last_committed_seq, 4);

    // Sequence stays monotonic across the rotation; the post-compaction
    // write is the only thing recovery replays.
    assert_eq!(wal.append_and_flush(&rec).unwrap(), 5);
    drop(wal);
    let report = recover_after_checkpoint(&path).unwrap();
    assert_eq!(report.records, vec![rec]);
    // No compact temp file is left behind.
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Operator-controlled WAL and quarantine paths refuse `..`, NUL and
/// control characters before any file is touched.
#[test]
fn ops2_wal_and_quarantine_paths_reject_traversal_and_control_chars() {
    // Touches process-global server state; serialized on the world guard.


    let dir = ops2_temp_dir("wal-paths");
    assert!(DeltaWalJournal::open(dir.join("..").join("escape.wal")).is_err());
    assert!(DeltaWalJournal::open(dir.join("bad\nname.wal")).is_err());
    assert!(DeltaWalJournal::open(dir.join("nul\u{0}byte.wal")).is_err());
    assert!(recover_after_checkpoint(&dir.join("..").join("x.wal")).is_err());
    assert!(recover_after_checkpoint(&dir.join("tab\tname.wal")).is_err());
    assert!(DeltaWalJournal::open(dir.join("fine.wal")).is_ok());
    let q = TickFaultQuarantine::default();
    assert!(q.persist(&dir.join("..").join("q.txt")).is_err());
    assert!(TickFaultQuarantine::load_persisted(&dir.join("n\u{0}l.txt"), 1).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A panicking block-entity tick is caught without crashing the caller,
/// frozen on first fault with a coordinate diagnostic, and skipped
/// thereafter. Entity and chunk targets freeze independently.
#[test]
fn ops2_quarantine_freezes_panicking_target_and_skips_it() {
    let q = TickFaultQuarantine::default();
    let be = QuarantineTarget::BlockEntity {
        dim: DimId::Overworld,
        x: 12,
        y: 64,
        z: -5,
        kind: "minecraft:chest".into(),
    };
    let ran = AtomicU64::new(0);
    let outcome = run_quarantined_tick(&q, be.clone(), || {
        ran.fetch_add(1, Ordering::SeqCst);
        panic!("tick exploded\nwith \u{1}junk");
    });
    assert_eq!(outcome, TickFaultOutcome::Faulted { quarantined: true });
    assert!(q.is_quarantined(&be));
    let diag = q.diagnostic(&be).unwrap();
    assert!(diag.contains("minecraft:chest"), "{diag}");
    assert!(diag.contains("(12,64,-5)"), "{diag}");
    // The recorded line carries no control bytes or raw stack spam.
    assert!(!diag.chars().any(|c| c.is_control()), "{diag}");

    // Next tick for the same target: skipped, the closure never runs.
    let outcome = run_quarantined_tick(&q, be.clone(), || {
        ran.fetch_add(1, Ordering::SeqCst);
    });
    assert_eq!(outcome, TickFaultOutcome::SkippedQuarantined);
    assert_eq!(ran.load(Ordering::SeqCst), 1);

    // Entity + chunk targets quarantine independently.
    let ent = QuarantineTarget::Entity {
        dim: DimId::Nether,
        eid: 77,
        kind: "minecraft:zombie".into(),
    };
    let outcome = run_quarantined_tick(&q, ent.clone(), || panic!("mob boom"));
    assert_eq!(outcome, TickFaultOutcome::Faulted { quarantined: true });
    assert!(q.is_quarantined(&ent));
    let chunk = QuarantineTarget::Chunk {
        dim: DimId::End,
        cx: -3,
        cz: 8,
    };
    assert!(!q.is_quarantined(&chunk));
    assert_eq!(
        run_quarantined_tick(&q, chunk, || {}),
        TickFaultOutcome::Ticked
    );
    assert_eq!(
        q.quarantined()
            .iter()
            .filter(|t| **t != ent)
            .collect::<Vec<_>>(),
        vec![&be]
    );
}

/// `unfreeze` refuses operator levels below 4 and only level 4 releases;
/// a higher fault threshold needs that many consecutive faults to freeze,
/// and one clean tick resets the run.
#[test]
fn ops2_quarantine_unfreeze_requires_op_level_4_and_threshold_resets() {
    let q = TickFaultQuarantine::new(3);
    let chunk = QuarantineTarget::Chunk {
        dim: DimId::Overworld,
        cx: 0,
        cz: 0,
    };
    let boom = || panic!("chunk tick died");
    assert_eq!(
        run_quarantined_tick(&q, chunk.clone(), boom),
        TickFaultOutcome::Faulted { quarantined: false }
    );
    assert_eq!(
        run_quarantined_tick(&q, chunk.clone(), boom),
        TickFaultOutcome::Faulted { quarantined: false }
    );
    assert!(!q.is_quarantined(&chunk));
    // A clean tick resets the consecutive-fault counter.
    assert_eq!(
        run_quarantined_tick(&q, chunk.clone(), || {}),
        TickFaultOutcome::Ticked
    );
    assert_eq!(
        run_quarantined_tick(&q, chunk.clone(), boom),
        TickFaultOutcome::Faulted { quarantined: false }
    );
    assert_eq!(
        run_quarantined_tick(&q, chunk.clone(), boom),
        TickFaultOutcome::Faulted { quarantined: false }
    );
    assert_eq!(
        run_quarantined_tick(&q, chunk.clone(), boom),
        TickFaultOutcome::Faulted { quarantined: true }
    );
    assert!(q.is_quarantined(&chunk));

    // Only op level 4 may release a frozen crash source.
    for level in [0u8, 1, 2, 3] {
        assert!(q.unfreeze(&chunk, level).is_err(), "level {level}");
        assert!(q.is_quarantined(&chunk), "level {level} released it");
    }
    assert_eq!(q.unfreeze(&chunk, 4), Ok(true));
    assert!(!q.is_quarantined(&chunk));
    assert_eq!(q.unfreeze(&chunk, 4), Ok(false));
    let other = QuarantineTarget::Chunk {
        dim: DimId::Overworld,
        cx: 9,
        cz: 9,
    };
    assert_eq!(q.unfreeze(&other, 4), Ok(false));
    // After release the target ticks again.
    assert_eq!(
        run_quarantined_tick(&q, chunk, || {}),
        TickFaultOutcome::Ticked
    );
}

/// The frozen set round-trips through the persisted evidence file so a
/// crash-looping target stays frozen across a restart.
#[test]
fn ops2_quarantine_persist_roundtrip_keeps_targets_frozen() {
    // Touches process-global server state; serialized on the world guard.


    let dir = ops2_temp_dir("quar-persist");
    let path = dir.join("quarantine.txt");
    let q = TickFaultQuarantine::default();
    let be = QuarantineTarget::BlockEntity {
        dim: DimId::Overworld,
        x: 1,
        y: 2,
        z: 3,
        kind: "minecraft:hopper".into(),
    };
    let ent = QuarantineTarget::Entity {
        dim: DimId::Nether,
        eid: 42,
        kind: "minecraft:piglin".into(),
    };
    run_quarantined_tick(&q, be.clone(), || panic!("be died"));
    run_quarantined_tick(&q, ent.clone(), || panic!("ent died"));
    q.persist(&path).unwrap();
    let loaded = TickFaultQuarantine::load_persisted(&path, 1).unwrap();
    assert!(loaded.is_quarantined(&be));
    assert!(loaded.is_quarantined(&ent));
    let diag = loaded.diagnostic(&be).unwrap();
    assert!(diag.contains("minecraft:hopper"), "{diag}");
    assert!(!diag.contains('\n'), "{diag}");
    // A missing file loads as an empty quarantine.
    let fresh = TickFaultQuarantine::load_persisted(&dir.join("absent.txt"), 1).unwrap();
    assert!(!fresh.is_quarantined(&be));
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- per-chunk lag hotspot quarantine ----

/// One cost sample per tick for `ticks` consecutive ticks.
fn hotspot_ticks(
    q: &ChunkHotspotQuarantine,
    chunk: DimChunkKey,
    kind: ChunkCostKind,
    cost_us: u64,
    first_tick: u64,
    ticks: u64,
) {
    let (dim, cx, cz) = chunk;
    for tick in first_tick..first_tick + ticks {
        q.record_chunk_cost_us(dim, cx, cz, kind, cost_us, tick);
    }
}

/// A sustained 20 ms mod machine quarantines its own chunk — and only its
/// own chunk — dropping to one tick in eight while the healthy neighbor
/// keeps every tick.
#[test]
fn hotspot_quarantine_throttles_only_the_hot_chunk() {
    let q = ChunkHotspotQuarantine::new();
    hotspot_ticks(&q, (DimId::Overworld, 0, 0), ChunkCostKind::Entities, 500, 0, 8);
    // Four samples: the third completed tick (scored on the fourth
    // record) crosses `trigger_ticks` and engages the quarantine.
    hotspot_ticks(&q, (DimId::Nether, 10, -4), ChunkCostKind::ModMachine, 20_000, 0, 4);
    assert!(q.is_chunk_quarantined(DimId::Nether, 10, -4));
    assert!(!q.is_chunk_quarantined(DimId::Overworld, 0, 0));
    for tick in 0..16u64 {
        assert!(
            q.chunk_due(DimId::Overworld, 0, 0, tick),
            "healthy neighbor must tick every tick ({tick})"
        );
        // Quarantine engaged while scoring completed tick 2, so the
        // chunk owns phase slot 2 of every 8-tick window.
        assert_eq!(
            q.chunk_due(DimId::Nether, 10, -4, tick),
            tick % 8 == 2,
            "throttled chunk cadence at tick {tick}"
        );
    }
    let alerts = q.alerts();
    assert!(
        alerts.iter().any(|a| a.contains("quarantined")
            && a.contains("(10,-4)")
            && a.contains("mod_machine")
            && a.contains("minecraft:the_nether")),
        "{alerts:?}"
    );
}

/// One giant spike is smoothed by the EWMA and never reaches
/// `trigger_ticks` consecutive hot ticks.
#[test]
fn hotspot_single_spike_does_not_quarantine() {
    let q = ChunkHotspotQuarantine::new();
    q.record_chunk_cost_us(DimId::End, 7, 7, ChunkCostKind::ModMachine, 60_000, 0);
    hotspot_ticks(&q, (DimId::End, 7, 7), ChunkCostKind::ModMachine, 500, 1, 6);
    assert!(!q.is_chunk_quarantined(DimId::End, 7, 7));
}

/// Hysteresis: the quarantine lifts itself only after
/// `hysteresis_exit_ticks` consecutive cool completed ticks, and the lift
/// is recorded as an operator alert.
#[test]
fn hotspot_hysteresis_auto_lifts_after_cool_streak() {
    let q = ChunkHotspotQuarantine::new();
    hotspot_ticks(&q, (DimId::Overworld, 3, 3), ChunkCostKind::ModMachine, 20_000, 0, 4);
    assert!(q.is_chunk_quarantined(DimId::Overworld, 3, 3));
    // Every cheap completed tick counts toward the 20-tick cool streak:
    // records through tick 20 score completed ticks 3..19 (16 cool), so
    // the chunk is still quarantined; records through tick 30 score
    // through tick 29, and the twentieth cool score lands on completed
    // tick 23 — the lift fires mid-window.
    for tick in 4..=20u64 {
        q.record_chunk_cost_us(DimId::Overworld, 3, 3, ChunkCostKind::ModMachine, 1_000, tick);
    }
    assert!(q.is_chunk_quarantined(DimId::Overworld, 3, 3));
    for tick in 21..=30u64 {
        q.record_chunk_cost_us(DimId::Overworld, 3, 3, ChunkCostKind::ModMachine, 1_000, tick);
    }
    assert!(!q.is_chunk_quarantined(DimId::Overworld, 3, 3));
    assert!(q.chunk_due(DimId::Overworld, 3, 3, 999));
    assert!(
        q.alerts().iter().any(|a| a.contains("auto-lifted")),
        "{:?}",
        q.alerts()
    );
}

/// An operator clear lifts the quarantine immediately and is logged;
/// clearing a healthy chunk is a no-op.
#[test]
fn hotspot_manual_clear_lifts_quarantine() {
    let q = ChunkHotspotQuarantine::new();
    hotspot_ticks(&q, (DimId::Overworld, 8, 8), ChunkCostKind::Entities, 25_000, 0, 4);
    assert!(q.is_chunk_quarantined(DimId::Overworld, 8, 8));
    assert!(!q.clear_chunk_quarantine(DimId::Overworld, 9, 9));
    assert!(q.clear_chunk_quarantine(DimId::Overworld, 8, 8));
    assert!(!q.is_chunk_quarantined(DimId::Overworld, 8, 8));
    assert!(q.chunk_due(DimId::Overworld, 8, 8, 3));
    assert!(
        q.alerts()
            .iter()
            .any(|a| a.contains("cleared by operator") && a.contains("(8,8)")),
        "{:?}",
        q.alerts()
    );
    // A second clear finds nothing to lift.
    assert!(!q.clear_chunk_quarantine(DimId::Overworld, 8, 8));
}

/// The tracked set is hard-bounded: past `CHUNK_HOTSPOT_MAX_TRACKED` the
/// least-recently-active entry evicts, and refreshing a chunk protects it.
#[test]
fn hotspot_map_is_bounded_and_evicts_least_recently_active() {
    let q = ChunkHotspotQuarantine::new();
    for cx in 0..CHUNK_HOTSPOT_MAX_TRACKED as i32 {
        q.record_chunk_cost_us(DimId::Overworld, cx, 0, ChunkCostKind::Entities, 100, 0);
    }
    // Refresh chunk cx=0 so it is not the oldest idle entry.
    q.record_chunk_cost_us(DimId::Overworld, 0, 0, ChunkCostKind::Entities, 100, 9);
    // One more distinct chunk forces exactly one eviction.
    q.record_chunk_cost_us(DimId::Overworld, CHUNK_HOTSPOT_MAX_TRACKED as i32, 0, ChunkCostKind::Entities, 100, 10);
    let top = q.top_lag_hotspots(usize::MAX);
    assert_eq!(top.len(), CHUNK_HOTSPOT_MAX_TRACKED);
    assert!(top.iter().any(|s| s.cx == 0 && s.cz == 0));
    // cx=1 held the oldest activity stamp and the smallest key: evicted.
    assert!(!top.iter().any(|s| s.cx == 1 && s.cz == 0));
    assert!(top.iter().any(|s| s.cx == CHUNK_HOTSPOT_MAX_TRACKED as i32));
}

/// `top_lag_hotspots` orders by smoothed cost descending with a
/// deterministic tie-break, and `format_hotspot_report` renders the
/// Spark-free `/megu status` diagnosis from the same ordering.
#[test]
fn hotspot_top_lag_hotspots_orders_and_report_formats() {
    let q = ChunkHotspotQuarantine::new();
    hotspot_ticks(&q, (DimId::Overworld, 1, 1), ChunkCostKind::ModMachine, 30_000, 0, 4);
    hotspot_ticks(&q, (DimId::Nether, 2, 2), ChunkCostKind::Entities, 10_000, 0, 3);
    hotspot_ticks(&q, (DimId::End, 3, 3), ChunkCostKind::BlockEntity, 2_000, 0, 3);
    hotspot_ticks(&q, (DimId::Overworld, 4, 4), ChunkCostKind::Redstone, 100, 0, 3);
    let top = q.top_lag_hotspots(10);
    let coords: Vec<DimChunkKey> = top.iter().map(|s| (s.dim, s.cx, s.cz)).collect();
    assert_eq!(
        coords,
        vec![
            (DimId::Overworld, 1, 1),
            (DimId::Nether, 2, 2),
            (DimId::End, 3, 3),
            (DimId::Overworld, 4, 4),
        ]
    );
    assert!(top[0].quarantined);
    assert_eq!(top[0].dominant_kind, ChunkCostKind::ModMachine);
    assert_eq!(top[0].ewma_us, 30_000);
    assert_eq!(top[3].dominant_kind, ChunkCostKind::Redstone);
    assert!(!top[3].quarantined);

    let report = q.format_hotspot_report();
    assert!(report.contains("chunk hotspot report: 4 chunks tracked, 1 quarantined"));
    assert!(report.contains("chunk=(1, 1)"), "{report}");
    assert!(report.contains("kind=mod_machine"), "{report}");
    assert!(report.contains("QUARANTINED"), "{report}");
    assert!(report.contains("recent alerts:"), "{report}");
    assert!(report.contains("[hotspot] quarantined"), "{report}");
}
