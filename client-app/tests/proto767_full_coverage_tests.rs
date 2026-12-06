// SPDX-License-Identifier: LGPL-3.0-or-later
//! Protocol 767 (Minecraft 1.21.1) full packet coverage: the remaining
//! clientbound configuration/login/play bodies and every serverbound encoder
//! this tree was missing decode and encode their exact vanilla wire layout, and
//! malformed frames fail closed instead of being swallowed.
//!
//! Layouts are the decompiled 1.21.1 shapes: `ClientboundCommandsPacket`
//! (`acn`), `ClientboundUpdateRecipesPacket` (`agc`) with the
//! `minecraft:recipe_serializer` registry, `ArgumentTypeInfos` (`ip`), and the
//! common/cookie/login packets (`zn`, `zs`, `zv`, `zw`, `zo`, `zu`, `aip`,
//! `abp`, `aix`, `abs`, plus the serverbound play packets `agl`, `agm`, `agn`,
//! `agp`, `agr`, `agv`, `aab`, `aha`, `ahc`, `ahe`, `ahg$d`, `ahz`, `aia`,
//! `aib`).

use megu_client::protocol::{
    brand_payload, decode_commands, decode_custom_report_details, decode_feature_flags,
    decode_login_plugin_request, decode_play_custom_payload, decode_remove_resource_pack,
    decode_server_links, decode_store_cookie, decode_update_recipes, decode_update_tags,
    encode_block_entity_tag_query, encode_change_difficulty, encode_chat_ack,
    encode_chat_command_signed, encode_chat_session_update, encode_configuration_acknowledged,
    encode_cookie_response, encode_custom_payload, encode_debug_sample_subscription,
    encode_entity_tag_query, encode_jigsaw_generate, encode_login_plugin_response,
    encode_move_player_status_only, encode_set_jigsaw_block, encode_set_structure_block,
    encode_sign_update, legacy_server_list_ping_bytes, pack_position, write_string, write_varint,
    JigsawPlacement, StructureBlockUpdate, WireRecipeEntry, CLIENT_BRAND, MESSAGE_SIGNATURE_BYTES,
};
use megu_proto::{PacketDir, PacketPhase, ProtocolVersion, VersionRouter};

// ---------------------------------------------------------------------------
// Wire builders (test-side mirrors of the canonical 767 layouts)
// ---------------------------------------------------------------------------

fn vi(value: i32) -> Vec<u8> {
    let mut b = Vec::new();
    write_varint(&mut b, value);
    b
}

fn utf(text: &str) -> Vec<u8> {
    let mut b = Vec::new();
    write_string(&mut b, text);
    b
}

fn cat(parts: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for part in parts {
        out.extend_from_slice(part);
    }
    out
}

/// One `ItemStack` (`cuq.h`): count, then for a non-empty stack the item id and
/// an empty component patch.
fn item_stack(item: i32, count: i32) -> Vec<u8> {
    cat(&[&vi(count), &vi(item), &vi(0), &vi(0)])
}

/// One `Ingredient` (`cyw.b`): a VarInt count of non-empty item stacks.
fn ingredient(item: i32) -> Vec<u8> {
    cat(&[&vi(1), &item_stack(item, 1)])
}

fn pos(pos: [i32; 3]) -> [u8; 8] {
    pack_position(pos).to_be_bytes()
}

fn v767_table() -> megu_proto::ProtocolTable {
    VersionRouter::with_v767_and_v777()
        .select(ProtocolVersion::V1_21_1.number())
        .expect("select v767")
        .table()
        .clone()
}

// ---------------------------------------------------------------------------
// 0x11 commands — the Brigadier graph
// ---------------------------------------------------------------------------

/// A three-node tree vanilla would send for `/say <message>`: root -> literal
/// `say` (executable) -> argument `message` with a custom suggestion provider.
fn say_tree_body() -> Vec<u8> {
    cat(&[
        &vi(3),
        // root: kind 0, one child
        &cat(&[&[0x00], &vi(1), &vi(1)]),
        // `say`: literal (0x01) + executable (0x04), one child
        &cat(&[&[0x05], &vi(1), &vi(2), &utf("say")]),
        // `message`: argument (0x02) + custom suggestions (0x10). Type 19 is
        // `minecraft:message`, a singleton parser with no payload.
        &cat(&[
            &[0x12],
            &vi(0),
            &utf("message"),
            &vi(19),
            &utf("minecraft:ask_server"),
        ]),
        &vi(0),
    ])
}

