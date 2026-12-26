// SPDX-License-Identifier: LGPL-3.0-or-later

fn push_cell(
    cells: &mut std::collections::BTreeMap<RsPos, RsPushBlock>,
    x: i32,
    y: i32,
    z: i32,
    block: RsPushBlock,
) {
    cells.insert(RsPos(x, y, z), block);
}

fn movable() -> RsPushBlock {
    RsPushBlock::default()
}

fn slime() -> RsPushBlock {
    RsPushBlock {
        sticky: RsSticky::Slime,
        ..Default::default()
    }
}

struct LineWorld {
    cells: std::collections::BTreeMap<RsPos, RsPushBlock>,
}

impl RsPistonWorld for LineWorld {
    fn piston_block(&self, pos: RsPos) -> RsPushBlock {
        self.cells.get(&pos).copied().unwrap_or(RsPushBlock {
            air: true,
            ..Default::default()
        })
    }
}

#[test]
fn p4b_parity_comparator_analog_containers_empty_one_full() {
    // Inventory fill: empty=0, any non-empty floor(14*fill)+1, full=15.
    let empty = RsAnalogSource::Container {
        slots: vec![],
        num_slots: 27,
    };
    assert_eq!(rs_comparator_signal(&empty), 0);
    // A single item in a 27-slot chest still emits 1, not 0.
    let one = RsAnalogSource::Container {
        slots: vec![(1, 64)],
        num_slots: 27,
    };
    assert_eq!(rs_comparator_signal(&one), 1);
    // One full stack in 27 slots: floor(14/27)+1 = 1.
    let stack = RsAnalogSource::Container {
        slots: vec![(64, 64)],
        num_slots: 27,
    };
    assert_eq!(rs_comparator_signal(&stack), 1);
    // Half of 27 stacks: floor(14*0.5)+1 = 8.
    let half = RsAnalogSource::Container {
        slots: vec![(64, 64); 14].into_iter().take(13).chain([(32, 64)]).collect(),
        num_slots: 27,
    };
    assert_eq!(rs_comparator_signal(&half), 8);
    // Full 27 stacks of 64 -> 15.
    let full = RsAnalogSource::Container {
        slots: vec![(64, 64); 27],
        num_slots: 27,
    };
    assert_eq!(rs_comparator_signal(&full), 15);
    // Furnace-style 3 slots: one item -> floor(14*(1/64)/3)+1 = 1.
    let furnace = RsAnalogSource::Container {
        slots: vec![(1, 64)],
        num_slots: 3,
    };
    assert_eq!(rs_comparator_signal(&furnace), 1);
}

