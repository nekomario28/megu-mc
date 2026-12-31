// SPDX-License-Identifier: LGPL-3.0-or-later
//! Unit and integration tests for megu-client (CLI, redaction, Protocol 767,
//! RFC 1950 zlib, chunk decode -> client-port greedy meshing + vertex packing,
//! and client-kernel physics prediction).

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::thread;
use std::time::Duration;

use megu_client::cli::{parse_args, parse_host_port, redact_from_argv, ScriptMode};
use megu_client::protocol::{
    decode_chunk_packet, decode_packet_body, decode_paletted_container,
    decode_section_blocks_update, decode_update_light_packet, encode_packet, offline_uuid,
    pack_position, parse_uuid, unpack_position, write_string, write_varint, write_varlong,
    zlib_compress_stored, zlib_decompress, DimensionMeta, PlayEvent, ProtocolClient, TeleportSync,
    WireReader,
};
use megu_kernel::Aabb;
use megu_client::sim::{PlayerPhysics, TickInput};
use megu_client::world::{pack_vertices, sort_translucent, BlockTable, WorldState};
use megu_client_mesh::ffi::PackedVertex;

#[test]
fn cli_launcher_flags_and_token_redaction() {
    let secret_tok = "eyJhbGciOiJSUzI1NiJ9.SUPER_SECRET_TOKEN_VALUE";
    let secret_xuid = "253549999888777";
    let secret_ctok = "CLIENT_TOKEN_XYZ_987";
    let argv = vec![
        "--username",
        "Steve",
        "--uuid",
        "069a79f4-44e9-4726-a5be-fca90e38aaf5",
        "--accessToken",
        secret_tok,
        "--clientToken=CLIENT_TOKEN_XYZ_987",
        "--clientId",
        "launcher-cid",
        "--xuid",
        secret_xuid,
        "--userType",
        "msa",
        "--version",
        "1.21.1-megu",
        "--versionType",
        "release",
        "--gameDir",
        "/tmp/game",
        "--assetsDir",
        "/tmp/assets",
        "--assetIndex",
        "17",
        "--quickPlayMultiplayer",
        "127.0.0.1:25569",
        "--headless",
        "--ticks",
        "25",
        "--view-distance",
        "4",
        "--script",
        "walk",
        "--json-summary",
    ];
    let cfg = parse_args(&argv).expect("parse launcher args");
    assert_eq!(cfg.username, "Steve");
    assert_eq!(
        cfg.target_endpoint().unwrap(),
        Some(("127.0.0.1".into(), 25569))
    );
    assert!(cfg.headless);
    assert_eq!(cfg.ticks, 25);
    assert_eq!(cfg.view_distance, 4);
    assert_eq!(cfg.script, ScriptMode::Walk);
    assert!(cfg.json_summary);
    assert!(cfg.has_access_token());
    assert!(cfg.has_xuid());

    // Debug representation must never leak any secret.
    let dbg = format!("{cfg:?}");
    assert!(!dbg.contains(secret_tok));
    assert!(!dbg.contains(secret_xuid));
    assert!(!dbg.contains(secret_ctok));
    assert!(dbg.contains("<REDACTED>"));

    // Arbitrary error strings and Bearer headers must be sanitized.
    let raw_err = format!("failed auth with {secret_tok}, xuid={secret_xuid}, Bearer abc.def.ghi");
    let clean = cfg.redact(&raw_err);
    assert!(!clean.contains(secret_tok));
    assert!(!clean.contains(secret_xuid));
    assert!(!clean.contains("abc.def.ghi"));
    assert!(clean.contains("Bearer <REDACTED>"));

    // Parse error referencing a secret must also be redacted.
    let bad_argv = vec!["--accessToken", secret_tok, secret_tok];
    let err = parse_args(&bad_argv).unwrap_err();
    let clean_err = redact_from_argv(&err, &bad_argv);
    assert!(!err.contains(secret_tok));
    assert!(!clean_err.contains(secret_tok));
    assert!(err.contains("<REDACTED>"));
}

#[test]
fn host_port_parsing() {
    assert_eq!(
        parse_host_port("127.0.0.1:25565", 25565).unwrap(),
        ("127.0.0.1".into(), 25565)
    );
    assert_eq!(
        parse_host_port("example.com", 25570).unwrap(),
        ("example.com".into(), 25570)
    );
    assert_eq!(
        parse_host_port("[::1]:25577", 25565).unwrap(),
        ("::1".into(), 25577)
    );
}

#[test]
fn wire_varint_varlong_position_uuid() {
    for val in [0, 1, 127, 128, 767, 26_684, -1, -2147483648, 2147483647] {
        let mut buf = Vec::new();
        write_varint(&mut buf, val);
        let mut r = WireReader::new(&buf);
        assert_eq!(r.read_varint().unwrap(), val);
        assert_eq!(r.remaining(), 0);
    }

    for val in [0i64, 1, -1, 123_456_789_012, i64::MIN, i64::MAX] {
        let mut buf = Vec::new();
        write_varlong(&mut buf, val);
        let mut r = WireReader::new(&buf);
        assert_eq!(r.read_varlong().unwrap(), val);
        assert_eq!(r.remaining(), 0);
    }

    for pos in [
        [0, 0, 0],
        [-1, -64, -1],
        [12345, 319, -54321],
        [-33554432, -2048, 33554431],
    ] {
        let packed = pack_position(pos);
        assert_eq!(unpack_position(packed), pos);
    }

    let u = offline_uuid("WireTester");
    assert_eq!(u[6] >> 4, 3);
    assert_eq!(u[8] >> 6, 2);
    assert_eq!(
        parse_uuid("069a79f4-44e9-4726-a5be-fca90e38aaf5").unwrap(),
        parse_uuid("069a79f444e94726a5befca90e38aaf5").unwrap()
    );
}

#[test]
fn rfc1950_zlib_stored_and_huffman_and_packet_framing() {
    // 1. Stored-block roundtrips (empty, small, >65535 multi-block)
    for size in [0usize, 1, 17, 4096, 70_000] {
        let data: Vec<u8> = (0..size).map(|i| ((i * 31 + 7) & 0xff) as u8).collect();
        let compressed = zlib_compress_stored(&data);
        let restored = zlib_decompress(&compressed, size + 16).expect("decompress stored");
        assert_eq!(restored, data);
    }

    // 2. Real fixed-Huffman RFC 1950 zlib stream ("hello megu! " * 8, Python zlib.compress)
    let fixed_zlib: &[u8] = &[
        0x78, 0x9c, 0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0x57, 0xc8, 0x4d, 0x4d, 0x2f, 0x55, 0x54, 0xc8,
        0xa0, 0x01, 0x1b, 0x00, 0x5a, 0x62, 0x21, 0x19,
    ];
    let decoded = zlib_decompress(fixed_zlib, 1024).expect("decompress fixed Huffman zlib");
    assert_eq!(decoded, b"hello megu! ".repeat(8));

    // 3. Real dynamic-Huffman RFC 1950 zlib stream (BTYPE=2, Python zlib.compress level=9)
    let dynamic_zlib: &[u8] = &[
        0x78, 0xda, 0xd5, 0x8d, 0x5d, 0x0e, 0xc2, 0x20, 0x10, 0x06, 0xaf, 0xb2, 0x47, 0xf0, 0xb7,
        0xa8, 0x6f, 0xed, 0x45, 0x1a, 0x64, 0x3f, 0xea, 0x46, 0x60, 0x09, 0xd0, 0x5a, 0x6f, 0x6f,
        0x3d, 0x81, 0xcf, 0x3e, 0x4e, 0x32, 0x93, 0x89, 0x92, 0xe0, 0x8a, 0xf5, 0xed, 0xa6, 0x0b,
        0xca, 0x4b, 0x4b, 0x60, 0xca, 0x45, 0x9b, 0x3a, 0x0d, 0x64, 0x3a, 0x43, 0x53, 0x01, 0xf8,
        0x4d, 0x11, 0xf5, 0x21, 0x69, 0xa2, 0x4d, 0x6a, 0x58, 0x29, 0x5b, 0xf7, 0xfc, 0x62, 0xfc,
        0xe7, 0x7c, 0xb7, 0x3f, 0x1c, 0x4f, 0xe7, 0xce, 0x5c, 0xae, 0xf6, 0xee, 0x18, 0xfe, 0x17,
        0xf7, 0xfd, 0x30, 0x90, 0x0f, 0xb3, 0xf0, 0x28, 0x31, 0xcf, 0xa1, 0x82, 0xb6, 0x51, 0x10,
        0x06, 0x55, 0xb8, 0x26, 0x9a, 0x46, 0x49, 0x8c, 0xf5, 0x03, 0x19, 0x1a, 0x7b, 0x13,
    ];
    let mut expected_dyn =
        b"minecraft:overworld protocol 767 greedy meshing vertex packing ".repeat(4);
    expected_dyn.extend_from_slice(&b"0123456789abcdef".repeat(3));
    expected_dyn.extend_from_slice(b"AABB fluid_impulse collide section_index");
    let decoded_dyn = zlib_decompress(dynamic_zlib, 1024).expect("decompress dynamic Huffman zlib");
    assert_eq!(decoded_dyn, expected_dyn);

    // 4. Uncompressed and compressed Protocol 767 frame roundtrips
    let payload = vec![0x42u8; 512];
    for comp in [None, Some(256), Some(1024), Some(0)] {
        let frame = encode_packet(0x27, &payload, comp);
        let mut r = WireReader::new(&frame);
        let len = r.read_varint().unwrap() as usize;
        let body = r.take(len).unwrap();
        let (pid, out) = decode_packet_body(body, comp).unwrap();
        assert_eq!(pid, 0x27);
        assert_eq!(out, payload);
    }
}

#[test]
fn protocol767_compressed_handshake_mock_server() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().unwrap().port();

    let server_thread = thread::spawn(move || {
        let (mut sock, _) = listener.accept().expect("accept");
        sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();

        let read_pkt = |s: &mut std::net::TcpStream, comp: Option<usize>| -> (i32, Vec<u8>) {
            let mut len = 0u32;
            for i in 0..5 {
                let mut b = [0u8; 1];
                s.read_exact(&mut b).unwrap();
                len |= u32::from(b[0] & 0x7f) << (7 * i);
                if b[0] & 0x80 == 0 {
                    break;
                }
            }
            let mut body = vec![0u8; len as usize];
            s.read_exact(&mut body).unwrap();
            decode_packet_body(&body, comp).unwrap()
        };

        // Handshake (0x00) + Login Start (0x00)
        let (pid, _) = read_pkt(&mut sock, None);
        assert_eq!(pid, 0x00);
        let (pid, _) = read_pkt(&mut sock, None);
        assert_eq!(pid, 0x00);

        // Send Set Compression (0x03) with threshold=16
        let mut sc = Vec::new();
        write_varint(&mut sc, 16);
        sock.write_all(&encode_packet(0x03, &sc, None)).unwrap();
        let comp = Some(16usize);

        // Send Login Success (0x02) compressed
        let mut ls = Vec::new();
        ls.extend_from_slice(&offline_uuid("Tester"));
        write_string(&mut ls, "Tester");
        write_varint(&mut ls, 0);
        ls.push(0);
        sock.write_all(&encode_packet(0x02, &ls, comp)).unwrap();

        // Expect Login Ack (0x03), then the configuration-phase
        // client_information (0x00) vanilla sends the moment login
        // finishes — ahead of every server config packet.
        let (pid, _) = read_pkt(&mut sock, comp);
        assert_eq!(pid, 0x03);
        let (pid, _) = read_pkt(&mut sock, comp);
        assert_eq!(pid, 0x00); // client_information
        let (pid, _) = read_pkt(&mut sock, comp);
        assert_eq!(pid, 0x02); // custom_payload (minecraft:brand)

        // Configuration: KeepAlive (0x04), Known Packs (0x0E), Finish Config (0x03)
        sock.write_all(&encode_packet(0x04, &42i64.to_be_bytes(), comp))
            .unwrap();
        let (pid, ka) = read_pkt(&mut sock, comp);
        assert_eq!(pid, 0x04);
        assert_eq!(ka, 42i64.to_be_bytes());

        let mut kp = Vec::new();
        write_varint(&mut kp, 0);
        sock.write_all(&encode_packet(0x0e, &kp, comp)).unwrap();

        let (pid, _) = read_pkt(&mut sock, comp);
        assert_eq!(pid, 0x07); // Known Packs

        sock.write_all(&encode_packet(0x03, &[], comp)).unwrap();
        let (pid, _) = read_pkt(&mut sock, comp);
        assert_eq!(pid, 0x03); // Finish Config Ack

        // Play: KeepAlive (0x26) + Teleport (0x40)
        sock.write_all(&encode_packet(0x26, &99i64.to_be_bytes(), comp))
            .unwrap();
        let mut tp = Vec::new();
        tp.extend_from_slice(&10.5f64.to_be_bytes());
        tp.extend_from_slice(&65.0f64.to_be_bytes());
        tp.extend_from_slice(&(-4.5f64).to_be_bytes());
        tp.extend_from_slice(&0.0f32.to_be_bytes());
        tp.extend_from_slice(&0.0f32.to_be_bytes());
        tp.push(0);
        write_varint(&mut tp, 7);
        sock.write_all(&encode_packet(0x40, &tp, comp)).unwrap();

        let (pid, body) = read_pkt(&mut sock, comp);
        assert_eq!(pid, 0x18);
        assert_eq!(body, 99i64.to_be_bytes());
        let (pid, body) = read_pkt(&mut sock, comp);
        assert_eq!(pid, 0x00);
        assert_eq!(WireReader::new(&body).read_varint().unwrap(), 7);
    });

    let (mut cli, report) = ProtocolClient::connect(
        "127.0.0.1",
        port,
        "Tester",
        offline_uuid("Tester"),
        2,
        Duration::from_secs(5),
    )
    .expect("connect with compression");
    assert!(report.login_ok && report.config_ok);
    assert_eq!(report.compression_threshold, Some(16));

    let ev1 = cli.recv_play(Duration::from_secs(2)).unwrap().unwrap();
    match ev1 {
        PlayEvent::KeepAlive(id) => {
            assert_eq!(id, 99);
            cli.send_keep_alive(id).unwrap();
        }
        other => panic!("expected KeepAlive, got {other:?}"),
    }
    let ev2 = cli.recv_play(Duration::from_secs(2)).unwrap().unwrap();
    match ev2 {
        PlayEvent::Teleport(tp) => {
            assert_eq!(tp.teleport_id, 7);
            assert_eq!((tp.x, tp.y, tp.z), (10.5, 65.0, -4.5));
            cli.send_confirm_teleport(tp.teleport_id).unwrap();
        }
        other => panic!("expected Teleport, got {other:?}"),
    }
    server_thread.join().unwrap();
}

