// SPDX-License-Identifier: LGPL-3.0-or-later
//
// End-to-end checks for the respawn-point lane through the public surface of
// `megu_core`: the two seams, the vanilla stand-up orders and the generic
// block -> role table. The rules themselves are disassembled from the pinned
// 1.21.1 jar (`BedBlock.bedStandUpOffsets`, `RespawnAnchorBlock.RESPAWN_OFFSETS`,
// `DismountHelper.findSafeDismountLocation`), so these tests pin the order, the
// layered pass split and the data-map resolution rather than one world's blocks.

use megu_core::ext_gate::{ExtGate, ExtSeam, OrderedHookList, SeamGateTable, VANILLA_PRIORITY};
use megu_core::world_cycle::{
    bed_above_stand_up_offsets, bed_side_from_yaw, bed_stand_up_offsets,
    bed_surround_stand_up_offsets, find_bed_stand_up_position,
    find_respawn_anchor_stand_up_position, respawn_anchor_stand_up_offsets, HorizontalFacing,
    RespawnBlockRole, RespawnBlockRoles, RespawnStandUpOrder, StandUpOffset, StandUpProbe,
    StandUpSafety, BED_ABOVE_STAND_UP_OFFSET_COUNT, BED_STAND_UP_OFFSET_COUNT,
    BED_SURROUND_STAND_UP_OFFSET_COUNT, RESPAWN_ANCHOR_HORIZONTAL_OFFSETS,
    RESPAWN_ANCHOR_HORIZONTAL_OFFSET_COUNT, RESPAWN_ANCHOR_STAND_UP_OFFSET_COUNT,
};

fn columns(offsets: &[StandUpOffset]) -> Vec<(i32, i32)> {
    offsets
        .iter()
        .map(|offset| (offset.dx, offset.dz))
        .collect()
}

#[test]
fn the_respawn_seams_are_armed_independently_of_every_other_seam() {
    let table = SeamGateTable::new();
    assert_eq!(ExtSeam::COUNT, 20);
    assert_eq!(ExtSeam::RespawnPoint.as_str(), "respawn_point");
    assert_eq!(ExtSeam::Respawn.as_str(), "respawn");
    assert!(!table.any_armed());

    let point = table.arm(ExtSeam::RespawnPoint);
    assert_eq!(point, 0b11);
    assert!(table.is_armed(ExtSeam::RespawnPoint));
    assert!(!table.is_armed(ExtSeam::Respawn));
    assert_eq!(table.armed_count(), 1);

    let respawn = table.arm(ExtSeam::Respawn);
    assert_eq!(respawn, 0b11);
    assert_eq!(table.armed_count(), 2);
    // Each seam owns its generation, so parking one leaves the other armed.
    assert!(table.gate(ExtSeam::Respawn).park_if_stable(respawn));
    assert!(!table.is_armed(ExtSeam::Respawn));
    assert!(table.is_armed(ExtSeam::RespawnPoint));
    assert_eq!(table.disarm_all(), 1);
    assert!(!table.any_armed());
}

#[test]
fn a_dormant_respawn_point_seam_costs_one_load_and_no_dispatch() {
    let gate = ExtGate::new();
    let list: OrderedHookList<&'static str> = OrderedHookList::new(&gate, 8);
    assert!(!list.is_armed());
    let answer = list.dispatch(|_| -> Option<u8> {
        panic!("a parked respawn seam must never consult its handlers")
    });
    assert_eq!(answer, None);
}

#[test]
fn the_respawn_seam_orders_a_mod_veto_before_vanilla_and_an_observer_after() {
    let gate = ExtGate::new();
    let mut list: OrderedHookList<&'static str> = OrderedHookList::new(&gate, 8);
    list.register(VANILLA_PRIORITY + 100, "observer").unwrap();
    list.register(VANILLA_PRIORITY, "vanilla").unwrap();
    list.register(VANILLA_PRIORITY - 100, "veto").unwrap();
    let order: Vec<&str> = list.hooks().copied().collect();
    assert_eq!(order, ["veto", "vanilla", "observer"]);
    let mut seen = Vec::new();
    let first = list.dispatch(|name| {
        seen.push(*name);
        Some(*name)
    });
    assert_eq!(first, Some("veto"));
    assert_eq!(seen, ["veto"]);
}