#[test]
fn p4b_parity_comparator_analog_all_block_families() {
    // Layered cauldrons read LEVEL directly; lava is a constant 3.
    for level in 0..=3 {
        assert_eq!(
            rs_comparator_signal(&RsAnalogSource::LayeredCauldron { level }),
            level
        );
    }
    assert_eq!(rs_comparator_signal(&RsAnalogSource::LavaCauldron), 3);
    // Composter: raw 0..=8 level.
    for level in 0..=8 {
        assert_eq!(
            rs_comparator_signal(&RsAnalogSource::Composter { level }),
            level
        );
    }
    // Cake: (7 - bites) * 2 -> 14 down to 2.
    for bites in 0..=6 {
        assert_eq!(
            rs_comparator_signal(&RsAnalogSource::Cake { bites }),
            (7 - bites) * 2
        );
    }
    // Lectern: floor(page/(count-1)*14)+1, 15 for a 1-page book, 0 empty.
    assert_eq!(
        rs_comparator_signal(&RsAnalogSource::Lectern {
            has_book: true,
            page: 0,
            page_count: 1
        }),
        15
    );
    assert_eq!(
        rs_comparator_signal(&RsAnalogSource::Lectern {
            has_book: true,
            page: 0,
            page_count: 10
        }),
        1
    );
    assert_eq!(
        rs_comparator_signal(&RsAnalogSource::Lectern {
            has_book: true,
            page: 9,
            page_count: 10
        }),
        15
    );
    assert_eq!(
        rs_comparator_signal(&RsAnalogSource::Lectern {
            has_book: true,
            page: 4,
            page_count: 9
        }),
        8
    );
    assert_eq!(
        rs_comparator_signal(&RsAnalogSource::Lectern {
            has_book: false,
            page: 0,
            page_count: 0
        }),
        0
    );
    // End portal frame: 15 only with the eye inserted.
    assert_eq!(
        rs_comparator_signal(&RsAnalogSource::EndPortalFrame { eye: true }),
        15
    );
    assert_eq!(
        rs_comparator_signal(&RsAnalogSource::EndPortalFrame { eye: false }),
        0
    );
    // Respawn anchor: floor(charges/4 * 15) -> 0, 3, 7, 11, 15.
    for (charges, signal) in [(0u8, 0u8), (1, 3), (2, 7), (3, 11), (4, 15)] {
        assert_eq!(
            rs_comparator_signal(&RsAnalogSource::RespawnAnchor { charges }),
            signal,
            "charges {charges}"
        );
    }
    // Decorated pot: single-slot container formula.
    assert_eq!(
        rs_comparator_signal(&RsAnalogSource::DecoratedPot {
            count: 0,
            max_stack: 64
        }),
        0
    );
    assert_eq!(
        rs_comparator_signal(&RsAnalogSource::DecoratedPot {
            count: 1,
            max_stack: 64
        }),
        1
    );
    assert_eq!(
        rs_comparator_signal(&RsAnalogSource::DecoratedPot {
            count: 64,
            max_stack: 64
        }),
        15
    );
    // Chiseled bookshelf: last interacted slot + 1, 0 when none.
    assert_eq!(
        rs_comparator_signal(&RsAnalogSource::ChiseledBookshelf { last_slot: None }),
        0
    );
    for slot in 0..6u8 {
        assert_eq!(
            rs_comparator_signal(&RsAnalogSource::ChiseledBookshelf {
                last_slot: Some(slot)
            }),
            slot + 1
        );
    }
    // Beehive/bee nest reads honey level 0..=5 directly.
    for level in 0..=5 {
        assert_eq!(
            rs_comparator_signal(&RsAnalogSource::Beehive { honey_level: level }),
            level
        );
    }
    // Jukebox: the song's comparator_output; verify the 1.21.1 table and
    // that vanilla values (5 -> 15, pigstep -> 13) match the jar data.
    assert_eq!(rs_jukebox_song_output("music_disc_13"), Some(1));
    assert_eq!(rs_jukebox_song_output("music_disc_cat"), Some(2));
    assert_eq!(rs_jukebox_song_output("music_disc_11"), Some(11));
    assert_eq!(rs_jukebox_song_output("music_disc_creator_music_box"), Some(11));
    assert_eq!(rs_jukebox_song_output("music_disc_wait"), Some(12));
    assert_eq!(rs_jukebox_song_output("music_disc_creator"), Some(12));
    assert_eq!(rs_jukebox_song_output("music_disc_pigstep"), Some(13));
    assert_eq!(rs_jukebox_song_output("music_disc_precipice"), Some(13));
    assert_eq!(rs_jukebox_song_output("music_disc_otherside"), Some(14));
    assert_eq!(rs_jukebox_song_output("music_disc_relic"), Some(14));
    assert_eq!(rs_jukebox_song_output("music_disc_5"), Some(15));
    assert_eq!(rs_jukebox_song_output("music_disc_rellic"), None);
    assert_eq!(
        rs_comparator_signal(&RsAnalogSource::Jukebox {
            song_output: rs_jukebox_song_output("music_disc_ward")
        }),
        10
    );
    assert_eq!(
        rs_comparator_signal(&RsAnalogSource::Jukebox { song_output: None }),
        0
    );
    // Command block passes the success counter through.
    assert_eq!(
        rs_comparator_signal(&RsAnalogSource::CommandBlock { success_count: 7 }),
        7
    );
    assert_eq!(
        rs_comparator_signal(&RsAnalogSource::CommandBlock { success_count: -1 }),
        0
    );
    // Copper bulb: 15 while lit, 0 otherwise (1.21.1 `dhm`).
    assert_eq!(
        rs_comparator_signal(&RsAnalogSource::CopperBulb { lit: true }),
        15
    );
    assert_eq!(
        rs_comparator_signal(&RsAnalogSource::CopperBulb { lit: false }),
        0
    );
}

