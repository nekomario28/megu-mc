//! Round-trip guards for the protocol-767 play wire. Every case drives the
//! production codecs on both sides — `megu_client::protocol::encode_*` bodies
//! into the server's `decode_*` helpers and `play_c2s_*` handlers, and server
//! `encode_*` packet bodies into `ProtocolClient::decode_play_event_by_name` —
//! then asserts the semantic fields survive. No test-local wire re-encodes: a
//! hand-built body would pin the test's own layout instead of the shipped one.

use megu_core::MutexExt;
use super::*;
use crate::mod_lifecycle_wire_tests::ContextState;
use megu_client::protocol::{self as cwire, PlayEvent, ProtocolClient};
use std::io::Read;
use std::net::TcpStream;

/// Decode an S2C packet body through the production client decoder.
fn s2c(name: &str, body: &[u8]) -> PlayEvent {
    let mut client =
        ProtocolClient::decode_client(megu_proto::ProtocolVersion::V1_21_1);
    client
        .decode_play_event_by_name(name, body)
        .unwrap_or_else(|e| panic!("{name}: {e}"))
}

// ---------- C2S: standalone decode helpers ----------

#[test]
fn c2s_block_entity_tag_query_roundtrip() {
    let (_, body) = cwire::encode_block_entity_tag_query(7, [1, 64, -3]);
    assert_eq!(decode_block_entity_tag_query(&body), Some((7, (1, 64, -3))));
}

#[test]
fn c2s_chat_ack_and_session_update_roundtrip() {
    let (_, body) = cwire::encode_chat_ack(9);
    assert_eq!(decode_chat_ack(&body), Some(9));
    // A negative offset is rejected fail-closed even though the encoder can
    // produce it.
    let (_, body) = cwire::encode_chat_ack(-1);
    assert_eq!(decode_chat_ack(&body), None);

    let session = [0xABu8; 16];
    let public_key = [0x11u8; 32];
    let signature = [0x22u8; 64];
    let (name, body) =
        cwire::encode_chat_session_update(session, 1_700_000_000_000, &public_key, &signature)
            .expect("session update encodes");
    assert_eq!(name, "chat_session_update");
    assert_eq!(decode_chat_session_update(&body), Some(()));
}

#[test]
fn c2s_container_slot_state_roundtrip() {
    let (_, body) = cwire::encode_container_slot_state_changed(4, 2, true);
    assert_eq!(decode_container_slot_state(&body), Some((4, 2, true)));
}

#[test]
fn c2s_cookie_response_roundtrip() {
    let key = "test:key";
    let value = [0xDEu8, 0xAD, 0xBE, 0xEF];
    let body = cwire::encode_cookie_response(key, Some(&value)).expect("cookie encodes");
    assert_eq!(
        decode_cookie_response(&body),
        Some((key.to_string(), Some(value.to_vec())))
    );
    let body = cwire::encode_cookie_response(key, None).expect("cookie encodes");
    assert_eq!(
        decode_cookie_response(&body),
        Some((key.to_string(), None))
    );
}

#[test]
fn c2s_debug_sample_subscription_roundtrip() {
    let (_, body) = cwire::encode_debug_sample_subscription(0);
    assert_eq!(decode_debug_sample_subscription(&body), Some(0));
    // Only subscription id 0 exists; the production encoder can emit others and
    // the decoder must reject them.
    let (_, body) = cwire::encode_debug_sample_subscription(1);
    assert_eq!(decode_debug_sample_subscription(&body), None);
}

#[test]
fn c2s_edit_book_roundtrip() {
    let pages = ["first page", "second page"];
    let (_, body) = cwire::encode_edit_book(5, &pages, Some("a title"))
        .expect("edit book encodes");
    let edit = decode_edit_book(&body).expect("edit book decodes");
    assert_eq!(edit.slot, 5);
    assert_eq!(edit.pages, vec!["first page".to_string(), "second page".to_string()]);
    assert_eq!(edit.title.as_deref(), Some("a title"));

    let (_, body) = cwire::encode_edit_book(0, &pages[..1], None).expect("edit book encodes");
    let edit = decode_edit_book(&body).expect("edit book decodes");
    assert_eq!(edit.slot, 0);
    assert_eq!(edit.pages.len(), 1);
    assert_eq!(edit.title, None);
}

#[test]
fn c2s_entity_tag_query_roundtrip() {
    let (_, body) = cwire::encode_entity_tag_query(11, 4242);
    assert_eq!(decode_entity_tag_query(&body), Some((11, 4242)));
}

#[test]
fn c2s_jigsaw_generate_roundtrip() {
    let (_, body) = cwire::encode_jigsaw_generate([3, 64, -7], 2, true);
    assert_eq!(decode_jigsaw_generate(&body), Some(((3, 64, -7), 2, true)));
}

#[test]
fn c2s_lock_difficulty_and_ping_pong_roundtrip() {
    let (_, body) = cwire::encode_lock_difficulty(true);
    assert_eq!(decode_lock_difficulty(&body), Some(true));
    let (_, body) = cwire::encode_lock_difficulty(false);
    assert_eq!(decode_lock_difficulty(&body), Some(false));

    let (_, body) = cwire::encode_ping_request(0x1122_3344_5566_7788);
    assert_eq!(decode_ping_request(&body), Some(0x1122_3344_5566_7788));
    let (_, body) = cwire::encode_pong(-42);
    assert_eq!(decode_pong(&body), Some(-42));
    let (_, body) = cwire::encode_player_abilities(0x0D);
    assert_eq!(decode_player_abilities(&body), Some(0x0D));
}