#[test]
fn commands_decodes_every_node_kind_and_the_root_index() {
    let graph = decode_commands(&say_tree_body()).expect("commands body decodes");
    assert_eq!(graph.nodes.len(), 3);
    assert_eq!(graph.root, 0);
    assert_eq!(graph.nodes[0].children, vec![1]);
    assert!(graph.nodes[0].name.is_empty());
    assert_eq!(graph.nodes[1].name, "say");
    assert!(graph.nodes[1].is_literal());
    assert!(graph.nodes[1].is_executable());
    assert_eq!(graph.nodes[1].children, vec![2]);
    assert!(graph.nodes[2].is_argument());
    assert_eq!(graph.nodes[2].name, "message");
    assert_eq!(graph.nodes[2].argument_type, Some(19));
    assert_eq!(
        graph.nodes[2].suggestions.as_deref(),
        Some("minecraft:ask_server")
    );
    assert_eq!(graph.top_level_literals(), vec!["say"]);
    assert_eq!(graph.executable_count(), 1);
    assert!(graph.root_node().is_some());
}

#[test]
fn commands_walks_numeric_and_string_parser_payloads_exactly() {
    // `brigadier:integer` (3) with both bounds present, and `brigadier:string`
    // (5) in greedy mode: the numeric bounds and the string mode are the only
    // payload bytes either parser writes.
    let body = cat(&[
        &vi(3),
        &cat(&[&[0x00], &vi(2), &vi(1), &vi(2)]),
        &cat(&[
            &[0x02],
            &vi(0),
            &utf("count"),
            &vi(3),
            &[0x03],
            &(-10i32).to_be_bytes(),
            &10i32.to_be_bytes(),
        ]),
        &cat(&[&[0x02], &vi(0), &utf("text"), &vi(5), &vi(2)]),
        &vi(0),
    ]);
    let graph = decode_commands(&body).expect("bounded integer + greedy string decode");
    assert_eq!(graph.nodes.len(), 3);
    assert_eq!(graph.nodes[1].argument_type, Some(3));
    assert_eq!(graph.nodes[2].argument_type, Some(5));

    // An out-of-range `StringType` ordinal is a malformed enum id.
    let body = cat(&[
        &vi(2),
        &cat(&[&[0x00], &vi(1), &vi(1)]),
        &cat(&[&[0x02], &vi(0), &utf("text"), &vi(5), &vi(3)]),
        &vi(0),
    ]);
    let err = decode_commands(&body).expect_err("invalid string mode is refused");
    assert!(err.contains("invalid brigadier:string mode 3"), "{err}");
}

#[test]
fn commands_walks_resource_argument_registry_keys() {
    // `minecraft:resource_or_tag` (43) writes the registry key it draws from.
    let body = cat(&[
        &vi(2),
        &cat(&[&[0x00], &vi(1), &vi(1)]),
        &cat(&[&[0x02], &vi(0), &utf("id"), &vi(43), &utf("minecraft:item")]),
        &vi(0),
    ]);
    let graph = decode_commands(&body).expect("resource argument decodes");
    assert_eq!(graph.nodes[1].argument_type, Some(43));
}

#[test]
fn commands_fails_closed_on_unknown_argument_type() {
    let body = cat(&[
        &vi(2),
        &cat(&[&[0x00], &vi(1), &vi(1)]),
        // 200 is outside the 1.21.1 `minecraft:command_argument_type` registry,
        // so the payload length is unknown and the walk must refuse.
        &cat(&[&[0x02], &vi(0), &utf("x"), &vi(200)]),
        &vi(0),
    ]);
    let err = decode_commands(&body).expect_err("unknown parser id is refused");
    assert!(
        err.contains("unknown command argument type id 200"),
        "{err}"
    );
}

#[test]
fn commands_fails_closed_on_out_of_range_indices() {
    // One node whose only child index is outside the array.
    let body = cat(&[&vi(1), &cat(&[&[0x00], &vi(1), &vi(7)]), &vi(0)]);
    let err = decode_commands(&body).expect_err("child index out of range");
    assert!(err.contains("child index 7"), "{err}");

    // A root index outside the array.
    let body = cat(&[&vi(1), &cat(&[&[0x00], &vi(0)]), &vi(3)]);
    let err = decode_commands(&body).expect_err("root index out of range");
    assert!(err.contains("command root index 3"), "{err}");
}