#[test]
fn p4b_parity_comparator_container_unstackable_items_fill_slots() {
    // Vanilla divides each stack by `min(item_max, container_max)`: a
    // sword or shulker box counts as a whole slot, so 27 of them read 15.
    let swords = RsAnalogSource::Container {
        slots: vec![(1, 1); 27],
        num_slots: 27,
    };
    assert_eq!(rs_comparator_signal(&swords), 15);
    // One unstackable item in a mostly-empty chest still emits 1.
    let one_sword = RsAnalogSource::Container {
        slots: vec![(1, 1)],
        num_slots: 27,
    };
    assert_eq!(rs_comparator_signal(&one_sword), 1);
    // Thirteen swords in 27 slots: floor(14 * 13/27) + 1 = 7.
    let some_swords = RsAnalogSource::Container {
        slots: vec![(1, 1); 13],
        num_slots: 27,
    };
    assert_eq!(rs_comparator_signal(&some_swords), 7);
    // A 16-stack item fills its slot exactly like a 64-stack one: the
    // caller passes `min(item_max, container_max)` as `max_stack`, so 27
    // full slots of ender pearls still read 15.
    let ender_pearls = RsAnalogSource::Container {
        slots: vec![(16, 16); 27],
        num_slots: 27,
    };
    assert_eq!(rs_comparator_signal(&ender_pearls), 15);
}

#[test]
fn p4b_parity_target_block_bullseye_vs_edge() {
    // Bullseye on a horizontal face: x/z fractions both 0.5 -> 15.
    assert_eq!(rs_target_block_signal([0.5, 0.0, 0.5], RsAxis::Y), 15);
    // Dead-center hits on every face axis -> 15.
    for axis in [RsAxis::X, RsAxis::Y, RsAxis::Z] {
        assert_eq!(rs_target_block_signal([0.5, 0.5, 0.5], axis), 15);
    }
    // Grazing the block edge: perpendicular distance ~0.5 -> signal 1.
    assert_eq!(rs_target_block_signal([0.99, 0.0, 0.5], RsAxis::Y), 1);
    assert_eq!(rs_target_block_signal([0.5, 0.0, 0.99], RsAxis::Y), 1);
    // Halfway between center and edge: |0.75 - 0.5| = 0.25
    // -> ceil(15 * (0.5 - 0.25) / 0.5) = ceil(7.5) = 8.
    assert_eq!(rs_target_block_signal([0.75, 0.0, 0.5], RsAxis::Y), 8);
    // The ignored axis does not count: on an X face only y/z matter.
    assert_eq!(rs_target_block_signal([0.0, 0.5, 0.5], RsAxis::X), 15);
    assert_eq!(rs_target_block_signal([0.0, 0.0, 0.5], RsAxis::X), 1);
    // The larger of the two perpendicular offsets dominates.
    assert_eq!(rs_target_block_signal([0.0, 0.99, 0.5], RsAxis::X), 1);
    assert_eq!(rs_target_block_signal([0.0, 0.75, 0.5], RsAxis::X), 8);
    // Negative coordinates fraction-wrap like Mth.frac.
    assert_eq!(rs_target_block_signal([-8.5, 0.0, -3.5], RsAxis::Y), 15);
    // Pulse lengths: 20 game ticks for arrows, 8 otherwise.
    assert_eq!(rs_target_pulse_ticks(true), 20);
    assert_eq!(rs_target_pulse_ticks(false), 8);
}

