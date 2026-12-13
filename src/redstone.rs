// R7 GP-3: Redstone signal evaluation and scheduled updates.
// Reference: Mojang 1.21.1 server jar (SHA-1 59353fb40c36d304f2035d51e7d6e6baa98dc05c),
// SignalGetter, RedStoneWireBlock, RedstoneTorchBlock, DiodeBlock and their subclasses.

use std::cmp::Reverse;
use std::collections::{BTreeSet as RsBTreeSet, VecDeque};

include!("redstone_world.rs");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)] // Vanilla face indices.
enum RsDir {
    Down,
    Up,
    North,
    South,
    West,
    East,
}

#[derive(Clone, Copy, Debug)]
struct RsDirDescriptor {
    offset: (i32, i32, i32),
    opposite: RsDir,
    horizontal_cw: RsDir,
    horizontal_ccw: RsDir,
    axis: RsAxis,
}

impl RsDirDescriptor {
    const fn new(
        offset: (i32, i32, i32),
        opposite: RsDir,
        horizontal_cw: RsDir,
        horizontal_ccw: RsDir,
        axis: RsAxis,
    ) -> Self {
        Self {
            offset,
            opposite,
            horizontal_cw,
            horizontal_ccw,
            axis,
        }
    }
}

const RS_DIR_DESCRIPTORS: [RsDirDescriptor; 6] = [
    RsDirDescriptor::new((0, -1, 0), RsDir::Up, RsDir::Down, RsDir::Down, RsAxis::Y),
    RsDirDescriptor::new((0, 1, 0), RsDir::Down, RsDir::Up, RsDir::Up, RsAxis::Y),
    RsDirDescriptor::new((0, 0, -1), RsDir::South, RsDir::East, RsDir::West, RsAxis::Z),
    RsDirDescriptor::new((0, 0, 1), RsDir::North, RsDir::West, RsDir::East, RsAxis::Z),
    RsDirDescriptor::new((-1, 0, 0), RsDir::East, RsDir::North, RsDir::South, RsAxis::X),
    RsDirDescriptor::new((1, 0, 0), RsDir::West, RsDir::South, RsDir::North, RsAxis::X),
];

impl RsDir {
    const ALL: [Self; 6] = [
        Self::Down,
        Self::Up,
        Self::North,
        Self::South,
        Self::West,
        Self::East,
    ];
    const HORIZONTAL: [Self; 4] = [Self::North, Self::South, Self::West, Self::East];

    fn descriptor(self) -> &'static RsDirDescriptor {
        &RS_DIR_DESCRIPTORS[self as usize]
    }

    fn offset(self) -> (i32, i32, i32) {
        self.descriptor().offset
    }

    fn opposite(self) -> Self {
        self.descriptor().opposite
    }

    fn left(self) -> Self {
        self.descriptor().horizontal_ccw
    }

    fn right(self) -> Self {
        self.descriptor().horizontal_cw
    }

    fn horizontal_index(self) -> Option<usize> {
        Self::HORIZONTAL.iter().position(|&dir| dir == self)
    }

    fn axis(self) -> RsAxis {
        self.descriptor().axis
    }

    fn from_property(value: &str) -> Option<Self> {
        Some(match value {
            "down" => Self::Down,
            "up" => Self::Up,
            "north" => Self::North,
            "south" => Self::South,
            "west" => Self::West,
            "east" => Self::East,
            _ => return None,
        })
    }

    fn property(self) -> &'static str {
        match self {
            Self::Down => "down",
            Self::Up => "up",
            Self::North => "north",
            Self::South => "south",
            Self::West => "west",
            Self::East => "east",
        }
    }
}