#[test]
fn commands_fails_closed_on_unreachable_nodes() {
    // Node 1 is never referenced: vanilla's builder would drop it from the
    // dispatcher, so the frame is refused rather than half-applied.
    let body = cat(&[
        &vi(2),
        &cat(&[&[0x00], &vi(0)]),
        &cat(&[&[0x01], &vi(0), &utf("orphan")]),
        &vi(0),
    ]);
    let err = decode_commands(&body).expect_err("unreachable node is refused");
    assert!(err.contains("not reachable from the root"), "{err}");
}

#[test]
fn commands_fails_closed_on_truncation_and_trailing_bytes() {
    let body = say_tree_body();
    let err = decode_commands(&body[..body.len() - 1]).expect_err("truncated tree");
    assert!(!err.is_empty());

    let mut trailing = body;
    trailing.push(0x00);
    let err = decode_commands(&trailing).expect_err("trailing byte");
    assert!(err.contains("trailing bytes"), "{err}");
}

#[test]
fn commands_rejects_a_suggestion_provider_on_a_bodyless_node() {
    let body = cat(&[
        &vi(1),
        // kind 0 (root) with the suggestions flag: no provider can attach.
        &cat(&[&[0x10], &vi(0), &utf("minecraft:ask_server")]),
        &vi(0),
    ]);
    let err = decode_commands(&body).expect_err("root node cannot carry suggestions");
    assert!(err.contains("cannot carry a suggestion provider"), "{err}");
}

// ---------------------------------------------------------------------------
// 0x77 update_recipes — every serializer family
// ---------------------------------------------------------------------------

fn recipes_body() -> Vec<u8> {
    cat(&[
        &vi(8),
        // 0 crafting_shaped: group, category, width, height, grid, result, show
        &utf("minecraft:shaped"),
        &vi(0),
        &utf(""),
        &vi(0),
        &vi(1),
        &vi(1),
        &ingredient(5),
        &item_stack(9, 1),
        &[0x00],
        // 1 crafting_shapeless: group, category, count, ingredients, result
        // (1.21.1 `czj$a` has no `show_notification` byte).
        &utf("minecraft:shapeless"),
        &vi(1),
        &utf("logs"),
        &vi(3),
        &vi(2),
        &ingredient(5),
        &ingredient(6),
        &item_stack(9, 4),
        // 2 crafting_special_armordye: one CraftingBookCategory
        &utf("minecraft:special"),
        &vi(2),
        &vi(3),
        // 15 smelting: group, category, ingredient, result, experience, time
        &utf("minecraft:smelting"),
        &vi(15),
        &utf(""),
        &vi(0),
        &ingredient(20),
        &item_stack(21, 1),
        &0.35f32.to_be_bytes(),
        &vi(200),
        // 19 stonecutting: group, ingredient, result
        &utf("minecraft:stonecutting"),
        &vi(19),
        &utf(""),
        &ingredient(5),
        &item_stack(7, 1),
        // 20 smithing_transform: template, base, addition, result
        &utf("minecraft:smithing"),
        &vi(20),
        &ingredient(1),
        &ingredient(2),
        &ingredient(3),
        &item_stack(4, 1),
        // 21 smithing_trim: template, base, addition
        &utf("minecraft:trim"),
        &vi(21),
        &ingredient(1),
        &ingredient(2),
        &ingredient(3),
        // 22 crafting_decorated_pot: one CraftingBookCategory
        &utf("minecraft:pot"),
        &vi(22),
        &vi(1),
    ])
}

#[test]
fn update_recipes_decodes_every_serializer_family() {
    let entries = decode_update_recipes(&recipes_body()).expect("recipe table decodes");
    let expected: Vec<WireRecipeEntry> = [
        ("minecraft:shaped", 0),
        ("minecraft:shapeless", 1),
        ("minecraft:special", 2),
        ("minecraft:smelting", 15),
        ("minecraft:stonecutting", 19),
        ("minecraft:smithing", 20),
        ("minecraft:trim", 21),
        ("minecraft:pot", 22),
    ]
    .into_iter()
    .map(|(id, serializer)| WireRecipeEntry {
        id: id.to_string(),
        serializer,
    })
    .collect();
    assert_eq!(entries, expected);
}

#[test]
fn update_recipes_fails_closed_on_unknown_serializer() {
    let body = cat(&[&vi(1), &utf("mymod:odd"), &vi(99), &vi(0)]);
    let err = decode_update_recipes(&body).expect_err("unknown serializer id is refused");
    assert!(err.contains("unknown recipe serializer id 99"), "{err}");
}