#[test]
fn p4b_parity_piston_is_pushable_truth_table() {
    let air = RsPushBlock {
        air: true,
        ..Default::default()
    };
    assert!(rs_piston_is_pushable(&air, false, false));
    // Vanilla hard-coded immovable: obsidian, crying obsidian, respawn
    // anchor, reinforced deepslate.
    let obsidian = RsPushBlock {
        immovable: true,
        ..Default::default()
    };
    assert!(!rs_piston_is_pushable(&obsidian, true, true));
    // destroySpeed -1: bedrock, barrier, end_portal_frame, spawner,
    // command blocks, structure blocks.
    let bedrock = RsPushBlock {
        unbreakable: true,
        ..Default::default()
    };
    assert!(!rs_piston_is_pushable(&bedrock, true, true));
    // Extended pistons never move; retracted ones are pushable.
    let extended = RsPushBlock {
        piston_base: true,
        extended: true,
        ..Default::default()
    };
    assert!(!rs_piston_is_pushable(&extended, true, true));
    let retracted = RsPushBlock {
        piston_base: true,
        ..Default::default()
    };
    assert!(rs_piston_is_pushable(&retracted, true, true));
    // PushReaction::BLOCK is immovable.
    let blocked = RsPushBlock {
        reaction: RsPushReaction::Block,
        ..Default::default()
    };
    assert!(!rs_piston_is_pushable(&blocked, true, true));
    // DESTROY only resolves when the resolver allows breaking (the
    // forward walk passes allow_destroy=true).
    let torch = RsPushBlock {
        reaction: RsPushReaction::Destroy,
        ..Default::default()
    };
    assert!(rs_piston_is_pushable(&torch, true, true));
    assert!(!rs_piston_is_pushable(&torch, false, true));
    // PUSH_ONLY only moves in the piston's facing direction.
    let glazed = RsPushBlock {
        reaction: RsPushReaction::PushOnly,
        ..Default::default()
    };
    assert!(rs_piston_is_pushable(&glazed, false, true));
    assert!(!rs_piston_is_pushable(&glazed, false, false));
    // Block entities never push.
    let chest = RsPushBlock {
        block_entity: true,
        ..Default::default()
    };
    assert!(!rs_piston_is_pushable(&chest, true, true));
    // Slime/honey mutual exclusion, both stick to plain blocks.
    assert!(rs_piston_can_stick(RsSticky::Slime, RsSticky::None));
    assert!(rs_piston_can_stick(RsSticky::Honey, RsSticky::None));
    assert!(rs_piston_can_stick(RsSticky::Slime, RsSticky::Slime));
    assert!(rs_piston_can_stick(RsSticky::Honey, RsSticky::Honey));
    assert!(!rs_piston_can_stick(RsSticky::Slime, RsSticky::Honey));
    assert!(!rs_piston_can_stick(RsSticky::Honey, RsSticky::Slime));
    assert!(!rs_piston_can_stick(RsSticky::None, RsSticky::None));
}

