use super::flowing_fluid_test_support::fluid_spread_delay_for_dim;
use super::*;
use std::collections::HashMap;
struct Fixture(HashMap<Pos, Option<Cell>>);
impl Reader for Fixture {
    type Error = Pos;
    fn cell(&mut self, p: Pos) -> Result<Cell, Pos> {
        self.0.get(&p).copied().flatten().ok_or(p)
    }
    fn unsupported_contact(&mut self, p: Pos) -> Pos {
        p
    }
}

/// A world that also answers [`Contact`], [`Reader::dim`] and [`Reader::ultra_warm`], for
/// the rules that read a block identity or a `dimension_type` rather than a fluid. Unlisted
/// cells are air and unlisted block identities are [`Contact::Other`], which is what an open
/// sky and plain stone answer to the three contact rules.
///
/// `ultra_warm` is `None` by default, i.e. "this world cannot name its dimension type", which
/// is the only case [`tick_in_dim`] falls back on [`Reader::dim`]'s protocol index.
struct ContactWorld {
    cells: HashMap<Pos, Cell>,
    contacts: HashMap<Pos, Contact>,
    dim: i32,
    ultra_warm: Option<bool>,
}
impl ContactWorld {
    fn new(dim: i32) -> Self {
        Self {
            cells: HashMap::new(),
            contacts: HashMap::new(),
            dim,
            ultra_warm: None,
        }
    }

    /// Answer `dimension_type.ultraWarm` from the dimension type, the way a reader holding a
    /// `DimId` answers `Some(crate::dim_ultrawarm(id))`.
    fn warm(mut self, ultra_warm: bool) -> Self {
        self.ultra_warm = Some(ultra_warm);
        self
    }
}
impl Reader for ContactWorld {
    type Error = Pos;
    fn cell(&mut self, p: Pos) -> Result<Cell, Pos> {
        Ok(self.cells.get(&p).copied().unwrap_or(Cell::Air))
    }
    fn unsupported_contact(&mut self, p: Pos) -> Pos {
        p
    }
    fn dim(&self) -> i32 {
        self.dim
    }
    fn ultra_warm(&mut self) -> Option<bool> {
        self.ultra_warm
    }
    fn contact(&mut self, p: Pos) -> Result<Contact, Pos> {
        Ok(self.contacts.get(&p).copied().unwrap_or(Contact::Other))
    }
}

/// A world that closes faces: [`Reader::can_pass_through_wall`] answers `false` for the pairs
/// in `closed` and `true` for every other pair, and `asked` records each question in order, so
/// a test can pin *where* the gate is consulted and not only what it changes.
///
/// A face is a pair, not a direction: a test that closes one side of a shared wall closes the
/// other side too when the flow reads it from the neighbour.
struct WallWorld {
    cells: HashMap<Pos, Cell>,
    closed: Vec<(Pos, Pos)>,
    asked: Vec<(Pos, Pos)>,
}
impl WallWorld {
    fn new(cells: HashMap<Pos, Cell>) -> Self {
        Self {
            cells,
            closed: Vec::new(),
            asked: Vec::new(),
        }
    }
    fn close(&mut self, pos: Pos, direction: Pos) {
        self.closed.push((pos, direction));
    }
}
impl Reader for WallWorld {
    type Error = Pos;
    fn cell(&mut self, p: Pos) -> Result<Cell, Pos> {
        Ok(self.cells.get(&p).copied().unwrap_or(Cell::Air))
    }
    fn unsupported_contact(&mut self, p: Pos) -> Pos {
        p
    }
    fn can_pass_through_wall(&mut self, pos: Pos, direction: Pos) -> Result<bool, Pos> {
        self.asked.push((pos, direction));
        Ok(!self.closed.contains(&(pos, direction)))
    }
}
#[cfg(megu_vanilla_data)]
fn cell(s: &str) -> Option<Cell> {
    match s {
        "A" => Some(Cell::Air),
        "S" => Some(Cell::Solid),
        "P" => Some(Cell::Passable),
        "U" => None,
        _ => Some(Cell::Fluid(Fluid {
            kind: if s.starts_with('W') {
                Kind::Water
            } else {
                Kind::Lava
            },
            level: s[1..].parse().unwrap(),
        })),
    }
}

/// The flat scene every spread test starts from: stone at `y = -1` and `y = 0`, open sky at
/// `y = 1`, with a channel the caller opens.
fn open_floor() -> HashMap<Pos, Cell> {
    let mut cells = HashMap::new();
    for x in -6..=6 {
        for z in -6..=6 {
            cells.insert((x, -1, z), Cell::Solid);
            cells.insert((x, 0, z), Cell::Solid);
            cells.insert((x, 1, z), Cell::Air);
        }
    }
    cells
}

fn fixture_with_floor(center: Fluid) -> Fixture {
    let mut cells: HashMap<Pos, Option<Cell>> = open_floor()
        .into_iter()
        .map(|(pos, cell)| (pos, Some(cell)))
        .collect();
    cells.insert((0, 0, 0), Some(Cell::Fluid(center)));
    Fixture(cells)
}

fn fluid(kind: Kind, level: u8) -> Fluid {
    Fluid { kind, level }
}

#[test]
fn two_horizontal_water_sources_create_source_only_with_supported_floor() {
    for floor in [Cell::Solid, Cell::Fluid(fluid(Kind::Water, 0)), Cell::Air] {
        let mut fixture = fixture_with_floor(fluid(Kind::Water, 3));
        fixture.0.insert((0, -1, 0), Some(floor));
        fixture
            .0
            .insert((-1, 0, 0), Some(Cell::Fluid(fluid(Kind::Water, 0))));
        fixture
            .0
            .insert((1, 0, 0), Some(Cell::Fluid(fluid(Kind::Water, 0))));
        let plan = tick(&mut fixture, (0, 0, 0), Kind::Water, false, true).unwrap();
        let should_convert = floor != Cell::Air;
        assert_eq!(
            plan.updated_self == Some(fluid(Kind::Water, 0)),
            should_convert
        );
        assert_eq!(
            plan.writes
                .contains(&((0, 0, 0), Cell::Fluid(fluid(Kind::Water, 0)))),
            should_convert
        );
    }
    let mut one_source = fixture_with_floor(fluid(Kind::Water, 3));
    one_source
        .0
        .insert((-1, 0, 0), Some(Cell::Fluid(fluid(Kind::Water, 0))));
    let plan = tick(&mut one_source, (0, 0, 0), Kind::Water, false, true).unwrap();
    assert_ne!(plan.updated_self, Some(fluid(Kind::Water, 0)));

    // `source_conversion` is `FlowableFluid.canConvertToSource` resolved by
    // the caller per kind — lava converts when the flag is on and does not
    // when it is off; the kind restriction no longer lives here.
    let mut lava = fixture_with_floor(fluid(Kind::Lava, 3));
    lava.0
        .insert((-1, 0, 0), Some(Cell::Fluid(fluid(Kind::Lava, 0))));
    lava.0
        .insert((1, 0, 0), Some(Cell::Fluid(fluid(Kind::Lava, 0))));
    let plan = tick(&mut lava, (0, 0, 0), Kind::Lava, false, false).unwrap();
    assert_ne!(plan.updated_self, Some(fluid(Kind::Lava, 0)));
    let plan = tick(&mut lava, (0, 0, 0), Kind::Lava, false, true).unwrap();
    assert_eq!(plan.updated_self, Some(fluid(Kind::Lava, 0)));
}

#[test]
fn slope_search_prefers_water_drop_reachable_at_four_but_not_lava_two() {
    for kind in [Kind::Water, Kind::Lava] {
        let mut fixture = fixture_with_floor(fluid(kind, 0));
        for x in -1..=4 {
            fixture.0.insert((x, 0, 0), Some(Cell::Air));
        }
        fixture
            .0
            .insert((0, 0, 0), Some(Cell::Fluid(fluid(kind, 0))));
        fixture.0.insert((4, -1, 0), Some(Cell::Air));
        let plan = tick(&mut fixture, (0, 0, 0), kind, true, kind == Kind::Water).unwrap();
        assert!(plan.writes.contains(&(
            (1, 0, 0),
            Cell::Fluid(fluid(kind, if kind == Kind::Water { 1 } else { 2 }))
        )));
        assert_eq!(
            plan.writes.iter().any(|(pos, _)| *pos == (-1, 0, 0)),
            kind == Kind::Lava,
            "only water finds the distant downhill route: {:?}",
            plan.writes
        );
    }
}

#[test]
fn falling_fluid_and_waterlogged_sources_keep_correct_levels_and_host() {
    let mut fixture = fixture_with_floor(fluid(Kind::Water, 0));
    fixture.0.insert((0, -1, 0), Some(Cell::Passable));
    let plan = tick(&mut fixture, (0, 0, 0), Kind::Water, true, true).unwrap();
    assert!(plan
        .writes
        .contains(&((0, -1, 0), Cell::Fluid(fluid(Kind::Water, 8)))));
    assert!(!plan.writes.iter().any(|(pos, _)| *pos == (0, 0, 0)));

    // A waterlogged host is exposed to this solver as a water source. The
    // caller retains the host state, and only the neighbouring air takes water.
    let mut waterlogged = fixture_with_floor(fluid(Kind::Water, 0));
    waterlogged.0.insert((1, 0, 0), Some(Cell::Air));
    let plan = tick(&mut waterlogged, (0, 0, 0), Kind::Water, true, true).unwrap();
    assert_eq!(
        plan.writes,
        vec![((1, 0, 0), Cell::Fluid(fluid(Kind::Water, 1)))]
    );
}

