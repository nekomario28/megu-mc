// SPDX-License-Identifier: LGPL-3.0-or-later

/// The pinned 1.21.1 entity-metadata vectors against this binary's own
/// `set_entity_data` writer.
///
/// `evidence/wire/entity_metadata_1211.json` is written by
/// `tools/entity_metadata_oracle.py` from the pinned server jar: for every
/// `EntityDataSerializers` id (`0..=30`) it records bytes the jar's own
/// `codec()` decodes and re-encodes identically, the constant each id is
/// registered from, the built-in variant registries' id -> bytes mapping, and
/// the payloads vanilla refuses. `proto/tests/entity_metadata_wire_oracle_tests.rs`
/// checks the canonical crate against it; this module checks the binary, which
/// cannot link that crate (see the section comment at the top of this file) and
/// therefore mirrors the table by hand. The mirror is the half that can drift,
/// so it is compared against the jar rather than against the canonical file.
#[cfg(test)]
mod entity_metadata_wire_oracle_tests {
    use super::*;

    const ARTIFACT: &str = include_str!("../../../evidence/wire/entity_metadata_1211.json");
    const JAR_SHA1: &str = "59353fb40c36d304f2035d51e7d6e6baa98dc05c";
    const PROTOCOL: i64 = 767;
    const SERIALIZER_COUNT: usize = 31;

    /// The serializers this binary has no `MetaValue` variant for, so no call
    /// site can put one on the wire. Naming them here makes adding a variant a
    /// deliberate edit to this list rather than a silently wider claim.
    const NO_WRITER: [u8; 13] =
        [2, 5, 10, 14, 15, 16, 17, 18, 25, 27, 28, 29, 30];

    /// The serializers whose payload vector needs a datapack registry the jar
    /// only fills with a pack loaded. Wolf and painting variants are still
    /// written by this binary; the artifact witnesses their offset from the
    /// decode branch each wire value takes instead of from an encoded reference.
    const NO_PINNED_BYTES: [u8; 2] = [23, 26];

    fn doc() -> megu_core::json::JsonValue {
        megu_core::json::parse_json(ARTIFACT).expect("the entity metadata artifact is JSON")
    }