#[test]
fn c2s_seen_advancements_roundtrip() {
    let (_, body) = cwire::encode_seen_advancements(Some("minecraft:story/root"));
    assert_eq!(
        decode_seen_advancements(&body),
        Some((0, Some("minecraft:story/root".to_string())))
    );
    let (_, body) = cwire::encode_seen_advancements(None);
    assert_eq!(decode_seen_advancements(&body), Some((1, None)));
}

#[test]
fn c2s_set_jigsaw_block_roundtrip() {
    let placement = cwire::JigsawPlacement {
        pos: [4, 65, -2],
        name: "minecraft:trial_chambers/corridor".into(),
        target: "minecraft:empty".into(),
        pool: "minecraft:empty".into(),
        final_state: "minecraft:air".into(),
        joint_type: "rollable".into(),
        selection_priority: 3,
        placement_priority: -1,
    };
    let (_, body) = cwire::encode_set_jigsaw_block(&placement).expect("jigsaw encodes");
    let (pos, update) = decode_set_jigsaw_block(&body).expect("jigsaw decodes");
    assert_eq!(pos, (4, 65, -2));
    assert_eq!(update.name, "minecraft:trial_chambers/corridor");
    assert_eq!(update.target, "minecraft:empty");
    assert_eq!(update.pool, "minecraft:empty");
    assert_eq!(update.final_state, "minecraft:air");
    assert_eq!(update.joint, 0, "rollable joint ordinal");
    assert_eq!(update.selection_priority, 3);
    assert_eq!(update.placement_priority, -1);
}

#[test]
fn c2s_set_structure_block_roundtrip() {
    let update = cwire::StructureBlockUpdate {
        pos: [8, 70, -4],
        action: 1,
        mode: 2,
        name: "minecraft:my_structure".into(),
        offset: [-1, 0, 1],
        size: [3, 4, 5],
        mirror: 1,
        rotation: 2,
        metadata: "meta".into(),
        integrity: 0.75,
        seed: 0x1234_5678_9ABC,
        ignore_entities: true,
        show_air: false,
        show_bounding_box: true,
    };
    let (_, body) = cwire::encode_set_structure_block(&update).expect("structure encodes");
    let (pos, decoded) = decode_set_structure_block(&body).expect("structure decodes");
    assert_eq!(pos, (8, 70, -4));
    assert_eq!(decoded.action, 1);
    assert_eq!(decoded.mode, 2);
    assert_eq!(decoded.name, "minecraft:my_structure");
    assert_eq!(decoded.offset, (-1, 0, 1));
    assert_eq!(decoded.size, (3, 4, 5));
    assert_eq!(decoded.mirror, 1);
    assert_eq!(decoded.rotation, 2);
    assert_eq!(decoded.data, "meta");
    assert!((decoded.integrity - 0.75).abs() < 1e-6);
    assert_eq!(decoded.seed, 0x1234_5678_9ABC);
    assert_eq!(decoded.flags & 0x01, 0x01, "ignore_entities flag");
    assert_eq!(decoded.flags & 0x02, 0x00, "show_air flag");
    assert_eq!(decoded.flags & 0x04, 0x04, "show_bounding_box flag");
}

#[test]
fn c2s_teleport_to_entity_roundtrip() {
    let uuid = [0x5Au8; 16];
    let (_, body) = cwire::encode_teleport_to_entity(uuid);
    assert_eq!(decode_teleport_to_entity(&body), Some(uuid));
}

#[test]
fn c2s_chat_command_text_roundtrip() {
    let (_, body) = cwire::encode_chat_command("give @s diamond 64");
    assert_eq!(
        decode_chat_command_text(&body).as_deref(),
        Some("give @s diamond 64")
    );
    let sigs = vec![("arg".to_string(), [7u8; 256])];
    let (name, body) = cwire::encode_chat_command_signed(
        "tell @a hi",
        1_700_000_000_000,
        42,
        &sigs,
        (3, [1, 2, 3]),
    )
    .expect("signed command encodes");
    assert_eq!(name, "chat_command_signed");
    assert_eq!(
        decode_chat_command_text(&body).as_deref(),
        Some("tell @a hi")
    );
}

#[test]
fn c2s_command_suggestion_roundtrip() {
    let (_, body) = cwire::encode_command_suggestion(17, "minecraft:pi");
    let request = brigadier_wire::parse_command_suggestions_request(&body)
        .expect("suggestion parses");
    assert_eq!(request.transaction_id, 17);
    assert_eq!(request.text, "minecraft:pi");
}