#[test]
fn lava_contact_produces_obsidian_cobblestone_and_downward_stone() {
    for (level, expected) in [
        (0, Solidification::Obsidian),
        (3, Solidification::Cobblestone),
    ] {
        for water in [(1, 0, 0), (0, 1, 0)] {
            let mut fixture = fixture_with_floor(fluid(Kind::Lava, level));
            fixture
                .0
                .insert(water, Some(Cell::Fluid(fluid(Kind::Water, 0))));
            let plan = tick(&mut fixture, (0, 0, 0), Kind::Lava, level == 0, false).unwrap();
            assert_eq!(plan.solidifications, vec![((0, 0, 0), expected)]);
            assert!(plan.writes.is_empty());
        }
    }
    let mut fixture = fixture_with_floor(fluid(Kind::Lava, 0));
    fixture
        .0
        .insert((0, -1, 0), Some(Cell::Fluid(fluid(Kind::Water, 0))));
    let plan = tick(&mut fixture, (0, 0, 0), Kind::Lava, true, false).unwrap();
    assert_eq!(
        plan.solidifications,
        vec![((0, -1, 0), Solidification::Stone)]
    );
}

#[test]
fn lava_above_a_modded_fluid_does_not_take_the_vanilla_stone_arm() {
    let mut world = ModWorld::with_floor(2, 0);
    world.put(
        (0, 0, 0),
        LiquidCell::Fluid {
            liquid: Liquid::Vanilla(Kind::Lava),
            level: 0,
        },
    );
    world.put((0, -1, 0), ModWorld::custom(7, 0));

    let plan = tick_in_dim(&mut world, (0, 0, 0), Kind::Lava, true, false, 0).unwrap();
    assert_eq!(plan.solidifications, Vec::new());
    assert_eq!(plan.writes, Vec::new());
}

#[test]
fn water_spreading_into_lava_solidifies_the_lava_target() {
    for (level, expected) in [
        (0, Solidification::Obsidian),
        (3, Solidification::Cobblestone),
    ] {
        let mut fixture = fixture_with_floor(fluid(Kind::Water, 0));
        fixture
            .0
            .insert((1, 0, 0), Some(Cell::Fluid(fluid(Kind::Lava, level))));
        let plan = tick(&mut fixture, (0, 0, 0), Kind::Water, true, true).unwrap();
        assert_eq!(plan.solidifications, vec![((1, 0, 0), expected)]);
        assert!(!plan.writes.iter().any(|(pos, _)| *pos == (1, 0, 0)));
    }
}

#[test]
fn fluid_crosses_positive_and_negative_chunk_edges() {
    for origin in [15, -1] {
        let mut fixture = fixture_with_floor(fluid(Kind::Water, 0));
        fixture.0.insert((1, 0, 0), Some(Cell::Air));
        fixture.0 = fixture
            .0
            .into_iter()
            .map(|((x, y, z), v)| ((x + origin, y, z), v))
            .collect();
        let plan = tick(&mut fixture, (origin, 0, 0), Kind::Water, true, true).unwrap();
        assert_eq!(
            plan.writes,
            vec![((origin + 1, 0, 0), Cell::Fluid(fluid(Kind::Water, 1)))]
        );
    }
}
/// The empty-collision-shape arm, on two synthetic scenes: `canHoldFluid` answers true for a
/// plant and `canPassThrough` cannot fail against an empty shape, so the fluid enters and
/// `spreadTo` replaces the block. A full-cube cell in the same position takes nothing, which
/// is what makes these a gate for the arm rather than for the scene.
///
/// The native cell this was measured from is `(100,19,-513)` of the village capture
/// (`short_grass` here, water in native); it sits outside the compared window, so these
/// tests pin the model's answer and not a fixture row.
#[test]
fn a_source_replaces_an_empty_collision_shape_cell_sideways() {
    let mut cells: HashMap<Pos, Option<Cell>> = HashMap::new();
    for x in -2..=2 {
        for z in -2..=2 {
            cells.insert((x, -1, z), Some(Cell::Solid));
            cells.insert((x, 0, z), Some(Cell::Solid));
            // `getNewLiquid` reads the cell above every candidate, so the scene has to
            // answer it: open sky above the one-wide channel.
            cells.insert((x, 1, z), Some(Cell::Air));
        }
    }
    cells.insert(
        (0, 0, 0),
        Some(Cell::Fluid(Fluid {
            kind: Kind::Water,
            level: 0,
        })),
    );
    cells.insert((1, 0, 0), Some(Cell::Passable));
    let mut fixture = Fixture(cells.clone());
    let plan = tick(&mut fixture, (0, 0, 0), Kind::Water, true, true).unwrap();
    let flowing = Cell::Fluid(Fluid {
        kind: Kind::Water,
        level: 1,
    });
    assert!(
        plan.writes.contains(&((1, 0, 0), flowing)),
        "the plant east of the source is replaced by a flowing level: {:?}",
        plan.writes
    );
    // The same scene with a full cube there writes nothing: the arm is the empty shape.
    cells.insert((1, 0, 0), Some(Cell::Solid));
    let mut fixture = Fixture(cells);
    let plan = tick(&mut fixture, (0, 0, 0), Kind::Water, true, true).unwrap();
    assert!(
        plan.writes.is_empty(),
        "a full cube takes no fluid: {:?}",
        plan.writes
    );
}

#[test]
fn a_source_falls_through_an_empty_collision_shape_cell() {
    let mut cells: HashMap<Pos, Option<Cell>> = HashMap::new();
    for x in -2..=2 {
        for z in -2..=2 {
            cells.insert((x, -2, z), Some(Cell::Solid));
            cells.insert((x, -1, z), Some(Cell::Solid));
            cells.insert((x, 0, z), Some(Cell::Solid));
            cells.insert((x, 1, z), Some(Cell::Air));
        }
    }
    cells.insert(
        (0, 0, 0),
        Some(Cell::Fluid(Fluid {
            kind: Kind::Water,
            level: 0,
        })),
    );
    cells.insert((0, -1, 0), Some(Cell::Passable));
    let mut fixture = Fixture(cells);
    let plan = tick(&mut fixture, (0, 0, 0), Kind::Water, true, true).unwrap();
    let falling = Cell::Fluid(Fluid {
        kind: Kind::Water,
        level: 8,
    });
    assert!(
        plan.writes.contains(&((0, -1, 0), falling)),
        "the plant below the source takes the falling fluid: {:?}",
        plan.writes
    );
}

/// `FlowingFluid.canPassThroughWall` is `true` on the base class and both vanilla fluids
/// inherit it, so a reader with no shape vocabulary opens every face — including the one a
/// fluid-only world cannot see.
#[test]
fn a_reader_with_no_shape_vocabulary_passes_every_wall() {
    let mut world = AirWorld;
    for direction in HORIZONTAL.into_iter().chain([(0, -1, 0), (0, 1, 0)]) {
        assert_eq!(
            world.can_pass_through_wall((3, 4, 5), direction),
            Ok(true),
            "direction {direction:?} is open"
        );
    }
}

/// `getNewLiquid` counts a horizontal same-fluid neighbour only through a face
/// `canPassThroughWall` opens. With both faces closed the flowing cell has no support at all
/// and dries up; with one closed the open side still sets its level, which is what makes the
/// gate per face rather than per cell.
///
/// The recorded questions are the second half of the contract. `canPassThrough`
/// (`FlowingFluid.java:330-332`) asks the face **before** it reads the target cell's shape,
/// so the DOWN face and the three horizontal faces the spread pass walks are asked too —
/// the same set vanilla asks, in this machine's evaluation order.
#[test]
fn get_new_liquid_counts_horizontal_sources_only_across_open_faces() {
    let scene = |closed: &[(Pos, Pos)]| {
        let mut cells = open_floor();
        cells.insert((0, 0, 0), Cell::Fluid(fluid(Kind::Water, 3)));
        cells.insert((-1, 0, 0), Cell::Fluid(fluid(Kind::Water, 0)));
        cells.insert((1, 0, 0), Cell::Fluid(fluid(Kind::Water, 0)));
        let mut world = WallWorld::new(cells);
        for (pos, direction) in closed {
            world.close(*pos, *direction);
        }
        world
    };
    const E: (Pos, Pos) = ((0, 0, 0), (1, 0, 0));
    const W: (Pos, Pos) = ((0, 0, 0), (-1, 0, 0));
    const D: (Pos, Pos) = ((0, 0, 0), (0, -1, 0));
    const N: (Pos, Pos) = ((0, 0, 0), (0, 0, -1));
    const S: (Pos, Pos) = ((0, 0, 0), (0, 0, 1));

    // Open faces: two sources on a supported floor turn the flowing cell into a source.
    // `new_liquid` asks the two same-fluid faces (N/S are solid, so their type test fails
    // first), then `canPassThrough(DOWN)` asks the floor, then `spreadToSides` walks the
    // four horizontal faces — E/W stop at the same-fluid *source* test before the wall.
    let mut open = scene(&[]);
    let plan = tick(&mut open, (0, 0, 0), Kind::Water, false, true).unwrap();
    assert_eq!(
        plan.updated_self,
        Some(fluid(Kind::Water, 0)),
        "two counted sources convert the cell: {:?}",
        plan.writes
    );
    assert_eq!(open.asked, vec![E, W, D, N, S]);

    // One closed face: the open one still sets the level — 8 - 1 — and the closed side's
    // amount does not count, so the cell is no longer a source.
    let mut half = scene(&[((0, 0, 0), (-1, 0, 0))]);
    let plan = tick(&mut half, (0, 0, 0), Kind::Water, false, true).unwrap();
    assert_eq!(plan.updated_self, Some(fluid(Kind::Water, 1)));
    assert_eq!(
        plan.writes,
        vec![((0, 0, 0), Cell::Fluid(fluid(Kind::Water, 1)))]
    );
    // The DOWN face is asked twice: once by `canSpreadTo`'s `canPassThrough` and once by
    // `isWaterHole` in the `else` arm — vanilla asks it twice too, which is why
    // `canPassThroughWall` carries an occlusion cache.
    assert_eq!(half.asked, vec![E, W, D, D, N, S]);

    // Both closed: nothing counts, `getDropOff` leaves no amount, and the cell empties.
    let mut shut = scene(&[((0, 0, 0), (-1, 0, 0)), ((0, 0, 0), (1, 0, 0))]);
    let plan = tick(&mut shut, (0, 0, 0), Kind::Water, false, true).unwrap();
    assert_eq!(plan.updated_self, None);
    assert_eq!(plan.writes, vec![((0, 0, 0), Cell::Air)]);
    assert_eq!(shut.asked, vec![E, W], "a closed face is asked, not skipped");
}