#[test]
fn update_recipes_fails_closed_on_an_empty_result_stack() {
    // `cuq.i` refuses an empty stack, so a stonecutting entry with no result
    // must not decode.
    let body = cat(&[
        &vi(1),
        &utf("minecraft:stonecutting"),
        &vi(19),
        &utf(""),
        &ingredient(5),
        &vi(0),
    ]);
    let err = decode_update_recipes(&body).expect_err("empty result is refused");
    assert!(err.contains("empty item stack"), "{err}");
}

#[test]
fn update_recipes_fails_closed_on_truncation_and_trailing_bytes() {
    let body = recipes_body();
    let err = decode_update_recipes(&body[..body.len() - 2]).expect_err("truncated table");
    assert!(!err.is_empty());

    let mut trailing = body;
    trailing.push(0x7f);
    let err = decode_update_recipes(&trailing).expect_err("trailing byte");
    assert!(err.contains("trailing bytes"), "{err}");

    // A declared count that cannot fit the frame is refused before any entry is
    // read.
    let err = decode_update_recipes(&cat(&[&vi(1000)])).expect_err("impossible count");
    assert!(
        err.contains("recipe count exceeds remaining input"),
        "{err}"
    );
}

// ---------------------------------------------------------------------------
// Configuration clientbound bodies
// ---------------------------------------------------------------------------

#[test]
fn configuration_custom_payload_decodes_the_server_brand() {
    let body = cat(&[&utf("minecraft:brand"), &utf(CLIENT_BRAND)]);
    let frame = decode_play_custom_payload(&body).expect("brand announce decodes");
    assert_eq!(frame.channel, "minecraft:brand");
    assert_eq!(frame.brand.as_deref(), Some(CLIENT_BRAND));

    let body = cat(&[&utf("megu:config"), &[1, 2, 3]]);
    let frame = decode_play_custom_payload(&body).expect("generic channel decodes");
    assert_eq!(frame.channel, "megu:config");
    assert_eq!(frame.payload, &[1, 2, 3]);
    assert_eq!(frame.brand, None);
}

#[test]
fn configuration_store_cookie_round_trips_both_forms() {
    let body = cat(&[&utf("megu:token"), &vi(3), &[7, 8, 9]]);
    let (key, payload) = decode_store_cookie(&body).expect("cookie decodes");
    assert_eq!(key, "megu:token");
    assert_eq!(payload, vec![7, 8, 9]);

    let err = decode_store_cookie(&cat(&[&utf("megu:token"), &vi(5130)]))
        .expect_err("oversized cookie payload");
    assert!(err.contains("exceeds 5120"), "{err}");

    let err = decode_store_cookie(&cat(&[&utf("megu:token"), &vi(1), &[1], &[0]]))
        .expect_err("trailing byte after the payload");
    assert!(err.contains("trailing bytes"), "{err}");
}

#[test]
fn configuration_remove_resource_pack_decodes_the_optional_uuid() {
    assert_eq!(decode_remove_resource_pack(&[0x00]).unwrap(), None);
    let uuid = [0xABu8; 16];
    let body = cat(&[&[0x01], &uuid]);
    assert_eq!(decode_remove_resource_pack(&body).unwrap(), Some(uuid));
    let err = decode_remove_resource_pack(&cat(&[&[0x01], &[0u8; 8]]))
        .expect_err("half a uuid is malformed");
    assert!(!err.is_empty());
}

#[test]
fn configuration_feature_flags_decode_the_identifier_list() {
    let body = cat(&[
        &vi(2),
        &utf("minecraft:vanilla"),
        &utf("minecraft:trade_rebalance"),
    ]);
    let features = decode_feature_flags(&body).expect("feature flags decode");
    assert_eq!(
        features,
        vec![
            "minecraft:vanilla".to_string(),
            "minecraft:trade_rebalance".to_string()
        ]
    );
    let err = decode_feature_flags(&cat(&[&vi(1)])).expect_err("missing identifier");
    assert!(!err.is_empty());
}

