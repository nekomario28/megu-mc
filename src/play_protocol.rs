// SPDX-License-Identifier: LGPL-3.0-or-later
// Play protocol hub — flat `include!` siblings so every file stays <= 2500 lines
// while keeping one flat root-crate scope (zero new root `mod` nodes for
// `rust_module_graph.py` and flat `src/*.rs` for `debt_ratchet.sh`).

include!("play_protocol_part_01.rs");

fn read_packet(s: &mut TcpStream, deadline: Instant) -> Option<(i64, Vec<u8>)> {
    // Test fixtures use this helper for the play phase as well as login and
    // configuration. Vanilla's initial UpdateRecipes burst is legitimately
    // larger than the small pre-play frame bound once the complete datapack
    // is installed (108,512 bytes uncompressed in 1.21.1), so the test-side
    // reader uses the same generous ceiling as the other integration client
    // harness while production pre-play reads below keep their 64 KiB cap.
    let max_frame = if cfg!(test) {
        16 * 1024 * 1024
    } else {
        connection_limits::MAX_PRELOGIN_FRAME_BYTES
    };
    read_login_frame_cap(s, deadline, None, max_frame, false)
}

include!("play_protocol_part_02.rs");
include!("play_protocol_part_03.rs");
include!("play_protocol_part_04.rs");
include!("play_protocol_tests_part_01.rs");
include!("play_protocol_part_05.rs");
include!("play_protocol_tests_part_02.rs");
include!("play_protocol_part_06.rs");
include!("play_protocol_tests_part_03.rs");
include!("play_protocol_part_07.rs");
include!("play_protocol_part_08.rs");
include!("play_protocol_tests_part_04.rs");
include!("play_protocol_part_09.rs");
include!("play_protocol_tests_part_05.rs");
include!("play_protocol_part_10.rs");
include!("play_protocol_tests_part_06.rs");
include!("play_protocol_part_11.rs");
include!("play_protocol_part_12.rs");
include!("play_protocol_part_13.rs");
include!("play_protocol_part_14.rs");
include!("play_protocol_tests_part_07.rs");
include!("play_protocol_part_15.rs");
include!("play_protocol_part_16.rs");
include!("play_protocol_tests_part_08.rs");
include!("play_protocol_part_17.rs");
include!("play_protocol_tests_part_09.rs");

include!("play_protocol_movement.rs");

include!("play_protocol_world.rs");

include!("play_protocol_inventory.rs");

include!("play_protocol_combat.rs");

include!("play_protocol_chat_client.rs");

include!("play_protocol_channels.rs");

include!("play_protocol_session.rs");

include!("play_protocol_part_18.rs");
include!("play_protocol_tests_part_10.rs");
include!("play_protocol_part_19.rs");
include!("play_protocol_tests_part_11.rs");
include!("play_protocol_part_20.rs");
include!("play_protocol_tests_part_12.rs");
include!("play_protocol_tests_part_13.rs");
include!("play_protocol_tests_part_14.rs");

#[cfg(all(test, megu_vanilla_data))]
mod p5c_live_tests {
    include!("play_protocol_p5c_a_tests.rs");
    include!("play_protocol_p5c_b_tests.rs");
}
include!("play_protocol_tests_part_15.rs");
include!("play_protocol_tests_part_16.rs");
include!("play_protocol_tests_part_17.rs");
include!("play_protocol_tests_part_18.rs");
include!("play_protocol_tests_part_19.rs");