#[test]
fn c2s_client_information_roundtrip() {
    let codec = megu_proto::VersionRouter::with_v767_and_v777()
        .select(767)
        .expect("v767 codec");
    let options = cwire::ClientInformationOptions {
        language: "ja_jp".into(),
        chat_visibility: 1,
        chat_colors: false,
        skin_parts: 0x3C,
        main_hand: 0,
        allow_server_listings: false,
    };
    let body = cwire::build_client_information(4, codec.capabilities(), &options);
    let info = decode_client_information(&body).expect("client information decodes");
    assert_eq!(info.locale, "ja_jp");
    assert_eq!(info.view_distance, 4);
    assert!(matches!(info.chat_visibility, ChatVisibility::System));
    assert!(!info.chat_colors);
    assert_eq!(info.model_customisation, 0x3C);
    assert!(matches!(info.main_hand, MainHand::Left));
    assert!(!info.enable_text_filtering);
    assert!(!info.allows_listing);
}

#[test]
fn c2s_interact_roundtrip() {
    let target = 777;
    let (_, body) = cwire::encode_interact_attack(target, true);
    match decode_serverbound_interact(&body).expect("attack decodes") {
        ServerboundInteract::Attack {
            target: t,
            using_secondary_action,
        } => {
            assert_eq!(t, target);
            assert!(using_secondary_action);
        }
        other => panic!("expected Attack, got {other:?}"),
    }

    let (_, body) = cwire::encode_interact_use(target, 1, false);
    match decode_serverbound_interact(&body).expect("use decodes") {
        ServerboundInteract::Interact {
            target: t,
            hand,
            using_secondary_action,
        } => {
            assert_eq!(t, target);
            assert_eq!(hand, 1);
            assert!(!using_secondary_action);
        }
        other => panic!("expected Interact, got {other:?}"),
    }

    let (_, body) = cwire::encode_interact_at(target, [0.25, 0.5, 0.75], 0, true);
    match decode_serverbound_interact(&body).expect("interact_at decodes") {
        ServerboundInteract::InteractAt {
            target: t,
            at,
            hand,
            using_secondary_action,
        } => {
            assert_eq!(t, target);
            assert_eq!(at, [0.25, 0.5, 0.75]);
            assert_eq!(hand, 0);
            assert!(using_secondary_action);
        }
        other => panic!("expected InteractAt, got {other:?}"),
    }
}

// ---------- C2S: handlers driven through the production dispatch ----------

fn rt_state() -> ContextState {
    ContextState::new(0)
}

#[test]
fn c2s_movement_position_handlers_update_player_pos() {
    let _guard = crate::world_guard();
    let (me, _peer) = crate::effect_tests::client_pair();
    let me = Arc::new(me);

    let (_, body) = cwire::encode_move_player_pos(1.5, 64.0, -2.5, true);
    let mut st = rt_state();
    let mut cx = st.context(&me);
    let control = play_c2s_player_movement(&mut cx, 0x1A, &body);
    assert!(matches!(control, PlayPacketControl::Handled));
    let pos = *me.pos_guard();
    assert_eq!(pos.0, 1.5);
    assert_eq!(pos.1, 64.0);
    assert_eq!(pos.2, -2.5);
    assert!(pos.5, "on_ground propagated");

    let (_, body) = cwire::encode_move_player_pos_rot(2.5, 65.0, -1.5, 90.0, -45.0, false);
    let mut st = rt_state();
    let mut cx = st.context(&me);
    let control = play_c2s_player_movement(&mut cx, 0x1B, &body);
    assert!(matches!(control, PlayPacketControl::Handled));
    let pos = *me.pos_guard();
    assert_eq!((pos.0, pos.1, pos.2), (2.5, 65.0, -1.5));
    assert_eq!((pos.3, pos.4), (90.0, -45.0));
    assert!(!pos.5);

    let (_, body) = cwire::encode_move_player_rot(10.0, 20.0, true);
    let mut st = rt_state();
    let mut cx = st.context(&me);
    let control = play_c2s_player_rotation(&mut cx, &body);
    assert!(matches!(control, PlayPacketControl::Handled));
    let pos = *me.pos_guard();
    assert_eq!((pos.3, pos.4, pos.5), (10.0, 20.0, true));

    let (_, body) = cwire::encode_move_player_status_only(false);
    let mut st = rt_state();
    let mut cx = st.context(&me);
    let control = play_c2s_player_flying(&mut cx, &body);
    assert!(matches!(control, PlayPacketControl::Handled));
    let pos = *me.pos_guard();
    assert!(!pos.5);
}

#[test]
fn c2s_player_input_packed_flags_decode() {
    let _guard = crate::world_guard();
    let (me, _peer) = crate::effect_tests::client_pair();
    let me = Arc::new(me);

    // 767 wire shape: two f32 axes + flags byte (bit0 jump, bit1 unmount).
    let (name, body) = cwire::encode_player_input(0.5, -0.25, true, false, false);
    assert_eq!(name, "player_input");
    assert_eq!(body.len(), 9);
    assert_eq!(
        decode_player_input(&body),
        Some(PlayerInputPacket {
            sideways: 0.5,
            forward: -0.25,
            jump: true,
            unmount: false,
        })
    );
    let mut st = rt_state();
    let mut cx = st.context(&me);
    let control = play_c2s_player_input(&mut cx, &body);
    assert!(matches!(control, PlayPacketControl::Handled));

    // The decoder is fail-closed on length: a one-byte body (the 26.x packed
    // flags shape) is not a 767 player_input and must not decode.
    assert!(decode_player_input(&[0x17]).is_none());
}