/// Paletted-section bytes shared by the 767 and 777 chunk bodies: section 4
/// is stone at y=0 / water at y=1, the rest is air; biomes are all index 0.
fn chunk_section_bytes(section_count: usize) -> Vec<u8> {
    let mut sec_bytes = Vec::new();
    for s in 0..section_count {
        if s == 4 {
            // Section y = 0..15: indirect 4-bit palette [air=0, stone=1, water=80]
            // Layer y=0 -> stone (256 cells), Layer y=1 -> water (256 cells), rest air.
            sec_bytes.extend_from_slice(&512i16.to_be_bytes());
            sec_bytes.push(4); // 4 bits/entry
            write_varint(&mut sec_bytes, 3); // palette len
            write_varint(&mut sec_bytes, 0); // idx 0 = air
            write_varint(&mut sec_bytes, 1); // idx 1 = stone
            write_varint(&mut sec_bytes, 80); // idx 2 = water
            let words_count: i32 = 4096 / 16; // 256 u64s
            write_varint(&mut sec_bytes, words_count);
            for w in 0..words_count {
                let val: u64 = if w < 16 {
                    // y=0: all 16 entries = palette index 1 (stone)
                    0x1111_1111_1111_1111
                } else if w < 32 {
                    // y=1: all 16 entries = palette index 2 (water)
                    0x2222_2222_2222_2222
                } else {
                    0
                };
                sec_bytes.extend_from_slice(&val.to_be_bytes());
            }
        } else {
            // Uniform air section
            sec_bytes.extend_from_slice(&0i16.to_be_bytes());
            sec_bytes.push(0); // 0 bits single-valued
            write_varint(&mut sec_bytes, 0); // air
            write_varint(&mut sec_bytes, 0); // 0 longs
        }
        // Biomes: single value biome 0
        sec_bytes.push(0);
        write_varint(&mut sec_bytes, 0);
        write_varint(&mut sec_bytes, 0);
    }
    sec_bytes
}

fn build_synthetic_chunk_packet(cx: i32, cz: i32, section_count: usize) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&cx.to_be_bytes());
    body.extend_from_slice(&cz.to_be_bytes());
    // Minimal unnamed Compound NBT heightmap: TAG_Compound (10) + TAG_End (0)
    body.push(10);
    body.push(0);

    let sec_bytes = chunk_section_bytes(section_count);
    write_varint(&mut body, sec_bytes.len() as i32);
    body.extend_from_slice(&sec_bytes);
    write_varint(&mut body, 0); // 0 block entities

    // Light masks: provide sky light for light section 5 (section index 4), empty block light
    write_varint(&mut body, 1);
    body.extend_from_slice(&(1u64 << 5).to_be_bytes()); // sky_mask
    write_varint(&mut body, 0); // block_mask
    write_varint(&mut body, 0); // empty_sky_mask
    write_varint(&mut body, 0); // empty_block_mask
    write_varint(&mut body, 1); // 1 sky array
    write_varint(&mut body, 2048);
    body.extend_from_slice(&[0xffu8; 2048]);
    write_varint(&mut body, 0); // 0 block arrays
    body
}

/// The 26.3 (777) `level_chunk_with_light` body: same Int x/z and paletted
/// sections as 767, but the heightmaps field is the 1.21.5+ record array
/// (`VarInt(count)` + `VarInt(type), VarInt(long_len), i64[]`) and the four
/// light masks are `java.util.BitSet` byte arrays (`VarInt` byte count +
/// little-endian bytes) instead of `VarInt` + `u64` words.
fn build_777_chunk_packet(cx: i32, cz: i32, section_count: usize) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&cx.to_be_bytes());
    body.extend_from_slice(&cz.to_be_bytes());

    // Heightmap record array: one MOTION_BLOCKING entry — 9 bits per column
    // for a 384-block world -> 36 longs.
    write_varint(&mut body, 1); // 1 record
    write_varint(&mut body, 1); // type: MOTION_BLOCKING
    write_varint(&mut body, 36); // long count
    body.extend_from_slice(&[0u8; 36 * 8]);

    let sec_bytes = chunk_section_bytes(section_count);
    write_varint(&mut body, sec_bytes.len() as i32);
    body.extend_from_slice(&sec_bytes);
    write_varint(&mut body, 0); // 0 block entities

    // Byte-array masks: sky light present in light section 5 -> byte 0 = 0x20.
    write_varint(&mut body, 1);
    body.push(1 << 5); // sky_mask
    write_varint(&mut body, 0); // block_mask
    write_varint(&mut body, 0); // empty_sky_mask
    write_varint(&mut body, 0); // empty_block_mask
    write_varint(&mut body, 1); // 1 sky array
    write_varint(&mut body, 2048);
    body.extend_from_slice(&[0xffu8; 2048]);
    write_varint(&mut body, 0); // 0 block arrays
    body
}

#[test]
fn chunk_decode_greedy_mesh_pack_vertices_and_sort_translucent() {
    assert_eq!(std::mem::size_of::<PackedVertex>(), 16);

    let json_path = Path::new("../assets/block_states_1211.json");
    let blocks = if json_path.is_file() {
        let t = BlockTable::from_json_file(json_path).expect("load block_states_1211.json");
        assert!(t.loaded_from_json);
        t
    } else {
        BlockTable::builtin()
    };

    let raw = build_synthetic_chunk_packet(0, 0, 24);
    let decoded = decode_chunk_packet(&raw, 24, 64).expect("decode synthetic chunk");
    assert_eq!(decoded.cx, 0);
    assert_eq!(decoded.cz, 0);
    assert_eq!(decoded.sections.len(), 24);

    let mut world = WorldState::new(DimensionMeta::default(), blocks);
    world.apply_chunk(decoded).expect("apply chunk");
    assert_eq!(world.chunks_decoded, 1);
    assert_eq!(world.get_block_state(5, 0, 5), Some(1));
    assert_eq!(world.get_block_state(5, 1, 5), Some(80));
    assert_eq!(world.get_block_state(5, 2, 5), Some(0));

    let rebuilt = world
        .rebuild_dirty_bounded(32, [8.0, 4.0, 8.0])
        .expect("rebuild dirty");
    assert!(rebuilt >= 1);
    assert!(world.metrics.total_quads > 0);
    assert_eq!(world.metrics.packed_vertices, world.metrics.total_quads * 4);
    assert!(world.metrics.translucent_quads > 0);

    // Block update (0x09) + section blocks update (0x49) dirty and remesh cleanly.
    world.apply_block_update([4, 2, 4], 1).unwrap();
    assert_eq!(world.get_block_state(4, 2, 4), Some(1));
    let mut sb = Vec::new();
    let sec_pos: i64 = 0; // (0, 0, 0)
    sb.extend_from_slice(&sec_pos.to_be_bytes());
    write_varint(&mut sb, 1);
    let rec: i64 = (1i64 << 12) | (3 << 8) | (3 << 4) | 2; // x=3, z=3, y=2 -> stone
    write_varlong(&mut sb, rec);
    let updates = decode_section_blocks_update(&sb).unwrap();
    assert_eq!(updates, vec![([3, 2, 3], 1)]);
    for (pos, st) in updates {
        world.apply_block_update(pos, st).unwrap();
    }
    assert!(world.pending_mesh_sections() > 0);
    world.rebuild_dirty_bounded(32, [8.0, 4.0, 8.0]).unwrap();
    assert_eq!(world.metrics.packed_vertices, world.metrics.total_quads * 4);

    // Direct pack_vertices & sort_translucent invariants on empty slice.
    assert!(pack_vertices(&[]).unwrap().is_empty());
    assert!(sort_translucent(&[], [0.0, 0.0, 0.0]).unwrap().is_empty());
}

#[test]
fn hostile_wire_counts_fail_closed_before_allocation() {
    // A server-controlled dimension_type `height` of i32::MAX makes
    // `section_count()` ~134M; the chunk/light decoders must reject the
    // count instead of pre-allocating tens of GB of section slots.
    let hostile_sections = (i32::MAX as usize) / 16 + 1;
    assert!(decode_chunk_packet(&[], hostile_sections, 64).is_err());
    assert!(decode_update_light_packet(&[], hostile_sections, false).is_err());
    // The bound still admits real dimensions (24/96-section tests pass).
    assert!(decode_chunk_packet(&[], 256, 64).is_err()); // empty body, within cap
    let over = decode_chunk_packet(&[], 257, 64);
    assert!(over.unwrap_err().contains("section count"));

    // Palette length larger than the bytes that follow can never be
    // satisfied — reject before `Vec::with_capacity(plen)`.
    // bits=8 (indirect), then VarInt 0x7FFFFFFF, then 4 trailing bytes.
    let pal = vec![8u8, 0xFF, 0xFF, 0xFF, 0xFF, 0x07, 0, 0, 0, 0];
    let mut r = WireReader::new(&pal);
    let err = decode_paletted_container(&mut r, 4096, 8, 4, 15).unwrap_err();
    assert!(err.contains("palette length"), "{err}");

    // Section-blocks-update count larger than remaining input: each record
    // is a VarLong of at least one byte.
    let mut sb = Vec::new();
    sb.extend_from_slice(&0i64.to_be_bytes()); // section pos (0,0,0)
    write_varint(&mut sb, i32::MAX); // count = 2^31-1, zero records follow
    let err = decode_section_blocks_update(&sb).unwrap_err();
    assert!(err.contains("section update count"), "{err}");
}

#[test]
fn hostile_dimension_meta_cannot_overflow_block_lookups() {
    // `min_y`/`height` arrive from server-sent dimension_type NBT as raw
    // i32s; `min_y + height` used to overflow i32 in debug builds and wrap
    // in release, corrupting the world bounds check.
    let hostile = DimensionMeta {
        name: "evil:huge".to_string(),
        min_y: 1,
        height: i32::MAX,
        has_skylight: false,
    };
    let mut world = WorldState::new(hostile, BlockTable::builtin());
    // Below min_y reads as air; in-range-but-unloaded reads as no column.
    // (Before the i64 widening, `min_y + height` overflowed i32.)
    assert_eq!(world.get_block_state(0, 0, 0), Some(0));
    assert_eq!(world.get_block_state(0, i32::MAX, 0), None);
    world.apply_block_update([0, i32::MAX, 0], 1).unwrap();

    // A sweep hugging the i32 boundary: `floor() as i32` saturates to
    // i32::MIN and the ±1 bound math must not overflow (debug panic before).
    let shapes = world.collect_collision_aabbs(Aabb {
        min: [-2147483648.5, -2147483648.5, -2147483648.5],
        max: [-2147483648.4, -2147483648.4, -2147483648.4],
    });
    assert!(shapes.is_empty()); // nothing loaded near the saturated coords
}

#[test]
fn physics_prediction_gravity_wall_and_water_fluid_impulse() {
    let raw = build_synthetic_chunk_packet(0, 0, 24);
    let decoded = decode_chunk_packet(&raw, 24, 64).unwrap();
    let mut world = WorldState::new(DimensionMeta::default(), BlockTable::builtin());
    world.apply_chunk(decoded).unwrap();
    // Clear water at (8, 1, 8) area to create dry stone floor at y=0, plus wall at z=10
    for x in 6..=10 {
        for z in 6..=11 {
            world.apply_block_update([x, 1, z], 0).unwrap();
        }
    }
    for x in 6..=10 {
        world.apply_block_update([x, 1, 10], 1).unwrap();
        world.apply_block_update([x, 2, 10], 1).unwrap();
    }

    // 1. Gravity drop onto y=0 stone floor -> lands cleanly at y=1.0
    let mut player = PlayerPhysics::new([8.5, 4.0, 8.5], 0.0, 0.0);
    for _ in 0..20 {
        player.step(&world, TickInput::default()).unwrap();
    }
    assert!(player.on_ground);
    assert!((player.pos[1] - 1.0).abs() < 1e-9);

    // 2. Walk forward (+Z) into wall at z=10 -> collides and stops before z=9.7
    let mut hit_wall = false;
    for _ in 0..20 {
        let out = player
            .step(
                &world,
                TickInput {
                    forward: 0.2,
                    ..TickInput::default()
                },
            )
            .unwrap();
        if out.horizontal_collision {
            hit_wall = true;
        }
    }
    assert!(hit_wall);
    assert!(player.pos[2] <= 10.0 - 0.3 + 1e-6);

    // 3. Relative teleport drift tracking
    let drift = player.apply_teleport(&TeleportSync {
        x: 0.0,
        y: 2.0,
        z: 0.0,
        yaw: 0.0,
        pitch: 0.0,
        flags: 0x07, // relative XYZ
        teleport_id: 1,
    });
    assert!((drift - 2.0).abs() < 1e-9);

    // 4. Water tank immersion triggers client-kernel fluid_impulse
    for x in 1..=3 {
        for z in 1..=3 {
            for y in 1..=3 {
                world.apply_block_update([x, y, z], 80).unwrap();
            }
        }
    }
    let mut swimmer = PlayerPhysics::new([2.5, 2.0, 2.5], 0.0, 0.0);
    let out = swimmer.step(&world, TickInput::default()).unwrap();
    assert!(out.in_fluid);
    assert!(swimmer.in_water);
}