#[test]
fn p4b_parity_piston_twelve_block_push_cap() {
    // 12 movable cells ahead of the piston resolve fine.
    let mut cells = std::collections::BTreeMap::new();
    for i in 1..=12 {
        push_cell(&mut cells, i, 0, 0, movable());
    }
    let world = LineWorld { cells };
    let plan = rs_piston_resolve(&world, RsPos(0, 0, 0), RsDir::East, true)
        .expect("12 blocks push");
    assert_eq!(plan.to_move.len(), 12);
    assert_eq!(plan.to_move[0], RsPos(1, 0, 0));
    assert_eq!(plan.to_move[11], RsPos(12, 0, 0));

    // The 13th cell breaks the resolve.
    let mut cells = std::collections::BTreeMap::new();
    for i in 1..=13 {
        push_cell(&mut cells, i, 0, 0, movable());
    }
    let world = LineWorld { cells };
    assert_eq!(
        rs_piston_resolve(&world, RsPos(0, 0, 0), RsDir::East, true),
        None,
        "13 blocks must fail"
    );

    // An immovable cell anywhere in the line blocks everything.
    let mut cells = std::collections::BTreeMap::new();
    for i in 1..=5 {
        push_cell(&mut cells, i, 0, 0, movable());
    }
    push_cell(
        &mut cells,
        3,
        0,
        0,
        RsPushBlock {
            immovable: true,
            ..Default::default()
        },
    );
    let world = LineWorld { cells };
    assert_eq!(
        rs_piston_resolve(&world, RsPos(0, 0, 0), RsDir::East, true),
        None
    );

    // Obsidian directly at the face: nothing moves.
    let mut cells = std::collections::BTreeMap::new();
    push_cell(
        &mut cells,
        1,
        0,
        0,
        RsPushBlock {
            immovable: true,
            ..Default::default()
        },
    );
    let world = LineWorld { cells };
    assert_eq!(
        rs_piston_resolve(&world, RsPos(0, 0, 0), RsDir::East, true),
        None
    );

    // Bedrock via destroySpeed -1 likewise.
    let mut cells = std::collections::BTreeMap::new();
    push_cell(
        &mut cells,
        1,
        0,
        0,
        RsPushBlock {
            unbreakable: true,
            ..Default::default()
        },
    );
    let world = LineWorld { cells };
    assert_eq!(
        rs_piston_resolve(&world, RsPos(0, 0, 0), RsDir::East, true),
        None
    );

    // A DESTROY-reaction block at the face is destroyed in place with no
    // moves; deeper in the line it ends the push after the movable run.
    let mut cells = std::collections::BTreeMap::new();
    push_cell(
        &mut cells,
        1,
        0,
        0,
        RsPushBlock {
            reaction: RsPushReaction::Destroy,
            ..Default::default()
        },
    );
    let world = LineWorld { cells };
    let plan = rs_piston_resolve(&world, RsPos(0, 0, 0), RsDir::East, true).unwrap();
    assert!(plan.to_move.is_empty());
    assert_eq!(plan.to_destroy, vec![RsPos(1, 0, 0)]);

    let mut cells = std::collections::BTreeMap::new();
    for i in 1..=3 {
        push_cell(&mut cells, i, 0, 0, movable());
    }
    push_cell(
        &mut cells,
        4,
        0,
        0,
        RsPushBlock {
            reaction: RsPushReaction::Destroy,
            ..Default::default()
        },
    );
    push_cell(&mut cells, 5, 0, 0, movable());
    let world = LineWorld { cells };
    let plan = rs_piston_resolve(&world, RsPos(0, 0, 0), RsDir::East, true).unwrap();
    assert_eq!(plan.to_move.len(), 3);
    assert_eq!(plan.to_destroy, vec![RsPos(4, 0, 0)]);
}

#[test]
fn p4b_parity_piston_slime_honey_non_stickiness() {
    // A slime block beside the line is dragged along: pushed line at
    // (1..3, 0, 0) with slime at (1, 1, 0) branches into the move.
    let mut cells = std::collections::BTreeMap::new();
    for i in 1..=2 {
        push_cell(&mut cells, i, 0, 0, slime());
    }
    push_cell(&mut cells, 1, 1, 0, movable());
    let world = LineWorld { cells };
    let plan = rs_piston_resolve(&world, RsPos(0, 0, 0), RsDir::East, true).unwrap();
    assert!(
        plan.to_move.contains(&RsPos(1, 1, 0)),
        "slime drags its plain neighbour"
    );

    // A honey block beside a slime is NOT dragged (mutual exclusion).
    let mut cells = std::collections::BTreeMap::new();
    push_cell(&mut cells, 1, 0, 0, slime());
    push_cell(
        &mut cells,
        1,
        1,
        0,
        RsPushBlock {
            sticky: RsSticky::Honey,
            ..Default::default()
        },
    );
    let world = LineWorld { cells };
    let plan = rs_piston_resolve(&world, RsPos(0, 0, 0), RsDir::East, true).unwrap();
    assert!(
        !plan.to_move.contains(&RsPos(1, 1, 0)),
        "slime cannot pull honey"
    );

    // Symmetric: honey does not pull slime either.
    let mut cells = std::collections::BTreeMap::new();
    push_cell(
        &mut cells,
        1,
        0,
        0,
        RsPushBlock {
            sticky: RsSticky::Honey,
            ..Default::default()
        },
    );
    push_cell(&mut cells, 1, 1, 0, slime());
    let world = LineWorld { cells };
    let plan = rs_piston_resolve(&world, RsPos(0, 0, 0), RsDir::East, true).unwrap();
    assert!(
        !plan.to_move.contains(&RsPos(1, 1, 0)),
        "honey cannot pull slime"
    );
}