/// Vanilla `CollectingNeighborUpdater.UPDATE_ORDER`; the notification order
/// determines `subTickOrder` when several neighboring devices schedule work.
const RS_NEIGHBOR_UPDATE_ORDER: [RsDir; 6] = [
    RsDir::West,
    RsDir::East,
    RsDir::Down,
    RsDir::Up,
    RsDir::North,
    RsDir::South,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct RsPos(i32, i32, i32);

impl RsPos {
    fn relative(self, dir: RsDir) -> Self {
        let (dx, dy, dz) = dir.offset();
        Self(self.0 + dx, self.1 + dy, self.2 + dz)
    }

    fn steps(self, dir: RsDir, count: i32) -> Self {
        let (dx, dy, dz) = dir.offset();
        Self(
            self.0 + dx * count,
            self.1 + dy * count,
            self.2 + dz * count,
        )
    }

    fn above(self) -> Self {
        self.relative(RsDir::Up)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RsAxis {
    X,
    Y,
    Z,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RsWireConnection {
    None,
    Side,
    Up,
}

impl RsWireConnection {
    fn from_property(value: &str) -> Option<Self> {
        Some(match value {
            "none" => Self::None,
            "side" => Self::Side,
            "up" => Self::Up,
            _ => return None,
        })
    }

    fn property(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Side => "side",
            Self::Up => "up",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RedStoneWireBlock {
    power: u8,
    // Indexed by RsDir::HORIZONTAL. An isolated wire can retain its dot or cross shape.
    connections: [RsWireConnection; 4],
}

impl Default for RedStoneWireBlock {
    fn default() -> Self {
        Self {
            power: 0,
            connections: [RsWireConnection::Side; 4],
        }
    }
}

impl RedStoneWireBlock {
    fn signal(self, toward: RsDir) -> u8 {
        if toward == RsDir::Down
            || toward
                .horizontal_index()
                .is_some_and(|index| self.connections[index] != RsWireConnection::None)
        {
            self.power
        } else {
            0
        }
    }

    fn with_connections(self, world: &impl RedstoneWorld, pos: RsPos) -> Self {
        let mut connections = RsDir::HORIZONTAL.map(|dir| rs_wire_connection(world, pos, dir));
        let [north, south, west, east] = connections;
        use RsWireConnection::{None, Side};
        if connections == [None; 4] && self.connections == [None; 4] {
            return Self {
                connections,
                ..self
            };
        }
        if north == None && south == None {
            for connection in &mut connections[2..] {
                if *connection == None {
                    *connection = Side;
                }
            }
        }
        if west == None && east == None {
            for connection in &mut connections[..2] {
                if *connection == None {
                    *connection = Side;
                }
            }
        }
        Self {
            connections,
            ..self
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RedstoneTorchBlock {
    lit: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RedstoneWallTorchBlock {
    // Points away from the attachment face.
    facing: RsDir,
    lit: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RepeaterBlock {
    // Diode facings here point from the rear input toward the front output.
    facing: RsDir,
    delay: u8,
    powered: bool,
    locked: bool,
}

impl RepeaterBlock {
    fn delay_ticks(self) -> u64 {
        2 * u64::from(self.delay.clamp(1, 4))
    }

    fn is_locked(self, world: &impl RedstoneWorld, pos: RsPos) -> bool {
        rs_side_input(world, pos, self.facing, true) != 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RsComparatorMode {
    Compare,
    Subtract,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ComparatorBlock {
    facing: RsDir,
    mode: RsComparatorMode,
    powered: bool,
    // The analog output is runtime data, separate from the `powered` block-state property.
    output: u8,
}

impl ComparatorBlock {
    const DELAY_TICKS: u64 = 2;

    fn evaluate(self, world: &impl RedstoneWorld, pos: RsPos) -> (u8, bool) {
        let rear_pos = pos.relative(self.facing.opposite());
        let mut rear = rs_diode_rear_input(world, pos, self.facing);
        if let Some(analog) = world.container_analog_signal(rear_pos) {
            rear = analog.min(15);
        } else if rear < 15 && world.is_redstone_conductor(rear_pos) {
            let behind = rear_pos.relative(self.facing.opposite());
            if let Some(analog) = world
                .container_analog_signal(behind)
                .max(world.item_frame_signal(behind, self.facing.opposite()))
            {
                rear = analog.min(15);
            }
        }
        let side = rs_side_input(world, pos, self.facing, false);
        let output = match self.mode {
            RsComparatorMode::Compare if rear >= side => rear,
            RsComparatorMode::Compare => 0,
            RsComparatorMode::Subtract => rear.saturating_sub(side),
        };
        let powered =
            rear > side || (rear != 0 && rear == side && self.mode == RsComparatorMode::Compare);
        (output, powered)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RsMountFace {
    Floor,
    Wall,
    Ceiling,
}

impl RsMountFace {
    fn attachment(self, facing: RsDir) -> RsDir {
        match self {
            Self::Floor => RsDir::Down,
            Self::Wall => facing.opposite(),
            Self::Ceiling => RsDir::Up,
        }
    }

    fn from_property(value: &str) -> Option<Self> {
        Some(match value {
            "floor" => Self::Floor,
            "wall" => Self::Wall,
            "ceiling" => Self::Ceiling,
            _ => return None,
        })
    }

    fn property(self) -> &'static str {
        match self {
            Self::Floor => "floor",
            Self::Wall => "wall",
            Self::Ceiling => "ceiling",
        }
    }
}

/// `DoorBlock.HALF` (`DoubleBlockHalf`) — `lower`/`upper`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RsDoorHalf {
    Lower,
    Upper,
}

impl RsDoorHalf {
    fn from_property(value: &str) -> Option<Self> {
        Some(match value {
            "lower" => Self::Lower,
            "upper" => Self::Upper,
            _ => return None,
        })
    }

    fn property(self) -> &'static str {
        match self {
            Self::Lower => "lower",
            Self::Upper => "upper",
        }
    }
}

/// `DoorBlock.HINGE` — `left`/`right`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RsDoorHinge {
    Left,
    Right,
}

impl RsDoorHinge {
    fn from_property(value: &str) -> Option<Self> {
        Some(match value {
            "left" => Self::Left,
            "right" => Self::Right,
            _ => return None,
        })
    }

    fn property(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

/// `TrapDoorBlock.HALF` — `top`/`bottom`; a different value set from the
/// door's `lower`/`upper`, so a separate enum.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RsTrapdoorHalf {
    Top,
    Bottom,
}

impl RsTrapdoorHalf {
    fn from_property(value: &str) -> Option<Self> {
        Some(match value {
            "top" => Self::Top,
            "bottom" => Self::Bottom,
            _ => return None,
        })
    }

    fn property(self) -> &'static str {
        match self {
            Self::Top => "top",
            Self::Bottom => "bottom",
        }
    }
}

/// `BellBlock.ATTACHMENT` — `floor`/`ceiling`/`single_wall`/`double_wall`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RsBellAttachment {
    Floor,
    Ceiling,
    SingleWall,
    DoubleWall,
}

impl RsBellAttachment {
    fn from_property(value: &str) -> Option<Self> {
        Some(match value {
            "floor" => Self::Floor,
            "ceiling" => Self::Ceiling,
            "single_wall" => Self::SingleWall,
            "double_wall" => Self::DoubleWall,
            _ => return None,
        })
    }

    fn property(self) -> &'static str {
        match self {
            Self::Floor => "floor",
            Self::Ceiling => "ceiling",
            Self::SingleWall => "single_wall",
            Self::DoubleWall => "double_wall",
        }
    }
}

/// `PoweredRailBlock.SHAPE` — the six straight/ascending rail shapes shared by
/// `minecraft:powered_rail` and `minecraft:activator_rail`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RsRailShape {
    NorthSouth,
    EastWest,
    AscendingEast,
    AscendingWest,
    AscendingNorth,
    AscendingSouth,
}

impl RsRailShape {
    fn from_property(value: &str) -> Option<Self> {
        Some(match value {
            "north_south" => Self::NorthSouth,
            "east_west" => Self::EastWest,
            "ascending_east" => Self::AscendingEast,
            "ascending_west" => Self::AscendingWest,
            "ascending_north" => Self::AscendingNorth,
            "ascending_south" => Self::AscendingSouth,
            _ => return None,
        })
    }

    fn property(self) -> &'static str {
        match self {
            Self::NorthSouth => "north_south",
            Self::EastWest => "east_west",
            Self::AscendingEast => "ascending_east",
            Self::AscendingWest => "ascending_west",
            Self::AscendingNorth => "ascending_north",
            Self::AscendingSouth => "ascending_south",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum RsBlock {
    #[default]
    Air,
    #[cfg(test)]
    Solid,
    #[cfg(test)]
    Glass,
    #[cfg(test)]
    Container(u8),
    // Keep unmodelled states intact, including their precise 1.21.1 properties.
    RegistryState(u32),
    RedstoneBlock,
    Lever {
        face: RsMountFace,
        facing: RsDir,
        powered: bool,
    },
    Button {
        block_id: u32,
        face: RsMountFace,
        facing: RsDir,
        powered: bool,
    },
    Observer {
        facing: RsDir,
        powered: bool,
    },
    Target {
        power: u8,
    },
    Piston {
        sticky: bool,
        facing: RsDir,
        extended: bool,
    },
    #[cfg(test)]
    Source {
        weak: u8,
        strong: u8,
    },
    Wire(RedStoneWireBlock),
    Torch(RedstoneTorchBlock),
    WallTorch(RedstoneWallTorchBlock),
    Repeater(RepeaterBlock),
    Comparator(ComparatorBlock),
    Lamp {
        lit: bool,
    },
    Hopper {
        enabled: bool,
        facing: RsDir,
    },
    Dispenser {
        triggered: bool,
        facing: RsDir,
    },
    Dropper {
        triggered: bool,
        facing: RsDir,
    },
    DaylightDetector {
        inverted: bool,
        power: u8,
    },
    TripwireHook {
        facing: RsDir,
        attached: bool,
        powered: bool,
    },
    SculkSensor {
        calibrated: bool,
        // The amethyst input side; only meaningful on a calibrated sensor.
        facing: RsDir,
        phase: RsSculkPhase,
        power: u8,
        waterlogged: bool,
    },
    /// `JukeboxBlock`: emits weak signal 15 in all directions while playing a
    /// song (`JukeboxBlock.isSignalSource` / `getSignal`).
    Jukebox {
        playing: bool,
    },
    /// `BasePressurePlateBlock` / `WeightedPressurePlateBlock`: the state's own
    /// `getSignalForState` reading — 15 while a wooden/stone plate is
    /// `POWERED`, and the entity weight (`0..=15`) a weighted plate stores in
    /// its `POWER` property. The material is not part of the signal shape; the
    /// host owns the plate's own tick (`checkPressed` -> `setSignalForState`).
    PressurePlate {
        power: u8,
    },
    /// `DetectorRailBlock`: `POWERED` reads 15. The rail's `SHAPE` is not part
    /// of the signal, so this view is read-only (see `state_from_rs_block`).
    DetectorRail {
        powered: bool,
    },
    /// `LightningRodBlock`: a struck rod is `POWERED` for the 8 game ticks its
    /// own tick counts down, `FACING` is the side it is attached to, and
    /// `WATERLOGGED` tracks fluid occupancy for full registry round-trips.
    LightningRod {
        powered: bool,
        facing: RsDir,
        waterlogged: bool,
    },
    /// `DoorBlock` (`#minecraft:doors`, wood and iron alike): `POWERED` is the
    /// latch `neighborChanged` writes; `OPEN` follows it. The signal the latch
    /// reads covers the paired half, so `block_id` pins the material and
    /// `half`/`hinge`/`facing` carry the rest of the registry shape.
    Door {
        block_id: u32,
        facing: RsDir,
        half: RsDoorHalf,
        hinge: RsDoorHinge,
        open: bool,
        powered: bool,
    },
    /// `TrapDoorBlock` (`#minecraft:trapdoors`): the same `POWERED`/`OPEN`
    /// latch shape on one cell; `WATERLOGGED` survives the round-trip.
    TrapDoor {
        block_id: u32,
        facing: RsDir,
        half: RsTrapdoorHalf,
        open: bool,
        powered: bool,
        waterlogged: bool,
    },
    /// `FenceGateBlock` (`#minecraft:fence_gates`): the same latch shape;
    /// `IN_WALL` is placement state the update never touches.
    FenceGate {
        block_id: u32,
        facing: RsDir,
        in_wall: bool,
        open: bool,
        powered: bool,
    },
    /// `NoteBlock`: `POWERED` is the rising-edge latch `neighborChanged`
    /// flips; the instrument and note are registry properties the host reads
    /// when it plays.
    NoteBlock {
        instrument: NoteBlockInstrument,
        note: u8,
        powered: bool,
    },
    /// `TntBlock`: no latch — any neighbor signal primes the entity and
    /// removes the block. `UNSTABLE` survives the round-trip.
    Tnt {
        unstable: bool,
    },
    /// `BellBlock`: `POWERED` is the rising-edge latch `neighborChanged` flips;
    /// the rising edge calls `attemptToRing(level, pos, null)`, which emits
    /// `Level.blockEvent(pos, block, 1, facing.get3DDataValue())` and plays
    /// `block.bell.use`.
    Bell {
        attachment: RsBellAttachment,
        facing: RsDir,
        powered: bool,
    },
    /// `TrappedChestBlock`: emits weak signal `min(viewer_count, 15)` on all
    /// six sides and strong signal below (`TrappedChestBlock.getSignal` /
    /// `getDirectSignal`).
    TrappedChest {
        power: u8,
    },
    /// `PoweredRailBlock` (`powered_rail` and `activator_rail`): `POWERED`
    /// tracks direct neighbor signal plus up-to-8-block collinear propagation
    /// along same-type rails (`PoweredRailBlock.findPoweredRailSignal`).
    PoweredRail {
        activator: bool,
        shape: RsRailShape,
        powered: bool,
        waterlogged: bool,
    },
}

impl RsBlock {
    fn diode_facing(self) -> Option<RsDir> {
        match self {
            Self::Repeater(repeater) => Some(repeater.facing),
            Self::Comparator(comparator) => Some(comparator.facing),
            _ => None,
        }
    }

    fn torch_attachment(self) -> Option<(RsDir, bool)> {
        match self {
            Self::Torch(torch) => Some((RsDir::Down, torch.lit)),
            Self::WallTorch(torch) => Some((torch.facing.opposite(), torch.lit)),
            _ => None,
        }
    }

    fn with_torch_lit(self, lit: bool) -> Self {
        match self {
            Self::Torch(_) => Self::Torch(RedstoneTorchBlock { lit }),
            Self::WallTorch(torch) => Self::WallTorch(RedstoneWallTorchBlock { lit, ..torch }),
            _ => self,
        }
    }

    fn with_triggered(self, triggered: bool) -> Self {
        match self {
            Self::Dispenser { facing, .. } => Self::Dispenser { triggered, facing },
            Self::Dropper { facing, .. } => Self::Dropper { triggered, facing },
            _ => self,
        }
    }

    fn is_signal_source(self) -> bool {
        #[cfg(test)]
        if matches!(self, Self::Source { .. }) {
            return true;
        }
        matches!(
            self,
            Self::Wire(_) | Self::Torch(_) | Self::WallTorch(_) | Self::Repeater(_)
                | Self::Comparator(_) | Self::RedstoneBlock | Self::Lever { .. }
                | Self::Button { .. } | Self::Observer { .. } | Self::Target { .. }
                | Self::DaylightDetector { .. }
                | Self::TripwireHook { .. } | Self::SculkSensor { .. }
                // `BasePressurePlateBlock.isSignalSource (BasePressurePlateBlock.java:147)`,
                // `DetectorRailBlock.isSignalSource (:49)` and
                // `LightningRodBlock.isSignalSource (LightningRodBlock.java:138)`
                // are all the constant `true`.
                | Self::PressurePlate { .. } | Self::DetectorRail { .. }
                | Self::LightningRod { .. } | Self::Jukebox { .. }
                | Self::TrappedChest { .. }
        )
    }

    fn weak_signal(self, toward: RsDir) -> u8 {
        match self {
            Self::RedstoneBlock => 15,
            Self::Jukebox { playing: true } => 15,
            Self::TrappedChest { power } => power.min(15),
            Self::Lever { powered: true, .. } | Self::Button { powered: true, .. } => 15,
            #[cfg(test)]
            Self::Source { weak, strong } => weak.max(strong).min(15),
            Self::Observer {
                facing,
                powered: true,
            } if toward == facing.opposite() => 15,
            Self::Target { power } => power,
            Self::Wire(wire) => wire.signal(toward),
            Self::Torch(torch) if torch.lit && toward != RsDir::Down => 15,
            Self::WallTorch(torch) if torch.lit && toward != torch.facing.opposite() => 15,
            Self::Repeater(repeater) if repeater.powered && toward == repeater.facing => 15,
            Self::Comparator(comparator) if comparator.powered && toward == comparator.facing => {
                comparator.output.min(15)
            }
            Self::DaylightDetector { power, .. } => power,
            Self::TripwireHook { powered: true, .. } => 15,
            // The calibrated sensor emits nothing on the side opposite its
            // facing: the amethyst input side is a filter, not an output.
            Self::SculkSensor {
                calibrated: true,
                facing,
                ..
            } if toward == facing.opposite() => 0,
            Self::SculkSensor { power, .. } => power,
            // `BasePressurePlateBlock.getSignal (BasePressurePlateBlock.java:133)`
            // is `getSignalForState(state)` in every direction, and so is
            // `WeightedPressurePlateBlock.getSignalForState (:54)` -> `POWER`.
            Self::PressurePlate { power } => power.min(15),
            // `DetectorRailBlock.getSignal (DetectorRailBlock.java:76)` and
            // `LightningRodBlock.getSignal (LightningRodBlock.java:69)` are
            // `POWERED ? 15 : 0` in every direction.
            Self::DetectorRail { powered: true } | Self::LightningRod { powered: true, .. } => 15,
            _ => 0,
        }
    }

    fn direct_signal(self, toward: RsDir) -> u8 {
        match self {
            #[cfg(test)]
            Self::Source { strong, .. } => strong.min(15),
            Self::Lever {
                face,
                facing,
                powered: true,
            }
            | Self::Button {
                face,
                facing,
                powered: true,
                ..
            } if toward == face.attachment(facing) => 15,
            Self::Wire(_) | Self::Repeater(_) | Self::Comparator(_) | Self::Observer { .. } => {
                self.weak_signal(toward)
            }
            Self::Torch(_) | Self::WallTorch(_) if toward == RsDir::Up => self.weak_signal(toward),
            // The hook strongly powers the block it is mounted on, opposite the
            // wire line it faces.
            Self::TripwireHook {
                facing,
                powered: true,
                ..
            } if toward == facing.opposite() => 15,
            // Vanilla SculkSensorBlock.getDirectSignal: the sensor strongly
            // powers only the block below it.
            Self::SculkSensor { .. } if toward == RsDir::Down => self.weak_signal(toward),
            // `BasePressurePlateBlock.getDirectSignal (BasePressurePlateBlock.java:138-142)`
            // and `DetectorRailBlock.getDirectSignal (:81-84)` answer only for
            // `Direction.UP`, i.e. the cell below the source is strongly
            // powered (vanilla's `direction` points from the queried cell
            // towards the source, so `UP` there is `Down` here).
            Self::PressurePlate { power } if toward == RsDir::Down => power.min(15),
            Self::TrappedChest { power } if toward == RsDir::Down => power.min(15),
            Self::DetectorRail { powered: true } if toward == RsDir::Down => 15,
            // `LightningRodBlock.getDirectSignal (:74-77)` answers on the rod's
            // `FACING` side: the block it is attached to.
            Self::LightningRod {
                powered: true,
                facing,
                ..
            } if toward == facing.opposite() => 15,
            _ => 0,
        }
    }
}

trait RedstoneWorld {
    fn redstone_block(&self, pos: RsPos) -> RsBlock;
    fn is_redstone_conductor(&self, pos: RsPos) -> bool;

    /// `(min_y, max_y_exclusive)` for the dimension backing this world.
    fn build_height(&self) -> (i32, i32) {
        (-64, 320)
    }

    fn is_face_sturdy(&self, pos: RsPos, _face: RsDir) -> bool {
        self.is_redstone_conductor(pos)
    }

    fn supports_wire_on_top(&self, pos: RsPos) -> bool {
        self.is_face_sturdy(pos, RsDir::Up)
            || matches!(self.redstone_block(pos), RsBlock::Hopper { .. })
    }

    fn allows_wire_step_up(&self, pos: RsPos) -> bool {
        self.supports_wire_on_top(pos)
    }

    fn item_frame_signal(&self, _pos: RsPos, _facing: RsDir) -> Option<u8> {
        None
    }

    /// The analog source a comparator would read at `pos`, for hosts that model
    /// analog blocks beyond [`RsBlock::Container`] (cauldrons, composters,
    /// lecterns, jukeboxes...). Fed through `rs_comparator_signal`, the single
    /// owner of every analog output formula.
    fn analog_source(&self, _pos: RsPos) -> Option<RsAnalogSource> {
        None
    }

    fn container_analog_signal(&self, pos: RsPos) -> Option<u8> {
        if let Some(source) = self.analog_source(pos) {
            return Some(rs_comparator_signal(&source));
        }
        match self.redstone_block(pos) {
            #[cfg(test)]
            RsBlock::Container(signal) => Some(signal),
            _ => None,
        }
    }

    /// A `moving_piston` block entity still in flight at `pos`, which
    /// `rs_piston_retraction_event` reads for the one-tick-pulse drop rule.
    /// `now` is the game tick the caller evaluates at, in the same units the
    /// host stamped the marker with.
    fn moving_piston_at(&self, _pos: RsPos, _now: u64) -> Option<RsMovingPiston> {
        None
    }

    /// `ServerLevel.isHandlingTick` for `checkIfExtend`'s retraction-event
    /// choice: a live pass running on the tick thread answers true. Hosts
    /// that cannot tell keep the `false` default.
    fn piston_handling_tick(&self) -> bool {
        false
    }

    /// How `PistonBaseBlock.isPushable` reads this cell. The default maps the
    /// `RsBlock` view; registry-backed worlds override to classify
    /// [`RsBlock::RegistryState`] cells by their 1.21.1 name, destroy speed and
    /// block-entity flag — data the `RsBlock` view cannot see.
    fn piston_push_block(&self, pos: RsPos) -> RsPushBlock {
        rs_push_block_of(self.redstone_block(pos))
    }

    /// `(sky_light, day_time, raining, thundering)` for a daylight detector's
    /// beam, or `None` when the host cannot observe the sky there. `None` keeps
    /// the block's stored `power` property authoritative.
    fn daylight_env(&self, _pos: RsPos) -> Option<(u8, i64, bool, bool)> {
        None
    }

    /// Walk the tripwire line starting at the hook's `facing`: wire cells and
    /// the far hook, folded into the vanilla attach/power result, or `None`
    /// when the host cannot report entity intersection.
    fn tripwire_line(&self, _pos: RsPos, _facing: RsDir) -> Option<RsTripwireResult> {
        None
    }

    /// The vibration a sculk sensor at `pos` would hear, or `None`. The host
    /// owns event delivery and wool occlusion; the block model owns power math.
    fn sculk_vibration(&self, _pos: RsPos) -> Option<RsSculkVibration> {
        None
    }
}

/// One game event reaching a sculk sensor: the vanilla game-event name, the
/// Euclidean distance to the source and whether wool blocked the path.
///
/// `emitter_no_physics` is `Entity.noPhysics` (`bsr.ag`) of the entity that
/// produced the event. Vanilla reads that field first in `Entity.move`, so a
/// no-physics entity (a spectator) never reaches the block-interaction point
/// that submits a step/land/interact game event: there is no vibration to hear.
/// The host that delivers events owns this flag; the power math below refuses
/// the vibration rather than trusting a distance.
#[derive(Clone, Debug)]
struct RsSculkVibration {
    event: String,
    distance: f64,
    wool_occluded: bool,
    emitter_no_physics: bool,
}

impl RsSculkVibration {
    /// A vibration from an entity that can physically interact with blocks, the
    /// only kind `ServerLevel.gameEvent` can receive from a mover.
    #[cfg(test)]
    fn from_physical_source(event: &str, distance: f64, wool_occluded: bool) -> Self {
        Self {
            event: event.into(),
            distance,
            wool_occluded,
            emitter_no_physics: false,
        }
    }
}

// These evaluators intentionally take the environmental observations as inputs. The
// world adapter owns storage and event/entity queries; keeping the math here makes
// the 1.21.1 state transitions deterministic and independently testable.

/// `DimensionType.timeOfDay(long)` (`DimensionType.java:168-173`), which is what
/// `LevelTimeAccess.getTimeOfDay(float)` (`LevelTimeAccess.java:13`) returns: the
/// celestial angle in `[0, 1)` with vanilla's cosine easing, ignoring the partial
/// tick.
fn rs_time_of_day(day_time: i64) -> f32 {
    let frac = day_time as f64 / 24_000.0 - 0.25;
    let d0 = frac - frac.floor();
    let d1 = 0.5 - (d0 * std::f64::consts::PI).cos() / 2.0;
    ((d0 * 2.0 + d1) / 3.0) as f32
}

/// `Level.updateSkyBrightness` (`Level.java:646-652`), the value
/// `Level.getSkyDarken()` answers: weather dims the sky by `5/16` each and the
/// celestial angle contributes up to 11 levels of darkness. Rain and thunder are
/// read here, never as a post-multiply on the detector's output.
fn rs_sky_darken(day_time: i64, raining: bool, thundering: bool) -> i32 {
    let rain_level = if raining { 1.0_f64 } else { 0.0 };
    let thunder_level = if thundering { 1.0_f64 } else { 0.0 };
    let d0 = 1.0 - rain_level * 5.0 / 16.0;
    let d1 = 1.0 - thunder_level * 5.0 / 16.0;
    let sun = f64::from((rs_time_of_day(day_time) * std::f32::consts::TAU).cos());
    let d2 = 0.5 + 2.0 * sun.clamp(-0.25, 0.25);
    ((1.0 - d2 * d0 * d1) * 11.0) as i32
}

/// `DaylightDetectorBlock.updateSignalStrength (DaylightDetectorBlock.java:65-83)`:
/// `i = getBrightness(SKY, pos) - getSkyDarken()`; an inverted detector subtracts
/// that from 15 and skips the sun term, otherwise a positive reading is scaled by
/// `cos` of the time of day eased one step (`+0.2`) towards the sun; then
/// `Mth.clamp(i, 0, 15)`.
fn rs_daylight_detector_signal(
    sky_light: u8,
    day_time: i64,
    raining: bool,
    thundering: bool,
    inverted: bool,
) -> u8 {
    let mut signal = i32::from(sky_light) - rs_sky_darken(day_time, raining, thundering);
    if inverted {
        signal = 15 - signal;
    } else if signal > 0 {
        // `Level.getSunAngle(1.0F)` (`dcw.a(F)F`) is `getTimeOfDay(1.0F) * TAU`
        // in `[0, 2π)`, not the `[0, 1)` celestial fraction.
        let sun_angle = rs_time_of_day(day_time) * std::f32::consts::TAU;
        // `f1 = f < PI ? 0 : TAU; f += (f1 - f) * 0.2f`.
        let target = if sun_angle < std::f32::consts::PI {
            0.0
        } else {
            std::f32::consts::TAU
        };
        let eased = sun_angle + (target - sun_angle) * 0.2;
        // `Math.round(i * Mth.cos(f))` is `floor(x + 0.5)`.
        signal = (signal as f32 * eased.cos() + 0.5).floor() as i32;
    }
    signal.clamp(0, 15) as u8
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RsTripwireCell {
    Wire {
        powered: bool,
        disarmed: bool,
        entity_intersects: bool,
    },
    Hook {
        facing: RsDir,
        attached: bool,
    },
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RsTripwireWireResult {
    attached: bool,
    // The entity-driven powered flag the cell's own tick would write, not the
    // stored one it read; writing it back keeps `powered` from latching.
    powered: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RsTripwireResult {
    attached: bool,
    powered: bool,
    wire_count: u8,
    wires: Vec<RsTripwireWireResult>,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct RsAabb {
    min: [f64; 3],
    max: [f64; 3],
}

/// One entity the block-contact queries see: its bounding box plus
/// `Entity.noPhysics` (`bsr.ag`). `TripWireBlock` is powered from
/// `Block.entityInside`, which only runs from `Entity.move` — and `move`
/// answers a no-physics entity before collision, so a spectator standing in a
/// wire cell never trips it. Carrying the flag here is what stops a caller from
/// having to remember to filter spectators out of the entity list.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct RsContactEntity {
    aabb: RsAabb,
    no_physics: bool,
}

#[cfg(test)]
impl RsContactEntity {
    /// An entity that can physically touch blocks — a mob or a non-spectator
    /// player.
    fn physical(aabb: RsAabb) -> Self {
        Self {
            aabb,
            no_physics: false,
        }
    }

    /// A spectator: `Entity.noPhysics` is set while `isSpectator()`.
    fn spectator(aabb: RsAabb) -> Self {
        Self {
            aabb,
            no_physics: true,
        }
    }
}

#[cfg(test)]
fn rs_tripwire_entity_intersects(wire: RsAabb, entities: &[RsContactEntity]) -> bool {
    entities
        .iter()
        .filter(|entity| !entity.no_physics)
        .any(|entity| {
            let entity = &entity.aabb;
            (0..3)
                .all(|axis| wire.min[axis] < entity.max[axis] && wire.max[axis] > entity.min[axis])
        })
}

/// One `RsTripwireResult` literal; `wire_count` always mirrors `wires.len()`.
fn rs_tripwire_result(
    attached: bool,
    powered: bool,
    wires: Vec<RsTripwireWireResult>,
) -> RsTripwireResult {
    RsTripwireResult {
        attached,
        powered,
        wire_count: wires.len() as u8,
        wires,
    }
}

/// `cells` starts immediately beyond the near hook and advances along its facing.
/// At most 40 wire blocks may occur before the opposing hook. Each wire input carries
/// the result of the entity AABB intersection check for that wire.
fn rs_tripwire_line(facing: RsDir, cells: &[RsTripwireCell]) -> RsTripwireResult {
    let mut wire_states = Vec::new();
    let mut powered = false;
    for cell in cells.iter().take(41) {
        match *cell {
            RsTripwireCell::Wire {
                powered: wire_powered,
                disarmed,
                entity_intersects,
            } if wire_states.len() < 40 => {
                powered |= wire_powered || (entity_intersects && !disarmed);
                wire_states.push(RsTripwireWireResult {
                    attached: false,
                    powered: entity_intersects && !disarmed,
                });
            }
            RsTripwireCell::Hook {
                facing: other_facing,
                attached,
            } => {
                let connected =
                    other_facing == facing.opposite() && attached && !wire_states.is_empty();
                for wire in &mut wire_states {
                    wire.attached = connected;
                }
                return rs_tripwire_result(connected, connected && powered, wire_states);
            }
            _ => return rs_tripwire_result(false, false, wire_states),
        }
    }
    rs_tripwire_result(false, false, wire_states)
}

/// `VibrationSystem.getGameEventFrequency` answers the sculk vibration
/// frequency for a `GameEvent` name. The 55-row map is
/// `VIBRATION_FREQUENCY_FOR_EVENT` extracted into
/// `assets/sound_facts_1211.json` — the hand table this replaced had 28 of
/// its 35 values wrong against the pinned jar and knew none of the
/// `resonate_*`, `note_block_play`, `prime_fuse`, `shear`,
/// `entity_interact`, `elytra_glide`, `entity_mount`/`dismount` or
/// `entity_action`/`instrument_play` events the artifact carries.
/// `None` means the artifact is unloaded or the event vibrates at the
/// map's default frequency 0 ("no vibration").
fn rs_sculk_frequency(event: &str) -> Option<u8> {
    crate::game_event_vibration_frequency(event)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RsSculkPhase {
    Inactive,
    Active,
    Cooldown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RsSculkEvaluation {
    phase: RsSculkPhase,
    power: u8,
}

/// `VibrationSystem.getRedstoneStrengthForDistance (VibrationSystem.java:151-152)`:
/// `Math.max(1, 15 - Mth.floor(distance * (15.0 / range)))`. The `max(1, ...)`
/// is load-bearing — an in-range vibration at the range boundary reads 1, not 0,
/// so the sensor still activates at maximum range.
fn rs_sculk_redstone_strength(distance: f64, range: u8) -> u8 {
    if range == 0 {
        return 0;
    }
    let strength = 15.0 - (distance * (15.0 / f64::from(range))).floor();
    strength.clamp(1.0, 15.0) as u8
}

/// `SculkSensorBlock.getActiveTicks (SculkSensorBlock.java:223)` and
/// `CalibratedSculkSensorBlock.getActiveTicks (CalibratedSculkSensorBlock.java:85)`.
fn rs_sculk_active_ticks(calibrated: bool) -> u64 {
    if calibrated {
        RS_SCULK_CALIBRATED_ACTIVE_TICKS
    } else {
        RS_SCULK_ACTIVE_TICKS
    }
}

/// Compute event power and the elapsed-tick phase for one heard vibration.
/// The sensor's own tuning (`range`, the calibration filter, the elapsed ticks)
/// stays separate from the [`RsSculkVibration`] the host delivered, which owns
/// the event, its distance and the emitter's physics verdict.
fn rs_sculk_sensor_evaluate(
    vibration: &RsSculkVibration,
    range: u8,
    calibrated_frequency: Option<u8>,
    calibrated: bool,
    elapsed_ticks: Option<u8>,
) -> RsSculkEvaluation {
    let frequency = rs_sculk_frequency(&vibration.event).unwrap_or(0);
    // A no-physics source produces no game event at all: `Entity.move` returns
    // before the block interaction that submits one, so the sensor stays
    // inactive and unpowered for a spectator's step.
    let in_range = !vibration.emitter_no_physics
        && !vibration.wool_occluded
        && range > 0
        && vibration.distance <= f64::from(range);
    // `CalibratedSculkSensorBlockEntity$VibrationUser.canReceiveVibration`
    // (`dqm$a.a`): `if (i != 0 && getGameEventFrequency(event) != i) return false;`
    // — an unpowered (`i == 0` / `None`) calibrated sensor accepts all frequencies.
    let matches_calibration = !calibrated
        || calibrated_frequency.is_none_or(|filter| filter == 0 || filter == frequency);
    let power = if in_range && matches_calibration && frequency > 0 {
        rs_sculk_redstone_strength(vibration.distance, range)
    } else {
        0
    };
    let active_ticks = rs_sculk_active_ticks(calibrated);
    let phase = if vibration.emitter_no_physics {
        RsSculkPhase::Inactive
    } else {
        match elapsed_ticks {
            Some(ticks) if u64::from(ticks) < active_ticks => RsSculkPhase::Active,
            Some(ticks) if u64::from(ticks) < active_ticks + RS_SCULK_COOLDOWN_TICKS => {
                RsSculkPhase::Cooldown
            }
            _ => RsSculkPhase::Inactive,
        }
    };
    RsSculkEvaluation {
        phase,
        power: if phase == RsSculkPhase::Active {
            power
        } else {
            0
        },
    }
}

fn rs_signal_source(
    world: &impl RedstoneWorld,
    pos: RsPos,
    toward: RsDir,
    include_wire: bool,
) -> RsBlock {
    match world.redstone_block(pos) {
        RsBlock::Wire(_) if !include_wire => RsBlock::Air,
        // Vanilla samples current geometry for horizontal dust output.
        RsBlock::Wire(wire) if wire.power != 0 && toward.horizontal_index().is_some() => {
            RsBlock::Wire(wire.with_connections(world, pos))
        }
        block => block,
    }
}

// Signal directions point from the emitting block toward the receiver.
fn rs_signal_from(world: &impl RedstoneWorld, pos: RsPos, toward: RsDir, include_wire: bool) -> u8 {
    let weak = rs_signal_source(world, pos, toward, include_wire).weak_signal(toward);
    if weak == 15 || !world.is_redstone_conductor(pos) {
        return weak;
    }

    // A conductor receives strong power from one neighboring source and emits
    // an effective signal. The lookup never walks through a second conductor.
    let mut signal = weak;
    for dir in RsDir::ALL {
        let toward = dir.opposite();
        let source = rs_signal_source(world, pos.relative(dir), toward, include_wire);
        signal = signal.max(source.direct_signal(toward));
        if signal == 15 {
            break;
        }
    }
    signal
}

fn rs_neighbor_signal(world: &impl RedstoneWorld, pos: RsPos, include_wire: bool) -> u8 {
    RsDir::ALL
        .into_iter()
        .map(|dir| rs_signal_from(world, pos.relative(dir), dir.opposite(), include_wire))
        .max()
        .unwrap_or(0)
}

/// `RedStoneWireBlock.shouldConnectTo (RedStoneWireBlock.java:413-426)`.
///
/// The two overloads are one predicate: the direction-less form (`:409`)
/// passes a null direction, which the last arm rejects — so with no direction
/// **only dust** connects, never an arbitrary signal source. The step-up and
/// step-down probes below are that null-direction form; the side probe passes
/// the direction it faces and therefore also accepts every `isSignalSource()`
/// block (plates, rails, rods, sensors, daylight detectors, tripwire hooks...).
fn rs_should_connect_to(block: RsBlock, toward: Option<RsDir>) -> bool {
    match block {
        RsBlock::Wire(_) => true,
        RsBlock::Repeater(repeater) => toward
            .is_some_and(|dir| repeater.facing == dir || repeater.facing == dir.opposite()),
        RsBlock::Observer { facing, .. } => toward == Some(facing),
        _ => toward.is_some() && block.is_signal_source(),
    }
}

fn rs_wire_connection(world: &impl RedstoneWorld, pos: RsPos, dir: RsDir) -> RsWireConnection {
    let side = pos.relative(dir);
    let block = world.redstone_block(side);
    // `hasSignal` is `getMissingConnections`' `!isRedstoneConductor(above)`;
    // the step-up branch then needs a trapdoor or `canSurviveOn` support and a
    // connectable cell above.
    if !world.is_redstone_conductor(pos.above())
        && world.allows_wire_step_up(side)
        && rs_should_connect_to(world.redstone_block(side.above()), None)
    {
        return if world.is_face_sturdy(side, dir.opposite()) {
            RsWireConnection::Up
        } else {
            RsWireConnection::Side
        };
    }

    if rs_should_connect_to(block, Some(dir))
        || (!world.is_redstone_conductor(side)
            && rs_should_connect_to(world.redstone_block(side.relative(RsDir::Down)), None))
    {
        RsWireConnection::Side
    } else {
        RsWireConnection::None
    }
}

fn rs_wire_inputs(world: &impl RedstoneWorld, pos: RsPos) -> impl Iterator<Item = RsPos> + '_ {
    let can_step_up = !world.is_redstone_conductor(pos.above());
    RsDir::HORIZONTAL.into_iter().flat_map(move |dir| {
        let side = pos.relative(dir);
        let stepped = if world.is_redstone_conductor(side) {
            can_step_up.then(|| side.above())
        } else {
            Some(side.relative(RsDir::Down))
        };
        [Some(side), stepped].into_iter().flatten()
    })
}

fn rs_diode_rear_input(world: &impl RedstoneWorld, pos: RsPos, facing: RsDir) -> u8 {
    let rear = pos.relative(facing.opposite());
    let signal = rs_signal_from(world, rear, facing, true);
    match world.redstone_block(rear) {
        RsBlock::Wire(wire) => signal.max(wire.power),
        _ => signal,
    }
}

fn rs_side_input(world: &impl RedstoneWorld, pos: RsPos, facing: RsDir, diodes_only: bool) -> u8 {
    [facing.left(), facing.right()]
        .into_iter()
        .map(|dir| {
            let block = world.redstone_block(pos.relative(dir));
            let toward = dir.opposite();
            if diodes_only {
                return if block.diode_facing().is_some() {
                    block.direct_signal(toward)
                } else {
                    0
                };
            }
            match block {
                RsBlock::Wire(wire) => wire.power,
                RsBlock::RedstoneBlock => 15,
                _ => block.direct_signal(toward),
            }
        })
        .max()
        .unwrap_or(0)
}

fn container_analog_output_signal(slots: &[(u32, u32)], num_slots: usize) -> u8 {
    if num_slots == 0 {
        return 0;
    }
    let fullness: f32 = slots
        .iter()
        .take(num_slots)
        .filter(|&&(count, max_stack)| count != 0 && max_stack != 0)
        .map(|&(count, max_stack)| count as f32 / max_stack as f32)
        .sum();
    if fullness == 0.0 {
        return 0;
    }
    (1.0 + (14.0 * (fullness / num_slots as f32)).floor()).min(15.0) as u8
}

// ---------- Vanilla 1.21.1 analog comparator outputs ----------

/// A block family's analog output inputs. `getAnalogOutputSignal` lives on the
/// block (or its block entity) in vanilla; these are the exact per-family
/// formulas from the 1.21.1 server classes. Block-entity families with no
/// live record are constructed with their vanilla empty-source reading by
/// `RedstoneWorldAdapter::registry_analog_signal`; test hosts feed the rest.
#[derive(Clone, Debug)]
enum RsAnalogSource {
    /// (item count, per-slot max stack) per occupied container slot; the
    /// vanilla formula divides each by `min(item_max, container_max)`.
    Container { slots: Vec<(u32, u32)>, num_slots: usize },
    /// `LayeredCauldronBlock`: water and powder snow read LEVEL directly.
    LayeredCauldron { level: u8 },
    /// `LavaCauldronBlock` is a constant 3.
    LavaCauldron,
    /// `ComposterBlock` reads LEVEL (0..=8) directly.
    Composter { level: u8 },
    /// `CakeBlock.getOutputSignal`: `(7 - bites) * 2`.
    Cake { bites: u8 },
    /// `LecternBlockEntity.getRedstoneSignal`:
    /// `floor(page/(pageCount-1) * 14) + 1`, or 15 for a one-page book; no
    /// book means no comparator source at all.
    Lectern { has_book: bool, page: u16, page_count: u16 },
    /// `EndPortalFrameBlock`: 15 while HAS_EYE.
    EndPortalFrame { eye: bool },
    /// `RespawnAnchorBlock.getScaledAnalogOutput`:
    /// `floor((charges - min) / (max - min) * 15)`.
    RespawnAnchor { charges: u8 },
    /// `DecoratedPotBlock` defers to the one-slot container formula.
    DecoratedPot { count: u32, max_stack: u32 },
    /// `ChiseledBookShelfBlock`: `lastInteractedSlot + 1`, 0 with no last slot.
    ChiseledBookshelf { last_slot: Option<u8> },
    /// `BeehiveBlock` reads HONEY_LEVEL (0..=5) directly.
    Beehive { honey_level: u8 },
    /// `JukeboxBlockEntity`: the loaded record's jukebox_song
    /// `comparator_output`, or 0 when empty.
    Jukebox { song_output: Option<u8> },
    /// `CommandBlock`: the command chain's success count.
    CommandBlock { success_count: i32 },
    /// `CopperBulbBlock.getAnalogOutputSignal`: 15 while LIT, else 0.
    CopperBulb { lit: bool },
    /// `DetectorRailBlock.getAnalogOutputSignal`: container or command-block
    /// minecart analog readout (0..=15) when powered.
    DetectorRail { cart_signal: u8 },
    /// `SculkSensorBlock.getAnalogOutputSignal`: last vibration frequency
    /// (1..=15) while `sculk_sensor_phase=active`, else 0.
    SculkSensor { frequency: u8 },
    /// `CrafterBlock.getAnalogOutputSignal`: count of occupied or disabled
    /// crafting slots (0..=9).
    Crafter { signal: u8 },
    /// `ItemFrame.getAnalogOutput`: 0 when empty, else `rotation % 8 + 1`.
    ItemFrame { rotation: Option<u8> },
}

fn rs_comparator_signal(source: &RsAnalogSource) -> u8 {
    match source {
        RsAnalogSource::Container { slots, num_slots } => {
            container_analog_output_signal(slots, *num_slots)
        }
        RsAnalogSource::LayeredCauldron { level } => (*level).min(3),
        RsAnalogSource::LavaCauldron => 3,
        RsAnalogSource::Composter { level } => (*level).min(8),
        RsAnalogSource::Cake { bites } => 7u8.saturating_sub((*bites).min(6)) * 2,
        RsAnalogSource::Lectern {
            has_book,
            page,
            page_count,
        } => {
            if !*has_book {
                return 0;
            }
            let ratio = if *page_count > 1 {
                (*page).min(*page_count - 1) as f32 / (*page_count - 1) as f32
            } else {
                1.0
            };
            ((ratio * 14.0).floor() as u8 + 1).min(15)
        }
        RsAnalogSource::EndPortalFrame { eye } => u8::from(*eye) * 15,
        RsAnalogSource::RespawnAnchor { charges } => {
            ((*charges).min(4) as f32 / 4.0 * 15.0).floor() as u8
        }
        RsAnalogSource::DecoratedPot { count, max_stack } => {
            container_analog_output_signal(&[(*count, *max_stack)], 1)
        }
        RsAnalogSource::ChiseledBookshelf { last_slot } => {
            last_slot.map_or(0, |slot| slot.min(5) + 1)
        }
        RsAnalogSource::Beehive { honey_level } => (*honey_level).min(5),
        RsAnalogSource::Jukebox { song_output } => song_output.unwrap_or(0).min(15),
        RsAnalogSource::CommandBlock { success_count } => {
            (*success_count).clamp(0, 15) as u8
        }
        RsAnalogSource::CopperBulb { lit } => u8::from(*lit) * 15,
        RsAnalogSource::DetectorRail { cart_signal } => (*cart_signal).min(15),
        RsAnalogSource::SculkSensor { frequency } => (*frequency).min(15),
        RsAnalogSource::Crafter { signal } => (*signal).min(9),
        RsAnalogSource::ItemFrame { rotation } => rotation.map_or(0, |r| r.rem_euclid(8) + 1),
    }
}

/// Vanilla 1.21.1 jukebox_song `comparator_output` values (the record item's
/// registry entry), by disc item name.
#[cfg(test)]
fn rs_jukebox_song_output(disc: &str) -> Option<u8> {
    Some(match disc {
        "music_disc_13" => 1,
        "music_disc_cat" => 2,
        "music_disc_blocks" => 3,
        "music_disc_chirp" => 4,
        "music_disc_far" => 5,
        "music_disc_mall" => 6,
        "music_disc_mellohi" => 7,
        "music_disc_stal" => 8,
        "music_disc_strad" => 9,
        "music_disc_ward" => 10,
        "music_disc_11" | "music_disc_creator_music_box" => 11,
        "music_disc_wait" | "music_disc_creator" => 12,
        "music_disc_pigstep" | "music_disc_precipice" => 13,
        "music_disc_otherside" | "music_disc_relic" => 14,
        "music_disc_5" => 15,
        _ => return None,
    })
}

// ---------- Vanilla 1.21.1 target block (dog) ----------

const RS_TARGET_PROJECTILE_PULSE_TICKS: u64 = 20;
const RS_TARGET_PULSE_TICKS: u64 = 8;

/// `TargetBlock.getSignal` (dog): the radial hit strength in the plane
/// perpendicular to the hit face — `max(1, ceil(15 * (0.5 - d) / 0.5))` where
/// `d` is the larger of the two perpendicular |frac(coord) - 0.5| offsets.
/// Arrows and other projectiles get the same signal; the projectile flag only
/// sets the longer power-off schedule.
fn rs_target_block_signal(hit: [f64; 3], face_axis: RsAxis) -> u8 {
    let frac = |v: f64| (v - v.floor()).abs();
    let dx = (frac(hit[0]) - 0.5).abs();
    let dy = (frac(hit[1]) - 0.5).abs();
    let dz = (frac(hit[2]) - 0.5).abs();
    let d = match face_axis {
        RsAxis::X => dy.max(dz),
        RsAxis::Y => dx.max(dz),
        RsAxis::Z => dx.max(dy),
    };
    let t = ((0.5 - d) / 0.5).clamp(0.0, 1.0);
    ((15.0 * t).ceil() as u8).max(1)
}

/// The power-off delay `TargetBlock` schedules: 20 game ticks for arrows
/// (`instanceof AbstractArrow`), 8 for every other projectile.
fn rs_target_pulse_ticks(arrow: bool) -> u64 {
    if arrow {
        RS_TARGET_PROJECTILE_PULSE_TICKS
    } else {
        RS_TARGET_PULSE_TICKS
    }
}

/// Vanilla `TargetBlock.onProjectileHit`: the radial hit strength is stored on
/// the block and the power-off tick is queued through the same scheduler every
/// other device uses. `rs_run_tick` clears the stored power when it fires.
fn rs_target_projectile_hit(
    world: &mut impl RedstoneUpdates,
    pos: RsPos,
    hit: [f64; 3],
    face_axis: RsAxis,
    arrow: bool,
) {
    if !matches!(world.redstone_block(pos), RsBlock::Target { .. }) {
        return;
    }
    let power = rs_target_block_signal(hit, face_axis);
    world.set_component(pos, RsBlock::Target { power });
    world.schedule(
        pos,
        rs_target_pulse_ticks(arrow),
        RsTickPriority::Normal,
    );
}

// ---------- Vanilla 1.21.1 piston push model (dsv/dsz) ----------

/// `PistonBaseBlock#MAX_PUSH` / `PistonStructureResolver#a`.
const RS_PISTON_MAX_PUSH: usize = 12;

/// `PushReaction` (epj) as it affects `isPushable`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum RsPushReaction {
    #[default]
    Normal,
    /// Breaks instead of moving when *pushed* (torches, flowers, crops, snow).
    Destroy,
    /// Never movable (moving_piston, spawners via BLOCK, ...).
    Block,
    /// Only pushable in the piston's facing direction (glazed terracotta).
    PushOnly,
}

/// Slime/honey glue families (`isStickyBlock`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum RsSticky {
    #[default]
    None,
    Slime,
    Honey,
}

impl RsSticky {
    fn sticks(self) -> bool {
        !matches!(self, Self::None)
    }
}

/// Everything `isPushable` (dsv.a) reads off a block state.
#[derive(Clone, Copy, Debug, Default)]
struct RsPushBlock {
    air: bool,
    /// The hard-coded list: obsidian, crying_obsidian, respawn_anchor,
    /// reinforced_deepslate.
    immovable: bool,
    /// `destroySpeed == -1`: bedrock, barrier, end_portal_frame, command
    /// blocks, spawners, structure blocks, portals/gateways.
    unbreakable: bool,
    /// A piston or sticky_piston body (retracted bases are pushable, extended
    /// ones are not and skip the breakability/reaction checks).
    piston_base: bool,
    extended: bool,
    /// `hasBlockEntity`: chests, furnaces, signs and every other BE block.
    block_entity: bool,
    reaction: RsPushReaction,
    sticky: RsSticky,
}

/// `PistonBaseBlock.isPushable` minus the world-border checks, which the
/// resolver applies separately via `rs_piston_is_pushable_at`.
fn rs_piston_is_pushable(
    block: &RsPushBlock,
    allow_destroy: bool,
    same_direction: bool,
) -> bool {
    if block.air {
        return true;
    }
    if block.immovable {
        return false;
    }
    if block.piston_base {
        if block.extended {
            return false;
        }
    } else {
        if block.unbreakable {
            return false;
        }
        match block.reaction {
            RsPushReaction::Block => return false,
            RsPushReaction::Destroy => return allow_destroy,
            RsPushReaction::PushOnly => return same_direction,
            RsPushReaction::Normal => {}
        }
    }
    !block.block_entity
}

/// `PistonStructureResolver.canStickToEachOther` (dsz.a(dtc,dtc)): slime and
/// honey never stick to each other; otherwise the pair sticks when either side
/// is sticky — a sticky block also drags plain pushable neighbours.
fn rs_piston_can_stick(front: RsSticky, back: RsSticky) -> bool {
    let slime_honey_clash = matches!(
        (front, back),
        (RsSticky::Slime, RsSticky::Honey) | (RsSticky::Honey, RsSticky::Slime)
    );
    !slime_honey_clash && (front.sticks() || back.sticks())
}

/// The block-storage half of `PistonStructureResolver`: a position lookup plus
/// the vanilla `isPushable` world bounds (build height, world border).
trait RsPistonWorld {
    fn piston_block(&self, pos: RsPos) -> RsPushBlock;
    fn in_world_border(&self, _pos: RsPos) -> bool {
        true
    }
    /// (min_y, max_y) build range, like `level.getMinBuildHeight() /
    /// getMaxBuildHeight()`.
    fn build_height(&self) -> (i32, i32) {
        (i32::MIN / 2, i32::MAX / 2)
    }
}

/// The world-border half of `PistonBaseBlock.isPushable`: out-of-bounds and
/// build-edge moves are refused before the block itself is examined.
fn rs_piston_is_pushable_at(
    world: &impl RsPistonWorld,
    pos: RsPos,
    move_dir: RsDir,
    allow_destroy: bool,
    piston_facing: RsDir,
) -> bool {
    let (min_y, max_y) = world.build_height();
    if pos.1 < min_y || pos.1 > max_y - 1 || !world.in_world_border(pos) {
        return false;
    }
    let block = world.piston_block(pos);
    if block.air {
        return true;
    }
    if block.immovable {
        return false;
    }
    if move_dir == RsDir::Down && pos.1 == min_y {
        return false;
    }
    if move_dir == RsDir::Up && pos.1 == max_y - 1 {
        return false;
    }
    rs_piston_is_pushable(&block, allow_destroy, move_dir == piston_facing)
}

/// The resolver outcome: every cell the piston actually moves plus the cells
/// whose `DESTROY` reaction ends a push line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct RsPistonPlan {
    to_move: Vec<RsPos>,
    to_destroy: Vec<RsPos>,
}

/// `PistonBaseBlock.moveBlocks` vacates the `piston_head` cell before a
/// retraction resolves, so vanilla's resolver reads air there. Registry
/// worlds keep the head state until the plan applies; this view presents the
/// same post-clear world. Extension needs no mask — the head cell holds the
/// first pushed block, not a head.
struct RsRetractHeadView<'w, W: RsPistonWorld> {
    inner: &'w W,
    head: RsPos,
}

impl<W: RsPistonWorld> RsPistonWorld for RsRetractHeadView<'_, W> {
    fn piston_block(&self, pos: RsPos) -> RsPushBlock {
        if pos == self.head {
            RsPushBlock {
                air: true,
                ..Default::default()
            }
        } else {
            self.inner.piston_block(pos)
        }
    }

    fn in_world_border(&self, pos: RsPos) -> bool {
        self.inner.in_world_border(pos)
    }

    fn build_height(&self) -> (i32, i32) {
        self.inner.build_height()
    }
}

/// Faithful port of `PistonStructureResolver` (dsz): extension walks forward
/// from the piston face, retraction starts two cells out and pulls. `None`
/// means vanilla `resolve()` returned false — nothing moves.
fn rs_piston_resolve(
    world: &impl RsPistonWorld,
    piston_pos: RsPos,
    piston_facing: RsDir,
    extending: bool,
) -> Option<RsPistonPlan> {
    if extending {
        rs_piston_resolve_inner(world, piston_pos, piston_facing, true)
    } else {
        // `moveBlocks` clears the head cell before a retraction resolves.
        let view = RsRetractHeadView {
            inner: world,
            head: piston_pos.relative(piston_facing),
        };
        rs_piston_resolve_inner(&view, piston_pos, piston_facing, false)
    }
}

fn rs_piston_resolve_inner(
    world: &impl RsPistonWorld,
    piston_pos: RsPos,
    piston_facing: RsDir,
    extending: bool,
) -> Option<RsPistonPlan> {
    let (push_dir, start) = if extending {
        (piston_facing, piston_pos.relative(piston_facing))
    } else {
        (piston_facing.opposite(), piston_pos.steps(piston_facing, 2))
    };
    let mut resolver = RsPistonResolver {
        world,
        piston_pos,
        push_dir,
        to_move: Vec::new(),
        to_destroy: Vec::new(),
    };
    let head = world.piston_block(start);
    if !rs_piston_is_pushable_at(world, start, push_dir, false, piston_facing) {
        return if extending && head.reaction == RsPushReaction::Destroy {
            Some(RsPistonPlan {
                to_destroy: vec![start],
                ..Default::default()
            })
        } else {
            None
        };
    }
    if !resolver.add_block_line(start, push_dir) {
        return None;
    }
    let mut index = 0;
    while index < resolver.to_move.len() {
        let pos = resolver.to_move[index];
        let block = world.piston_block(pos);
        if block.sticky.sticks() && !resolver.add_branching_blocks(pos) {
            return None;
        }
        index += 1;
    }
    Some(RsPistonPlan {
        to_move: resolver.to_move,
        to_destroy: resolver.to_destroy,
    })
}

struct RsPistonResolver<'w, W: RsPistonWorld> {
    world: &'w W,
    piston_pos: RsPos,
    push_dir: RsDir,
    to_move: Vec<RsPos>,
    to_destroy: Vec<RsPos>,
}

impl<W: RsPistonWorld> RsPistonResolver<'_, W> {
    /// `addBlockLine`: walk the line from `pos` along `push_dir`, pulling a
    /// sticky chain behind the anchor first, then walking forward until air,
    /// a DESTROY block, an immovable block, or the 12-block cap.
    fn add_block_line(&mut self, pos: RsPos, dir: RsDir) -> bool {
        let mut state = self.world.piston_block(pos);
        if state.air
            || !rs_piston_is_pushable_at(self.world, pos, self.push_dir, false, dir)
            || pos == self.piston_pos
            || self.to_move.contains(&pos)
        {
            return true;
        }

        let mut back_count = 1usize;
        if back_count + self.to_move.len() > RS_PISTON_MAX_PUSH {
            return false;
        }
        while state.sticky.sticks() {
            let back = pos.steps(self.push_dir.opposite(), back_count as i32);
            let prev = state;
            state = self.world.piston_block(back);
            if state.air
                || !rs_piston_can_stick(prev.sticky, state.sticky)
                || !rs_piston_is_pushable_at(
                    self.world,
                    back,
                    self.push_dir,
                    false,
                    self.push_dir.opposite(),
                )
                || back == self.piston_pos
            {
                break;
            }
            back_count += 1;
            if back_count + self.to_move.len() > RS_PISTON_MAX_PUSH {
                return false;
            }
        }

        let push_dir = self.push_dir;
        self.to_move.extend(
            (0..back_count)
                .rev()
                .map(|step| pos.steps(push_dir.opposite(), step as i32)),
        );
        let mut added = back_count;

        let mut ahead = 1i32;
        loop {
            let front = pos.steps(self.push_dir, ahead);
            if let Some(collision) = self.to_move.iter().position(|&p| p == front) {
                reorder_list_at_collision(&mut self.to_move, added, collision);
                for index in 0..=collision + added {
                    let cell = self.to_move[index];
                    let block = self.world.piston_block(cell);
                    if block.sticky.sticks() && !self.add_branching_blocks(cell) {
                        return false;
                    }
                }
                return true;
            }
            state = self.world.piston_block(front);
            if state.air {
                return true;
            }
            if !rs_piston_is_pushable_at(self.world, front, self.push_dir, true, self.push_dir)
                || front == self.piston_pos
            {
                return false;
            }
            if state.reaction == RsPushReaction::Destroy {
                self.to_destroy.push(front);
                return true;
            }
            if self.to_move.len() >= RS_PISTON_MAX_PUSH {
                return false;
            }
            self.to_move.push(front);
            added += 1;
            ahead += 1;
        }
    }

    /// `addBranchingBlocks`: sticky cells pull perpendicular neighbours that
    /// `canStickToEachOther` matches; each pulled neighbour resolves its own
    /// line along that branch direction.
    fn add_branching_blocks(&mut self, pos: RsPos) -> bool {
        let state = self.world.piston_block(pos);
        let push_axis = self.push_dir.axis();
        for dir in RsDir::ALL {
            if dir.axis() == push_axis {
                continue;
            }
            let neighbour = pos.relative(dir);
            let neighbour_state = self.world.piston_block(neighbour);
            if rs_piston_can_stick(neighbour_state.sticky, state.sticky)
                && !self.add_block_line(neighbour, dir)
            {
                return false;
            }
        }
        true
    }
}

/// `reorderListAtCollision` (dsz.a(int,int)): vanilla rebuilds `toPush` as
/// `[0..collision)` + the last `added` entries (this call's new segment) +
/// `[collision..size-added)` — on the tail slice that is a right rotation.
fn reorder_list_at_collision(to_move: &mut [RsPos], added: usize, collision: usize) {
    to_move[collision..].rotate_right(added);
}

/// A `moving_piston` block entity still extending when its base retracts.
/// `progress` is `getProgress(0)` in [0, 1); `last_ticked` is the block
/// entity's last ticked game time; `direction`/`extending` are the fields
/// `checkIfExtend` reads for the one-tick-pulse drop rule.
#[derive(Clone, Copy, Debug)]
struct RsMovingPiston {
    progress: f32,
    last_ticked: u64,
    /// `PistonMovingBlockEntity.direction` (`dsy.e`): the piston's facing —
    /// `getMovementDirection` derives motion from this plus `extending`.
    direction: RsDir,
    /// `PistonMovingBlockEntity.extending` (`dsy.f`).
    extending: bool,
}

/// The registry-state `PistonMovingBlockEntity` record a real `moving_piston`
/// cell carries (`dsy`): `movedState`, `direction`, `extending`,
/// `isSourcePiston`, `progress`, `progressO` (`dsy.c`, the NBT `progress`
/// field and `getProgress(0)` source) and `lastTicked` — enough for
/// `finalTick` landing, `tick`'s progress advance and the
/// `ClientboundBlockEntityDataPacket` update tag
/// (`blockState`/`facing`/`extending`/`progress`/`source`).
#[derive(Clone, Copy, Debug)]
struct RsMovingPistonBe {
    /// `movedState` (`dsy.d`) as a protocol state id.
    moved_state: u32,
    direction: RsDir,
    extending: bool,
    /// `isSourcePiston` (`dsy.g`): the head-entity of an extension or the
    /// piston base's own flight entity of a retraction.
    source: bool,
    progress: f32,
    /// `progressO` (`dsy.c`): `progress` as of the previous game tick —
    /// `getProgress(0)` and the serialized `progress` NBT field.
    progress_o: f32,
    last_ticked: u64,
}

impl RsMovingPistonBe {
    fn projection(&self) -> RsMovingPiston {
        RsMovingPiston {
            progress: self.progress_o,
            last_ticked: self.last_ticked,
            direction: self.direction,
            extending: self.extending,
        }
    }
}

/// Vanilla `PistonBaseBlock.checkIfExtend` retraction events: any extended
/// piston that is switched off while the block two cells ahead is still a
/// mid-extension `moving_piston` (`progressO < 0.5`, same tick, or during
/// tick processing) fires block-event `2` — it "drops" the pushed block
/// instead of pulling it. Event `1` is the normal pull-back. This is the
/// 1-tick pulse rule; sticky or not, the choice is the same — only the
/// `triggerEvent` handling of the two events differs.
fn rs_piston_retraction_event(
    facing: RsDir,
    moving_extension: Option<RsMovingPiston>,
    now: u64,
    handling_tick: bool,
) -> u8 {
    const EVENT_PULL: u8 = 1;
    const EVENT_DROP: u8 = 2;
    // `checkIfExtend` reads the two-out cell's block entity: it must be a
    // mid-extension `moving_piston` facing the same way — a retraction's own
    // flight entity there does not qualify.
    match moving_extension {
        Some(moving)
            if moving.direction == facing
                && moving.extending
                && (moving.progress < 0.5
                    || moving.last_ticked == now
                    || handling_tick) =>
        {
            EVENT_DROP
        }
        _ => EVENT_PULL,
    }
}

/// The pushability half of `redstone_block`: how `PistonBaseBlock.isPushable`
/// would read each block the engine models. Block entities never move,
/// attached components break, unknown registry states keep vanilla's safest
/// answer — do not move — and the rest are plain movable.
fn rs_push_block_of(block: RsBlock) -> RsPushBlock {
    match block {
        RsBlock::Air => RsPushBlock {
            air: true,
            ..Default::default()
        },
        RsBlock::Piston { extended, .. } => RsPushBlock {
            piston_base: true,
            extended,
            ..Default::default()
        },
        RsBlock::Wire(_)
        | RsBlock::Torch(_)
        | RsBlock::WallTorch(_)
        | RsBlock::Lever { .. }
        | RsBlock::Button { .. }
        | RsBlock::Repeater(_)
        | RsBlock::TripwireHook { .. }
        // Every `minecraft:doors` member — wood, iron, copper and the
        // waxed/oxidised variants — reports `pushReaction: destroy` in
        // `assets/block_behaviour_facts_1211.json`, so the modeled door breaks
        // like the registry state it stands for instead of moving.
        | RsBlock::Door { .. }
        // Every pressure plate is `PushReaction.DESTROY` in
        // `assets/block_behaviour_facts_1211.json` (`stone`, `wooden`,
        // `light|heavy_weighted` alike), so the modeled source breaks like the
        // registry state it stands for instead of falling to the NORMAL default.
        | RsBlock::PressurePlate { .. } => RsPushBlock {
            reaction: RsPushReaction::Destroy,
            ..Default::default()
        },
        // Vanilla comparators break when pushed; the block-entity flag is
        // unreachable behind the DESTROY reaction but documents the storage.
        RsBlock::Comparator(_) => RsPushBlock {
            reaction: RsPushReaction::Destroy,
            block_entity: true,
            ..Default::default()
        },
        #[cfg(test)]
        RsBlock::Container(_) => RsPushBlock {
            block_entity: true,
            ..Default::default()
        },
        RsBlock::Hopper { .. }
        | RsBlock::Dispenser { .. }
        | RsBlock::Dropper { .. }
        | RsBlock::DaylightDetector { .. }
        | RsBlock::SculkSensor { .. }
        | RsBlock::TrappedChest { .. } => RsPushBlock {
            block_entity: true,
            ..Default::default()
        },
        RsBlock::RegistryState(_) => RsPushBlock {
            reaction: RsPushReaction::Block,
            ..Default::default()
        },
        _ => RsPushBlock::default(),
    }
}

/// `PistonBaseBlock.isPushable` for a raw registry state: the block's
/// namespaced name selects the vanilla `PushReaction`, the `EntityBlock`
/// flag and the slime/honey glue; `hardness < 0` is the `destroySpeed == -1`
/// unbreakable rule and `is_air` covers air/cave_air/void_air.
fn rs_push_block_of_state(reg: &BReg, state: u32) -> RsPushBlock {
    let name = reg.name_of(state);
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    let mut block = rs_push_block_of_name(
        name,
        reg.is_air(state),
        reg.hardness_of(state),
        reg.get_prop(state, "extended").as_deref() == Some("true"),
    );
    // `hasBlockEntity` is a per-state fact: `moving_piston` sits in the piston
    // type's `validBlocks` yet its block never implements `EntityBlock`, so the
    // name-level answer is wrong there — the state row is authoritative.
    block.block_entity = crate::block_registry::block_entity_facts()
        .is_some_and(|facts| facts.state_entry(state).is_some());
    block
}

/// `PushReaction` as `assets/block_behaviour_facts_1211.json` spells it.
///
/// The four-state vocabulary is the vanilla enum's own; the membership is the
/// artifact's (`BlockStateBase.getPistonPushReaction()`), so a block this tree
/// has never named still gets the answer the jar gives.
fn rs_push_reaction(fact: Option<&BlockBehaviourFact>) -> RsPushReaction {
    match fact.map(|fact| fact.push_reaction) {
        Some("destroy") => RsPushReaction::Destroy,
        Some("block") => RsPushReaction::Block,
        Some("push_only") => RsPushReaction::PushOnly,
        // `NORMAL` and `IGNORE` are both "no reaction" for `isPushable`: vanilla's
        // switch only names BLOCK/DESTROY/PUSH_ONLY and falls through for both.
        _ => RsPushReaction::Normal,
    }
}

/// The name-level half of [`rs_push_block_of_state`], split out so
/// `PistonBaseBlock.isPushable` is testable without a loaded registry.
/// `extended` is the raw `extended` property read — only meaningful on piston
/// bodies, which [`RsPushBlock::piston_base`] gates anyway.
///
/// The `PushReaction` column is `assets/block_behaviour_facts_1211.json`'s. Vanilla
/// hard-codes the other three inputs in `PistonBaseBlock.isPushable` itself:
/// `is(Blocks.OBSIDIAN) || is(CRYING_OBSIDIAN) || is(RESPAWN_ANCHOR) ||
/// is(REINFORCED_DEEPSLATE)` (the `immovable` flag), the piston-body `is()` pair
/// checked before the reaction switch (`piston_base`), and `isStickyBlock`
/// (`sticky`). Those are four and two names plus a two-name membership, not a
/// registry copy, and no oracle exports them yet: the missing extractor is a
/// `dsv.a` disassembly of its `is()` constants.
fn rs_push_block_of_name(name: &str, is_air: bool, hardness: f32, extended: bool) -> RsPushBlock {
    // Vanilla hard-codes piston bodies: retracted bases push, extended ones
    // never move and skip the breakability/reaction checks entirely.
    let piston_base = matches!(name, "piston" | "sticky_piston");
    let fact = block_behaviour_facts().and_then(|facts| facts.block(name));
    RsPushBlock {
        air: is_air,
        immovable: matches!(
            name,
            "obsidian" | "crying_obsidian" | "respawn_anchor" | "reinforced_deepslate"
        ),
        unbreakable: hardness < 0.0,
        piston_base,
        extended: piston_base && extended,
        // `hasBlockEntity` is `block.entityType != null`: the pinned
        // `BlockEntityType.validBlocks` facts answer it; the behaviour facts'
        // `blockEntityType` column is the same membership from the same jar.
        block_entity: crate::block_registry::block_entity_facts().map_or_else(
            || fact.is_some_and(|fact| fact.block_entity_type.is_some()),
            |facts| facts.block_has_block_entity(name),
        ),
        reaction: rs_push_reaction(fact),
        sticky: match name {
            "slime_block" => RsSticky::Slime,
            "honey_block" => RsSticky::Honey,
            _ => RsSticky::None,
        },
    }
}

/// Every `RedstoneWorld` is also a `PistonStructureResolver` world: pushability
/// reads straight off `redstone_block`, and vanilla's Overworld build bounds
/// (`minY = -64`, `height = 384`) apply by default.
impl<W: RedstoneWorld> RsPistonWorld for W {
    fn piston_block(&self, pos: RsPos) -> RsPushBlock {
        self.piston_push_block(pos)
    }

    fn build_height(&self) -> (i32, i32) {
        RedstoneWorld::build_height(self)
    }
}

/// How a retraction's sticky arm resolves inside
/// `PistonBaseBlock.triggerEvent` (dsv.a): `Pull` is the `moveBlocks(false)`
/// that shifts the pulled line back, `RemoveHead` is the `removeBlock(head)`
/// fallback (non-sticky bases, the sticky gate failing, and the action-2
/// drop), and `Ignored` is a `moveBlocks(false)` whose own resolve failed —
/// vanilla discards the result, leaving every cell untouched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RsPistonRetract {
    Pull,
    RemoveHead,
    Ignored,
}

/// Vanilla `PistonBaseBlock.triggerEvent`: resolve the structure through
/// [`rs_piston_resolve`], then let the host move the cells. A retraction
/// first asks `rs_piston_retraction_event` whether the mid-flight block must
/// be dropped instead of pulled; a sticky base additionally gates the pull on
/// the two-out cell (`!isAir`, `isPushable` toward the piston,
/// NORMAL-reaction-or-piston-body) exactly like `triggerEvent`'s `iload 6`
/// chain before calling `moveBlocks(false)`. Returns false when the resolve
/// failed or the host cannot rewrite blocks — the `extended` flag only flips
/// when the move actually applied.
fn rs_piston_apply(
    world: &mut impl RedstoneUpdates,
    pos: RsPos,
    sticky: bool,
    facing: RsDir,
    extending: bool,
    now: u64,
) -> bool {
    let drop_pulled = !extending
        && rs_piston_retraction_event(
            facing,
            world.moving_piston_at(pos.steps(facing, 2), now),
            now,
            world.piston_handling_tick(),
        ) == 2;
    let (plan, retract) = if extending {
        // `moveBlocks` failure vetoes the extension: the event is consumed
        // and the piston stays retracted.
        let Some(plan) = rs_piston_resolve(world, pos, facing, true) else {
            return false;
        };
        (plan, RsPistonRetract::RemoveHead)
    } else if !sticky || drop_pulled {
        // `triggerEvent` (dsv.a 418-421): `id != 1` — the action-2 drop —
        // jumps straight to `removeBlock(head)`; `moveBlocks(false)` and
        // the whole `isPushable` gate are never reached. Non-sticky bases
        // skip the sticky arm the same way (308-312 -> 512).
        (RsPistonPlan::default(), RsPistonRetract::RemoveHead)
    } else {
        // `triggerEvent` sticky arm: the two-out cell must be non-air,
        // pushable toward the piston and NORMAL-or-piston — anything else
        // takes the `removeBlock(head)` arm instead of `moveBlocks(false)`.
        let two_out = pos.steps(facing, 2);
        let gate_block = world.piston_block(two_out);
        let gate = !gate_block.air
            && rs_piston_is_pushable_at(world, two_out, facing.opposite(), false, facing)
            && (gate_block.reaction == RsPushReaction::Normal || gate_block.piston_base);
        if !gate {
            (RsPistonPlan::default(), RsPistonRetract::RemoveHead)
        } else {
            match rs_piston_resolve(world, pos, facing, false) {
                Some(plan) => (plan, RsPistonRetract::Pull),
                // `moveBlocks`' own resolve failed: vanilla ignores the
                // `false` result — the base still contracts but no cell
                // is written, least of all the head.
                None => (RsPistonPlan::default(), RsPistonRetract::Ignored),
            }
        }
    };
    world.apply_piston_plan(pos, facing, extending, &plan, retract, drop_pulled, now)
}

// ---------- Vanilla 1.21.1 observer (dlj) ----------

/// `ObserverBlock`: the 2-game-tick delay between scheduling and each state
/// flip, which is also the whole powered pulse width.
const RS_OBSERVER_PULSE_TICKS: u64 = 2;

/// Vanilla `ObserverBlock.updateShape`: a change at the observed face
/// schedules the next tick, but only while unpowered — a lit observer ignores
/// further updates until its pulse ends.
fn rs_observer_neighbor_update(world: &mut impl RedstoneUpdates, pos: RsPos, changed: RsPos) {
    let RsBlock::Observer { facing, powered } = world.redstone_block(pos) else {
        return;
    };
    if !powered && pos.relative(facing) == changed {
        world.schedule(pos, RS_OBSERVER_PULSE_TICKS, RsTickPriority::Normal);
    }
}

/// Vanilla's `updateShape` fan-out from the *changed* cell: only the observer
/// whose facing points at `changed` may fire, which is exactly what
/// `rs_observer_neighbor_update` checks per candidate position. Hosts call
/// this wherever a block is replaced; the sim's own writers call it too, so
/// observer pulses ride the same entry path as every other notification.
fn rs_notify_block_update(world: &mut impl RedstoneUpdates, changed: RsPos) {
    for dir in RS_NEIGHBOR_UPDATE_ORDER {
        rs_observer_neighbor_update(world, changed.relative(dir), changed);
    }
}

/// Vanilla `PistonBaseBlock.getNeighborSignal` (`dsv.a(ddm, jd, ji)` in the
/// 1.21.1 server jar, sha1 a8ae1f986e20cc91442b6b2b64d62bcd065618d7 — not the
/// sha1 this file's header pins) polls three cell sets and stops at the first
/// hit:
///
/// 1. the piston's six neighbours except the cell it faces;
/// 2. the piston's own cell, read toward DOWN;
/// 3. the five neighbours of the phantom cell above the piston — that cell is
///    skipped in its own scan, so a source two cells up still reaches the
///    piston while the piston cell is left to pass 2.
///
/// Each read is `SignalGetter.hasSignal` = `getSignal(...) > 0`, and
/// `getSignal` is the cell's own weak signal plus, when the cell conducts, the
/// strongest `getDirectSignal` of its six neighbours: [`rs_signal_from`] with
/// dust switched on. Vanilla passes the direction pointing from the receiver to
/// the polled cell, which is the opposite of this file's `toward`.
///
/// Pass 2 cannot fire: it reads the piston's own block state, vanilla registers
/// `piston`/`sticky_piston` with `isRedstoneConductor = never`
/// (`crate::block_registry::BReg::is_redstone_conductor`, pinned across all
/// 26,684 states of the jar), and `PistonBaseBlock` overrides neither
/// `getSignal` nor `getDirectSignal`. The registration is load-bearing rather
/// than incidental — a conducting piston would make pass 2 relay every
/// neighbour of the piston and so undo the facing exclusion from pass 1. The
/// pass stays because parity is with the bytecode, not with the behaviour
/// reachable today.
fn is_piston_powered(world: &impl RedstoneWorld, pos: RsPos, facing: RsDir) -> bool {
    if RsDir::ALL.into_iter().any(|dir| {
        dir != facing && rs_signal_from(world, pos.relative(dir), dir.opposite(), true) != 0
    }) {
        return true;
    }
    if rs_signal_from(world, pos, RsDir::Up, true) != 0 {
        return true;
    }
    RsDir::ALL.into_iter().any(|dir| {
        dir != RsDir::Down
            && rs_signal_from(world, pos.above().relative(dir), dir.opposite(), true) != 0
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(i8)]
enum RsTickPriority {
    ExtremelyHigh = -3,
    VeryHigh = -2,
    High = -1,
    Normal = 0,
}

#[derive(Default)]
struct RsTorchHistory {
    shutoffs: VecDeque<u64>,
}

impl RsTorchHistory {
    const DELAY: u64 = 2;
    const BURNOUT_WINDOW: u64 = 60;
    const BURNOUT_THRESHOLD: usize = 8;
    const COOLDOWN: u64 = 160;

    fn record_shutoff(&mut self, now: u64) -> bool {
        // Mojang's toggle log records lit-to-unlit updates, including the 60 GT boundary.
        while self
            .shutoffs
            .front()
            .is_some_and(|&tick| now - tick > Self::BURNOUT_WINDOW)
        {
            self.shutoffs.pop_front();
        }
        self.shutoffs.push_back(now);
        self.shutoffs.len() >= Self::BURNOUT_THRESHOLD
    }

    fn is_burned_out(&self, now: u64) -> bool {
        self.shutoffs
            .iter()
            .rev()
            .nth(Self::BURNOUT_THRESHOLD - 1)
            .is_some_and(|&tick| now - tick <= Self::BURNOUT_WINDOW)
    }
}

trait RedstoneUpdates: RedstoneWorld {
    fn set_component(&mut self, pos: RsPos, block: RsBlock);
    fn schedule(&mut self, pos: RsPos, delay: u64, priority: RsTickPriority);
    fn torch_histories(&mut self) -> &mut BTreeMap<RsPos, RsTorchHistory>;
    fn dispense(&mut self, pos: RsPos);
    /// Write a tripwire cell's `attached`/`powered` properties. Hosts that let
    /// the entity tick own those flags keep the default no-op.
    fn update_tripwire_cell(&mut self, _pos: RsPos, _wire: RsTripwireWireResult) {}
    /// Move the cells `rs_piston_resolve` decided on: `to_destroy` cells break,
    /// `to_move` cells shift one step in the push direction as real
    /// `moving_piston` flight entities, and the piston head cell transitions.
    /// `retract` is the sticky arm's outcome — `Pull` moves `plan`'s cells,
    /// `RemoveHead` runs vanilla `removeBlock(head)`, `Ignored` writes no
    /// cell at all (a failed `moveBlocks(false)` resolve). `drop_pulled` is
    /// the one-tick-pulse case where the pushed block stays where it landed
    /// (block-event action 2 on the wire). `now` is the game tick the move
    /// applies at — hosts stamp `moving_piston` flight markers with it.
    /// Hosts that cannot rewrite blocks report `false`, which keeps the
    /// piston's `extended` flag off — a move must never half-apply.
    #[allow(clippy::too_many_arguments)]
    fn apply_piston_plan(
        &mut self,
        _pos: RsPos,
        _facing: RsDir,
        _extending: bool,
        _plan: &RsPistonPlan,
        _retract: RsPistonRetract,
        _drop_pulled: bool,
        _now: u64,
    ) -> bool {
        false
    }

    /// Vanilla `blockEvent` fires once per `neighborChanged` pass: a piston
    /// event whose resolve could not move is consumed and only re-arms on the
    /// next update, never in a tight same-tick loop. Hosts that simulate the
    /// device event queue track the consumed positions for the current tick.
    fn piston_event_consumed(&self, _pos: RsPos) -> bool {
        false
    }

    /// Record that `pos`'s piston event ran and failed to apply; suppresses
    /// re-scheduling until the host's next update pass clears the mark.
    fn consume_piston_event(&mut self, _pos: RsPos) {}

    /// `DoorBlock`/`TrapDoorBlock`/`FenceGateBlock.neighborChanged` emit
    /// `Level.playSound` (and the `block_open`/`block_close` game event)
    /// exactly when `OPEN` flips; `opened` is the new flag. Hosts without a
    /// sound surface keep the no-op.
    fn powerable_sound(&mut self, _pos: RsPos, _opened: bool) {}

    /// `NoteBlock.neighborChanged`'s rising edge fires `playNote` — the host
    /// owns the block event, the `above is air || custom_head` gate and the
    /// instrument sound.
    fn play_note_block(&mut self, _pos: RsPos) {}

    /// `BellBlock.neighborChanged`'s rising edge calls `attemptToRing`: emits
    /// `Level.blockEvent(pos, block, 1, facing.get3DDataValue())` and plays
    /// `block.bell.use`.
    fn ring_bell(&mut self, _pos: RsPos, _facing: RsDir) {}

    /// `TntBlock.neighborChanged`: a signal at the cell removes the block
    /// and primes the entity (`TntBlock.explode` + `removeBlock`). The host
    /// owns the cell clear and the spawn; hosts that cannot spawn keep the
    /// no-op.
    fn ignite_tnt(&mut self, _pos: RsPos) {}

    /// `Level.updateNeighbourForOutputSignal`: an analog-output source at `pos`
    /// changed (container contents, cauldron fill, copper bulb toggle, ...).
    /// Vanilla wakes the comparator on each horizontal neighbor, and — when
    /// that neighbor is a solid redstone conductor — the comparator two cells
    /// out, which is how comparators read analog signals through a block.
    /// Only comparators are notified; the scheduled tick re-evaluates drift.
    fn update_neighbour_for_output_signal(&mut self, pos: RsPos)
    where
        Self: Sized,
    {
        for dir in RsDir::HORIZONTAL {
            let neighbor = pos.relative(dir);
            let block = self.redstone_block(neighbor);
            if matches!(block, RsBlock::Comparator(_)) {
                rs_update_device(self, neighbor, block);
            } else if self.is_redstone_conductor(neighbor) {
                let behind = neighbor.relative(dir);
                let block = self.redstone_block(behind);
                if matches!(block, RsBlock::Comparator(_)) {
                    rs_update_device(self, behind, block);
                }
            }
        }
    }
}

#[cfg(test)]
type RsScheduledTick = Reverse<(u64, RsTickPriority, u64, RsPos)>;

/// `RedstoneLampBlock.neighborChanged` — a lamp stays lit this long after its
/// power cut before `tick` reads `powered` again.
const RS_LAMP_OFF_TICKS: u64 = 4;
/// `DispenserBlock.neighborChanged` / `DropperBlock.neighborChanged`.
const RS_DISPENSER_TICKS: u64 = 4;
/// `SculkSensorBlockEntity` — the cooldown phase length and the active phase
/// lengths (`calibrated` variants listen half as long).
const RS_SCULK_COOLDOWN_TICKS: u64 = 10;
const RS_SCULK_ACTIVE_TICKS: u64 = 30;
const RS_SCULK_CALIBRATED_ACTIVE_TICKS: u64 = 10;
/// `PistonBaseBlock.checkIfExtend` — the block event resolves inside the same
/// neighbor update, so the engine queues a same-tick piston tick.
const RS_PISTON_EVENT_TICKS: u64 = 0;

#[cfg(test)]
#[derive(Default)]
struct RedstoneSimGrid {
    blocks: BTreeMap<RsPos, RsBlock>,
    // Dust cells currently stored; `settle` skips the wire relaxation pass
    // in O(1) when this is zero.
    wire_count: usize,
    now: u64,
    next_sequence: u64,
    ticks: BinaryHeap<RsScheduledTick>,
    pending: BTreeMap<RsPos, u64>,
    torches: BTreeMap<RsPos, RsTorchHistory>,
    dispense_events: Vec<RsPos>,
    /// Pistons whose `triggerEvent` resolve failed in the current game tick —
    /// the vanilla "event consumed" rule that stops a powered-but-stuck
    /// piston from re-arming (and re-failing) inside the same tick.
    consumed_piston_events: BTreeSet<RsPos>,
    // Host-surface state the live world serves through `RedstoneBlockWorld`:
    // the sim exposes the same hooks so the canonical engine can exercise the
    // analog, sensor, tripwire and piston paths end to end.
    analog_sources: BTreeMap<RsPos, RsAnalogSource>,
    daylight_envs: BTreeMap<RsPos, (u8, i64, bool, bool)>,
    tripwire_lines: BTreeMap<RsPos, RsTripwireResult>,
    tripwire_cells: BTreeMap<RsPos, RsTripwireWireResult>,
    vibrations: BTreeMap<RsPos, RsSculkVibration>,
    moving_pistons: BTreeMap<RsPos, RsMovingPistonBe>,
    /// The `playSound` effects the powerable families emitted — `(pos, opened)`.
    powerable_sounds: Vec<(RsPos, bool)>,
    /// `playNote` rising-edge events.
    note_block_events: Vec<RsPos>,
    /// `BellBlock.attemptToRing` rising-edge events — `(pos, facing)`.
    bell_rings: Vec<(RsPos, RsDir)>,
    /// Cells a `TntBlock` signal primed.
    ignited_tnt: Vec<RsPos>,
}

/// The world/update traits the redstone fixtures drive the engine through.
/// Production reaches a real world host instead, so these impls are test-only.
#[cfg(test)]
mod redstone_sim_test_support {
    use super::*;

    impl RedstoneWorld for RedstoneSimGrid {
        fn redstone_block(&self, pos: RsPos) -> RsBlock {
            self.blocks.get(&pos).copied().unwrap_or_default()
        }

        fn is_redstone_conductor(&self, pos: RsPos) -> bool {
            matches!(
                self.redstone_block(pos),
                RsBlock::Solid | RsBlock::Lamp { .. } | RsBlock::Dispenser { .. } | RsBlock::Dropper { .. }
            )
        }

        fn is_face_sturdy(&self, pos: RsPos, _face: RsDir) -> bool {
            self.is_redstone_conductor(pos)
                || matches!(self.redstone_block(pos), RsBlock::Glass | RsBlock::RedstoneBlock)
        }

        fn analog_source(&self, pos: RsPos) -> Option<RsAnalogSource> {
            self.analog_sources.get(&pos).cloned()
        }

        fn moving_piston_at(&self, pos: RsPos, _now: u64) -> Option<RsMovingPiston> {
            self.moving_pistons.get(&pos).map(|be| be.projection())
        }

        fn daylight_env(&self, pos: RsPos) -> Option<(u8, i64, bool, bool)> {
            self.daylight_envs.get(&pos).copied()
        }

        fn tripwire_line(&self, pos: RsPos, _facing: RsDir) -> Option<RsTripwireResult> {
            self.tripwire_lines.get(&pos).cloned()
        }

        fn sculk_vibration(&self, pos: RsPos) -> Option<RsSculkVibration> {
            self.vibrations.get(&pos).cloned()
        }
    }

    impl RedstoneSimGrid {
        /// The single writer for `blocks`: air removes the cell, anything else
        /// stores it, and `wire_count` tracks dust for the settle fast path.
        fn write_block(&mut self, pos: RsPos, block: RsBlock) {
            let was_wire = matches!(self.blocks.get(&pos), Some(RsBlock::Wire(_)));
            let is_wire = matches!(block, RsBlock::Wire(_));
            if block == RsBlock::Air {
                self.blocks.remove(&pos);
            } else {
                self.blocks.insert(pos, block);
            }
            self.wire_count = self.wire_count + usize::from(is_wire) - usize::from(was_wire);
        }

        pub(super) fn set_block(&mut self, pos: RsPos, block: RsBlock) {
            // A new placement is a fresh `neighborChanged` pass: consumed piston
            // events re-arm, exactly like vanilla re-checking `checkIfExtend`.
            self.consumed_piston_events.clear();
            if std::mem::discriminant(&self.redstone_block(pos)) != std::mem::discriminant(&block) {
                self.pending.remove(&pos);
                self.torches.remove(&pos);
            }
            self.write_block(pos, block);
            rs_notify_block_update(self, pos);
            self.settle();
        }

        pub(super) fn advance(&mut self, ticks: u64) {
            let target = self.now + ticks;
            while let Some(&Reverse((due, _, sequence, pos))) = self.ticks.peek() {
                if due > target {
                    break;
                }
                self.ticks.pop();
                if self.pending.get(&pos) != Some(&sequence) {
                    continue;
                }
                self.pending.remove(&pos);
                if due > self.now {
                    self.consumed_piston_events.clear();
                }
                self.now = due;
                self.tick_moving_pistons();
                rs_run_tick(self, pos, due);
                self.settle();
            }
            if target > self.now {
                self.consumed_piston_events.clear();
            }
            self.now = target;
            self.tick_moving_pistons();
        }

        /// `PistonMovingBlockEntity.tick`: `progress += 0.5` per game tick and the
        /// moved block lands as a real block at 1.0 — keeping `last_ticked`,
        /// `progress` and `progressO` honest for the sticky retraction drop
        /// check (`getProgress(0)` reads `progressO`).
        fn tick_moving_pistons(&mut self) {
            let now = self.now;
            self.moving_pistons.retain(|_, be| {
                if be.last_ticked < now {
                    let elapsed = now - be.last_ticked;
                    let before = be.progress;
                    be.progress = (be.progress + 0.5 * elapsed as f32).min(1.0);
                    if elapsed > 0 {
                        be.progress_o =
                            (before + 0.5 * (elapsed - 1) as f32).min(1.0);
                    }
                    be.last_ticked = now;
                }
                // `dsy.tick` lands on `progressO >= 1.0` — the tick AFTER
                // `progress` saturates, matching `advance_moving_pistons`.
                be.progress_o < 1.0
            });
        }

        pub(super) fn take_dispense_events(&mut self) -> Vec<RsPos> {
            std::mem::take(&mut self.dispense_events)
        }

        pub(super) fn take_powerable_sounds(&mut self) -> Vec<(RsPos, bool)> {
            std::mem::take(&mut self.powerable_sounds)
        }

        pub(super) fn take_note_block_events(&mut self) -> Vec<RsPos> {
            std::mem::take(&mut self.note_block_events)
        }

        pub(super) fn take_bell_rings(&mut self) -> Vec<(RsPos, RsDir)> {
            std::mem::take(&mut self.bell_rings)
        }

        pub(super) fn take_ignited_tnt(&mut self) -> Vec<RsPos> {
            std::mem::take(&mut self.ignited_tnt)
        }

        fn settle(&mut self) {
            let positions: Vec<_> = self.blocks.keys().copied().collect();
            // With no dust stored the relaxation pass cannot change anything.
            if self.wire_count > 0 {
                rs_settle_wires(self, positions.iter().copied());
            }
            for pos in positions {
                let block = self.redstone_block(pos);
                rs_update_device(self, pos, block);
            }
        }
    }

    impl RedstoneUpdates for RedstoneSimGrid {
        fn set_component(&mut self, pos: RsPos, block: RsBlock) {
            self.write_block(pos, block);
            // An engine write is a block update too: observers facing the cell
            // pulse even when the change came from another device's tick.
            rs_notify_block_update(self, pos);
        }

        fn schedule(&mut self, pos: RsPos, delay: u64, priority: RsTickPriority) {
            if let std::collections::btree_map::Entry::Vacant(entry) = self.pending.entry(pos) {
                let sequence = self.next_sequence;
                self.next_sequence += 1;
                entry.insert(sequence);
                self.ticks
                    .push(Reverse((self.now + delay, priority, sequence, pos)));
            }
        }

        fn torch_histories(&mut self) -> &mut BTreeMap<RsPos, RsTorchHistory> {
            &mut self.torches
        }

        fn dispense(&mut self, pos: RsPos) {
            self.dispense_events.push(pos);
        }

        fn update_tripwire_cell(&mut self, pos: RsPos, wire: RsTripwireWireResult) {
            self.tripwire_cells.insert(pos, wire);
        }

        fn piston_event_consumed(&self, pos: RsPos) -> bool {
            self.consumed_piston_events.contains(&pos)
        }

        fn consume_piston_event(&mut self, pos: RsPos) {
            self.consumed_piston_events.insert(pos);
        }

        fn powerable_sound(&mut self, pos: RsPos, opened: bool) {
            self.powerable_sounds.push((pos, opened));
        }

        fn play_note_block(&mut self, pos: RsPos) {
            self.note_block_events.push(pos);
        }

        fn ring_bell(&mut self, pos: RsPos, facing: RsDir) {
            self.bell_rings.push((pos, facing));
        }

        fn ignite_tnt(&mut self, pos: RsPos) {
            self.write_block(pos, RsBlock::Air);
            rs_notify_block_update(self, pos);
            self.ignited_tnt.push(pos);
        }

        #[allow(clippy::too_many_arguments)]
    fn apply_piston_plan(
            &mut self,
            pos: RsPos,
            facing: RsDir,
            extending: bool,
            plan: &RsPistonPlan,
            retract: RsPistonRetract,
            drop_pulled: bool,
            now: u64,
        ) -> bool {
            let push_dir = if extending { facing } else { facing.opposite() };
            // `Ignored` is a failed `moveBlocks(false)` resolve: vanilla
            // discards the result, so no cell — not even `to_destroy` —
            // is touched. Every other arm vacates the head cell.
            if retract != RsPistonRetract::Ignored {
                // Read the pre-move world first so a contiguous line cannot
                // clobber itself: every target is collected before any
                // origin clears.
                // Extensions always move their resolved cells; `Pull` is the
                // sticky retraction's `moveBlocks(false)`.
                let pull = extending || retract == RsPistonRetract::Pull;
                let moved: Vec<(RsPos, RsBlock)> = if pull {
                    plan.to_move
                        .iter()
                        .map(|&cell| (cell.steps(push_dir, 1), self.redstone_block(cell)))
                        .collect()
                } else {
                    Vec::new()
                };
                // The head cell vacates either way: extension leaves
                // `moving_piston` there, retraction removes it. The sim has
                // no head state, so the cell reads as air — a real host
                // writes `piston_head` here.
                self.write_block(pos.relative(facing), RsBlock::Air);
                for &cell in &plan.to_destroy {
                    self.write_block(cell, RsBlock::Air);
                }
                if pull {
                    for &cell in &plan.to_move {
                        self.write_block(cell, RsBlock::Air);
                    }
                    for (dst, block) in moved {
                        self.write_block(dst, block);
                        // Vanilla moves every pushed cell as a `moving_piston`
                        // block entity: `progress`/`progressO` 0.0 and
                        // `last_ticked` now — the exact state the sticky-drop
                        // check reads on a same-tick or next-tick retraction.
                        self.moving_pistons.insert(
                            dst,
                            RsMovingPistonBe {
                                moved_state: 0,
                                direction: facing,
                                extending,
                                source: false,
                                progress: 0.0,
                                progress_o: 0.0,
                                last_ticked: now,
                            },
                        );
                    }
                } else if drop_pulled
                    && matches!(
                        self.redstone_block(pos),
                        RsBlock::Piston { sticky: true, .. }
                    )
                {
                    // Event 2's sticky arm `finalTick`s the two-out flight
                    // entity in place (`triggerEvent`): the pushed block
                    // stays where it landed. `plan` is empty on this arm —
                    // `moveBlocks(false)` never ran — so the marker to consume
                    // is the cell `checkIfExtend` read, not a plan member.
                    // Deeper flight entities keep flying and land normally;
                    // a non-sticky base never enters this arm, so its pushed
                    // cells land on schedule like vanilla.
                    self.moving_pistons.remove(&pos.steps(facing, 2));
                }
            }
            // The base flips EXTENDED inside the apply (vanilla writes it
            // from `triggerEvent` after `moveBlocks`), so `rs_run_piston_tick`'s
            // post-apply read stays a no-op on every host — including the
            // `Ignored` arm, whose failed `moveBlocks` still lets the base
            // contract.
            if let RsBlock::Piston { sticky, .. } = self.redstone_block(pos) {
                self.write_block(
                    pos,
                    RsBlock::Piston {
                        sticky,
                        facing,
                        extended: extending,
                    },
                );
            }
            true
        }
    }
}

// Seed with non-wire power only. Relaxing from zero clears disconnected cycles
// and computes the final power before writing any wire to the host.
fn rs_settle_wires(world: &mut impl RedstoneUpdates, positions: impl IntoIterator<Item = RsPos>) {
    let mut wires = BTreeMap::new();
    let mut downstream: BTreeMap<RsPos, Vec<RsPos>> = BTreeMap::new();
    let mut queue = VecDeque::new();
    for pos in positions {
        let RsBlock::Wire(wire) = world.redstone_block(pos) else {
            continue;
        };
        let mut updated = wire.with_connections(world, pos);
        updated.power = rs_neighbor_signal(world, pos, false);
        if updated.power > 1 {
            queue.push_back(pos);
        }
        wires.insert(pos, (wire, updated));
        for input in rs_wire_inputs(world, pos) {
            if matches!(world.redstone_block(input), RsBlock::Wire(_)) {
                downstream.entry(input).or_default().push(pos);
            }
        }
    }

    while let Some(pos) = queue.pop_front() {
        let power = wires[&pos].1.power.saturating_sub(1);
        if let Some(receivers) = downstream.get(&pos) {
            for &receiver in receivers {
                let (_, wire) = wires.get_mut(&receiver).expect("wire receiver was indexed");
                if power > wire.power {
                    wire.power = power;
                    if power > 1 {
                        queue.push_back(receiver);
                    }
                }
            }
        }
    }

    for (pos, (wire, updated)) in wires {
        if updated != wire {
            world.set_component(pos, RsBlock::Wire(updated));
        }
    }
}

fn rs_diode_in_front(world: &impl RedstoneWorld, pos: RsPos, facing: RsDir) -> bool {
    world
        .redstone_block(pos.relative(facing))
        .diode_facing()
        .is_some_and(|other| other != facing.opposite())
}

/// The attachment-face power read shared by torch updates and torch ticks.
fn rs_torch_input_powered(world: &impl RedstoneWorld, pos: RsPos, attachment: RsDir) -> bool {
    rs_signal_from(world, pos.relative(attachment), attachment.opposite(), true) != 0
}

/// The single `SculkSensor` block-state constructor for every phase write.
fn rs_sculk_block(
    calibrated: bool,
    facing: RsDir,
    phase: RsSculkPhase,
    power: u8,
    waterlogged: bool,
) -> RsBlock {
    RsBlock::SculkSensor {
        calibrated,
        facing,
        phase,
        power,
        waterlogged,
    }
}

/// Vibration power for an inactive sensor; `Some` always wakes it active.
fn rs_sculk_incoming_power(
    world: &impl RedstoneWorld,
    pos: RsPos,
    calibrated: bool,
    facing: RsDir,
) -> Option<u8> {
    let vibration = world.sculk_vibration(pos)?;
    let range = if calibrated { 16 } else { 8 };
    // `CalibratedSculkSensorBlockEntity$VibrationUser.getBackSignal` (`dqm$a.a`):
    // reads `level.getSignal(pos.relative(facing.getOpposite()), facing.getOpposite())`
    // on the amethyst back face — the same face `CalibratedSculkSensorBlock.getSignal`
    // (`dgl.a`) mutes on output.
    let filter = calibrated
        .then(|| {
            let back = pos.relative(facing.opposite());
            let input = rs_signal_from(world, back, facing, true)
                .max(match world.redstone_block(back) {
                    RsBlock::Wire(wire) => wire.power,
                    _ => 0,
                });
            (input > 0).then_some(input)
        })
        .flatten();
    let evaluation = rs_sculk_sensor_evaluate(&vibration, range, filter, calibrated, Some(0));
    (evaluation.power > 0).then_some(evaluation.power)
}

/// `RepeaterBlock.neighborChanged`: lock + rear-input edge scheduling.
fn rs_update_repeater(
    world: &mut impl RedstoneUpdates,
    pos: RsPos,
    mut repeater: RepeaterBlock,
) -> RsBlock {
    repeater.locked = repeater.is_locked(world, pos);
    let powered = rs_diode_rear_input(world, pos, repeater.facing) != 0;
    if !repeater.locked && repeater.powered != powered {
        let priority = if rs_diode_in_front(world, pos, repeater.facing) {
            RsTickPriority::ExtremelyHigh
        } else if repeater.powered {
            RsTickPriority::VeryHigh
        } else {
            RsTickPriority::High
        };
        world.schedule(pos, repeater.delay_ticks(), priority);
    }
    RsBlock::Repeater(repeater)
}

/// `ComparatorBlock.neighborChanged`: reschedule on (output, powered) drift.
fn rs_update_comparator(world: &mut impl RedstoneUpdates, pos: RsPos, block: RsBlock) -> RsBlock {
    let RsBlock::Comparator(comparator) = block else {
        return block;
    };
    if (comparator.output, comparator.powered) != comparator.evaluate(world, pos) {
        let priority = if rs_diode_in_front(world, pos, comparator.facing) {
            RsTickPriority::High
        } else {
            RsTickPriority::Normal
        };
        world.schedule(pos, ComparatorBlock::DELAY_TICKS, priority);
    }
    block
}

/// `RedstoneLampBlock.neighborChanged`: instant on, 4-tick delayed off.
fn rs_update_lamp(world: &mut impl RedstoneUpdates, pos: RsPos, lit: bool) -> RsBlock {
    let powered = rs_neighbor_signal(world, pos, true) != 0;
    if lit && !powered {
        world.schedule(pos, RS_LAMP_OFF_TICKS, RsTickPriority::Normal);
    }
    RsBlock::Lamp { lit: lit || powered }
}

/// Dispenser/dropper `neighborChanged`: rising-edge tick + `triggered` mirror.
fn rs_update_dispenser(world: &mut impl RedstoneUpdates, pos: RsPos, block: RsBlock) -> RsBlock {
    let triggered = matches!(
        block,
        RsBlock::Dispenser { triggered: true, .. } | RsBlock::Dropper { triggered: true, .. }
    );
    let powered = rs_neighbor_signal(world, pos, true) != 0
        || rs_neighbor_signal(world, pos.above(), true) != 0;
    if !triggered && powered {
        world.schedule(pos, RS_DISPENSER_TICKS, RsTickPriority::Normal);
    }
    block.with_triggered(powered)
}

/// Piston `neighborChanged`: queue the block event unless this tick already
/// consumed a failed one (vanilla's once-per-neighborChanged blockEvent).
fn rs_update_piston(world: &mut impl RedstoneUpdates, pos: RsPos, block: RsBlock) -> RsBlock {
    let RsBlock::Piston { facing, extended, .. } = block else {
        return block;
    };
    if is_piston_powered(world, pos, facing) != extended && !world.piston_event_consumed(pos) {
        world.schedule(pos, RS_PISTON_EVENT_TICKS, RsTickPriority::Normal);
    }
    block
}

/// Dispatch one neighbor-change evaluation to its device-family helper.
fn rs_update_device(world: &mut impl RedstoneUpdates, pos: RsPos, block: RsBlock) {
    if let Some((attachment, lit)) = block.torch_attachment() {
        if rs_torch_input_powered(world, pos, attachment) == lit {
            world.schedule(pos, RsTorchHistory::DELAY, RsTickPriority::Normal);
        }
        return;
    }

    let updated = match block {
        RsBlock::Repeater(repeater) => rs_update_repeater(world, pos, repeater),
        RsBlock::Comparator(..) => rs_update_comparator(world, pos, block),
        RsBlock::Lamp { lit } => rs_update_lamp(world, pos, lit),
        RsBlock::Hopper { facing, .. } => RsBlock::Hopper {
            enabled: rs_neighbor_signal(world, pos, true) == 0,
            facing,
        },
        RsBlock::Dispenser { .. } | RsBlock::Dropper { .. } => rs_update_dispenser(world, pos, block),
        RsBlock::DaylightDetector { inverted, .. } => rs_daylight_eval(world, pos, inverted, block),
        RsBlock::TripwireHook { .. } => rs_tripwire_hook_update(world, pos, block),
        RsBlock::SculkSensor {
            calibrated,
            facing,
            phase: RsSculkPhase::Inactive,
            waterlogged,
            ..
        } => match rs_sculk_incoming_power(world, pos, calibrated, facing) {
            Some(power) => {
                world.schedule(
                    pos,
                    [RS_SCULK_ACTIVE_TICKS, RS_SCULK_CALIBRATED_ACTIVE_TICKS]
                        [usize::from(calibrated)],
                    RsTickPriority::Normal,
                );
                rs_sculk_block(calibrated, facing, RsSculkPhase::Active, power, waterlogged)
            }
            None => block,
        },
        RsBlock::Piston { .. } => rs_update_piston(world, pos, block),
        // `DoorBlock.neighborChanged` + `DoorBlock.updateShape`: the flag is
        // `hasNeighborSignal` at the own cell OR at the paired half — power
        // wired to either half opens the whole door. `POWERED` is the latch;
        // `OPEN` follows it, the flip plays the door's open/close sound once,
        // and the paired half mirrors `OPEN`/`POWERED` immediately so vertical
        // carried power (where the far half sits 3 cells from the source,
        // outside `rs_extend_neighborhood`'s ±2 scan) never splits the door.
        RsBlock::Door {
            block_id,
            facing,
            half,
            hinge,
            open,
            powered,
        } => {
            let other = match half {
                RsDoorHalf::Lower => pos.above(),
                RsDoorHalf::Upper => pos.relative(RsDir::Down),
            };
            let flag = rs_neighbor_signal(world, pos, true) != 0
                || rs_neighbor_signal(world, other, true) != 0;
            if flag == powered {
                block
            } else {
                if open != flag {
                    world.powerable_sound(pos, flag);
                }
                if let RsBlock::Door {
                    block_id: other_id,
                    facing: other_facing,
                    half: other_half,
                    hinge: other_hinge,
                    open: other_open,
                    powered: other_powered,
                } = world.redstone_block(other)
                {
                    if other_id == block_id
                        && other_half != half
                        && (other_open != flag || other_powered != flag)
                    {
                        world.set_component(
                            other,
                            RsBlock::Door {
                                block_id: other_id,
                                facing: other_facing,
                                half: other_half,
                                hinge: other_hinge,
                                open: flag,
                                powered: flag,
                            },
                        );
                    }
                }
                RsBlock::Door {
                    block_id,
                    facing,
                    half,
                    hinge,
                    open: flag,
                    powered: flag,
                }
            }
        }
        // `TrapDoorBlock.neighborChanged`: the same `POWERED`/`OPEN` latch
        // shape on a single cell.
        RsBlock::TrapDoor {
            block_id,
            facing,
            half,
            open,
            powered,
            waterlogged,
        } => {
            let flag = rs_neighbor_signal(world, pos, true) != 0;
            if flag == powered {
                block
            } else {
                if open != flag {
                    world.powerable_sound(pos, flag);
                }
                RsBlock::TrapDoor {
                    block_id,
                    facing,
                    half,
                    open: flag,
                    powered: flag,
                    waterlogged,
                }
            }
        }
        // `FenceGateBlock.neighborChanged`: `POWERED` and `OPEN` are written
        // together under the powered latch.
        RsBlock::FenceGate {
            block_id,
            facing,
            in_wall,
            open,
            powered,
        } => {
            let flag = rs_neighbor_signal(world, pos, true) != 0;
            if flag == powered {
                block
            } else {
                if open != flag {
                    world.powerable_sound(pos, flag);
                }
                RsBlock::FenceGate {
                    block_id,
                    facing,
                    in_wall,
                    open: flag,
                    powered: flag,
                }
            }
        }
        // `NoteBlock.neighborChanged`: `POWERED` is the rising-edge latch;
        // the rising edge fires `playNote` — the host resolves the gate and
        // the sound.
        RsBlock::NoteBlock {
            instrument,
            note,
            powered,
        } => {
            let flag = rs_neighbor_signal(world, pos, true) != 0;
            if flag == powered {
                block
            } else {
                if flag {
                    world.play_note_block(pos);
                }
                RsBlock::NoteBlock {
                    instrument,
                    note,
                    powered: flag,
                }
            }
        }
        // `TntBlock.neighborChanged`: a signal at the cell primes the entity
        // and removes the block; the clear and the spawn are host effects.
        // TNT carries no `powered` property — no latch.
        RsBlock::Tnt { .. } => {
            if rs_neighbor_signal(world, pos, true) != 0 {
                world.ignite_tnt(pos);
            }
            block
        }
        // `BellBlock.neighborChanged`: `POWERED` is the rising-edge latch;
        // the rising edge rings the bell in its facing direction.
        RsBlock::Bell {
            attachment,
            facing,
            powered,
        } => {
            let flag = rs_neighbor_signal(world, pos, true) != 0;
            if flag == powered {
                block
            } else {
                if flag {
                    world.ring_bell(pos, facing);
                }
                RsBlock::Bell {
                    attachment,
                    facing,
                    powered: flag,
                }
            }
        }
        // `PoweredRailBlock.updateState`: powered by direct neighbor signal or
        // up-to-8-block propagation along same-type collinear rails.
        RsBlock::PoweredRail {
            activator,
            shape,
            powered,
            waterlogged,
        } => {
            let next_powered = rs_neighbor_signal(world, pos, true) != 0
                || rs_find_powered_rail_signal(world, pos, activator, shape, true, 0)
                || rs_find_powered_rail_signal(world, pos, activator, shape, false, 0);
            if next_powered == powered {
                block
            } else {
                RsBlock::PoweredRail {
                    activator,
                    shape,
                    powered: next_powered,
                    waterlogged,
                }
            }
        }
        _ => block,
    };
    if updated != block {
        world.set_component(pos, updated);
    }
}

/// `PoweredRailBlock.findPoweredRailSignal`: walks up to 8 collinear rails of
/// the same block (`powered_rail` vs `activator_rail`), following flat and
/// ascending transitions, to see whether an already-powered rail in the line
/// is backed by a direct redstone signal.
fn rs_find_powered_rail_signal(
    world: &impl RedstoneWorld,
    pos: RsPos,
    activator: bool,
    shape: RsRailShape,
    search_forward: bool,
    recursion_count: u8,
) -> bool {
    if recursion_count >= 8 {
        return false;
    }
    let RsPos(mut x, mut y, mut z) = pos;
    let mut check_below = true;
    let axis_shape = match shape {
        RsRailShape::NorthSouth => {
            if search_forward {
                z += 1;
            } else {
                z -= 1;
            }
            RsRailShape::NorthSouth
        }
        RsRailShape::EastWest => {
            if search_forward {
                x -= 1;
            } else {
                x += 1;
            }
            RsRailShape::EastWest
        }
        RsRailShape::AscendingEast => {
            if search_forward {
                x -= 1;
            } else {
                x += 1;
                y += 1;
                check_below = false;
            }
            RsRailShape::EastWest
        }
        RsRailShape::AscendingWest => {
            if search_forward {
                x -= 1;
                y += 1;
                check_below = false;
            } else {
                x += 1;
            }
            RsRailShape::EastWest
        }
        RsRailShape::AscendingNorth => {
            if search_forward {
                z += 1;
            } else {
                z -= 1;
                y += 1;
                check_below = false;
            }
            RsRailShape::NorthSouth
        }
        RsRailShape::AscendingSouth => {
            if search_forward {
                z += 1;
                y += 1;
                check_below = false;
            } else {
                z -= 1;
            }
            RsRailShape::NorthSouth
        }
    };
    if rs_is_same_rail_with_power(
        world,
        RsPos(x, y, z),
        activator,
        search_forward,
        recursion_count,
        axis_shape,
    ) {
        return true;
    }
    check_below
        && rs_is_same_rail_with_power(
            world,
            RsPos(x, y - 1, z),
            activator,
            search_forward,
            recursion_count,
            axis_shape,
        )
}

/// `PoweredRailBlock.isSameRailWithPower`: verifies same rail type, compatible
/// axis, and `POWERED == true`, then either confirms a direct signal at `pos`
/// or recurses one step further along the track.
fn rs_is_same_rail_with_power(
    world: &impl RedstoneWorld,
    pos: RsPos,
    activator: bool,
    search_forward: bool,
    recursion_count: u8,
    axis_shape: RsRailShape,
) -> bool {
    let RsBlock::PoweredRail {
        activator: next_activator,
        shape: next_shape,
        powered: next_powered,
        ..
    } = world.redstone_block(pos)
    else {
        return false;
    };
    if next_activator != activator {
        return false;
    }
    if axis_shape == RsRailShape::EastWest
        && matches!(
            next_shape,
            RsRailShape::NorthSouth | RsRailShape::AscendingNorth | RsRailShape::AscendingSouth
        )
    {
        return false;
    }
    if axis_shape == RsRailShape::NorthSouth
        && matches!(
            next_shape,
            RsRailShape::EastWest | RsRailShape::AscendingEast | RsRailShape::AscendingWest
        )
    {
        return false;
    }
    if next_powered {
        rs_neighbor_signal(world, pos, true) != 0
            || rs_find_powered_rail_signal(
                world,
                pos,
                next_activator,
                next_shape,
                search_forward,
                recursion_count + 1,
            )
    } else {
        false
    }
}

/// Re-read the environment for a daylight detector and reschedule the next
/// refresh; `None` env keeps the stored `power` like a vanilla unloaded beam.
fn rs_daylight_eval(
    world: &mut impl RedstoneUpdates,
    pos: RsPos,
    inverted: bool,
    block: RsBlock,
) -> RsBlock {
    let Some((sky_light, day_time, raining, thundering)) = world.daylight_env(pos) else {
        return block;
    };
    world.schedule(pos, 1, RsTickPriority::Normal);
    RsBlock::DaylightDetector {
        inverted,
        power: rs_daylight_detector_signal(sky_light, day_time, raining, thundering, inverted),
    }
}

/// Rescan the line the hook faces, pushing `attached`/`powered` back into the
/// wire cells before reporting the hook's own flags.
fn rs_tripwire_hook_update(world: &mut impl RedstoneUpdates, pos: RsPos, block: RsBlock) -> RsBlock {
    let RsBlock::TripwireHook { facing, .. } = block else {
        return block;
    };
    let Some(result) = world.tripwire_line(pos, facing) else {
        return block;
    };
    let mut cell_pos = pos;
    for wire in &result.wires {
        cell_pos = cell_pos.relative(facing);
        world.update_tripwire_cell(cell_pos, *wire);
    }
    RsBlock::TripwireHook {
        facing,
        attached: result.attached,
        powered: result.powered,
    }
}

/// Torch tick: shutoff recording/burnout, relight when unpowered.
fn rs_run_torch_tick(
    world: &mut impl RedstoneUpdates,
    pos: RsPos,
    block: RsBlock,
    attachment: RsDir,
    lit: bool,
    now: u64,
) {
    let powered = rs_torch_input_powered(world, pos, attachment);
    if lit && powered {
        if world
            .torch_histories()
            .entry(pos)
            .or_default()
            .record_shutoff(now)
        {
            world.schedule(pos, RsTorchHistory::COOLDOWN, RsTickPriority::Normal);
        }
        world.set_component(pos, block.with_torch_lit(false));
    } else if !lit
        && !powered
        && !world
            .torch_histories()
            .get(&pos)
            .is_some_and(|history| history.is_burned_out(now))
    {
        world.set_component(pos, block.with_torch_lit(true));
    }
}

/// `RepeaterBlock.tick`: resolve the queued edge against the rear input.
fn rs_run_repeater_tick(
    world: &mut impl RedstoneUpdates,
    pos: RsPos,
    mut repeater: RepeaterBlock,
) -> RsBlock {
    let input = rs_diode_rear_input(world, pos, repeater.facing) != 0;
    if !repeater.powered && !input {
        // A queued rising edge still turns on after the input falls.
        world.schedule(pos, repeater.delay_ticks(), RsTickPriority::VeryHigh);
    }
    repeater.powered = !repeater.powered || input;
    RsBlock::Repeater(repeater)
}

/// `ComparatorBlock.tick`: refresh output; subtract writes POWERED only on change.
fn rs_run_comparator_tick(world: &mut impl RedstoneUpdates, pos: RsPos, block: RsBlock) -> RsBlock {
    let RsBlock::Comparator(mut comparator) = block else {
        return block;
    };
    let (output, powered) = comparator.evaluate(world, pos);
    if output != comparator.output || comparator.mode == RsComparatorMode::Compare {
        comparator.powered = powered;
        comparator.output = output;
        world.set_component(pos, RsBlock::Comparator(comparator));
    }
    block
}

/// `PistonBaseBlock.triggerEvent`: resolve + apply; failed moves consume
/// the event so `rs_update_device` cannot re-arm it this tick.
fn rs_run_piston_tick(world: &mut impl RedstoneUpdates, pos: RsPos, now: u64, block: RsBlock) -> RsBlock {
    let RsBlock::Piston {
        facing,
        sticky,
        extended,
    } = block
    else {
        return block;
    };
    if is_piston_powered(world, pos, facing) == extended {
        return block;
    }
    if rs_piston_apply(world, pos, sticky, facing, !extended, now) {
        // `apply_piston_plan` owns the cell's state now: an extension writes
        // `extended=true` itself (vanilla's flag-67 base write) and a
        // retraction swaps the base for `moving_piston` carrying the
        // retracted default — the post-apply read is the honest answer and
        // `set_component` sees the cell already matches.
        world.redstone_block(pos)
    } else {
        world.consume_piston_event(pos);
        block
    }
}

/// Dispatch one scheduled tick to its device-family helper.
fn rs_run_tick(world: &mut impl RedstoneUpdates, pos: RsPos, now: u64) {
    let block = world.redstone_block(pos);
    if let Some((attachment, lit)) = block.torch_attachment() {
        rs_run_torch_tick(world, pos, block, attachment, lit, now);
        return;
    }

    if matches!(block, RsBlock::DaylightDetector { .. } | RsBlock::TripwireHook { .. }) {
        // These sensors poll their environment; the scheduled tick is just the
        // next refresh of the same neighbor-change evaluation.
        rs_update_device(world, pos, block);
        return;
    }

    let updated = match block {
        RsBlock::Repeater(repeater) if !repeater.is_locked(world, pos) => {
            rs_run_repeater_tick(world, pos, repeater)
        }
        RsBlock::Comparator(..) => rs_run_comparator_tick(world, pos, block),
        RsBlock::Lamp { lit: true } if rs_neighbor_signal(world, pos, true) == 0 => {
            RsBlock::Lamp { lit: false }
        }
        RsBlock::SculkSensor {
            calibrated,
            facing,
            phase,
            waterlogged,
            ..
        } if phase != RsSculkPhase::Inactive => {
            if phase == RsSculkPhase::Active {
                world.schedule(pos, RS_SCULK_COOLDOWN_TICKS, RsTickPriority::Normal);
            }
            let next = if phase == RsSculkPhase::Active {
                RsSculkPhase::Cooldown
            } else {
                RsSculkPhase::Inactive
            };
            rs_sculk_block(calibrated, facing, next, 0, waterlogged)
        }
        RsBlock::Dispenser { .. } | RsBlock::Dropper { .. } => {
            world.dispense(pos);
            block
        }
        // Vanilla `TargetBlock.tick`: the pulse scheduled at hit time clears
        // the stored power — `rs_target_projectile_hit` wrote both.
        RsBlock::Target { .. } => RsBlock::Target { power: 0 },
        RsBlock::Piston { .. } => rs_run_piston_tick(world, pos, now, block),
        // Vanilla ObserverBlock.tick: a powered observer turns off; an
        // unpowered one turns on and schedules the off-edge 2 ticks out, so
        // each observed change produces a 2-game-tick high pulse.
        RsBlock::Observer { facing, powered } => RsBlock::Observer { facing, powered: !powered },
        _ => block,
    };
    if updated != block {
        world.set_component(pos, updated);
        // Vanilla `ObserverBlock.tick` first writes POWERED=true, which
        // notifies observers watching this block, then schedules its own
        // powered-off tick. Preserve that subTickOrder when both are due at
        // the same game tick.
        if matches!(block, RsBlock::Observer { powered: false, .. }) {
            world.schedule(pos, RS_OBSERVER_PULSE_TICKS, RsTickPriority::Normal);
        }
    }
}

#[cfg(test)]
mod redstone_tests {
    use super::*;
    #[cfg(megu_vanilla_data)]
    use crate::json::jparse;

    const ORIGIN: RsPos = RsPos(0, 0, 0);

    #[test]
    fn direction_table_pins_offsets_opposites_rotations_and_axes() {
        let expected = [
            (RsDir::Down, (0, -1, 0), RsDir::Down, RsDir::Down, RsAxis::Y),
            (RsDir::Up, (0, 1, 0), RsDir::Up, RsDir::Up, RsAxis::Y),
            (RsDir::North, (0, 0, -1), RsDir::East, RsDir::West, RsAxis::Z),
            (RsDir::South, (0, 0, 1), RsDir::West, RsDir::East, RsAxis::Z),
            (RsDir::West, (-1, 0, 0), RsDir::North, RsDir::South, RsAxis::X),
            (RsDir::East, (1, 0, 0), RsDir::South, RsDir::North, RsAxis::X),
        ];
        assert_eq!(RsDir::ALL.len(), expected.len());
        for (dir, offset, clockwise, counterclockwise, axis) in expected {
            assert_eq!(dir.offset(), offset, "{dir:?} offset");
            assert_eq!(dir.opposite().opposite(), dir, "{dir:?} opposite closure");
            assert_eq!(dir.right(), clockwise, "{dir:?} clockwise");
            assert_eq!(
                dir.left(),
                counterclockwise,
                "{dir:?} counterclockwise"
            );
            assert_eq!(dir.axis(), axis, "{dir:?} axis");
            let mut cw = dir;
            let mut ccw = dir;
            for _ in 0..4 {
                cw = cw.right();
                ccw = ccw.left();
            }
            assert_eq!(cw, dir, "{dir:?} 4x clockwise closure");
            assert_eq!(ccw, dir, "{dir:?} 4x counterclockwise closure");
        }
    }

    #[cfg(megu_vanilla_data)]
    fn registered(reg: &BReg, name: &str, properties: &[(&str, &str)]) -> u32 {
        let properties = properties
            .iter()
            .map(|&(key, value)| (key.into(), value.into()))
            .collect::<Vec<_>>();
        reg.checked_state(name, &properties)
            .unwrap_or_else(|| panic!("missing 1.21.1 state {name} {properties:?}"))
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn registry_codec_round_trips_every_supported_1211_state() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        let asset = std::fs::read("assets/block_states_1211.json").unwrap();
        let states = jparse(&asset).unwrap();
        let mut count = 0;
        for entry in states.get("blocks").unwrap().as_arr().unwrap() {
            let row = entry.as_arr().unwrap();
            let name = row[0].str();
            let name = name.strip_prefix("minecraft:").unwrap_or(name);
            let start = row[1].num() as u32;
            let len = row[2].num() as u32;
            let modeled = matches!(
                name,
                "air"
                    | "redstone_wire"
                    | "repeater"
                    | "comparator"
                    | "redstone_torch"
                    | "redstone_wall_torch"
                    | "lever"
                    | "observer"
                    | "target"
                    | "redstone_block"
                    | "redstone_lamp"
                    | "hopper"
                    | "piston"
                    | "sticky_piston"
                    | "dispenser"
                    | "dropper"
                    | "daylight_detector"
                    | "tripwire_hook"
                    | "sculk_sensor"
                    | "calibrated_sculk_sensor"
                    | "lightning_rod"
                    | "tnt"
                    | "note_block"
                    | "jukebox"
                    | "trapped_chest"
                    | "bell"
                    | "powered_rail"
                    | "activator_rail"
            ) || name == "detector_rail"
                || reg.in_tag(start, "minecraft:buttons")
                || reg.in_tag(start, "minecraft:pressure_plates")
                || reg.in_tag(start, "minecraft:doors")
                || reg.in_tag(start, "minecraft:trapdoors")
                || reg.in_tag(start, "minecraft:fence_gates");
            // Signal-source views whose material (plates), `SHAPE` (rails), or
            // block-entity/chest state (jukebox, trapped_chest) is not part of
            // the modelled signal: `rs_block_from_state` answers them,
            // `state_from_rs_block` refuses to guess the missing property, and
            // the host writes their state directly.
            let read_only = reg.in_tag(start, "minecraft:pressure_plates")
                || matches!(name, "detector_rail" | "jukebox" | "trapped_chest");
            if name == "redstone_wire" {
                assert_eq!(len, 16 * 3u32.pow(4), "wire power and connection states");
            }
            for state in start..start + len {
                let block = rs_block_from_state(reg, state);
                assert_eq!(
                    !matches!(block, RsBlock::RegistryState(_)),
                    modeled,
                    "{name} state {state}"
                );
                assert_eq!(
                    state_from_rs_block(reg, &block),
                    if read_only { None } else { Some(state) },
                    "{name} state {state}"
                );
                count += 1;
            }
        }
        assert_eq!(count, reg.state_count());
        let invalid = rs_block_from_state(reg, u32::MAX);
        assert_eq!(invalid, RsBlock::RegistryState(u32::MAX));
        assert_eq!(state_from_rs_block(reg, &invalid), None);
        assert_eq!(
            state_from_rs_block(
                reg,
                &RsBlock::Wire(RedStoneWireBlock {
                    power: 16,
                    ..RedStoneWireBlock::default()
                })
            ),
            None
        );
    }

    /// P0-1/P0-2/P0-3: the three canonical sources are decoded from registry
    /// *properties* (`powered` / `power` / `facing`), never from a numeric
    /// state id, and the lightning rod re-encodes because its state is exactly
    /// those two properties.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn registry_decodes_plates_rails_and_rods_from_their_properties() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();

        // Wooden/stone plates store `POWERED`; `getSignalForState` maps it to 15.
        for name in [
            "stone_pressure_plate",
            "oak_pressure_plate",
            "mangrove_pressure_plate",
            "polished_blackstone_pressure_plate",
        ] {
            assert_eq!(
                rs_block_from_state(reg, registered(reg, name, &[("powered", "false")])),
                RsBlock::PressurePlate { power: 0 },
                "{name}"
            );
            assert_eq!(
                rs_block_from_state(reg, registered(reg, name, &[("powered", "true")])),
                RsBlock::PressurePlate { power: 15 },
                "{name}"
            );
        }
        // The weighted plates store the analog `POWER` directly.
        for name in [
            "heavy_weighted_pressure_plate",
            "light_weighted_pressure_plate",
        ] {
            for power in [0u8, 7, 15] {
                let value = power.to_string();
                assert_eq!(
                    rs_block_from_state(reg, registered(reg, name, &[("power", value.as_str())])),
                    RsBlock::PressurePlate { power },
                    "{name} {power}"
                );
            }
        }

        for powered in ["false", "true"] {
            assert_eq!(
                rs_block_from_state(reg, registered(reg, "detector_rail", &[("powered", powered)])),
                RsBlock::DetectorRail {
                    powered: powered == "true"
                }
            );
        }

        for facing in ["up", "down", "north", "east"] {
            let state = registered(
                reg,
                "lightning_rod",
                &[("facing", facing), ("powered", "true")],
            );
            let block = rs_block_from_state(reg, state);
            assert_eq!(
                block,
                RsBlock::LightningRod {
                    powered: true,
                    facing: RsDir::from_property(facing).unwrap(),
                    waterlogged: false,
                }
            );
            assert_eq!(state_from_rs_block(reg, &block), Some(state), "{facing}");
        }

        // The same view of an unpowered rod reads 0 while still answering the
        // wire-shape predicate.
        let idle = rs_block_from_state(
            reg,
            registered(reg, "lightning_rod", &[("facing", "up"), ("powered", "false")]),
        );
        assert_eq!(idle.weak_signal(RsDir::East), 0);
        assert_eq!(idle.direct_signal(RsDir::Down), 0);
        assert!(rs_should_connect_to(idle, Some(RsDir::East)));
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn registry_conductor_and_support_use_native_state_flags() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        world.states.extend([
            (RsPos(0, 0, 0), registered(reg, "stone", &[])),
            (RsPos(1, 0, 0), registered(reg, "glass", &[])),
            (
                RsPos(3, 0, 0),
                registered(reg, "oak_slab", &[("type", "bottom")]),
            ),
        ]);
        let adapter = RedstoneWorldAdapter::new(reg, &mut world, &mut torches);
        assert!(adapter.is_redstone_conductor(ORIGIN));
        for x in 1..=3 {
            assert!(!adapter.is_redstone_conductor(RsPos(x, 0, 0)), "x={x}");
        }
        assert!(adapter.is_face_sturdy(ORIGIN, RsDir::Up));
        assert!(adapter.is_face_sturdy(RsPos(1, 0, 0), RsDir::Up));
        assert!(!adapter.is_face_sturdy(RsPos(2, 0, 0), RsDir::Up));
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn registry_states_drive_torch_wire_repeater_lamp_circuit() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        let [torch, wire, repeater, lamp] = [0, 1, 2, 3].map(|x| RsPos(x, 1, 0));
        let stone = registered(reg, "stone", &[]);
        world.states.extend([
            (ORIGIN, stone),
            (RsPos(1, 0, 0), stone),
            (RsPos(2, 0, 0), stone),
            (torch, registered(reg, "redstone_torch", &[("lit", "true")])),
            (wire, registered(reg, "redstone_wire", &[("power", "0")])),
            (
                repeater,
                registered(
                    reg,
                    "repeater",
                    &[("facing", "west"), ("delay", "1"), ("powered", "false")],
                ),
            ),
            (lamp, registered(reg, "redstone_lamp", &[("lit", "false")])),
        ]);
        let prop = |world: &MemoryWorld, pos, key| reg.get_prop(world.state_at(pos), key);

        RedstoneWorldAdapter::new(reg, &mut world, &mut torches)
            .propagate(&[torch, wire, repeater, lamp]);
        assert_eq!(prop(&world, wire, "power").as_deref(), Some("15"));
        assert_eq!(prop(&world, repeater, "powered").as_deref(), Some("false"));
        assert!(world
            .pending
            .iter()
            .any(|&(due, tick)| due == 2 && tick.pos == repeater));

        world.advance(2, &mut torches);
        assert_eq!(prop(&world, repeater, "powered").as_deref(), Some("true"));
        assert_eq!(prop(&world, lamp, "lit").as_deref(), Some("true"));

        world.advance(3, &mut torches);
        let source = RsPos(-1, 0, 0);
        world.states.insert(
            source,
            registered(
                reg,
                "lever",
                &[("face", "wall"), ("facing", "west"), ("powered", "true")],
            ),
        );
        RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[source]);
        assert!(world
            .pending
            .iter()
            .any(|&(due, tick)| due == 5 && tick.pos == torch));
        world.advance(5, &mut torches);
        assert_eq!(prop(&world, torch, "lit").as_deref(), Some("false"));
        assert_eq!(prop(&world, wire, "power").as_deref(), Some("0"));
        world.advance(7, &mut torches);
        assert_eq!(prop(&world, repeater, "powered").as_deref(), Some("false"));
        assert_eq!(prop(&world, lamp, "lit").as_deref(), Some("true"));
        world.advance(11, &mut torches);
        assert_eq!(prop(&world, lamp, "lit").as_deref(), Some("false"));
    }

    fn wire() -> RsBlock {
        RsBlock::Wire(RedStoneWireBlock::default())
    }

    fn dust(grid: &RedstoneSimGrid, pos: RsPos) -> RedStoneWireBlock {
        let RsBlock::Wire(wire) = grid.redstone_block(pos) else {
            panic!("no wire at {pos:?}");
        };
        wire
    }

    fn repeater(facing: RsDir, delay: u8) -> RsBlock {
        RsBlock::Repeater(RepeaterBlock {
            facing,
            delay,
            powered: false,
            locked: false,
        })
    }

    fn repeater_state(grid: &RedstoneSimGrid, pos: RsPos) -> (bool, bool) {
        let RsBlock::Repeater(repeater) = grid.redstone_block(pos) else {
            panic!("no repeater at {pos:?}");
        };
        (repeater.powered, repeater.locked)
    }

    fn comparator(facing: RsDir, mode: RsComparatorMode, output: u8) -> RsBlock {
        RsBlock::Comparator(ComparatorBlock {
            facing,
            mode,
            powered: output > 0,
            output,
        })
    }

    #[test]
    fn wire_decays_to_zero_and_clears_after_source_removal() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut grid = RedstoneSimGrid::default();
        for x in (1..=16).rev() {
            grid.set_block(RsPos(x, 0, 0), wire());
        }

        grid.set_block(ORIGIN, RsBlock::RedstoneBlock);
        let levels: Vec<_> = (1..=16)
            .map(|x| dust(&grid, RsPos(x, 0, 0)).power)
            .collect();
        assert_eq!(levels, (0..=15).rev().collect::<Vec<_>>());

        let first_wire = grid.redstone_block(RsPos(1, 0, 0));
        assert_eq!(first_wire.weak_signal(RsDir::Down), 15);
        assert_eq!(first_wire.weak_signal(RsDir::Up), 0);
        assert_eq!(first_wire.weak_signal(RsDir::East), 15);
        assert_eq!(first_wire.weak_signal(RsDir::North), 0);

        grid.set_block(ORIGIN, RsBlock::Air);
        for x in 1..=16 {
            assert_eq!(dust(&grid, RsPos(x, 0, 0)).power, 0, "wire {x}");
        }
    }

    #[test]
    fn strong_power_crosses_one_conductor_but_weak_power_does_not() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut grid = RedstoneSimGrid::default();
        let source = RsPos(-1, 0, 0);
        let output = RsPos(1, 0, 0);
        grid.set_block(ORIGIN, RsBlock::Solid);
        grid.set_block(output, wire());
        grid.set_block(
            source,
            RsBlock::Source {
                weak: 15,
                strong: 0,
            },
        );
        assert_eq!(dust(&grid, output).power, 0);
        assert_eq!(rs_signal_from(&grid, ORIGIN, RsDir::East, true), 0);

        grid.set_block(source, RsBlock::RedstoneBlock);
        assert_eq!(dust(&grid, output).power, 0);

        grid.set_block(
            source,
            RsBlock::Source {
                weak: 15,
                strong: 11,
            },
        );
        assert_eq!(dust(&grid, output).power, 11);
        assert_eq!(rs_signal_from(&grid, ORIGIN, RsDir::East, true), 11);
        assert_eq!(grid.redstone_block(ORIGIN).direct_signal(RsDir::East), 0);

        let further = RsPos(0, 0, 1);
        grid.set_block(further, RsBlock::Solid);
        assert_eq!(rs_signal_from(&grid, further, RsDir::South, true), 0);

        grid.set_block(ORIGIN, RsBlock::Glass);
        assert_eq!(dust(&grid, output).power, 0);
    }

    #[test]
    fn dust_can_power_a_consumer_through_a_solid_block_without_feeding_dust() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut grid = RedstoneSimGrid::default();
        let input = RsPos(-1, 0, 0);
        let output = RsPos(1, 0, 0);
        let lamp = RsPos(0, 0, 1);
        grid.set_block(ORIGIN, RsBlock::Solid);
        grid.set_block(input, wire());
        grid.set_block(output, wire());
        grid.set_block(lamp, RsBlock::Lamp { lit: false });
        grid.set_block(RsPos(-2, 0, 0), RsBlock::RedstoneBlock);

        assert_eq!(grid.redstone_block(lamp), RsBlock::Lamp { lit: true });
        assert_eq!(dust(&grid, input).power, 15);
        assert_eq!(dust(&grid, output).power, 0);
    }

    #[test]
    fn wire_steps_both_ways_and_the_lower_cover_controls_the_connection() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut grid = RedstoneSimGrid::default();
        let upper_support = RsPos(1, 0, 0);
        let upper = upper_support.above();
        let low_source = RsPos(-1, 0, 0);
        let high_source = RsPos(2, 1, 0);
        let east = RsDir::East.horizontal_index().unwrap();
        let west = RsDir::West.horizontal_index().unwrap();

        grid.set_block(ORIGIN, wire());
        grid.set_block(upper_support, RsBlock::Solid);
        grid.set_block(upper, wire());
        grid.set_block(low_source, RsBlock::RedstoneBlock);
        assert_eq!(dust(&grid, ORIGIN).connections[east], RsWireConnection::Up);
        assert_eq!(dust(&grid, upper).connections[west], RsWireConnection::Side);
        assert_eq!(dust(&grid, upper).power, 14);

        grid.set_block(ORIGIN.above(), RsBlock::Solid);
        assert_eq!(dust(&grid, upper).power, 0);
        grid.set_block(ORIGIN.above(), RsBlock::Glass);
        assert_eq!(dust(&grid, upper).power, 14);

        grid.set_block(low_source, RsBlock::Air);
        grid.set_block(high_source, RsBlock::RedstoneBlock);
        assert_eq!(dust(&grid, ORIGIN).power, 14);
        grid.set_block(ORIGIN.above(), RsBlock::Solid);
        assert_eq!(dust(&grid, ORIGIN).power, 0);

        // A glass stair supports the top dust but only the upper wire reads across it.
        grid.set_block(ORIGIN.above(), RsBlock::Glass);
        grid.set_block(upper_support, RsBlock::Glass);
        assert_eq!(dust(&grid, ORIGIN).power, 0);
        grid.set_block(high_source, RsBlock::Air);
        grid.set_block(low_source, RsBlock::RedstoneBlock);
        assert_eq!(dust(&grid, upper).power, 14);
    }

    #[test]
    fn floor_and_wall_torches_invert_the_attachment_after_two_ticks() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut grid = RedstoneSimGrid::default();
        let floor = ORIGIN.above();
        let wall = ORIGIN.relative(RsDir::East);
        let input = ORIGIN.relative(RsDir::West);
        grid.set_block(ORIGIN, RsBlock::Solid);
        grid.set_block(floor, RsBlock::Torch(RedstoneTorchBlock { lit: true }));
        grid.set_block(
            wall,
            RsBlock::WallTorch(RedstoneWallTorchBlock {
                facing: RsDir::East,
                lit: true,
            }),
        );
        assert_eq!(grid.redstone_block(floor).weak_signal(RsDir::Down), 0);
        assert_eq!(grid.redstone_block(floor).direct_signal(RsDir::Up), 15);
        assert_eq!(grid.redstone_block(wall).weak_signal(RsDir::West), 0);
        assert_eq!(grid.redstone_block(wall).weak_signal(RsDir::East), 15);
        assert_eq!(grid.redstone_block(wall).direct_signal(RsDir::East), 0);

        grid.set_block(
            input,
            RsBlock::Source {
                weak: 15,
                strong: 15,
            },
        );
        for (ticks, expected) in [(1, 15), (1, 0)] {
            grid.advance(ticks);
            assert_eq!(
                grid.redstone_block(floor).weak_signal(RsDir::East),
                expected
            );
            assert_eq!(grid.redstone_block(wall).weak_signal(RsDir::East), expected);
        }
        grid.set_block(input, RsBlock::Air);
        for (ticks, expected) in [(1, 0), (1, 15)] {
            grid.advance(ticks);
            assert_eq!(
                grid.redstone_block(floor).weak_signal(RsDir::East),
                expected
            );
            assert_eq!(grid.redstone_block(wall).weak_signal(RsDir::East), expected);
        }
    }

    #[test]
    fn torch_wire_oscillator_burns_out_on_the_eighth_shutoff() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut grid = RedstoneSimGrid::default();
        let torch = ORIGIN.above();
        let circuit = [
            RsPos(1, 1, 0),
            RsPos(2, 0, 0),
            RsPos(2, 0, 1),
            RsPos(2, 0, 2),
            RsPos(1, 0, 2),
            RsPos(0, 0, 2),
            RsPos(0, 0, 1),
        ];
        grid.set_block(ORIGIN, RsBlock::Solid);
        for pos in circuit {
            grid.set_block(pos.relative(RsDir::Down), RsBlock::Solid);
            grid.set_block(pos, wire());
        }
        grid.set_block(torch, RsBlock::Torch(RedstoneTorchBlock { lit: true }));

        for shutoff in 1..=8 {
            assert_eq!(
                grid.redstone_block(torch),
                RsBlock::Torch(RedstoneTorchBlock { lit: true })
            );
            grid.advance(2);
            assert_eq!(
                grid.redstone_block(torch),
                RsBlock::Torch(RedstoneTorchBlock { lit: false }),
                "shutoff {shutoff}"
            );
            if shutoff < 8 {
                grid.advance(2);
            }
        }
        grid.advance(159);
        assert_eq!(
            grid.redstone_block(torch),
            RsBlock::Torch(RedstoneTorchBlock { lit: false })
        );
        grid.advance(1);
        assert_eq!(
            grid.redstone_block(torch),
            RsBlock::Torch(RedstoneTorchBlock { lit: true })
        );
    }

    #[test]
    fn torch_burnout_window_includes_tick_sixty_and_expires_afterward() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let torch = ORIGIN.above();
        let input = ORIGIN.relative(RsDir::West);
        let on = RsBlock::Source {
            weak: 15,
            strong: 15,
        };
        for (last_interval, relights) in [(12, false), (13, true)] {
            let mut grid = RedstoneSimGrid::default();
            grid.set_block(ORIGIN, RsBlock::Solid);
            grid.set_block(torch, RsBlock::Torch(RedstoneTorchBlock { lit: true }));
            grid.set_block(input, on);
            grid.advance(2);

            for interval in [8, 8, 8, 8, 8, 8, last_interval] {
                grid.set_block(input, RsBlock::Air);
                grid.advance(interval - 2);
                assert_eq!(
                    grid.redstone_block(torch),
                    RsBlock::Torch(RedstoneTorchBlock { lit: true })
                );
                grid.set_block(input, on);
                grid.advance(2);
            }

            grid.set_block(input, RsBlock::Air);
            grid.advance(2);
            assert_eq!(
                grid.redstone_block(torch),
                RsBlock::Torch(RedstoneTorchBlock { lit: relights })
            );
        }
    }

    #[test]
    fn repeater_delay_and_pulse_extension_cover_all_settings() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let rear = ORIGIN.relative(RsDir::West);
        let front = ORIGIN.relative(RsDir::East);
        let wire_after_front = front.relative(RsDir::East);
        for (delay, ticks) in [(1, 2), (2, 4), (3, 6), (4, 8)] {
            let mut grid = RedstoneSimGrid::default();
            grid.set_block(ORIGIN, repeater(RsDir::East, delay));
            grid.set_block(front, RsBlock::Solid);
            grid.set_block(wire_after_front, wire());
            grid.set_block(rear, RsBlock::RedstoneBlock);
            grid.advance(1);
            grid.set_block(rear, RsBlock::Air);
            grid.advance(ticks - 2);
            assert_eq!(
                repeater_state(&grid, ORIGIN),
                (false, false),
                "delay {delay}"
            );
            grid.advance(1);
            assert_eq!(
                repeater_state(&grid, ORIGIN),
                (true, false),
                "delay {delay}"
            );
            assert_eq!(grid.redstone_block(ORIGIN).direct_signal(RsDir::West), 0);
            assert_eq!(dust(&grid, wire_after_front).power, 15);

            grid.advance(ticks - 1);
            assert_eq!(
                repeater_state(&grid, ORIGIN),
                (true, false),
                "delay {delay}"
            );
            grid.advance(1);
            assert_eq!(
                repeater_state(&grid, ORIGIN),
                (false, false),
                "delay {delay}"
            );
            assert_eq!(dust(&grid, wire_after_front).power, 0);
        }
    }

    #[test]
    fn perpendicular_diodes_lock_the_repeater_in_either_state() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut grid = RedstoneSimGrid::default();
        let data = ORIGIN.relative(RsDir::West);
        let lock = ORIGIN.relative(RsDir::North);
        let clock = lock.relative(RsDir::North);

        grid.set_block(ORIGIN, repeater(RsDir::East, 1));
        grid.set_block(lock, RsBlock::RedstoneBlock);
        assert_eq!(repeater_state(&grid, ORIGIN), (false, false));

        grid.set_block(lock, repeater(RsDir::South, 1));
        grid.set_block(clock, RsBlock::RedstoneBlock);
        grid.advance(2);
        assert_eq!(repeater_state(&grid, ORIGIN), (false, true));
        grid.set_block(data, RsBlock::RedstoneBlock);
        grid.advance(4);
        assert_eq!(repeater_state(&grid, ORIGIN), (false, true));

        grid.set_block(clock, RsBlock::Air);
        grid.advance(2);
        assert_eq!(repeater_state(&grid, ORIGIN), (false, false));
        grid.advance(2);
        assert_eq!(repeater_state(&grid, ORIGIN), (true, false));

        let south = ORIGIN.relative(RsDir::South);
        let west_of_south = south.relative(RsDir::West);
        grid.set_block(west_of_south, RsBlock::RedstoneBlock);
        grid.set_block(south, comparator(RsDir::East, RsComparatorMode::Compare, 0));
        grid.advance(2);
        assert_eq!(repeater_state(&grid, ORIGIN), (true, false));

        grid.set_block(west_of_south, RsBlock::Air);
        grid.set_block(south.relative(RsDir::South), RsBlock::Container(3));
        grid.set_block(
            south,
            comparator(RsDir::North, RsComparatorMode::Compare, 0),
        );
        grid.advance(2);
        assert_eq!(repeater_state(&grid, ORIGIN), (true, true));
        grid.set_block(data, RsBlock::Air);
        grid.advance(4);
        assert_eq!(repeater_state(&grid, ORIGIN), (true, true));
        grid.set_block(south, RsBlock::Air);
        grid.advance(2);
        assert_eq!(repeater_state(&grid, ORIGIN), (false, false));
    }

    #[test]
    fn side_lock_wins_over_a_rising_edge_due_on_the_same_tick() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut grid = RedstoneSimGrid::default();
        let data = ORIGIN.relative(RsDir::West);
        let lock = ORIGIN.relative(RsDir::North);
        let clock = lock.relative(RsDir::North);
        grid.set_block(ORIGIN, repeater(RsDir::East, 1));
        grid.set_block(lock, repeater(RsDir::South, 1));
        grid.set_block(
            data,
            RsBlock::Source {
                weak: 0,
                strong: 15,
            },
        );
        grid.set_block(clock, RsBlock::RedstoneBlock);

        grid.advance(2);
        assert_eq!(repeater_state(&grid, ORIGIN), (false, true));
        grid.set_block(clock, RsBlock::Air);
        grid.advance(2);
        assert_eq!(repeater_state(&grid, ORIGIN), (false, false));
        grid.advance(2);
        assert_eq!(repeater_state(&grid, ORIGIN), (true, false));
    }

    #[test]
    fn comparator_modes_read_wire_sides_and_container_rear_through_one_solid() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut grid = RedstoneSimGrid::default();
        let rear = ORIGIN.relative(RsDir::West);
        let side = ORIGIN.relative(RsDir::North);
        grid.set_block(
            ORIGIN,
            comparator(RsDir::East, RsComparatorMode::Compare, 0),
        );
        grid.set_block(rear, RsBlock::Solid);
        let container = container_analog_output_signal(&[(37, 64); 27], 27);
        grid.set_block(rear.relative(RsDir::West), RsBlock::Container(container));
        grid.set_block(side, wire());
        grid.set_block(
            side.relative(RsDir::North),
            RsBlock::Source { weak: 6, strong: 0 },
        );

        grid.advance(1);
        assert_eq!(grid.redstone_block(ORIGIN).direct_signal(RsDir::East), 0);
        grid.advance(1);
        assert_eq!(grid.redstone_block(ORIGIN).direct_signal(RsDir::East), 9);
        assert_eq!(grid.redstone_block(ORIGIN).direct_signal(RsDir::West), 0);

        grid.set_block(
            ORIGIN,
            comparator(RsDir::East, RsComparatorMode::Subtract, 9),
        );
        grid.advance(2);
        assert_eq!(grid.redstone_block(ORIGIN).direct_signal(RsDir::East), 3);

        grid.set_block(rear, RsBlock::Glass);
        grid.advance(2);
        assert_eq!(grid.redstone_block(ORIGIN).direct_signal(RsDir::East), 0);

        grid.set_block(rear, RsBlock::Solid);
        grid.set_block(
            rear.relative(RsDir::Down),
            RsBlock::Source {
                weak: 12,
                strong: 12,
            },
        );
        grid.advance(2);
        assert_eq!(grid.redstone_block(ORIGIN).direct_signal(RsDir::East), 3);

        grid.set_block(
            rear.relative(RsDir::Down),
            RsBlock::Source {
                weak: 15,
                strong: 15,
            },
        );
        grid.advance(2);
        assert_eq!(grid.redstone_block(ORIGIN).direct_signal(RsDir::East), 9);

        grid.set_block(rear, RsBlock::Container(6));
        grid.set_block(
            ORIGIN,
            comparator(RsDir::East, RsComparatorMode::Compare, 6),
        );
        grid.advance(2);
        assert_eq!(grid.redstone_block(ORIGIN).direct_signal(RsDir::East), 6);
        grid.set_block(
            ORIGIN,
            comparator(RsDir::East, RsComparatorMode::Subtract, 6),
        );
        grid.advance(2);
        assert_eq!(grid.redstone_block(ORIGIN).direct_signal(RsDir::East), 0);

        grid.set_block(
            ORIGIN,
            comparator(RsDir::East, RsComparatorMode::Compare, 0),
        );
        grid.set_block(side, RsBlock::RedstoneBlock);
        grid.advance(2);
        assert_eq!(grid.redstone_block(ORIGIN).direct_signal(RsDir::East), 0);
    }

    #[test]
    fn container_signal_uses_normalized_slot_fill() {
        assert_eq!(container_analog_output_signal(&[], 0), 0);
        assert_eq!(container_analog_output_signal(&[(0, 64); 27], 27), 0);
        assert_eq!(container_analog_output_signal(&[(1, 64)], 27), 1);
        assert_eq!(container_analog_output_signal(&[(64, 64)], 27), 1);
        assert_eq!(container_analog_output_signal(&[(32, 64); 27], 27), 8);
        assert_eq!(container_analog_output_signal(&[(64, 64); 27], 27), 15);
        assert_eq!(
            container_analog_output_signal(&[(32, 64), (8, 16), (0, 1)], 3),
            5
        );
    }

    #[test]
    fn piston_quasi_connectivity_and_lamp_off_delay() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut grid = RedstoneSimGrid::default();
        let front = ORIGIN.relative(RsDir::East);
        grid.set_block(front, RsBlock::RedstoneBlock);
        assert!(!is_piston_powered(&grid, ORIGIN, RsDir::East));
        grid.set_block(front, RsBlock::Air);
        let qc = ORIGIN.above().relative(RsDir::West);
        grid.set_block(qc, RsBlock::RedstoneBlock);
        assert_eq!(rs_neighbor_signal(&grid, ORIGIN, true), 0);
        assert!(is_piston_powered(&grid, ORIGIN, RsDir::East));

        // The quasi-connectivity pass reads exactly the five neighbours of the
        // phantom cell above the piston. The phantom cell itself is skipped, so
        // it only counts when the piston reads it as an ordinary neighbour.
        let phantom = ORIGIN.above();
        for cell in [
            phantom.relative(RsDir::North),
            phantom.relative(RsDir::South),
            phantom.relative(RsDir::East),
            phantom.relative(RsDir::West),
            phantom.above(),
        ] {
            grid.set_block(cell, RsBlock::RedstoneBlock);
            assert!(is_piston_powered(&grid, ORIGIN, RsDir::East), "{cell:?}");
            grid.set_block(cell, RsBlock::Air);
        }
        grid.set_block(phantom, RsBlock::RedstoneBlock);
        assert!(is_piston_powered(&grid, ORIGIN, RsDir::East));
        assert!(!is_piston_powered(&grid, ORIGIN, RsDir::Up));
        grid.set_block(phantom, RsBlock::Air);

        // Pass 2 reads the piston's own cell. A piston never conducts, so that
        // read stays 0 and the facing exclusion from pass 1 survives: a
        // conducting piston cell would relay the source in the facing cell.
        grid.set_block(
            ORIGIN,
            RsBlock::Piston {
                sticky: false,
                facing: RsDir::East,
                extended: false,
            },
        );
        grid.set_block(front, RsBlock::RedstoneBlock);
        assert_eq!(rs_signal_from(&grid, ORIGIN, RsDir::Up, true), 0);
        assert!(!is_piston_powered(&grid, ORIGIN, RsDir::East));
        grid.set_block(front, RsBlock::Air);
        grid.set_block(ORIGIN, RsBlock::Air);

        grid.set_block(ORIGIN, RsBlock::Lamp { lit: false });
        assert_eq!(grid.redstone_block(ORIGIN), RsBlock::Lamp { lit: false });
        let side = ORIGIN.relative(RsDir::West);
        grid.set_block(side, RsBlock::RedstoneBlock);
        assert_eq!(grid.redstone_block(ORIGIN), RsBlock::Lamp { lit: true });
        grid.set_block(side, RsBlock::Air);
        grid.advance(3);
        assert_eq!(grid.redstone_block(ORIGIN), RsBlock::Lamp { lit: true });
        grid.advance(1);
        assert_eq!(grid.redstone_block(ORIGIN), RsBlock::Lamp { lit: false });

        grid.set_block(side, RsBlock::RedstoneBlock);
        grid.set_block(side, RsBlock::Air);
        grid.advance(3);
        grid.set_block(side, RsBlock::RedstoneBlock);
        grid.advance(1);
        assert_eq!(grid.redstone_block(ORIGIN), RsBlock::Lamp { lit: true });
    }

    /// `DoorBlock.neighborChanged`: `POWERED` is the latch — the flag the
    /// engine reads is `hasNeighborSignal` at either half. Weak power carried
    /// through a conductor opens the door even though nothing touches it
    /// directly, and both halves flip from the one signal.
    #[test]
    fn door_both_halves_open_on_weak_conductor_power_and_close_on_fall() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut grid = RedstoneSimGrid::default();
        let lower = RsPos(4, 0, 0);
        let upper = RsPos(4, 1, 0);
        let conductor = RsPos(4, 0, -1);
        let source = RsPos(4, 0, -2);
        let door = |half, open, powered| RsBlock::Door {
            block_id: 0,
            facing: RsDir::North,
            half,
            hinge: RsDoorHinge::Left,
            open,
            powered,
        };
        grid.set_block(lower, door(RsDoorHalf::Lower, false, false));
        grid.set_block(upper, door(RsDoorHalf::Upper, false, false));
        grid.set_block(conductor, RsBlock::Solid);
        assert_eq!(grid.redstone_block(lower), door(RsDoorHalf::Lower, false, false));

        grid.set_block(
            source,
            RsBlock::Source {
                weak: 0,
                strong: 15,
            },
        );
        assert_eq!(grid.redstone_block(lower), door(RsDoorHalf::Lower, true, true));
        assert_eq!(grid.redstone_block(upper), door(RsDoorHalf::Upper, true, true));
        // Syncing the paired half in `rs_update_device` mirrors `DoorBlock.updateShape`,
        // so the door emits a single open sound per flip instead of one per half.
        assert_eq!(grid.take_powerable_sounds(), [(lower, true)]);

        // A second settle with the signal held replays no sound and rewrites
        // no state — `POWERED` is the latch, not the open flag.
        grid.set_block(RsPos(9, 0, 9), RsBlock::Solid);
        assert!(grid.take_powerable_sounds().is_empty());
        assert_eq!(grid.redstone_block(lower), door(RsDoorHalf::Lower, true, true));

        grid.set_block(source, RsBlock::Air);
        assert_eq!(grid.redstone_block(lower), door(RsDoorHalf::Lower, false, false));
        assert_eq!(grid.redstone_block(upper), door(RsDoorHalf::Upper, false, false));
        assert_eq!(grid.take_powerable_sounds(), [(lower, false)]);
    }

    /// Power applied only next to the UPPER half still opens the whole door —
    /// vanilla reads the signal at both half positions.
    #[test]
    fn door_reads_signal_at_the_paired_half() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut grid = RedstoneSimGrid::default();
        let lower = RsPos(4, 0, 0);
        let upper = RsPos(4, 1, 0);
        let door = |half, open, powered| RsBlock::Door {
            block_id: 0,
            facing: RsDir::East,
            half,
            hinge: RsDoorHinge::Right,
            open,
            powered,
        };
        grid.set_block(lower, door(RsDoorHalf::Lower, false, false));
        grid.set_block(upper, door(RsDoorHalf::Upper, false, false));
        grid.set_block(
            upper.relative(RsDir::North),
            RsBlock::Source {
                weak: 15,
                strong: 0,
            },
        );
        assert_eq!(grid.redstone_block(lower), door(RsDoorHalf::Lower, true, true));
        assert_eq!(grid.redstone_block(upper), door(RsDoorHalf::Upper, true, true));
    }

    /// `TrapDoorBlock`/`FenceGateBlock.neighborChanged`: the same latch shape
    /// on one cell — `POWERED` and `OPEN` track the neighbor signal.
    #[test]
    fn trapdoor_and_fence_gate_follow_the_powered_latch() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut grid = RedstoneSimGrid::default();
        let trapdoor = RsPos(0, 0, 0);
        let gate = RsPos(2, 0, 0);
        let source = RsPos(0, 0, 1);
        let trapdoor_block = |open, powered| RsBlock::TrapDoor {
            block_id: 0,
            facing: RsDir::North,
            half: RsTrapdoorHalf::Bottom,
            open,
            powered,
            waterlogged: false,
        };
        let gate_block = |open, powered| RsBlock::FenceGate {
            block_id: 0,
            facing: RsDir::South,
            in_wall: false,
            open,
            powered,
        };
        grid.set_block(trapdoor, trapdoor_block(false, false));
        grid.set_block(gate, gate_block(false, false));
        grid.set_block(
            source,
            RsBlock::Source {
                weak: 15,
                strong: 0,
            },
        );
        assert_eq!(grid.redstone_block(trapdoor), trapdoor_block(true, true));
        assert_eq!(
            grid.take_powerable_sounds(),
            [(trapdoor, true)],
            "the gate is not adjacent to the source"
        );
        assert_eq!(grid.redstone_block(gate), gate_block(false, false));

        grid.set_block(source, RsBlock::Air);
        grid.set_block(
            gate.relative(RsDir::Up),
            RsBlock::Source {
                weak: 15,
                strong: 0,
            },
        );
        assert_eq!(grid.redstone_block(trapdoor), trapdoor_block(false, false));
        assert_eq!(grid.redstone_block(gate), gate_block(true, true));
        let mut sounds = grid.take_powerable_sounds();
        sounds.sort();
        assert_eq!(sounds, [(trapdoor, false), (gate, true)]);
    }

    /// Strong power carried through a solid conductor opens both a trapdoor
    /// and a fence gate on the far side, while weak-only power stops at the
    /// conductor (vanilla `SignalGetter.hasNeighborSignal`).
    #[test]
    fn trapdoor_and_fence_gate_respond_to_carried_conductor_power() {
        let _guard = crate::world_guard();

        let mut grid = RedstoneSimGrid::default();
        let source = RsPos(0, 0, 0);
        let conductor = RsPos(1, 0, 0);
        let trapdoor = RsPos(2, 0, 0);
        let gate = RsPos(1, 1, 0);
        let trapdoor_block = |open, powered| RsBlock::TrapDoor {
            block_id: 0,
            facing: RsDir::North,
            half: RsTrapdoorHalf::Bottom,
            open,
            powered,
            waterlogged: false,
        };
        let gate_block = |open, powered| RsBlock::FenceGate {
            block_id: 0,
            facing: RsDir::South,
            in_wall: false,
            open,
            powered,
        };
        grid.set_block(conductor, RsBlock::Solid);
        grid.set_block(trapdoor, trapdoor_block(false, false));
        grid.set_block(gate, gate_block(false, false));

        // Weak-only power cannot carry through a solid conductor.
        grid.set_block(
            source,
            RsBlock::Source {
                weak: 15,
                strong: 0,
            },
        );
        assert_eq!(grid.redstone_block(trapdoor), trapdoor_block(false, false));
        assert_eq!(grid.redstone_block(gate), gate_block(false, false));
        assert!(grid.take_powerable_sounds().is_empty());

        // Strong power turns the solid block into a weak source for both.
        grid.set_block(
            source,
            RsBlock::Source {
                weak: 0,
                strong: 15,
            },
        );
        assert_eq!(grid.redstone_block(trapdoor), trapdoor_block(true, true));
        assert_eq!(grid.redstone_block(gate), gate_block(true, true));
        let mut sounds = grid.take_powerable_sounds();
        sounds.sort();
        assert_eq!(sounds, [(gate, true), (trapdoor, true)]);

        // Removing the strong source closes both halves of the circuit.
        grid.set_block(source, RsBlock::Air);
        assert_eq!(grid.redstone_block(trapdoor), trapdoor_block(false, false));
        assert_eq!(grid.redstone_block(gate), gate_block(false, false));
        let mut sounds = grid.take_powerable_sounds();
        sounds.sort();
        assert_eq!(sounds, [(gate, false), (trapdoor, false)]);
    }

    /// `NoteBlock.neighborChanged`: `POWERED` is the rising-edge latch — the
    /// host's `playNote` fires once per edge, not per evaluation.
    #[test]
    fn note_block_fires_play_only_on_the_rising_edge() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut grid = RedstoneSimGrid::default();
        let note = RsPos(0, 0, 0);
        let source = RsPos(0, 0, 1);
        let note_block = |powered| RsBlock::NoteBlock {
            instrument: NoteBlockInstrument::Harp,
            note: 5,
            powered,
        };
        grid.set_block(note, note_block(false));
        grid.set_block(
            source,
            RsBlock::Source {
                weak: 15,
                strong: 0,
            },
        );
        assert_eq!(grid.redstone_block(note), note_block(true));
        assert_eq!(grid.take_note_block_events(), [note]);

        // A held signal produces no further events, however often the cell is
        // re-evaluated.
        grid.set_block(RsPos(9, 0, 9), RsBlock::Solid);
        assert!(grid.take_note_block_events().is_empty());

        grid.set_block(source, RsBlock::Air);
        assert_eq!(grid.redstone_block(note), note_block(false));
        assert!(grid.take_note_block_events().is_empty());
        grid.set_block(
            source,
            RsBlock::Source {
                weak: 15,
                strong: 0,
            },
        );
        assert_eq!(grid.take_note_block_events(), [note]);
    }

    /// `TntBlock.neighborChanged`: a signal at the cell primes the entity and
    /// removes the block — carried (weak) power counts the same as a direct
    /// adjacent source, in the same pass.
    #[test]
    fn tnt_primes_on_carried_power_and_clears_its_cell() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut grid = RedstoneSimGrid::default();
        let tnt = RsPos(0, 0, 0);
        let wire = RsPos(0, 0, -1);
        let source = RsPos(0, 0, -2);
        grid.set_block(
            tnt,
            RsBlock::Tnt { unstable: false },
        );
        grid.set_block(
            wire,
            RsBlock::Wire(RedStoneWireBlock {
                power: 0,
                connections: [
                    RsWireConnection::None,
                    RsWireConnection::None,
                    RsWireConnection::Side,
                    RsWireConnection::Side,
                ],
            }),
        );
        assert_eq!(grid.take_ignited_tnt(), []);
        grid.set_block(
            source,
            RsBlock::Source {
                weak: 15,
                strong: 0,
            },
        );
        assert_eq!(grid.take_ignited_tnt(), [tnt]);
        assert_eq!(grid.redstone_block(tnt), RsBlock::Air);
    }

    #[test]
    fn hopper_inverts_neighbor_power_and_dispensers_trigger_on_edges() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut grid = RedstoneSimGrid::default();
        let hopper = RsPos(0, 0, 1);
        let dropper = RsPos(2, 0, 0);
        let qc = RsPos(1, 1, 0);
        let hopper_input = RsPos(0, 0, 2);
        grid.set_block(
            ORIGIN,
            RsBlock::Dispenser {
                triggered: false,
                facing: RsDir::North,
            },
        );
        grid.set_block(
            dropper,
            RsBlock::Dropper {
                triggered: false,
                facing: RsDir::North,
            },
        );
        grid.set_block(
            hopper,
            RsBlock::Hopper {
                enabled: true,
                facing: RsDir::Down,
            },
        );
        grid.set_block(qc, RsBlock::RedstoneBlock);
        grid.set_block(hopper_input, RsBlock::RedstoneBlock);
        assert_eq!(
            grid.redstone_block(ORIGIN),
            RsBlock::Dispenser {
                triggered: true,
                facing: RsDir::North
            }
        );
        assert_eq!(
            grid.redstone_block(dropper),
            RsBlock::Dropper {
                triggered: true,
                facing: RsDir::North
            }
        );
        assert_eq!(
            grid.redstone_block(hopper),
            RsBlock::Hopper {
                enabled: false,
                facing: RsDir::Down
            }
        );
        grid.advance(3);
        assert!(grid.take_dispense_events().is_empty());
        grid.advance(1);
        assert_eq!(grid.take_dispense_events(), [ORIGIN, dropper]);
        grid.advance(10);
        assert!(grid.take_dispense_events().is_empty());

        grid.set_block(qc, RsBlock::Air);
        grid.set_block(hopper_input, RsBlock::Air);
        assert_eq!(
            grid.redstone_block(hopper),
            RsBlock::Hopper {
                enabled: true,
                facing: RsDir::Down
            }
        );
        assert_eq!(
            grid.redstone_block(ORIGIN),
            RsBlock::Dispenser {
                triggered: false,
                facing: RsDir::North
            }
        );
        grid.set_block(qc, RsBlock::RedstoneBlock);
        grid.set_block(qc, RsBlock::Air);
        grid.advance(4);
        assert_eq!(grid.take_dispense_events(), [ORIGIN, dropper]);
    }

    #[test]
    fn scheduled_ticks_order_by_due_tick_priority_and_sequence() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut grid = RedstoneSimGrid::default();
        let later = RsPos(0, 0, 0);
        let second = RsPos(1, 0, 0);
        let first = RsPos(2, 0, 0);
        let third = RsPos(3, 0, 0);
        let removed = RsPos(4, 0, 0);
        for pos in [later, second, first, third, removed] {
            grid.set_block(
                pos,
                RsBlock::Dispenser {
                    triggered: false,
                    facing: RsDir::North,
                },
            );
        }
        grid.schedule(later, 3, RsTickPriority::ExtremelyHigh);
        grid.schedule(second, 2, RsTickPriority::Normal);
        grid.schedule(removed, 1, RsTickPriority::Normal);
        grid.schedule(first, 2, RsTickPriority::High);
        grid.schedule(third, 2, RsTickPriority::Normal);
        grid.set_block(removed, RsBlock::Air);
        grid.set_block(
            removed,
            RsBlock::Dispenser {
                triggered: false,
                facing: RsDir::North,
            },
        );
        grid.advance(3);
        assert_eq!(grid.take_dispense_events(), [first, second, third, later]);
    }

    #[cfg(megu_vanilla_data)]
    struct MemoryWorld<'a> {
        reg: &'a BReg,
        states: BTreeMap<RsPos, u32>,
        comparator_outputs: BTreeMap<RsPos, u8>,
        analog: BTreeMap<RsPos, u8>,
        item_frames: BTreeMap<RsPos, (RsDir, u8)>,
        daylight: BTreeMap<RsPos, (u8, i64, bool, bool)>,
        entities: Vec<RsContactEntity>,
        vibrations: BTreeMap<RsPos, RsSculkVibration>,
        dispensed: Vec<RsPos>,
        updates: VecDeque<RsPos>,
        pending: Vec<(u64, RsWorldTick)>,
        moving_pistons: BTreeMap<RsPos, RsMovingPistonBe>,
        /// `playSound` events the powerable families queued — `(pos, name)`.
        sounds: Vec<(RsPos, String)>,
        /// Cells a `TntBlock` signal primed this world.
        tnt: Vec<RsPos>,
        /// `playNote` rising-edge events.
        note_blocks: Vec<RsPos>,
        /// `(pos, pre-push state)` of every `PushReaction.DESTROY` cell the
        /// adapter ran through `piston_destroy` — the live host turns the
        /// same hook into `dropResources` + the 2001 break effect.
        piston_destroyed: Vec<(RsPos, u32)>,
        /// `(pos, action, param)` of every `blockEvent` the host would have
        /// broadcast — pins that production reaches the 0x08 wire path.
        piston_events: Vec<(RsPos, u8, u8)>,
        now: u64,
    }

    #[cfg(megu_vanilla_data)]
    impl<'a> MemoryWorld<'a> {
        fn new(reg: &'a BReg) -> Self {
            Self {
                reg,
                states: BTreeMap::new(),
                comparator_outputs: BTreeMap::new(),
                analog: BTreeMap::new(),
                item_frames: BTreeMap::new(),
                daylight: BTreeMap::new(),
                entities: Vec::new(),
                vibrations: BTreeMap::new(),
                dispensed: Vec::new(),
                updates: VecDeque::new(),
                pending: Vec::new(),
                moving_pistons: BTreeMap::new(),
                sounds: Vec::new(),
                tnt: Vec::new(),
                note_blocks: Vec::new(),
                piston_destroyed: Vec::new(),
                piston_events: Vec::new(),
                now: 0,
            }
        }

        fn drain_updates(&mut self, torches: &mut BTreeMap<RsPos, RsTorchHistory>) {
            while let Some(pos) = self.updates.pop_front() {
                RedstoneWorldAdapter::new(self.reg, self, torches).neighbor_changed(pos);
            }
        }

        /// `PistonMovingBlockEntity.tick`: `progress += 0.5` per game tick;
        /// once it reaches 1.0 the entity writes
        /// `updateFromNeighbourShapes(movedState)` at its cell and is removed.
        fn tick_moving_pistons(&mut self) {
            let now = self.now;
            let mut landed = Vec::new();
            self.moving_pistons.retain(|pos, be| {
                if be.last_ticked < now {
                    let before = be.progress;
                    let elapsed = now - be.last_ticked;
                    be.progress = (be.progress + 0.5 * elapsed as f32).min(1.0);
                    be.progress_o = (before + 0.5 * (elapsed - 1) as f32).min(1.0);
                    be.last_ticked = now;
                }
                // `dsy.tick` lands when `progressO` — the progress held at the
                // start of this tick — is already 1.0, so a cell created at t
                // lands at t + 3, not t + 2. Checking after the catch-up keeps
                // a compressed `advance` honest: an entity whose landing tick
                // fell inside the elapsed window lands now, not one call late.
                if be.progress_o >= 1.0 {
                    landed.push((*pos, *be));
                    return false;
                }
                true
            });
            for (pos, be) in landed {
                if self.reg.name_of(self.state_at(pos)) != "minecraft:moving_piston" {
                    continue;
                }
                let landed_state = moving_piston_landing(self.reg, &be);
                self.apply_redstone_change(pos, landed_state, None);
            }
        }

        fn advance(&mut self, to: u64, torches: &mut BTreeMap<RsPos, RsTorchHistory>) {
            assert!(to >= self.now);
            while let Some((index, &(due, tick))) = self
                .pending
                .iter()
                .enumerate()
                .filter(|&(_, &(due, _))| due <= to)
                .min_by_key(|&(index, &(due, tick))| (due, tick.priority, index))
            {
                self.pending.remove(index);
                self.now = due;
                RedstoneWorldAdapter::new(self.reg, self, torches).run_scheduled_tick(
                    tick.pos,
                    tick.block_id,
                    due,
                );
                self.drain_updates(torches);
                self.tick_moving_pistons();
            }
            self.now = to;
            self.tick_moving_pistons();
        }
    }

    #[cfg(megu_vanilla_data)]
    impl RedstoneBlockWorld for MemoryWorld<'_> {
        fn state_at(&self, pos: RsPos) -> u32 {
            self.states
                .get(&pos)
                .copied()
                .unwrap_or_else(|| self.reg.state_of("air", None))
        }

        fn is_redstone_conductor(&self, pos: RsPos) -> bool {
            self.reg.is_redstone_conductor(self.state_at(pos))
        }

        fn comparator_output(&self, pos: RsPos) -> u8 {
            self.comparator_outputs.get(&pos).copied().unwrap_or(0)
        }

        fn analog_signal(&self, pos: RsPos) -> Option<u8> {
            self.analog.get(&pos).copied()
        }

        fn item_frame_signal(&self, pos: RsPos, facing: RsDir) -> Option<u8> {
            let &(direction, signal) = self.item_frames.get(&pos)?;
            (direction == facing).then_some(signal)
        }

        fn daylight_env(&self, pos: RsPos) -> Option<(u8, i64, bool, bool)> {
            self.daylight.get(&pos).copied()
        }

        fn entity_intersects(&self, pos: RsPos) -> bool {
            let cell = RsAabb {
                min: [f64::from(pos.0), f64::from(pos.1), f64::from(pos.2)],
                max: [
                    f64::from(pos.0) + 1.0,
                    f64::from(pos.1) + 1.0,
                    f64::from(pos.2) + 1.0,
                ],
            };
            rs_tripwire_entity_intersects(cell, &self.entities)
        }

        fn sculk_vibration(&self, pos: RsPos) -> Option<RsSculkVibration> {
            self.vibrations.get(&pos).cloned()
        }

        fn apply_redstone_change(&mut self, pos: RsPos, state: u32, comparator_output: Option<u8>) {
            self.states.insert(pos, state);
            if let Some(output) = comparator_output {
                self.comparator_outputs.insert(pos, output);
            }
            self.updates.extend(RsDir::ALL.map(|dir| pos.relative(dir)));
        }

        fn schedule_redstone_tick(&mut self, tick: RsWorldTick) {
            if !self
                .pending
                .iter()
                .any(|&(_, queued)| (queued.pos, queued.block_id) == (tick.pos, tick.block_id))
            {
                self.pending.push((self.now + tick.delay, tick));
            }
        }

        fn dispense_redstone(&mut self, pos: RsPos) {
            self.dispensed.push(pos);
        }

        fn queue_world_sound(&mut self, pos: RsPos, name: &str) {
            self.sounds.push((pos, name.to_string()));
        }

        fn play_note_block(&mut self, pos: RsPos) {
            self.note_blocks.push(pos);
        }

        fn ignite_tnt_cell(&mut self, pos: RsPos) {
            self.tnt.push(pos);
        }

        fn moving_piston_at(&self, pos: RsPos, now: u64) -> Option<RsMovingPiston> {
            // Lazy `PistonMovingBlockEntity.tick` catch-up: `&self` cannot
            // persist the advance, so recompute from the stored marker each
            // read — idempotent because the stored values never move. The
            // projection reports `progressO` (`getProgress(0)`), the value
            // `progress` held one game tick ago.
            let be = *self.moving_pistons.get(&pos)?;
            let mut progress_o = be.progress_o;
            let mut last_ticked = be.last_ticked;
            if last_ticked < now {
                let elapsed = now - last_ticked;
                progress_o = (be.progress + 0.5 * (elapsed - 1) as f32).min(1.0);
                last_ticked = now;
            }
            // `dsy` is gone once `progressO` reaches 1.0 — it lands on that
            // tick — so a matured record projects as absent even before
            // `tick_moving_pistons` physically removes it.
            if progress_o >= 1.0 {
                return None;
            }
            Some(RsMovingPiston {
                progress: progress_o,
                last_ticked,
                direction: be.direction,
                extending: be.extending,
            })
        }

        fn mark_moving_piston(&mut self, pos: RsPos, be: RsMovingPistonBe) {
            self.moving_pistons
                .retain(|_, m| be.last_ticked.saturating_sub(m.last_ticked) < 4);
            self.moving_pistons.insert(pos, be);
        }

        fn take_moving_piston(&mut self, pos: RsPos) -> Option<RsMovingPistonBe> {
            self.moving_pistons.remove(&pos)
        }

        fn piston_destroy(&mut self, pos: RsPos, state: u32) {
            self.piston_destroyed.push((pos, state));
        }

        fn piston_event(&mut self, pos: RsPos, action: u8, param: u8) {
            self.piston_events.push((pos, action, param));
        }
    }

    #[cfg(megu_vanilla_data)]
    impl RsWorldDim for MemoryWorld<'_> {}

    #[test]
    #[cfg(megu_vanilla_data)]
    fn lever_wire_repeater_lamp_writes_vanilla_ids_at_the_due_ticks() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        let [lever, wire, repeater, lamp] = [0, 1, 2, 3].map(|x| RsPos(x, 0, 0));
        let lever_id =
            |powered| registered(reg, "lever", &[("face", "floor"), ("powered", powered)]);
        let wire_id = |power| {
            registered(
                reg,
                "redstone_wire",
                &[
                    ("east", "side"),
                    ("west", "side"),
                    ("north", "none"),
                    ("south", "none"),
                    ("power", power),
                ],
            )
        };
        let repeater_id = |powered| {
            registered(
                reg,
                "repeater",
                &[
                    ("facing", "west"),
                    ("delay", "3"),
                    ("locked", "false"),
                    ("powered", powered),
                ],
            )
        };
        let lamp_id = |lit| registered(reg, "redstone_lamp", &[("lit", lit)]);
        for (pos, initial) in [
            (lever, lever_id("false")),
            (wire, registered(reg, "redstone_wire", &[])),
            (repeater, repeater_id("false")),
            (lamp, lamp_id("false")),
        ] {
            world.states.insert(pos, initial);
            world
                .states
                .insert(pos.relative(RsDir::Down), registered(reg, "stone", &[]));
        }
        RedstoneWorldAdapter::new(reg, &mut world, &mut torches).refresh_wire_shape(wire);
        world.drain_updates(&mut torches);
        assert_eq!(world.state_at(wire), wire_id("0"));
        assert!(world.pending.is_empty());

        world.apply_redstone_change(lever, lever_id("true"), None);
        world.drain_updates(&mut torches);
        assert_eq!(world.state_at(lever), lever_id("true"));
        assert_eq!(world.state_at(wire), wire_id("15"));
        let repeat = RsWorldTick {
            pos: repeater,
            block_id: reg.block_id_of(repeater_id("false")).unwrap() as u32,
            delay: 6,
            priority: RsTickPriority::High,
        };
        assert_eq!(world.pending, [(6, repeat)]);
        world.advance(5, &mut torches);
        assert_eq!(world.state_at(repeater), repeater_id("false"));
        assert_eq!(world.state_at(lamp), lamp_id("false"));
        world.advance(6, &mut torches);
        assert_eq!(world.state_at(repeater), repeater_id("true"));
        assert_eq!(world.state_at(lamp), lamp_id("true"));
        assert!(world.pending.is_empty());

        world.apply_redstone_change(lever, lever_id("false"), None);
        world.drain_updates(&mut torches);
        assert_eq!(world.state_at(wire), wire_id("0"));
        assert_eq!(
            world.pending,
            [(
                12,
                RsWorldTick {
                    priority: RsTickPriority::VeryHigh,
                    ..repeat
                }
            )]
        );
        world.advance(12, &mut torches);
        assert_eq!(world.state_at(repeater), repeater_id("false"));
        assert_eq!(
            world.pending,
            [(
                16,
                RsWorldTick {
                    pos: lamp,
                    block_id: reg.block_id_of(lamp_id("true")).unwrap() as u32,
                    delay: 4,
                    priority: RsTickPriority::Normal,
                }
            )]
        );
        world.advance(15, &mut torches);
        assert_eq!(world.state_at(lamp), lamp_id("true"));
        world.advance(16, &mut torches);
        assert_eq!(world.state_at(lamp), lamp_id("false"));
        assert!(world.pending.is_empty());
    }

    /// Production-path wiring for the powerable families: a lever powers the
    /// conductor it mounts on, the conductor's weak emission reaches the door,
    /// and the engine walks both halves to real `iron_door` state ids with the
    /// BlockSetType sound from the extracted facts table.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn iron_door_opens_on_conductor_weak_power_with_facts_driven_sound() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        let lower = RsPos(4, 0, 0);
        let upper = RsPos(4, 1, 0);
        let conductor = RsPos(4, 0, -1);
        let lever = RsPos(4, 1, -1);
        let door_id = |half, open, powered| {
            registered(
                reg,
                "iron_door",
                &[
                    ("facing", "north"),
                    ("half", half),
                    ("hinge", "left"),
                    ("open", open),
                    ("powered", powered),
                ],
            )
        };
        world.states.insert(lower, door_id("lower", "false", "false"));
        world.states.insert(upper, door_id("upper", "false", "false"));
        world.states.insert(conductor, registered(reg, "stone", &[]));
        let lever_on = registered(reg, "lever", &[("face", "floor"), ("powered", "true")]);
        world.states.insert(lever, lever_on);

        // The lever appearing is the block change; draining the queued
        // neighbour updates is the live `live_block_changed` path.
        world.apply_redstone_change(lever, lever_on, None);
        world.drain_updates(&mut torches);
        assert_eq!(world.state_at(lower), door_id("lower", "true", "true"));
        assert_eq!(world.state_at(upper), door_id("upper", "true", "true"));

        if crate::block_behaviour_facts_test_ready() {
            // Syncing the paired half in `rs_update_device` mirrors `DoorBlock.updateShape`,
            // so the door emits a single open sound per flip instead of one per half.
            assert_eq!(
                world.sounds,
                [(upper, "block.iron_door.open".to_string())]
            );
        }

        let lever_off = registered(reg, "lever", &[("face", "floor"), ("powered", "false")]);
        world.apply_redstone_change(lever, lever_off, None);
        world.drain_updates(&mut torches);
        assert_eq!(world.state_at(lower), door_id("lower", "false", "false"));
        assert_eq!(world.state_at(upper), door_id("upper", "false", "false"));
    }

    /// `TntBlock.neighborChanged` through the real state ids: a powered lever
    /// next to `tnt` primes the entity queue and leaves the cell as air.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn tnt_primes_from_adjacent_power_and_leaves_air() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        let tnt = RsPos(0, 0, 0);
        let lever = RsPos(0, 0, -1);
        world.states.insert(tnt, registered(reg, "tnt", &[]));
        let lever_on = registered(reg, "lever", &[("face", "wall"), ("powered", "true"), ("facing", "north")]);
        world.states.insert(lever, lever_on);
        world.apply_redstone_change(lever, lever_on, None);
        world.drain_updates(&mut torches);
        assert_eq!(world.tnt, [tnt]);
        assert!(reg.is_air(world.state_at(tnt)));
    }

    /// `NoteBlock.neighborChanged` on real state ids: the rising edge writes
    /// `powered=true` and queues exactly one play event.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn note_block_latches_powered_and_queues_one_play_per_edge() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        let note = RsPos(0, 0, 0);
        let lever = RsPos(0, 0, -1);
        let note_id = |powered| {
            registered(
                reg,
                "note_block",
                &[("instrument", "harp"), ("note", "5"), ("powered", powered)],
            )
        };
        world.states.insert(note, note_id("false"));
        let lever_on = registered(reg, "lever", &[("face", "wall"), ("powered", "true"), ("facing", "north")]);
        let lever_off = registered(reg, "lever", &[("face", "wall"), ("powered", "false"), ("facing", "north")]);

        world.states.insert(lever, lever_on);
        world.apply_redstone_change(lever, lever_on, None);
        world.drain_updates(&mut torches);
        assert_eq!(world.state_at(note), note_id("true"));
        assert_eq!(world.note_blocks, [note]);

        world.apply_redstone_change(lever, lever_off, None);
        world.drain_updates(&mut torches);
        assert_eq!(world.state_at(note), note_id("false"));
        assert_eq!(world.note_blocks.len(), 1, "no replay on the falling edge");
    }

    /// `BellBlock.neighborChanged`: `POWERED` is the rising-edge latch — the
    /// bell rings once on rising edge with its facing direction and clears
    /// `POWERED` silently on the falling edge.
    #[test]
    fn bell_rings_only_on_rising_edge() {
        let _guard = crate::world_guard();

        let mut grid = RedstoneSimGrid::default();
        let bell = RsPos(0, 0, 0);
        let source = RsPos(-1, 0, 0);
        let bell_block = |powered| RsBlock::Bell {
            attachment: RsBellAttachment::Floor,
            facing: RsDir::North,
            powered,
        };
        grid.set_block(bell, bell_block(false));
        grid.set_block(source, RsBlock::RedstoneBlock);
        assert_eq!(grid.redstone_block(bell), bell_block(true));
        assert_eq!(grid.take_bell_rings(), [(bell, RsDir::North)]);

        // A held signal must not re-ring the bell.
        grid.set_block(RsPos(9, 0, 9), RsBlock::Solid);
        assert!(grid.take_bell_rings().is_empty());

        // Falling edge clears `powered` without ringing.
        grid.set_block(source, RsBlock::Air);
        assert_eq!(grid.redstone_block(bell), bell_block(false));
        assert!(grid.take_bell_rings().is_empty());

        // Next rising edge rings again.
        grid.set_block(source, RsBlock::RedstoneBlock);
        assert_eq!(grid.redstone_block(bell), bell_block(true));
        assert_eq!(grid.take_bell_rings(), [(bell, RsDir::North)]);
    }

    /// `BellBlock.neighborChanged` on real registry states: placing an adjacent
    /// `redstone_block` flips `powered=true`, emits `S2C_BLOCK_EVENT` action=1
    /// with `facing.get3DDataValue()`, and queues `block.bell.use`.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn bell_latches_powered_and_emits_ring_event_on_real_states() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        let bell = RsPos(5, 0, 7);
        let source = RsPos(4, 0, 7);
        let bell_id = |powered| {
            registered(
                reg,
                "bell",
                &[
                    ("attachment", "floor"),
                    ("facing", "north"),
                    ("powered", powered),
                ],
            )
        };
        let redstone_block = registered(reg, "redstone_block", &[]);
        let air = registered(reg, "air", &[]);

        world.states.insert(bell, bell_id("false"));
        world.apply_redstone_change(source, redstone_block, None);
        world.drain_updates(&mut torches);
        assert_eq!(world.state_at(bell), bell_id("true"));
        assert_eq!(world.piston_events, [(bell, 1, RsDir::North as u8)]);
        assert_eq!(world.sounds, [(bell, "block.bell.use".to_string())]);

        world.apply_redstone_change(source, air, None);
        world.drain_updates(&mut torches);
        assert_eq!(world.state_at(bell), bell_id("false"));
        assert_eq!(
            world.piston_events.len(),
            1,
            "falling edge must not re-ring the bell"
        );
    }

    /// `PoweredRailBlock.updateState` on real registry states: a `redstone_block`
    /// beneath a `powered_rail` lights it and propagates along up to 8 collinear
    /// powered rails, stopping at distance 9 and never crossing into activator
    /// rails or perpendicular rails.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn powered_rail_lights_from_redstone_block_below_and_chains_up_to_eight() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        let rail_state = |name, shape, powered| {
            registered(
                reg,
                name,
                &[
                    ("shape", shape),
                    ("powered", powered),
                    ("waterlogged", "false"),
                ],
            )
        };
        let redstone_block = registered(reg, "redstone_block", &[]);
        let air = registered(reg, "air", &[]);

        // Place 10 collinear east-west powered rails at x=0..=9, plus an
        // activator rail at x=-1 to verify type isolation.
        for x in 0..=9 {
            world.states.insert(
                RsPos(x, 1, 0),
                rail_state("powered_rail", "east_west", "false"),
            );
        }
        world.states.insert(
            RsPos(-1, 1, 0),
            rail_state("activator_rail", "east_west", "false"),
        );

        // Place a redstone_block directly beneath x=0.
        world.apply_redstone_change(RsPos(0, 0, 0), redstone_block, None);
        world.drain_updates(&mut torches);

        for x in 0..=8 {
            assert_eq!(
                world.state_at(RsPos(x, 1, 0)),
                rail_state("powered_rail", "east_west", "true"),
                "powered_rail at x={x} must be lit"
            );
        }
        assert_eq!(
            world.state_at(RsPos(9, 1, 0)),
            rail_state("powered_rail", "east_west", "false"),
            "powered_rail beyond distance 8 must remain unpowered"
        );
        assert_eq!(
            world.state_at(RsPos(-1, 1, 0)),
            rail_state("activator_rail", "east_west", "false"),
            "powered_rail signal must not cross into activator_rail"
        );

        // Removing the redstone_block unpowers the entire chain.
        world.apply_redstone_change(RsPos(0, 0, 0), air, None);
        world.drain_updates(&mut torches);
        for x in 0..=8 {
            assert_eq!(
                world.state_at(RsPos(x, 1, 0)),
                rail_state("powered_rail", "east_west", "false"),
                "powered_rail at x={x} must turn off when source is removed"
            );
        }
    }

    /// A vanilla wooden trapdoor takes its `BlockSetType` sound names from
    /// the extracted facts rather than a hand table.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn oak_trapdoor_flips_with_the_facts_driven_sound() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        let trapdoor = RsPos(0, 0, 0);
        let lever = RsPos(0, 0, -1);
        let trapdoor_id = |open, powered| {
            registered(
                reg,
                "oak_trapdoor",
                &[
                    ("facing", "north"),
                    ("half", "bottom"),
                    ("open", open),
                    ("powered", powered),
                    ("waterlogged", "false"),
                ],
            )
        };
        world.states.insert(trapdoor, trapdoor_id("false", "false"));
        let lever_on = registered(reg, "lever", &[("face", "wall"), ("powered", "true"), ("facing", "north")]);
        world.states.insert(lever, lever_on);
        world.apply_redstone_change(lever, lever_on, None);
        world.drain_updates(&mut torches);
        assert_eq!(world.state_at(trapdoor), trapdoor_id("true", "true"));
        if crate::block_behaviour_facts_test_ready() {
            assert_eq!(
                world.sounds,
                [(trapdoor, "block.wooden_trapdoor.open".to_string())]
            );
        }
    }

    /// Vertical carried power through a solid block below `lower` (or above
    /// `upper`) places the far half 3 cells from the source — outside
    /// `rs_extend_neighborhood`'s ±2 scan. Mirroring `OPEN`/`POWERED` onto the
    /// paired half keeps both wooden and iron doors synchronized on rising and
    /// falling edges with a single facts-driven sound per flip.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn doors_sync_both_halves_on_vertical_carried_power_through_solid_block() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        let stone = registered(reg, "stone", &[]);
        let air = registered(reg, "air", &[]);
        let door_id = |name, half, open, powered| {
            registered(
                reg,
                name,
                &[
                    ("facing", "north"),
                    ("half", half),
                    ("hinge", "left"),
                    ("open", open),
                    ("powered", powered),
                ],
            )
        };

        // Wooden door powered from below: redstone_torch (y-2) -> stone (y-1)
        // -> oak_door lower (y) & upper (y+1, dy = +3 from torch).
        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        let torch_pos = RsPos(0, -2, 0);
        let floor_block = RsPos(0, -1, 0);
        let lower = RsPos(0, 0, 0);
        let upper = RsPos(0, 1, 0);
        world.states.insert(floor_block, stone);
        world
            .states
            .insert(lower, door_id("oak_door", "lower", "false", "false"));
        world
            .states
            .insert(upper, door_id("oak_door", "upper", "false", "false"));
        world.states.insert(
            torch_pos,
            registered(reg, "redstone_torch", &[("lit", "true")]),
        );
        RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[torch_pos]);
        assert_eq!(
            world.state_at(lower),
            door_id("oak_door", "lower", "true", "true")
        );
        assert_eq!(
            world.state_at(upper),
            door_id("oak_door", "upper", "true", "true"),
            "upper half at dy=+3 must sync with lower half"
        );
        if crate::block_behaviour_facts_test_ready() {
            assert_eq!(
                world.sounds,
                [(lower, "block.wooden_door.open".to_string())]
            );
        }

        world.sounds.clear();
        world.states.insert(torch_pos, air);
        RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[torch_pos]);
        assert_eq!(
            world.state_at(lower),
            door_id("oak_door", "lower", "false", "false")
        );
        assert_eq!(
            world.state_at(upper),
            door_id("oak_door", "upper", "false", "false")
        );
        if crate::block_behaviour_facts_test_ready() {
            assert_eq!(
                world.sounds,
                [(lower, "block.wooden_door.close".to_string())]
            );
        }

        // Iron door powered from above: floor lever (y+3) -> stone (y+2)
        // -> iron_door upper (y+1) & lower (y, dy = -3 from lever).
        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        let lever_pos = RsPos(4, 3, 0);
        let ceiling_block = RsPos(4, 2, 0);
        let upper = RsPos(4, 1, 0);
        let lower = RsPos(4, 0, 0);
        world.states.insert(ceiling_block, stone);
        world
            .states
            .insert(lower, door_id("iron_door", "lower", "false", "false"));
        world
            .states
            .insert(upper, door_id("iron_door", "upper", "false", "false"));
        world.states.insert(
            lever_pos,
            registered(
                reg,
                "lever",
                &[("face", "floor"), ("facing", "north"), ("powered", "true")],
            ),
        );
        RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[lever_pos]);
        assert_eq!(
            world.state_at(upper),
            door_id("iron_door", "upper", "true", "true")
        );
        assert_eq!(
            world.state_at(lower),
            door_id("iron_door", "lower", "true", "true"),
            "lower half at dy=-3 must sync with upper half"
        );
        if crate::block_behaviour_facts_test_ready() {
            assert_eq!(
                world.sounds,
                [(upper, "block.iron_door.open".to_string())]
            );
        }

        world.sounds.clear();
        world.states.insert(
            lever_pos,
            registered(
                reg,
                "lever",
                &[("face", "floor"), ("facing", "north"), ("powered", "false")],
            ),
        );
        RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[lever_pos]);
        assert_eq!(
            world.state_at(upper),
            door_id("iron_door", "upper", "false", "false")
        );
        assert_eq!(
            world.state_at(lower),
            door_id("iron_door", "lower", "false", "false")
        );
        if crate::block_behaviour_facts_test_ready() {
            assert_eq!(
                world.sounds,
                [(upper, "block.iron_door.close".to_string())]
            );
        }
    }

    /// Registry-backed trapdoors (wood + iron) and fence gates open and close
    /// on strong power carried through a solid stone conductor via
    /// `RedstoneWorldAdapter::propagate`, ignore weak-only power behind stone,
    /// and emit their facts-driven sounds.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn trapdoors_and_fence_gate_carried_power_through_solid_block() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        let stone = registered(reg, "stone", &[]);
        let trapdoor_id = |name, open, powered| {
            registered(
                reg,
                name,
                &[
                    ("facing", "north"),
                    ("half", "bottom"),
                    ("open", open),
                    ("powered", powered),
                    ("waterlogged", "false"),
                ],
            )
        };
        let gate_id = |open, powered| {
            registered(
                reg,
                "oak_fence_gate",
                &[
                    ("facing", "north"),
                    ("in_wall", "false"),
                    ("open", open),
                    ("powered", powered),
                ],
            )
        };

        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        let source = RsPos(-1, 0, 0);
        let conductor = RsPos(0, 0, 0);
        let iron_trapdoor = RsPos(1, 0, 0);
        let oak_trapdoor = RsPos(0, 0, 1);
        let fence_gate = RsPos(0, 1, 0);

        world.states.insert(conductor, stone);
        world.states.insert(
            iron_trapdoor,
            trapdoor_id("iron_trapdoor", "false", "false"),
        );
        world
            .states
            .insert(oak_trapdoor, trapdoor_id("oak_trapdoor", "false", "false"));
        world.states.insert(fence_gate, gate_id("false", "false"));

        // A redstone block emits only weak power, so it does not carry through stone.
        world
            .states
            .insert(source, registered(reg, "redstone_block", &[]));
        RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[source]);
        assert_eq!(
            world.state_at(iron_trapdoor),
            trapdoor_id("iron_trapdoor", "false", "false")
        );
        assert_eq!(
            world.state_at(oak_trapdoor),
            trapdoor_id("oak_trapdoor", "false", "false")
        );
        assert_eq!(world.state_at(fence_gate), gate_id("false", "false"));
        assert!(world.sounds.is_empty());

        // A wall lever mounted on the west face of `conductor` (facing west)
        // strongly powers `conductor`, opening all three on its far faces.
        let lever_on = registered(
            reg,
            "lever",
            &[("face", "wall"), ("facing", "west"), ("powered", "true")],
        );
        world.states.insert(source, lever_on);
        RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[source]);
        assert_eq!(
            world.state_at(iron_trapdoor),
            trapdoor_id("iron_trapdoor", "true", "true")
        );
        assert_eq!(
            world.state_at(oak_trapdoor),
            trapdoor_id("oak_trapdoor", "true", "true")
        );
        assert_eq!(world.state_at(fence_gate), gate_id("true", "true"));
        if crate::block_behaviour_facts_test_ready() {
            let mut sounds = std::mem::take(&mut world.sounds);
            sounds.sort();
            assert_eq!(
                sounds,
                [
                    (oak_trapdoor, "block.wooden_trapdoor.open".to_string()),
                    (fence_gate, "block.fence_gate.open".to_string()),
                    (iron_trapdoor, "block.iron_trapdoor.open".to_string()),
                ]
            );
        }

        // Turning the lever off closes all three through the same conductor.
        world.sounds.clear();
        let lever_off = registered(
            reg,
            "lever",
            &[("face", "wall"), ("facing", "west"), ("powered", "false")],
        );
        world.states.insert(source, lever_off);
        RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[source]);
        assert_eq!(
            world.state_at(iron_trapdoor),
            trapdoor_id("iron_trapdoor", "false", "false")
        );
        assert_eq!(
            world.state_at(oak_trapdoor),
            trapdoor_id("oak_trapdoor", "false", "false")
        );
        assert_eq!(world.state_at(fence_gate), gate_id("false", "false"));
        if crate::block_behaviour_facts_test_ready() {
            let mut sounds = std::mem::take(&mut world.sounds);
            sounds.sort();
            assert_eq!(
                sounds,
                [
                    (oak_trapdoor, "block.wooden_trapdoor.close".to_string()),
                    (fence_gate, "block.fence_gate.close".to_string()),
                    (iron_trapdoor, "block.iron_trapdoor.close".to_string()),
                ]
            );
        }
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn comparator_reads_and_updates_the_block_entity_independently_of_powered() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        let pos = RsPos(0, 0, 0);
        let rear = pos.relative(RsDir::West);
        let front = pos.relative(RsDir::East);
        let on = registered(
            reg,
            "comparator",
            &[("facing", "west"), ("powered", "true")],
        );
        let off = registered(
            reg,
            "comparator",
            &[("facing", "west"), ("powered", "false")],
        );
        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        world.states.insert(pos, off);
        world
            .states
            .insert(front, registered(reg, "redstone_lamp", &[]));
        world.comparator_outputs.insert(pos, 7);
        world.analog.insert(rear, 7);
        {
            let mut adapter = RedstoneWorldAdapter::new(reg, &mut world, &mut torches);
            assert_eq!(adapter.redstone_block(pos).weak_signal(RsDir::East), 0);
            adapter.neighbor_changed(pos);
        }
        assert_eq!(world.pending.len(), 1);
        assert_eq!(world.pending[0].0, 2);
        world.advance(2, &mut torches);
        assert_eq!(world.state_at(pos), on);
        assert_eq!(world.comparator_output(pos), 7);
        assert_eq!(
            world.state_at(front),
            registered(reg, "redstone_lamp", &[("lit", "true")])
        );

        world.analog.insert(rear, 11);
        RedstoneWorldAdapter::new(reg, &mut world, &mut torches).neighbor_changed(pos);
        world.advance(4, &mut torches);
        assert_eq!(world.state_at(pos), on);
        assert_eq!(world.comparator_output(pos), 11);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn stepped_dust_reads_wire_power_and_uses_the_full_attachment_face() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        let wire = RsPos(0, 0, 0);
        let step = wire.relative(RsDir::East);
        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        world
            .states
            .insert(wire, registered(reg, "redstone_wire", &[]));
        world.states.insert(step, registered(reg, "stone", &[]));
        world.states.insert(
            step.above(),
            registered(reg, "redstone_wire", &[("power", "12")]),
        );
        let expected = |east, power| {
            registered(
                reg,
                "redstone_wire",
                &[
                    ("east", east),
                    ("west", "side"),
                    ("north", "none"),
                    ("south", "none"),
                    ("power", power),
                ],
            )
        };
        {
            let mut adapter = RedstoneWorldAdapter::new(reg, &mut world, &mut torches);
            adapter.refresh_wire_shape(wire);
            adapter.neighbor_changed(wire);
        }
        assert_eq!(world.state_at(wire), expected("up", "11"));

        world.states.insert(
            step,
            registered(
                reg,
                "oak_trapdoor",
                &[("half", "bottom"), ("open", "false")],
            ),
        );
        {
            let mut adapter = RedstoneWorldAdapter::new(reg, &mut world, &mut torches);
            adapter.refresh_wire_shape(wire);
            adapter.neighbor_changed(wire);
        }
        assert_eq!(world.state_at(wire), expected("side", "0"));
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn powered_dust_emits_using_live_geometry_before_its_stored_shape_is_refreshed() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        let dust = registered(
            reg,
            "redstone_wire",
            &[
                ("power", "11"),
                ("north", "side"),
                ("south", "side"),
                ("west", "side"),
                ("east", "side"),
            ],
        );
        let side = ORIGIN.relative(RsDir::North);
        world.states.extend([
            (ORIGIN, dust),
            (side, registered(reg, "stone", &[])),
            (
                ORIGIN.relative(RsDir::East),
                registered(reg, "redstone_wire", &[]),
            ),
        ]);
        let adapter = RedstoneWorldAdapter::new(reg, &mut world, &mut torches);
        assert_eq!(rs_signal_from(&adapter, ORIGIN, RsDir::East, true), 11);
        assert_eq!(rs_signal_from(&adapter, ORIGIN, RsDir::North, true), 0);
        assert_eq!(rs_signal_from(&adapter, side, RsDir::North, true), 0);
        assert_eq!(adapter.world.state_at(ORIGIN), dust);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn mounted_controls_observers_and_targets_emit_in_the_vanilla_directions() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        for name in ["lever", "polished_blackstone_button"] {
            for (face, attachment) in [
                ("floor", RsDir::Down),
                ("ceiling", RsDir::Up),
                ("wall", RsDir::West),
            ] {
                let id = registered(
                    reg,
                    name,
                    &[("face", face), ("facing", "east"), ("powered", "true")],
                );
                let block = rs_block_from_state(reg, id);
                for dir in RsDir::ALL {
                    assert_eq!(block.weak_signal(dir), 15, "{name} {face} {dir:?}");
                    assert_eq!(
                        block.direct_signal(dir),
                        if dir == attachment { 15 } else { 0 },
                        "{name} {face} {dir:?}"
                    );
                }
            }
        }

        let observer = registered(reg, "observer", &[("facing", "east"), ("powered", "true")]);
        let target = registered(reg, "target", &[("power", "9")]);
        for dir in RsDir::ALL {
            let observer = rs_block_from_state(reg, observer);
            let expected = if dir == RsDir::West { 15 } else { 0 };
            assert_eq!(observer.weak_signal(dir), expected);
            assert_eq!(observer.direct_signal(dir), expected);
            let target = rs_block_from_state(reg, target);
            assert_eq!(target.weak_signal(dir), 9);
            assert_eq!(target.direct_signal(dir), 0);
        }

        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        let wire = RsPos(0, 0, 0);
        world.states.insert(wire.relative(RsDir::East), observer);
        world.states.insert(wire.relative(RsDir::West), observer);
        let adapter = RedstoneWorldAdapter::new(reg, &mut world, &mut torches);
        assert_eq!(
            rs_wire_connection(&adapter, wire, RsDir::East),
            RsWireConnection::Side
        );
        // An east-facing observer emits only from its west back face; its east
        // sensor face (touching `wire` from `wire.relative(West)`) does not connect.
        assert_eq!(
            rs_wire_connection(&adapter, wire, RsDir::West),
            RsWireConnection::None
        );
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn a_pending_tick_does_not_run_on_a_replacement_block() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        let pos = RsPos(0, 0, 0);
        let lamp_off = registered(reg, "redstone_lamp", &[("lit", "false")]);
        let lamp_on = registered(reg, "redstone_lamp", &[("lit", "true")]);
        let torch_off = registered(reg, "redstone_torch", &[("lit", "false")]);
        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        world.states.insert(pos, lamp_on);
        RedstoneWorldAdapter::new(reg, &mut world, &mut torches).neighbor_changed(pos);
        assert_eq!(world.pending.len(), 1);
        assert_eq!(
            world.pending[0].1.block_id,
            reg.block_id_of(lamp_off).unwrap() as u32
        );
        world.states.insert(pos, torch_off);
        world.advance(4, &mut torches);
        assert_eq!(world.state_at(pos), torch_off);
    }
    #[test]
    #[cfg(megu_vanilla_data)]
    fn registry_batch_settles_dust_and_delivers_queued_ticks_after_power_falls() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        let wire = registered(reg, "redstone_wire", &[]);
        let dispenser = RsPos(12, 0, 0);
        let initial_dispenser = registered(
            reg,
            "dispenser",
            &[("facing", "south"), ("triggered", "false")],
        );
        world.states.insert(dispenser, initial_dispenser);
        world.states.extend((1..12).map(|x| (RsPos(x, 0, 0), wire)));
        let target = registered(reg, "target", &[("power", "15")]);
        world.states.insert(ORIGIN, target);
        RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[ORIGIN]);
        assert_eq!(
            reg.get_prop(world.state_at(RsPos(11, 0, 0)), "power")
                .as_deref(),
            Some("5")
        );
        assert_eq!(
            world.state_at(dispenser),
            reg.with_prop(initial_dispenser, "triggered", "true")
        );

        world.advance(1, &mut torches);
        world.states.remove(&ORIGIN);
        RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[ORIGIN]);
        for x in 1..12 {
            assert_eq!(
                reg.get_prop(world.state_at(RsPos(x, 0, 0)), "power")
                    .as_deref(),
                Some("0")
            );
        }
        assert_eq!(world.state_at(dispenser), initial_dispenser);
        world.advance(3, &mut torches);
        assert!(world.dispensed.is_empty());
        world.advance(4, &mut torches);
        assert_eq!(world.dispensed, [dispenser]);
        assert!(world.pending.is_empty());
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn comparator_uses_the_stronger_analog_source_behind_a_conductor() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        let rear = ORIGIN.relative(RsDir::West);
        let behind = rear.relative(RsDir::West);
        let comparator = registered(reg, "comparator", &[("facing", "west")]);
        world.states.insert(ORIGIN, comparator);
        world.states.insert(rear, registered(reg, "stone", &[]));
        world.analog.insert(behind, 3);
        world.item_frames.insert(behind, (RsDir::West, 7));
        RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[behind]);
        world.advance(2, &mut torches);
        assert_eq!(world.comparator_output(ORIGIN), 7);

        world.item_frames.insert(behind, (RsDir::East, 7));
        RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[behind]);
        world.advance(4, &mut torches);
        assert_eq!(world.comparator_output(ORIGIN), 3);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn comparator_reads_block_state_analog_families() {
        // `registry_analog_signal`: block-state analog outputs the host's
        // `analog_signal` hook does not own — cake, composter, cauldrons, end
        // portal frames, respawn anchors, beehives, copper bulbs — all read
        // straight from the 1.21.1 block-state properties.
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        for (name, props, expected) in [
            ("cake", &[("bites", "0")][..], 14u8),
            ("cake", &[("bites", "6")][..], 2),
            ("composter", &[("level", "5")][..], 5),
            ("water_cauldron", &[("level", "2")][..], 2),
            ("powder_snow_cauldron", &[("level", "3")][..], 3),
            ("lava_cauldron", &[][..], 3),
            ("end_portal_frame", &[("eye", "true")][..], 15),
            ("end_portal_frame", &[("eye", "false")][..], 0),
            ("respawn_anchor", &[("charges", "2")][..], 7),
            ("beehive", &[("honey_level", "4")][..], 4),
            ("bee_nest", &[("honey_level", "5")][..], 5),
            ("copper_bulb", &[("lit", "true"), ("powered", "false")][..], 15),
            ("copper_bulb", &[("lit", "false"), ("powered", "true")][..], 0),
            (
                "oxidized_copper_bulb",
                &[("lit", "true"), ("powered", "false")][..],
                15,
            ),
        ] {
            let mut world = MemoryWorld::new(reg);
            let mut torches = BTreeMap::new();
            let comparator = RsPos(2, 0, 0);
            let source = RsPos(1, 0, 0);
            world.states.insert(
                comparator,
                registered(reg, "comparator", &[("facing", "west")]),
            );
            world.states
                .insert(source, registered(reg, name, props));
            RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[source]);
            world.advance(2, &mut torches);
            assert_eq!(
                world.comparator_output(comparator),
                expected,
                "{name} {props:?}"
            );
        }
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn comparator_reads_block_state_analog_through_solid() {
        // The through-conductor path: comparator -> stone -> cake. Vanilla
        // reads the analog source two cells behind when the middle cell is a
        // redstone conductor with no analog output of its own.
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        let comparator = RsPos(3, 0, 0);
        let stone = RsPos(2, 0, 0);
        let cake = RsPos(1, 0, 0);
        world.states.insert(
            comparator,
            registered(reg, "comparator", &[("facing", "west")]),
        );
        world.states.insert(stone, registered(reg, "stone", &[]));
        world.states
            .insert(cake, registered(reg, "cake", &[("bites", "0")]));
        RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[cake]);
        world.advance(2, &mut torches);
        assert_eq!(world.comparator_output(comparator), 14);
    }

    #[test]
    fn daylight_detector_matches_vanilla_update_signal_strength() {
        // `getBrightness(SKY)` at an open-sky cell is 15 whatever the time;
        // `getSkyDarken()` and the sun term come from the world clock, and rain
        // and thunder enter through `getSkyDarken` only. Values below follow
        // `DaylightDetectorBlock.updateSignalStrength (DaylightDetectorBlock.java:65-83)`
        // applied to `DimensionType.timeOfDay` and `Level.updateSkyBrightness`.
        let clear = |day| rs_daylight_detector_signal(15, day, false, false, false);
        assert_eq!(clear(6_000), 15, "noon: sky 15 - darken 0");
        // Sunrise (0) and sunset (12000): sun_angle eased toward 2*PI / 0 gives
        // cos ~ 0.4686 -> round(15 * cos) == 7.
        assert_eq!(clear(0), 7, "sunrise: sun angle scales full sky light to 7");
        assert_eq!(clear(12_000), 7, "sunset: symmetric with sunrise");
        // Dusk (13000): sky 15 - darken 6 = 9, scaled by cos(eased sun_angle) -> 2.
        assert_eq!(clear(13_000), 2);
        // Midnight (18000): sky 15 - darken 11 = 4, cos(1.2 * PI) < 0 -> clamped to 0.
        assert_eq!(clear(18_000), 0);
        // The clock wraps: 24000 is 0, both are pre-dawn.
        assert_eq!(clear(24_000), clear(0));
        assert_eq!(clear(30_000), clear(6_000), "24000 tick wrap");
        // Inverted skips the sun term entirely: `15 - (brightness - darken)`.
        assert_eq!(rs_daylight_detector_signal(15, 6_000, false, false, true), 0);
        assert_eq!(
            rs_daylight_detector_signal(15, 18_000, false, false, true),
            11
        );
        // Weather dims through `getSkyDarken`, so a storm can never out-read
        // clear skies at the same time of day.
        let rain = rs_daylight_detector_signal(15, 6_000, true, false, false);
        let storm = rs_daylight_detector_signal(15, 6_000, true, true, false);
        assert_eq!(rain, 12);
        assert_eq!(storm, 10);
        assert!(storm < rain && rain < clear(6_000));
        // A roofed detector reads its own sky light and nothing else.
        assert_eq!(rs_daylight_detector_signal(0, 6_000, false, false, false), 0);
        assert_eq!(rs_daylight_detector_signal(7, 6_000, false, false, false), 7);
        // A roofed *inverted* detector saturates: `15 - (0 - 11)` clamps to 15.
        assert_eq!(
            rs_daylight_detector_signal(0, 18_000, false, false, true),
            15
        );
    }

    /// `BasePressurePlateBlock.getSignal/getDirectSignal`,
    /// `DetectorRailBlock.getSignal/getDirectSignal` and
    /// `LightningRodBlock.getSignal/getDirectSignal` at the `RsBlock` level: the
    /// weak value is direction-independent, the strong value only exists on the
    /// one face vanilla names.
    #[test]
    fn canonical_signal_sources_emit_weak_and_strong_signals_like_vanilla() {
        for power in [0u8, 7, 15] {
            let plate = RsBlock::PressurePlate { power };
            assert!(plate.is_signal_source(), "plate {power} is a signal source");
            for dir in RsDir::ALL {
                assert_eq!(plate.weak_signal(dir), power, "plate {power} weak {dir:?}");
                // `getDirectSignal` answers only for `Direction.UP`, i.e. the
                // cell *below* the plate is strongly powered.
                let strong = if dir == RsDir::Down { power } else { 0 };
                assert_eq!(plate.direct_signal(dir), strong, "plate {power} {dir:?}");
            }
        }

        for powered in [false, true] {
            let rail = RsBlock::DetectorRail { powered };
            let expected = if powered { 15 } else { 0 };
            assert!(rail.is_signal_source());
            for dir in RsDir::ALL {
                assert_eq!(rail.weak_signal(dir), expected, "rail {dir:?}");
                let strong = if powered && dir == RsDir::Down {
                    15
                } else {
                    0
                };
                assert_eq!(rail.direct_signal(dir), strong, "rail strong {dir:?}");
            }
        }

        for facing in RsDir::ALL {
            let rod = RsBlock::LightningRod {
                powered: true,
                facing,
                waterlogged: false,
            };
            assert!(rod.is_signal_source());
            for dir in RsDir::ALL {
                assert_eq!(rod.weak_signal(dir), 15, "rod weak {dir:?}");
                // `getDirectSignal` names the rod's own `FACING` side: the
                // block it is attached to.
                let strong = if dir == facing.opposite() { 15 } else { 0 };
                assert_eq!(rod.direct_signal(dir), strong, "rod {facing:?} {dir:?}");
            }
            assert_eq!(
                RsBlock::LightningRod {
                    powered: false,
                    facing,
                    waterlogged: false,
                }
                .weak_signal(RsDir::Up),
                0
            );
        }
    }

    /// `RedStoneWireBlock.shouldConnectTo`'s two overloads: the direction-less
    /// probe accepts dust only, the directional one also accepts every
    /// `isSignalSource()` block.
    #[test]
    fn wire_connection_predicate_matches_both_should_connect_to_overloads() {
        let plate = RsBlock::PressurePlate { power: 15 };
        assert!(rs_should_connect_to(wire(), Some(RsDir::East)));
        assert!(rs_should_connect_to(wire(), None));
        assert!(rs_should_connect_to(plate, Some(RsDir::East)));
        assert!(rs_should_connect_to(
            RsBlock::LightningRod {
                powered: false,
                facing: RsDir::Up,
                waterlogged: false,
            },
            Some(RsDir::Down)
        ));
        assert!(rs_should_connect_to(
            RsBlock::DetectorRail { powered: false },
            Some(RsDir::West)
        ));
        // No direction means dust only: an unpowered source never connects
        // through the step-up/step-down probes.
        assert!(!rs_should_connect_to(plate, None));
        assert!(!rs_should_connect_to(
            RsBlock::Solid,
            Some(RsDir::North)
        ));
        // Repeaters connect along their axis, observers only on their sensing
        // face.
        let repeater = repeater(RsDir::East, 1);
        assert!(rs_should_connect_to(repeater, Some(RsDir::East)));
        assert!(rs_should_connect_to(repeater, Some(RsDir::West)));
        assert!(!rs_should_connect_to(repeater, Some(RsDir::North)));
        assert!(!rs_should_connect_to(repeater, None));
        let observer = RsBlock::Observer {
            facing: RsDir::North,
            powered: false,
        };
        assert!(rs_should_connect_to(observer, Some(RsDir::North)));
        assert!(!rs_should_connect_to(observer, Some(RsDir::South)));
        assert!(!rs_should_connect_to(observer, None));
    }

    /// End-to-end: a pressed plate reaches dust, a repeater, a lamp, and locks a
    /// hopper through the block its strong signal powers. Before the plate had
    /// an `RsBlock` arm every one of these read 0.
    #[test]
    fn pressed_plate_powers_dust_repeater_lamp_and_locks_a_hopper() {
        let _guard = crate::world_guard();

        let mut grid = RedstoneSimGrid::default();
        let plate = RsPos(0, 1, 0);
        let dust_pos = RsPos(1, 1, 0);
        let repeater_pos = RsPos(2, 1, 0);
        let lamp = RsPos(3, 1, 0);
        // Support row, plus a hopper one cell under the plate's support: the
        // plate strongly powers the stone below it, and that conductor emits an
        // effective signal to the hopper.
        for x in 0..=3 {
            grid.set_block(RsPos(x, 0, 0), RsBlock::Solid);
        }
        let hopper = RsPos(0, -1, 0);
        grid.set_block(
            hopper,
            RsBlock::Hopper {
                enabled: true,
                facing: RsDir::Down,
            },
        );
        grid.set_block(dust_pos, wire());
        grid.set_block(lamp, RsBlock::Lamp { lit: false });
        grid.set_block(repeater_pos, repeater(RsDir::East, 1));
        // Released first: every receiver stays inert.
        grid.set_block(plate, RsBlock::PressurePlate { power: 0 });
        grid.advance(3);
        assert_eq!(dust(&grid, dust_pos).power, 0);
        assert_eq!(grid.redstone_block(lamp), RsBlock::Lamp { lit: false });
        assert!(!repeater_state(&grid, repeater_pos).0);
        assert!(matches!(
            grid.redstone_block(hopper),
            RsBlock::Hopper { enabled: true, .. }
        ));

        // Press: 15 weak in every direction is what dust and the hopper see;
        // the strong value lights the conductor the hopper reads through.
        grid.set_block(plate, RsBlock::PressurePlate { power: 15 });
        grid.advance(3);
        assert_eq!(dust(&grid, dust_pos).power, 15);
        assert_eq!(grid.redstone_block(lamp), RsBlock::Lamp { lit: true });
        assert!(repeater_state(&grid, repeater_pos).0);
        assert!(
            matches!(
                grid.redstone_block(hopper),
                RsBlock::Hopper { enabled: false, .. }
            ),
            "the plate's strong signal locks the hopper under its support"
        );
    }

    /// End-to-end: a weighted plate's analog `POWER` is the weak signal, and the
    /// strong half is still Down-only.
    #[test]
    fn weighted_plate_power_seven_drives_dust_to_seven() {
        let _guard = crate::world_guard();

        let mut grid = RedstoneSimGrid::default();
        let plate = RsPos(0, 1, 0);
        let dust_pos = RsPos(1, 1, 0);
        for x in 0..=1 {
            grid.set_block(RsPos(x, 0, 0), RsBlock::Solid);
        }
        grid.set_block(dust_pos, wire());
        grid.set_block(plate, RsBlock::PressurePlate { power: 7 });
        assert_eq!(dust(&grid, dust_pos).power, 7);
    }

    /// End-to-end: a powered detector rail powers adjacent dust and strongly
    /// powers the block it sits on.
    #[test]
    fn powered_detector_rail_powers_dust_and_strongly_powers_its_support() {
        let _guard = crate::world_guard();

        let mut grid = RedstoneSimGrid::default();
        let rail = RsPos(0, 1, 0);
        let dust_pos = RsPos(1, 1, 0);
        for x in 0..=1 {
            grid.set_block(RsPos(x, 0, 0), RsBlock::Solid);
        }
        let hopper = RsPos(0, -1, 0);
        grid.set_block(
            hopper,
            RsBlock::Hopper {
                enabled: true,
                facing: RsDir::Down,
            },
        );
        grid.set_block(dust_pos, wire());
        grid.set_block(rail, RsBlock::DetectorRail { powered: false });
        assert_eq!(dust(&grid, dust_pos).power, 0);
        assert!(matches!(
            grid.redstone_block(hopper),
            RsBlock::Hopper { enabled: true, .. }
        ));

        grid.set_block(rail, RsBlock::DetectorRail { powered: true });
        assert_eq!(dust(&grid, dust_pos).power, 15);
        assert!(matches!(
            grid.redstone_block(hopper),
            RsBlock::Hopper { enabled: false, .. }
        ));
    }

    /// End-to-end: a struck lightning rod powers adjacent dust and strongly
    /// powers the block on its `FACING` side (`facing.opposite()`).
    #[test]
    fn powered_lightning_rod_powers_dust_and_the_block_it_is_attached_to() {
        let _guard = crate::world_guard();

        let mut grid = RedstoneSimGrid::default();
        // A rod standing on the floor has `FACING = up`, so it is attached to
        // the cell below it.
        let rod = RsPos(0, 1, 0);
        let dust_pos = RsPos(1, 1, 0);
        let lamp = RsPos(0, 2, 0);
        for x in 0..=1 {
            grid.set_block(RsPos(x, 0, 0), RsBlock::Solid);
        }
        let hopper = RsPos(0, -1, 0);
        grid.set_block(
            hopper,
            RsBlock::Hopper {
                enabled: true,
                facing: RsDir::Down,
            },
        );
        grid.set_block(dust_pos, wire());
        grid.set_block(lamp, RsBlock::Lamp { lit: false });
        grid.set_block(
            rod,
            RsBlock::LightningRod {
                powered: false,
                facing: RsDir::Up,
                waterlogged: false,
            },
        );
        assert_eq!(dust(&grid, dust_pos).power, 0);

        grid.set_block(
            rod,
            RsBlock::LightningRod {
                powered: true,
                facing: RsDir::Up,
                waterlogged: false,
            },
        );
        assert_eq!(dust(&grid, dust_pos).power, 15);
        assert_eq!(grid.redstone_block(lamp), RsBlock::Lamp { lit: true });
        assert!(
            matches!(
                grid.redstone_block(hopper),
                RsBlock::Hopper { enabled: false, .. }
            ),
            "the rod's strong signal powers the block it is attached to"
        );
    }

    /// P1-4: `VibrationSystem.getRedstoneStrengthForDistance`'s `max(1, ...)`
    /// and the block-owned active/cooldown phase lengths.
    #[test]
    fn sculk_strength_edge_and_phase_lengths_follow_the_block_classes() {
        assert_eq!(rs_sculk_redstone_strength(0.0, 8), 15);
        assert_eq!(rs_sculk_redstone_strength(4.0, 8), 8);
        assert_eq!(rs_sculk_redstone_strength(7.9, 8), 1);
        // The range boundary used to read 0 and leave the sensor inactive.
        assert_eq!(rs_sculk_redstone_strength(8.0, 8), 1);
        assert_eq!(rs_sculk_redstone_strength(16.0, 16), 1);
        assert_eq!(rs_sculk_redstone_strength(8.0, 16), 8);
        assert_eq!(rs_sculk_redstone_strength(0.0, 0), 0);

        let evaluate = |calibrated: bool, elapsed: u8| {
            let vibration = RsSculkVibration::from_physical_source("step", 4.0, false);
            rs_sculk_sensor_evaluate(&vibration, 8, None, calibrated, Some(elapsed)).phase
        };
        // `SculkSensorBlock.getActiveTicks` = 30, `Calibrated...` = 10, and both
        // use `COOLDOWN_TICKS` = 10.
        assert_eq!(rs_sculk_active_ticks(false), 30);
        assert_eq!(rs_sculk_active_ticks(true), 10);
        for (calibrated, active) in [(false, 30u8), (true, 10u8)] {
            assert_eq!(evaluate(calibrated, active - 1), RsSculkPhase::Active);
            assert_eq!(evaluate(calibrated, active), RsSculkPhase::Cooldown);
            assert_eq!(evaluate(calibrated, active + 9), RsSculkPhase::Cooldown);
            assert_eq!(evaluate(calibrated, active + 10), RsSculkPhase::Inactive);
        }
    }

    /// The boundary vibration must still *activate* the sensor: the power the
    /// phase gate sees is 1, not 0.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn a_boundary_vibration_still_activates_a_sculk_sensor() {
        let _guard = crate::world_guard();

        let mut grid = RedstoneSimGrid::default();
        let sensor = ORIGIN;
        grid.vibrations.insert(
            sensor,
            RsSculkVibration::from_physical_source("step", 8.0, false),
        );
        grid.set_block(
            sensor,
            RsBlock::SculkSensor {
                calibrated: false,
                facing: RsDir::North,
                phase: RsSculkPhase::Inactive,
                power: 0,
                waterlogged: false,
            },
        );
        let RsBlock::SculkSensor { phase, power, .. } = grid.redstone_block(sensor) else {
            panic!("no sensor at {sensor:?}");
        };
        assert_eq!(phase, RsSculkPhase::Active);
        assert_eq!(power, 1);
    }

    /// P1-11: `Entity.noPhysics` keeps a spectator out of every block-contact
    /// input. `TripWireBlock` powers from `Block.entityInside` and `SculkSensor`
    /// from `ServerLevel.gameEvent`, and `Entity.move` reaches neither for a
    /// no-physics entity — so a spectator standing in a wire cell or walking on
    /// a sensor must leave both unpressed. Pre-fix the entity rows carried only
    /// an AABB (indistinguishable from a player's) and the sculk evaluator had
    /// no emitter flag.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn a_spectator_emitter_presses_neither_a_tripwire_nor_a_sculk_sensor() {
        use RsTripwireCell::{Hook, Wire};

        // ---- tripwire line ----
        let wire_cell = RsAabb {
            min: [0.0, 0.0, 0.0],
            max: [1.0, 0.125, 1.0],
        };
        let body = RsAabb {
            min: [0.25, 0.0, 0.25],
            max: [0.75, 1.8, 0.75],
        };
        let line = |entity_intersects: bool| {
            rs_tripwire_line(
                RsDir::East,
                &[
                    Wire {
                        powered: false,
                        disarmed: false,
                        entity_intersects,
                    },
                    Hook {
                        facing: RsDir::West,
                        attached: true,
                    },
                ],
            )
        };
        let pressed_by = |entity: RsContactEntity| {
            line(rs_tripwire_entity_intersects(wire_cell, &[entity])).powered
        };
        assert!(
            pressed_by(RsContactEntity::physical(body)),
            "a mob or non-spectator player in the cell presses the wire"
        );
        assert!(
            !pressed_by(RsContactEntity::spectator(body)),
            "a spectator in the cell must leave the wire unpressed"
        );

        // ---- sculk sensor ----
        let step = |no_physics: bool| {
            let vibration = RsSculkVibration {
                event: "step".into(),
                distance: 1.0,
                wool_occluded: false,
                emitter_no_physics: no_physics,
            };
            rs_sculk_sensor_evaluate(&vibration, 8, None, false, Some(0))
        };
        let physical = step(false);
        assert_eq!(physical.phase, RsSculkPhase::Active);
        assert_eq!(physical.power, 14);
        let spectator = step(true);
        assert_eq!(
            spectator.phase,
            RsSculkPhase::Inactive,
            "a no-physics emitter submits no game event"
        );
        assert_eq!(spectator.power, 0);
    }

    /// The host-side vibration row carries the emitter's physics verdict all the
    /// way into the sensor's power, so a spectator's step cannot power dust.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn a_spectator_vibration_never_reaches_a_sculk_sensor() {
        crate::test_support::require_vanilla_data();
        let reg = crate::block_registry::breg().unwrap();
        let mut world = MemoryWorld::new(reg);
        let prop = |world: &MemoryWorld, pos: RsPos, key: &str| {
            reg.get_prop(world.state_at(pos), key)
        };
        let sensor = RsPos(30, 0, 0);
        let dust = RsPos(30, 0, 1);
        world.states.insert(sensor, registered(reg, "sculk_sensor", &[]));
        world
            .states
            .insert(dust, registered(reg, "redstone_wire", &[("power", "0")]));
        let mut torches = BTreeMap::new();
        world.vibrations.insert(
            sensor,
            RsSculkVibration {
                event: "step".into(),
                distance: 1.0,
                wool_occluded: false,
                emitter_no_physics: true,
            },
        );
        RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[sensor]);
        assert_eq!(
            prop(&world, sensor, "sculk_sensor_phase").as_deref(),
            Some("inactive")
        );
        assert_eq!(prop(&world, sensor, "power").as_deref(), Some("0"));
        world.drain_updates(&mut torches);
        assert_eq!(prop(&world, dust, "power").as_deref(), Some("0"));

        // The same vibration from a physical emitter does power it, so the test
        // is about the flag and not about a sensor that cannot work at all.
        world.vibrations.insert(
            sensor,
            RsSculkVibration::from_physical_source("step", 1.0, false),
        );
        RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[sensor]);
        assert_eq!(
            prop(&world, sensor, "sculk_sensor_phase").as_deref(),
            Some("active")
        );
    }

    #[test]
    fn tripwire_requires_opposed_attached_hooks_and_respects_shears() {
        use RsTripwireCell::{Hook, Other, Wire};
        let clear_wire = Wire {
            powered: false,
            disarmed: false,
            entity_intersects: false,
        };
        let connected = rs_tripwire_line(
            RsDir::East,
            &[
                clear_wire,
                Hook {
                    facing: RsDir::West,
                    attached: true,
                },
            ],
        );
        assert_eq!(
            connected,
            RsTripwireResult {
                attached: true,
                powered: false,
                wire_count: 1,
                wires: vec![RsTripwireWireResult {
                    attached: true,
                    powered: false
                }],
            }
        );

        let intersecting_wire = Wire {
            powered: false,
            disarmed: false,
            entity_intersects: true,
        };
        let triggered = rs_tripwire_line(
            RsDir::East,
            &[
                intersecting_wire,
                Hook {
                    facing: RsDir::West,
                    attached: true,
                },
            ],
        );
        assert!(triggered.attached && triggered.powered);
        assert_eq!(
            triggered.wires,
            [RsTripwireWireResult {
                attached: true,
                powered: true
            }]
        );
        let disarmed = rs_tripwire_line(
            RsDir::East,
            &[
                Wire {
                    powered: false,
                    disarmed: true,
                    entity_intersects: true,
                },
                Hook {
                    facing: RsDir::West,
                    attached: true,
                },
            ],
        );
        assert!(disarmed.attached && !disarmed.powered);
        let wire_box = RsAabb {
            min: [0.1, 0.1, 0.1],
            max: [0.9, 0.2, 0.9],
        };
        let inside = RsAabb {
            min: [0.5, 0.15, 0.5],
            max: [1.5, 1.5, 1.5],
        };
        assert!(rs_tripwire_entity_intersects(
            wire_box,
            &[RsContactEntity::physical(inside)]
        ));
        // The same box carrying `Entity.noPhysics` is a spectator: vanilla never
        // runs their `Block.entityInside`, so the wire stays unpressed.
        assert!(!rs_tripwire_entity_intersects(
            wire_box,
            &[RsContactEntity::spectator(inside)]
        ));
        assert!(!rs_tripwire_entity_intersects(
            wire_box,
            &[RsContactEntity::physical(RsAabb {
                min: [1.0, 0.0, 0.0],
                max: [2.0, 1.0, 1.0],
            })]
        ));
        for cells in [
            vec![
                Wire {
                    powered: false,
                    disarmed: false,
                    entity_intersects: true,
                },
                Hook {
                    facing: RsDir::East,
                    attached: true,
                },
            ],
            vec![
                Wire {
                    powered: false,
                    disarmed: false,
                    entity_intersects: false,
                },
                Hook {
                    facing: RsDir::West,
                    attached: false,
                },
            ],
            vec![
                Wire {
                    powered: false,
                    disarmed: false,
                    entity_intersects: false,
                },
                Other,
                Hook {
                    facing: RsDir::West,
                    attached: true,
                },
            ],
        ] {
            assert!(!rs_tripwire_line(RsDir::East, &cells).attached);
            assert!(!rs_tripwire_line(RsDir::East, &cells).powered);
        }
        let forty = vec![
            Wire {
                powered: false,
                disarmed: false,
                entity_intersects: false,
            };
            40
        ]
        .into_iter()
        .chain([Hook {
            facing: RsDir::West,
            attached: true,
        }])
        .collect::<Vec<_>>();
        assert!(rs_tripwire_line(RsDir::East, &forty).attached);
        let forty_one = vec![
            Wire {
                powered: false,
                disarmed: false,
                entity_intersects: false,
            };
            41
        ]
        .into_iter()
        .chain([Hook {
            facing: RsDir::West,
            attached: true,
        }])
        .collect::<Vec<_>>();
        assert!(!rs_tripwire_line(RsDir::East, &forty_one).attached);
    }

    #[test]
    fn sculk_sensor_frequency_attenuation_occlusion_and_phases() {
        // `assets/sound_facts_1211.json` `game_event_frequencies` — the
        // extracted `VIBRATION_FREQUENCY_FOR_EVENT` map. Skip rather than
        // fail when the pinned artifact is not reachable from this test's
        // working directory (headless/CI checkouts without `assets/`).
        if crate::game_event_vibration_frequency("step") != Some(1) {
            eprintln!(
                "sculk_sensor_frequency: sound_facts_1211.json not loaded; \
                 skipping artifact-pinned frequency assertions"
            );
            return;
        }
        let frequencies = [
            ("step", 1),
            ("swim", 1),
            ("flap", 1),
            ("hit_ground", 2),
            ("projectile_land", 2),
            ("splash", 2),
            ("instrument_play", 3),
            ("item_interact_finish", 3),
            ("projectile_shoot", 3),
            ("elytra_glide", 4),
            ("entity_action", 4),
            ("unequip", 4),
            ("entity_dismount", 5),
            ("equip", 5),
            ("entity_interact", 6),
            ("entity_mount", 6),
            ("shear", 6),
            ("entity_damage", 7),
            ("eat", 8),
            ("drink", 8),
            ("block_close", 9),
            ("block_deactivate", 9),
            ("block_detach", 9),
            ("container_close", 9),
            ("block_activate", 10),
            ("block_attach", 10),
            ("block_open", 10),
            ("container_open", 10),
            ("note_block_play", 10),
            ("prime_fuse", 10),
            ("block_change", 11),
            ("block_destroy", 12),
            ("fluid_pickup", 12),
            ("fluid_place", 13),
            ("block_place", 13),
            ("entity_place", 14),
            ("lightning_strike", 14),
            ("teleport", 14),
            ("entity_die", 15),
            ("explode", 15),
        ];
        for (event, expected) in frequencies {
            assert_eq!(rs_sculk_frequency(event), Some(expected), "{event}");
        }
        for i in 1..=15u8 {
            assert_eq!(
                rs_sculk_frequency(&format!("resonate_{i}")),
                Some(i),
                "resonate_{i}"
            );
        }
        // Events vanilla's map does not carry vibrate at the default 0 —
        // `item_interact_start`, `dispense_fail`, `entity_roar` and
        // `entity_shake` were hand-table inventions; `unknown_event` covers
        // the miss path. Namespaced names resolve through the same key
        // normalization the registry uses.
        for event in [
            "item_interact_start",
            "dispense_fail",
            "entity_roar",
            "entity_shake",
            "unknown_event",
        ] {
            assert_eq!(rs_sculk_frequency(event), None, "{event}");
        }
        assert_eq!(rs_sculk_frequency("minecraft:step"), Some(1));

        let sensor = |distance, occluded, filter, calibrated, elapsed| {
            let vibration = RsSculkVibration::from_physical_source("step", distance, occluded);
            rs_sculk_sensor_evaluate(&vibration, 8, filter, calibrated, elapsed)
        };
        assert_eq!(sensor(0.0, false, None, false, Some(0)).power, 15);
        assert_eq!(sensor(4.0, false, None, false, Some(0)).power, 8);
        // `getRedstoneStrengthForDistance`'s `max(1, ...)`: an in-range
        // vibration at the range boundary reads 1, never 0.
        assert_eq!(sensor(8.0, false, None, false, Some(0)).power, 1);
        assert_eq!(sensor(2.0, true, None, false, Some(0)).power, 0);
        assert_eq!(sensor(2.0, false, Some(2), true, Some(0)).power, 0);
        assert_eq!(sensor(2.0, false, Some(1), true, Some(0)).power, 12);
        // Unpowered (`None` / `Some(0)`) calibrated sensor accepts all frequencies.
        assert_eq!(sensor(2.0, false, None, true, Some(0)).power, 12);
        assert_eq!(sensor(2.0, false, Some(0), true, Some(0)).power, 12);
        assert_eq!(
            sensor(2.0, false, None, false, Some(29)).phase,
            RsSculkPhase::Active
        );
        assert_eq!(
            sensor(2.0, false, None, false, Some(30)).phase,
            RsSculkPhase::Cooldown
        );
        assert_eq!(
            sensor(2.0, false, None, false, Some(39)).phase,
            RsSculkPhase::Cooldown
        );
        assert_eq!(
            sensor(2.0, false, None, false, Some(40)).phase,
            RsSculkPhase::Inactive
        );
        assert_eq!(
            sensor(2.0, false, None, true, Some(9)).phase,
            RsSculkPhase::Active
        );
        assert_eq!(
            sensor(2.0, false, None, true, Some(10)).phase,
            RsSculkPhase::Cooldown
        );
        assert_eq!(
            sensor(2.0, false, None, true, Some(20)).phase,
            RsSculkPhase::Inactive
        );
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn redstone_world_decodes_sensor_state_properties() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        let daylight = registered(reg, "daylight_detector", &[("inverted", "true")]);
        assert_eq!(
            rs_daylight_detector_state(reg, daylight),
            Some(RsDaylightDetectorState { inverted: true })
        );
        let wire = registered(
            reg,
            "tripwire",
            &[
                ("attached", "true"),
                ("disarmed", "true"),
                ("powered", "false"),
            ],
        );
        assert_eq!(
            rs_tripwire_cell_from_state(reg, wire),
            Some(RsTripwireCell::Wire {
                powered: false,
                disarmed: true,
                entity_intersects: false,
            })
        );
        let hook = registered(
            reg,
            "tripwire_hook",
            &[
                ("attached", "true"),
                ("facing", "east"),
                ("powered", "true"),
            ],
        );
        assert_eq!(
            rs_tripwire_cell_from_state(reg, hook),
            Some(RsTripwireCell::Hook {
                facing: RsDir::East,
                attached: true
            })
        );
        assert_eq!(
            rs_tripwire_hook_state(reg, hook),
            Some(RsTripwireHookState {
                facing: RsDir::East,
                attached: true,
                powered: true
            })
        );
        let sensor = registered(
            reg,
            "sculk_sensor",
            &[("power", "0"), ("sculk_sensor_phase", "inactive")],
        );
        assert_eq!(
            rs_sculk_sensor_state(reg, sensor),
            Some(RsSculkSensorState {
                calibrated: false,
                phase: RsSculkPhase::Inactive,
                power: 0
            })
        );
        let calibrated = registered(
            reg,
            "calibrated_sculk_sensor",
            &[("power", "12"), ("sculk_sensor_phase", "active")],
        );
        assert_eq!(
            rs_sculk_sensor_state(reg, calibrated),
            Some(RsSculkSensorState {
                calibrated: true,
                phase: RsSculkPhase::Active,
                power: 12
            })
        );
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn redstone_sensors_daylight_tripwire_sculk_live_wire() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        let mut torches = BTreeMap::new();
        let prop = |world: &MemoryWorld, pos: RsPos, key: &str| {
            reg.get_prop(world.state_at(pos), key)
        };

        // --- Daylight detector: stored power is authoritative until the world
        // reports the environment, then the evaluator owns it. Normal mode
        // emits in daylight; inverted mode emits at night.
        let mut world = MemoryWorld::new(reg);
        let detector = RsPos(0, 0, 0);
        let dust = RsPos(0, 0, 1);
        world.states.insert(
            detector,
            registered(reg, "daylight_detector", &[("power", "0")]),
        );
        world
            .states
            .insert(dust, registered(reg, "redstone_wire", &[("power", "0")]));
        RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[detector]);
        world.drain_updates(&mut torches);
        assert_eq!(prop(&world, dust, "power").as_deref(), Some("0"));

        world.daylight.insert(detector, (15, 6_000, false, false));
        RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[detector]);
        assert_eq!(prop(&world, detector, "power").as_deref(), Some("15"));
        world.drain_updates(&mut torches);
        assert_eq!(prop(&world, dust, "power").as_deref(), Some("15"));

        // Inverted: dark at noon, lit at midnight (11 = 15 - max(0, 15 - 11)).
        world.apply_redstone_change(
            detector,
            registered(
                reg,
                "daylight_detector",
                &[("inverted", "true"), ("power", "0")],
            ),
            None,
        );
        RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[detector]);
        world.drain_updates(&mut torches);
        assert_eq!(prop(&world, detector, "power").as_deref(), Some("0"));
        assert_eq!(prop(&world, dust, "power").as_deref(), Some("0"));
        world.daylight.insert(detector, (15, 18_000, false, false));
        RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[detector]);
        assert_eq!(prop(&world, detector, "power").as_deref(), Some("11"));
        world.drain_updates(&mut torches);
        assert_eq!(prop(&world, dust, "power").as_deref(), Some("11"));

        // --- Tripwire hook: entity on the line powers the hook, the wire cells
        // and the dust beside the hook; clearing the entity shuts it off.
        let mut world = MemoryWorld::new(reg);
        let hook = RsPos(10, 0, 0);
        let cell = RsPos(11, 0, 0);
        let far_hook = RsPos(12, 0, 0);
        let dust = RsPos(10, 0, 1);
        world.states.extend([
            (
                RsPos(9, 0, 0),
                registered(reg, "stone", &[]),
            ),
            (
                hook,
                registered(
                    reg,
                    "tripwire_hook",
                    &[("attached", "false"), ("facing", "east")],
                ),
            ),
            (cell, registered(reg, "tripwire", &[("disarmed", "false")])),
            (
                far_hook,
                registered(
                    reg,
                    "tripwire_hook",
                    &[("attached", "true"), ("facing", "west")],
                ),
            ),
            (
                RsPos(13, 0, 0),
                registered(reg, "stone", &[]),
            ),
            (dust, registered(reg, "redstone_wire", &[("power", "0")])),
        ]);
        RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[hook]);
        world.drain_updates(&mut torches);
        assert_eq!(prop(&world, hook, "powered").as_deref(), Some("false"));
        assert_eq!(prop(&world, dust, "power").as_deref(), Some("0"));

        world.entities.push(RsContactEntity::physical(RsAabb {
            min: [11.25, 0.0, 0.25],
            max: [11.75, 1.0, 0.75],
        }));
        RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[hook]);
        assert_eq!(prop(&world, hook, "attached").as_deref(), Some("true"));
        assert_eq!(prop(&world, hook, "powered").as_deref(), Some("true"));
        assert_eq!(prop(&world, cell, "attached").as_deref(), Some("true"));
        assert_eq!(prop(&world, cell, "powered").as_deref(), Some("true"));
        world.drain_updates(&mut torches);
        assert_eq!(prop(&world, dust, "power").as_deref(), Some("15"));

        world.entities.clear();
        RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[hook]);
        world.drain_updates(&mut torches);
        assert_eq!(prop(&world, hook, "powered").as_deref(), Some("false"));
        assert_eq!(prop(&world, dust, "power").as_deref(), Some("0"));

        // --- Sculk sensor: a block_place vibration powers the dust for the
        // vanilla 30-tick pulse, then cools down and re-arms.
        let mut world = MemoryWorld::new(reg);
        let sensor = RsPos(20, 0, 0);
        let dust = RsPos(20, 0, 1);
        world.states.insert(sensor, registered(reg, "sculk_sensor", &[]));
        world
            .states
            .insert(dust, registered(reg, "redstone_wire", &[("power", "0")]));
        world.vibrations.insert(
            sensor,
            RsSculkVibration {
                event: "block_place".into(),
                distance: 2.0,
                wool_occluded: false,
                emitter_no_physics: false,
            },
        );
        RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[sensor]);
        assert_eq!(
            prop(&world, sensor, "sculk_sensor_phase").as_deref(),
            Some("active")
        );
        assert_eq!(prop(&world, sensor, "power").as_deref(), Some("12"));
        world.drain_updates(&mut torches);
        assert_eq!(prop(&world, dust, "power").as_deref(), Some("12"));

        world.advance(30, &mut torches);
        assert_eq!(
            prop(&world, sensor, "sculk_sensor_phase").as_deref(),
            Some("cooldown")
        );
        world.drain_updates(&mut torches);
        assert_eq!(prop(&world, dust, "power").as_deref(), Some("0"));
        world.advance(40, &mut torches);
        assert_eq!(
            prop(&world, sensor, "sculk_sensor_phase").as_deref(),
            Some("inactive")
        );

        // --- Calibrated sensor: 10-tick pulse, frequency filter on the amethyst
        // back face (`facing.opposite()` = South), which also emits 0 output,
        // while the front (`North`) and sides (`East`/`West`) emit power.
        let mut world = MemoryWorld::new(reg);
        let sensor = RsPos(30, 0, 0);
        let back_input = sensor.relative(RsDir::South); // facing.opposite() = amethyst input
        let front_out = sensor.relative(RsDir::North); // facing side emits output
        let loud = sensor.relative(RsDir::East);
        world.states.extend([
            (
                sensor,
                registered(
                    reg,
                    "calibrated_sculk_sensor",
                    &[("facing", "north"), ("power", "0")],
                ),
            ),
            (
                back_input,
                registered(
                    reg,
                    "lever",
                    &[("face", "floor"), ("powered", "true")],
                ),
            ),
            (
                front_out,
                registered(reg, "redstone_wire", &[("power", "0")]),
            ),
            (
                loud,
                registered(reg, "redstone_wire", &[("power", "0")]),
            ),
        ]);
        world.vibrations.insert(
            sensor,
            RsSculkVibration {
                event: "explode".into(), // frequency 15 = filter input
                distance: 2.0,
                wool_occluded: false,
                emitter_no_physics: false,
            },
        );
        RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[sensor]);
        assert_eq!(
            prop(&world, sensor, "sculk_sensor_phase").as_deref(),
            Some("active")
        );
        assert_eq!(prop(&world, sensor, "power").as_deref(), Some("14"));
        world.drain_updates(&mut torches);
        assert_eq!(prop(&world, loud, "power").as_deref(), Some("14"));
        assert_eq!(prop(&world, front_out, "power").as_deref(), Some("14"));
        // Output toward the amethyst back face (`facing.opposite()`) is always 0.
        let active_sensor = RsBlock::SculkSensor {
            calibrated: true,
            facing: RsDir::North,
            phase: RsSculkPhase::Active,
            power: 14,
            waterlogged: false,
        };
        assert_eq!(active_sensor.weak_signal(RsDir::South), 0);
        assert_eq!(active_sensor.weak_signal(RsDir::North), 14);

        // A filtered-out frequency never activates the sensor.
        world.vibrations.insert(
            sensor,
            RsSculkVibration {
                event: "lightning_strike".into(), // frequency 14 != filter 15
                distance: 1.0,
                wool_occluded: false,
                emitter_no_physics: false,
            },
        );
        world.advance(20, &mut torches);
        assert_eq!(
            prop(&world, sensor, "sculk_sensor_phase").as_deref(),
            Some("inactive")
        );
        world.vibrations.remove(&sensor);
        RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[sensor]);
        world.drain_updates(&mut torches);
        assert_eq!(
            prop(&world, sensor, "sculk_sensor_phase").as_deref(),
            Some("inactive")
        );
        assert_eq!(prop(&world, loud, "power").as_deref(), Some("0"));
    }

    #[test]
    fn piston_registry_name_classification_matches_vanilla_1211() {
        // P0-1: `PistonBaseBlock.isPushable` over registry names — the jar's
        // `PushReaction`, `hasBlockEntity`, `destroySpeed == -1` and the
        // slime/honey glue, exactly as 1.21.1 assigns them. The reaction column is
        // `assets/block_behaviour_facts_1211.json`'s, so the test reads the production
        // data path instead of a table beside it.
        if !crate::block_behaviour_facts_test_ready() {
            return;
        }
        let pushable = |name: &str| {
            rs_piston_is_pushable(&rs_push_block_of_name(name, false, 1.5, false), true, true)
        };
        for name in [
            "stone",
            "dirt",
            "oak_planks",
            "white_wool",
            "sand",
            "gravel",
            "glass",
            "ice",
            "oak_log",
            "stone_bricks",
            "terracotta",
            "netherrack",
            "redstone_block",
            "oak_leaves",
            "snow_block",
            "slime_block",
            "honey_block",
            // Buttons are `PushReaction.DESTROY` in the jar — `Blocks`' shared button
            // factory (`dga.a(dtr)`) sets `.a(epj.b)` — so they resolve only while the
            // forward walk allows destruction, which this call allows.
            "stone_button",
            "oak_button",
        ] {
            assert!(pushable(name), "{name} must be pushable");
        }
        // `PushReaction.BLOCK` and explicit immovable blocks stop the line even
        // at positive hardness; `destroySpeed == -1` blocks (`bedrock`,
        // `end_portal_frame`, etc.) stop the line via `hardness < 0.0`.
        for name in [
            "obsidian",
            "crying_obsidian",
            "respawn_anchor",
            "reinforced_deepslate",
            "anvil",
            "chipped_anvil",
            "damaged_anvil",
            "grindstone",
            "lodestone",
            "piston_head",
            "moving_piston",
            "end_gateway",
            "end_portal",
            "nether_portal",
            "barrier",
            "command_block",
            "chain_command_block",
            "repeating_command_block",
            "structure_block",
            "jigsaw",
        ] {
            assert!(!pushable(name), "{name} must be immovable");
        }
        for name in ["bedrock", "end_portal_frame"] {
            assert!(
                !rs_piston_is_pushable(&rs_push_block_of_name(name, false, -1.0, false), true, true),
                "{name} (destroySpeed == -1) must be immovable",
            );
        }
        // `hasBlockEntity` blocks never move even with `PushReaction.NORMAL`.
        for name in [
            "chest",
            "trapped_chest",
            "ender_chest",
            "barrel",
            "furnace",
            "blast_furnace",
            "smoker",
            "hopper",
            "dispenser",
            "dropper",
            "brewing_stand",
            "jukebox",
            "lectern",
            "beehive",
            "bee_nest",
            "chiseled_bookshelf",
            "crafter",
            "enchanting_table",
            "beacon",
            "spawner",
            "trial_spawner",
            "vault",
            "campfire",
            "soul_campfire",
            "sculk_sensor",
            "calibrated_sculk_sensor",
            "daylight_detector",
            "oak_sign",
            "red_banner",
        ] {
            assert!(!pushable(name), "{name} must be immovable (block entity)");
        }
        // `PushReaction.DESTROY` cells break instead of moving: they resolve
        // only while the forward walk allows destruction.
        for name in [
            "torch",
            "lever",
            "oak_door",
            "redstone_torch",
            "redstone_wire",
            "repeater",
            "comparator",
            "oak_pressure_plate",
            "tripwire_hook",
            "snow",
            "water",
            "lava",
            "cobweb",
            "oak_sapling",
            "wheat",
            "decorated_pot",
            "red_bed",
            "red_shulker_box",
            "bell",
            "lantern",
        ] {
            let block = rs_push_block_of_name(name, false, 0.5, false);
            assert_eq!(block.reaction, RsPushReaction::Destroy, "{name}");
            assert!(rs_piston_is_pushable(&block, true, true), "{name} breaks");
            assert!(!rs_piston_is_pushable(&block, false, true), "{name} held");
        }
        // The reaction column is the jar's, not a list beside it: a block the retired
        // tables forgot still answers DESTROY (leaves come from `dga.a(dnm)`, potted
        // plants from `dga.a(dfy)`), and the piston bodies the table omitted because
        // `isPushable` short-circuits them still report the `BLOCK` vanilla assigns.
        for name in ["acacia_leaves", "birch_leaves", "flower_pot", "potted_poppy",
                     "white_bed", "white_candle", "red_shulker_box"] {
            let block = rs_push_block_of_name(name, false, 0.5, false);
            assert_eq!(block.reaction, RsPushReaction::Destroy, "{name}");
        }
        for name in ["piston", "sticky_piston"] {
            assert_eq!(
                rs_push_block_of_name(name, false, 1.5, false).reaction,
                RsPushReaction::Block,
                "{name} is `PushReaction.BLOCK` in the jar; `isPushable` checks the                  piston-body `is()` pair before the reaction switch"
            );
        }
        // The sixteen glazed terracottas only move along their facing axis.
        let glazed = rs_push_block_of_name("red_glazed_terracotta", false, 1.4, false);
        assert_eq!(glazed.reaction, RsPushReaction::PushOnly);
        assert!(rs_piston_is_pushable(&glazed, false, true));
        assert!(!rs_piston_is_pushable(&glazed, false, false));
        // Slime/honey glue families.
        assert_eq!(
            rs_push_block_of_name("slime_block", false, 0.0, false).sticky,
            RsSticky::Slime
        );
        assert_eq!(
            rs_push_block_of_name("honey_block", false, 0.0, false).sticky,
            RsSticky::Honey
        );
        assert_eq!(
            rs_push_block_of_name("stone", false, 1.5, false).sticky,
            RsSticky::None
        );
        // Piston bodies: retracted bases push, extended ones never move.
        let extended = rs_push_block_of_name("piston", false, 1.5, true);
        assert!(extended.piston_base && extended.extended);
        assert!(!rs_piston_is_pushable(&extended, true, true));
        let retracted = rs_push_block_of_name("sticky_piston", false, 1.5, false);
        assert!(retracted.piston_base && !retracted.extended);
        assert!(rs_piston_is_pushable(&retracted, true, true));
        // `destroySpeed == -1` is unbreakable regardless of name tables.
        let bedrock = rs_push_block_of_name("bedrock", false, -1.0, false);
        assert!(bedrock.unbreakable);
        assert!(!rs_piston_is_pushable(&bedrock, true, true));
    }

    /// `PistonBaseBlock.isPushable`'s `state.hasBlockEntity()` reads the same
    /// pinned `BlockEntityType.validBlocks`/`EntityBlock` facts the chunk
    /// packet emits — a state-level check so `moving_piston` (in `validBlocks`
    /// but never an `EntityBlock`) does not leak the name-level answer.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn block_entity_flag_agrees_with_pinned_facts_per_state() {
        if !crate::block_registry::block_facts_test_support::block_entity_facts_test_ready() {
            return;
        }
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        let facts = crate::block_registry::block_entity_facts()
            .expect("block_entity_facts pack file");
        for name in [
            "chest",
            "trapped_chest",
            "ender_chest",
            "furnace",
            "blast_furnace",
            "smoker",
            "barrel",
            "hopper",
            "dispenser",
            "dropper",
            "brewing_stand",
            "enchanting_table",
            "beacon",
            "jukebox",
            "lectern",
            "bell",
            "campfire",
            "soul_campfire",
            "beehive",
            "bee_nest",
            "sculk_sensor",
            "calibrated_sculk_sensor",
            "sculk_catalyst",
            "sculk_shrieker",
            "decorated_pot",
            "chiseled_bookshelf",
            "crafter",
            "trial_spawner",
            "vault",
            "conduit",
            "red_bed",
            "red_shulker_box",
            "oak_sign",
            "oak_wall_sign",
            "oak_hanging_sign",
            "suspicious_sand",
            "suspicious_gravel",
        ] {
            let state = registered(reg, name, &[]);
            let block = rs_push_block_of_state(reg, state);
            assert!(
                block.block_entity,
                "{name}: pinned facts say this state has a block entity"
            );
            assert!(
                facts.state_entry(state).is_some(),
                "{name}: facts table must carry the same state"
            );
        }
        // `PushReaction.NORMAL` + `hasBlockEntity` is immovable; `DESTROY`
        // cells (bell, decorated_pot, ...) break instead, so only the normal
        // containers/signs/beds pin the unpushable outcome here.
        for name in [
            "chest",
            "furnace",
            "barrel",
            "hopper",
            "enchanting_table",
            "beacon",
            "jukebox",
            "lectern",
            "beehive",
            "sculk_sensor",
            "oak_sign",
            "chiseled_bookshelf",
            "crafter",
        ] {
            let state = registered(reg, name, &[]);
            let block = rs_push_block_of_state(reg, state);
            assert!(block.block_entity, "{name}");
            assert_eq!(
                block.reaction,
                RsPushReaction::Normal,
                "{name}: expected NORMAL push reaction"
            );
            assert!(!rs_piston_is_pushable(&block, true, true), "{name}");
        }
        for name in ["stone", "dirt", "oak_planks", "air", "moving_piston"] {
            let state = registered(reg, name, &[]);
            let block = rs_push_block_of_state(reg, state);
            assert!(
                !block.block_entity,
                "{name}: pinned facts say this state has no block entity"
            );
            assert!(
                facts.state_entry(state).is_none(),
                "{name}: facts table must agree"
            );
        }
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn memory_piston_pushes_registry_blocks_and_stops_at_immovables() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        for (name, extends) in [
            ("stone", true),
            ("dirt", true),
            ("oak_planks", true),
            ("white_wool", true),
            ("sand", true),
            ("glass", true),
            ("obsidian", false),
            ("bedrock", false),
            ("chest", false),
            ("furnace", false),
            ("anvil", false),
        ] {
            let mut world = MemoryWorld::new(reg);
            let mut torches = BTreeMap::new();
            let piston = RsPos(0, 0, 0);
            let head = piston.relative(RsDir::East);
            let dst = head.relative(RsDir::East);
            let power = piston.relative(RsDir::South);
            let piston_off = registered(
                reg,
                "piston",
                &[("facing", "east"), ("extended", "false")],
            );
            let piston_on = registered(
                reg,
                "piston",
                &[("facing", "east"), ("extended", "true")],
            );
            let head_state = registered(
                reg,
                "piston_head",
                &[("facing", "east"), ("short", "false"), ("type", "normal")],
            );
            let moving_state =
                moving_piston_state(reg, RsDir::East, false).expect("moving_piston state");
            let payload = registered(reg, name, &[]);
            let air = registered(reg, "air", &[]);
            world.states.insert(piston, piston_off);
            world.states.insert(head, payload);
            world.apply_redstone_change(power, registered(reg, "redstone_block", &[]), None);
            world.drain_updates(&mut torches);
            world.advance(1, &mut torches);
            if extends {
                assert_eq!(
                    world.state_at(piston),
                    piston_on,
                    "{name}: piston must extend"
                );
                // Vanilla `moveBlocks` writes `moving_piston` + a
                // `PistonMovingBlockEntity` at every pushed cell and the head
                // — the states land two game ticks later when the entity's
                // progress reaches 1.0.
                assert_eq!(
                    world.state_at(head),
                    moving_state,
                    "{name}: head cell must hold moving_piston mid-flight"
                );
                assert_eq!(
                    world.state_at(dst),
                    moving_state,
                    "{name}: destination must hold moving_piston mid-flight"
                );
                let head_be = world.moving_pistons.get(&head).copied().unwrap_or_else(|| {
                    panic!("{name}: head cell must carry the source block entity")
                });
                assert!(head_be.source && head_be.extending);
                assert_eq!(head_be.moved_state, head_state);
                let dst_be = world
                    .moving_pistons
                    .get(&dst)
                    .copied()
                    .unwrap_or_else(|| panic!("{name}: moved cell must carry a block entity"));
                assert!(!dst_be.source && dst_be.extending);
                assert_eq!(dst_be.moved_state, payload);
                assert_eq!(
                    world.piston_events.as_slice(),
                    &[(piston, 0, RsDir::East as u8)],
                    "{name}: the consumed block event must reach the wire hook"
                );
                // `dsy` lands a cell created at t when the tick sees
                // progress already at 1.0 — three ticks after creation.
                world.advance(4, &mut torches);
                assert_eq!(
                    world.state_at(head),
                    head_state,
                    "{name}: head lands as piston_head"
                );
                assert_eq!(
                    world.state_at(dst),
                    payload,
                    "{name}: payload lands one cell over"
                );
                assert!(
                    world.moving_pistons.is_empty(),
                    "{name}: flight entities are consumed on landing"
                );
                // Non-sticky retraction leaves the block where it landed:
                // the base turns into `moving_piston` for the flight and
                // the head cell is destroyed without drops.
                world.apply_redstone_change(power, air, None);
                world.drain_updates(&mut torches);
                world.advance(5, &mut torches);
                assert_eq!(
                    world.state_at(piston),
                    moving_state,
                    "{name}: retracting base is a moving_piston in flight"
                );
                assert_eq!(world.state_at(head), air, "{name}: head cell clears");
                assert_eq!(world.state_at(dst), payload, "{name}: block stays");
                assert_eq!(
                    world.piston_events.last(),
                    Some(&(piston, 1, RsDir::East as u8)),
                    "{name}: retraction fires block event 1"
                );
                world.advance(8, &mut torches);
                assert_eq!(
                    world.state_at(piston),
                    piston_off,
                    "{name}: the base's entity lands the retracted base"
                );
            } else {
                assert_eq!(
                    world.state_at(piston),
                    piston_off,
                    "{name}: piston must stay retracted"
                );
                assert_eq!(world.state_at(head), payload, "{name}: payload stays");
                assert_eq!(world.state_at(dst), air, "{name}: nothing may move");
            }
        }
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn memory_piston_respects_the_twelve_block_push_cap() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        for count in [12_i32, 13] {
            let mut world = MemoryWorld::new(reg);
            let mut torches = BTreeMap::new();
            let piston = RsPos(0, 0, 0);
            let power = piston.relative(RsDir::South);
            let stone = registered(reg, "stone", &[]);
            world.states.insert(
                piston,
                registered(
                    reg,
                    "piston",
                    &[("facing", "east"), ("extended", "false")],
                ),
            );
            for x in 1..=count {
                world.states.insert(RsPos(x, 0, 0), stone);
            }
            world.apply_redstone_change(power, registered(reg, "redstone_block", &[]), None);
            world.drain_updates(&mut torches);
            world.advance(1, &mut torches);
            let extended = reg
                .get_prop(world.state_at(piston), "extended")
                .as_deref()
                == Some("true");
            assert_eq!(extended, count == 12, "{count} blocks: vanilla cap is 12");
            if count == 12 {
                // The twelve pushed cells are `moving_piston` flights until
                // their entities land — cell 13 only reads `stone` after.
                world.advance(4, &mut torches);
                assert_eq!(world.state_at(RsPos(13, 0, 0)), stone);
            } else {
                assert_eq!(world.state_at(RsPos(1, 0, 0)), stone);
                assert_eq!(world.state_at(RsPos(13, 0, 0)), stone);
            }
        }
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn memory_sticky_piston_pulls_back_and_slime_ignores_honey() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        // Sticky pull: power, let the flight finish (`dsy` lands on the third
        // tick after creation), unpower — the pushed stone comes back onto
        // the head cell.
        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        let piston = RsPos(0, 0, 0);
        let head = piston.relative(RsDir::East);
        let dst = head.relative(RsDir::East);
        let power = piston.relative(RsDir::South);
        let stone = registered(reg, "stone", &[]);
        let air = registered(reg, "air", &[]);
        world.states.insert(
            piston,
            registered(
                reg,
                "sticky_piston",
                &[("facing", "east"), ("extended", "false")],
            ),
        );
        world.states.insert(head, stone);
        world.apply_redstone_change(power, registered(reg, "redstone_block", &[]), None);
        world.drain_updates(&mut torches);
        world.advance(3, &mut torches);
        assert_eq!(world.state_at(dst), stone, "push must land the stone");
        world.apply_redstone_change(power, air, None);
        world.drain_updates(&mut torches);
        world.advance(6, &mut torches);
        assert_eq!(world.state_at(head), stone, "sticky piston must pull back");
        assert_eq!(world.state_at(dst), air);

        // Slime does not stick to honey: a honey block beside the moving
        // slime stays put while the slime itself travels.
        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        let piston = RsPos(0, 0, 0);
        let head = piston.relative(RsDir::East);
        let dst = head.relative(RsDir::East);
        let beside_dst = dst.relative(RsDir::North);
        let power = piston.relative(RsDir::South);
        let slime = registered(reg, "slime_block", &[]);
        let honey = registered(reg, "honey_block", &[]);
        world.states.insert(
            piston,
            registered(
                reg,
                "sticky_piston",
                &[("facing", "east"), ("extended", "false")],
            ),
        );
        world.states.insert(head, slime);
        world.states.insert(beside_dst, honey);
        world.apply_redstone_change(power, registered(reg, "redstone_block", &[]), None);
        world.drain_updates(&mut torches);
        world.advance(3, &mut torches);
        assert_eq!(world.state_at(dst), slime, "slime must move");
        assert_eq!(
            world.state_at(beside_dst),
            honey,
            "slime must not drag honey"
        );
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn memory_piston_power_ignores_facing_cell_and_reads_quasi_connectivity() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        // A power source directly in front of the piston does not power it —
        // vanilla excludes the facing cell from `getNeighborSignal`.
        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        let piston = RsPos(0, 0, 0);
        let head = piston.relative(RsDir::East);
        world.states.insert(
            piston,
            registered(
                reg,
                "piston",
                &[("facing", "east"), ("extended", "false")],
            ),
        );
        world.apply_redstone_change(head, registered(reg, "redstone_block", &[]), None);
        world.drain_updates(&mut torches);
        world.advance(1, &mut torches);
        assert_eq!(
            reg.get_prop(world.state_at(piston), "extended").as_deref(),
            Some("false"),
            "power from the facing cell must not extend the piston"
        );

        // Quasi-connectivity: a source diagonally above (`piston.above().west`)
        // powers the piston via QC without touching it directly; like vanilla
        // BUD pistons, it extends once a neighbor update reaches the piston.
        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        let piston = RsPos(0, 0, 0);
        let head = piston.relative(RsDir::East);
        let qc = piston.above().relative(RsDir::West);
        world.states.insert(
            piston,
            registered(
                reg,
                "piston",
                &[("facing", "east"), ("extended", "false")],
            ),
        );
        world.states.insert(head, registered(reg, "stone", &[]));
        world.apply_redstone_change(qc, registered(reg, "redstone_block", &[]), None);
        world.drain_updates(&mut torches);
        // Deliver a non-powering block update adjacent to the piston so it
        // polls `is_piston_powered` and picks up the quasi-connected signal.
        world.apply_redstone_change(
            piston.relative(RsDir::South),
            registered(reg, "stone", &[]),
            None,
        );
        world.drain_updates(&mut torches);
        world.advance(1, &mut torches);
        assert_eq!(
            reg.get_prop(world.state_at(piston), "extended").as_deref(),
            Some("true"),
            "quasi-connected power must extend the piston"
        );
        // The pushed stone is a `moving_piston` flight until its entity
        // lands on the third tick after creation.
        world.advance(4, &mut torches);
        assert_eq!(world.state_at(head.relative(RsDir::East)), registered(reg, "stone", &[]));

        // The same pass reads the phantom cell's UP neighbour, two cells above
        // the piston: vanilla walks `pos.above().relative(dir)` for every
        // direction except DOWN.
        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        let piston = RsPos(0, 0, 0);
        let head = piston.relative(RsDir::East);
        let two_above = piston.above().above();
        world.states.insert(
            piston,
            registered(reg, "piston", &[("facing", "east"), ("extended", "false")]),
        );
        world.states.insert(head, registered(reg, "stone", &[]));
        world.apply_redstone_change(two_above, registered(reg, "redstone_block", &[]), None);
        world.drain_updates(&mut torches);
        world.apply_redstone_change(
            piston.relative(RsDir::South),
            registered(reg, "stone", &[]),
            None,
        );
        world.drain_updates(&mut torches);
        world.advance(1, &mut torches);
        assert_eq!(
            reg.get_prop(world.state_at(piston), "extended").as_deref(),
            Some("true"),
            "a source two cells above must reach the piston through quasi-connectivity"
        );
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn memory_sticky_piston_one_tick_pulse_drops_the_block() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        let piston = RsPos(0, 0, 0);
        let head = piston.relative(RsDir::East);
        let dst = head.relative(RsDir::East);
        let power = piston.relative(RsDir::South);
        let stone = registered(reg, "stone", &[]);
        let air = registered(reg, "air", &[]);
        world.states.insert(
            piston,
            registered(
                reg,
                "sticky_piston",
                &[("facing", "east"), ("extended", "false")],
            ),
        );
        world.states.insert(head, stone);
        // Pushed cells get `moving_piston` with `FACING` only (`TYPE` stays
        // `normal`); the head cell and the retracting base carry the sticky
        // type — `moveBlocks`/`triggerEvent` set `TYPE` from the piston only
        // on those two writes.
        let pushed_state =
            moving_piston_state(reg, RsDir::East, false).expect("moving_piston state");
        let moving_state =
            moving_piston_state(reg, RsDir::East, true).expect("moving_piston state");
        world.apply_redstone_change(power, registered(reg, "redstone_block", &[]), None);
        world.drain_updates(&mut torches);
        world.advance(1, &mut torches);
        assert_eq!(
            world.state_at(dst),
            pushed_state,
            "extension leaves moving_piston + entity at the destination"
        );
        // Unpower one game tick into the flight: the moving_piston entity is
        // still fresh, so the retraction drops the block instead of pulling.
        world.apply_redstone_change(power, air, None);
        world.drain_updates(&mut torches);
        world.advance(2, &mut torches);
        assert_eq!(
            world.state_at(piston),
            moving_state,
            "the retracting base is itself a moving_piston for two ticks"
        );
        assert_eq!(
            world.state_at(dst),
            stone,
            "a 1-tick pulse lands the pushed block at its destination"
        );
        assert_eq!(world.state_at(head), air);
        assert_eq!(
            world.piston_events.last(),
            Some(&(piston, 2, RsDir::East as u8)),
            "a mid-flight retraction fires block event 2"
        );
        // The base's own flight entity lands the retracted base three ticks
        // on (`dsy` finalizes when progress is already >= 1.0 at tick start).
        world.advance(5, &mut torches);
        assert_eq!(
            reg.get_prop(world.state_at(piston), "extended").as_deref(),
            Some("false"),
            "the base block entity lands the retracted base"
        );
        assert!(world.moving_pistons.is_empty(), "landing consumes the entity");
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn memory_sticky_piston_pull_writes_moving_piston_flight() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        let piston = RsPos(0, 0, 0);
        let head = piston.relative(RsDir::East);
        let dst = head.relative(RsDir::East);
        let power = piston.relative(RsDir::South);
        let stone = registered(reg, "stone", &[]);
        let head_state = registered(
            reg,
            "piston_head",
            &[("facing", "east"), ("short", "false"), ("type", "sticky")],
        );
        // `moveBlocks` writes pushed cells' `moving_piston` with `FACING`
        // only — `TYPE` stays `normal` even for a sticky piston (only the
        // head cell and the retracting base carry the sticky type).
        let moving_state =
            moving_piston_state(reg, RsDir::East, false).expect("moving_piston state");
        world.states.insert(
            piston,
            registered(
                reg,
                "sticky_piston",
                &[("facing", "east"), ("extended", "false")],
            ),
        );
        world.states.insert(head, stone);
        world.apply_redstone_change(power, registered(reg, "redstone_block", &[]), None);
        world.drain_updates(&mut torches);
        world.advance(1, &mut torches);
        // Let the extension land fully: dst is stone, head is the head block
        // (`dsy` lands a cell three ticks after its entity was created).
        world.advance(4, &mut torches);
        assert_eq!(world.state_at(dst), stone);
        assert_eq!(world.state_at(head), head_state);
        // A full-length pull: moveBlocks(false) puts `moving_piston` + a
        // non-source entity carrying the stone at the head cell.
        world.apply_redstone_change(power, registered(reg, "air", &[]), None);
        world.drain_updates(&mut torches);
        world.advance(5, &mut torches);
        assert_eq!(world.state_at(head), moving_state);
        let be = world
            .moving_pistons
            .get(&head)
            .copied()
            .expect("the pulled block flies as a moving_piston entity");
        assert!(!be.extending && !be.source);
        assert_eq!(be.moved_state, stone);
        let base_be = world
            .moving_pistons
            .get(&piston)
            .copied()
            .expect("the retracting base flies as a source entity");
        assert!(!base_be.extending && base_be.source);
        assert_eq!(world.state_at(dst), registered(reg, "air", &[]));
        // Created at t=5, the pull lands at t=8 (`dsy` lands on the tick
        // after progress reaches 1.0).
        world.advance(8, &mut torches);
        assert_eq!(world.state_at(head), stone, "the pull lands at the head cell");
        assert_eq!(
            reg.get_prop(world.state_at(piston), "extended").as_deref(),
            Some("false"),
            "the base's own entity lands the retracted base"
        );
        assert!(world.moving_pistons.is_empty());
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn memory_piston_destroy_cells_route_through_drop_hook() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        let piston = RsPos(0, 0, 0);
        let torch = piston.relative(RsDir::East);
        let power = piston.relative(RsDir::South);
        world.states.insert(
            piston,
            registered(reg, "piston", &[("facing", "east"), ("extended", "false")]),
        );
        // A wall torch has no floor support past a push: PushReaction DESTROY.
        let torch_state =
            registered(reg, "redstone_wall_torch", &[("facing", "east"), ("lit", "true")]);
        world.states.insert(torch, torch_state);
        world.apply_redstone_change(power, registered(reg, "redstone_block", &[]), None);
        world.drain_updates(&mut torches);
        world.advance(1, &mut torches);
        // `moveBlocks` clears the DESTROY cell then writes the head flight
        // over it unconditionally — the cell reads `moving_piston`, not air,
        // until the head entity lands as `piston_head`.
        assert_eq!(
            world.state_at(torch),
            moving_piston_state(reg, RsDir::East, false).expect("moving_piston state"),
            "the head flight entity occupies the destroyed cell"
        );
        assert_eq!(
            world.piston_destroyed.as_slice(),
            &[(torch, torch_state)],
            "the DESTROY arm must surface the destroyed state to the drop pipeline"
        );
        world.advance(4, &mut torches);
        assert_eq!(
            world.state_at(torch),
            registered(
                reg,
                "piston_head",
                &[("facing", "east"), ("short", "false"), ("type", "normal")]
            ),
            "the head entity lands as piston_head"
        );
    }
}