// ---------------------------------------------------------------------------
// Phase 2: kernel Registry + LightEngine, software renderer, integrated SP
// ---------------------------------------------------------------------------

use std::path::PathBuf;

use megu_client::integrated;
use megu_client::render;
use megu_client::sim::run_session;
use megu_client_mesh::{section_index, LIGHT_BYTES};

fn test_block_table() -> BlockTable {
    let json_path = Path::new("../assets/block_states_1211.json");
    if json_path.is_file() {
        BlockTable::from_json_file(json_path).expect("load block_states_1211.json")
    } else {
        BlockTable::builtin()
    }
}

#[test]
fn kernel_registry_light_engine_local_edit_light_update_remesh() {
    let raw = build_synthetic_chunk_packet(0, 0, 24);
    let decoded = decode_chunk_packet(&raw, 24, 64).expect("decode synthetic chunk");
    let mut world = WorldState::new(DimensionMeta::default(), test_block_table());
    world.apply_chunk(decoded).expect("apply chunk");

    let Some(registry) = world.registry.as_ref() else {
        // A strict-public export carries no `assets/*_1211*` pack, so the
        // kernel registry has nothing to load — a skip, not a failure.
        eprintln!("pinned assets absent (strict-public export); skipped");
        return;
    };
    let torch = registry
        .default_state("minecraft:torch")
        .expect("torch block state");

    // (5,2,5) is air above the synthetic stone floor at y=0.
    world
        .apply_block_update([5, 2, 5], torch)
        .expect("torch edit");
    assert_eq!(world.local_light_edits, 1);

    // The engine's block-light propagation must land in the stored section
    // nibble arrays; stored section index 4 covers world y 0..15.
    let col = world.columns.get(&(0, 0)).expect("chunk column");
    let sec = &col.sections[4];
    let torch_light = sec.block_light.nibble(section_index(5, 2, 5));
    let neighbor_light = sec.block_light.nibble(section_index(6, 2, 5));
    assert!(torch_light > 0, "torch cell should emit block light");
    assert!(
        neighbor_light > 0 && neighbor_light < torch_light,
        "block light should decay away from the torch (torch={torch_light} near={neighbor_light})"
    );

    // The relit section is marked dirty and remeshes with the new light.
    assert!(world.pending_mesh_sections() > 0);
    world
        .rebuild_dirty_bounded(64, [8.0, 4.0, 8.0])
        .expect("rebuild after local light edit");
    assert!(world.metrics.total_quads > 0);
}

/// 96-payload-section custom dimension (min_y=-512, height=1536): WorldState
/// must build the tall multi-word `LightEngine`, feed the whole column,
/// relight a block placed above light bit 64 via `apply_edits_multi_word`,
/// clear it again through the multi-word empty mask, remesh, and render.
#[test]
fn tall_dimension_multiword_light_edit_remesh_render() {
    let dimension = DimensionMeta {
        name: "minecraft:tall_custom".to_string(),
        min_y: -512,
        height: 1536,
        has_skylight: true,
    };
    let mut world = WorldState::new(dimension, test_block_table());
    let Some(registry) = world.registry.as_ref() else {
        // A strict-public export carries no `assets/*_1211*` pack, so the
        // kernel registry has nothing to load — a skip, not a failure.
        eprintln!("pinned assets absent (strict-public export); skipped");
        return;
    };
    let torch = registry
        .default_state("minecraft:torch")
        .expect("torch block state");

    let raw = build_synthetic_chunk_packet(0, 0, 96);
    let decoded = decode_chunk_packet(&raw, 96, 64).expect("decode tall chunk");
    assert_eq!(decoded.sections.len(), 96);
    world.apply_chunk(decoded).expect("apply tall chunk");
    assert_eq!(world.loaded_chunks(), 1);
    {
        let col = world.columns.get(&(0, 0)).expect("tall chunk column");
        assert_eq!(col.sections.len(), 96);
    }

    // Drain the initial mesh queue so subsequent dirty marking is
    // attributable to the local edits alone.
    world
        .rebuild_dirty_bounded(usize::MAX, [8.0, 706.0, 8.0])
        .expect("initial tall mesh");
    assert_eq!(world.pending_mesh_sections(), 0);

    // y=700 lands in payload section (700 - -512) / 16 = 75, i.e. light bit
    // 76 — word 1 of the multi-word masks, unreachable for a u64 consumer.
    world
        .apply_block_update([5, 700, 5], 1)
        .expect("stone edit at y=700");
    world
        .apply_block_update([5, 701, 5], torch)
        .expect("torch edit at y=701");
    assert_eq!(world.local_light_edits, 2);
    assert_eq!(world.get_block_state(5, 700, 5), Some(1));
    assert_eq!(world.get_block_state(5, 701, 5), Some(torch));

    // The relight landed in stored section 75 (world y 688..=703); the torch
    // cell (local y=13) and a lateral neighbor must carry block light.
    let torch_idx = section_index(5, 13, 5);
    let (torch_light, neighbor_light) = {
        let col = world.columns.get(&(0, 0)).expect("tall chunk column");
        let sec = &col.sections[75];
        (
            sec.block_light.nibble(torch_idx),
            sec.block_light.nibble(section_index(6, 13, 5)),
        )
    };
    assert!(torch_light > 0, "torch cell should emit block light at y=701");
    assert!(
        neighbor_light > 0 && neighbor_light < torch_light,
        "block light should decay away from the tall-dimension torch"
    );

    // The high section (min_sy -32 + 75 = sec_y 43) is dirty — marked via a
    // word-1 mask bit — and remeshes through client-port.
    let high_coord = megu_client_mesh::SectionCoord(0, 43, 0);
    assert!(world.pending_mesh_sections() > 0);
    assert!(
        world.mesh_cache.mesh(high_coord).is_none(),
        "section sec_y=43 must sit in the dirty queue after the light edit"
    );
    world
        .rebuild_dirty_bounded(usize::MAX, [8.0, 706.0, 8.0])
        .expect("rebuild after tall light edit");
    let quads = world
        .mesh_cache
        .mesh(high_coord)
        .expect("high section remeshed");
    assert!(!quads.is_empty(), "stone cube at y=700 should emit quads");

    // Removing the torch must zero the section's block light through the
    // multi-word empty_block_mask (word 1, bit 76); a u64-only consumer
    // would leave the stale nibble array behind.
    world
        .apply_block_update([5, 701, 5], 0)
        .expect("remove torch");
    {
        let col = world.columns.get(&(0, 0)).expect("tall chunk column");
        let sec = &col.sections[75];
        assert_eq!(
            sec.block_light,
            [0u8; LIGHT_BYTES],
            "word-1 empty_block_mask must clear stored block light"
        );
    }
    world
        .rebuild_dirty_bounded(usize::MAX, [8.0, 706.0, 8.0])
        .expect("rebuild after torch removal");

    // Render from just above the high section, looking down toward the
    // stone at (5, 700, 5): valid non-blank PNG.
    let frame = render::render_frame(&world, [11.5, 707.0, 11.5], 135.0, 45.0, 160, 90)
        .expect("render tall frame");
    assert!(frame.stats.triangles_drawn > 0);
    assert!(frame.stats.pixels_shaded > 0);

    let png = frame.encode_png();
    assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n", "PNG signature");
    let mut idat = Vec::new();
    let mut pos = 8usize;
    let mut saw_iend = false;
    while pos + 12 <= png.len() {
        let len = u32::from_be_bytes(png[pos..pos + 4].try_into().unwrap()) as usize;
        let tag = &png[pos + 4..pos + 8];
        let data = &png[pos + 8..pos + 8 + len];
        match tag {
            b"IDAT" => idat.extend_from_slice(data),
            b"IEND" => {
                saw_iend = true;
                break;
            }
            _ => {}
        }
        pos += 12 + len;
    }
    assert!(!idat.is_empty(), "PNG must contain IDAT");
    assert!(saw_iend, "PNG must contain IEND");
    let stride = 160 * 3 + 1;
    let raw_pixels = zlib_decompress(&idat, stride * 90 + 64).expect("inflate tall IDAT");
    assert_eq!(raw_pixels.len(), stride * 90);
    let mut distinct = std::collections::HashSet::new();
    for row in raw_pixels.chunks_exact(stride) {
        for px in row[1..].as_chunks::<3>().0 {
            distinct.insert([px[0], px[1], px[2]]);
        }
    }
    assert!(
        distinct.len() > 1,
        "tall-dimension frame must not be a flat fill"
    );
}

#[test]
fn render_packed_quads_into_valid_nonblank_png() {
    let raw = build_synthetic_chunk_packet(0, 0, 24);
    let decoded = decode_chunk_packet(&raw, 24, 64).expect("decode synthetic chunk");
    let mut world = WorldState::new(DimensionMeta::default(), test_block_table());
    world.apply_chunk(decoded).expect("apply chunk");
    world
        .rebuild_dirty_bounded(64, [8.0, 4.0, 8.0])
        .expect("rebuild dirty");
    assert!(world.metrics.packed_vertices > 0);

    // Eye above the floor, pitched down to frame the meshed chunk.
    let frame =
        render::render_frame(&world, [8.5, 6.0, 8.5], 0.0, 35.0, 160, 90).expect("render frame");
    assert!(frame.stats.triangles_drawn > 0);
    assert!(frame.stats.pixels_shaded > 0);
    assert!(frame.stats.render_ms >= 0.0);

    let png = frame.encode_png();
    assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n", "PNG signature");
    assert_eq!(&png[8..12], &13u32.to_be_bytes(), "IHDR length");
    assert_eq!(&png[12..16], b"IHDR");
    assert_eq!(&png[16..20], &160u32.to_be_bytes(), "width");
    assert_eq!(&png[20..24], &90u32.to_be_bytes(), "height");
    assert_eq!(&png[24..29], &[8, 2, 0, 0, 0], "8-bit truecolor RGB");

    // Walk chunks: collect IDAT payload, require a terminating IEND.
    let mut idat = Vec::new();
    let mut pos = 8usize;
    let mut saw_iend = false;
    while pos + 12 <= png.len() {
        let len = u32::from_be_bytes(png[pos..pos + 4].try_into().unwrap()) as usize;
        let tag = &png[pos + 4..pos + 8];
        let data = &png[pos + 8..pos + 8 + len];
        match tag {
            b"IDAT" => idat.extend_from_slice(data),
            b"IEND" => {
                saw_iend = true;
                break;
            }
            _ => {}
        }
        pos += 12 + len;
    }
    assert!(!idat.is_empty(), "PNG must contain IDAT");
    assert!(saw_iend, "PNG must contain IEND");

    let stride = 160 * 3 + 1;
    let raw_pixels = zlib_decompress(&idat, stride * 90 + 64).expect("inflate IDAT");
    assert_eq!(raw_pixels.len(), stride * 90);
    let mut distinct = std::collections::HashSet::new();
    for row in raw_pixels.chunks_exact(stride) {
        assert_eq!(row[0], 0, "encoder must emit filter type 0");
        for px in row[1..].as_chunks::<3>().0 {
            distinct.insert([px[0], px[1], px[2]]);
        }
    }
    assert!(
        distinct.len() > 8,
        "rendered frame must not be a flat fill ({distinct:?})"
    );
}

#[test]
fn quickplay_singleplayer_world_name_traversal_rejected() {
    for bad in ["", "..", "../escape", "a/b", "a\\b", "..\\win", "a\u{7}b"] {
        assert!(
            integrated::validate_world_name(bad).is_err(),
            "{bad:?} must be rejected"
        );
    }
    for good in ["testworld", "My World", "world-1_2.3", "slot5"] {
        assert!(
            integrated::validate_world_name(good).is_ok(),
            "{good:?} must be accepted"
        );
    }
}

#[test]
fn cli_quickplay_render_and_server_flags() {
    let argv = vec![
        "--quickPlaySingleplayer",
        "testworld",
        "--gameDir",
        "/tmp/g",
        "--server-bin",
        "/tmp/megu",
        "--seed",
        "42",
        "--render-png",
        "/tmp/f.png",
        "--width",
        "640",
        "--height",
        "360",
        "--headless",
        "--ticks",
        "5",
    ];
    let cfg = parse_args(&argv).expect("parse flags");
    assert_eq!(cfg.quick_play_singleplayer.as_deref(), Some("testworld"));
    assert_eq!(cfg.server_bin.as_deref(), Some(Path::new("/tmp/megu")));
    assert_eq!(cfg.seed, Some(42));
    assert_eq!(cfg.render_png.as_deref(), Some(Path::new("/tmp/f.png")));
    assert_eq!(cfg.render_width, 640);
    assert_eq!(cfg.render_height, 360);

    let clamped = parse_args(&["--render-png", "x.png", "--width", "1", "--height", "99999"])
        .expect("parse clamped dims");
    assert_eq!(clamped.render_width, 64);
    assert_eq!(clamped.render_height, 1080);
    assert_eq!(clamped.render_png.as_deref(), Some(Path::new("x.png")));
}

fn find_server_bin() -> Option<PathBuf> {
    if let Ok(bin) = integrated::resolve_server_bin(None) {
        return Some(bin);
    }
    [
        PathBuf::from("../target/debug/megu"),
        PathBuf::from("../target/release/megu"),
    ]
    .into_iter()
    .find(|candidate| candidate.is_file())
}