    fn section<'a>(
        doc: &'a megu_core::json::JsonValue,
        key: &str,
    ) -> &'a [megu_core::json::JsonValue] {
        doc.get(key)
            .and_then(megu_core::json::JsonValue::as_array)
            .unwrap_or_else(|| panic!("{key} is not an array"))
    }

    fn field_str<'a>(row: &'a megu_core::json::JsonValue, key: &str) -> &'a str {
        row.get_str(key)
            .unwrap_or_else(|| panic!("row has no string `{key}`: {row:?}"))
    }

    fn field_usize(row: &megu_core::json::JsonValue, key: &str) -> usize {
        usize::try_from(row.get_i64(key, -1)).unwrap_or_else(|_| panic!("row has no `{key}`"))
    }

    fn hex_bytes(hex: &str) -> Vec<u8> {
        assert_eq!(hex.len() % 2, 0, "odd hex length in {hex:?}");
        hex.as_bytes()
            .chunks(2)
            .map(|pair| {
                u8::from_str_radix(std::str::from_utf8(pair).expect("ascii hex"), 16)
                    .expect("hex digit")
            })
            .collect()
    }

    /// The payload this binary writes for one entry, and the id its header names.
    fn framed_payload(index: u8, value: MetaValue) -> (u8, Vec<u8>) {
        let serializer = value.serializer();
        let body = encode_set_entity_data(7, &[MetaEntry::new(index, value)]);
        assert_eq!(body[0], 0x07, "entity id leads the body");
        assert_eq!(body[1], index, "index follows the entity id");
        assert_eq!(body[2], serializer, "the serializer id follows the index");
        assert_eq!(body[body.len() - 1], META_TERMINATOR, "body terminates");
        (serializer, body[3..body.len() - 1].to_vec())
    }

    /// The value one artifact row names, or `None` where this binary has no
    /// writer. Every label must land in one arm: a new generator vector is a
    /// decision here, not a silent skip.
    fn value_for(label: &str, payload: &[u8]) -> Option<MetaValue> {
        Some(match label {
            "byte_0x8a" => MetaValue::Byte(0x8a),
            "int_300" => MetaValue::Int(300),
            "float_1.5" => MetaValue::Float(1.5),
            "string_megu" => MetaValue::String("megu".into()),
            "optional_component_absent" => MetaValue::OptionalComponent(None),
            "optional_component_text_megu" => {
                MetaValue::OptionalComponent(Some(payload[1..].to_vec()))
            }
            "item_stack_empty" => MetaValue::ItemStack(payload.to_vec()),
            "boolean_true" => MetaValue::Boolean(true),
            "rotations_1.5_2.5_3" => MetaValue::Rotations([1.5, 2.5, 3.0]),
            "optional_block_pos_absent" => MetaValue::OptionalBlockPos(None),
            "optional_block_pos_1_64_-2" => MetaValue::OptionalBlockPos(Some((1, 64, -2))),
            "direction_3" => MetaValue::Direction(3),
            "optional_uuid_absent" => MetaValue::OptionalUuid(None),
            "optional_uuid_1_to_16" => {
                MetaValue::OptionalUuid(Some(payload[1..17].try_into().expect("sixteen id bytes")))
            }
            "villager_data_0_0_1" => MetaValue::VillagerData {
                kind: 0,
                profession: 0,
                level: 1,
            },
            "optional_unsigned_int_absent" => MetaValue::OptionalUnsignedInt(None),
            "optional_unsigned_int_5" => MetaValue::OptionalUnsignedInt(Some(5)),
            "pose_2" => MetaValue::Pose(2),
            "cat_variant_5" => MetaValue::CatVariant(5),
            "frog_variant_2" => MetaValue::FrogVariant(2),
            // Serializers this binary has no payload writer for.
            "long_2pow32"
            | "component_text_megu"
            | "block_pos_1_64_-2"
            | "block_state_5"
            | "optional_block_state_0"
            | "optional_block_state_5"
            | "compound_tag_empty"
            | "particle_angry_villager"
            | "particles_empty"
            | "particles_one_angry_villager"
            | "optional_global_pos_absent"
            | "sniffer_state_3"
            | "armadillo_state_2"
            | "vector3_1_2_3"
            | "quaternion_1_2_3_4" => return None,
            other => panic!("artifact row `{other}` names no value this test builds"),
        })
    }

    /// `OPTIONAL_COMPONENT` and the binary's `OptionalComponent` are the same name
    /// spelled for two audiences.
    fn normalized(name: &str) -> String {
        name.chars()
            .filter(|c| *c != '_')
            .flat_map(char::to_uppercase)
            .collect()
    }

    #[test]
    fn the_artifact_is_the_pinned_jar_table() {
        let doc = doc();
        assert_eq!(field_str(&doc, "minecraft"), "1.21.1");
        assert_eq!(doc.get_i64("protocol", -1), PROTOCOL);
        assert_eq!(field_str(&doc, "jar_sha1"), JAR_SHA1);
        assert_eq!(field_usize(&doc, "serializer_count"), SERIALIZER_COUNT);
    }

    /// The hardcoded registration table is the jar's own, id by id — including
    /// the ids with no producer: a spawn must neither invent an id past
    /// `QUATERNION` nor shift one.
    #[test]
    fn the_registration_table_is_the_jars_own() {
        let doc = doc();
        let rows = section(&doc, "serializers");
        assert_eq!(rows.len(), SERIALIZER_COUNT);
        assert_eq!(META_SERIALIZER_REGISTRATION.len(), SERIALIZER_COUNT);
        for (id, row) in rows.iter().enumerate() {
            assert_eq!(field_usize(row, "id"), id, "rows are in id order");
            let (table_id, table_name) = META_SERIALIZER_REGISTRATION[id];
            assert_eq!(usize::from(table_id), id, "table id {id}");
            assert_eq!(
                normalized(field_str(row, "name")),
                normalized(table_name),
                "id {id} is `{}` in the jar, `{table_name}` here",
                field_str(row, "name")
            );
        }
    }

    /// Every payload this binary can write, against the jar's bytes.
    #[test]
    fn every_written_payload_matches_the_pinned_bytes() {
        let doc = doc();
        let mut covered = std::collections::BTreeSet::new();
        for row in section(&doc, "vectors") {
            let id = field_usize(row, "id");
            let label = field_str(row, "label");
            let expected = hex_bytes(field_str(row, "payload_hex"));
            let Some(value) = value_for(label, &expected) else {
                continue;
            };
            let (serializer, payload) = framed_payload(0, value);
            assert_eq!(
                usize::from(serializer),
                id,
                "`{label}` names serializer {id} but writes {serializer}"
            );
            assert_eq!(payload, expected, "`{label}` does not match the jar");
            covered.insert(u8::try_from(id).expect("a serializer id"));
        }
        let expected_coverage: std::collections::BTreeSet<u8> = (0..SERIALIZER_COUNT as u8)
            .filter(|id| !NO_WRITER.contains(id) && !NO_PINNED_BYTES.contains(id))
            .collect();
        assert_eq!(
            covered, expected_coverage,
            "every serializer with a writer needs a pinned payload"
        );
    }

    /// The registry-reference offsets, the only serializers whose layout is an
    /// offset rather than a primitive.
    #[test]
    fn the_variant_offsets_are_the_vanilla_ones() {
        // Built-in registries: the bare id, measured in the artifact.
        let doc = doc();
        for (registry, build) in [
            ("cat_variant", MetaValue::CatVariant as fn(u32) -> MetaValue),
            (
                "frog_variant",
                MetaValue::FrogVariant as fn(u32) -> MetaValue,
            ),
        ] {
            let holders = doc
                .get("holders")
                .and_then(|holders| holders.get(registry))
                .and_then(megu_core::json::JsonValue::as_array)
                .unwrap_or_else(|| panic!("artifact has no `{registry}` holders"));
            assert!(!holders.is_empty(), "{registry} has no holder rows");
            for row in holders {
                let id = field_usize(row, "id");
                let measured = hex_bytes(field_str(row, "hex"));
                assert_eq!(
                    measured,
                    vec![u8::try_from(id).expect("a one-byte id")],
                    "{registry} id {id} is not the bare registry id in the jar"
                );
                let value = build(u32::try_from(id).expect("id fits"));
                assert_eq!(
                    framed_payload(0, value).1,
                    measured,
                    "{registry} id {id} is not written as the bare registry id"
                );
            }
        }
        // Datapack registries: `ByteBufCodecs.holder`, id + 1.
        assert_eq!(
            framed_payload(0, MetaValue::WolfVariant(5)).1,
            vec![0x06],
            "the wolf variant is the id plus one"
        );
        assert_eq!(
            framed_payload(0, MetaValue::PaintingVariant(5)).1,
            vec![0x06],
            "the painting variant is the id plus one"
        );
        assert_eq!(
            framed_payload(0, MetaValue::OptionalUnsignedInt(None)).1,
            vec![0x00],
            "an absent optional id is zero"
        );
        assert_eq!(
            framed_payload(0, MetaValue::OptionalUnsignedInt(Some(5))).1,
            vec![0x06],
            "a present optional id is the id plus one"
        );
    }

    /// `OptionalBlockState` keeps `0` for absent and writes the bare state id
    /// otherwise, so an explicit air state reads back as absent. This binary has
    /// no writer for it; the row pins the shape one would have to produce.
    #[test]
    fn the_optional_block_state_offset_is_not_an_offset() {
        let doc = doc();
        let rows = section(&doc, "vectors");
        let find = |label: &str| {
            rows.iter()
                .find(|row| field_str(row, "label") == label)
                .map(|row| field_str(row, "payload_hex").to_string())
                .unwrap_or_else(|| panic!("no `{label}` vector"))
        };
        assert_eq!(find("optional_block_state_0"), "00", "air reads as absent");
        assert_eq!(
            find("optional_block_state_5"),
            "05",
            "a state is its own id"
        );
    }

    /// The packet a client resolves field by field: an id this binary writes that
    /// the jar does not register, or a field pair the class trees do not define,
    /// is a body a vanilla client cannot read.
    #[test]
    fn every_written_field_pair_is_one_the_jar_defines() {
        let doc = doc();
        for row in section(&doc, "vectors") {
            let id = field_usize(row, "id");
            assert!(
                meta_serializer_registered(u8::try_from(id).expect("a serializer id")),
                "serializer {id} is not in the jar's registration order"
            );
        }
        assert!(
            META_SERIALIZER_REGISTRATION
                .iter()
                .all(|&(id, _)| meta_serializer_registered(id)),
            "the registration table names an id the jar does not register"
        );
        // The guard itself: a float at `Mob`'s flags index is refused.
        assert!(MetaEntry::new(15, MetaValue::Byte(0x04)).is_known_field());
        assert!(!MetaEntry::new(15, MetaValue::Float(20.0)).is_known_field());
    }

    /// Every pair the flat guard accepts is a pair some class tree in the jar
    /// declares.
    ///
    /// [`META_FIELD_TABLE`] is flat because a call site in this binary knows an
    /// index and a payload, not which class tree the entity belongs to. That
    /// costs it the per-kind half of the check, so what it can still be held to
    /// is that no row is invented: the table carried `(22, Boolean)` until the
    /// jar was asked, and `22` is a byte on every class that declares it.
    #[test]
    fn every_pair_the_flat_guard_accepts_is_one_the_jar_declares() {
        let doc = doc();
        let mut declared = std::collections::BTreeSet::new();
        for row in section(&doc, "fields") {
            declared.insert((field_usize(row, "index"), field_usize(row, "serializer")));
        }
        assert!(!declared.is_empty(), "the artifact carries no class fields");
        for &(index, serializer) in META_FIELD_TABLE {
            assert!(
                declared.contains(&(usize::from(index), usize::from(serializer))),
                "META_FIELD_TABLE accepts ({index}, {serializer}), which no inspected \
                 class tree declares"
            );
        }
    }
}