#[test]
fn c2s_move_vehicle_and_paddle_boat_handlers() {
    let _guard = crate::world_guard();
    let (me, _peer) = crate::effect_tests::client_pair();
    let me = Arc::new(me);

    let (_, body) = cwire::encode_move_vehicle(1.0, 64.5, -3.0, 90.0, 10.0);
    let mut st = rt_state();
    let mut cx = st.context(&me);
    let control = play_c2s_move_vehicle(&mut cx, &body);
    assert!(matches!(control, PlayPacketControl::Handled));
    assert_eq!(
        decode_move_vehicle(&body),
        Some(MoveVehiclePacket {
            x: 1.0,
            y: 64.5,
            z: -3.0,
            yaw: 90.0,
            pitch: 10.0,
        })
    );

    let (_, body) = cwire::encode_paddle_boat(true, false);
    let mut st = rt_state();
    let mut cx = st.context(&me);
    let control = play_c2s_paddle_boat(&mut cx, &body);
    assert!(matches!(control, PlayPacketControl::Handled));
    assert_eq!(
        decode_paddle_boat(&body),
        Some(PaddleBoatPacket {
            left: true,
            right: false,
        })
    );
}

#[test]
fn c2s_chunk_batch_received_acks_through_feedback() {
    let _guard = crate::world_guard();
    let (me, _peer) = crate::effect_tests::client_pair();
    let me = Arc::new(me);
    // Match production login's initial 3x3 window (`view = 0`) and record the
    // nine picked columns in `me.chunks` as already sent, so the follow-up
    // `pump_client_chunks` inside `play_c2s_chunk_batch_received` does not
    // immediately start a second batch from process-wide warm caches left by
    // earlier tests.
    me.view.set(0);
    // Put one batch in flight through the production select path: nine pending
    // columns at the seeded 9/tick desire resolve as a single batch.
    {
        let mut ack = me.chunk_ack.lock_unpoison();
        let mut sent = me.chunks_guard();
        for cx in -1..=1 {
            for cz in -1..=1 {
                ack.mark_pending((cx, cz));
            }
        }
        let picked = ack.select_batch((0, 0), 0, Some);
        assert_eq!(picked.len(), 9);
        for (c, _) in picked {
            sent.insert(c);
        }
        assert!(ack.in_flight());
        assert!(ack.awaiting());
    }
    let (_, body) = cwire::encode_chunk_batch_received(30.0);
    let mut st = rt_state();
    let mut cx = st.context(&me);
    let control = play_c2s_chunk_batch_received(&mut cx, &body);
    assert!(matches!(control, PlayPacketControl::Handled));
    let ack = me.chunk_ack.lock_unpoison();
    assert!(!ack.in_flight(), "ack drained the in-flight batch");
    assert!(!ack.awaiting());
    drop(ack);

    // A truncated ack is a protocol break, not a silent drop.
    let mut st = rt_state();
    let mut cx = st.context(&me);
    let control = play_c2s_chunk_batch_received(&mut cx, &[0, 0, 0]);
    assert!(matches!(control, PlayPacketControl::Break));
}

#[test]
fn c2s_keep_alive_roundtrip_through_state_machine() {
    let _guard = crate::world_guard();
    let (me, _peer) = crate::effect_tests::client_pair();
    let me = Arc::new(me);
    let t0 = Instant::now();
    let mut keepalive = connection_limits::KeepaliveState::new(t0);
    let sent = t0 + connection_limits::KEEPALIVE_INTERVAL + Duration::from_millis(1);
    match keepalive.tick(sent, 0x1122_3344_5566_7788) {
        connection_limits::KeepaliveAction::Send(id) => {
            assert_eq!(id, 0x1122_3344_5566_7788)
        }
        other => panic!("expected Send, got {other:?}"),
    }

    let (_, body) = cwire::encode_keep_alive(0x1122_3344_5566_7788);

    // Drive the real handler through a context carrying OUR keepalive state.
    let now = Instant::now();
    let mut retry_chunks = false;
    let mut keepalive_sent_at = None;
    let mut view = 8;
    let mut held_slot = 0i16;
    let mut chat_throttle = connection_limits::ChatThrottle::new(now);
    let mut move_guard = ingress_guard::MovementFloodGuard::new();
    let mut cx = PlayPacketContext {
        me: &me,
        retry_chunks: &mut retry_chunks,
        keepalive: &mut keepalive,
        keepalive_sent_at: &mut keepalive_sent_at,
        view: &mut view,
        held_slot: &mut held_slot,
        chat_throttle: &mut chat_throttle,
        move_guard: &mut move_guard,
    };
    let control = play_c2s_keepalive(&mut cx, &body);
    assert!(matches!(control, PlayPacketControl::Handled));

    // A wrong payload must be refused (disconnect), never silently accepted.
    let (_, bad) = cwire::encode_keep_alive(0x1122_3344_5566_7789);
    let mut cx = PlayPacketContext {
        me: &me,
        retry_chunks: &mut retry_chunks,
        keepalive: &mut keepalive,
        keepalive_sent_at: &mut keepalive_sent_at,
        view: &mut view,
        held_slot: &mut held_slot,
        chat_throttle: &mut chat_throttle,
        move_guard: &mut move_guard,
    };
    let control = play_c2s_keepalive(&mut cx, &bad);
    assert!(matches!(control, PlayPacketControl::Break));
}