#[test]
fn quickplay_singleplayer_loopback_e2e_renders_png() {
    let Some(bin) = find_server_bin() else {
        eprintln!("megu server binary not built; skipping live E2E");
        return;
    };
    let game_dir = std::env::temp_dir().join(format!("megu-client-e2e-{}", std::process::id()));
    let png_path = game_dir.join("frame.png");
    let _ = std::fs::remove_dir_all(&game_dir);

    // This live E2E is meaningful only with a complete generated vanilla runtime.
    // CI/release smoke supplies one explicitly; a clean checkout must skip rather
    // than pass a half-install or fail because Mojang-derived data is absent.
    #[cfg(unix)]
    {
        let Some(runtime_root) = std::env::var_os("MEGU_E2E_RUNTIME_ROOT").map(PathBuf::from) else {
            eprintln!("MEGU_E2E_RUNTIME_ROOT not set; skipping live quickplay E2E");
            return;
        };
        std::fs::create_dir_all(&game_dir).expect("create e2e game dir");
        for name in ["assets", "datapacks", "config_packets.bin"] {
            std::os::unix::fs::symlink(runtime_root.join(name), game_dir.join(name))
                .expect("link complete runtime into e2e game dir");
        }
    }
    #[cfg(not(unix))]
    {
        eprintln!("live quickplay E2E runtime staging is not implemented on this platform");
        return;
    }

    let argv: Vec<String> = vec![
        "--headless".to_string(),
        "--quickPlaySingleplayer".to_string(),
        "e2eworld".to_string(),
        "--gameDir".to_string(),
        game_dir.to_string_lossy().into_owned(),
        "--server-bin".to_string(),
        bin.to_string_lossy().into_owned(),
        "--ticks".to_string(),
        "20".to_string(),
        "--script".to_string(),
        "walk".to_string(),
        "--render-png".to_string(),
        png_path.to_string_lossy().into_owned(),
        "--json-summary".to_string(),
    ];
    let cfg = parse_args(&argv).expect("parse e2e args");

    // Mirror main(): launch the integrated server, point the session at it.
    let server = integrated::launch(&cfg).expect("launch integrated server");
    let mut cfg = cfg;
    cfg.server = Some("127.0.0.1".to_string());
    cfg.port = server.port;
    let summary = run_session(&cfg).expect("run session against integrated server");
    let server_stderr = server.stderr_capture();
    drop(server); // SIGTERM + reap before touching artifacts
    let server_stderr = server_stderr
        .lock()
        .map(|text| text.clone())
        .unwrap_or_default();
    assert!(
        server_stderr.contains("[wg] vanilla datapack worldgen active"),
        "integrated server did not activate vanilla datapack worldgen:\n{server_stderr}"
    );
    assert!(
        !server_stderr.contains("worldgen datapack missing")
            && !server_stderr.contains("flat generator"),
        "integrated server fell back to flat worldgen:\n{server_stderr}"
    );

    let png = std::fs::read(&png_path).expect("render PNG must exist");
    assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n", "PNG signature");
    assert!(png.len() > 200, "PNG suspiciously small: {}", png.len());

    assert!(summary.login_ok && summary.config_ok && summary.play_ok);
    assert!(summary.chunks_decoded > 0, "no chunks decoded");
    assert!(
        summary.triangles_drawn > 0 || summary.pixels_shaded > 0,
        "renderer produced no output"
    );
    let _ = std::fs::remove_dir_all(&game_dir);
}

// ---------------------------------------------------------------------------
// Lane H4: --mc-version / --version-dir CLI, SRV redirect, dual 767/777 wire
// ---------------------------------------------------------------------------

#[test]
fn cli_mc_version_named_numeric_and_fail_closed() {
    for (value, want) in [
        ("1.21.1", 767),
        ("767", 767),
        ("26.3", 777),
        ("777", 777),
    ] {
        let cfg = parse_args(&[
            "--mc-version".to_string(),
            value.to_string(),
            "--headless".to_string(),
        ])
        .unwrap_or_else(|e| panic!("--mc-version {value} should parse: {e}"));
        assert_eq!(
            cfg.mc_version.number(),
            want,
            "--mc-version {value} mapped to wrong protocol"
        );
    }
    // Default stays the pinned 1.21.1 profile.
    let cfg = parse_args(&["--headless".to_string()]).expect("default parse");
    assert_eq!(cfg.mc_version.number(), 767);
    assert_eq!(cfg.mc_version, megu_proto::ProtocolVersion::V1_21_1);
    // Unknown values fail closed instead of guessing a table.
    for bad in ["1.20.4", "765", "26.4", "778", "", "vanilla"] {
        assert!(
            parse_args(&["--mc-version".to_string(), bad.to_string()]).is_err(),
            "--mc-version {bad:?} must fail closed"
        );
    }
    // parse_mc_version itself accepts surrounding whitespace-free values only
    // via trim, so a padded-but-valid string still resolves.
    assert_eq!(
        megu_client::cli::parse_mc_version(" 777 ")
            .unwrap()
            .number(),
        777
    );
}

#[test]
fn cli_gpu_backend_flag_flows_into_render_config() {
    use megu_client::render::RenderConfig;
    use megu_client_mesh::RenderBackendPreference;

    // --gpu-backend classic-low-spec selects the legacy Intel iGPU path
    // end-to-end: argv -> CliConfig -> ClientSettings -> RenderConfig.
    let mut cfg = parse_args(&[
        "--gpu-backend".to_string(),
        "classic-low-spec".to_string(),
        "--headless".to_string(),
    ])
    .expect("--gpu-backend parse");
    cfg.resolve_client_settings_from(Path::new(".")).unwrap();
    assert_eq!(
        cfg.client_settings.gpu_backend,
        RenderBackendPreference::ClassicLowSpec
    );
    let config = RenderConfig::from_settings(&cfg.client_settings);
    assert_eq!(config.gpu_backend, RenderBackendPreference::ClassicLowSpec);

    // Default settings (with explicit preset to avoid host-hardware auto-tune variance) keep Auto end-to-end.
    let mut cfg = parse_args(&[
        "--headless".to_string(),
        "--preset".to_string(),
        "balanced".to_string(),
    ])
    .expect("default parse");
    cfg.resolve_client_settings_from(Path::new(".")).unwrap();
    assert_eq!(
        cfg.client_settings.gpu_backend,
        RenderBackendPreference::Auto
    );
    assert_eq!(
        RenderConfig::from_settings(&cfg.client_settings).gpu_backend,
        RenderBackendPreference::Auto
    );

    // Unknown values fail closed at parse time.
    for bad in ["vulkan", "low-spec", "opengl", ""] {
        assert!(
            parse_args(&["--gpu-backend".to_string(), bad.to_string()]).is_err(),
            "--gpu-backend {bad:?} must fail closed"
        );
    }
}

#[test]
fn cli_version_dir_flag_env_fallback_and_precedence() {
    use megu_client::cli::VERSION_DIR_ENV;

    std::env::remove_var(VERSION_DIR_ENV);
    let cfg = parse_args(&["--headless".to_string()]).expect("no dir");
    assert!(cfg.version_dir.is_none());

    // Explicit flag.
    let cfg = parse_args(&[
        "--version-dir".to_string(),
        "/tmp/vdir-flag".to_string(),
        "--headless".to_string(),
    ])
    .expect("--version-dir parse");
    assert_eq!(cfg.version_dir.as_deref(), Some(Path::new("/tmp/vdir-flag")));

    // Environment fallback when the flag is absent.
    std::env::set_var(VERSION_DIR_ENV, "/tmp/vdir-env");
    let cfg = parse_args(&["--headless".to_string()]).expect("env fallback");
    assert_eq!(cfg.version_dir.as_deref(), Some(Path::new("/tmp/vdir-env")));
    // The flag still wins over the environment.
    let cfg = parse_args(&[
        "--version-dir".to_string(),
        "/tmp/vdir-flag".to_string(),
        "--headless".to_string(),
    ])
    .expect("flag precedence");
    assert_eq!(cfg.version_dir.as_deref(), Some(Path::new("/tmp/vdir-flag")));
    // An empty env value is ignored.
    std::env::set_var(VERSION_DIR_ENV, "");
    let cfg = parse_args(&["--headless".to_string()]).expect("empty env");
    assert!(cfg.version_dir.is_none());
    std::env::remove_var(VERSION_DIR_ENV);
}

/// Read one uncompressed `len | pid | payload` frame off a mock server socket.
fn read_mock_frame(sock: &mut std::net::TcpStream) -> (i32, Vec<u8>) {
    let mut len = 0u32;
    for i in 0..5 {
        let mut b = [0u8; 1];
        sock.read_exact(&mut b).unwrap();
        len |= u32::from(b[0] & 0x7f) << (7 * i);
        if b[0] & 0x80 == 0 {
            break;
        }
    }
    let mut frame = vec![0u8; len as usize];
    sock.read_exact(&mut frame).unwrap();
    let mut r = WireReader::new(&frame);
    let pid = r.read_varint().unwrap();
    let body = r.take(r.remaining()).unwrap().to_vec();
    (pid, body)
}

#[test]
fn srv_redirect_connect_preserves_original_host_in_handshake() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind backend");
    let backend_port = listener.local_addr().unwrap().port();

    let server = thread::spawn(move || {
        let (mut sock, _) = listener.accept().expect("accept backend");
        sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        // Handshake must carry the ORIGINAL host/port even though the TCP
        // connection arrived on the loopback "backend" (SRV redirect).
        let (pid, body) = read_mock_frame(&mut sock);
        assert_eq!(pid, 0x00, "first packet must be handshake");
        let mut r = WireReader::new(&body);
        assert_eq!(r.read_varint().unwrap(), 767);
        assert_eq!(r.read_string(255).unwrap(), "play.example.org");
        let mut port = [0u8; 2];
        port.copy_from_slice(r.take(2).unwrap());
        assert_eq!(u16::from_be_bytes(port), 25565);
        assert_eq!(r.read_varint().unwrap(), 2, "next_state login");
        // Login Start follows; answer with a login disconnect so the client
        // unwinds cleanly.
        let (pid, _login_start) = read_mock_frame(&mut sock);
        assert_eq!(pid, 0x00, "second packet must be login_start");
        let mut disco = Vec::new();
        write_string(&mut disco, "srv test complete");
        sock.write_all(&encode_packet(0x00, &disco, None)).unwrap();
    });

    let result = ProtocolClient::connect_resolved(
        "play.example.org",
        25565,
        "Tester",
        offline_uuid("Tester"),
        2,
        Duration::from_secs(5),
        megu_proto::ProtocolVersion::V1_21_1,
        move |host, port| {
            // The injected `_minecraft._tcp` SRV answer redirects the socket.
            assert_eq!(host, "play.example.org");
            assert_eq!(port, 25565);
            Ok(vec![format!("127.0.0.1:{backend_port}").parse().unwrap()])
        },
        megu_client::online_auth::OnlineAuthOptions::default(),
    );
    assert!(result.is_err(), "mock server disconnects during login");
    server.join().unwrap();
}

