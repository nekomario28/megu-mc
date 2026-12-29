// SPDX-License-Identifier: LGPL-3.0-or-later
//! Regression tests for per-registry NBT field-path schema inheritance in
//! synced registry overlays (`0x07`).

use super::*;

#[test]
fn registry_overlay_inherits_sibling_field_schema() {
    let plains_ref = nbt::Tag::Compound(BTreeMap::from_iter([
        (
            nbt::NbtString::text("temperature"),
            nbt::Tag::Float(0.8f32.to_bits()),
        ),
        (
            nbt::NbtString::text("effects"),
            nbt::Tag::Compound(BTreeMap::from_iter([(
                nbt::NbtString::text("sky_color"),
                nbt::Tag::Int(7_907_327),
            )])),
        ),
    ]));
    let basalt_ref = nbt::Tag::Compound(BTreeMap::from_iter([
        (
            nbt::NbtString::text("temperature"),
            nbt::Tag::Float(2.0f32.to_bits()),
        ),
        (
            nbt::NbtString::text("effects"),
            nbt::Tag::Compound(BTreeMap::from_iter([
                (nbt::NbtString::text("sky_color"), nbt::Tag::Int(7_254_527)),
                (
                    nbt::NbtString::text("particle"),
                    nbt::Tag::Compound(BTreeMap::from_iter([
                        (
                            nbt::NbtString::text("probability"),
                            nbt::Tag::Float(0.118_093_334_f32.to_bits()),
                        ),
                        (
                            nbt::NbtString::text("options"),
                            nbt::Tag::Compound(BTreeMap::from_iter([(
                                nbt::NbtString::text("type"),
                                nbt::Tag::String(nbt::NbtString::text("minecraft:white_ash")),
                            )])),
                        ),
                    ])),
                ),
            ])),
        ),
    ]));
    let mut plains_wire = vec![1];
    plains_wire.extend(nbt::write_network_nbt(&plains_ref).unwrap());
    let mut basalt_wire = vec![1];
    basalt_wire.extend(nbt::write_network_nbt(&basalt_ref).unwrap());

    let schema = build_registry_field_schema(&[
        ("minecraft:plains", plains_wire.clone()),
        ("minecraft:basalt_deltas", basalt_wire),
    ])
    .expect("schema built from sibling reference entries");

    let pack_overlay = nbt::registry_json_to_nbt(
        br#"{"temperature":0.8,"effects":{"sky_color":7907327,"particle":{"probability":0.025,"options":{"type":"minecraft:ash"}}}}"#,
    )
    .unwrap();
    let mut pack_wire = vec![1];
    pack_wire.extend(nbt::write_network_nbt(&pack_overlay).unwrap());

    let merged = overlay_registry_entry(
        &plains_wire,
        &pack_wire,
        Some(&schema),
        "minecraft:plains",
    )
    .expect("overlay with sibling schema decodes");
    let mut input = &merged[1..];
    let merged_tag = nbt::read_network_nbt(&mut input).unwrap();
    let particle = merged_tag
        .get("effects")
        .and_then(|e| e.get("particle"))
        .expect("pack-added effects.particle survives via sibling schema");
    assert_eq!(
        particle.get("probability"),
        Some(&nbt::Tag::Float(0.025f32.to_bits())),
        "sibling schema coerces added particle.probability to TAG_Float"
    );
}