/// `getNewLiquid`'s falling branch is
/// `!above.isEmpty() && getType().isSame(this) && canPassThroughWall(UP, ...)`
/// (`FlowingFluid.java:195-200`): the face test is a real conjunct, so a cell whose own
/// shape closes its top face never becomes a falling column even though the same fluid sits
/// directly above it. With the face open the cell takes level 8; with it closed the
/// horizontal count is all that is left — none here — so `getDropOff` empties it, which is
/// `getNewLiquid`'s `i <= 0 -> Fluids.EMPTY` arm.
#[test]
fn falling_column_needs_the_up_face_to_pass() {
    let scene = |closed: bool| {
        let mut cells = open_floor();
        cells.insert((0, 0, 0), Cell::Fluid(fluid(Kind::Water, 3)));
        cells.insert((0, 1, 0), Cell::Fluid(fluid(Kind::Water, 0)));
        let mut world = WallWorld::new(cells);
        if closed {
            world.close((0, 0, 0), (0, 1, 0));
        }
        world
    };
    const UP: (Pos, Pos) = ((0, 0, 0), (0, 1, 0));

    let mut open = scene(false);
    let plan = tick(&mut open, (0, 0, 0), Kind::Water, false, true).unwrap();
    assert_eq!(
        plan.updated_self,
        Some(fluid(Kind::Water, 8)),
        "the same fluid above makes a falling column: {:?}",
        plan.writes
    );
    assert!(open.asked.contains(&UP));

    let mut shut = scene(true);
    let plan = tick(&mut shut, (0, 0, 0), Kind::Water, false, true).unwrap();
    assert_eq!(
        plan.updated_self, None,
        "a closed UP face stops the falling state: {:?}",
        plan.writes
    );
    assert!(
        plan.writes.contains(&((0, 0, 0), Cell::Air)),
        "the cell dries up instead of falling: {:?}",
        plan.writes
    );
    assert!(shut.asked.contains(&UP));
}

/// `canPassThrough` asks `canPassThroughWall` for the face it is about, so a closed
/// horizontal face stops a side spread even when the target cell itself is air.
#[test]
fn side_spread_needs_the_face_to_pass() {
    let scene = |closed: bool| {
        let mut cells = open_floor();
        cells.insert((0, 0, 0), Cell::Fluid(fluid(Kind::Water, 0)));
        // The floor layer is solid in `open_floor`; open the one cell the spread can reach.
        cells.insert((1, 0, 0), Cell::Air);
        let mut world = WallWorld::new(cells);
        if closed {
            world.close((0, 0, 0), (1, 0, 0));
        }
        world
    };

    let mut open = scene(false);
    let plan = tick(&mut open, (0, 0, 0), Kind::Water, true, true).unwrap();
    assert_eq!(
        plan.writes,
        vec![((1, 0, 0), Cell::Fluid(fluid(Kind::Water, 1)))],
        "an open face spreads level 1 into the air beside it"
    );

    let mut shut = scene(true);
    let plan = tick(&mut shut, (0, 0, 0), Kind::Water, true, true).unwrap();
    assert!(
        plan.writes.is_empty(),
        "the closed face takes no fluid: {:?}",
        plan.writes
    );
    assert!(shut.asked.contains(&((0, 0, 0), (1, 0, 0))));
}

/// `isWaterHole` guards its DOWN face before it reads the cell: a flowing cell resting on a
/// source of its own fluid sits above a hole only while that face is open, and with the face
/// closed the same cell takes vanilla's `spreadToSides` arm instead of doing nothing.
#[test]
fn is_water_hole_needs_the_down_face_to_pass() {
    let scene = |closed: bool| {
        let mut cells = open_floor();
        cells.insert((0, 0, 0), Cell::Fluid(fluid(Kind::Water, 1)));
        // The column it already falls into: a source of its own fluid, so not a spread target.
        cells.insert((0, -1, 0), Cell::Fluid(fluid(Kind::Water, 0)));
        // A source beside it keeps the cell's own level where `getNewLiquid` put it.
        cells.insert((1, 0, 0), Cell::Fluid(fluid(Kind::Water, 0)));
        cells.insert((0, 0, -1), Cell::Air);
        let mut world = WallWorld::new(cells);
        if closed {
            world.close((0, 0, 0), (0, -1, 0));
        }
        world
    };

    let mut open = scene(false);
    let plan = tick(&mut open, (0, 0, 0), Kind::Water, false, true).unwrap();
    assert!(
        plan.writes.is_empty(),
        "a source of its own fluid below is a hole: {:?}",
        plan.writes
    );

    let mut shut = scene(true);
    let plan = tick(&mut shut, (0, 0, 0), Kind::Water, false, true).unwrap();
    assert_eq!(
        plan.writes,
        vec![((0, 0, -1), Cell::Fluid(fluid(Kind::Water, 2)))],
        "with the DOWN face closed the cell is not above a hole and spreads sideways"
    );
}

/// `isWaterHole`'s second arm is `canHoldFluid`, which this vocabulary answers on the
/// `Solid`/`Passable` split: the families vanilla refuses by name stand in as [`Cell::Solid`]
/// (a sign, a sugar cane, a bubble column, scaffolding, a wool carpet — an empty-looking cell
/// the fluid may not take), while a plant is [`Cell::Passable`] and is a hole.
///
/// The probe is `getSlopeDistance`: only a hole scores zero, so the flow's side spread reaches
/// the side whose below cell is a hole. With the refusal in place only the east hole is
/// written; with a plant below north both tie at zero and both are written, in `EnumMap` order.
#[test]
fn a_can_hold_fluid_refusal_is_not_a_water_hole_and_a_plant_is() {
    let scene = |below_north: Cell| {
        let mut cells = open_floor();
        cells.insert((0, 0, 0), Cell::Fluid(fluid(Kind::Water, 0)));
        cells.insert((0, 0, -1), Cell::Air);
        cells.insert((0, -1, -1), below_north);
        cells.insert((1, 0, 0), Cell::Air);
        cells.insert((1, -1, 0), Cell::Air);
        WallWorld::new(cells)
    };

    let mut refused = scene(Cell::Solid);
    let plan = tick(&mut refused, (0, 0, 0), Kind::Water, true, true).unwrap();
    assert_eq!(
        plan.writes,
        vec![((1, 0, 0), Cell::Fluid(fluid(Kind::Water, 1)))],
        "the refused cell below north is not a hole, so only east takes water"
    );

    let mut plant = scene(Cell::Passable);
    let plan = tick(&mut plant, (0, 0, 0), Kind::Water, true, true).unwrap();
    assert_eq!(
        plan.writes,
        vec![
            ((0, 0, -1), Cell::Fluid(fluid(Kind::Water, 1))),
            ((1, 0, 0), Cell::Fluid(fluid(Kind::Water, 1))),
        ],
        "an empty collision shape vanilla can hold is a hole, north before east"
    );
}

#[cfg(megu_vanilla_data)]
#[test]
fn cave_fluid_ticks_match_native_writes() {
    let mut count = 0;
    for line in include_str!("../../../tests/data/fluid_tick_1211.tsv").lines() {
        let f: Vec<_> = line.split('\t').collect();
        assert_eq!(f.len(), 7);
        let p = (
            f[0].parse::<i32>().unwrap(),
            f[1].parse::<i32>().unwrap(),
            f[2].parse::<i32>().unwrap(),
        );
        let kind = if f[3] == "W" { Kind::Water } else { Kind::Lava };
        let mut cells = HashMap::new();
        let mut data = f[5].split(',');
        for dy in -1..=1 {
            for dx in -6..=6 {
                for dz in -6..=6 {
                    cells.insert((p.0 + dx, p.1 + dy, p.2 + dz), cell(data.next().unwrap()));
                }
            }
        }
        assert!(data.next().is_none());
        let mut fixture = Fixture(cells);
        let plan = tick(&mut fixture, p, kind, f[4] == "1", kind == Kind::Water)
            .unwrap_or_else(|at| panic!("unsupported native fixture cell {at:?} at {p:?}"));
        let expected: Vec<_> = f[6]
            .split(';')
            .filter(|v| !v.is_empty())
            .map(|entry| {
                let (coord, state) = entry.split_once(':').unwrap();
                let n: Vec<i32> = coord.split(',').map(|v| v.parse().unwrap()).collect();
                ((n[0], n[1], n[2]), cell(state).unwrap())
            })
            .collect();
        assert_eq!(plan.writes, expected, "native tick at {p:?}");
        count += 1;
    }
    assert_eq!(count, 28);
}