#[test]
fn protocol777_login_config_play_keepalive_mock_server() {
    use megu_proto::{PacketDir, PacketPhase, ProtocolTable};

    // The 767 vs 777 KeepAlive split this test exercises end-to-end.
    let t767 = ProtocolTable::v767_builtin();
    let t777 = ProtocolTable::v777_builtin();
    let play = PacketPhase::Play;
    assert_eq!(
        t767.packet_id(play, PacketDir::Clientbound, "keep_alive"),
        Some(0x26)
    );
    assert_eq!(
        t777.packet_id(play, PacketDir::Clientbound, "keep_alive"),
        Some(0x2d)
    );
    assert_eq!(
        t767.packet_id(play, PacketDir::Serverbound, "keep_alive"),
        Some(0x18)
    );
    assert_eq!(
        t777.packet_id(play, PacketDir::Serverbound, "keep_alive"),
        Some(0x1c)
    );

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().unwrap().port();

    let server = thread::spawn(move || {
        let (mut sock, _) = listener.accept().expect("accept");
        sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();

        // Handshake: protocol 777, next_state login.
        let (pid, body) = read_mock_frame(&mut sock);
        assert_eq!(pid, 0x00);
        let mut r = WireReader::new(&body);
        assert_eq!(r.read_varint().unwrap(), 777);
        let _host = r.read_string(255).unwrap();
        let _ = r.take(2).unwrap();
        assert_eq!(r.read_varint().unwrap(), 2);

        // Login Start -> 26.3 Login Success: Game Profile
        // (uuid + username + empty property array) + session UUID.
        let (pid, _login) = read_mock_frame(&mut sock);
        assert_eq!(pid, 0x00);
        let mut ls = Vec::new();
        ls.extend_from_slice(&offline_uuid("Tester"));
        write_string(&mut ls, "Tester");
        write_varint(&mut ls, 0); // properties: 0
        ls.extend_from_slice(&[7u8; 16]); // session id
        sock.write_all(&encode_packet(0x02, &ls, None)).unwrap();
        let (pid, _) = read_mock_frame(&mut sock);
        assert_eq!(pid, 0x03, "login_acknowledged");

        // client_information (0x00) arrives first — vanilla's
        // login-finished announce — then Configuration keepalive (0x04)
        // -> echo on 0x04, then Finish Configuration (0x03) -> ack (0x03).
        let (pid, info) = read_mock_frame(&mut sock);
        assert_eq!(pid, 0x00, "client_information");
        // 26.3 client_information carries the extra particle_status VarInt.
        let mut r = WireReader::new(&info);
        let _locale = r.read_string(16).unwrap();
        let _view = r.read_u8().unwrap();
        let _chat = r.read_varint().unwrap();
        let _colors = r.read_u8().unwrap();
        let _skin = r.read_u8().unwrap();
        let _hand = r.read_varint().unwrap();
        let _filter = r.read_u8().unwrap();
        let _listings = r.read_u8().unwrap();
        assert_eq!(r.read_varint().unwrap(), 0, "particle_status present");

        let (pid, _) = read_mock_frame(&mut sock);
        assert_eq!(pid, 0x02, "custom_payload (minecraft:brand)");

        sock.write_all(&encode_packet(0x04, &42i64.to_be_bytes(), None))
            .unwrap();
        let (pid, ka) = read_mock_frame(&mut sock);
        assert_eq!(pid, 0x04);
        assert_eq!(ka, 42i64.to_be_bytes());

        sock.write_all(&encode_packet(0x03, &[], None)).unwrap();
        let (pid, _) = read_mock_frame(&mut sock);
        assert_eq!(pid, 0x03, "finish_configuration ack");

        // Play KeepAlive (s2c 0x2d / 45) -> c2s echo on 0x1c / 28.
        sock.write_all(&encode_packet(0x2d, &99i64.to_be_bytes(), None))
            .unwrap();
        let (pid, ka) = read_mock_frame(&mut sock);
        assert_eq!(pid, 0x1c, "777 c2s keep_alive id");
        assert_eq!(ka, 99i64.to_be_bytes());

        // 26.3 Synchronize Player Position (0x49): teleport id first, then
        // pos/velocity doubles, yaw/pitch, Int flags.
        let mut tp = Vec::new();
        write_varint(&mut tp, 7); // teleport id
        tp.extend_from_slice(&10.5f64.to_be_bytes());
        tp.extend_from_slice(&65.0f64.to_be_bytes());
        tp.extend_from_slice(&(-4.5f64).to_be_bytes());
        tp.extend_from_slice(&0.0f64.to_be_bytes()); // vx
        tp.extend_from_slice(&0.0f64.to_be_bytes()); // vy
        tp.extend_from_slice(&0.0f64.to_be_bytes()); // vz
        tp.extend_from_slice(&15.0f32.to_be_bytes()); // yaw
        tp.extend_from_slice(&(-5.0f32).to_be_bytes()); // pitch
        tp.extend_from_slice(&0i32.to_be_bytes()); // flags
        sock.write_all(&encode_packet(0x49, &tp, None)).unwrap();

        // 26.3 accept_teleportation (0x00) echoes the resulting pose.
        let (pid, ack) = read_mock_frame(&mut sock);
        assert_eq!(pid, 0x00, "accept_teleportation");
        let mut r = WireReader::new(&ack);
        assert_eq!(r.read_varint().unwrap(), 7);
        assert_eq!(r.read_f64().unwrap(), 10.5);
        assert_eq!(r.read_f64().unwrap(), 65.0);
        assert_eq!(r.read_f64().unwrap(), -4.5);
        assert_eq!(r.read_f32().unwrap(), 15.0);
        assert_eq!(r.read_f32().unwrap(), -5.0);
        // Vanilla follows with move_player_pos_rot (0x1f).
        let (pid, _pos_rot) = read_mock_frame(&mut sock);
        assert_eq!(pid, 0x1f, "move_player_pos_rot after accept_teleportation");

        // 26.3 player_input (c2s 0x2b / 43) is a single flag byte.
        let (pid, input) = read_mock_frame(&mut sock);
        assert_eq!(pid, 0x2b, "777 c2s player_input id");
        assert_eq!(input, vec![0x11], "forward + jump flag bits");
    });

    let (mut cli, report) = ProtocolClient::connect_for_version(
        "127.0.0.1",
        port,
        "Tester",
        offline_uuid("Tester"),
        2,
        Duration::from_secs(5),
        megu_proto::ProtocolVersion::V26_3,
    )
    .expect("777 connect");
    assert!(report.login_ok && report.config_ok);
    assert_eq!(cli.protocol_version.number(), 777);

    match cli.recv_play(Duration::from_secs(2)).unwrap().unwrap() {
        PlayEvent::KeepAlive(id) => {
            assert_eq!(id, 99);
            cli.send_keep_alive(id).unwrap();
        }
        other => panic!("expected KeepAlive, got {other:?}"),
    }
    match cli.recv_play(Duration::from_secs(2)).unwrap().unwrap() {
        PlayEvent::Teleport(tp) => {
            assert_eq!(tp.teleport_id, 7);
            assert_eq!((tp.x, tp.y, tp.z), (10.5, 65.0, -4.5));
            cli.send_accept_teleportation(
                tp.teleport_id,
                [tp.x, tp.y, tp.z],
                tp.yaw,
                tp.pitch,
                true,
            )
            .unwrap();
        }
        other => panic!("expected Teleport, got {other:?}"),
    }
    cli.send_player_input(0.0, 1.0, true, false).unwrap();
    server.join().unwrap();
}

#[test]
fn protocol_table_driven_ids_match_builtins() {
    use megu_proto::{PacketDir, PacketPhase, ProtocolTable};

    let t767 = ProtocolTable::v767_builtin();
    let t777 = ProtocolTable::v777_builtin();
    let play = PacketPhase::Play;
    // Table-driven resolution supplies the ids the client sends — the
    // version-divergent core set must differ where 26.3 remapped them.
    for name in [
        "keep_alive",
        "level_chunk_with_light",
        "player_position",
        "disconnect",
        "chunk_batch_start",
        "chunk_batch_finished",
        "light_update",
        "block_update",
        "section_blocks_update",
        "forget_level_chunk",
        "set_chunk_cache_center",
        "set_health",
        "respawn",
        "login",
        "ticking_state",
    ] {
        assert!(
            t767.packet_id(play, PacketDir::Clientbound, name).is_some(),
            "767 table missing s2c {name}"
        );
        assert!(
            t777.packet_id(play, PacketDir::Clientbound, name).is_some(),
            "777 table missing s2c {name}"
        );
    }
    for name in [
        "accept_teleportation",
        "chunk_batch_received",
        "keep_alive",
        "player_input",
        "move_player_pos",
        "move_player_pos_rot",
        // The passenger's movement packet: `LocalPlayer.tick` sends look only
        // while `isPassenger()`, because the mount owns the position.
        "move_player_rot",
    ] {
        assert!(
            t767.packet_id(play, PacketDir::Serverbound, name).is_some(),
            "767 table missing c2s {name}"
        );
        assert!(
            t777.packet_id(play, PacketDir::Serverbound, name).is_some(),
            "777 table missing c2s {name}"
        );
    }
    // The two ids this lane hinges on.
    assert_eq!(
        t777.packet_id(play, PacketDir::Serverbound, "player_input"),
        Some(0x2b)
    );
    assert_eq!(
        t767.packet_id(play, PacketDir::Serverbound, "player_input"),
        Some(0x26)
    );
}

/// Minimal `block_state_facts.bin` row: [flags, emission<<4|opacity,
/// sturdy u24le, reserved].
fn fact_row(flags: u8, emission: u8, opacity: u8, sturdy: u32) -> [u8; 6] {
    let sturdy = sturdy & 0x3f;
    [
        flags,
        emission << 4 | opacity,
        sturdy as u8,
        (sturdy >> 8) as u8,
        (sturdy >> 16) as u8,
        0,
    ]
}

#[test]
fn world_state_opens_version_dir_pack() {
    const FACT_IS_AIR: u8 = 1;
    const FACT_LIQUID: u8 = 1 << 1;
    const FACT_BLOCKS_MOTION: u8 = 1 << 2;
    const FACT_CAN_OCCLUDE: u8 = 1 << 3;
    const FACT_SOLID_RENDER: u8 = 1 << 4;
    const FACT_FLUID_EMPTY: u8 = 1 << 7;

    // A small custom 5-state pack proves `Registry::from_version_dir` drives
    // `WorldState::state_count` instead of the pinned STATE_COUNT.
    let dir = std::env::temp_dir().join(format!(
        "megu-client-vdir-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("blocks.json"),
        r#"[
            {"name": "air", "defaultState": 0, "minStateId": 0, "maxStateId": 0},
            {"name": "stone", "defaultState": 1, "minStateId": 1, "maxStateId": 1},
            {"name": "water", "defaultState": 2, "minStateId": 2, "maxStateId": 4}
        ]"#,
    )
    .unwrap();
    let facts: Vec<u8> = [
        fact_row(FACT_IS_AIR | FACT_FLUID_EMPTY, 0, 0, 0),
        fact_row(
            FACT_SOLID_RENDER | FACT_CAN_OCCLUDE | FACT_BLOCKS_MOTION,
            0,
            15,
            0x3f,
        ),
        fact_row(FACT_LIQUID, 0, 0, 0x3e),
        fact_row(FACT_LIQUID, 0, 0, 0x3e),
        fact_row(FACT_LIQUID, 0, 0, 0x3e),
    ]
    .concat();
    std::fs::write(dir.join("block_state_facts.bin"), facts).unwrap();

    let ws = WorldState::new_from_version_dir(
        DimensionMeta::default(),
        test_block_table(),
        &dir,
    )
    .expect("open custom version pack");
    assert!(ws.registry.is_some());
    assert_eq!(ws.state_count, 5, "pack state_count drives the bound");
    let _ = std::fs::remove_dir_all(&dir);

    // The pinned `assets/` directory is itself a valid version pack
    // (`*_1211` fallback names) — where it exists; a strict-public export
    // carries none of those generated files.
    let pinned_dir = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../assets"));
    if pinned_dir.join("blocks_1211.json").is_file() {
        let ws = WorldState::new_from_version_dir(
            DimensionMeta::default(),
            test_block_table(),
            pinned_dir,
        )
        .expect("open pinned assets as version pack");
        assert_eq!(ws.state_count, megu_kernel::STATE_COUNT as usize);
    } else {
        eprintln!("pinned assets absent (strict-public export); pack-open check skipped");
    }

    // A missing directory fails closed.
    assert!(WorldState::new_from_version_dir(
        DimensionMeta::default(),
        test_block_table(),
        Path::new("/nonexistent-megu-version-pack"),
    )
    .is_err());
}

// ---------------------------------------------------------------------------
// Lane H9: full 26.3 (777) mock-server-to-PNG render proof
// ---------------------------------------------------------------------------

/// Anonymous-NBT `{"text":"..."}` component — the same byte shape vanilla
/// writes for `system_chat`/`disconnect` reasons.
fn nbt_text_component(text: &str) -> Vec<u8> {
    let mut v = vec![10u8]; // TAG_Compound
    v.push(8); // TAG_String
    v.extend_from_slice(&4u16.to_be_bytes());
    v.extend_from_slice(b"text");
    v.extend_from_slice(&(text.len() as u16).to_be_bytes());
    v.extend_from_slice(text.as_bytes());
    v.push(0);
    v
}