#[test]
fn configuration_custom_report_details_decode_the_pair_map() {
    let body = cat(&[
        &vi(1),
        &utf("megu.issue"),
        &utf("https://example.invalid/report"),
    ]);
    let details = decode_custom_report_details(&body).expect("report details decode");
    assert_eq!(
        details,
        vec![(
            "megu.issue".to_string(),
            "https://example.invalid/report".to_string()
        )]
    );
    let err = decode_custom_report_details(&cat(&[&utf("key"), &utf("value")]))
        .expect_err("missing count");
    assert!(!err.is_empty());
}

#[test]
fn configuration_server_links_decode_both_label_kinds() {
    let body = cat(&[
        &vi(2),
        // built-in label id 0 (`bug_report`)
        &cat(&[&[0x01], &vi(0), &utf("https://example.invalid/bugs")]),
        // custom component label: an empty compound
        &cat(&[
            &[0x00],
            &[0x0a, 0x00],
            &utf("https://example.invalid/support"),
        ]),
    ]);
    let links = decode_server_links(&body).expect("server links decode");
    assert_eq!(links.len(), 2);
    assert_eq!(links[0].label, Some(0));
    assert_eq!(links[0].custom_label_nbt, None);
    assert_eq!(links[0].url, "https://example.invalid/bugs");
    assert_eq!(links[1].label, None);
    assert_eq!(
        links[1].custom_label_nbt.as_deref(),
        Some(&[0x0a, 0x00][..])
    );
    assert_eq!(links[1].url, "https://example.invalid/support");

    let err = decode_server_links(&cat(&[&vi(1), &[0x07, 0x00, 0x00]]))
        .expect_err("invalid label kind is refused");
    assert!(err.contains("invalid server link label kind 7"), "{err}");
}

#[test]
fn configuration_update_tags_decodes_registries_tags_and_ids() {
    let body = cat(&[
        &vi(1),
        &utf("minecraft:block"),
        &vi(1),
        &utf("minecraft:logs"),
        &vi(2),
        &vi(1),
        &vi(2),
    ]);
    let registries = decode_update_tags(&body).expect("update_tags decodes");
    assert_eq!(registries.len(), 1);
    assert_eq!(registries[0].registry, "minecraft:block");
    assert_eq!(
        registries[0].tags,
        vec![("minecraft:logs".to_string(), vec![1, 2])]
    );
}

// ---------------------------------------------------------------------------
// Login clientbound + serverbound
// ---------------------------------------------------------------------------

#[test]
fn login_plugin_request_decodes_the_trailing_payload() {
    let body = cat(&[&vi(7), &utf("megu:login"), &[1, 2, 3]]);
    let (message_id, channel, payload) = decode_login_plugin_request(&body).expect("query decodes");
    assert_eq!(message_id, 7);
    assert_eq!(channel, "megu:login");
    assert_eq!(payload, vec![1, 2, 3]);

    // A login query with no payload after the channel is legal.
    let body = cat(&[&vi(1), &utf("megu:login")]);
    assert_eq!(
        decode_login_plugin_request(&body).unwrap().2,
        Vec::<u8>::new()
    );

    let err = decode_login_plugin_request(&cat(&[&vi(1), &utf("nocolon")]))
        .expect_err("channel without a namespace is refused");
    assert!(err.contains("invalid channel"), "{err}");
}

#[test]
fn login_plugin_response_encodes_the_transaction_id_and_optional_payload() {
    let expected = cat(&[&vi(7), &[0x00]]);
    assert_eq!(encode_login_plugin_response(7, None).unwrap(), expected);

    let with_payload = encode_login_plugin_response(9, Some(&[4, 5][..])).unwrap();
    assert_eq!(with_payload, cat(&[&vi(9), &[0x01], &vi(2), &[4, 5]]));
}

#[test]
fn login_and_configuration_cookie_responses_share_the_payload_shape() {
    assert_eq!(
        encode_cookie_response("megu:token", None).unwrap(),
        cat(&[&utf("megu:token"), &[0x00]])
    );
    assert_eq!(
        encode_cookie_response("megu:token", Some(&[9][..])).unwrap(),
        cat(&[&utf("megu:token"), &[0x01], &vi(1), &[9]])
    );
    let err = encode_cookie_response("megu:token", Some(&[0u8; 5121][..]))
        .expect_err("oversized cookie payload is refused");
    assert!(err.contains("exceeds 5120"), "{err}");
}

// ---------------------------------------------------------------------------
// Play serverbound encoders
// ---------------------------------------------------------------------------