/// Vanilla 1.21.1 `LavaFluid`: `getTickDelay` is 10 game ticks in an
/// ultrawarm dimension and 30 elsewhere; `getDropOff` is 1 there (a
/// 7-block reach like water) and 2 elsewhere (a 3-block reach). These are the
/// scheduler-facing numbers, so they are pinned off the production functions and
/// not off a `#[cfg(test)]` restatement of them.
#[test]
fn p5b_parity_lava_tick_delay_and_drop_off_are_dimension_aware() {
    assert_eq!(lava_tick_delay_for_dim(-1), 10);
    assert_eq!(lava_tick_delay_for_dim(0), 30);
    assert_eq!(lava_tick_delay_for_dim(1), 30);
    assert_eq!(lava_drop_off_for_dim(-1), 1);
    assert_eq!(lava_drop_off_for_dim(0), 2);
    assert_eq!(lava_drop_off_for_dim(1), 2);
    assert!(lava_spreads_fast_in_dim(-1));
    assert!(!lava_spreads_fast_in_dim(0));
    assert!(!lava_spreads_fast_in_dim(1));
    assert_eq!(fluid_tick_delay_for_dim(Kind::Water, -1), 5);
    assert_eq!(fluid_tick_delay_for_dim(Kind::Water, 0), 5);
    assert_eq!(fluid_tick_delay_for_dim(Kind::Lava, -1), 10);
    assert_eq!(fluid_tick_delay_for_dim(Kind::Lava, 0), 30);
    assert_eq!(fluid_tick_delay_for_dim(Kind::Lava, 1), 30);
    // The reader-side view of the same rule: a dimension-bound reader answers the
    // delay its own world implies, which is what a scheduler rescheduling a tick
    // asks instead of hardcoding 5/30.
    let mut nether = ContactWorld::new(-1);
    assert_eq!(fluid_tick_delay_for_dim(Kind::Lava, nether.dim()), 10);
    assert_eq!(fluid_tick_delay_for_dim(Kind::Water, nether.dim()), 5);
    let mut overworld = ContactWorld::new(0);
    assert_eq!(fluid_tick_delay_for_dim(Kind::Lava, overworld.dim()), 30);
    // `tick` reads the dimension off the reader, so a Nether reader gets Nether
    // lava drop-off without the caller naming the dimension.
    for world in [&mut nether, &mut overworld] {
        world.cells.insert((0, -1, 0), Cell::Solid);
        world
            .cells
            .insert((0, 0, 0), Cell::Fluid(fluid(Kind::Lava, 0)));
    }
    let plan = tick(&mut nether, (0, 0, 0), Kind::Lava, true, false).unwrap();
    assert!(
        plan.writes
            .contains(&((1, 0, 0), Cell::Fluid(fluid(Kind::Lava, 1)))),
        "Nether lava drops one level per step: {:?}",
        plan.writes
    );
    let plan = tick(&mut overworld, (0, 0, 0), Kind::Lava, true, false).unwrap();
    assert!(
        plan.writes
            .contains(&((1, 0, 0), Cell::Fluid(fluid(Kind::Lava, 2)))),
        "Overworld lava drops two levels per step: {:?}",
        plan.writes
    );
}

/// `FlowingFluid.getSpreadDelay` is `getTickDelay`; `WaterFluid` does not override it
/// and `LavaFluid` quadruples it for a rising step. The roll is drawn only when the
/// rise predicates hold, so neither a water tick nor a flat lava tick may touch the
/// level's random stream - a scheduler that always drew would shift every later
/// `Level.random` consumer.
#[test]
fn only_a_rising_lava_step_draws_for_a_quadrupled_reschedule() {
    for dim in [-1, 0, 1] {
        let mut rolls = 0;
        let delay = fluid_spread_delay_for_dim(Kind::Water, dim, true, || {
            rolls += 1;
            1
        });
        assert_eq!(delay, 5, "water reschedules at getTickDelay in dim {dim}");
        assert_eq!(rolls, 0, "a water tick must not draw in dim {dim}");
    }

    for (dim, base) in [(-1, 10), (0, 30), (1, 30)] {
        let mut rolls = 0;
        let delay = fluid_spread_delay_for_dim(Kind::Lava, dim, false, || {
            rolls += 1;
            1
        });
        assert_eq!(delay, base, "flat lava keeps getTickDelay in dim {dim}");
        assert_eq!(
            rolls, 0,
            "lava that did not rise must not draw in dim {dim}"
        );
    }

    for (dim, base) in [(-1, 10), (0, 30), (1, 30)] {
        // `nextInt(4) == 0` keeps the base delay; 1..=3 multiply it by four.
        assert_eq!(
            fluid_spread_delay_for_dim(Kind::Lava, dim, true, || 0),
            base,
            "roll 0 keeps getTickDelay in dim {dim}"
        );
        for roll in 1..=3 {
            assert_eq!(
                fluid_spread_delay_for_dim(Kind::Lava, dim, true, || roll),
                base * 4,
                "roll {roll} quadruples the delay in dim {dim}"
            );
        }
        // One draw per rising reschedule, not one per candidate value.
        let mut rolls = 0;
        fluid_spread_delay_for_dim(Kind::Lava, dim, true, || {
            rolls += 1;
            2
        });
        assert_eq!(
            rolls, 1,
            "a rising reschedule draws exactly once in dim {dim}"
        );
    }
}

/// `LavaFluid.getSpreadDelay` reads `FluidState.getHeight`, i.e. `getAmount()/9`, and
/// refuses both `FALLING` states before it compares either height.
#[test]
fn the_lava_rise_test_is_a_height_comparison_over_non_falling_states() {
    // `getAmount()` grows as the level number falls, so 7 -> 6 is a rise.
    assert!(lava_step_raises_height(7, 6));
    assert!(lava_step_raises_height(4, 2));
    // An unchanged level is not a rise, and a weaker level is a fall.
    assert!(!lava_step_raises_height(4, 4));
    assert!(!lava_step_raises_height(2, 4));
    // A source already reports the full `getAmount() == 8`, so nothing is taller.
    assert!(!lava_step_raises_height(0, 0));
    assert!(!lava_step_raises_height(0, 1));
    // `FALLING` short-circuits vanilla first, and a falling column reports
    // `getAmount() == 8` whatever its level, so neither side may be one.
    assert!(!lava_step_raises_height(8, 7));
    assert!(!lava_step_raises_height(7, 8));
    assert!(!lava_step_raises_height(8, 8));
}

/// The rise has to be reported by the tick that committed the re-liquify: once the
/// write lands the old level is gone, so a scheduler cannot re-derive
/// `new.getHeight() > old.getHeight()` from the world afterwards.
#[test]
fn a_reinforced_flowing_lava_tick_reports_its_rise() {
    let mut world = ContactWorld::new(0);
    world.cells.insert((0, -1, 0), Cell::Solid);
    // Flowing lava at level 4 reinforced by a source: `getNewLiquid` answers
    // `max(amount) - drop_off` = `8 - 2` = 6, i.e. level 2, so `getAmount` grows
    // 4 -> 6 and vanilla quadruples the reschedule.
    world
        .cells
        .insert((0, 0, 0), Cell::Fluid(fluid(Kind::Lava, 4)));
    world
        .cells
        .insert((1, 0, 0), Cell::Fluid(fluid(Kind::Lava, 0)));
    let plan = tick(&mut world, (0, 0, 0), Kind::Lava, false, false).unwrap();
    assert_eq!(
        plan.updated_self,
        Some(fluid(Kind::Lava, 2)),
        "a reinforced flowing cell re-liquifies to the stronger level"
    );
    assert!(
        plan.rising_lava_step,
        "level 4 -> 2 raises getAmount 4 -> 6, so the reschedule must draw"
    );

    // The same geometry for water re-liquifies stronger, not identically:
    // `WaterFluid.getDropOff` is 1, so `getNewLiquid` answers LEVEL 7
    // (Megu level 1) instead of lava's LEVEL 6 (Megu level 2). `WaterFluid`
    // inherits `FlowingFluid.getSpreadDelay`, so the plan must not ask for
    // a quadrupled delay.
    let mut water = ContactWorld::new(0);
    water.cells.insert((0, -1, 0), Cell::Solid);
    water
        .cells
        .insert((0, 0, 0), Cell::Fluid(fluid(Kind::Water, 4)));
    water
        .cells
        .insert((1, 0, 0), Cell::Fluid(fluid(Kind::Water, 0)));
    let plan = tick(&mut water, (0, 0, 0), Kind::Water, false, false).unwrap();
    assert_eq!(plan.updated_self, Some(fluid(Kind::Water, 1)));
    assert!(
        !plan.rising_lava_step,
        "water never quadruples its spread delay"
    );

    // A lava cell under a lava column becomes a falling column: `getAmount` also grows
    // 4 -> 8, but `FALLING` refuses the rise test before any height is compared.
    let mut falling = ContactWorld::new(0);
    falling.cells.insert((0, -1, 0), Cell::Solid);
    falling
        .cells
        .insert((0, 0, 0), Cell::Fluid(fluid(Kind::Lava, 4)));
    falling
        .cells
        .insert((0, 1, 0), Cell::Fluid(fluid(Kind::Lava, 3)));
    let plan = tick(&mut falling, (0, 0, 0), Kind::Lava, false, false).unwrap();
    assert_eq!(
        plan.updated_self,
        Some(fluid(Kind::Lava, 8)),
        "a cell under lava re-liquifies to a falling column"
    );
    assert!(
        !plan.rising_lava_step,
        "a falling column never quadruples its spread delay"
    );
}