// Mock 26.3 (protocol 777) server: Handshake -> Login -> Configuration ->
// Join Game -> `level_chunk_with_light` (record-array heightmaps + byte-array
// light masks) -> `block_update` -> `system_chat` -> `player_position`, then
// `forget_level_chunk` + play `disconnect`. All ids resolve through the
// builtin 777 `ProtocolTable` — nothing is hardcoded on either side.
#[test]
fn protocol777_chunk_blockupdate_chat_disconnect_render_e2e() {
    use megu_proto::{PacketDir, PacketPhase, ProtocolTable};

    let t777 = ProtocolTable::v777_builtin();
    let play = PacketPhase::Play;
    let s2c_play = |name: &'static str| {
        t777.packet_id(play, PacketDir::Clientbound, name).unwrap() as i32
    };
    // Version-divergent ids this test exercises end-to-end (verified against
    // the 26.3 reference implementation).
    assert_eq!(s2c_play("level_chunk_with_light"), 0x2e);
    assert_eq!(s2c_play("block_update"), 0x08);
    assert_eq!(s2c_play("forget_level_chunk"), 0x26);
    assert_eq!(s2c_play("system_chat"), 0x7c);
    assert_eq!(s2c_play("disconnect"), 0x20);
    assert_eq!(s2c_play("login"), 0x32);
    assert_eq!(s2c_play("player_position"), 0x49);

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().unwrap().port();

    let server = thread::spawn(move || {
        let t777 = ProtocolTable::v777_builtin();
        let cfg_phase = PacketPhase::Configuration;
        let play = PacketPhase::Play;
        let s2c_cfg = |name: &'static str| {
            t777.packet_id(cfg_phase, PacketDir::Clientbound, name).unwrap() as i32
        };
        let c2s_cfg = |name: &'static str| {
            t777.packet_id(cfg_phase, PacketDir::Serverbound, name).unwrap() as i32
        };
        let s2c_play = |name: &'static str| {
            t777.packet_id(play, PacketDir::Clientbound, name).unwrap() as i32
        };
        let c2s_play = |name: &'static str| {
            t777.packet_id(play, PacketDir::Serverbound, name).unwrap() as i32
        };

        let (mut sock, _) = listener.accept().expect("accept");
        sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let send = |sock: &mut std::net::TcpStream, pid: i32, body: &[u8]| {
            sock.write_all(&encode_packet(pid, body, None)).unwrap();
        };

        // Handshake: protocol 777, next_state login.
        let (pid, body) = read_mock_frame(&mut sock);
        assert_eq!(pid, 0x00);
        let mut r = WireReader::new(&body);
        assert_eq!(r.read_varint().unwrap(), 777);
        let _host = r.read_string(255).unwrap();
        let _ = r.take(2).unwrap();
        assert_eq!(r.read_varint().unwrap(), 2);

        // Login Start -> 26.3 Login Success: Game Profile + session UUID.
        let (pid, _login) = read_mock_frame(&mut sock);
        assert_eq!(pid, 0x00);
        let mut ls = Vec::new();
        ls.extend_from_slice(&offline_uuid("Tester"));
        write_string(&mut ls, "Tester");
        write_varint(&mut ls, 0); // properties: 0
        ls.extend_from_slice(&[7u8; 16]); // session id
        send(&mut sock, 0x02, &ls);
        let (pid, _) = read_mock_frame(&mut sock);
        assert_eq!(pid, 0x03, "login_acknowledged");

        // client_information leads the configuration phase (vanilla's
        // login-finished announce), then keep_alive -> echo, then
        // select_known_packs -> response, then finish_configuration -> ack.
        let (pid, _info) = read_mock_frame(&mut sock);
        assert_eq!(pid, c2s_cfg("client_information"));
        let (pid, _brand) = read_mock_frame(&mut sock);
        assert_eq!(pid, c2s_cfg("custom_payload"));

        send(&mut sock, s2c_cfg("keep_alive"), &42i64.to_be_bytes());
        let (pid, ka) = read_mock_frame(&mut sock);
        assert_eq!(pid, c2s_cfg("keep_alive"));
        assert_eq!(ka, 42i64.to_be_bytes());

        let mut packs = Vec::new();
        write_varint(&mut packs, 0);
        send(&mut sock, s2c_cfg("select_known_packs"), &packs);
        let (pid, _packs) = read_mock_frame(&mut sock);
        assert_eq!(pid, c2s_cfg("select_known_packs"));

        send(&mut sock, s2c_cfg("finish_configuration"), &[]);
        let (pid, _) = read_mock_frame(&mut sock);
        assert_eq!(pid, c2s_cfg("finish_configuration"));

        // Play login (Join Game): entity 11, one overworld level, spawn info
        // in the 26.3 VarInt-game-mode + sea_level form.
        let mut jg = Vec::new();
        jg.extend_from_slice(&11i32.to_be_bytes()); // entity id
        jg.push(0); // hardcore
        write_varint(&mut jg, 1); // 1 level
        write_string(&mut jg, "minecraft:overworld");
        write_varint(&mut jg, 20); // max players
        write_varint(&mut jg, 8); // chunk radius
        write_varint(&mut jg, 8); // simulation distance
        jg.push(0); // reduced debug
        jg.push(0); // show death screen
        jg.push(0); // limited crafting
        write_varint(&mut jg, 0); // dimension_type id
        write_string(&mut jg, "minecraft:overworld");
        jg.extend_from_slice(&0i64.to_be_bytes()); // hashed seed
        write_varint(&mut jg, 0); // game mode: survival
        write_varint(&mut jg, 0); // previous game mode: undefined
        jg.push(0); // debug
        jg.push(0); // flat
        jg.push(0); // last death location: absent
        write_varint(&mut jg, 0); // portal cooldown
        write_varint(&mut jg, 63); // sea level
        jg.push(0); // online_mode (offline)
        jg.push(0); // enforces secure chat
        send(&mut sock, s2c_play("login"), &jg);

        // Chunk stream: center -> batch start -> chunk -> batch finished.
        let mut center = Vec::new();
        write_varint(&mut center, 0);
        write_varint(&mut center, 0);
        send(&mut sock, s2c_play("set_chunk_cache_center"), &center);
        send(&mut sock, s2c_play("chunk_batch_start"), &[]);
        send(
            &mut sock,
            s2c_play("level_chunk_with_light"),
            &build_777_chunk_packet(0, 0, 24),
        );
        let mut fin = Vec::new();
        write_varint(&mut fin, 1); // batch size 1
        send(&mut sock, s2c_play("chunk_batch_finished"), &fin);
        let (pid, cbr) = read_mock_frame(&mut sock);
        assert_eq!(pid, c2s_play("chunk_batch_received"));
        assert_eq!(WireReader::new(&cbr).read_f32().unwrap(), 30.0);

        // block_update: stone -> (5,2,5), then a system_chat component.
        let mut bu = Vec::new();
        bu.extend_from_slice(&pack_position([5, 2, 5]).to_be_bytes());
        write_varint(&mut bu, 1); // state: stone
        send(&mut sock, s2c_play("block_update"), &bu);

        let mut chat = nbt_text_component("welcome to 26.3");
        chat.push(0); // overlay = false
        send(&mut sock, s2c_play("system_chat"), &chat);

        // 26.3 player_position: teleport id, pos, velocity, yaw/pitch, Int flags.
        let mut tp = Vec::new();
        write_varint(&mut tp, 7);
        tp.extend_from_slice(&8.5f64.to_be_bytes());
        tp.extend_from_slice(&4.38f64.to_be_bytes());
        tp.extend_from_slice(&8.5f64.to_be_bytes());
        tp.extend_from_slice(&0.0f64.to_be_bytes());
        tp.extend_from_slice(&0.0f64.to_be_bytes());
        tp.extend_from_slice(&0.0f64.to_be_bytes());
        tp.extend_from_slice(&0.0f32.to_be_bytes()); // yaw
        tp.extend_from_slice(&0.0f32.to_be_bytes()); // pitch
        tp.extend_from_slice(&0i32.to_be_bytes()); // flags
        send(&mut sock, s2c_play("player_position"), &tp);

        // accept_teleportation echoes the pose; move_player_pos_rot follows.
        let (pid, ack) = read_mock_frame(&mut sock);
        assert_eq!(pid, c2s_play("accept_teleportation"));
        let mut r = WireReader::new(&ack);
        assert_eq!(r.read_varint().unwrap(), 7);
        assert_eq!(r.read_f64().unwrap(), 8.5);
        let (pid, _pos_rot) = read_mock_frame(&mut sock);
        assert_eq!(pid, c2s_play("move_player_pos_rot"));

        // forget_level_chunk drops (0,0), then a play-phase disconnect.
        send(
            &mut sock,
            s2c_play("forget_level_chunk"),
            &0i64.to_be_bytes(),
        );
        send(
            &mut sock,
            s2c_play("disconnect"),
            &nbt_text_component("26.3 session complete"),
        );
    });

    let (mut cli, report) = ProtocolClient::connect_for_version(
        "127.0.0.1",
        port,
        "Tester",
        offline_uuid("Tester"),
        2,
        Duration::from_secs(5),
        megu_proto::ProtocolVersion::V26_3,
    )
    .expect("777 connect");
    assert!(report.login_ok && report.config_ok);
    assert_eq!(cli.protocol_version.number(), 777);

    // Phase A: join -> chunk -> block update -> chat -> teleport.
    let mut world: Option<WorldState> = None;
    let mut teleported = false;
    let mut saw_chat = false;
    while !teleported {
        match cli
            .recv_play(Duration::from_secs(5))
            .unwrap()
            .expect("server must keep sending")
        {
            PlayEvent::JoinGame {
                entity_id,
                dimension,
                ..
            } => {
                assert_eq!(entity_id, 11);
                assert_eq!(dimension.section_count(), 24);
                world = Some(WorldState::new(dimension, test_block_table()));
            }
            PlayEvent::ChunkBatchStart | PlayEvent::SetCenterChunk { .. } => {}
            PlayEvent::ChunkData(chunk) => {
                assert_eq!((chunk.cx, chunk.cz), (0, 0));
                assert_eq!(chunk.sections.len(), 24);
                world
                    .as_mut()
                    .unwrap()
                    .apply_chunk(*chunk)
                    .expect("apply 777 chunk");
            }
            PlayEvent::ChunkBatchFinished(size) => {
                assert_eq!(size, 1);
                cli.send_chunk_batch_received(30.0).unwrap();
            }
            PlayEvent::BlockUpdate { pos, state_id } => {
                assert_eq!(pos, [5, 2, 5]);
                world.as_mut().unwrap().apply_block_update(pos, state_id).unwrap();
            }
            PlayEvent::SystemChat { text, overlay } => {
                assert_eq!(text, "welcome to 26.3");
                assert!(!overlay);
                saw_chat = true;
            }
            PlayEvent::Teleport(tp) => {
                assert_eq!(tp.teleport_id, 7);
                cli.send_accept_teleportation(
                    tp.teleport_id,
                    [tp.x, tp.y, tp.z],
                    tp.yaw,
                    tp.pitch,
                    true,
                )
                .unwrap();
                teleported = true;
            }
            other => panic!("unexpected play event: {other:?}"),
        }
    }
    assert!(saw_chat);

    // The block update landed inside the decoded 777 chunk.
    let world = world.as_mut().unwrap();
    assert_eq!(world.chunks_decoded, 1);
    assert_eq!(world.block_updates, 1);
    assert_eq!(world.get_block_state(5, 0, 5), Some(1));
    assert_eq!(world.get_block_state(5, 1, 5), Some(80));
    assert_eq!(world.get_block_state(5, 2, 5), Some(1), "block_update applied");

    // Mesh through client-port and render a verified non-blank PNG.
    world
        .rebuild_dirty_bounded(64, [8.5, 4.0, 8.5])
        .expect("rebuild dirty");
    assert!(world.metrics.packed_vertices > 0);
    let frame =
        render::render_frame(world, [8.5, 6.0, 8.5], 0.0, 35.0, 160, 90).expect("render frame");
    assert!(frame.stats.triangles_drawn > 0);
    assert!(frame.stats.pixels_shaded > 0);
    let png = frame.encode_png();
    assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n", "PNG signature");
    assert_eq!(&png[12..16], b"IHDR");
    let mut idat = Vec::new();
    let mut pos = 8usize;
    let mut saw_iend = false;
    while pos + 12 <= png.len() {
        let len = u32::from_be_bytes(png[pos..pos + 4].try_into().unwrap()) as usize;
        let tag = &png[pos + 4..pos + 8];
        if tag == b"IDAT" {
            idat.extend_from_slice(&png[pos + 8..pos + 8 + len]);
        } else if tag == b"IEND" {
            saw_iend = true;
            break;
        }
        pos += 12 + len;
    }
    assert!(!idat.is_empty() && saw_iend);
    let stride = 160 * 3 + 1;
    let raw_pixels = zlib_decompress(&idat, stride * 90 + 64).expect("inflate IDAT");
    let mut distinct = std::collections::HashSet::new();
    for row in raw_pixels.chunks_exact(stride) {
        for px in row[1..].as_chunks::<3>().0 {
            distinct.insert([px[0], px[1], px[2]]);
        }
    }
    assert!(
        distinct.len() > 8,
        "777-rendered frame must not be a flat fill"
    );

    // Phase B: forget_level_chunk unloads the column, disconnect ends play.
    let mut unloaded = false;
    loop {
        match cli
            .recv_play(Duration::from_secs(5))
            .unwrap()
            .expect("server must keep sending")
        {
            PlayEvent::UnloadChunk { cx, cz } => {
                assert_eq!((cx, cz), (0, 0));
                world.unload_chunk(cx, cz);
                unloaded = true;
            }
            PlayEvent::Disconnect(msg) => {
                assert_eq!(msg, "26.3 session complete");
                break;
            }
            other => panic!("unexpected play event: {other:?}"),
        }
    }
    assert!(unloaded);
    assert_eq!(world.chunks_unloaded, 1);
    assert_eq!(world.get_block_state(5, 0, 5), None);

    server.join().unwrap();
}

// ---------------------------------------------------------------------------
// --ping server-list status query (Handshake -> Status -> Ping/Pong)
// ---------------------------------------------------------------------------

use megu_client::protocol::{ping_server_resolved, ServerStatusPing};

/// What the mock status server does with the client's Ping Request payload.
#[derive(Clone, Copy)]
enum MockPong {
    /// Echo the nonce back (correct server behavior).
    Echo,
    /// Echo nonce + 1 — the client must reject the mismatched pong.
    Corrupt,
}

/// Spawn a loopback server answering exactly one status ping with `json`,
/// asserting the handshake carries `expect_protocol`, `expect_host`, and
/// `expect_handshake_port` (`None` = the bound port the client dialed) with
/// `next_state = 1` (Status). Returns the bound port for the resolver plus
/// the thread handle.
fn spawn_status_server(
    expect_protocol: i32,
    expect_host: &str,
    expect_handshake_port: Option<u16>,
    json: String,
    pong: MockPong,
) -> (u16, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind status mock");
    let bound_port = listener.local_addr().unwrap().port();
    let expect_host = expect_host.to_string();
    let handle = thread::spawn(move || {
        let expect_port = expect_handshake_port.unwrap_or(bound_port);
        let (mut sock, _) = listener.accept().expect("accept status ping");
        sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();

        // Handshake: expected protocol + ORIGINAL host/port, next_state 1.
        let (pid, body) = read_mock_frame(&mut sock);
        assert_eq!(pid, 0x00, "first packet must be handshake");
        let mut r = WireReader::new(&body);
        assert_eq!(r.read_varint().unwrap(), expect_protocol);
        assert_eq!(r.read_string(255).unwrap(), expect_host);
        let mut raw_port = [0u8; 2];
        raw_port.copy_from_slice(r.take(2).unwrap());
        assert_eq!(u16::from_be_bytes(raw_port), expect_port);
        assert_eq!(r.read_varint().unwrap(), 1, "next_state must be Status");

        // Status Request (0x00, empty) -> Status Response (0x00, JSON).
        let (pid, body) = read_mock_frame(&mut sock);
        assert_eq!(pid, 0x00, "status_request");
        assert!(body.is_empty(), "status_request carries no payload");
        let mut resp = Vec::new();
        write_string(&mut resp, &json);
        sock.write_all(&encode_packet(0x00, &resp, None)).unwrap();

        // Ping Request (0x01, i64) -> Pong (0x01, echoed or corrupted nonce).
        let (pid, body) = read_mock_frame(&mut sock);
        assert_eq!(pid, 0x01, "ping_request");
        let mut r = WireReader::new(&body);
        let nonce = r.read_i64().unwrap();
        let echoed = match pong {
            MockPong::Echo => nonce,
            MockPong::Corrupt => nonce.wrapping_add(1),
        };
        sock.write_all(&encode_packet(0x01, &echoed.to_be_bytes(), None))
            .unwrap();
    });
    (bound_port, handle)
}

/// Status JSON with a player hover sample and a component-shaped MOTD;
/// `favicon` toggles whether the icon field is sent at all.
fn status_json(protocol: i64, name: &str, favicon: bool) -> String {
    let favicon_field = if favicon {
        ",\"favicon\":\"data:image/png;base64,iVBORw0KGgoAAAANS=\""
    } else {
        ""
    };
    format!(
        "{{\"version\":{{\"name\":\"{name}\",\"protocol\":{protocol}}},\
         \"players\":{{\"max\":20,\"online\":2,\
         \"sample\":[{{\"name\":\"Steve\",\"id\":\"00000000-0000-0000-0000-000000000001\"}},\
         {{\"name\":\"Alex\",\"id\":\"00000000-0000-0000-0000-000000000002\"}}]}},\
         \"description\":{{\"text\":\"Hello \",\"extra\":[{{\"text\":\"World\"}}]}}{favicon_field}}}"
    )
}

