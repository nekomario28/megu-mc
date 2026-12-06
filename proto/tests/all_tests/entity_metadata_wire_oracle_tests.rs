//! The pinned 1.21.1 entity-metadata wire vectors against `megu_proto`.
//!
//! `evidence/wire/entity_metadata_1211.json` is written by
//! `tools/entity_metadata_oracle.py` from the pinned server jar. For every
//! `EntityDataSerializers` id the jar registers (`0..=30`) it records bytes the
//! jar's own `codec()` decodes and re-encodes to exactly the same payload, plus
//! vanilla's rendering of the decoded value — a row is not a second model of the
//! layout, it is that layout.
//!
//! This is the wire proof for the payload half of `set_entity_data`, and it is
//! deliberately byte-oriented rather than round-trip: encoding and then decoding
//! with this crate's own readers cannot catch a layout that is wrong on both
//! sides, which is how a structure-block seed written as eight fixed bytes
//! survived. The expected bytes come from the jar; the written bytes come from
//! [`megu_proto::entity_metadata`].
//!
//! What is checked:
//!
//! * the `0..=30` registration table, id by id;
//! * the payload every [`MetaValue`] writes per serializer, and the frame around
//!   it (`VarInt(entity id)`, `u8(index)`, `VarInt(serializer)`, payload, `0xff`);
//! * the registry-reference offsets, the only serializers whose layout is an
//!   offset rather than a primitive: cat/frog variants carry the bare registry id
//!   and wolf/painting variants the id plus one;
//! * that truncated payloads are refused by the reader that would face them.
//!
//! The artifact is tracked, so it is compiled in: a missing or renamed file is a
//! build error rather than a silently skipped oracle.

use megu_core::json::{parse_json, JsonValue};
use megu_proto::entity_metadata::{
    encode_set_entity_data, encode_set_entity_data_payload, expected_serializer,
    set_entity_data_packet_id, validate_entry, MetaEntityKind, MetaEntry, MetaSerializer, MetaValue,
    METADATA_TERMINATOR,
};
use megu_proto::wire::WireReader;
use std::collections::BTreeSet;

const ARTIFACT: &str = include_str!("../../../evidence/wire/entity_metadata_1211.json");
const JAR_SHA1: &str = "59353fb40c36d304f2035d51e7d6e6baa98dc05c";
const PROTOCOL: i64 = 767;
const SERIALIZER_COUNT: usize = 31;

/// The serializers no payload vector can cover without loading a datapack
/// registry, and the witness that covers them instead: wolf and painting
/// variants resolve out of datapack registries the jar only fills when a pack is
/// loaded, so their offset is measured from the decode branch each wire value
/// takes rather than from an encoded reference.
const DATAPACK_ONLY_SERIALIZERS: [usize; 2] = [23, 26];

fn doc() -> JsonValue {
    parse_json(ARTIFACT).expect("the entity metadata artifact is JSON")
}

fn section<'a>(doc: &'a JsonValue, key: &str) -> &'a [JsonValue] {
    doc.get(key)
        .and_then(JsonValue::as_array)
        .unwrap_or_else(|| panic!("{key} is not an array"))
}

fn field_str<'a>(row: &'a JsonValue, key: &str) -> &'a str {
    row.get_str(key)
        .unwrap_or_else(|| panic!("row has no string `{key}`: {row:?}"))
}