#[test]
fn c2s_pick_item_selects_held_slot() {
    let _guard = crate::world_guard();
    let (me, _peer) = crate::effect_tests::client_pair();
    let me = Arc::new(me);
    let now = Instant::now();
    let mut retry_chunks = false;
    let mut keepalive = connection_limits::KeepaliveState::new(now);
    let mut keepalive_sent_at = None;
    let mut view = 8;
    let mut held_slot = 0i16;
    let mut chat_throttle = connection_limits::ChatThrottle::new(now);
    let mut move_guard = ingress_guard::MovementFloodGuard::new();

    // Hotbar pick (slot < 9) is a held-slot select, the same visible result
    // the vanilla client produces locally.
    let (_, body) = cwire::encode_pick_item(3);
    let mut cx = PlayPacketContext {
        me: &me,
        retry_chunks: &mut retry_chunks,
        keepalive: &mut keepalive,
        keepalive_sent_at: &mut keepalive_sent_at,
        view: &mut view,
        held_slot: &mut held_slot,
        chat_throttle: &mut chat_throttle,
        move_guard: &mut move_guard,
    };
    let control = play_c2s_pick_item(&mut cx, &body);
    assert!(matches!(control, PlayPacketControl::Handled));
    assert_eq!(held_slot, 3);
    assert_eq!(me.held.get(), 3);

    // Out-of-range slots drop fail-closed without touching held state.
    let mut held_slot = 5i16;
    let (_, body) = cwire::encode_pick_item(99);
    let mut cx = PlayPacketContext {
        me: &me,
        retry_chunks: &mut retry_chunks,
        keepalive: &mut keepalive,
        keepalive_sent_at: &mut keepalive_sent_at,
        view: &mut view,
        held_slot: &mut held_slot,
        chat_throttle: &mut chat_throttle,
        move_guard: &mut move_guard,
    };
    let control = play_c2s_pick_item(&mut cx, &body);
    assert!(matches!(control, PlayPacketControl::Handled));
    assert_eq!(held_slot, 5);
}

#[test]
fn c2s_teleport_confirm_accepted() {
    let _guard = crate::world_guard();
    let (me, _peer) = crate::effect_tests::client_pair();
    let me = Arc::new(me);
    // `begin` alone leaves the id in Preparing with no awaited position — the
    // InvalidMovement case. `publish` puts the transform on the wire, which is
    // the state a real client confirms against.
    let id = {
        let mut tp = me.teleport.lock_unpoison();
        let id = tp.begin();
        tp.publish((1.0, 64.0, 2.0), 0);
        id
    };
    assert!(!me.teleport.lock_unpoison().movement_allowed());
    let (_, body) = cwire::encode_confirm_teleport(id);
    let mut st = rt_state();
    let mut cx = st.context(&me);
    let control = play_c2s_teleport_confirm(&mut cx, &body);
    assert!(matches!(control, PlayPacketControl::Handled));
    assert!(
        me.teleport
            .lock_unpoison()
            .movement_allowed(),
        "accepted confirm re-arms movement"
    );
}

#[test]
fn c2s_entity_action_sneak_sprint_flags() {
    let _guard = crate::world_guard();
    let (me, _peer) = crate::effect_tests::client_pair();
    let me = Arc::new(me);

    let (_, body) = cwire::encode_player_command(9, 0, 7);
    let mut st = rt_state();
    let mut cx = st.context(&me);
    let control = play_c2s_entity_action(&mut cx, &body);
    assert!(matches!(control, PlayPacketControl::Handled));
    assert!(me.sneaking.get());

    let (_, body) = cwire::encode_player_command(9, 1, 7);
    let mut st = rt_state();
    let mut cx = st.context(&me);
    let _ = play_c2s_entity_action(&mut cx, &body);
    assert!(!me.sneaking.get());

    let (_, body) = cwire::encode_player_command(9, 3, 7);
    let mut st = rt_state();
    let mut cx = st.context(&me);
    let _ = play_c2s_entity_action(&mut cx, &body);
    assert!(me.sprinting.get());

    let (_, body) = cwire::encode_player_command(9, 4, 7);
    let mut st = rt_state();
    let mut cx = st.context(&me);
    let _ = play_c2s_entity_action(&mut cx, &body);
    assert!(!me.sprinting.get());
}

#[test]
fn c2s_swing_hand_dispatches_animation() {
    let _guard = crate::world_guard();
    let (me, _peer) = crate::effect_tests::client_pair();
    let me = Arc::new(me);

    let (_, body) = cwire::encode_swing(0);
    let mut st = rt_state();
    let mut cx = st.context(&me);
    assert!(matches!(
        play_c2s_arm_animation(&mut cx, &body),
        PlayPacketControl::Handled
    ));
    let (_, body) = cwire::encode_swing(2);
    let mut st = rt_state();
    let mut cx = st.context(&me);
    assert!(matches!(
        play_c2s_arm_animation(&mut cx, &body),
        PlayPacketControl::Skip
    ));
}