fn loopback_resolver(
    port: u16,
) -> impl FnOnce(&str, u16) -> Result<Vec<std::net::SocketAddr>, String> {
    move |_, _| Ok(vec![format!("127.0.0.1:{port}").parse().unwrap()])
}

/// The full status exchange works identically on 767 and 777: version,
/// players + hover sample, component MOTD flattening, favicon detection,
/// and a measured round trip — while the mock asserts the handshake's
/// protocol, host, port, and `next_state = 1`.
#[test]
fn ping_status_mock_server_both_protocol_versions() {
    for (version, protocol, label) in [
        (
            megu_proto::ProtocolVersion::V1_21_1,
            767i64,
            "megu 1.21.1",
        ),
        (
            megu_proto::ProtocolVersion::V26_3,
            777i64,
            "megu 26.3",
        ),
    ] {
        let json = status_json(protocol, label, true);
        let (port, server) =
            spawn_status_server(protocol as i32, "127.0.0.1", None, json, MockPong::Echo);

        let status: ServerStatusPing =
            ping_server_resolved("127.0.0.1", port, version, Duration::from_secs(5), loopback_resolver(port))
                .expect("status ping failed");
        assert_eq!(status.host, "127.0.0.1");
        assert_eq!(status.port, port);
        assert_eq!(status.resolved_addr, format!("127.0.0.1:{port}").parse().unwrap());
        assert_eq!(status.version_name, label);
        assert_eq!(status.protocol, protocol);
        assert!(status.protocol_match);
        assert_eq!(status.requested_protocol, protocol as i32);
        assert_eq!(status.players_online, 2);
        assert_eq!(status.players_max, 20);
        assert_eq!(status.player_sample, vec!["Steve", "Alex"]);
        assert_eq!(status.motd, "Hello World");
        assert!(status.has_favicon);
        assert!(status.rtt_ms >= 0.0);

        // Human output stays jargon-free; JSON output round-trips the fields.
        let human = status.to_human();
        assert!(human.contains(label), "human output missing version: {human}");
        assert!(human.contains("2 / 20"), "human output missing players: {human}");
        assert!(human.contains("Hello World"), "human output missing motd: {human}");
        assert!(human.contains("ms"), "human output missing latency: {human}");
        assert!(human.contains("present"), "human output missing icon: {human}");
        let json_out = status.to_json();
        assert!(json_out.contains("\"protocol\":767") || json_out.contains("\"protocol\":777"));
        assert!(json_out.contains("\"protocol_match\":true"));
        assert!(json_out.contains("\"player_sample\":[\"Steve\",\"Alex\"]"));

        server.join().unwrap();
    }
}

/// A `_minecraft._tcp` redirect moves the socket to the backend, but the
/// Handshake still carries the ORIGINAL host and the default port — the
/// vanilla ServerNameResolver rule — proven without live DNS.
#[test]
fn ping_srv_redirect_preserves_original_host_in_handshake() {
    let json = status_json(767, "backend", false);
    let (backend_port, server) =
        spawn_status_server(767, "play.example.org", Some(25565), json, MockPong::Echo);

    let status = ping_server_resolved(
        "play.example.org",
        25565,
        megu_proto::ProtocolVersion::V1_21_1,
        Duration::from_secs(5),
        move |host, port| {
            // The injected SRV answer redirects the socket to the backend.
            assert_eq!(host, "play.example.org");
            assert_eq!(port, 25565);
            Ok(vec![format!("127.0.0.1:{backend_port}").parse().unwrap()])
        },
    )
    .expect("SRV-redirected status ping failed");
    assert_eq!(status.host, "play.example.org");
    assert_eq!(status.port, 25565);
    assert_eq!(
        status.resolved_addr,
        format!("127.0.0.1:{backend_port}").parse().unwrap()
    );
    assert!(!status.has_favicon);
    server.join().unwrap();
}

/// A pong echoing a different nonce is a hard error, not a silent pass.
#[test]
fn ping_rejects_mismatched_pong_nonce() {
    let json = status_json(777, "megu 26.3", true);
    let (port, server) =
        spawn_status_server(777, "127.0.0.1", None, json, MockPong::Corrupt);

    let err = ping_server_resolved(
        "127.0.0.1",
        port,
        megu_proto::ProtocolVersion::V26_3,
        Duration::from_secs(5),
        loopback_resolver(port),
    )
    .expect_err("corrupted pong must fail the ping");
    assert!(err.contains("pong"), "unexpected error: {err}");
    server.join().unwrap();
}

/// A server reporting a different protocol than the one the Handshake
/// offered is surfaced cleanly via `protocol_match`.
#[test]
fn ping_reports_protocol_mismatch() {
    // Client handshakes 777; the server reports protocol 767 in its JSON.
    let json = status_json(767, "actually-a-767-server", false);
    let (port, server) =
        spawn_status_server(777, "127.0.0.1", None, json, MockPong::Echo);

    let status = ping_server_resolved(
        "127.0.0.1",
        port,
        megu_proto::ProtocolVersion::V26_3,
        Duration::from_secs(5),
        loopback_resolver(port),
    )
    .expect("mismatched-protocol ping still answers");
    assert_eq!(status.protocol, 767);
    assert_eq!(status.requested_protocol, 777);
    assert!(!status.protocol_match);
    assert!(status.to_human().contains("you asked for 777"));
    assert!(status.to_json().contains("\"protocol_match\":false"));
    server.join().unwrap();
}

/// `--ping` parses `host[:port]` like the other server flags, honors
/// `--mc-version` and `--json`, and counts as a session action.
#[test]
fn cli_ping_flag_parses_and_marks_session_action() {
    let cfg = parse_args(&["--ping", "play.example.org"]).unwrap();
    assert_eq!(cfg.ping.as_deref(), Some("play.example.org"));
    assert!(cfg.wants_session_action());
    let (host, port) = parse_host_port(cfg.ping.as_deref().unwrap(), cfg.port).unwrap();
    assert_eq!((host.as_str(), port), ("play.example.org", 25565));

    let cfg = parse_args(&[
        "--ping",
        "play.example.org:25570",
        "--mc-version",
        "26.3",
        "--json",
    ])
    .unwrap();
    assert_eq!(cfg.mc_version.number(), 777);
    assert!(cfg.json_summary);
    let (host, port) = parse_host_port(cfg.ping.as_deref().unwrap(), cfg.port).unwrap();
    assert_eq!((host.as_str(), port), ("play.example.org", 25570));

    // `--ping` honors an explicit `--port` default like the other flags.
    let cfg = parse_args(&["--ping", "play.example.org", "--port", "25999"]).unwrap();
    let (_, port) = parse_host_port(cfg.ping.as_deref().unwrap(), cfg.port).unwrap();
    assert_eq!(port, 25999);

    // Inline `--ping=host:port` works too, and a missing value is an error.
    let cfg = parse_args(&["--ping=example.org:1234"]).unwrap();
    assert_eq!(cfg.ping.as_deref(), Some("example.org:1234"));
    assert!(parse_args(&["--ping"]).is_err());
}

// ---------------------------------------------------------------------------
// Lane: death & respawn vertical loop (Protocol 767)
// ---------------------------------------------------------------------------

/// `client_command` encode: the death screen's `PERFORM_RESPAWN` is a
/// single VarInt `0` body under the canonical packet name.
#[test]
fn client_command_perform_respawn_wire_bytes() {
    let (name, payload) = megu_client::protocol::encode_client_command(0);
    assert_eq!(name, "client_command");
    assert_eq!(payload, vec![0x00], "PERFORM_RESPAWN is VarInt action 0");
    let (name, payload) = megu_client::protocol::encode_client_command(1);
    assert_eq!(name, "client_command");
    assert_eq!(payload, vec![0x01], "REQUEST_STATS is VarInt action 1");
}

/// Death-tracker unit coverage on decoded events (no socket):
/// `JoinGame.hardcore` seeds the flag, `player_combat_kill` and the
/// `set_health(<=0)` fallback mark death, `respawn`/`set_health(>0)`
/// clear it, and `set_experience` feeds the Score line.
#[test]
fn death_loop_state_tracks_kill_health_and_recovery() {
    use megu_client::session::DeathLoopState;

    let mut death = DeathLoopState::default();
    assert!(!death.is_dead());

    death.apply(&PlayEvent::JoinGame {
        entity_id: 11,
        dimension: DimensionMeta::default(),
        hardcore: false,
        game_mode: 0,
    });
    assert!(!death.hardcore());

    death.apply(&PlayEvent::SetExperience {
        bar: 0.5,
        level: 12,
        total: 340,
    });
    assert_eq!(death.score(), 340);

    // Fallback path first: a zero-health update with no kill packet in
    // sight still marks the player dead (showDeathMessages-off servers).
    death.apply(&PlayEvent::SetHealth {
        health: 0.0,
        food: 19,
        saturation: 4.5,
    });
    assert!(death.is_dead(), "set_health(0.0) must mark death");
    assert!(death.cause_message().is_none());
    assert!(death.can_request_respawn());

    // The kill packet enriches the state: victim id + plain-text cause.
    let mut kill_nbt = vec![10u8]; // TAG_Compound
    kill_nbt.push(8); // TAG_String
    kill_nbt.extend_from_slice(&4u16.to_be_bytes());
    kill_nbt.extend_from_slice(b"text");
    let msg = "Tester was slain by Creeper";
    kill_nbt.extend_from_slice(&(msg.len() as u16).to_be_bytes());
    kill_nbt.extend_from_slice(msg.as_bytes());
    kill_nbt.push(0);
    death.apply(&PlayEvent::PlayerCombatKill {
        player_id: 11,
        message_nbt: kill_nbt,
    });
    assert!(death.is_dead());
    assert_eq!(death.killed_entity_id(), Some(11));
    assert_eq!(death.cause_message(), Some(msg));

    death.note_respawn_sent();
    assert!(death.respawn_pending());
    assert!(!death.can_request_respawn());
    assert_eq!(death.respawn_requests(), 1);

    // Recovery via respawn clears everything.
    death.apply(&PlayEvent::Respawn {
        dimension: DimensionMeta::default(),
        game_mode: 0,
    });
    assert!(!death.is_dead());
    assert!(!death.respawn_pending());
    assert!(death.cause_message().is_none());

    // ...and via positive health without a respawn packet.
    death.apply(&PlayEvent::SetHealth {
        health: 0.0,
        food: 19,
        saturation: 4.5,
    });
    assert!(death.is_dead());
    death.apply(&PlayEvent::SetHealth {
        health: 20.0,
        food: 20,
        saturation: 5.0,
    });
    assert!(!death.is_dead(), "positive health clears death");

    // Hardcore join: respawn is never legitimate.
    death.apply(&PlayEvent::JoinGame {
        entity_id: 11,
        dimension: DimensionMeta::default(),
        hardcore: true,
        game_mode: 0,
    });
    death.apply(&PlayEvent::SetHealth {
        health: 0.0,
        food: 20,
        saturation: 5.0,
    });
    assert!(death.is_dead());
    assert!(!death.can_request_respawn(), "hardcore never respawns");
}

