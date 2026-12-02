//! The pinned 1.21.1 component wire vectors against `megu_proto::item_components`.
//!
//! `assets/component_wire_vectors_1211.json` is written by
//! `tools/component_wire_oracle.py` from the pinned server jar: for every one of
//! the 57 protocol-767 `minecraft:data_component_type` ids it records the bytes
//! the jar's own `DataComponentType.streamCodec()` writes into a real
//! `RegistryFriendlyByteBuf` (`value_hex`), the same value inside a one-entry
//! `DataComponentPatch.STREAM_CODEC` (`patch_hex`), and the payloads vanilla's
//! decoder refuses (`negative`).
//!
//! This test is the wire proof: every `value_hex` must decode to a typed
//! component and re-encode to the identical bytes, because a component value has
//! no length prefix — a shape that disagrees with vanilla does not fail to read a
//! field, it hands the next component's bytes to the wrong type.
//!
//! A checkout without the generated artifact (`.gitignore` keeps
//! `assets/**/*_1211*` out of the index) skips with one line naming the
//! generator, the same contract `src/menus_and_items.rs`'s asset tests use.

use megu_core::json::{parse_json, JsonValue};
use megu_proto::codec::{
    component_extent, component_type_count, read_component_payload, skip_component_payload,
    RawComponent,
};
use megu_proto::item_components::VerifiedComponent;
use megu_proto::{component_name_by_id, V767_COMPONENT_COUNT};
use std::path::PathBuf;

const ARTIFACT: &str = "assets/component_wire_vectors_1211.json";
const GENERATOR: &str = "tools/component_wire_oracle.py";
const EXTRACTOR: &str = "tools/component_wire_oracle.py";
const JAR_SHA1: &str = "59353fb40c36d304f2035d51e7d6e6baa98dc05c";
const PROTOCOL: i64 = 767;
const COMPONENT_COUNT: usize = 57;
const INTANGIBLE_PROJECTILE: u32 = 19;

fn artifact_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(ARTIFACT)
}

/// The parsed artifact, or `None` with the skip line in a stripped checkout.
fn artifact() -> Option<JsonValue> {
    let path = artifact_path();
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => {
            eprintln!(
                "skipping the component wire oracle vectors: {ARTIFACT} is not readable ({error}); \
                 run `/usr/bin/python3 {GENERATOR} --write` against the pinned 1.21.1 server jar"
            );
            return None;
        }
    };
    match parse_json(&text) {
        Ok(doc) => Some(doc),
        Err(error) => panic!("{ARTIFACT} is not valid JSON: {error}"),
    }
}

fn section<'a>(doc: &'a JsonValue, key: &str) -> &'a [JsonValue] {
    doc.get(key)
        .and_then(JsonValue::as_array)
        .unwrap_or_else(|| panic!("{ARTIFACT} has no `{key}` array"))
}

fn field_str(row: &JsonValue, key: &str) -> String {
    row.get_str(key)
        .unwrap_or_else(|| panic!("{ARTIFACT} row has no string `{key}`: {row:?}"))
        .to_string()
}

fn field_bool(row: &JsonValue, key: &str) -> bool {
    row.get_bool(key, false)
}