#[cfg(test)]
mod w11_ac_place_mining_tests {
    use super::*;

    #[test]
    fn place_recipe_pick_slot_ignores_armor_and_blocks_transmutation() {
        let mut inv: SlotMap = SlotMap::default();
        // Equipped armor slot 5 must never be pulled.
        inv.insert(5, (36, 1, Vec::new()));
        // Offhand slot 45 must never be pulled.
        inv.insert(45, (36, 1, Vec::new()));
        let ingredient: RbsIngredient = vec![
            RbsSlot { count: 1, item_id: 36, added: Vec::new(), removed: Vec::new() },
            RbsSlot { count: 1, item_id: 37, added: Vec::new(), removed: Vec::new() },
        ];
        assert!(
            place_recipe_pick_slot(&inv, None, &ingredient).is_none(),
            "armor and offhand slots must be excluded from recipe pulls"
        );

        // Slot 9 has a different plank variant (37) and slot 10 has plain item 36.
        inv.insert(9, (37, 4, Vec::new()));
        inv.insert(10, (36, 4, Vec::new()));
        // Existing grid stack holds item 36 with custom components; plain item 36
        // or variant 37 must NOT match it.
        let existing_custom: Stack = (36, 1, vec![(1, vec![0xAA])]);
        assert!(
            place_recipe_pick_slot(&inv, Some(&existing_custom), &ingredient).is_none(),
            "mismatched item or components must not merge into an existing grid stack"
        );

        // Matching exact item + components in slot 11 succeeds.
        inv.insert(11, (36, 2, vec![(1, vec![0xAA])]));
        let picked = place_recipe_pick_slot(&inv, Some(&existing_custom), &ingredient)
            .expect("exact item + component match in inventory slot 9..=44");
        assert_eq!(picked.0, 11);
        assert_eq!(picked.1, 36);
        assert_eq!(picked.2, vec![(1, vec![0xAA])]);
    }
}