/// Mock 767 server running the whole death loop on the wire: play
/// `login` -> `set_experience` -> `set_health(0.0)` ->
/// `player_combat_kill` (0x3c, anonymous-NBT message) <- client's
/// `client_command` (0x09, VarInt 0) -> `respawn` (0x47) ->
/// `set_health(20.0)`. Packet ids come from the builtin 767 table —
/// `0x3b` is `player_combat_enter` (empty body); the kill packet is
/// `0x3c`.
#[test]
fn protocol767_death_respawn_loop_mock_server() {
    use megu_client::session::DeathLoopState;
    use megu_proto::{PacketDir, PacketPhase, ProtocolTable};

    let t767 = ProtocolTable::v767_builtin();
    let s2c = |name: &'static str| {
        t767
            .packet_id(PacketPhase::Play, PacketDir::Clientbound, name)
            .unwrap() as i32
    };
    let c2s = |name: &'static str| {
        t767
            .packet_id(PacketPhase::Play, PacketDir::Serverbound, name)
            .unwrap() as i32
    };
    let login_pid = s2c("login");
    let kill_pid = s2c("player_combat_kill");
    let respawn_pid = s2c("respawn");
    let set_xp_pid = s2c("set_experience");
    let set_health_pid = s2c("set_health");
    let disconnect_pid = s2c("disconnect");
    let client_command_pid = c2s("client_command");
    assert_eq!(login_pid, 0x2b);
    assert_eq!(s2c("player_combat_enter"), 0x3b);
    assert_eq!(kill_pid, 0x3c);
    assert_eq!(respawn_pid, 0x47);
    assert_eq!(set_xp_pid, 0x5c);
    assert_eq!(set_health_pid, 0x5d);
    assert_eq!(client_command_pid, 0x09);

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().unwrap().port();

    let server = thread::spawn(move || {
        let (mut sock, _) = listener.accept().expect("accept");
        sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let send = |sock: &mut std::net::TcpStream, pid: i32, body: &[u8]| {
            sock.write_all(&encode_packet(pid, body, None)).unwrap();
        };

        // Handshake + Login Start -> Login Success -> Login Ack.
        let (pid, _) = read_mock_frame(&mut sock);
        assert_eq!(pid, 0x00);
        let (pid, _) = read_mock_frame(&mut sock);
        assert_eq!(pid, 0x00);
        let mut ls = Vec::new();
        ls.extend_from_slice(&offline_uuid("Tester"));
        write_string(&mut ls, "Tester");
        write_varint(&mut ls, 0);
        ls.push(0);
        send(&mut sock, 0x02, &ls);
        let (pid, _) = read_mock_frame(&mut sock);
        assert_eq!(pid, 0x03);

        // Configuration: client_information first (vanilla's
        // login-finished announce), then keep_alive echo, known_packs,
        // finish ack.
        let (pid, _) = read_mock_frame(&mut sock);
        assert_eq!(pid, 0x00); // client_information
        let (pid, _) = read_mock_frame(&mut sock);
        assert_eq!(pid, 0x02); // custom_payload (minecraft:brand)
        send(&mut sock, 0x04, &42i64.to_be_bytes());
        let (pid, ka) = read_mock_frame(&mut sock);
        assert_eq!(pid, 0x04);
        assert_eq!(ka, 42i64.to_be_bytes());
        let mut kp = Vec::new();
        write_varint(&mut kp, 0);
        send(&mut sock, 0x0e, &kp);
        let (pid, _) = read_mock_frame(&mut sock);
        assert_eq!(pid, 0x07); // select_known_packs
        send(&mut sock, 0x03, &[]);
        let (pid, _) = read_mock_frame(&mut sock);
        assert_eq!(pid, 0x03); // finish_configuration ack

        // Play login (0x2b): entity 11, non-hardcore, one overworld.
        let mut jg = Vec::new();
        jg.extend_from_slice(&11i32.to_be_bytes());
        jg.push(0); // hardcore = false
        write_varint(&mut jg, 1);
        write_string(&mut jg, "minecraft:overworld");
        write_varint(&mut jg, 20); // max players
        write_varint(&mut jg, 8); // view distance
        write_varint(&mut jg, 8); // simulation distance
        jg.push(0); // reduced debug
        jg.push(0); // show death screen
        jg.push(0); // limited crafting
        write_varint(&mut jg, 0); // dimension type id
        write_string(&mut jg, "minecraft:overworld");
        jg.extend_from_slice(&0i64.to_be_bytes()); // hashed seed
        jg.push(1); // game mode: creative
        jg.push(0); // previous game mode
        jg.push(0); // debug
        jg.push(0); // flat
        jg.push(0); // last death location absent
        write_varint(&mut jg, 0); // portal cooldown
        jg.push(0); // enforces secure chat
        send(&mut sock, login_pid, &jg);

        // XP total 340 (the death screen's Score line).
        let mut xp = Vec::new();
        xp.extend_from_slice(&0.5f32.to_be_bytes());
        write_varint(&mut xp, 12); // level
        write_varint(&mut xp, 340); // total
        send(&mut sock, set_xp_pid, &xp);

        // Lethal set_health first (the showDeathMessages-off fallback),
        // then the kill packet with the death message.
        let mut sh = Vec::new();
        sh.extend_from_slice(&0.0f32.to_be_bytes());
        write_varint(&mut sh, 19); // food
        sh.extend_from_slice(&4.5f32.to_be_bytes());
        send(&mut sock, set_health_pid, &sh);

        let mut kill = Vec::new();
        write_varint(&mut kill, 11); // victim entity id
        kill.extend_from_slice(&nbt_text_component("Tester was slain by Creeper"));
        send(&mut sock, kill_pid, &kill);

        // The client answers the death screen's Respawn with
        // `client_command` 0x09 carrying VarInt action 0.
        let (pid, body) = read_mock_frame(&mut sock);
        assert_eq!(pid, client_command_pid, "expected client_command 0x09");
        assert_eq!(body, vec![0x00], "PERFORM_RESPAWN is VarInt action 0");

        // Recovery: respawn into overworld + full health.
        let mut rs = Vec::new();
        write_varint(&mut rs, 0); // dimension type id
        write_string(&mut rs, "minecraft:overworld");
        rs.extend_from_slice(&0i64.to_be_bytes()); // hashed seed
        rs.push(2); // game mode: adventure
        rs.push(1); // previous game mode: creative
        rs.push(0); // debug
        rs.push(0); // flat
        rs.push(0); // last death location absent
        write_varint(&mut rs, 0); // portal cooldown
        rs.push(0); // data kept: none
        send(&mut sock, respawn_pid, &rs);

        let mut hp = Vec::new();
        hp.extend_from_slice(&20.0f32.to_be_bytes());
        write_varint(&mut hp, 20);
        hp.extend_from_slice(&5.0f32.to_be_bytes());
        send(&mut sock, set_health_pid, &hp);

        send(&mut sock, disconnect_pid, &nbt_text_component("bye"));
    });

    let (mut cli, report) = ProtocolClient::connect(
        "127.0.0.1",
        port,
        "Tester",
        offline_uuid("Tester"),
        2,
        Duration::from_secs(5),
    )
    .expect("connect");
    assert!(report.login_ok && report.config_ok);

    let mut death = DeathLoopState::default();
    let mut phase = 0u8; // 0 login, 1 dead, 2 kill seen, 3 recovered
    while phase < 3 {
        let event = cli
            .recv_play(Duration::from_secs(5))
            .unwrap()
            .expect("mock server keeps sending");
        death.apply(&event);
        match event {
            PlayEvent::JoinGame {
                entity_id,
                hardcore,
                ..
            } => {
                assert_eq!(entity_id, 11);
                assert!(!hardcore);
                assert_eq!(cli.game_mode, Some(1));
                assert!(!cli.show_death_screen);
                assert!(cli
                    .send_container_click(0, 0, 0, 0, 0, &[(0, &[0][..]); 129], &[0])
                    .is_err());
                assert!(!death.is_dead());
            }
            PlayEvent::SetExperience { total, .. } => {
                assert_eq!(total, 340);
                assert_eq!(death.score(), 340);
            }
            PlayEvent::SetHealth { health, .. } => {
                if health <= 0.0 {
                    // Fallback fired before the kill packet arrived.
                    assert!(death.is_dead());
                    assert!(death.cause_message().is_none());
                    phase = 1;
                } else {
                    assert!(!death.is_dead(), "positive health clears death");
                    assert!(!death.respawn_pending());
                    phase = 3;
                }
            }
            PlayEvent::PlayerCombatKill {
                player_id,
                message_nbt,
            } => {
                assert_eq!(phase, 1, "kill lands after set_health(0)");
                assert_eq!(player_id, 11);
                assert!(death.is_dead());
                assert_eq!(
                    death.cause_message(),
                    Some("Tester was slain by Creeper")
                );
                assert_eq!(death.killed_entity_id(), Some(11));
                // NBT bytes themselves also decode standalone.
                let text = WireReader::new(&message_nbt)
                    .read_nbt()
                    .unwrap()
                    .extract_text();
                assert_eq!(text, "Tester was slain by Creeper");
                // Respawn click: dead + non-hardcore + nothing pending.
                assert!(death.can_request_respawn());
                cli.send_perform_respawn().unwrap();
                death.note_respawn_sent();
                assert!(death.respawn_pending());
                assert_eq!(death.respawn_requests(), 1);
                phase = 2;
            }
            PlayEvent::Respawn { .. } => {
                assert_eq!(phase, 2);
                assert_eq!(cli.game_mode, Some(2));
                assert!(!cli.show_death_screen);
                assert!(!death.is_dead(), "respawn packet clears death");
            }
            other => panic!("unexpected play event: {other:?}"),
        }
    }
    server.join().unwrap();
}

/// The configuration-phase `client_information` carries the caller's
/// `ClientInformationOptions` — the same fields vanilla's options screens
/// own — on the very first packet after login, matching vanilla's
/// login-finished announce.
#[test]
fn configuration_client_information_carries_ui_options() {
    use megu_client::protocol::ClientInformationOptions;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().unwrap().port();

    let server = thread::spawn(move || {
        let (mut sock, _) = listener.accept().expect("accept");
        sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();

        let read_pkt = |s: &mut std::net::TcpStream| -> (i32, Vec<u8>) {
            let mut len = 0u32;
            for i in 0..5 {
                let mut b = [0u8; 1];
                s.read_exact(&mut b).unwrap();
                len |= u32::from(b[0] & 0x7f) << (7 * i);
                if b[0] & 0x80 == 0 {
                    break;
                }
            }
            let mut body = vec![0u8; len as usize];
            s.read_exact(&mut body).unwrap();
            decode_packet_body(&body, None).unwrap()
        };

        // Handshake + Login Start.
        let (pid, _) = read_pkt(&mut sock);
        assert_eq!(pid, 0x00);
        let (pid, _) = read_pkt(&mut sock);
        assert_eq!(pid, 0x00);

        // Login Success (0x02): uuid + name + 0 properties + online=false.
        let mut ls = Vec::new();
        ls.extend_from_slice(&offline_uuid("Tester"));
        write_string(&mut ls, "Tester");
        write_varint(&mut ls, 0);
        ls.push(0);
        sock.write_all(&encode_packet(0x02, &ls, None)).unwrap();

        // Login Ack (0x03), then the eager client_information (0x00).
        let (pid, _) = read_pkt(&mut sock);
        assert_eq!(pid, 0x03);
        let (pid, info) = read_pkt(&mut sock);
        assert_eq!(pid, 0x00, "client_information leads configuration");

        let mut r = WireReader::new(&info);
        assert_eq!(r.read_string(16).unwrap(), "ja_jp");
        assert_eq!(r.read_u8().unwrap(), 5, "view distance");
        assert_eq!(
            r.read_varint().unwrap(),
            1,
            "chat visibility: commands only"
        );
        assert_eq!(r.read_u8().unwrap(), 0, "chat colors off");
        assert_eq!(r.read_u8().unwrap(), 0x05, "skin parts mask");
        assert_eq!(r.read_varint().unwrap(), 0, "main hand: left");
        assert_eq!(r.read_u8().unwrap(), 0, "text filtering off");
        assert_eq!(r.read_u8().unwrap(), 0, "server listings off");

        let (pid, _) = read_pkt(&mut sock);
        assert_eq!(pid, 0x02, "custom_payload (minecraft:brand)");

        // Finish the configuration phase so connect() returns.
        let mut kp = Vec::new();
        write_varint(&mut kp, 0);
        sock.write_all(&encode_packet(0x0e, &kp, None)).unwrap();
        let (pid, _) = read_pkt(&mut sock);
        assert_eq!(pid, 0x07);
        sock.write_all(&encode_packet(0x03, &[], None)).unwrap();
        let (pid, _) = read_pkt(&mut sock);
        assert_eq!(pid, 0x03);
    });

    let info = ClientInformationOptions {
        language: "ja_jp".to_string(),
        chat_visibility: 1,
        chat_colors: false,
        skin_parts: 0x05,
        main_hand: 0,
        allow_server_listings: false,
    };
    let (cli, report) = ProtocolClient::connect_resolved_with_info(
        "127.0.0.1",
        port,
        "Tester",
        offline_uuid("Tester"),
        5,
        Duration::from_secs(5),
        megu_proto::ProtocolVersion::V1_21_1,
        move |h, p| Ok(vec![format!("{h}:{p}").parse().unwrap()]),
        megu_client::protocol::OnlineAuthOptions::default(),
        info,
    )
    .expect("connect with custom client_information");
    assert!(report.login_ok && report.config_ok);
    drop(cli);
    server.join().unwrap();
}

#[test]
fn max_fps_monitor_mode_round_trips_and_uses_safe_os_refresh_hz_without_forcing_vsync() {
    use megu_client::render::{
        millihertz_to_safe_hz, resolve_monitor_refresh_hz, RenderConfig,
        DEFAULT_MONITOR_REFRESH_HZ,
    };
    use megu_client::settings::{ClientSettings, MAX_FPS_MATCH_MONITOR};

    assert_eq!(millihertz_to_safe_hz(0), None);
    assert_eq!(millihertz_to_safe_hz(23_000), None);
    assert_eq!(millihertz_to_safe_hz(1_001_000), None);
    assert_eq!(millihertz_to_safe_hz(59_940), Some(60));
    assert_eq!(millihertz_to_safe_hz(143_998), Some(144));
    assert_eq!(millihertz_to_safe_hz(165_000), Some(165));
    assert_eq!(millihertz_to_safe_hz(239_970), Some(240));
    assert_eq!(millihertz_to_safe_hz(360_000), Some(360));
    assert_eq!(resolve_monitor_refresh_hz(None), DEFAULT_MONITOR_REFRESH_HZ);
    assert_eq!(
        resolve_monitor_refresh_hz(Some(0)),
        DEFAULT_MONITOR_REFRESH_HZ
    );
    assert_eq!(resolve_monitor_refresh_hz(Some(144)), 144);

    let settings = ClientSettings {
        vsync: false,
        max_fps: Some(MAX_FPS_MATCH_MONITOR),
        ..ClientSettings::default()
    };
    let toml = settings.to_toml();
    assert!(toml.contains("max_fps = \"monitor\""), "got:\n{toml}");
    let (parsed, warnings) = ClientSettings::from_toml(&toml);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(parsed.max_fps, Some(MAX_FPS_MATCH_MONITOR));
    assert!(
        !parsed.vsync,
        "Match Monitor must never silently force VSync ON"
    );

    let cfg = RenderConfig::from_settings(&parsed);
    assert!(!cfg.vsync);
    assert_eq!(cfg.effective_fps_cap_for_monitor(true, Some(165)), 165);
    assert_eq!(
        cfg.effective_fps_cap_for_monitor(true, None),
        DEFAULT_MONITOR_REFRESH_HZ
    );
    assert_eq!(
        cfg.effective_fps_cap_for_monitor(false, Some(165)),
        u32::from(cfg.background_fps_limit)
    );

    let mut uncapped_vsync_on = parsed;
    uncapped_vsync_on.vsync = true;
    uncapped_vsync_on.max_fps = None;
    let uncapped_cfg = RenderConfig::from_settings(&uncapped_vsync_on);
    assert!(
        uncapped_cfg.vsync,
        "Unlimited must never silently force VSync OFF"
    );
    assert_eq!(uncapped_cfg.effective_fps_cap_for_monitor(true, Some(165)), 0);
}