#[test]
fn p4b_parity_sticky_piston_one_tick_drop() {
    // Sticky piston pulsed off while its pushed block is still mid-
    // extension (progress < 0.5): block-event 2 -> drop, no pull.
    let east_ext = |progress, last_ticked| RsMovingPiston {
        progress,
        last_ticked,
        direction: RsDir::East,
        extending: true,
    };
    let mid = east_ext(0.4, 100);
    assert_eq!(rs_piston_retraction_event(RsDir::East, Some(mid), 110, false), 2);
    // Same tick as the extension started, or inside tick processing.
    let same_tick = east_ext(0.9, 110);
    assert_eq!(
        rs_piston_retraction_event(RsDir::East, Some(same_tick), 110, false),
        2
    );
    let old = east_ext(0.9, 100);
    assert_eq!(
        rs_piston_retraction_event(RsDir::East, Some(old), 110, true),
        2
    );
    // Extension finished before the pulse ended -> normal pull-back.
    assert_eq!(rs_piston_retraction_event(RsDir::East, Some(old), 110, false), 1);
    // A moving piston facing the other way, or a retraction's own
    // flight entity, does not count as a mid-flight extension.
    let wrong_dir = RsMovingPiston {
        direction: RsDir::West,
        ..mid
    };
    assert_eq!(
        rs_piston_retraction_event(RsDir::East, Some(wrong_dir), 110, false),
        1
    );
    let retracting = RsMovingPiston {
        extending: false,
        ..mid
    };
    assert_eq!(
        rs_piston_retraction_event(RsDir::East, Some(retracting), 110, false),
        1
    );
    // Nothing mid-extension (head already converted) -> pull.
    assert_eq!(rs_piston_retraction_event(RsDir::East, None, 110, false), 1);
    // `checkIfExtend` does not gate on sticky: a non-sticky piston in the
    // same situation fires the same action-2 event — `triggerEvent`
    // treats it identically to action 1 (straight `removeBlock(head)`).
    assert_eq!(rs_piston_retraction_event(RsDir::East, Some(mid), 110, false), 2);
}