#[test]
fn play_custom_payload_encoder_validates_the_channel_and_cap() {
    let (name, body) = encode_custom_payload("megu:test", &[1, 2]).expect("payload encodes");
    assert_eq!(name, "custom_payload");
    assert_eq!(body, cat(&[&utf("megu:test"), &[1, 2]]));

    let err = encode_custom_payload("megu:UPPER", &[]).expect_err("uppercase channel");
    assert!(err.contains("invalid channel"), "{err}");

    let err = encode_custom_payload("megu:test", &[0u8; 32_768]).expect_err("oversized payload");
    assert!(err.contains("exceeds 32767"), "{err}");
}

#[test]
fn play_tag_query_and_difficulty_encoders_emit_their_varints() {
    let (name, body) = encode_block_entity_tag_query(3, [1, 64, -1]);
    assert_eq!(name, "block_entity_tag_query");
    assert_eq!(body, cat(&[&vi(3), &pos([1, 64, -1])]));

    let (name, body) = encode_entity_tag_query(4, 9);
    assert_eq!(name, "entity_tag_query");
    assert_eq!(body, cat(&[&vi(4), &vi(9)]));

    let (name, body) = encode_change_difficulty(2);
    assert_eq!(name, "change_difficulty");
    assert_eq!(body, vec![2]);

    let (name, body) = encode_chat_ack(5);
    assert_eq!(name, "chat_ack");
    assert_eq!(body, vi(5));

    let (name, body) = encode_debug_sample_subscription(0);
    assert_eq!(name, "debug_sample_subscription");
    assert_eq!(body, vi(0));

    let (name, body) = encode_move_player_status_only(true);
    assert_eq!(name, "move_player_status_only");
    assert_eq!(body, vec![1]);

    let (name, body) = encode_configuration_acknowledged();
    assert_eq!(name, "configuration_acknowledged");
    assert!(body.is_empty());

    let (name, body) = encode_jigsaw_generate([0, 70, 0], 5, true);
    assert_eq!(name, "jigsaw_generate");
    assert_eq!(body, cat(&[&pos([0, 70, 0]), &vi(5), &[0x01]]));
}

#[test]
fn play_chat_command_signed_encodes_signers_and_the_last_seen_window() {
    let signature = [7u8; MESSAGE_SIGNATURE_BYTES];
    let (name, body) = encode_chat_command_signed(
        "say hi",
        1_700_000_000_000,
        42,
        &[("Alice".to_string(), signature)],
        (0, [0x01, 0x02, 0x03]),
    )
    .expect("signed command encodes");
    assert_eq!(name, "chat_command_signed");
    let expected = cat(&[
        &utf("say hi"),
        &1_700_000_000_000i64.to_be_bytes(),
        &42i64.to_be_bytes(),
        &vi(1),
        &utf("Alice"),
        // `MessageSignature.Packed`: id + 1 == 0, then the full 256 bytes.
        &vi(0),
        &signature,
        &vi(0),
        &[0x01, 0x02, 0x03],
    ]);
    assert_eq!(body, expected);

    let too_many: Vec<(String, [u8; MESSAGE_SIGNATURE_BYTES])> = (0..9)
        .map(|index| (format!("p{index}"), [1u8; MESSAGE_SIGNATURE_BYTES]))
        .collect();
    let err = encode_chat_command_signed("say", 0, 0, &too_many, (0, [0; 3]))
        .expect_err("more than eight signers is refused");
    assert!(err.contains("more than 8"), "{err}");

    let long_name = [("a".repeat(17), [1u8; MESSAGE_SIGNATURE_BYTES])];
    let err = encode_chat_command_signed("say", 0, 0, &long_name, (0, [0; 3]))
        .expect_err("17-character signer name is refused");
    assert!(err.contains("longer than 16 characters"), "{err}");
}

#[test]
fn play_chat_session_update_encodes_the_profile_public_key() {
    let (name, body) =
        encode_chat_session_update([1u8; 16], 999, &[1, 2], &[3, 4]).expect("session encodes");
    assert_eq!(name, "chat_session_update");
    let expected = cat(&[
        &[1u8; 16],
        &999i64.to_be_bytes(),
        &vi(2),
        &[1, 2],
        &vi(2),
        &[3, 4],
    ]);
    assert_eq!(body, expected);

    let err = encode_chat_session_update([1u8; 16], 0, &[0u8; 4097], &[])
        .expect_err("oversized key blob is refused");
    assert!(err.contains("exceeds 4096"), "{err}");
}