#[cfg(test)]
mod w15_server_spawn_exec_tests {
    use super::*;

    #[test]
    fn non_player_end_arrival_resolves_safe_overworld_spawn() {
        let _guard = world_guard();
        let saved_spawn = *WORLD_SPAWN.lock_unpoison();
        let saved_safe = SAFE_WORLD_SPAWN_ACTIVE.swap(true, Ordering::Relaxed);
        let raw = (12.5, 64.0, -8.5, 0.0);
        *WORLD_SPAWN.lock_unpoison() = raw;

        let expected = resolve_safe_world_spawn_pos(DimId::Overworld, raw);
        let motion = [0.25, -0.1, 0.5];
        let arrival = non_player_end_arrival(DimId::End, motion);

        *WORLD_SPAWN.lock_unpoison() = saved_spawn;
        SAFE_WORLD_SPAWN_ACTIVE.store(saved_safe, Ordering::Relaxed);

        assert_eq!(arrival.dim, DimId::Overworld);
        assert_eq!(arrival.position, (expected.0, expected.1, expected.2));
        assert_eq!(arrival.motion, motion);
    }

    #[test]
    fn strip_book_formatting_removes_codes_and_control_chars() {
        assert_eq!(
            strip_book_formatting("§4Hello\n§lWorld\r\x07\x7f\u{0085}!", true),
            "Hello\nWorld!"
        );
        assert_eq!(
            strip_book_formatting("§kMy\nTitle\x1b", false),
            "MyTitle"
        );
        assert_eq!(strip_book_formatting("§§aBypass", false), "Bypass");
    }