/// One source spread across an open channel, ticking each newly written
/// cell the way the live scheduler would: Nether lava reaches 7 blocks
/// horizontally with levels 1..=7; Overworld lava reaches 3 with levels
/// 2, 4, 6.
#[test]
fn p5b_parity_nether_lava_flows_seven_overworld_lava_three() {
    for (dim, reach, last_level) in [(-1, 7, 7), (0, 3, 6), (1, 3, 6)] {
        let mut cells: HashMap<Pos, Option<Cell>> = HashMap::new();
        for x in -10..=10 {
            for z in -10..=10 {
                cells.insert((x, -1, z), Some(Cell::Solid));
                cells.insert((x, 0, z), Some(Cell::Solid));
                cells.insert((x, 1, z), Some(Cell::Air));
            }
        }
        for x in 0..=8 {
            cells.insert((x, 0, 0), Some(Cell::Air));
        }
        cells.insert((0, 0, 0), Some(Cell::Fluid(fluid(Kind::Lava, 0))));
        let mut fixture = Fixture(cells);
        let mut frontier = vec![((0, 0, 0), fluid(Kind::Lava, 0))];
        let mut spread: HashMap<Pos, u8> = HashMap::new();
        for _ in 0..64 {
            let Some((p, f)) = frontier.pop() else { break };
            let plan =
                tick_in_dim(&mut fixture, p, Kind::Lava, f.source(), false, dim).unwrap();
            for (q, cell) in plan.writes {
                let Cell::Fluid(next) = cell else { continue };
                if spread.insert(q, next.level).is_none() {
                    fixture.0.insert(q, Some(cell));
                    frontier.push((q, next));
                }
            }
        }
        for x in 1..=reach {
            assert_eq!(
                spread.get(&(x, 0, 0)),
                Some(&(x as u8 * lava_drop_off_for_dim(dim))),
                "dim {dim} lava level at distance {x}: {spread:?}"
            );
        }
        assert_eq!(spread.len(), reach as usize, "dim {dim} reach: {spread:?}");
        assert_eq!(spread[&(reach, 0, 0)], last_level);
    }
}

/// `getSlopeFindDistance` is 4 for ultrawarm lava like water — the distant
/// downhill route exists and the flow prefers it — and 2 elsewhere, where
/// every direction ties and spreads.
#[test]
fn p5b_parity_nether_lava_finds_the_distant_downhill_route() {
    for (dim, writes_west) in [(-1, false), (0, true)] {
        let mut fixture = fixture_with_floor(fluid(Kind::Lava, 0));
        for x in [-1, 1, 2, 3, 4] {
            fixture.0.insert((x, 0, 0), Some(Cell::Air));
        }
        fixture.0.insert((4, -1, 0), Some(Cell::Air));
        let plan = tick_in_dim(&mut fixture, (0, 0, 0), Kind::Lava, true, false, dim).unwrap();
        assert_eq!(
            plan.writes.iter().any(|(pos, _)| *pos == (-1, 0, 0)),
            writes_west,
            "dim {dim}: {:?}",
            plan.writes
        );
        assert!(plan.writes.contains(&(
            (1, 0, 0),
            Cell::Fluid(fluid(Kind::Lava, lava_drop_off_for_dim(dim)))
        )));
    }
}

/// `LavaFluid` reads `DimensionType.ultraWarm`, never a dimension id, so the three numbers
/// must follow the *dimension type*: a datapack dimension that declares `ultra_warm: true`
/// keeps the Overworld protocol index 0 and still gets drop-off 1, slope distance 4 and tick
/// delay 10, while a Nether-like dimension declaring `ultra_warm: false` keeps index -1 and
/// gets drop-off 2, slope distance 2 and delay 30. Both directions are checked here because
/// only the pair rules out a `dim == -1` shortcut.
#[test]
fn ultra_warm_comes_from_the_dimension_type_not_the_dimension_id() {
    // The fact-keyed primitives first: they are what every caller above resolves to.
    assert_eq!(lava_drop_off(true), 1);
    assert_eq!(lava_drop_off(false), 2);
    assert_eq!(lava_slope_find_distance(true), 4);
    assert_eq!(lava_slope_find_distance(false), 2);
    assert_eq!(lava_tick_delay(true), 10);
    assert_eq!(lava_tick_delay(false), 30);
    assert_eq!(fluid_tick_delay(Kind::Lava, true), 10);
    assert_eq!(fluid_tick_delay(Kind::Lava, false), 30);
    assert_eq!(fluid_tick_delay(Kind::Water, true), 5);
    assert_eq!(fluid_tick_delay(Kind::Water, false), 5);
    // A rising lava step quadruples the type's delay, not the index's.
    assert_eq!(fluid_spread_delay(Kind::Lava, true, true, || 1), 40);
    assert_eq!(fluid_spread_delay(Kind::Lava, false, true, || 1), 120);

    // An open channel, ticked cell by cell the way the live scheduler would.
    let channel = |ultra_warm: bool, dim: i32| {
        let mut world = ContactWorld::new(dim).warm(ultra_warm);
        for x in -10..=10 {
            for z in -10..=10 {
                world.cells.insert((x, -1, z), Cell::Solid);
                world.cells.insert((x, 0, z), Cell::Solid);
                world.cells.insert((x, 1, z), Cell::Air);
            }
        }
        for x in 0..=8 {
            world.cells.insert((x, 0, 0), Cell::Air);
        }
        world
            .cells
            .insert((0, 0, 0), Cell::Fluid(fluid(Kind::Lava, 0)));
        world
    };
    let walk = |world: &mut ContactWorld| {
        let mut frontier = vec![((0, 0, 0), fluid(Kind::Lava, 0))];
        let mut spread: HashMap<Pos, u8> = HashMap::new();
        for _ in 0..64 {
            let Some((p, f)) = frontier.pop() else { break };
            let plan = tick(world, p, Kind::Lava, f.source(), false).unwrap();
            for (q, cell) in plan.writes {
                let Cell::Fluid(next) = cell else { continue };
                if spread.insert(q, next.level).is_none() {
                    world.cells.insert(q, cell);
                    frontier.push((q, next));
                }
            }
        }
        spread
    };

    // `ultra_warm: true` on protocol index 0: water's reach, one level per step.
    let mut warm = channel(true, 0);
    let spread = walk(&mut warm);
    assert_eq!(spread.len(), 7, "ultrawarm lava reaches 7: {spread:?}");
    for x in 1..=7 {
        assert_eq!(
            spread.get(&(x, 0, 0)),
            Some(&(x as u8)),
            "ultrawarm level at distance {x}: {spread:?}"
        );
    }

    // `ultra_warm: false` on protocol index -1: the Overworld reach, two levels per step.
    let mut cold = channel(false, -1);
    let spread = walk(&mut cold);
    assert_eq!(spread.len(), 3, "non-ultrawarm lava reaches 3: {spread:?}");
    for (x, level) in [(1u8, 2u8), (2, 4), (3, 6)] {
        assert_eq!(
            spread.get(&(x as i32, 0, 0)),
            Some(&level),
            "cold level at distance {x}: {spread:?}"
        );
    }

    // `None` is the only fallback: the built-in row of the protocol index, which resolves
    // the Nether and nothing else. Answering `None` from a dimension-aware reader is the
    // defect this test rules out for the fact-keyed path.
    let mut unknown = ContactWorld::new(-1);
    unknown
        .cells
        .insert((0, -1, 0), Cell::Solid);
    unknown
        .cells
        .insert((0, 0, 0), Cell::Fluid(fluid(Kind::Lava, 0)));
    let plan = tick(&mut unknown, (0, 0, 0), Kind::Lava, true, false).unwrap();
    assert!(
        plan.writes
            .contains(&((1, 0, 0), Cell::Fluid(fluid(Kind::Lava, 1)))),
        "a reader with no dimension type falls back to the -1 row: {:?}",
        plan.writes
    );
}

/// `getSlopeFindDistance` is the third ultrawarm-keyed number: 4 in an ultrawarm dimension
/// (the distant downhill route is found, so the four directions no longer tie) and 2
/// elsewhere (they tie and all of them spread). Keyed on the fact, the pair holds whatever
/// protocol index the dimension type collapsed onto.
#[test]
fn ultra_warm_switches_the_slope_find_distance() {
    for (ultra_warm, dim, writes_west) in [(true, 0, false), (false, -1, true)] {
        let mut world = ContactWorld::new(dim).warm(ultra_warm);
        world.cells = open_floor();
        world
            .cells
            .insert((0, 0, 0), Cell::Fluid(fluid(Kind::Lava, 0)));
        for x in [-1, 1, 2, 3, 4] {
            world.cells.insert((x, 0, 0), Cell::Air);
        }
        // The only drop in reach: four blocks east, one block down.
        world.cells.insert((4, -1, 0), Cell::Air);
        let plan = tick(&mut world, (0, 0, 0), Kind::Lava, true, false).unwrap();
        assert_eq!(
            plan.writes.iter().any(|(pos, _)| *pos == (-1, 0, 0)),
            writes_west,
            "ultra_warm {ultra_warm} at dim {dim}: {:?}",
            plan.writes
        );
        assert!(plan.writes.contains(&(
            (1, 0, 0),
            Cell::Fluid(fluid(Kind::Lava, lava_drop_off(ultra_warm)))
        )));
    }
}

