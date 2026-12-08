#!/usr/bin/env python3
"""Regression tests for the Protocol 767 source-of-truth auditor."""

from contextlib import redirect_stderr, redirect_stdout
import importlib.util
import io
import json
from pathlib import Path
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("v767_total_parity_audit", ROOT / "tools/v767_total_parity_audit.py")
AUDIT = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(AUDIT)


def write(root, relative, text):
    target = root / relative
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(text, encoding="utf-8")


def fixture(root, *, duplicate_packet=False, commented_handler=False):
    packets = [
        '(PacketPhase::Play, PacketDir::Serverbound, "chat", 0x01)',
        '(PacketPhase::Play, PacketDir::Clientbound, "ping", 0x02)',
    ]
    if duplicate_packet:
        packets.append('(PacketPhase::Play, PacketDir::Serverbound, "conflict", 0x01)')
    write(root, "proto/src/data_v767.rs", "\n".join([
        'static V767_PACKETS: [(PacketPhase, PacketDir, &str, u32); '
        + str(len(packets)) + '] = [' + ', '.join(packets) + '];',
        'static V767_BLOCKS: [&str; 2] = ["minecraft:air", "minecraft:stone"];',
        'static V767_ITEMS: [&str; 2] = ["minecraft:air", "minecraft:stone"];',
        'static V767_ENTITY_TYPES: [&str; 1] = ["minecraft:allay"];',
        'static V767_MENUS: [&str; 1] = ["minecraft:generic_9x1"];',
        'static V767_COMPONENTS: [&str; 1] = ["minecraft:custom_data"];',
    ]))
    write(root, "proto/src/table.rs", '''
        table.insert_registry("minecraft:block", Registry::from_dense_names(&V767_BLOCKS));
        table.insert_registry("minecraft:item", Registry::from_dense_names(&V767_ITEMS));
    ''')
    write(root, "assets/blocks_1211.json", json.dumps([
        {"id": 0, "name": "air"}, {"id": 1, "name": "stone"},
    ]))
    write(root, "assets/block_states_1211.json", json.dumps({"blocks": [
        ["minecraft:air", 0, 1], ["minecraft:stone", 1, 1],
    ]}))
    write(root, "src/menus_and_items.rs", '''
        use megu_proto::V767_ITEMS as ITEM_NAMES;
    ''')
    write(root, "src/entity_registry.rs", '''
        static ENTITY_REGISTRY_1211: [EntitySpec; 1] = [
            entity_spec_1211!(0, "allay", 1, 2, 3)
        ];
    ''')
    write(root, "client-port/src/entity_rig.rs", '''
        const ENTITY_IDS: [&str; 1] = ["minecraft:allay"];
    ''')
    write(root, "client-ui/src/container_screen.rs", '''
        const VANILLA_MENU_COUNT: usize = 1;
        static ALL_VANILLA_MENUS: [MenuScreenSchema; VANILLA_MENU_COUNT] = [
            chest_schema(0, "minecraft:generic_9x1", 1, &SLOTS),
        ];
    ''')
    if commented_handler:
        server_code = '''
            fn handle_inner() {
                match pid {
                    // 0x01 => { handle_chat(); },
                    /* nested /* 0x01 => { handle_chat(); } */ */
                    _ => {}
                }
            }
            // fn emit() { send_packet(socket, 0x02, vec![]); }
            #[cfg(test)]
            fn test_emit() { send_packet(socket, 0x02, vec![]); }
            const COMMENT: &str = "send_packet(socket, 0x02, vec![])";
        '''
        client_code = '''
            // self.send_named(PacketPhase::Play, "chat", &payload);
            /* self.s2c_name(PacketPhase::Play, pid).as_deref() == Some("ping") */
            #[cfg(test)]
            fn test() { self.send_named(PacketPhase::Play, "chat", &payload); }
        '''
    else:
        server_code = '''
            fn handle_inner() {
                let (pid, body) = match rx.next(&mut sock) {
                    RxOut::Frame(pid, body) => (pid, body),
                    RxOut::Closed => return,
                };
                match pid { 0x01 => { handle_chat(); }, _ => {} }
                emit();
            }
            fn emit() { send_packet(socket, 0x02, vec![]); }
        '''
        client_code = '''
            fn send() { self.send_named(PacketPhase::Play, "chat", &payload); }
            fn receive() {
                if self.s2c_name(PacketPhase::Play, pid).as_deref() == Some("ping") {
                    decode_ping(body);
                }
            }
        '''
    write(root, "src/play_protocol.rs", server_code)
    write(root, "client-app/src/protocol.rs", client_code)