#[test]
fn the_vanilla_bed_order_is_twelve_columns_and_the_above_pair_is_last() {
    assert_eq!(BED_SURROUND_STAND_UP_OFFSET_COUNT, 10);
    assert_eq!(BED_ABOVE_STAND_UP_OFFSET_COUNT, 2);
    assert_eq!(BED_STAND_UP_OFFSET_COUNT, 12);

    let facing = HorizontalFacing::North;
    let side = bed_side_from_yaw(facing, 0.0);
    assert_eq!(side, HorizontalFacing::East);
    let surround = bed_surround_stand_up_offsets(facing, side);
    let above = bed_above_stand_up_offsets(facing);
    let all = bed_stand_up_offsets(facing, side);
    assert_eq!(
        columns(&all),
        [
            (1, 0),
            (1, 1),
            (1, 2),
            (0, 2),
            (-1, 2),
            (-1, 1),
            (-1, 0),
            (-1, -1),
            (0, -1),
            (1, -1),
            (0, 0),
            (0, 1),
        ]
    );
    assert_eq!(columns(&all[..10]), columns(&surround));
    assert_eq!(columns(&all[10..]), columns(&above));
    assert_eq!(columns(&above), [(0, 0), (0, 1)]);
}

#[test]
fn the_bed_side_follows_the_reference_clockwise_rule_in_every_quadrant() {
    // FACING NORTH -> clockwise EAST; east is yaw 270.
    assert_eq!(
        bed_side_from_yaw(HorizontalFacing::North, 269.0),
        HorizontalFacing::West
    );
    assert_eq!(
        bed_side_from_yaw(HorizontalFacing::North, 1.0),
        HorizontalFacing::East
    );
    // FACING WEST -> clockwise NORTH; north is yaw 180.
    assert_eq!(
        bed_side_from_yaw(HorizontalFacing::West, 181.0),
        HorizontalFacing::South
    );
    assert_eq!(
        bed_side_from_yaw(HorizontalFacing::West, 359.0),
        HorizontalFacing::North
    );
    // FACING EAST -> clockwise SOUTH; south is yaw 0.
    assert_eq!(
        bed_side_from_yaw(HorizontalFacing::East, 0.0),
        HorizontalFacing::North
    );
    assert_eq!(
        bed_side_from_yaw(HorizontalFacing::East, 179.0),
        HorizontalFacing::South
    );
}

#[test]
fn the_vanilla_anchor_order_is_three_layers_of_eight_then_the_top() {
    assert_eq!(RESPAWN_ANCHOR_HORIZONTAL_OFFSET_COUNT, 8);
    assert_eq!(RESPAWN_ANCHOR_STAND_UP_OFFSET_COUNT, 25);
    assert_eq!(
        RESPAWN_ANCHOR_HORIZONTAL_OFFSETS.map(|offset| (offset.dx, offset.dz)),
        [
            (0, -1),
            (-1, 0),
            (0, 1),
            (1, 0),
            (-1, -1),
            (1, -1),
            (-1, 1),
            (1, 1),
        ]
    );
    let offsets = respawn_anchor_stand_up_offsets();
    assert_eq!(offsets[0], StandUpOffset::new(0, 0, -1));
    assert_eq!(offsets[7], StandUpOffset::new(1, 0, 1));
    assert_eq!(offsets[8], StandUpOffset::new(0, 1, -1));
    assert_eq!(offsets[16], StandUpOffset::new(0, 2, -1));
    assert_eq!(offsets[24], StandUpOffset::new(0, 1, 0));
    assert_eq!(
        offsets[..24].iter().filter(|offset| offset.dy == 2).count(),
        8
    );
}

#[test]
fn a_bed_that_is_not_stacked_tries_twelve_safe_columns_before_the_fallback() {
    let mut probes = Vec::new();
    let found = find_bed_stand_up_position(HorizontalFacing::North, 0.0, false, |probe| {
        probes.push(probe);
        (probe.offset == StandUpOffset::new(0, 0, 1)).then_some(probe)
    });
    assert_eq!(
        found.map(|probe| probe.offset),
        Some(StandUpOffset::new(0, 0, 1))
    );
    assert_eq!(probes.len(), 12);
    assert!(probes
        .iter()
        .all(|probe| probe.safety == StandUpSafety::SafeOnly));
    assert_eq!(probes[11].offset, StandUpOffset::new(0, 0, 1));
}

#[test]
fn a_vanilla_anchor_only_falls_back_when_every_safe_column_is_refused() {
    // The safe-only pass accepts the second layer's west column: the layout
    // must not prefer the anchor's own top.
    let first = find_respawn_anchor_stand_up_position(|probe| {
        (probe.safety == StandUpSafety::SafeOnly && probe.offset == StandUpOffset::new(-1, 1, 0))
            .then_some(probe.offset)
    });
    assert_eq!(first, Some(StandUpOffset::new(-1, 1, 0)));

    let mut count = 0;
    let fallback = find_respawn_anchor_stand_up_position(|probe| {
        count += 1;
        (probe.safety == StandUpSafety::AllowDangerous).then_some(probe.offset)
    });
    assert_eq!(fallback, Some(StandUpOffset::new(0, 0, -1)));
    assert_eq!(count, 26);
}