    #[test]
    fn daylight_detector_invert_queues_recomputed_midnight_power() {
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let saved_time = WORLD_TIME.swap(18_000, Ordering::Relaxed);
        let (x, y, z) = (41_120, 120, 41_120);
        let prev = block_at_dim(DimId::Overworld, x, y, z);
        let detector = reg.state_of("minecraft:daylight_detector", None);
        set_block_dim(DimId::Overworld, x, y, z, detector);
        let clicked = block_at_dim(DimId::Overworld, x, y, z);

        let (client, _receiver) = crate::effect_tests::client_pair();
        let client = Arc::new(client);
        client.gm.set(1);
        pending_blocks()
            .lock_unpoison()
            .clear();

        let handled = try_use_block_family(&client, DimId::Overworld, (x, y, z), clicked, 0, 1);
        let world_state = block_at_dim(DimId::Overworld, x, y, z);
        let key = (
            DimId::Overworld,
            x.div_euclid(16),
            y.div_euclid(16),
            z.div_euclid(16),
        );
        let packed = (((x & 15) << 8) | ((z & 15) << 4) | (y & 15)) as u16;
        let queued_state = pending_blocks()
            .lock_unpoison()
            .get(&key)
            .and_then(|m| m.get(&packed))
            .copied();

        set_block_dim(DimId::Overworld, x, y, z, prev);
        WORLD_TIME.store(saved_time, Ordering::Relaxed);

        assert!(handled, "daylight_detector right-click must be handled");
        assert_eq!(
            reg.get_prop(world_state, "inverted").as_deref(),
            Some("true")
        );
        assert_eq!(
            reg.get_prop(world_state, "power").as_deref(),
            Some("11"),
            "inverted daylight detector at midnight must output power=11"
        );
        assert_eq!(
            queued_state,
            Some(world_state),
            "pending block update must carry recomputed power=11, not stale power=0"
        );
    }
}


#[cfg(all(test, megu_vanilla_data))]
mod w50_p8_parity_tests {
    use super::*;