#[test]
fn play_jigsaw_block_encoder_emits_locations_then_priorities() {
    let placement = JigsawPlacement {
        pos: [10, 20, 30],
        name: "minecraft:empty".to_string(),
        target: "minecraft:empty".to_string(),
        pool: "minecraft:village/plains/houses".to_string(),
        final_state: "minecraft:oak_planks".to_string(),
        joint_type: "aligned".to_string(),
        selection_priority: 10,
        placement_priority: 5,
    };
    let (name, body) = encode_set_jigsaw_block(&placement).expect("jigsaw block encodes");
    assert_eq!(name, "set_jigsaw_block");
    let expected = cat(&[
        &pos([10, 20, 30]),
        &utf("minecraft:empty"),
        &utf("minecraft:empty"),
        &utf("minecraft:village/plains/houses"),
        &utf("minecraft:oak_planks"),
        &utf("aligned"),
        &vi(10),
        &vi(5),
    ]);
    assert_eq!(body, expected);
}

#[test]
fn play_structure_block_encoder_emits_the_full_screen_state() {
    let update = StructureBlockUpdate {
        pos: [1, 2, 3],
        action: 1,
        mode: 0,
        name: "megu:test".to_string(),
        offset: [-1, 2, 3],
        size: [5, 6, 7],
        mirror: 1,
        rotation: 2,
        metadata: "meta".to_string(),
        integrity: 0.75,
        seed: 424242,
        ignore_entities: true,
        show_air: false,
        show_bounding_box: true,
    };
    let (name, body) = encode_set_structure_block(&update).expect("structure block encodes");
    assert_eq!(name, "set_structure_block");
    let expected = cat(&[
        &pos([1, 2, 3]),
        &vi(1),
        &vi(0),
        &utf("megu:test"),
        &[0xFF, 0x02, 0x03],
        &[5, 6, 7],
        &vi(1),
        &vi(2),
        &utf("meta"),
        &0.75f32.to_be_bytes(),
        // vanilla writes the seed as a VarLong, not a fixed eight bytes;
        // for a positive i32-range value the VarInt helper emits identical bytes
        &vi(424242),
        // ignore entities (0x01) + show bounding box (0x04)
        &[0x05],
    ]);
    assert_eq!(body, expected);

    let mut out_of_range = update.clone();
    out_of_range.offset = [49, 0, 0];
    let err = encode_set_structure_block(&out_of_range).expect_err("offset beyond ±48");
    assert!(err.contains("outside ±48"), "{err}");

    let mut oversized = update.clone();
    oversized.size = [49, 0, 0];
    let err = encode_set_structure_block(&oversized).expect_err("size beyond 48");
    assert!(err.contains("exceeds 48"), "{err}");

    let mut long_metadata = update;
    long_metadata.metadata = "m".repeat(129);
    let err = encode_set_structure_block(&long_metadata).expect_err("metadata cap");
    assert!(err.contains("longer than 128 characters"), "{err}");
}

#[test]
fn play_sign_update_encoder_caps_each_line() {
    let (name, body) = encode_sign_update([4, 5, 6], false, ["a", "b", "c", "d"]).expect("sign");
    assert_eq!(name, "sign_update");
    let expected = cat(&[
        &pos([4, 5, 6]),
        &[0x00],
        &utf("a"),
        &utf("b"),
        &utf("c"),
        &utf("d"),
    ]);
    assert_eq!(body, expected);

    let long = "x".repeat(385);
    let err = encode_sign_update([0, 0, 0], true, [&long, "", "", ""]).expect_err("line cap");
    assert!(err.contains("longer than 384 characters"), "{err}");
}

#[test]
fn brand_payload_is_one_utf_string_under_the_brand_channel() {
    assert_eq!(brand_payload(), utf(CLIENT_BRAND));
    let raw = cat(&[&utf("minecraft:brand"), &brand_payload()]);
    let frame = decode_play_custom_payload(&raw).expect("own brand announce decodes");
    assert_eq!(frame.brand.as_deref(), Some(CLIENT_BRAND));
}

// ---------------------------------------------------------------------------
// Handshake
// ---------------------------------------------------------------------------

#[test]
fn legacy_server_list_ping_is_the_unframed_byte_pair() {
    // No VarInt length prefix: the legacy probe is the raw `0xFE 0x01` pair.
    assert_eq!(legacy_server_list_ping_bytes(), [0xFE, 0x01]);
}

// ---------------------------------------------------------------------------
// Packet names resolve in the v767 table with the documented ids
// ---------------------------------------------------------------------------