#[test]
fn c2s_container_close_clears_open_window() {
    let _guard = crate::world_guard();
    let (me, _peer) = crate::effect_tests::client_pair();
    let me = Arc::new(me);
    me.menus.lock_unpoison().open_chest =
        Some((ContainerKey::ow((5, 64, 5)), None));
    let (_, body) = cwire::encode_container_close(1);
    let mut st = rt_state();
    let mut cx = st.context(&me);
    let _ = play_c2s_close_window(&mut cx, &body);
    assert!(
        me.menus.lock_unpoison().open_chest.is_none(),
        "close packet cleared the open chest"
    );
}

#[test]
fn c2s_container_click_moves_stack_through_menu() {
    let _guard = crate::world_guard();
    let (me, _peer) = crate::effect_tests::client_pair();
    let me = Arc::new(me);
    let fp: DimBlockPos = (DimId::Overworld, 11, 70, 11);
    me.menus.lock_unpoison().open_furnace = Some(fp);
    let item = name_to_item("cooked_beef").expect("cooked_beef item id");
    unified_block_entities()
        .lock_unpoison()
        .insert_furnace(
            fp,
            Furnace {
                input: (item, 3, Vec::new()),
                ..Furnace::empty()
            },
        );

    let empty_cursor = cwire::encode_slot_stack(0, 0);
    let (_, body) = cwire::encode_container_click(2, 0, 0, 0, 0, &[], &empty_cursor);
    let mut st = rt_state();
    let mut cx = st.context(&me);
    let _ = play_c2s_window_click(&mut cx, &body);

    let cursor = me.cursor_guard();
    assert_eq!(cursor.0, item, "cursor picked up the input stack");
    assert_eq!(cursor.1, 3);
    drop(cursor);
    let furnaces = unified_block_entities().lock_unpoison();
    let furnace = furnaces.furnace(fp).expect("furnace still present");
    assert_eq!(furnace.input.1, 0, "input slot drained onto cursor");
}

#[test]
fn c2s_unsigned_chat_relays_as_disguised_chat() {
    let _guard = crate::world_guard();
    let (me, mut receiver) = crate::effect_tests::client_pair_with_eid(977_013);
    let me = Arc::new(me);
    let (_, body) = cwire::encode_chat_message("wire roundtrip hello");
    let mut st = rt_state();
    let mut cx = st.context(&me);
    let control = play_c2s_chat_message(&mut cx, &body);
    assert!(matches!(control, PlayPacketControl::Handled));

    // The unsigned offline-mode chat path relays a disguised_chat S2C frame;
    // read it off the socket and decode through the production client codec.
    let (pid, payload) = rt_read_frame(&mut receiver);
    assert_eq!(pid, 0x1E, "disguised_chat packet id");
    match s2c("disguised_chat", &payload) {
        PlayEvent::DisguisedChat { text, .. } => {
            assert!(text.contains("wire roundtrip hello"), "got {text:?}");
        }
        other => panic!("expected DisguisedChat, got {other:?}"),
    }
}

/// Read one S2C frame: varint length, then `length` bytes whose first varint
/// is the packet id and whose remainder is the body.
fn rt_read_frame(stream: &mut TcpStream) -> (i64, Vec<u8>) {
    let mut len: i64 = 0;
    let mut shift = 0u32;
    loop {
        let mut b = [0u8; 1];
        stream.read_exact(&mut b).expect("frame length byte");
        len |= i64::from(b[0] & 0x7F) << shift;
        if b[0] & 0x80 == 0 {
            break;
        }
        shift += 7;
    }
    let mut framed = vec![0u8; len as usize];
    stream.read_exact(&mut framed).expect("frame body");
    let mut rest = framed.as_slice();
    let pid = read_varint(&mut rest).expect("packet id varint");
    (pid, rest.to_vec())
}

// ---------- S2C: server encoders through the production client decoder ----------

#[test]
fn s2c_chunk_batch_packets_roundtrip() {
    let body = encode_chunk_batch_finished(7);
    match s2c("chunk_batch_finished", &body) {
        PlayEvent::ChunkBatchFinished(n) => assert_eq!(n, 7),
        other => panic!("expected ChunkBatchFinished, got {other:?}"),
    }
    match s2c("chunk_batch_start", &[]) {
        PlayEvent::ChunkBatchStart => {}
        other => panic!("expected ChunkBatchStart, got {other:?}"),
    }
}

#[test]
fn s2c_keep_alive_roundtrip() {
    // keep_alive is a symmetric i64 BE body; the client's encoder produces the
    // identical bytes the server writes inline.
    let (_, body) = cwire::encode_keep_alive(0x1122_3344_5566_7788);
    match s2c("keep_alive", &body) {
        PlayEvent::KeepAlive(id) => assert_eq!(id, 0x1122_3344_5566_7788),
        other => panic!("expected KeepAlive, got {other:?}"),
    }
}

#[test]
fn s2c_player_position_teleport_roundtrip() {
    let body = teleport_pkt(1.5, 64.0, -2.5, 90.0, -45.0, 77);
    match s2c("player_position", &body) {
        PlayEvent::Teleport(t) => {
            assert_eq!(t.x, 1.5);
            assert_eq!(t.y, 64.0);
            assert_eq!(t.z, -2.5);
            assert_eq!(t.yaw, 90.0);
            assert_eq!(t.pitch, -45.0);
            assert_eq!(t.teleport_id, 77);
        }
        other => panic!("expected Teleport, got {other:?}"),
    }
}

