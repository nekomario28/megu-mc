#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Play-state wire round-trip coverage ratchet (protocol 767).

Fails closed when a play packet gains production codecs on both sides of the
wire without a matching round-trip registration in
``src/tests/play_wire_roundtrip_tests.rs``. The audit is grep-level by design:

* the 767 packet table (``proto/src/data_v767.rs``) enumerates every play
  packet name, direction and id;
* the client's ``pub fn encode_*`` bodies name the serverbound packet they
  emit, and the ``"name" =>`` arms inside ``decode_play_event`` /
  ``decode_extended_play_event`` name the clientbound packets the client
  decodes;
* the server's ``decode_*`` / ``play_c2s_*`` functions (plus the explicit
  ``HANDLER_ALIASES`` map for handlers that serve several packet names) are
  the serverbound decode evidence, and ``send_packet`` sites / ``CLIENTBOUND_*``
  constants are the clientbound encode evidence;
* the test file's ``s2c("name")`` calls and ``cwire::encode_*`` calls are the
  round-trip registrations.

A packet with codecs on both sides must be registered or listed in the
baseline allowlists below — the baseline freezes the coverage that existed
when the guard landed; it may only shrink. Anything new fails.

Run: python3 tools/play_wire_roundtrip_audit.py [--root DIR]
"""
import argparse
import re
import sys
from pathlib import Path

# Serverbound packet name -> regex that must appear in src/ production code as
# decode evidence when no ``fn decode_<name>(`` / ``fn play_c2s_<name>(``
# exists. Handlers routinely serve several packet names (one movement handler
# reads three packets, one interact decoder reads three actions), so the
# one-to-one name match cannot see them.
HANDLER_ALIASES = {
    "accept_teleportation": r"fn play_c2s_teleport_confirm\(",
    "chat": r"fn play_c2s_chat_message\(",
    "chat_command": r"fn play_c2s_chat_command\(",
    "chat_command_signed": r"fn play_c2s_chat_command\(",
    "container_click": r"fn play_c2s_window_click\(",
    "container_close": r"fn play_c2s_close_window\(",
    "container_slot_state_changed": r"fn decode_container_slot_state\(|fn play_c2s_container_slot_state_changed\(",
    "interact": r"fn decode_serverbound_interact\(",
    "keep_alive": r"fn play_c2s_keepalive\(",
    "move_player_pos": r"fn play_c2s_player_movement\(",
    "move_player_pos_rot": r"fn play_c2s_player_movement\(",
    "move_player_rot": r"fn play_c2s_player_rotation\(",
    "move_player_status_only": r"fn play_c2s_player_flying\(",
    "player_command": r"fn play_c2s_entity_action\(",
    "swing": r"fn play_c2s_arm_animation\(",
}

# Codec pairs that exist today without a round-trip registration. This is the
# frozen baseline: entries may be removed as coverage lands, never added
# without the same review a new test would get. Regenerate the snapshot with
# the computation in ``findings`` minus the covered sets when landing new
# coverage; do not hand-edit names in or out.
C2S_BASELINE = frozenset({
    "change_difficulty",
    "client_command",
    "configuration_acknowledged",
    "container_button_click",
    "custom_payload",
    "place_recipe",
    "recipe_book_change_settings",
    "recipe_book_seen_recipe",
    "select_trade",
    "set_command_block",
    "set_command_minecart",
    "use_item",
})

S2C_BASELINE = frozenset({
    "animate",
    "award_stats",
    "block_changed_ack",
    "block_destruction",
    "block_event",
    "block_update",
    "boss_event",
    "chunks_biomes",
    "clear_titles",
    "container_set_content",
    "container_set_slot",
    "cookie_request",
    "cooldown",
    "custom_report_details",
    "damage_event",
    "disconnect",
    "explode",
    "forget_level_chunk",
    "game_event",
    "horse_screen_open",
    "hurt_animation",
    "initialize_border",
    "level_chunk_with_light",
    "level_event",
    "level_particles",
    "light_update",
    "login",
    "map_item_data",
    "merchant_offers",
    "move_entity_pos",
    "move_entity_pos_rot",
    "move_entity_rot",
    "open_book",
    "open_screen",
    "open_sign_editor",
    "ping",
    "place_ghost_recipe",
    "player_combat_end",
    "player_combat_enter",
    "player_combat_kill",
    "player_info_remove",
    "player_info_update",
    "player_look_at",
    "pong_response",
    "remove_entities",
    "remove_mob_effect",
    "reset_score",
    "resource_pack_pop",
    "resource_pack_push",
    "respawn",
    "section_blocks_update",
    "select_advancements_tab",
    "server_data",
    "server_links",
    "set_action_bar_text",
    "set_border_center",
    "set_border_lerp_size",
    "set_border_size",
    "set_border_warning_delay",
    "set_border_warning_distance",
    "set_camera",
    "set_chunk_cache_center",
    "set_chunk_cache_radius",
    "set_default_spawn_position",
    "set_display_objective",
    "set_entity_link",
    "set_equipment",
    "set_experience",
    "set_health",
    "set_objective",
    "set_passengers",
    "set_player_team",
    "set_projectile_power",
    "set_score",
    "set_simulation_distance",
    "set_subtitle_text",
    "set_time",
    "set_title_text",
    "set_titles_animation",
    "sound_entity",
    "stop_sound",
    "store_cookie",
    "tab_list",
    "tag_query",
    "take_item_entity",
    "ticking_state",
    "ticking_step",
    "transfer",
    "update_advancements",
    "update_attributes",
    "update_mob_effect",
})

TEST_FILE = "src/tests/play_wire_roundtrip_tests.rs"
CLIENT_PROTOCOL = "client-app/src/protocol.rs"
SERVER_PACKET_TABLE = "proto/src/data_v767.rs"

_PACKET_ROW = re.compile(
    r'\(PacketPhase::Play,\s*PacketDir::(Serverbound|Clientbound),\s*"([a-z_0-9]+)",\s*(0x[0-9a-fA-F]+|\d+)\)'
)
_ENCODE_FN = re.compile(r"pub fn (encode_[a-z_0-9]+)\s*\(")
_ENCODE_NAME = re.compile(r'\(\s*"([a-z_0-9]+)"\s*,')
_S2C_CALL = re.compile(r'\bs2c\("([a-z_0-9]+)"')
_C2S_CALL = re.compile(r'\bcwire::(encode_[a-z_0-9]+)\s*\(')
_CLIENT_DECODE_ARM = re.compile(r'"([a-z_0-9]+)"\s*\)*\s*=>')
_SERVER_FN = re.compile(r"fn (decode_[a-z_0-9]+|play_c2s_[a-z_0-9]+)\s*\(")
_SEND_PACKET = re.compile(r"send_packet(?:_key|_named)?\s*\(")
_CONST_ID = re.compile(r"const\s+(CLIENTBOUND_[A-Z_0-9]+)\s*:\s*i\w+\s*=\s*(0x[0-9a-fA-F]+|\d+)")


def read(root: Path, rel: str) -> str:
    path = root / rel
    if not path.is_file():
        raise FileNotFoundError(rel)
    return path.read_text(encoding="utf-8")


def play_packets(table_src: str):
    """name -> (direction, id) for every Protocol 767 play packet."""
    out = {}
    for m in _PACKET_ROW.finditer(table_src):
        direction = "Serverbound" if m.group(1) == "Serverbound" else "Clientbound"
        out[m.group(2)] = (direction, int(m.group(3), 0))
    return out


def client_encoders(src: str):
    """packet name -> encode fn name, from the ``("name", body)`` returns.

    The packet-name literal is the last ``("name", ...)`` tuple in the fn
    body: encoders that iterate ``[("key", k), ("signature", s)]``-style data
    pairs put those tuples before the return, so the first match is not
    reliably the packet name.
    """
    out = {}
    for m in _ENCODE_FN.finditer(src):
        fn = m.group(1)
        names = _ENCODE_NAME.findall(_fn_body(src, m.end()))
        if names:
            out[names[-1]] = fn
    return out


def _fn_body(src: str, start: int) -> str:
    """Text from ``start`` to the next ``fn`` item (any indent)."""
    m = re.search(r"\n\s*(?:pub(?:\(crate\))?\s+)?fn\s", src[start:])
    return src[start:start + m.start()] if m else src[start:]


def client_decoder_names(src: str):
    """Clientbound packet names with a decode arm in the play decoder.

    The decode surface is split across ``decode_play_event``,
    ``decode_extended_play_event`` and per-family helpers, so every function
    body that builds a ``PlayEvent`` contributes its ``"name" =>`` arms.
    """
    names = set()
    for m in re.finditer(r"\n\s*(?:pub(?:\(crate\))?\s+)?fn\s+([a-z_0-9]+)\s*\(", src):
        body = _fn_body(src, m.end())
        if "PlayEvent::" not in body:
            continue
        names.update(_CLIENT_DECODE_ARM.findall(body))
    return names


def server_sources(root: Path):
    """All production Rust sources under src/, tests excluded by path."""
    for path in sorted((root / "src").rglob("*.rs")):
        rel = path.relative_to(root).as_posix()
        if "test" in path.name:
            continue
        yield rel, path.read_text(encoding="utf-8")


def server_decoder_names(srcs):
    """Serverbound decode evidence: fn names + alias regex hits."""
    fns = set()
    alias_hits = set()
    alias_res = {k: re.compile(v) for k, v in HANDLER_ALIASES.items()}
    for _rel, src in srcs:
        fns.update(_SERVER_FN.findall(src))
        for name, rx in alias_res.items():
            if name not in alias_hits and rx.search(src):
                alias_hits.add(name)
    return fns, alias_hits


_HEX_LITERAL = re.compile(r"\b0x([0-9a-fA-F]+)\b")


def server_encoder_names(srcs, packets):
    """Clientbound encode evidence.

    A packet id literal anywhere in production ``src/`` counts: send sites
    range from one-line ``send_packet`` calls to helpers that embed the id in
    the body, and chasing the exact call shape would make the ratchet brittle.
    ``CLIENTBOUND_*`` constants count by value wherever they are referenced.
    The client-side decode arm is the stricter half of the pair anyway.
    """
    const_ids = {}
    hex_ids = set()
    const_refs = set()
    for _rel, src in srcs:
        for m in _CONST_ID.finditer(src):
            const_ids[m.group(1)] = int(m.group(2), 0)
        hex_ids.update(int(m.group(1), 16) for m in _HEX_LITERAL.finditer(src))
        const_refs.update(re.findall(r"\b(CLIENTBOUND_[A-Z_0-9]+)\b", src))
    const_pid_values = {const_ids[c] for c in const_refs if c in const_ids}
    ids = hex_ids | const_pid_values
    return {
        name
        for name, (direction, pid) in packets.items()
        if direction == "Clientbound" and pid in ids
    }


def test_coverage(test_src: str, encoders: dict):
    """Round-trip registrations: s2c names + c2s names via encode fns."""
    s2c = set(_S2C_CALL.findall(test_src))
    fn_to_name = {fn: name for name, fn in encoders.items()}
    c2s = set()
    for fn in _C2S_CALL.findall(test_src):
        name = fn_to_name.get(fn)
        if name:
            c2s.add(name)
    return c2s, s2c


def findings(root: Path):
    problems = []
    try:
        table = read(root, SERVER_PACKET_TABLE)
        client = read(root, CLIENT_PROTOCOL)
        test = read(root, TEST_FILE)
    except FileNotFoundError as exc:
        return [f"missing {exc}"]

    packets = play_packets(table)
    encoders = client_encoders(client)
    c2s_decoders, alias_hits = server_decoder_names(server_sources(root))
    s2c_encoders = server_encoder_names(server_sources(root), packets)
    client_decoders = client_decoder_names(client)
    covered_c2s, covered_s2c = test_coverage(test, encoders)

    # Serverbound codec pair: client encoder + server decoder evidence.
    for name, (direction, _pid) in packets.items():
        if direction != "Serverbound":
            continue
        has_encoder = name in encoders
        has_decoder = (
            f"decode_{name}" in c2s_decoders
            or f"play_c2s_{name}" in c2s_decoders
            or name in alias_hits
        )
        if has_encoder and has_decoder:
            if name not in covered_c2s and name not in C2S_BASELINE:
                problems.append(
                    f"serverbound {name}: production codecs on both sides but no "
                    "round-trip registration in src/tests/play_wire_roundtrip_tests.rs"
                )
            if name in covered_c2s and not (has_encoder and has_decoder):
                problems.append(f"serverbound {name}: stale round-trip registration")

    # Clientbound codec pair: server encoder + client decoder arm.
    for name, (direction, _pid) in packets.items():
        if direction != "Clientbound":
            continue
        has_encoder = name in s2c_encoders
        has_decoder = name in client_decoders
        if has_encoder and has_decoder:
            if name not in covered_s2c and name not in S2C_BASELINE:
                problems.append(
                    f"clientbound {name}: production codecs on both sides but no "
                    "round-trip registration in src/tests/play_wire_roundtrip_tests.rs"
                )
        if name in covered_s2c and not (has_encoder and has_decoder):
            problems.append(f"clientbound {name}: stale round-trip registration")

    # Baseline hygiene: an entry must leave the baseline once coverage lands,
    # otherwise it silently re-admits the pair if the codecs ever regress.
    for name in sorted(C2S_BASELINE & covered_c2s):
        problems.append(f"serverbound {name}: covered and baselined; drop baseline entry")
    for name in sorted(S2C_BASELINE & covered_s2c):
        problems.append(f"clientbound {name}: covered and baselined; drop baseline entry")

    return problems


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", default=str(Path(__file__).resolve().parents[1]))
    args = parser.parse_args()
    problems = findings(Path(args.root))
    if problems:
        print("play wire round-trip audit: FAIL")
        for problem in problems:
            print(f"- {problem}")
        return 1
    print("play wire round-trip audit: PASS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