fn field_usize(row: &JsonValue, key: &str) -> usize {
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

/// The payload a value writes, plus the serializer id its entry header names.
///
/// The frame is the production encoder's, so this proves the entry header
/// (`index`, `VarInt` serializer) and the terminator as well as the payload.
fn framed_payload(index: u8, value: MetaValue) -> (u8, Vec<u8>) {
    let serializer = value.serializer().id();
    let body = encode_set_entity_data_payload(7, &[MetaEntry::new(index, value)]);
    assert_eq!(body.first(), Some(&0x07), "entity id leads the body");
    assert_eq!(body.get(1), Some(&index), "index follows the entity id");
    assert_eq!(
        body.get(2),
        Some(&serializer),
        "the serializer id follows the index"
    );
    assert_eq!(body.last(), Some(&METADATA_TERMINATOR), "body terminates");
    (serializer, body[3..body.len() - 1].to_vec())
}

/// The value one artifact row names. Labels are the contract between the
/// generator and this test; an unbuildable label is a failure, not a skip.
fn value_for(label: &str, payload: &[u8]) -> MetaValue {
    match label {
        "byte_0x8a" => MetaValue::Byte(0x8a),
        "int_300" => MetaValue::Int(300),
        "long_2pow32" => MetaValue::Long(1 << 32),
        "float_1.5" => MetaValue::Float(1.5),
        "string_megu" => MetaValue::String("megu".to_string()),
        "component_text_megu" => MetaValue::Component(payload.to_vec()),
        "optional_component_absent" => MetaValue::OptionalComponent(None),
        "optional_component_text_megu" => MetaValue::OptionalComponent(Some(payload[1..].to_vec())),
        "item_stack_empty" => MetaValue::ItemStack(payload.to_vec()),
        "boolean_true" => MetaValue::Boolean(true),
        "rotations_1.5_2.5_3" => MetaValue::Rotations([1.5, 2.5, 3.0]),
        "block_pos_1_64_-2" => MetaValue::packed_block_pos(1, 64, -2),
        "optional_block_pos_absent" => MetaValue::OptionalBlockPos(None),
        "optional_block_pos_1_64_-2" => MetaValue::OptionalBlockPos(Some(i64::from_be_bytes(
            payload[1..9].try_into().expect("eight packed bytes"),
        ))),
        "direction_3" => MetaValue::Direction(3),
        "optional_uuid_absent" => MetaValue::OptionalUuid(None),
        "optional_uuid_1_to_16" => {
            MetaValue::OptionalUuid(Some(payload[1..17].try_into().expect("sixteen id bytes")))
        }
        "block_state_5" => MetaValue::BlockState(5),
        "optional_block_state_0" => MetaValue::OptionalBlockState(0),
        "optional_block_state_5" => MetaValue::OptionalBlockState(5),
        "compound_tag_empty" => MetaValue::CompoundTag(vec![0x0a, 0x00]),
        "particle_angry_villager" => MetaValue::Particle(vec![0x00]),
        "particles_empty" => MetaValue::Particles(Vec::new()),
        "particles_one_angry_villager" => MetaValue::Particles(vec![vec![0x00]]),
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
        "optional_global_pos_absent" => MetaValue::OptionalGlobalPos(None),
        "sniffer_state_3" => MetaValue::SnifferState(3),
        "armadillo_state_2" => MetaValue::ArmadilloState(2),
        "vector3_1_2_3" => MetaValue::Vector3([1.0, 2.0, 3.0]),
        "quaternion_1_2_3_4" => MetaValue::Quaternion([1.0, 2.0, 3.0, 4.0]),
        other => panic!("artifact row `{other}` names no value this test builds"),
    }
}

#[test]
fn the_artifact_is_the_pinned_jar_table() {
    let doc = doc();
    assert_eq!(field_str(&doc, "minecraft"), "1.21.1");
    assert_eq!(doc.get_i64("protocol", -1), PROTOCOL, "artifact protocol");
    assert_eq!(field_str(&doc, "jar_sha1"), JAR_SHA1, "artifact provenance");
    assert_eq!(
        field_usize(&doc, "serializer_count"),
        SERIALIZER_COUNT,
        "artifact serializer count"
    );
}

#[test]
fn every_registered_serializer_id_is_the_one_this_crate_names() {
    let doc = doc();
    let serializers = section(&doc, "serializers");
    assert_eq!(serializers.len(), SERIALIZER_COUNT, "serializer rows");
    for (id, row) in serializers.iter().enumerate() {
        assert_eq!(
            field_usize(row, "id"),
            id,
            "serializer rows are in id order"
        );
        let serializer = MetaSerializer::from_id(id as u8)
            .unwrap_or_else(|| panic!("this crate has no serializer id {id}, which 767 registers"));
        assert_eq!(
            usize::from(serializer.id()),
            id,
            "serializer {id} round-trips to a different id"
        );
    }
    assert_eq!(
        MetaSerializer::from_id(SERIALIZER_COUNT as u8),
        None,
        "vanilla registers nothing past quaternion, so no id may claim that slot"
    );
}

#[test]
fn every_pinned_payload_is_what_the_production_encoder_writes() {
    let doc = doc();
    let vectors = section(&doc, "vectors");
    let mut covered = BTreeSet::new();
    let mut labels = BTreeSet::new();
    for row in vectors {
        let id = field_usize(row, "id");
        let label = field_str(row, "label");
        let expected = hex_bytes(field_str(row, "payload_hex"));
        let value = value_for(label, &expected);
        assert_eq!(
            usize::from(value.serializer().id()),
            id,
            "`{label}` is pinned under serializer {id}"
        );
        let (serializer, payload) = framed_payload(0, value);
        assert_eq!(
            serializer, id as u8,
            "`{label}` names serializer {id} but writes {serializer}"
        );
        assert_eq!(
            payload, expected,
            "`{label}` (serializer {id}) does not match the pinned bytes"
        );
        assert!(
            labels.insert(label.to_string()),
            "`{label}` is pinned twice"
        );
        covered.insert(id);
    }
    let expected_coverage: BTreeSet<usize> = (0..SERIALIZER_COUNT)
        .filter(|id| !DATAPACK_ONLY_SERIALIZERS.contains(id))
        .collect();
    assert_eq!(
        covered, expected_coverage,
        "every serializer without a datapack registry needs a pinned payload"
    );
}

#[test]
fn registry_references_carry_the_bare_id_vanilla_writes() {
    // Cat and frog variants resolve out of `BuiltInRegistries`, so the artifact
    // carries the measured registry id -> bytes mapping for every entry: the
    // codec is the bare id, which the production encoder must reproduce.
    let doc = doc();
    for (registry, build) in [
        ("cat_variant", MetaValue::CatVariant as fn(i32) -> MetaValue),
        (
            "frog_variant",
            MetaValue::FrogVariant as fn(i32) -> MetaValue,
        ),
    ] {
        let rows = doc
            .get("holders")
            .and_then(|holders| holders.get(registry))
            .and_then(JsonValue::as_array)
            .unwrap_or_else(|| panic!("artifact has no `{registry}` holders"));
        assert!(!rows.is_empty(), "{registry} has no holder rows");
        for (expected_id, row) in rows.iter().enumerate() {
            let id = field_usize(row, "id");
            assert_eq!(id, expected_id, "{registry} holder ids are contiguous");
            let measured = hex_bytes(field_str(row, "hex"));
            assert_eq!(
                measured,
                vec![u8::try_from(id).expect("a one-byte id")],
                "{registry} id {id} is not the bare registry id on the wire"
            );
            let value = build(i32::try_from(id).expect("id fits"));
            let (_, payload) = framed_payload(0, value);
            assert_eq!(
                payload, measured,
                "{registry} id {id} is not encoded as the bare registry id"
            );
        }
    }
}

#[test]
fn datapack_variant_references_are_the_id_plus_one() {
    // Wolf and painting variants are `ByteBufCodecs.holder`: registry id plus
    // one, with zero reserved for an inline direct payload. The artifact records
    // what each wire value resolves to with the registry absent, which is what
    // distinguishes the two shapes without loading a datapack.
    let doc = doc();
    let mut shape = std::collections::BTreeMap::new();
    for row in section(&doc, "shape") {
        shape.insert(
            (field_usize(row, "id"), field_str(row, "probe").to_string()),
            field_str(row, "outcome").to_string(),
        );
    }
    for id in DATAPACK_ONLY_SERIALIZERS {
        let direct = shape
            .get(&(id, "00".to_string()))
            .unwrap_or_else(|| panic!("serializer {id} has no wire-0 witness"));
        let reference = shape
            .get(&(id, "01".to_string()))
            .unwrap_or_else(|| panic!("serializer {id} has no wire-1 witness"));
        assert!(
            direct.starts_with("refused:") && !direct.contains("Missing registry"),
            "serializer {id} wire 0 must be the inline direct branch, got {direct}"
        );
        assert!(
            reference.contains("Missing registry"),
            "serializer {id} wire 1 must be a registry reference, got {reference}"
        );
    }
    for id in [22usize, 24] {
        let direct = shape
            .get(&(id, "00".to_string()))
            .unwrap_or_else(|| panic!("serializer {id} has no wire-0 witness"));
        assert!(
            direct.starts_with("accepted:Reference"),
            "serializer {id} wire 0 must resolve to a registry entry, got {direct}"
        );
    }
    for (value, expected) in [
        (MetaValue::WolfVariant(5), vec![0x06]),
        (MetaValue::PaintingVariant(5), vec![0x06]),
        (MetaValue::CatVariant(5), vec![0x05]),
        (MetaValue::FrogVariant(5), vec![0x05]),
        (MetaValue::OptionalUnsignedInt(Some(5)), vec![0x06]),
        (MetaValue::OptionalUnsignedInt(None), vec![0x00]),
    ] {
        let (_, payload) = framed_payload(0, value.clone());
        assert_eq!(payload, expected, "{value:?} offset");
    }
}

#[test]
fn an_empty_body_is_the_entity_id_and_one_terminator() {
    let body = encode_set_entity_data_payload(1, &[]);
    assert_eq!(body, vec![0x01, METADATA_TERMINATOR]);
    let framed = encode_set_entity_data(1, &[]);
    let mut reader = WireReader::new(&framed);
    assert_eq!(
        reader.read_varint().expect("frame length"),
        3,
        "packet id + entity id + terminator"
    );
    assert_eq!(
        reader.read_varint().expect("packet id"),
        set_entity_data_packet_id(),
        "packet id comes from the 767 table"
    );
}

#[test]
fn a_truncated_payload_is_refused_by_the_reader_that_faces_it() {
    let doc = doc();
    let refused = section(&doc, "refused");
    assert!(!refused.is_empty(), "artifact records no refused payloads");
    let mut checked = 0;
    for row in refused {
        let id = field_usize(row, "id");
        if !READ_SERIALIZERS.contains(&id) {
            continue;
        }
        let payload = hex_bytes(field_str(row, "payload_hex"));
        let decoded = decode_payload(id, &payload);
        assert!(
            decoded.is_err(),
            "`{}` (serializer {id}) decoded from {:?}",
            field_str(row, "label"),
            field_str(row, "payload_hex")
        );
        checked += 1;
    }
    assert!(
        checked >= 4,
        "only {checked} refusals had a reader to check"
    );
}

/// The serializers [`decode_payload`] reads. The rest have their payload owned
/// by another codec (`ItemStack`, `Particle`, `Particles`, ...).
const READ_SERIALIZERS: [usize; 13] = [0, 1, 2, 3, 4, 5, 8, 9, 10, 12, 13, 14, 21];

/// Decode one payload the way a client does; a short payload errors instead of
/// reading into the next entry.
fn decode_payload(serializer: usize, bytes: &[u8]) -> Result<MetaValue, ()> {
    let mut r = WireReader::new(bytes);
    let value = match serializer {
        0 => MetaValue::Byte(r.read_u8().map_err(|_| ())?),
        1 => MetaValue::Int(r.read_varint().map_err(|_| ())?),
        2 => MetaValue::Long(r.read_varlong().map_err(|_| ())?),
        3 => MetaValue::Float(r.read_f32().map_err(|_| ())?),
        4 => MetaValue::String(r.read_string(32_767).map_err(|_| ())?),
        5 => MetaValue::Component(r.read_anonymous_nbt().map_err(|_| ())?.to_vec()),
        8 => MetaValue::Boolean(r.read_bool().map_err(|_| ())?),
        9 => MetaValue::Rotations([
            r.read_f32().map_err(|_| ())?,
            r.read_f32().map_err(|_| ())?,
            r.read_f32().map_err(|_| ())?,
        ]),
        10 => MetaValue::BlockPos(r.read_i64().map_err(|_| ())?),
        12 => MetaValue::Direction(r.read_varint().map_err(|_| ())?),
        13 => {
            if r.read_bool().map_err(|_| ())? {
                MetaValue::OptionalUuid(Some(r.read_uuid().map_err(|_| ())?))
            } else {
                MetaValue::OptionalUuid(None)
            }
        }
        14 => MetaValue::BlockState(r.read_varint().map_err(|_| ())?),
        21 => MetaValue::Pose(r.read_varint().map_err(|_| ())?),
        _ => return Err(()),
    };
    if r.remaining() == 0 {
        Ok(value)
    } else {
        Err(())
    }
}

#[test]
fn the_schema_guard_refuses_a_foreign_field() {
    // The other half of the packet: an index the class tree does not define, or
    // one that carries a different serializer, is refused before any bytes
    // exist. `Mob` defines the mob-flags byte at 15.
    let flags = MetaEntry::new(15, MetaValue::Byte(0x04));
    assert_eq!(
        validate_entry(MetaEntityKind::Zombie, 15, flags.serializer()),
        Ok(())
    );
    let wrong = MetaEntry::new(15, MetaValue::Float(20.0));
    assert!(
        validate_entry(MetaEntityKind::Zombie, 15, wrong.serializer()).is_err(),
        "a float at the mob-flags index is a body vanilla cannot read"
    );
}

/// The `(index, serializer)` range each class's `defineId` block allocates, read
/// from the jar's own fields and flattened along the inheritance chain.
///
/// This is the half of `set_entity_data` no payload vector can observe. The
/// frame says `index` and `serializer`, nothing says which field either names,
/// and a body written one index off — `Mob`'s `15` for `Player`'s absorption,
/// `Sheep`'s `16` for `BABY` — decodes cleanly as a different field. The
/// artifact records what every inspected class declares, plus its superclass
/// chain, so a kind's whole range can be reconstructed rather than restated.
#[test]
fn every_kinds_index_table_is_the_jars_class_tree() {
    let doc = doc();
    let mut inspected = BTreeSet::new();
    for row in section(&doc, "classes") {
        inspected.insert(field_str(row, "class"));
    }
    let mut declared: std::collections::BTreeMap<&str, Vec<(usize, usize)>> =
        std::collections::BTreeMap::new();
    for row in section(&doc, "fields") {
        declared
            .entry(field_str(row, "class"))
            .or_default()
            .push((field_usize(row, "index"), field_usize(row, "serializer")));
    }
    let mut chains: std::collections::BTreeMap<&str, Vec<&str>> = std::collections::BTreeMap::new();
    for row in section(&doc, "chains") {
        let chain = row
            .get("chain")
            .and_then(JsonValue::as_array)
            .unwrap_or_else(|| panic!("chain row has no `chain` array: {row:?}"));
        chains.insert(
            field_str(row, "class"),
            chain
                .iter()
                .map(|name| name.as_str().expect("a chain names classes as strings"))
                .collect(),
        );
    }
    for &kind in MetaEntityKind::ALL {
        let name = format!("{kind:?}");
        let chain = chains
            .get(name.as_str())
            .unwrap_or_else(|| panic!("the artifact has no class tree for {name}"));
        let mut table: std::collections::BTreeMap<usize, usize> =
            std::collections::BTreeMap::new();
        for class in chain.iter().copied().chain(std::iter::once(name.as_str())) {
            assert!(
                inspected.contains(class),
                "{name} inherits {class}, which the artifact did not inspect"
            );
            for &(index, serializer) in declared.get(class).map(Vec::as_slice).unwrap_or(&[]) {
                assert_eq!(
                    table.insert(index, serializer),
                    None,
                    "{name}: index {index} is declared twice in its class tree"
                );
            }
        }
        // `ClassTreeIdRegistry` hands each class one contiguous range directly
        // after its parent's, from zero at `Entity`. A gap means this crate's
        // chain skipped a class that owns indices; an overlap means it claimed
        // one that belongs to a sibling.
        let indices: Vec<usize> = table.keys().copied().collect();
        assert_eq!(
            indices,
            (0..table.len()).collect::<Vec<_>>(),
            "{name}'s class tree is not one parent-first range"
        );
        for index in 0..=u8::MAX {
            let ours = expected_serializer(kind, index).map(|serializer| usize::from(serializer.id()));
            assert_eq!(
                ours,
                table.get(&usize::from(index)).copied(),
                "{name} index {index} carries a different serializer here than in the jar"
            );
        }
    }
}