#[cfg(test)]
mod p4b_parity_tests {
    use super::*;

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
}

#[cfg(test)]
mod p6c_redstone_parity_tests {
    use super::*;

    #[test]
    fn p6c_parity_comparator_reads_analog_source_through_canonical_engine() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // A host-provided analog source flows through
        // `container_analog_signal` -> `rs_comparator_signal` -> `evaluate`,
        // so a jukebox-like read lands on the canonical comparator tick.
        let mut grid = RedstoneSimGrid::default();
        let comp = RsPos(0, 0, 0);
        let rear = comp.relative(RsDir::West);
        grid.analog_sources.insert(
            rear,
            RsAnalogSource::Jukebox {
                song_output: Some(rs_jukebox_song_output("music_disc_11").unwrap()),
            },
        );
        grid.set_block(
            comp,
            RsBlock::Comparator(ComparatorBlock {
                facing: RsDir::East,
                mode: RsComparatorMode::Compare,
                powered: false,
                output: 0,
            }),
        );
        grid.advance(3);
        let RsBlock::Comparator(c) = grid.redstone_block(comp) else {
            panic!("comparator gone");
        };
        assert_eq!(c.output, 11);
        assert!(c.powered);
    }

    #[test]
    fn p6c_parity_update_neighbour_for_output_signal_wakes_comparators() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // `Level.updateNeighbourForOutputSignal`: a comparator beside the
        // changed cell and one hidden behind a solid conductor both get their
        // tick scheduled; a comparator beyond the conductor's reach is never
        // notified, so its own drift tick only lands two ticks later — past
        // the `advance(2)` window — and it still reads 0 here. The analog
        // cell only flips *after* placement so the settle passes leave every
        // comparator at output 0.
        let mut grid = RedstoneSimGrid::default();
        let source = RsPos(0, 0, 0);
        let adjacent = RsPos(0, 0, 1);
        let solid = RsPos(1, 0, 0);
        let through_solid = RsPos(2, 0, 0);
        let deep_solid = RsPos(3, 0, 0);
        let far = RsPos(4, 0, 0);
        // `adjacent` faces south so its rear input is `source`; the x-axis
        // comparators face east, reading west into the solid/deep cells.
        for (pos, facing) in [
            (adjacent, RsDir::South),
            (through_solid, RsDir::East),
            (far, RsDir::East),
        ] {
            grid.set_block(
                pos,
                RsBlock::Comparator(ComparatorBlock {
                    facing,
                    mode: RsComparatorMode::Compare,
                    powered: false,
                    output: 0,
                }),
            );
        }
        grid.set_block(solid, RsBlock::Solid);
        grid.set_block(deep_solid, RsBlock::Solid);
        grid.analog_sources.insert(
            source,
            RsAnalogSource::CopperBulb { lit: true },
        );
        let comparator_at = |grid: &RedstoneSimGrid, pos: RsPos| match grid.redstone_block(pos) {
            RsBlock::Comparator(c) => c.output,
            other => panic!("expected comparator at {pos:?}, got {other:?}"),
        };
        assert_eq!(comparator_at(&grid, adjacent), 0);
        assert_eq!(comparator_at(&grid, through_solid), 0);
        grid.update_neighbour_for_output_signal(source);
        grid.advance(2);
        assert_eq!(comparator_at(&grid, adjacent), 15);
        assert_eq!(comparator_at(&grid, through_solid), 15);
        assert_eq!(
            comparator_at(&grid, far),
            0,
            "a comparator three cells out is beyond the conductor reach"
        );
    }

    #[test]
    fn p6c_parity_observer_pulses_when_sim_block_changes() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // `set_block` -> `rs_notify_block_update` ->
        // `rs_observer_neighbor_update` -> `rs_run_tick`: the observer rides
        // the normal entry path instead of a direct helper call.
        let mut grid = RedstoneSimGrid::default();
        let obs = RsPos(0, 0, 0);
        grid.set_block(
            obs,
            RsBlock::Observer {
                facing: RsDir::East,
                powered: false,
            },
        );
        grid.set_block(RsPos(1, 0, 0), RsBlock::RedstoneBlock);
        grid.advance(1);
        assert_eq!(
            grid.redstone_block(obs),
            RsBlock::Observer {
                facing: RsDir::East,
                powered: false
            },
            "the pulse arrives two game ticks after the change"
        );
        grid.advance(1);
        assert_eq!(
            grid.redstone_block(obs),
            RsBlock::Observer {
                facing: RsDir::East,
                powered: true
            }
        );
        grid.advance(2);
        assert_eq!(
            grid.redstone_block(obs),
            RsBlock::Observer {
                facing: RsDir::East,
                powered: false
            },
            "two-game-tick pulse, like vanilla"
        );
    }

    #[test]
    fn observer_neighbor_notifications_follow_vanilla_update_order() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut grid = RedstoneSimGrid::default();
        let changed = RsPos(0, 0, 0);
        for dir in RS_NEIGHBOR_UPDATE_ORDER {
            grid.set_block(
                changed.relative(dir),
                RsBlock::Observer {
                    facing: dir.opposite(),
                    powered: false,
                },
            );
        }

        // Discard notifications caused while setting up the six observers.
        grid.ticks.clear();
        grid.pending.clear();
        grid.next_sequence = 0;
        rs_notify_block_update(&mut grid, changed);

        let mut scheduled: Vec<_> = grid
            .ticks
            .clone()
            .into_sorted_vec()
            .into_iter()
            .map(|Reverse((_, _, sequence, pos))| (sequence, pos))
            .collect();
        scheduled.sort_by_key(|(sequence, _)| *sequence);
        assert_eq!(
            scheduled
                .into_iter()
                .map(|(_, pos)| pos)
                .collect::<Vec<_>>(),
            RS_NEIGHBOR_UPDATE_ORDER.map(|dir| changed.relative(dir))
        );
    }

    #[test]
    fn observer_notifies_downstream_before_scheduling_its_off_tick() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut grid = RedstoneSimGrid::default();
        let source = RsPos(0, 0, 0);
        let downstream = RsPos(1, 0, 0);
        grid.set_block(
            source,
            RsBlock::Observer {
                facing: RsDir::East,
                powered: false,
            },
        );
        grid.set_block(
            downstream,
            RsBlock::Observer {
                facing: RsDir::West,
                powered: false,
            },
        );

        grid.ticks.clear();
        grid.pending.clear();
        grid.next_sequence = 0;
        grid.schedule(source, 1, RsTickPriority::Normal);
        grid.advance(1);

        assert_eq!(
            grid.redstone_block(source),
            RsBlock::Observer {
                facing: RsDir::East,
                powered: true,
            }
        );
        assert_eq!(grid.pending.get(&downstream), Some(&1));
        assert_eq!(grid.pending.get(&source), Some(&2));
        let mut same_tick_order: Vec<_> = grid
            .ticks
            .clone()
            .into_sorted_vec()
            .into_iter()
            .filter(|Reverse((due, _, _, _))| *due == 3)
            .map(|Reverse((_, _, sequence, pos))| (sequence, pos))
            .collect();
        same_tick_order.sort_by_key(|(sequence, _)| *sequence);
        assert_eq!(same_tick_order, [(1, downstream), (2, source)]);
    }

    #[test]
    fn p6c_parity_target_hit_stores_power_and_ticks_off() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // `rs_target_projectile_hit` writes the radial signal and queues the
        // off tick; `rs_run_tick` clears it — 8 ticks non-arrow, 20 for arrows.
        let mut grid = RedstoneSimGrid::default();
        let target = RsPos(0, 0, 0);
        grid.set_block(target, RsBlock::Target { power: 0 });
        rs_target_projectile_hit(&mut grid, target, [0.5, 0.0, 0.5], RsAxis::Y, false);
        assert_eq!(grid.redstone_block(target), RsBlock::Target { power: 15 });
        grid.advance(8);
        assert_eq!(grid.redstone_block(target), RsBlock::Target { power: 0 });

        rs_target_projectile_hit(&mut grid, target, [0.5, 0.5, 0.0], RsAxis::Z, true);
        assert_eq!(grid.redstone_block(target), RsBlock::Target { power: 15 });
        grid.advance(8);
        assert_eq!(
            grid.redstone_block(target),
            RsBlock::Target { power: 15 },
            "arrows hold the 20-game-tick pulse"
        );
        grid.advance(12);
        assert_eq!(grid.redstone_block(target), RsBlock::Target { power: 0 });
    }

    #[test]
    fn p6c_parity_piston_extends_pushes_and_retracts_through_engine() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // `set_block` powers the piston -> `rs_update_device` queues the
        // block event -> `rs_run_tick` -> `rs_piston_apply` ->
        // `rs_piston_resolve` -> `apply_piston_plan`. The piston flag only
        // flips when the cells actually moved.
        let mut grid = RedstoneSimGrid::default();
        let piston = RsPos(0, 0, 0);
        grid.set_block(
            piston,
            RsBlock::Piston {
                sticky: false,
                facing: RsDir::East,
                extended: false,
            },
        );
        grid.set_block(RsPos(1, 0, 0), RsBlock::Solid);
        grid.set_block(RsPos(0, 0, 1), RsBlock::RedstoneBlock);
        grid.advance(0);
        assert_eq!(
            grid.redstone_block(piston),
            RsBlock::Piston {
                sticky: false,
                facing: RsDir::East,
                extended: true
            }
        );
        assert_eq!(grid.redstone_block(RsPos(1, 0, 0)), RsBlock::Air);
        assert_eq!(grid.redstone_block(RsPos(2, 0, 0)), RsBlock::Solid);

        // Unpower: a non-sticky piston retracts the head but leaves the
        // pushed block where it landed.
        grid.set_block(RsPos(0, 0, 1), RsBlock::Air);
        grid.advance(0);
        assert_eq!(
            grid.redstone_block(piston),
            RsBlock::Piston {
                sticky: false,
                facing: RsDir::East,
                extended: false
            }
        );
        assert_eq!(grid.redstone_block(RsPos(2, 0, 0)), RsBlock::Solid);
    }

    #[test]
    fn p6c_parity_sticky_piston_pulls_pushed_block_back() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut grid = RedstoneSimGrid::default();
        let piston = RsPos(0, 0, 0);
        grid.set_block(
            piston,
            RsBlock::Piston {
                sticky: true,
                facing: RsDir::East,
                extended: false,
            },
        );
        grid.set_block(RsPos(1, 0, 0), RsBlock::Solid);
        grid.set_block(RsPos(0, 0, 1), RsBlock::RedstoneBlock);
        grid.advance(0);
        assert_eq!(grid.redstone_block(RsPos(2, 0, 0)), RsBlock::Solid);
        // The pushed block is a `moving_piston` flight until `dsy` lands it
        // on the third tick after creation — a retraction while it is still
        // in flight would fire event 2 (drop) instead of pulling, so the
        // pull path needs the extension to fully land first.
        grid.advance(3);
        grid.set_block(RsPos(0, 0, 1), RsBlock::Air);
        grid.advance(0);
        // The retract resolver pulls the block from face+2 back onto the head
        // cell — the engine's `to_move` plan, applied by the sim hook.
        assert_eq!(grid.redstone_block(RsPos(1, 0, 0)), RsBlock::Solid);
        assert_eq!(grid.redstone_block(RsPos(2, 0, 0)), RsBlock::Air);
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn p6c_parity_sensors_route_through_canonical_engine() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // Daylight detector: `rs_update_device` -> `rs_daylight_eval` ->
        // `rs_daylight_detector_signal`, rescheduling its own 1-tick refresh.
        let mut grid = RedstoneSimGrid::default();
        let day = RsPos(0, 0, 0);
        grid.daylight_envs.insert(day, (15, 6_000, false, false));
        grid.set_block(
            day,
            RsBlock::DaylightDetector {
                inverted: false,
                power: 0,
            },
        );
        grid.advance(1);
        let RsBlock::DaylightDetector { power, .. } = grid.redstone_block(day) else {
            panic!("daylight detector gone");
        };
        assert_eq!(power, 15, "noon with full sky reads 15 through the engine");

        // Sculk sensor: `sculk_vibration` -> `rs_sculk_sensor_evaluate` ->
        // phase Active, then `rs_run_tick` walks Active -> Cooldown ->
        // Inactive on the canonical delays.
        let sculk = RsPos(4, 0, 0);
        grid.vibrations.insert(
            sculk,
            RsSculkVibration {
                event: "block_place".into(),
                distance: 2.0,
                wool_occluded: false,
                emitter_no_physics: false,
            },
        );
        grid.set_block(
            sculk,
            RsBlock::SculkSensor {
                calibrated: false,
                facing: RsDir::North,
                phase: RsSculkPhase::Inactive,
                power: 0,
                waterlogged: false,
            },
        );
        grid.advance(0);
        match grid.redstone_block(sculk) {
            RsBlock::SculkSensor {
                phase: RsSculkPhase::Active,
                power,
                ..
            } => assert!(power > 0),
            other => panic!("sculk sensor should activate, got {other:?}"),
        }
        grid.vibrations.remove(&sculk);
        grid.advance(30);
        match grid.redstone_block(sculk) {
            RsBlock::SculkSensor {
                phase: RsSculkPhase::Cooldown,
                ..
            } => {}
            other => panic!("sculk sensor should cool down, got {other:?}"),
        }
        grid.advance(10);
        match grid.redstone_block(sculk) {
            RsBlock::SculkSensor {
                phase: RsSculkPhase::Inactive,
                ..
            } => {}
            other => panic!("sculk sensor should settle inactive, got {other:?}"),
        }

        // Tripwire hook: `tripwire_line` -> `rs_tripwire_hook_update` writes
        // the cells and the hook flags.
        let hook = RsPos(8, 0, 0);
        grid.tripwire_lines.insert(
            hook,
            RsTripwireResult {
                attached: true,
                powered: true,
                wire_count: 2,
                wires: vec![
                    RsTripwireWireResult {
                        attached: true,
                        powered: true,
                    },
                    RsTripwireWireResult {
                        attached: true,
                        powered: true,
                    },
                ],
            },
        );
        grid.set_block(
            hook,
            RsBlock::TripwireHook {
                facing: RsDir::East,
                attached: false,
                powered: false,
            },
        );
        grid.advance(0);
        assert_eq!(
            grid.redstone_block(hook),
            RsBlock::TripwireHook {
                facing: RsDir::East,
                attached: true,
                powered: true
            }
        );
        assert_eq!(
            grid.tripwire_cells.get(&RsPos(9, 0, 0)),
            Some(&RsTripwireWireResult {
                attached: true,
                powered: true
            })
        );
        assert_eq!(
            grid.tripwire_cells.get(&RsPos(10, 0, 0)),
            Some(&RsTripwireWireResult {
                attached: true,
                powered: true
            })
        );
    }

    #[test]
    fn bedrock_dust_connects_to_observer_on_every_side() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // Vanilla Java 1.21.1 `RedStoneWireBlock.shouldConnectTo`: an observer
        // connects dust only when `dir == observer.facing` (dust behind the
        // observer's output face), never on its watched front or side faces.
        let mut grid = RedstoneSimGrid::default();
        grid.set_block(
            RsPos(0, 0, 0),
            RsBlock::Observer {
                facing: RsDir::East,
                powered: false,
            },
        );
        for (pos, dir, expected) in [
            (RsPos(1, 0, 0), RsDir::West, RsWireConnection::None),
            (RsPos(-1, 0, 0), RsDir::East, RsWireConnection::Side),
            (RsPos(0, 0, 1), RsDir::North, RsWireConnection::None),
            (RsPos(0, 0, -1), RsDir::South, RsWireConnection::None),
        ] {
            assert_eq!(
                rs_wire_connection(&grid, pos, dir),
                expected,
                "dust at {pos:?} observer connection mismatch"
            );
        }
        // The observer still emits only out its back (opposite `facing`).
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

    #[test]
    fn bedrock_sticky_piston_one_tick_pulse_drops_block() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // The classic sticky-piston pulse: power for a single game tick and
        // the pushed block is left at its destination — the mid-flight
        // `moving_piston` check fires event 2 (drop), not a pull.
        let mut grid = RedstoneSimGrid::default();
        let piston = RsPos(0, 0, 0);
        grid.set_block(
            piston,
            RsBlock::Piston {
                sticky: true,
                facing: RsDir::East,
                extended: false,
            },
        );
        grid.set_block(RsPos(1, 0, 0), RsBlock::Solid);
        grid.set_block(RsPos(0, 0, 1), RsBlock::RedstoneBlock);
        grid.advance(0);
        assert_eq!(
            grid.redstone_block(piston),
            RsBlock::Piston {
                sticky: true,
                facing: RsDir::East,
                extended: true
            }
        );
        assert_eq!(grid.redstone_block(RsPos(2, 0, 0)), RsBlock::Solid);

        // One game tick later the extension is still in flight (progress
        // 0.5 / ticked this tick): unpowering now must drop, not pull.
        grid.advance(1);
        grid.set_block(RsPos(0, 0, 1), RsBlock::Air);
        grid.advance(0);
        assert_eq!(
            grid.redstone_block(piston),
            RsBlock::Piston {
                sticky: true,
                facing: RsDir::East,
                extended: false
            }
        );
        assert_eq!(
            grid.redstone_block(RsPos(2, 0, 0)),
            RsBlock::Solid,
            "the 1-tick pulse leaves the pushed block at its destination"
        );
        assert_eq!(grid.redstone_block(RsPos(1, 0, 0)), RsBlock::Air);
        // And the drop consumed the mid-flight marker: nothing lingers.
        assert!(grid.moving_pistons.is_empty());
    }

    #[test]
    fn bedrock_sticky_piston_zero_tick_pulse_also_drops() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // Powered and unpowered within the same game tick — the strongest
        // form of the same bedrock rule (progress < 0.5).
        let mut grid = RedstoneSimGrid::default();
        let piston = RsPos(0, 0, 0);
        grid.set_block(
            piston,
            RsBlock::Piston {
                sticky: true,
                facing: RsDir::East,
                extended: false,
            },
        );
        grid.set_block(RsPos(1, 0, 0), RsBlock::Solid);
        grid.set_block(RsPos(0, 0, 1), RsBlock::RedstoneBlock);
        grid.advance(0);
        grid.set_block(RsPos(0, 0, 1), RsBlock::Air);
        grid.advance(0);
        assert_eq!(grid.redstone_block(RsPos(2, 0, 0)), RsBlock::Solid);
        assert_eq!(grid.redstone_block(RsPos(1, 0, 0)), RsBlock::Air);
        assert!(grid.moving_pistons.is_empty());
    }

    #[test]
    fn bedrock_piston_thirteen_block_line_refuses_to_extend() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // `PistonBaseBlock#MAX_PUSH` end-to-end: a powered piston facing a
        // 13-block line stays retracted — the resolver fails and `extended`
        // never flips. At exactly 12 it extends and moves the whole line.
        let mut grid = RedstoneSimGrid::default();
        let piston = RsPos(0, 0, 0);
        grid.set_block(
            piston,
            RsBlock::Piston {
                sticky: false,
                facing: RsDir::East,
                extended: false,
            },
        );
        for x in 1..=13 {
            grid.set_block(RsPos(x, 0, 0), RsBlock::Solid);
        }
        grid.set_block(RsPos(0, 0, 1), RsBlock::RedstoneBlock);
        grid.advance(0);
        assert_eq!(
            grid.redstone_block(piston),
            RsBlock::Piston {
                sticky: false,
                facing: RsDir::East,
                extended: false
            },
            "13 blocks must refuse the block event"
        );
        // Nothing moved either.
        for x in 1..=13 {
            assert_eq!(grid.redstone_block(RsPos(x, 0, 0)), RsBlock::Solid);
        }

        grid.set_block(RsPos(13, 0, 0), RsBlock::Air);
        grid.advance(0);
        assert_eq!(
            grid.redstone_block(piston),
            RsBlock::Piston {
                sticky: false,
                facing: RsDir::East,
                extended: true
            },
            "12 blocks is exactly the vanilla push cap"
        );
        assert_eq!(grid.redstone_block(RsPos(13, 0, 0)), RsBlock::Solid);
    }

    #[test]
    fn trapped_chest_emits_weak_all_sides_and_strong_below_signal() {
        let closed = RsBlock::TrappedChest { power: 0 };
        assert!(closed.is_signal_source());
        for dir in RsDir::ALL {
            assert_eq!(closed.weak_signal(dir), 0);
            assert_eq!(closed.direct_signal(dir), 0);
        }

        let open_one = RsBlock::TrappedChest { power: 1 };
        for dir in RsDir::ALL {
            assert_eq!(open_one.weak_signal(dir), 1);
            assert_eq!(
                open_one.direct_signal(dir),
                if dir == RsDir::Down { 1 } else { 0 }
            );
        }

        let clamped = RsBlock::TrappedChest { power: 22 };
        assert_eq!(clamped.weak_signal(RsDir::East), 15);
        assert_eq!(clamped.direct_signal(RsDir::Down), 15);
        assert_eq!(clamped.direct_signal(RsDir::East), 0);
    }
}