#[test]
fn s2c_entity_packets_roundtrip() {
    let _guard = crate::world_guard();

    let body = entity_teleport(7, 3.5, 64.0, -8.0, 90.0, -90.0, true);
    match s2c("teleport_entity", &body) {
        PlayEvent::TeleportEntity {
            eid,
            x,
            y,
            z,
            yaw,
            pitch,
            on_ground,
        } => {
            assert_eq!(eid, 7);
            assert_eq!((x, y, z), (3.5, 64.0, -8.0));
            assert_eq!(yaw, 90.0);
            assert_eq!(pitch, -90.0);
            assert!(on_ground);
        }
        other => panic!("expected TeleportEntity, got {other:?}"),
    }

    let body = head_rot(9, 45.0);
    match s2c("rotate_head", &body) {
        PlayEvent::RotateHead { eid, head_yaw } => {
            assert_eq!(eid, 9);
            assert_eq!(head_yaw, 45.0);
        }
        other => panic!("expected RotateHead, got {other:?}"),
    }

    let body = velocity_pkt(11, 16000, -8000, 4000);
    match s2c("set_entity_motion", &body) {
        PlayEvent::SetEntityMotion { eid, vx, vy, vz } => {
            assert_eq!(eid, 11);
            assert_eq!(vx, 2.0);
            assert_eq!(vy, -1.0);
            assert_eq!(vz, 0.5);
        }
        other => panic!("expected SetEntityMotion, got {other:?}"),
    }

    let body = entity_event_pkt(13, 2);
    match s2c("entity_event", &body) {
        PlayEvent::EntityEvent { eid, status } => {
            assert_eq!(eid, 13);
            assert_eq!(status, 2);
        }
        other => panic!("expected EntityEvent, got {other:?}"),
    }

    let body = spawn_typed_pkt(15, 40, 1.0, 70.0, 2.0);
    match s2c("add_entity", &body) {
        PlayEvent::AddEntity {
            eid,
            entity_type,
            x,
            y,
            z,
            ..
        } => {
            assert_eq!(eid, 15);
            assert_eq!(entity_type, 40);
            assert_eq!((x, y, z), (1.0, 70.0, 2.0));
        }
        other => panic!("expected AddEntity, got {other:?}"),
    }
}

#[test]
fn s2c_set_entity_data_roundtrip() {
    let entries = [
        MetaEntry::new(META_INDEX_SHARED_FLAGS, MetaValue::Byte(0x8A)),
        MetaEntry::new(META_INDEX_POSE, MetaValue::Pose(2)),
    ];
    let body = encode_set_entity_data(21, &entries);
    match s2c("set_entity_data", &body) {
        PlayEvent::SetEntityData {
            eid, raw_entries, ..
        } => {
            assert_eq!(eid, 21);
            let decoded = cwire::decode_entity_metadata(&raw_entries)
                .expect("entity metadata decodes");
            assert_eq!(decoded.len(), 2);
            assert_eq!(decoded[0].index, META_INDEX_SHARED_FLAGS);
            assert_eq!(decoded[1].index, META_INDEX_POSE);
        }
        other => panic!("expected SetEntityData, got {other:?}"),
    }

    let body = encode_player_pose_metadata(22, true, false, true);
    match s2c("set_entity_data", &body) {
        PlayEvent::SetEntityData { eid, raw_entries, .. } => {
            assert_eq!(eid, 22);
            assert!(
                !cwire::decode_entity_metadata(&raw_entries)
                    .expect("pose metadata decodes")
                    .is_empty()
            );
        }
        other => panic!("expected SetEntityData, got {other:?}"),
    }
}

#[test]
fn s2c_block_entity_data_roundtrip() {
    let _guard = crate::world_guard();
    let body = sign_entity_pkt(DimId::Overworld, 3, 64, -5);
    match s2c("block_entity_data", &body) {
        PlayEvent::BlockEntityData {
            pos, kind, nbt_bytes, ..
        } => {
            assert_eq!(pos, [3, 64, -5]);
            assert_eq!(kind, 7, "air block entity fallback type");
            assert_eq!(nbt_bytes.first(), Some(&10), "NBT compound tag");
        }
        other => panic!("expected BlockEntityData, got {other:?}"),
    }
}

#[test]
fn s2c_system_chat_and_player_chat_roundtrip() {
    match s2c("system_chat", &system_chat("system hello")) {
        PlayEvent::SystemChat { text, overlay } => {
            assert!(text.contains("system hello"), "got {text:?}");
            assert!(!overlay);
        }
        other => panic!("expected SystemChat, got {other:?}"),
    }

    let envelope = ChatMessageEnvelope {
        sender: [0x42u8; 16],
        message: "signed hello".into(),
        timestamp_ms: 1_700_000_000_000,
        salt: 99,
        signature: Some([0x07u8; 256]),
        message_count: 2,
        acknowledged_bitset: [1, 2, 3],
    };
    let frame = encode_player_chat_0x39(&envelope, 9, None, 2, "Alice");
    let mut rest = frame.as_slice();
    let _ = read_varint(&mut rest).expect("packet id");
    match s2c("player_chat", rest) {
        PlayEvent::PlayerChat {
            sender,
            index,
            signature,
            text,
            ..
        } => {
            assert_eq!(sender, [0x42u8; 16]);
            assert_eq!(index, 9);
            assert_eq!(signature, Some([0x07u8; 256]));
            assert_eq!(text, "signed hello");
        }
        other => panic!("expected PlayerChat, got {other:?}"),
    }

    let nbt = chat_nbt("disguised body");
    let frame = encode_disguised_chat_0x1e(&nbt, 4, "Steve");
    let mut rest = frame.as_slice();
    let _ = read_varint(&mut rest).expect("packet id");
    match s2c("disguised_chat", rest) {
        PlayEvent::DisguisedChat { text, .. } => {
            assert!(text.contains("disguised body"), "got {text:?}");
        }
        other => panic!("expected DisguisedChat, got {other:?}"),
    }
}