/// `FlowingFluid.spread` reaches the cell below through `canSpreadTo(..., Direction.DOWN,
/// ...)`, which refuses only a *source* of the same fluid: a flowing cell below is a valid
/// target and `spreadTo` writes the computed falling state over it. That is how a half-filled
/// hole under a source becomes a cascade, and why the side spread in the same tick is gated
/// on three source neighbours rather than on the source's own reach.
#[test]
fn a_flowing_cell_below_a_source_is_rewritten_as_falling_water() {
    let mut fixture = fixture_with_floor(fluid(Kind::Water, 0));
    fixture
        .0
        .insert((0, -1, 0), Some(Cell::Fluid(fluid(Kind::Water, 1))));
    let plan = tick(&mut fixture, (0, 0, 0), Kind::Water, true, true).unwrap();
    assert_eq!(
        plan.writes,
        vec![((0, -1, 0), Cell::Fluid(fluid(Kind::Water, 8)))],
        "the flowing cell below takes the falling state and nothing spreads sideways"
    );

    // A source below is already the full column: `isSourceBlockOfThisType` refuses the fall,
    // so `spread` takes the `spreadToSides` arm instead and writes nothing here.
    let mut full = fixture_with_floor(fluid(Kind::Water, 0));
    full.0
        .insert((0, -1, 0), Some(Cell::Fluid(fluid(Kind::Water, 0))));
    let plan = tick(&mut full, (0, 0, 0), Kind::Water, true, true).unwrap();
    assert!(plan.writes.is_empty(), "{:?}", plan.writes);
}

/// `getSpread` collects into an `EnumMap<Direction, FluidState>` and `spreadToSides` applies it
/// in `entrySet()` order — direction ordinals DOWN, UP, NORTH, SOUTH, WEST, EAST — not in the
/// `Direction.Plane.HORIZONTAL` array order the candidates were gathered in.
#[test]
fn side_spread_writes_in_enum_map_direction_order() {
    let mut fixture = fixture_with_floor(fluid(Kind::Water, 0));
    for p in [(0, 0, -1), (1, 0, 0), (0, 0, 1), (-1, 0, 0)] {
        fixture.0.insert(p, Some(Cell::Air));
    }
    let plan = tick(&mut fixture, (0, 0, 0), Kind::Water, true, true).unwrap();
    let positions: Vec<Pos> = plan.writes.iter().map(|(p, _)| *p).collect();
    assert_eq!(
        positions,
        vec![(0, 0, -1), (0, 0, 1), (-1, 0, 0), (1, 0, 0)],
        "north, south, west, east"
    );
    assert!(plan
        .writes
        .iter()
        .all(|(_, cell)| *cell == Cell::Fluid(fluid(Kind::Water, 1))));
}

/// Neighbour generation is Java `int` arithmetic: a position one step off
/// the i32 edge wraps to the other edge instead of panicking.
#[test]
fn bughunt_root_neighbour_math_wraps_at_i32_edges() {
    let _guard = crate::world_guard();
    struct OpenWorld(HashMap<Pos, Cell>);
    impl Reader for OpenWorld {
        type Error = Pos;
        fn cell(&mut self, p: Pos) -> Result<Cell, Pos> {
            Ok(self.0.get(&p).copied().unwrap_or(Cell::Air))
        }
        fn unsupported_contact(&mut self, p: Pos) -> Pos {
            p
        }
    }
    let world = |p: Pos, below: Pos, kind| {
        OpenWorld(HashMap::from([
            (p, Cell::Fluid(fluid(kind, 0))),
            (below, Cell::Solid),
        ]))
    };
    // A horizontal step off each X/Z edge lands on the wrapped neighbour.
    for (p, wrapped) in [
        ((i32::MIN, 0, 0), (i32::MAX, 0, 0)),
        ((i32::MAX, 0, 0), (i32::MIN, 0, 0)),
        ((0, 0, i32::MIN), (0, 0, i32::MAX)),
        ((0, 0, i32::MAX), (0, 0, i32::MIN)),
    ] {
        let mut w = world(p, (p.0, -1, p.2), Kind::Water);
        let plan = tick(&mut w, p, Kind::Water, true, true).unwrap();
        assert!(plan.writes.iter().any(|(w, _)| *w == wrapped), "{p:?}");
    }
    // The below/above lookups wrap at the Y edges the same way.
    for (p, kind) in [
        ((0, i32::MIN, 0), Kind::Water),
        ((0, i32::MAX, 0), Kind::Lava),
    ] {
        let mut w = world(p, (0, p.1.wrapping_sub(1), 0), kind);
        tick(&mut w, p, kind, true, true).unwrap();
    }
}

/// `LiquidBlock.shouldSpreadLiquid`'s basalt arm: lava whose block below is
/// `minecraft:soul_soil` and whose visited cell is `minecraft:blue_ice` becomes
/// `minecraft:basalt` at the lava's own position. The arm does not care whether the
/// lava is a source — only the water arm splits on that — so both levels answer
/// basalt.
#[test]
fn lava_on_soul_soil_touching_blue_ice_becomes_basalt() {
    for level in [0, 3] {
        for ice in [(1, 0, 0), (0, 1, 0), (0, 0, -1), (0, 0, 1), (-1, 0, 0)] {
            let mut world = ContactWorld::new(-1);
            world
                .cells
                .insert((0, 0, 0), Cell::Fluid(fluid(Kind::Lava, level)));
            world.contacts.insert((0, -1, 0), Contact::SoulSoil);
            world.contacts.insert(ice, Contact::BlueIce);
            let plan = tick(&mut world, (0, 0, 0), Kind::Lava, level == 0, false).unwrap();
            assert_eq!(
                plan.solidifications,
                vec![((0, 0, 0), Solidification::Basalt)],
                "lava level {level} over soul soil beside blue ice at {ice:?}"
            );
            assert!(plan.writes.is_empty(), "{:?}", plan.writes);
        }
    }
    // Both halves are required: blue ice under plain stone is not basalt, and soul
    // soil with no blue ice in reach is not either.
    let mut no_soil = ContactWorld::new(-1);
    no_soil
        .cells
        .insert((0, 0, 0), Cell::Fluid(fluid(Kind::Lava, 0)));
    no_soil.contacts.insert((1, 0, 0), Contact::BlueIce);
    let plan = tick(&mut no_soil, (0, 0, 0), Kind::Lava, true, false).unwrap();
    assert!(plan.solidifications.is_empty());
    let mut no_ice = ContactWorld::new(-1);
    no_ice
        .cells
        .insert((0, 0, 0), Cell::Fluid(fluid(Kind::Lava, 0)));
    no_ice.contacts.insert((0, -1, 0), Contact::SoulSoil);
    let plan = tick(&mut no_ice, (0, 0, 0), Kind::Lava, true, false).unwrap();
    assert!(plan.solidifications.is_empty());
    // A reader with no block vocabulary cannot produce basalt at all, which is the
    // fail-closed answer rather than a guessed one.
    let mut fluid_only = fixture_with_floor(fluid(Kind::Lava, 0));
    let plan = tick(&mut fluid_only, (0, 0, 0), Kind::Lava, true, false).unwrap();
    assert!(plan.solidifications.is_empty());
}

/// The water test runs before the blue-ice test inside the *same* iteration, so the
/// direction order decides a scene where both are present: water at UP wins because
/// UP comes first, while blue ice at UP wins over water at NORTH.
#[test]
fn should_spread_liquid_tests_water_before_blue_ice_per_direction() {
    let mut water_first = ContactWorld::new(-1);
    water_first
        .cells
        .insert((0, 0, 0), Cell::Fluid(fluid(Kind::Lava, 0)));
    water_first
        .cells
        .insert((0, 1, 0), Cell::Fluid(fluid(Kind::Water, 0)));
    water_first.contacts.insert((0, -1, 0), Contact::SoulSoil);
    water_first.contacts.insert((0, 0, -1), Contact::BlueIce);
    let plan = tick(&mut water_first, (0, 0, 0), Kind::Lava, true, false).unwrap();
    assert_eq!(
        plan.solidifications,
        vec![((0, 0, 0), Solidification::Obsidian)]
    );

    let mut ice_first = ContactWorld::new(-1);
    ice_first
        .cells
        .insert((0, 0, 0), Cell::Fluid(fluid(Kind::Lava, 0)));
    ice_first
        .cells
        .insert((0, 0, -1), Cell::Fluid(fluid(Kind::Water, 0)));
    ice_first.contacts.insert((0, -1, 0), Contact::SoulSoil);
    ice_first.contacts.insert((0, 1, 0), Contact::BlueIce);
    let plan = tick(&mut ice_first, (0, 0, 0), Kind::Lava, true, false).unwrap();
    assert_eq!(
        plan.solidifications,
        vec![((0, 0, 0), Solidification::Basalt)]
    );
}