fn field_usize(row: &JsonValue, key: &str) -> usize {
    usize::try_from(row.get_i64(key, -1))
        .unwrap_or_else(|_| panic!("{ARTIFACT} row has no `{key}`"))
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

/// The patch header the artifact records: `added=1`, `removed=0`, then the id.
fn patch_prefix(id: u32) -> String {
    let mut prefix = String::from("0100");
    let mut rest = id;
    loop {
        let bits = rest & 0x7f;
        rest >>= 7;
        prefix.push_str(&format!("{:02x}", bits | if rest != 0 { 0x80 } else { 0 }));
        if rest == 0 {
            return prefix;
        }
    }
}

#[test]
fn the_artifact_is_the_pinned_jar_table() {
    let Some(doc) = artifact() else { return };
    assert_eq!(field_str(&doc, "minecraft"), "1.21.1");
    assert_eq!(doc.get_i64("protocol", -1), PROTOCOL, "{ARTIFACT} protocol");
    assert_eq!(field_str(&doc, "extractor"), EXTRACTOR);
    assert_eq!(
        field_str(&doc, "jar_sha1"),
        JAR_SHA1,
        "{ARTIFACT} jar provenance"
    );
    assert_eq!(
        field_usize(&doc, "component_count"),
        COMPONENT_COUNT,
        "{ARTIFACT} component count"
    );
    assert_eq!(
        COMPONENT_COUNT,
        component_type_count(),
        "the registry is the codec's own count"
    );
    assert_eq!(COMPONENT_COUNT, V767_COMPONENT_COUNT);
}

#[test]
fn every_registry_id_is_covered_in_registry_order() {
    let Some(doc) = artifact() else { return };
    let components = section(&doc, "components");
    assert_eq!(
        components.len(),
        COMPONENT_COUNT,
        "{ARTIFACT} component rows"
    );
    for (id, row) in components.iter().enumerate() {
        assert_eq!(
            field_usize(row, "id"),
            id,
            "{ARTIFACT} row {id} is out of order"
        );
        let name = field_str(row, "name");
        assert_eq!(
            Some(name.as_str()),
            component_name_by_id(id as u32),
            "{ARTIFACT} row {id} name"
        );
        assert!(
            field_bool(row, "roundtrip_verified"),
            "row {id} ({name}) is not marked round-trip verified"
        );
    }
}

#[test]
fn the_live_jar_writes_intangible_projectile_as_the_empty_compound() {
    let Some(doc) = artifact() else { return };
    let components = section(&doc, "components");
    let row = &components[INTANGIBLE_PROJECTILE as usize];
    assert_eq!(field_str(row, "name"), "minecraft:intangible_projectile");
    // `DataComponents.INTANGIBLE_PROJECTILE` is `persistent(Unit.CODEC)` with no
    // `networkSynchronized` codec, so the stream codec is
    // `ByteBufCodecs.fromCodecWithRegistries` and `Unit.CODEC` encodes to the
    // empty compound: `0a 00`, never zero bytes.
    assert_eq!(
        field_str(row, "value_hex"),
        "0a00",
        "the pinned 1.21.1 jar writes the empty compound"
    );
    assert_eq!(field_str(row, "patch_hex"), "0100130a00");
}

#[test]
fn every_vanilla_wire_vector_decodes_and_re_encodes_byte_for_byte() {
    let Some(doc) = artifact() else { return };
    for row in section(&doc, "components") {
        let id = field_usize(row, "id") as u32;
        let name = field_str(row, "name");
        let value_hex = field_str(row, "value_hex");
        let data = hex_bytes(&value_hex);
        let raw = RawComponent {
            type_id: id,
            data: data.clone(),
        };

        // The patch framing the jar wrote carries exactly this value.
        let patch_hex = field_str(row, "patch_hex");
        assert_eq!(
            patch_hex,
            format!("{}{value_hex}", patch_prefix(id)),
            "{name} patch header"
        );

        // One owner delimits the value out of its own registry knowledge, then
        // the typed decoder and encoder must agree with the jar's bytes.
        let mut position = 0;
        let sliced = read_component_payload(&data, &mut position, id)
            .unwrap_or_else(|e| panic!("{name} ({id}) is not a framed payload: {e}"));
        assert_eq!(sliced, &data[..], "{name} ({id}) sliced payload");
        assert_eq!(
            component_extent(&data, 0, id).expect("extent"),
            data.len(),
            "{name} ({id}) extent"
        );
        let mut skipped = 0;
        skip_component_payload(&data, &mut skipped, id)
            .unwrap_or_else(|e| panic!("{name} ({id}) is not skippable: {e}"));
        assert_eq!(skipped, data.len(), "{name} ({id}) skip width");

        let decoded = VerifiedComponent::decode(&raw)
            .unwrap_or_else(|e| panic!("{name} ({id}) rejected the jar's bytes: {e}"));
        let encoded = decoded
            .to_raw()
            .unwrap_or_else(|e| panic!("{name} ({id}) is not re-encodable: {e}"));
        assert_eq!(encoded.type_id, id, "{name} ({id}) re-encoded type");
        assert_eq!(
            encoded.data, data,
            "{name} ({id}) re-encoded bytes drifted from the pinned jar"
        );
    }
}

#[test]
fn the_jar_refuses_the_payloads_the_artifact_records() {
    let Some(doc) = artifact() else { return };
    let negative = section(&doc, "negative");
    assert!(
        !negative.is_empty(),
        "{ARTIFACT} records no payloads the jar refuses"
    );
    for row in negative {
        let id = field_usize(row, "id") as u32;
        let name = field_str(row, "name");
        let data = hex_bytes(&field_str(row, "rejected_hex"));
        let raw = RawComponent { type_id: id, data };
        assert!(
            VerifiedComponent::decode(&raw).is_err(),
            "{name} ({id}) accepted a payload the pinned jar refuses"
        );
    }
}

#[test]
fn the_repository_table_is_the_jar_table() {
    let Some(doc) = artifact() else { return };
    let pinned = section(&doc, "pinned_payloads");
    assert_eq!(
        pinned.len(),
        COMPONENT_COUNT,
        "{ARTIFACT} pinned payload rows"
    );
    for (id, row) in pinned.iter().enumerate() {
        assert_eq!(
            field_usize(row, "id"),
            id,
            "pinned row {id} is out of order"
        );
        assert!(
            field_bool(row, "accepted"),
            "pinned payload {id} ({}) is not a value the pinned jar decodes",
            field_str(row, "name")
        );
        assert!(
            field_bool(row, "canonical"),
            "pinned payload {id} ({}) is not canonical: vanilla re-encodes it differently",
            field_str(row, "name")
        );
        let raw = RawComponent {
            type_id: id as u32,
            data: hex_bytes(&field_str(row, "vanilla_hex")),
        };
        let decoded = VerifiedComponent::decode(&raw)
            .unwrap_or_else(|e| panic!("pinned payload {id} rejected by megu: {e}"));
        assert_eq!(
            decoded.to_raw().expect("re-encodable").data,
            raw.data,
            "pinned payload {id} does not round-trip"
        );
    }
}