#[test]
fn the_block_role_table_resolves_beds_anchors_and_mod_blocks_by_id_or_tag() {
    let mut roles = RespawnBlockRoles::new();
    assert!(roles.is_empty());
    assert_eq!(roles.resolve("minecraft:red_bed", &[]), None);

    roles
        .register_block(
            "minecraft:red_bed",
            RespawnBlockRole::bed(),
            VANILLA_PRIORITY,
        )
        .unwrap();
    roles
        .register_tag("minecraft:beds", RespawnBlockRole::bed(), VANILLA_PRIORITY)
        .unwrap();
    roles
        .register_block(
            "minecraft:respawn_anchor",
            RespawnBlockRole::respawn_anchor(),
            VANILLA_PRIORITY,
        )
        .unwrap();
    roles
        .register_block(
            "mymod:spawn_pillar",
            RespawnBlockRole::custom(vec![
                StandUpOffset::new(0, 1, 0),
                StandUpOffset::new(0, 2, 0),
            ]),
            VANILLA_PRIORITY,
        )
        .unwrap();

    // A datapack bed reaches the same role through its tag, without the core
    // naming it, and the anchor keeps its charge flag.
    assert_eq!(
        roles.resolve("minecraft:blue_bed", &["#minecraft:beds"]),
        Some(&RespawnBlockRole::bed())
    );
    let anchor = roles
        .resolve("minecraft:respawn_anchor", &[])
        .expect("anchor role");
    assert_eq!(anchor.stand_up, RespawnStandUpOrder::RespawnAnchor);
    assert!(anchor.consumes_charge);
    assert!(!anchor.primary_half_only);

    let custom = roles.resolve("mymod:spawn_pillar", &[]).expect("mod role");
    assert_eq!(
        custom.stand_up,
        RespawnStandUpOrder::Custom {
            offsets: vec![StandUpOffset::new(0, 1, 0), StandUpOffset::new(0, 2, 0)]
        }
    );
    assert_eq!(roles.registration_count(), 4);
    assert_eq!(roles.entry_count(), 3);
    assert_eq!(roles.tag_count(), 1);
}

#[test]
fn a_mod_role_at_a_lower_priority_overrides_the_vanilla_one_until_reload() {
    let mut roles = RespawnBlockRoles::new();
    roles
        .register_block(
            "minecraft:respawn_anchor",
            RespawnBlockRole::respawn_anchor(),
            VANILLA_PRIORITY,
        )
        .unwrap();
    let override_role = RespawnBlockRole::custom(vec![StandUpOffset::new(0, 1, 0)]);
    roles
        .register_block_from(
            "spawnpack",
            "minecraft:respawn_anchor",
            override_role.clone(),
            VANILLA_PRIORITY - 1,
        )
        .unwrap();
    assert_eq!(
        roles.resolve("minecraft:respawn_anchor", &[]),
        Some(&override_role)
    );
    assert_eq!(roles.remove_by_source("spawnpack"), 1);
    assert_eq!(
        roles.resolve("minecraft:respawn_anchor", &[]),
        Some(&RespawnBlockRole::respawn_anchor())
    );
}

#[test]
fn a_custom_role_runs_its_own_order_through_the_same_search_contract() {
    let role = RespawnBlockRole::custom(vec![
        StandUpOffset::new(2, 0, 0),
        StandUpOffset::new(0, 1, 0),
    ]);
    let mut probes: Vec<StandUpProbe> = Vec::new();
    let found = role.find_stand_up_position(HorizontalFacing::South, 180.0, true, |probe| {
        probes.push(probe);
        (probe.safety == StandUpSafety::AllowDangerous).then_some(probe.offset)
    });
    assert_eq!(found, Some(StandUpOffset::new(2, 0, 0)));
    assert_eq!(probes.len(), 3);
    assert_eq!(probes[1].offset, StandUpOffset::new(0, 1, 0));
    assert_eq!(probes[2].safety, StandUpSafety::AllowDangerous);
}

#[test]
fn the_bed_role_ignores_the_anchor_offsets_and_keeps_the_stacked_pass() {
    let role = RespawnBlockRole::bed();
    assert!(role.primary_half_only);
    assert!(!role.consumes_charge);
    let mut layers = Vec::new();
    let found = role.find_stand_up_position(HorizontalFacing::North, 0.0, true, |probe| {
        layers.push(probe);
        (probe.safety == StandUpSafety::SafeOnly && probe.offset.dy == -1).then_some(probe.offset)
    });
    // The head's twelve columns, then the bed below's first column.
    assert_eq!(found, Some(StandUpOffset::new(1, -1, 0)));
    assert_eq!(layers.len(), 13);
    assert!(layers[..12].iter().all(|probe| probe.offset.dy == 0));
}