class AuthorityTests(unittest.TestCase):
    def test_real_repository_tables_have_no_registry_corruption(self):
        packets, registries = AUDIT.parse_authority(ROOT)
        self.assertEqual(AUDIT.validate_authority(packets, registries), [])
        # 224 rows: 2 handshake + 2 status + 11 login + 25 configuration +
        # 182 play. The configuration block is 8 serverbound + 17 clientbound as
        # the 1.21.1 template defines it; the two rows this table used to carry
        # were not vanilla packets (`1d3a3a2a2`).
        self.assertEqual(len(packets), 224)
        self.assertEqual({name: len(rows) for name, rows in registries.items()}, {
            "block": 1060, "item": 1333, "entity_type": 130,
            "menu": 25, "data_component_type": 57,
        })

    def test_duplicate_packet_id_fails_closed(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            fixture(root, duplicate_packet=True)
            report = AUDIT.audit(root)
            self.assertTrue(any("duplicate packet ID" in issue for issue in report["integrity_errors"]))
            with redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
                self.assertEqual(AUDIT.main(["--root", str(root), "--verify-registry-integrity"]), 1)

    def test_duplicate_registry_name_and_bad_length_fail_closed(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            fixture(root)
            file = root / "proto/src/data_v767.rs"
            source = file.read_text(encoding="utf-8")
            file.write_text(source.replace('"minecraft:stone"];', '"minecraft:air"];', 1), encoding="utf-8")
            packets, registries = AUDIT.parse_authority(root)
            self.assertTrue(any("duplicate name" in error for error in AUDIT.validate_authority(packets, registries)))
            file.write_text(source.replace('V767_ITEMS: [&str; 2]', 'V767_ITEMS: [&str; 3]'), encoding="utf-8")
            with self.assertRaises(AUDIT.AuditError):
                AUDIT.parse_authority(root)

    def test_commented_and_test_only_handlers_never_count(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            fixture(root, commented_handler=True)
            report = AUDIT.audit(root)
            sb = report["tables"]["Play/Serverbound"]
            cb = report["tables"]["Play/Clientbound"]
            self.assertEqual((sb["server_covered"], sb["client_covered"]), (0, 0))
            self.assertEqual((cb["server_covered"], cb["client_covered"]), (0, 0))

    def test_real_handlers_and_client_codec_count(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            fixture(root)
            report = AUDIT.audit(root)
            self.assertEqual(report["integrity_errors"], [])
            self.assertEqual(report["asset_errors"], [])
            for direction in ("Serverbound", "Clientbound"):
                table = report["tables"][f"Play/{direction}"]
                self.assertEqual((table["server_covered"], table["client_covered"], table["gap_count"]), (1, 1, 0))
            output = io.StringIO()
            with redirect_stdout(output):
                self.assertEqual(AUDIT.main(["--root", str(root), "--json", "--verify-registry-integrity"]), 0)
            self.assertEqual(json.loads(output.getvalue())["tables"]["Play/Clientbound"]["gap_count"], 0)

    def test_a_guarded_arm_is_a_decoded_packet(self):
        """`Some("x") if cond =>` decodes `x`; the guard is not a non-arm."""
        source = '''
            fn decode_play_event(&mut self, pid: i32, body: &[u8]) {
                match self.s2c_name(PacketPhase::Play, pid).as_deref() {
                    Some("ping") if !self.wire_26x() => { decode_ping(body); }
                    Some("bundle_delimiter") | Some("pong") => { decode_id(body); }
                    Some(name) => { decode_extended_play_event(name, body); }
                    _ => {}
                }
            }
        '''
        _, receives = AUDIT._client_packets(source)
        self.assertEqual(receives, {("Play", "ping"), ("Play", "bundle_delimiter"),
                                    ("Play", "pong")})

    def test_the_play_family_dispatch_arms_are_decoded_packets(self):
        """`decode_extended_play_event` owns no arms; its families do."""
        source = '''
            fn decode_play_event(&mut self, pid: i32, body: &[u8]) {
                match self.s2c_name(PacketPhase::Play, pid).as_deref() {
                    Some(name) => { decode_extended_play_event(name, body); }
                    _ => {}
                }
            }
            pub fn decode_extended_play_event(name: &str, body: &[u8]) -> Result<Option<PlayEvent>, String> {
                let mut r = WireReader::new(body);
                if let Some(event) = decode_world_play_event(name, &mut r)? { return Ok(Some(event)); }
                decode_hud_play_event(name, &mut r)
            }
            fn decode_world_play_event(name: &str, r: &mut WireReader<'_>) -> Result<Option<PlayEvent>, String> {
                Ok(Some(match name {
                    "block_changed_ack" => PlayEvent::BlockAcknowledged,
                    "explode" => PlayEvent::Explode,
                    _ => return Ok(None),
                }))
            }
            fn decode_hud_play_event(name: &str, r: &mut WireReader<'_>) -> Result<Option<PlayEvent>, String> {
                Ok(Some(match name {
                    "set_action_bar_text" => PlayEvent::ActionBar,
                    _ => return Ok(None),
                }))
            }
        '''
        _, receives = AUDIT._client_packets(source)
        self.assertEqual(receives, {("Play", "block_changed_ack"), ("Play", "explode"),
                                    ("Play", "set_action_bar_text")})

    def test_the_retired_entities_table_is_reported_not_scored_as_zero(self):
        """A moved anchor has to fail loudly, not read as 0% client coverage."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            fixture(root)
            write(root, "client-port/src/entity_rig.rs", '''
                const ENTITIES: [(&str, f32, f32); 1] = [("minecraft:allay", 1.0, 2.0)];
            ''')
            report = AUDIT.audit(root)
            self.assertTrue(any("ENTITY_IDS" in error for error in report["asset_errors"]))
            self.assertEqual(report["tables"]["minecraft:entity_type"]["client_covered"], 0)
            with redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
                self.assertEqual(AUDIT.main(["--root", str(root), "--verify-registry-integrity"]), 1)

    def test_the_real_client_decodes_almost_every_clientbound_play_packet(self):
        """The rule has to see the family decoders the client really uses.

        Pinning a floor, not the count: the two families without a shape owner
        (`commands`, `update_recipes`) are meant to be closed by later lanes.
        The shape this replaced read 19/124 (15.32%) because it followed neither
        `decode_extended_play_event`'s dispatch nor the guarded arms.
        """
        table = AUDIT.audit(ROOT)["tables"]["Play/Clientbound"]
        self.assertGreaterEqual(table["client_percent"], 95.0)
        missing = {entry["name"] for entry in table["missing_client"]}
        self.assertLessEqual(missing, {"commands", "update_recipes"})

    def test_rust_raw_strings_and_nested_comments_are_not_code(self):
        source = '''
            const A: &str = r###"send_packet(s, 0x02, p)"###;
            /* a /* send_packet(s, 0x02, p) */ end */
            #[cfg(test)] mod test { fn emit() { send_packet(s, 0x02, p); } }
            #[cfg(not(test))] fn emit() { send_packet(s, 0x03, p); }
        '''
        self.assertNotIn("0x02", AUDIT.rust_code(source))
        self.assertEqual(AUDIT._send_ids(source), {3})

    def test_nested_socket_expression_and_nested_payload_are_detected(self):
        source = '''
            fn deliver() {
                send_packet(
                    &mut peer.sock.lock().unwrap_or_else(|error| error.into_inner()),
                    0x05,
                    ack(seq),
                );
                send_packet(&mut sock, 0x09, vec![1, (2 + 3) as u8]);
                send_packet(&mut sock, dynamic_id, vec![]);
                // send_packet(&mut sock, 0x0f, vec![]);
                #[cfg(test)] fn bogus() { send_packet(&mut sock, 0x10, vec![]); }
            }
        '''
        self.assertEqual(AUDIT._send_ids(source), {5, 9})

    def emission(self, text, phase="Play", producer=False, consts=None):
        ids, _ = AUDIT._emission_ids(
            AUDIT.rust_code(text), phase, consts or {}, producer)
        return {number for _, number in ids}

    def test_packet_tuple_sinks_are_detected(self):
        source = '''
            fn seen(eid: i64) {
                broadcast_seen(eid, |_c| (0x70, entity_teleport(eid)));
                fanout_in(audience, |_| (0x08, body.clone()));
                broadcast(-1, move |_c| (0x75, pk.clone()));
                (*id, *payload) = match (pos, rot) {
                    (true, true) => (0x2f, move_pos_rot(eid)),
                    (true, false) => (0x2e, move_pos(eid)),
                    _ => return,
                };
            }
        '''
        self.assertEqual(self.emission(source), {0x08, 0x2e, 0x2f, 0x70, 0x75})

    def test_non_packet_tuples_and_patterns_are_rejected(self):
        source = '''
            fn data(inv: &mut Map, frame: &mut Frame) {
                inv.insert(k, (908, c - 1, Vec::new()));
                specs.push((0, "allay", 0.35));
                queue.insert(36 + held_slot, (908, cnt - 1, _hc));
                if let Some((0x1e, b)) = frame.next() { handle(b); }
                match packet {
                    Some((0x5e, body)) => deliver(body),
                    _ => {}
                }
                let (id, body) = produce();
                (x, y) = swapped;
            }
        '''
        self.assertEqual(self.emission(source), set())

    def test_frame_write_varint_and_send_closure_forms(self):
        source = '''
            const CLIENTBOUND_COMMANDS: i64 = 0x11;
            fn emit(sock: &mut TcpStream, targets: &[i32]) {
                let framed = frame(0x6d, &payload);
                write_raw_frame(sock, &framed);
                let mut body = Vec::new();
                write_varint(&mut body, 0x27);
                write_varint(&mut body, 512);
                send_packet(sock, i64::from(CLIENTBOUND_COMMANDS), commands_payload(level));
                let send_to = |packet: i64, payload: &Vec<u8>| -> usize {
                    let mut n = 0;
                    for e in targets { let _ = send_packet(sock, packet, payload.clone()); n += 1; }
                    n
                };
                send_to(0x0f, &vec![1u8]);
                let pkt_id: i64 = match mode { "title" => 0x65, _ => 0x4c };
                send_to(pkt_id, &payload);
            }
        '''
        expected = {0x0f, 0x11, 0x27, 0x4c, 0x65, 0x6d}
        self.assertEqual(
            self.emission(source, consts={"CLIENTBOUND_COMMANDS": 0x11}),
            expected)
        # The const-declared packet id also resolves through the crate table.
        self.assertEqual(self.emission(source) - {0x11}, expected - {0x11})

    def test_uncalled_and_dead_helpers_do_not_count(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            fixture(root)
            write(root, "src/extra.rs", '''
                pub fn dead_emit(s: &mut TcpStream) { send_packet(s, 0x18, vec![]); }
                #[allow(dead_code)]
                fn live_encode() -> (i64, Vec<u8>) { (0x19, Vec::new()) }
                fn caller(c: &Client) { broadcast(-1, |_c| live_encode()); }
            ''')
            write(root, "src/play_protocol.rs", '''
                fn handle_inner() {
                    let (pid, body) = match rx.next(&mut sock) {
                        RxOut::Frame(pid, body) => (pid, body),
                        RxOut::Closed => return,
                    };
                    match pid { 0x01 => { handle_chat(); }, _ => {} }
                    caller(&me);
                }
            ''')
            packets, _registries = AUDIT.parse_authority(root)
            c2s, sent = AUDIT._server_packets(
                root, AUDIT._read_expanded(root, "src/play_protocol.rs"),
                AUDIT._module_consts(root), AUDIT._clientbound_tables(packets))
            self.assertEqual(c2s, {("Play", 0x01)})
            self.assertIn(("Play", 0x19), sent)
            self.assertNotIn(("Play", 0x18), sent)

    def test_unknown_natural_spawn_dispatch_entity_is_rejected(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            fixture(root)
            write(root, "src/natural_spawner.rs", '''
                fn from_id(id: &str) -> Option<Self> {
                    Some(match id {
                        "minecraft:unlisted_entity" => Self::Unknown,
                        _ => return None,
                    })
                }
            ''')
            report = AUDIT.audit(root)
            self.assertTrue(any("unknown entity type" in error for error in report["asset_errors"]))
            with redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
                self.assertEqual(AUDIT.main(["--root", str(root), "--verify-registry-integrity"]), 1)


CONSUMER = '''
    fn consume(sock: &mut TcpStream) {
        let (pid, b) = match rx.next(sock) {
            RxOut::Frame(pid, b) => (pid, b),
            RxOut::Closed => return,
            RxOut::Idle => continue,
        };
        match pid {
            0x01 => handle_chat(&b),
            0x02 => handle_move(&b),
            0x0e if b.len() >= 6 => click(&b),
            id if id == i64::from(SERVERBOUND_COMMAND_SUGGESTION) => suggest(&b),
            _ => {}
        }
    }
'''


class ServerScannerTests(unittest.TestCase):
    """The serverbound and menu scanners must see the real dispatch, and only it."""

    def serverbound(self, source, consts=None):
        return {number for _phase, number in
                AUDIT._serverbound_evidence(AUDIT.rust_code(source), consts or {})}

    def test_dispatch_arms_are_handlers_and_removing_one_drops_it(self):
        self.assertEqual(self.serverbound(CONSUMER, {"SERVERBOUND_COMMAND_SUGGESTION": 0x0b}),
                         {0x01, 0x02, 0x0e, 0x0b})
        # Fail-closed: the arm the audit counted is the arm that has to exist.
        without = CONSUMER.replace("            0x02 => handle_move(&b),\n", "")
        self.assertEqual(self.serverbound(without, {"SERVERBOUND_COMMAND_SUGGESTION": 0x0b}),
                         {0x01, 0x0e, 0x0b})

    def test_an_id_that_no_frame_reader_produced_is_not_a_handler(self):
        source = '''
            fn send_status(pid: i64) {
                match pid { 0x01 => respond(), _ => {} }
            }
        '''
        self.assertEqual(self.serverbound(source), set())

    def test_a_poll_result_that_names_one_frame_is_a_handler(self):
        source = '''
            fn exchange(sock: &mut TcpStream) {
                match config_next_frame(sock) {
                    ConfigPoll::Frame(0x03) => return true,
                    ConfigPoll::Frame(0x07) => break,
                    ConfigPoll::Frame(id) => continue,
                    ConfigPoll::Abort => return false,
                }
            }
        '''
        self.assertEqual(self.serverbound(source), {0x03, 0x07})

    def test_the_pre_play_pipeline_fails_loudly_when_it_moves(self):
        source = '''
            fn negotiate(mut s: TcpStream) {
                let (id, hs) = read_preplay_frame(&mut s, deadline, None, &mut rate)?;
                if id != 0 { return None; }
            }
        '''
        code = AUDIT.rust_code(source)
        with self.assertRaises(AUDIT.AuditError):
            AUDIT._preplay_regions(code, AUDIT._crate_functions(code))

    def test_the_pre_play_regions_split_handshake_status_and_login(self):
        source = '''
            fn negotiate(mut s: TcpStream) -> Option<Session> {
                let (id, hs) = read_preplay_frame(&mut s, deadline, None, &mut rate)?;
                if id != 0 { return None; }
                let (protocol, next) = handshake_parts(&hs)?;
                if next == 1 {
                    if let Some((0, _)) = read_preplay_frame(&mut s, deadline, None, &mut rate) { reply(); }
                    if let Some((1, ping)) = read_preplay_frame(&mut s, deadline, None, &mut rate) { pong(ping); }
                    return None;
                }
                if next != 2 { return None; }
                let (lid, lbody) = read_preplay_frame(&mut s, deadline, None, &mut rate)?;
                if lid != 0 { return None; }
                match read_preplay_frame(&mut s, deadline, compression, &mut rate) {
                    Some((3, _)) => {}
                    _ => return None,
                }
                let cfg = load_config_packets();
                None
            }
        '''
        code = AUDIT.rust_code(source)
        handshake, status, login = AUDIT._preplay_regions(code, AUDIT._crate_functions(code))
        self.assertEqual(AUDIT._frame_id_patterns(handshake), set())
        self.assertRegex(handshake, r'if id != 0')
        self.assertEqual(AUDIT._frame_id_patterns(status), {0, 1})
        self.assertEqual(AUDIT._frame_id_patterns(login), {3})
        self.assertRegex(login, r'lid != 0')

    def test_the_included_session_file_is_read_as_compiled(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            write(root, "src/play_protocol.rs", '''
                include!("play_protocol_session.rs");
                fn handle_inner(s: TcpStream) { run_play_session(session); }
            ''')
            write(root, "src/play_protocol_session.rs", CONSUMER)
            module = AUDIT._read_expanded(root, "src/play_protocol.rs")
            self.assertIn("handle_chat", module)
            found = AUDIT._serverbound_evidence(
                AUDIT.rust_code(module), {"SERVERBOUND_COMMAND_SUGGESTION": 0x0b})
            self.assertIn(("Play", 0x01), found)
            # A file read without its includes sees none of that dispatch.
            alone = AUDIT.rust_code((root / "src/play_protocol.rs").read_text())
            self.assertEqual(AUDIT._serverbound_evidence(alone, {}), set())

    def test_an_exclusive_id_lands_in_the_phase_whose_table_defines_it(self):
        tables = {"Login": {0x00, 0x01, 0x02, 0x03, 0x04, 0x05},
                  "Play": {0x00, 0x01, 0x02, 0x3d},
                  "Configuration": {0x00, 0x01}}
        # `disconnect_cleanup_with_login` is named for the login guard it holds
        # but runs in play; 0x3d only exists in the play table.
        self.assertEqual(AUDIT._owner_phase("Login", 0x3d, tables), "Play")
        # 0x01 exists in every table, so the name's phase stands.
        self.assertEqual(AUDIT._owner_phase("Login", 0x01, tables), "Login")
        # An id no table defines keeps the hint rather than inventing a phase.
        self.assertEqual(AUDIT._owner_phase("Play", 0x7f, tables), "Play")

    def test_the_cached_broadcast_closure_sends_its_first_argument(self):
        source = '''
            fn run(mode: &str, targets: &[i32], sock: &mut TcpStream) {
                let send_to = |packet: i64, payload: &[u8]| -> usize {
                    let mut n = 0;
                    for e in targets { let _ = send_broadcast_frame(sock, &mut None, packet, payload); n += 1; }
                    n
                };
                send_to(0x66, &times);
                let pkt_id: i64 = match mode { "title" => 0x65, "subtitle" => 0x63, _ => 0x4c };
                send_to(pkt_id, &payload);
            }
        '''
        ids, _names = AUDIT._emission_ids(AUDIT.rust_code(source), "Play", {}, False)
        self.assertEqual({number for _phase, number in ids}, {0x66, 0x65, 0x63, 0x4c})

    def test_the_fanout_helpers_name_the_packet_behind_their_routing(self):
        source = '''
            fn leave(me_eid: i32, uuid: &[u8; 16]) {
                let p = player_info_remove_pkt(&[uuid]);
                broadcast_packet(me_eid, 0x3d, &p);
                broadcast_seen_packet(me_eid, 0x5b, &equipment);
            }
        '''
        ids, _names = AUDIT._emission_ids(AUDIT.rust_code(source), "Play", {}, False)
        self.assertEqual({number for _phase, number in ids}, {0x3d, 0x5b})

    def menus(self, items, consts=None):
        """Server menu evidence for one `menus_and_items.rs` body."""
        code = AUDIT.rust_code(items)
        return (AUDIT._menu_provider_ids(code, consts or {})
                | AUDIT._open_screen_ids(code, AUDIT._crate_functions(code),
                                         0x33, consts or {}))

    def test_the_open_screen_menu_type_varint_is_the_menu_evidence(self):
        items = '''
            const MENU_TYPE_GENERIC_9X3: i64 = 2;
            impl BlockMenu {
                fn menu_type(self) -> i64 {
                    match self {
                        Self::Chest { wide: true } => 5,
                        Self::Chest { wide: false } => MENU_TYPE_GENERIC_9X3,
                    }
                }
            }
            fn write_open_chest(s: &mut TcpStream, menu: BlockMenu) {
                let mut p = Vec::new();
                write_varint(&mut p, 1);
                write_varint(&mut p, menu.menu_type());
                let _ = send_packet(s, 0x33, p);
            }
        '''
        self.assertEqual(self.menus(items, consts={"MENU_TYPE_GENERIC_9X3": 2}), {2, 5})
        # Fail-closed: without the menu-type write the frame carries no menu.
        without = items.replace("            write_varint(&mut p, menu.menu_type());\n", "")
        self.assertEqual(self.menus(without, consts={"MENU_TYPE_GENERIC_9X3": 2}), set())

    def test_an_inline_menu_kind_is_evidence_for_that_menu(self):
        items = '''
            fn open_table(s: &mut TcpStream) {
                let mut p = Vec::new();
                write_varint(&mut p, 3);
                write_varint(&mut p, 12);
                let _ = send_packet(s, 0x33, p);
            }
        '''
        self.assertEqual(self.menus(items), {12})
        # A varint that is not sent as open_screen is not a menu.
        self.assertEqual(self.menus(items.replace("send_packet(s, 0x33, p)",
                                                  "send_packet(s, 0x13, p)")), set())

    def test_a_menu_provider_pair_is_evidence_whatever_its_title_expr(self):
        items = '''
            impl LiveMenu {
                fn screen(&self) -> (i64, &'static str) {
                    match self {
                        Self::Anvil(_) => (8, "Repair & Name"),
                        Self::Merchant(eid, _) => {
                            let traders = live_traders(eid);
                            (19, if traders { "Wandering Trader" } else { "Villager" })
                        }
                    }
                }
            }
        '''
        self.assertEqual(self.menus(items), {8, 19})

    def test_the_real_repository_server_gaps_are_the_known_set(self):
        """Coverage is pinned: closing a gap is a deliberate edit here.

        Every entry below was checked against `src/`: none is a scanner blind
        spot any more. A gap closing without this list changing means the audit
        invented evidence; a new gap means production stopped emitting a packet.
        """
        report = AUDIT.audit(ROOT)
        missing = {name: [entry["name"] for entry in table["missing_server"]]
                   for name, table in report["tables"].items()}
        self.assertEqual(missing["Play/Serverbound"], [])
        self.assertEqual(missing["Status/Serverbound"], [])
        self.assertEqual(missing["Handshake/Serverbound"], [])
        self.assertEqual(missing["Login/Serverbound"], [])
        self.assertEqual(missing["Login/Clientbound"], [])
        self.assertEqual(missing["Configuration/Serverbound"], [])
        self.assertEqual(missing["Configuration/Clientbound"], [])
        self.assertEqual(missing["Play/Clientbound"], [])
        self.assertEqual(missing["minecraft:item"], [])
        self.assertEqual(missing["minecraft:menu"], [])

    def test_missing_item_names_reexport_fails_closed(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            fixture(root)
            write(root, "src/menus_and_items.rs", '''
                // use megu_proto::V767_ITEMS as ITEM_NAMES;
            ''')
            report = AUDIT.audit(root)
            self.assertEqual(report["tables"]["minecraft:item"]["server_covered"], 0)
            self.assertTrue(any("ITEM_NAMES" in error for error in report["asset_errors"]))
            with redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
                self.assertEqual(AUDIT.main(["--root", str(root), "--verify-registry-integrity"]), 1)

    def test_absent_block_assets_skip_clean_room_while_half_pair_fails_closed(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            fixture(root)
            (root / "assets/blocks_1211.json").unlink()
            # Half-generated pair must still fail closed.
            with redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
                self.assertEqual(AUDIT.main(["--root", str(root), "--verify-registry-integrity"]), 1)
            # Clean-room checkout with neither gitignored local output passes.
            (root / "assets/block_states_1211.json").unlink()
            with redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
                self.assertEqual(AUDIT.main(["--root", str(root), "--verify-registry-integrity"]), 0)


if __name__ == "__main__":
    unittest.main()