#[test]
fn p4b_parity_piston_refuses_moves_outside_build_bounds() {
    // `isPushable`'s world-edge rule: a block cannot be pushed below
    // min_y or above max_y - 1, so the resolver fails at the boundary.
    struct Bounded {
        cells: std::collections::BTreeMap<RsPos, RsPushBlock>,
        bounds: (i32, i32),
    }
    impl RsPistonWorld for Bounded {
        fn piston_block(&self, pos: RsPos) -> RsPushBlock {
            self.cells.get(&pos).copied().unwrap_or(RsPushBlock {
                air: true,
                ..Default::default()
            })
        }
        fn build_height(&self) -> (i32, i32) {
            self.bounds
        }
    }
    // Block at min_y pushed down: resolve fails.
    let mut cells = std::collections::BTreeMap::new();
    push_cell(&mut cells, 0, 0, 0, movable());
    let world = Bounded {
        cells,
        bounds: (0, 4),
    };
    assert_eq!(
        rs_piston_resolve(&world, RsPos(0, 1, 0), RsDir::Down, true),
        None,
        "cannot push a block below min_y"
    );
    // Block at max_y - 1 pushed up: resolve fails.
    let mut cells = std::collections::BTreeMap::new();
    push_cell(&mut cells, 0, 3, 0, movable());
    let world = Bounded {
        cells,
        bounds: (0, 4),
    };
    assert_eq!(
        rs_piston_resolve(&world, RsPos(0, 2, 0), RsDir::Up, true),
        None,
        "cannot push a block past max_y - 1"
    );
    // The same block moving down off the ceiling is fine.
    assert!(rs_piston_resolve(&world, RsPos(0, 4, 0), RsDir::Down, true).is_some());
    // A cell already outside the world is not pushable at all.
    let mut cells = std::collections::BTreeMap::new();
    push_cell(&mut cells, 0, 4, 0, movable());
    let world = Bounded {
        cells,
        bounds: (0, 4),
    };
    assert_eq!(
        rs_piston_resolve(&world, RsPos(0, 3, 0), RsDir::Up, true),
        None,
        "a block above the build height never moves"
    );

    // A block above the Overworld ceiling is valid in a tall custom
    // dimension, and the resolver uses that dimension's own upper bound.
    let mut cells = std::collections::BTreeMap::new();
    push_cell(&mut cells, 0, 400, 0, movable());
    let custom = Bounded {
        cells: cells.clone(),
        bounds: (-64, 448),
    };
    assert!(rs_piston_resolve(&custom, RsPos(0, 399, 0), RsDir::Up, true).is_some());
    let overworld_bounds = Bounded {
        cells,
        bounds: (-64, 320),
    };
    assert_eq!(
        rs_piston_resolve(&overworld_bounds, RsPos(0, 399, 0), RsDir::Up, true),
        None
    );
}

#[test]
fn p4b_parity_observer_two_tick_pulse() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    let mut grid = RedstoneSimGrid::default();
    let obs = RsPos(0, 0, 0);
    grid.set_block(
        obs,
        RsBlock::Observer {
            facing: RsDir::East,
            powered: false,
        },
    );
    // A change at the watched face schedules the pulse.
    rs_observer_neighbor_update(&mut grid, obs, RsPos(1, 0, 0));
    grid.advance(1);
    assert_eq!(
        grid.redstone_block(obs),
        RsBlock::Observer {
            facing: RsDir::East,
            powered: false
        },
        "no power before the 2-tick tick runs"
    );
    grid.advance(1);
    assert_eq!(
        grid.redstone_block(obs),
        RsBlock::Observer {
            facing: RsDir::East,
            powered: true
        },
        "t+2: pulse high"
    );
    grid.advance(1);
    assert_eq!(
        grid.redstone_block(obs),
        RsBlock::Observer {
            facing: RsDir::East,
            powered: true
        },
        "still high one tick in"
    );
    grid.advance(1);
    assert_eq!(
        grid.redstone_block(obs),
        RsBlock::Observer {
            facing: RsDir::East,
            powered: false
        },
        "t+4: exactly 2 game ticks of power"
    );

    // A change NOT at the observed face does not trigger.
    let mut grid = RedstoneSimGrid::default();
    grid.set_block(
        obs,
        RsBlock::Observer {
            facing: RsDir::East,
            powered: false,
        },
    );
    rs_observer_neighbor_update(&mut grid, obs, RsPos(-1, 0, 0));
    rs_observer_neighbor_update(&mut grid, obs, RsPos(0, 1, 0));
    grid.advance(4);
    assert_eq!(
        grid.redstone_block(obs),
        RsBlock::Observer {
            facing: RsDir::East,
            powered: false
        },
        "side/back changes never power the observer"
    );

    // The pulse emits from the back (opposite the watched face).
    assert_eq!(
        RsBlock::Observer {
            facing: RsDir::East,
            powered: true
        }
        .weak_signal(RsDir::West),
        15
    );
    assert_eq!(
        RsBlock::Observer {
            facing: RsDir::East,
            powered: true
        }
        .weak_signal(RsDir::East),
        0
    );
}