#[test]
fn s2c_commands_graph_roundtrip() {
    let child = crate::brigadier::ArgumentBuilder::<()>::literal("wirecmd")
        .executes(|_| Ok(1))
        .build();
    let root = crate::brigadier::CommandNode::<()>::root();
    root.add_child(child).expect("add child");
    let body = brigadier_wire::commands_payload(&root).expect("commands payload");
    let graph = cwire::decode_commands(&body).expect("commands decode");
    assert_eq!(graph.nodes.len(), 2, "root + literal node");
    assert_eq!(graph.root, 0);
    assert!(graph.executable_count() >= 1);
}

#[test]
fn s2c_command_suggestions_roundtrip() {
    let response = brigadier_wire::CommandSuggestionsResponse {
        transaction_id: 3,
        start: 1,
        length: 4,
        entries: vec![
            brigadier_wire::SuggestionEntry::new("forge"),
            brigadier_wire::SuggestionEntry::new("minecraft:pick"),
        ],
    };
    let body = brigadier_wire::command_suggestions_response_payload(&response)
        .expect("suggestions payload");
    match s2c("command_suggestions", &body) {
        PlayEvent::CommandSuggestions {
            transaction_id,
            start,
            length,
            matches,
        } => {
            assert_eq!(transaction_id, 3);
            assert_eq!(start, 1);
            assert_eq!(length, 4);
            let texts: Vec<&str> = matches.iter().map(|m| m.text.as_str()).collect();
            assert_eq!(texts, vec!["forge", "minecraft:pick"]);
        }
        other => panic!("expected CommandSuggestions, got {other:?}"),
    }
}

#[test]
fn s2c_container_set_data_roundtrip() {
    let frame = WindowPropertyUpdate {
        property: 5,
        value: -7,
    }
    .encode(2);
    match s2c("container_set_data", &frame) {
        PlayEvent::ContainerSetData {
            window_id,
            property,
            value,
        } => {
            assert_eq!(window_id, 2);
            assert_eq!(property, 5);
            assert_eq!(value, -7);
        }
        other => panic!("expected ContainerSetData, got {other:?}"),
    }
}

#[test]
fn s2c_chat_completion_and_delete_roundtrip() {
    let (id, body) =
        encode_play_custom_chat_completions(1, &["one".to_string(), "two".to_string()]);
    assert!(id > 0);
    match s2c("custom_chat_completions", &body) {
        PlayEvent::ChatCompletions { action, entries } => {
            assert_eq!(action, 1);
            assert_eq!(entries, vec!["one".to_string(), "two".to_string()]);
        }
        other => panic!("expected ChatCompletions, got {other:?}"),
    }

    let signature = [0x09u8; 256];
    let (id, body) = encode_play_delete_chat(PlayChatDeletion::Signature(&signature))
        .expect("signature deletion encodes");
    assert!(id > 0);
    match s2c("delete_chat", &body) {
        PlayEvent::DeleteChat {
            message_index,
            signature: sig,
        } => {
            assert_eq!(message_index, None);
            assert_eq!(sig, Some(signature));
        }
        other => panic!("expected DeleteChat, got {other:?}"),
    }

    let (id, body) =
        encode_play_delete_chat(PlayChatDeletion::Indexed(4)).expect("indexed deletion");
    assert!(id > 0);
    match s2c("delete_chat", &body) {
        PlayEvent::DeleteChat {
            message_index,
            signature,
        } => {
            assert_eq!(message_index, Some(4));
            assert_eq!(signature, None);
        }
        other => panic!("expected DeleteChat, got {other:?}"),
    }
}

#[test]
fn teleport_in_dimension_resets_fall_from_lastp_and_fall_distance() {
    let _guard = crate::world_guard();
    let (me, _peer) = crate::effect_tests::client_pair();
    {
        let mut t = me.transform.lock_unpoison();
        t.pos = (0.5, 120.0, 0.5, 0.0, 0.0, false);
        t.fall_from = 120.0;
        t.lastp = (0.5, 120.0, 0.5);
    }
    crate::landing::save_player_fall_state(me.eid, 42.0, 120.0);
    assert_eq!(crate::landing::player_fall_distance(&me), 42.0);
    {
        let mut sock = me.sock.lock_unpoison();
        crate::teleport_in_dimension(&me, &mut sock, (10.5, 64.0, -5.5, 90.0, 0.0));
    }
    assert_eq!(*me.fall_from_guard(), 64.0);
    assert_eq!(*me.lastp_guard(), (10.5, 64.0, -5.5));
    assert_eq!(crate::landing::player_fall_distance(&me), 0.0);
}