    fn drain_packets(peer: &mut std::net::TcpStream) -> Vec<(i64, Vec<u8>)> {
        use std::io::Read;
        peer.set_read_timeout(Some(Duration::from_millis(120))).ok();
        let mut raw = Vec::new();
        let mut chunk = [0u8; 8192];
        let mut quiet = 0u8;
        while quiet < 2 {
            match peer.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    raw.extend_from_slice(&chunk[..n]);
                    quiet = 0;
                }
                Err(_) => quiet += 1,
            }
        }
        let mut out = Vec::new();
        let mut s = raw.as_slice();
        while let Some(len) = read_varint(&mut s) {
            if len < 0 || len as usize > s.len() {
                break;
            }
            let mut body = &s[..len as usize];
            s = &s[len as usize..];
            let Some(id) = read_varint(&mut body) else {
                break;
            };
            out.push((id, body.to_vec()));
        }
        out
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn tnt_flint_and_steel_damages_and_resyncs_slot() {
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let Some(flint) = name_to_item("flint_and_steel") else {
            return;
        };
        let (x, y, z) = (41_130, 120, 41_130);
        let prev = block_at_dim(DimId::Overworld, x, y, z);
        let tnt = reg.state_of("minecraft:tnt", None);
        set_block_dim(DimId::Overworld, x, y, z, tnt);
        let clicked = block_at_dim(DimId::Overworld, x, y, z);

        let (client, mut receiver) = crate::effect_tests::client_pair_with_eid(50_079);
        let client = Arc::new(client);
        client.gm.set(0);
        *client.pos_guard() = (f64::from(x) + 0.5, f64::from(y), f64::from(z) + 2.5, 0.0, 0.0, true);
        client
            .inv_guard()
            .insert(36, (flint, 1, Vec::new()));
        clients().lock_unpoison().push(Arc::clone(&client));
        let primed_before = primed().lock_unpoison().len();

        let handled = try_use_block_family(&client, DimId::Overworld, (x, y, z), clicked, 0, 3);
        clients().lock_unpoison().remove_by_eid(client.eid);
        let after_block = block_at_dim(DimId::Overworld, x, y, z);
        let slot_after = client
            .inv_guard()
            .get(&36)
            .cloned();
        let primed_after = primed().lock_unpoison().len();
        let spawned_eid = primed().lock_unpoison().last().map(|p| p.eid);

        set_block_dim(DimId::Overworld, x, y, z, prev);
        primed()
            .lock_unpoison()
            .truncate(primed_before);
        if let Some(eid) = spawned_eid {
            clear_entity_dim(eid);
        }

        let packets = drain_packets(&mut receiver);
        assert!(handled, "TNT flint_and_steel right-click must be handled");
        assert_eq!(after_block, 0, "TNT block must clear to air");
        assert_eq!(
            primed_after,
            primed_before + 1,
            "primed TNT entity must spawn"
        );
        assert!(
            packets.iter().any(|(id, _)| *id == 0x01),
            "S2C_ADD_ENTITY (0x01) must broadcast for primed TNT"
        );
        let st = slot_after.expect("flint_and_steel remains in hotbar slot 36");
        assert_eq!(
            comp_varint(&st.2, COMP_DAMAGE),
            Some(1),
            "flint_and_steel must take 1 durability damage"
        );
        assert!(
            packets.iter().any(|(id, _)| *id == 0x15),
            "S2C_CONTAINER_SET_SLOT (0x15) must sync damaged flint_and_steel to client"
        );
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn tnt_flint_and_steel_in_nether_sets_dim_and_broadcasts_spawn() {
        let _guard = world_guard();
        let Some(reg) = breg() else { return };
        let Some(flint) = name_to_item("flint_and_steel") else {
            return;
        };
        let (x, y, z) = (41_132, 64, 41_132);
        let prev = block_at_dim(DimId::Nether, x, y, z);
        let tnt = reg.state_of("minecraft:tnt", None);
        set_block_dim(DimId::Nether, x, y, z, tnt);
        let clicked = block_at_dim(DimId::Nether, x, y, z);

        let (client, mut receiver) = crate::effect_tests::client_pair_with_eid(50_081);
        let client = Arc::new(client);
        client.gm.set(0);
        *client.dim_guard() = DimId::Nether;
        *client.pos_guard() = (f64::from(x) + 0.5, f64::from(y), f64::from(z) + 2.5, 0.0, 0.0, true);
        client.inv_guard().insert(36, (flint, 1, Vec::new()));
        clients().lock_unpoison().push(Arc::clone(&client));
        let primed_before = primed().lock_unpoison().len();

        let handled = try_use_block_family(&client, DimId::Nether, (x, y, z), clicked, 0, 3);
        clients().lock_unpoison().remove_by_eid(client.eid);
        let spawned = primed().lock_unpoison().get(primed_before).copied();
        let spawned_dim = spawned.map(|p| entity_dim_of(p.eid));

        set_block_dim(DimId::Nether, x, y, z, prev);
        primed().lock_unpoison().truncate(primed_before);
        if let Some(p) = spawned {
            clear_entity_dim(p.eid);
        }

        let packets = drain_packets(&mut receiver);
        assert!(handled, "Nether TNT flint_and_steel right-click must be handled");
        assert_eq!(spawned_dim, Some(DimId::Nether), "primed TNT must inherit Nether dimension");
        assert!(
            packets.iter().any(|(id, _)| *id == 0x01),
            "S2C_ADD_ENTITY (0x01) must broadcast for Nether primed TNT"
        );
    }

    #[test]
    fn end_crystal_linked_destruction_damages_live_ender_dragon() {
        let _guard = world_guard();
        let old_fight = end_dragon_fight().lock_unpoison().take();
        let mut controller = EndDragonFightController::new(1234, 64);
        let init_events = controller.ensure_dragon_fight_initialized();
        let crystal_anchor = init_events
            .into_iter()
            .find_map(|ev| match ev {
                EndDragonFightEvent::MaterializeCrystal { position } => Some(position),
                _ => None,
            })
            .expect("initial fight must materialize at least one pillar crystal");
        let Some(dragon) = insert_live_mob_entity(
            31,
            DimId::End,
            (crystal_anchor[0], crystal_anchor[1], crystal_anchor[2], 0.0, 0.0),
            200.0,
            None,
        ) else {
            *end_dragon_fight().lock_unpoison() = old_fight;
            return;
        };
        let mut linked = false;
        for _ in 0..200 {
            if controller
                .tick(crystal_anchor)
                .iter()
                .any(|ev| matches!(ev, EndDragonFightEvent::CrystalBeam { .. }))
            {
                linked = true;
                break;
            }
        }
        assert!(linked, "dragon hovering at crystal anchor must establish healing beam");
        *end_dragon_fight().lock_unpoison() = Some(LiveDragonFight {
            controller,
            kills: 0,
            portal_open: false,
        });

        end_dragon_fight_crystal_destroyed(
            crystal_anchor[0],
            crystal_anchor[1],
            crystal_anchor[2],
        );
        let dragon_hp_after = *dragon.hp.lock_unpoison();
        let controller_hp_after = end_dragon_fight()
            .lock_unpoison()
            .as_ref()
            .map(|f| f.controller.dragon_hp());

        *end_dragon_fight().lock_unpoison() = old_fight;
        let _ = remove_live_mob(dragon.eid);

        assert_eq!(controller_hp_after, Some(190.0));
        assert!(
            (dragon_hp_after - 190.0).abs() < 1e-4,
            "destroying linked End crystal must deal 10.0 damage to live Ender Dragon, got {dragon_hp_after}"
        );
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn firework_rocket_use_on_spawns_broadcasts_and_consumes() {
        let _guard = world_guard();
        let Some(rocket) = name_to_item("firework_rocket") else {
            return;
        };
        let (client, mut receiver) = crate::effect_tests::client_pair_with_eid(50_083);
        let client = Arc::new(client);
        client.gm.set(0);
        *client.pos_guard() = (10.5, 65.0, 12.5, 180.0, 0.0, true);
        client
            .inv_guard()
            .insert(36, (rocket, 4, Vec::new()));
        clients()
            .lock_unpoison()
            .push(Arc::clone(&client));

        firework_rocket_use_on(&client, DimId::Overworld, (10, 64, 10), 1, (0.5, 1.0, 0.5), 36);

        clients()
            .lock_unpoison().remove_by_eid(client.eid);
        let spawned = fireworks()
            .iter()
            .find(|fw| fw.owner == client.eid)
            .map(|fw| (fw.x, fw.y, fw.z));
        fireworks()
            .retain(|fw| fw.owner != client.eid);
        let remaining = client
            .inv_guard()
            .get(&36)
            .map(|st| st.1);

        let packets = drain_packets(&mut receiver);
        assert_eq!(remaining, Some(3), "survival use_on must consume 1 firework_rocket");
        let (fx, fy, fz) = spawned.expect("firework_rocket entity must be spawned");
        assert!((fx - 10.5).abs() < 1e-6);
        assert!((fy - 65.15).abs() < 1e-6);
        assert!((fz - 10.5).abs() < 1e-6);
        assert!(
            packets.iter().any(|(id, _)| *id == 0x01),
            "S2C_ADD_ENTITY (0x01) must be broadcast for firework_rocket"
        );
        assert!(
            packets.iter().any(|(id, _)| *id == 0x15),
            "S2C_CONTAINER_SET_SLOT (0x15) must sync consumed firework_rocket slot"
        );
    }
}