#[test]
fn every_covered_packet_resolves_in_the_v767_table() {
    let table = v767_table();
    let cases: &[(PacketPhase, PacketDir, &str, u32)] = &[
        (
            PacketPhase::Handshake,
            PacketDir::Serverbound,
            "legacy_server_list_ping",
            0xfe,
        ),
        (
            PacketPhase::Login,
            PacketDir::Clientbound,
            "login_plugin_request",
            0x04,
        ),
        (
            PacketPhase::Login,
            PacketDir::Clientbound,
            "cookie_request",
            0x05,
        ),
        (
            PacketPhase::Login,
            PacketDir::Serverbound,
            "login_plugin_response",
            0x02,
        ),
        (
            PacketPhase::Login,
            PacketDir::Serverbound,
            "cookie_response",
            0x04,
        ),
        (
            PacketPhase::Configuration,
            PacketDir::Clientbound,
            "custom_payload",
            0x01,
        ),
        (
            PacketPhase::Configuration,
            PacketDir::Clientbound,
            "remove_resource_pack",
            0x08,
        ),
        (
            PacketPhase::Configuration,
            PacketDir::Clientbound,
            "store_cookie",
            0x0a,
        ),
        (
            PacketPhase::Configuration,
            PacketDir::Clientbound,
            "transfer",
            0x0b,
        ),
        (
            PacketPhase::Configuration,
            PacketDir::Clientbound,
            "feature_flags",
            0x0c,
        ),
        (
            PacketPhase::Configuration,
            PacketDir::Clientbound,
            "update_tags",
            0x0d,
        ),
        (
            PacketPhase::Configuration,
            PacketDir::Clientbound,
            "custom_report_details",
            0x0f,
        ),
        (
            PacketPhase::Configuration,
            PacketDir::Clientbound,
            "server_links",
            0x10,
        ),
        (
            PacketPhase::Configuration,
            PacketDir::Serverbound,
            "cookie_response",
            0x01,
        ),
        (
            PacketPhase::Configuration,
            PacketDir::Serverbound,
            "custom_payload",
            0x02,
        ),
        (
            PacketPhase::Configuration,
            PacketDir::Serverbound,
            "resource_pack_response",
            0x06,
        ),
        (PacketPhase::Play, PacketDir::Clientbound, "commands", 0x11),
        (
            PacketPhase::Play,
            PacketDir::Clientbound,
            "update_recipes",
            0x77,
        ),
        (
            PacketPhase::Play,
            PacketDir::Serverbound,
            "block_entity_tag_query",
            0x01,
        ),
        (
            PacketPhase::Play,
            PacketDir::Serverbound,
            "change_difficulty",
            0x02,
        ),
        (PacketPhase::Play, PacketDir::Serverbound, "chat_ack", 0x03),
        (
            PacketPhase::Play,
            PacketDir::Serverbound,
            "chat_command_signed",
            0x05,
        ),
        (
            PacketPhase::Play,
            PacketDir::Serverbound,
            "chat_session_update",
            0x07,
        ),
        (
            PacketPhase::Play,
            PacketDir::Serverbound,
            "configuration_acknowledged",
            0x0c,
        ),
        (
            PacketPhase::Play,
            PacketDir::Serverbound,
            "custom_payload",
            0x12,
        ),
        (
            PacketPhase::Play,
            PacketDir::Serverbound,
            "debug_sample_subscription",
            0x13,
        ),
        (
            PacketPhase::Play,
            PacketDir::Serverbound,
            "entity_tag_query",
            0x15,
        ),
        (
            PacketPhase::Play,
            PacketDir::Serverbound,
            "jigsaw_generate",
            0x17,
        ),
        (
            PacketPhase::Play,
            PacketDir::Serverbound,
            "move_player_status_only",
            0x1d,
        ),
        (
            PacketPhase::Play,
            PacketDir::Serverbound,
            "set_jigsaw_block",
            0x33,
        ),
        (
            PacketPhase::Play,
            PacketDir::Serverbound,
            "set_structure_block",
            0x34,
        ),
        (
            PacketPhase::Play,
            PacketDir::Serverbound,
            "sign_update",
            0x35,
        ),
    ];
    for (phase, dir, name, expected) in cases {
        assert_eq!(
            table.packet_id(*phase, *dir, name),
            Some(*expected),
            "wrong v767 id for {phase:?}/{dir:?}/{name}"
        );
    }
}