/// `SpongeBlock.removeWaterBreadthFirstSearch` absorbs inside `MAX_COUNT + 1` = 65
/// accepted cells, and the sponge's own cell is one of them, so a tank deep enough
/// to fill the budget yields 64 water cells. The walk allocates nothing while doing
/// it.
#[test]
fn a_sponge_absorbs_within_vanillas_sixty_five_cell_budget() {
    let mut world = ContactWorld::new(0);
    for x in -2..=2 {
        for y in -2..=2 {
            for z in -2..=2 {
                if (x, y, z) != (0, 0, 0) {
                    world
                        .cells
                        .insert((x, y, z), Cell::Fluid(fluid(Kind::Water, 0)));
                }
            }
        }
    }
    let absorbed = sponge_absorb_water(&mut world, (0, 0, 0)).unwrap();
    assert_eq!(SPONGE_MAX_CELLS, 65, "MAX_COUNT + 1");
    assert_eq!(
        absorbed.len(),
        SPONGE_MAX_CELLS - 1,
        "the sponge's own cell spends one of the 65 accepted cells"
    );
    let mut unique = absorbed.to_vec();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), absorbed.len(), "a cell is absorbed once");
    assert_eq!(
        absorbed[0],
        (0, -1, 0),
        "DOWN is the first direction vanilla drains"
    );
}

/// The depth cap is `MAX_DEPTH = 6` and it gates *expansion*: a cell six steps out is
/// absorbed, the cell seven steps out is never reached.
#[test]
fn a_sponge_reaches_six_cells_and_no_further() {
    let mut world = ContactWorld::new(0);
    for x in 1..=8 {
        world
            .cells
            .insert((x, 0, 0), Cell::Fluid(fluid(Kind::Water, 0)));
    }
    let absorbed = sponge_absorb_water(&mut world, (0, 0, 0)).unwrap();
    assert_eq!(
        absorbed.to_vec(),
        (1..=6).map(|x| (x, 0, 0)).collect::<Vec<Pos>>(),
        "depth {} stops the walk",
        SPONGE_MAX_DEPTH
    );
    assert_eq!(SPONGE_MAX_DEPTH, 6);
}

/// No water in reach: nothing absorbed, nothing allocated — the queue and the result
/// are fixed arrays. Flowing water is absorbed like a source (vanilla asks
/// `FluidTags.WATER`), lava is not.
#[test]
fn a_sponge_in_dry_air_absorbs_nothing_and_ignores_lava() {
    let mut dry = ContactWorld::new(0);
    dry.cells.insert((3, 0, 0), Cell::Solid);
    assert!(sponge_absorb_water(&mut dry, (0, 0, 0)).unwrap().is_empty());

    let mut world = ContactWorld::new(0);
    world
        .cells
        .insert((1, 0, 0), Cell::Fluid(fluid(Kind::Water, 5)));
    world
        .cells
        .insert((2, 0, 0), Cell::Fluid(fluid(Kind::Water, 8)));
    world
        .cells
        .insert((-1, 0, 0), Cell::Fluid(fluid(Kind::Lava, 0)));
    let absorbed = sponge_absorb_water(&mut world, (0, 0, 0)).unwrap();
    assert_eq!(absorbed.to_vec(), vec![(1, 0, 0), (2, 0, 0)]);
}

/// `BubbleColumnBlock.getColumnState`: `minecraft:soul_sand` drags up,
/// `minecraft:magma_block` drags down, every other base is the water fallback.
#[test]
fn bubble_column_state_classifies_soul_sand_up_and_magma_down() {
    assert_eq!(bubble_column_state(Contact::SoulSand), Column::Up);
    assert_eq!(bubble_column_state(Contact::MagmaBlock), Column::Down);
    assert_eq!(bubble_column_state(Contact::Other), Column::Water);
    assert_eq!(bubble_column_state(Contact::SoulSoil), Column::Water);
    assert_eq!(bubble_column_state(Contact::BlueIce), Column::Water);
}

/// `BubbleColumnBlock.updateColumn`: the column takes its drag from the base below,
/// overwrites every full water source above it with that column state, keeps going
/// through an existing bubble column, and stops at flowing water or air.
#[test]
fn bubble_column_fills_water_sources_upward_and_stops_at_a_gap() {
    let mut world = ContactWorld::new(0);
    world.contacts.insert((0, 0, 0), Contact::SoulSand);
    world
        .cells
        .insert((0, 1, 0), Cell::Fluid(fluid(Kind::Water, 0)));
    world
        .cells
        .insert((0, 2, 0), Cell::Fluid(fluid(Kind::Water, 0)));
    world.contacts.insert((0, 3, 0), Contact::BubbleColumn);
    let mut out = Vec::new();
    let column = bubble_column_update(&mut world, (0, 1, 0), &mut out).unwrap();
    assert_eq!(column, Some(Column::Up));
    assert_eq!(out, vec![(0, 1, 0), (0, 2, 0), (0, 3, 0)]);
    // Air above the column ends the walk.
    assert!(!out.contains(&(0, 4, 0)));

    // A magma base drags the other way.
    world.contacts.insert((0, 0, 0), Contact::MagmaBlock);
    let column = bubble_column_update(&mut world, (0, 1, 0), &mut out).unwrap();
    assert_eq!(column, Some(Column::Down));

    // A base that is neither keeps vanilla's water fallback.
    world.contacts.insert((0, 0, 0), Contact::Other);
    let column = bubble_column_update(&mut world, (0, 1, 0), &mut out).unwrap();
    assert_eq!(column, Some(Column::Water));

    // Flowing water is not `canBePlacedIn`, so the column stops below it.
    world.contacts.insert((0, 0, 0), Contact::SoulSand);
    world
        .cells
        .insert((0, 2, 0), Cell::Fluid(fluid(Kind::Water, 8)));
    let column = bubble_column_update(&mut world, (0, 1, 0), &mut out).unwrap();
    assert_eq!(column, Some(Column::Up));
    assert_eq!(out, vec![(0, 1, 0)]);

    // `updateColumn` returns early when its own cell cannot hold a column, and the
    // scratch list is left empty rather than stale.
    let column = bubble_column_update(&mut world, (0, 4, 0), &mut out).unwrap();
    assert_eq!(column, None);
    assert!(out.is_empty());
}

/// A world a mod loader fills: [`LiquidCell`]s, so a modded fluid keeps its registry id,
/// and the registry name of whatever sits in a cell, which is what a spec's contact table
/// is matched against.
struct ModWorld {
    cells: HashMap<Pos, LiquidCell>,
    names: HashMap<Pos, String>,
    dim: i32,
}

impl ModWorld {
    fn new(dim: i32) -> Self {
        Self {
            cells: HashMap::new(),
            names: HashMap::new(),
            dim,
        }
    }

    /// A stone floor with stone above it and open sky over that, the scene every spread
    /// test in this module starts from. A channel has to be opened explicitly, exactly as
    /// the vanilla fixtures do it.
    fn with_floor(radius: i32, dim: i32) -> Self {
        let mut world = Self::new(dim);
        for x in -radius..=radius {
            for z in -radius..=radius {
                world.put((x, -1, z), LiquidCell::Solid);
                world.put((x, 0, z), LiquidCell::Solid);
                world.put((x, 1, z), LiquidCell::Air);
            }
        }
        world
    }

    fn put(&mut self, pos: Pos, cell: LiquidCell) {
        self.cells.insert(pos, cell);
    }

    fn name(&mut self, pos: Pos, name: &str) {
        self.names.insert(pos, name.to_string());
    }

    fn custom(id: u16, level: u8) -> LiquidCell {
        LiquidCell::Fluid {
            liquid: Liquid::Custom(id),
            level,
        }
    }
}

impl Reader for ModWorld {
    type Error = Pos;
    fn cell(&mut self, pos: Pos) -> Result<Cell, Pos> {
        Ok(match self.fluid_cell(pos)? {
            LiquidCell::Air => Cell::Air,
            LiquidCell::Solid => Cell::Solid,
            LiquidCell::Passable => Cell::Passable,
            LiquidCell::Fluid {
                liquid: Liquid::Vanilla(kind),
                level,
            } => Cell::Fluid(fluid(kind, level)),
            // A modded fluid has no vanilla `Cell`: the custom tick reads `fluid_cell`.
            LiquidCell::Fluid {
                liquid: Liquid::Custom(_),
                ..
            } => Cell::Air,
        })
    }
    fn fluid_cell(&mut self, pos: Pos) -> Result<LiquidCell, Pos> {
        Ok(self.cells.get(&pos).copied().unwrap_or(LiquidCell::Air))
    }
    fn name_at(&mut self, pos: Pos) -> Result<Option<String>, Pos> {
        Ok(self.names.get(&pos).cloned())
    }
    fn unsupported_contact(&mut self, pos: Pos) -> Pos {
        pos
    }
    fn dim(&self) -> i32 {
        self.dim
    }
}

/// The registry starts parked, so an engine with no loader answers every modded-fluid
/// lookup from one relaxed load, and the vanilla kinds keep the delays they always had.
///
/// These assertions are off the production functions, not off a restatement of them: a
/// registration that armed the gate at startup would show up here as an armed registry.
#[test]
fn custom_fluid_registry_starts_parked_and_leaves_vanilla_kinds_alone() {
    let _guard = crate::world_guard();
    clear_custom_fluids();
    assert!(
        !custom_fluids().is_armed(),
        "a fresh process registers no modded fluid"
    );
    assert_eq!(custom_fluid_spec(0), None);
    assert_eq!(custom_fluid_by_name("mymod:molten_glass"), None);
    assert_eq!(custom_fluid_tick_delay(0, -1), None);
    assert_eq!(fluid_tick_delay_for_dim(Kind::Water, 0), 5);
    assert_eq!(fluid_tick_delay_for_dim(Kind::Lava, -1), 10);
    assert_eq!(fluid_tick_delay_for_dim(Kind::Lava, 0), 30);
    // Vanilla water still flows through the same entry point while the gate is parked.
    let mut world = ModWorld::with_floor(2, 0);
    world.put((1, 0, 0), LiquidCell::Air);
    world.put(
        (0, 0, 0),
        LiquidCell::Fluid {
            liquid: Liquid::Vanilla(Kind::Water),
            level: 0,
        },
    );
    let plan = tick(&mut world, (0, 0, 0), Kind::Water, true, true).unwrap();
    assert!(plan
        .writes
        .contains(&((1, 0, 0), Cell::Fluid(fluid(Kind::Water, 1)))));
}

/// A registered viscous fluid — a 40-tick delay, a 2-level drop-off, and a contact table
/// that turns it into glass against water — flows through the same machine vanilla water
/// does, with the physics its spec declares.
#[test]
fn a_registered_viscous_fluid_flows_with_its_own_physics_and_contact_table() {
    let _guard = crate::world_guard();
    clear_custom_fluids();
    let mut spec = FluidTypeSpec::new("mymod:molten_glass");
    spec.tick_delay = 40;
    spec.ultrawarm_tick_delay = 15;
    spec.drop_off = 2;
    spec.ultrawarm_drop_off = 1;
    spec.contact_reactions.push(FluidContactReaction::new(
        "minecraft:water",
        "minecraft:glass",
        "minecraft:glass_pane",
    ));
    let id = register_custom_fluid(spec).expect("a valid spec registers");
    assert!(custom_fluids().is_armed());
    assert_eq!(custom_fluid_by_name("mymod:molten_glass"), Some(id));
    let stored = custom_fluid_spec(id).expect("registered");
    assert_eq!(stored.id, "mymod:molten_glass");
    assert_eq!(stored.drop_off_for_dim(0), 2);
    assert_eq!(stored.drop_off_for_dim(-1), 1);
    assert_eq!(custom_fluid_tick_delay(id, 0), Some(40));
    assert_eq!(custom_fluid_tick_delay(id, -1), Some(15));
    // Append-only: the same name keeps the id it already owns.
    assert_eq!(
        register_custom_fluid(FluidTypeSpec::new("mymod:molten_glass")),
        Some(id)
    );

    // A source on a floor spreads at its own drop-off: 8 - 2 = 6, so a neighbour is level
    // 2, where vanilla water writes level 1.
    let channel = [(0, 0, -1), (1, 0, 0), (0, 0, 1), (-1, 0, 0)];
    let mut world = ModWorld::with_floor(4, 0);
    for pos in channel {
        world.put(pos, LiquidCell::Air);
    }
    world.put((0, 0, 0), ModWorld::custom(id, 0));
    let plan = tick_custom_fluid(&mut world, (0, 0, 0), id, true).expect("tick");
    assert_eq!(plan.updated_self, None);
    assert!(
        plan.solidifications.is_empty(),
        "{:?}",
        plan.solidifications
    );
    for pos in channel {
        assert!(
            plan.writes.contains(&(pos, ModWorld::custom(id, 2))),
            "{pos:?} takes the 2-level drop-off: {:?}",
            plan.writes
        );
    }
    // The same scene under vanilla water writes level 1, so the difference is the spec's.
    let mut water = ModWorld::with_floor(4, 0);
    for pos in channel {
        water.put(pos, LiquidCell::Air);
    }
    water.put(
        (0, 0, 0),
        LiquidCell::Fluid {
            liquid: Liquid::Vanilla(Kind::Water),
            level: 0,
        },
    );
    let plan = tick(&mut water, (0, 0, 0), Kind::Water, true, true).unwrap();
    assert!(plan
        .writes
        .contains(&((1, 0, 0), Cell::Fluid(fluid(Kind::Water, 1)))));

    // The contact table, not a hardcoded kind: water above the source solidifies it into
    // the spec's `source_result`.
    let mut contact = ModWorld::with_floor(2, 0);
    contact.put((0, 0, 0), ModWorld::custom(id, 0));
    contact.put(
        (0, 1, 0),
        LiquidCell::Fluid {
            liquid: Liquid::Vanilla(Kind::Water),
            level: 0,
        },
    );
    contact.name((0, 1, 0), "minecraft:water");
    let plan = tick_custom_fluid(&mut contact, (0, 0, 0), id, true).expect("tick");
    assert_eq!(
        plan.solidifications,
        vec![CustomSolidification {
            pos: (0, 0, 0),
            block: "minecraft:glass".to_string(),
            fluid_was_source: true,
        }]
    );
    assert!(plan.writes.is_empty(), "{:?}", plan.writes);

    // A flowing cell of the same fluid uses the flowing result.
    let mut flowing = ModWorld::with_floor(2, 0);
    flowing.put((0, 0, 0), ModWorld::custom(id, 3));
    flowing.put(
        (1, 0, 0),
        LiquidCell::Fluid {
            liquid: Liquid::Vanilla(Kind::Water),
            level: 0,
        },
    );
    flowing.name((1, 0, 0), "minecraft:water");
    let plan = tick_custom_fluid(&mut flowing, (0, 0, 0), id, false).expect("tick");
    assert_eq!(
        plan.solidifications,
        vec![CustomSolidification {
            pos: (0, 0, 0),
            block: "minecraft:glass_pane".to_string(),
            fluid_was_source: false,
        }]
    );

    // An id nothing registered flows nowhere, and the registered one still does.
    let mut unregistered = ModWorld::with_floor(2, 0);
    unregistered.put((0, 0, 0), ModWorld::custom(id, 0));
    assert_eq!(
        tick_custom_fluid(&mut unregistered, (0, 0, 0), id + 1, true).expect("tick"),
        CustomPlan::default()
    );

    clear_custom_fluids();
    assert!(!custom_fluids().is_armed());
}

/// Registration refuses what the machine could not run — a name that is not a resource
/// location, a reaction naming one — and clamps the numeric fields into the ranges
/// `FlowingFluid` defines rather than trusting a loader's spelling of them.
#[test]
fn custom_fluid_registration_clamps_ranges_and_refuses_unusable_names() {
    let _guard = crate::world_guard();
    clear_custom_fluids();
    assert_eq!(
        register_custom_fluid(FluidTypeSpec::new("Not A Fluid")),
        None
    );
    let mut unclamped = FluidTypeSpec::new("mymod:brine");
    unclamped.drop_off = 0;
    unclamped.ultrawarm_drop_off = 200;
    unclamped.slope_distance = 0;
    unclamped.ultrawarm_slope_distance = 9;
    unclamped.tick_delay = 0;
    let id = register_custom_fluid(unclamped).expect("registered");
    let stored = custom_fluid_spec(id).expect("registered");
    assert_eq!(stored.drop_off_for_dim(0), 1);
    assert_eq!(stored.drop_off_for_dim(-1), 7);
    assert_eq!(stored.slope_distance_for_dim(0), 1);
    assert_eq!(stored.slope_distance_for_dim(-1), 4);
    assert_eq!(custom_fluid_tick_delay(id, 0), Some(1));
    // A reaction has to name something `Reader::name_at` could answer.
    let mut bad_rule = FluidTypeSpec::new("mymod:sludge");
    bad_rule.contact_reactions.push(FluidContactReaction::new(
        "Not A Fluid",
        "minecraft:stone",
        "minecraft:cobblestone",
    ));
    assert_eq!(register_custom_fluid(bad_rule), None);
    assert_eq!(custom_fluid_by_name("mymod:sludge"), None);
    // Names are canonicalised, so a loader's stray whitespace is the same registration.
    assert_eq!(custom_fluid_by_name("  mymod:brine  "), Some(id));
    clear_custom_fluids();
    assert!(!custom_fluids().is_armed());
}

#[test]
fn downward_lava_water_solidification_respects_wall_and_spreads_sides_with_three_sources() {
    // Case A: a closed DOWN face between lava above and water below stops
    // downward solidification (`FlowingFluid.spread` `canSpreadTo` gate)
    // and routes the source lava into horizontal spread instead.
    let mut blocked_cells = open_floor();
    blocked_cells.insert((0, 0, 0), Cell::Fluid(fluid(Kind::Water, 0)));
    blocked_cells.insert((0, 1, 0), Cell::Fluid(fluid(Kind::Lava, 0)));
    let mut blocked = WallWorld::new(blocked_cells);
    blocked.close((0, 1, 0), (0, -1, 0));
    let blocked_plan = tick(&mut blocked, (0, 1, 0), Kind::Lava, true, false).unwrap();
    assert!(blocked_plan.solidifications.is_empty());
    assert!(!blocked_plan.writes.is_empty());

    // Case B: with an open DOWN face and >= 3 horizontal same-fluid
    // sources, lava both solidifies water below into stone and spreads
    // horizontally (`FlowingFluid.spread` `epc.a` offsets 69-102).
    let mut open_cells = open_floor();
    open_cells.insert((0, 0, 0), Cell::Fluid(fluid(Kind::Water, 0)));
    open_cells.insert((0, 1, 0), Cell::Fluid(fluid(Kind::Lava, 0)));
    open_cells.insert((1, 1, 0), Cell::Fluid(fluid(Kind::Lava, 0)));
    open_cells.insert((-1, 1, 0), Cell::Fluid(fluid(Kind::Lava, 0)));
    open_cells.insert((0, 1, 1), Cell::Fluid(fluid(Kind::Lava, 0)));
    let mut open = WallWorld::new(open_cells);
    let open_plan = tick(&mut open, (0, 1, 0), Kind::Lava, true, false).unwrap();
    assert_eq!(
        open_plan.solidifications,
        vec![((0, 0, 0), Solidification::Stone)]
    );
    assert!(open_plan.writes.iter().any(|(pos, _)| *pos == (0, 1, -1)));
}
