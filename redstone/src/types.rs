// SPDX-License-Identifier: LGPL-3.0-or-later
//! Core redstone value types: directions, positions, block models and the
//! `RedstoneWorld` read trait.

use crate::analog::{
    rs_comparator_signal, rs_diode_rear_input, rs_push_block_of, rs_side_input, rs_wire_connection,
    RsAnalogSource, RsMovingPiston, RsPushBlock, RsSculkPhase, RsTripwireResult,
};
use megu_worldgen::note_block::NoteBlockInstrument;


/// One owner for simulation cadence. Every per-tick increment, wire
/// conversion and wall-clock boundary composes from these values, so a coherent
/// cadence change is one edit instead of scattered multipliers.
/// The world clock must still advance 20 game ticks per real second, so the
/// per-tick advance is derived, not written as a literal 5.
pub const TICK_MS: u64 = 50;
pub const TICKS_PER_SECOND: u32 = 1000 / TICK_MS as u32;
pub const GAME_TICKS_PER_TICK: u32 = 20 / TICKS_PER_SECOND;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum RsDir {
    Down,
    Up,
    North,
    South,
    West,
    East,
}

#[derive(Clone, Copy, Debug)]
pub struct RsDirDescriptor {
    pub offset: (i32, i32, i32),
    pub opposite: RsDir,
    pub horizontal_cw: RsDir,
    pub horizontal_ccw: RsDir,
    pub axis: RsAxis,
}

impl RsDirDescriptor {
    pub const fn new(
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

pub const RS_DIR_DESCRIPTORS: [RsDirDescriptor; 6] = [
    RsDirDescriptor::new((0, -1, 0), RsDir::Up, RsDir::Down, RsDir::Down, RsAxis::Y),
    RsDirDescriptor::new((0, 1, 0), RsDir::Down, RsDir::Up, RsDir::Up, RsAxis::Y),
    RsDirDescriptor::new((0, 0, -1), RsDir::South, RsDir::East, RsDir::West, RsAxis::Z),
    RsDirDescriptor::new((0, 0, 1), RsDir::North, RsDir::West, RsDir::East, RsAxis::Z),
    RsDirDescriptor::new((-1, 0, 0), RsDir::East, RsDir::North, RsDir::South, RsAxis::X),
    RsDirDescriptor::new((1, 0, 0), RsDir::West, RsDir::South, RsDir::North, RsAxis::X),
];

impl RsDir {
    pub const ALL: [Self; 6] = [
        Self::Down,
        Self::Up,
        Self::North,
        Self::South,
        Self::West,
        Self::East,
    ];
    pub const HORIZONTAL: [Self; 4] = [Self::North, Self::South, Self::West, Self::East];

    pub fn descriptor(self) -> &'static RsDirDescriptor {
        &RS_DIR_DESCRIPTORS[self as usize]
    }

    pub fn offset(self) -> (i32, i32, i32) {
        self.descriptor().offset
    }

    pub fn opposite(self) -> Self {
        self.descriptor().opposite
    }

    pub fn left(self) -> Self {
        self.descriptor().horizontal_ccw
    }

    pub fn right(self) -> Self {
        self.descriptor().horizontal_cw
    }

    pub fn horizontal_index(self) -> Option<usize> {
        Self::HORIZONTAL.iter().position(|&dir| dir == self)
    }

    pub fn axis(self) -> RsAxis {
        self.descriptor().axis
    }

    pub fn from_property(value: &str) -> Option<Self> {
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

    pub fn property(self) -> &'static str {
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
pub const RS_NEIGHBOR_UPDATE_ORDER: [RsDir; 6] = [
    RsDir::West,
    RsDir::East,
    RsDir::Down,
    RsDir::Up,
    RsDir::North,
    RsDir::South,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RsPos(pub i32, pub i32, pub i32);

impl RsPos {
    pub fn relative(self, dir: RsDir) -> Self {
        let (dx, dy, dz) = dir.offset();
        Self(self.0 + dx, self.1 + dy, self.2 + dz)
    }

    pub fn steps(self, dir: RsDir, count: i32) -> Self {
        let (dx, dy, dz) = dir.offset();
        Self(
            self.0 + dx * count,
            self.1 + dy * count,
            self.2 + dz * count,
        )
    }

    pub fn above(self) -> Self {
        self.relative(RsDir::Up)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RsAxis {
    X,
    Y,
    Z,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RsWireConnection {
    None,
    Side,
    Up,
}

impl RsWireConnection {
    pub fn from_property(value: &str) -> Option<Self> {
        Some(match value {
            "none" => Self::None,
            "side" => Self::Side,
            "up" => Self::Up,
            _ => return None,
        })
    }

    pub fn property(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Side => "side",
            Self::Up => "up",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RedStoneWireBlock {
    pub power: u8,
    // Indexed by RsDir::HORIZONTAL. An isolated wire can retain its dot or cross shape.
    pub connections: [RsWireConnection; 4],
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
    pub fn signal(self, toward: RsDir) -> u8 {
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

    pub fn with_connections(self, world: &impl RedstoneWorld, pos: RsPos) -> Self {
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
pub struct RedstoneTorchBlock {
    pub lit: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RedstoneWallTorchBlock {
    // Points away from the attachment face.
    pub facing: RsDir,
    pub lit: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RepeaterBlock {
    // Diode facings here point from the rear input toward the front output.
    pub facing: RsDir,
    pub delay: u8,
    pub powered: bool,
    pub locked: bool,
}

impl RepeaterBlock {
    pub fn delay_ticks(self) -> u64 {
        2 * u64::from(self.delay.clamp(1, 4))
    }

    pub fn is_locked(self, world: &impl RedstoneWorld, pos: RsPos) -> bool {
        rs_side_input(world, pos, self.facing, true) != 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RsComparatorMode {
    Compare,
    Subtract,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ComparatorBlock {
    pub facing: RsDir,
    pub mode: RsComparatorMode,
    pub powered: bool,
    // The analog output is runtime data, separate from the `powered` block-state property.
    pub output: u8,
}

impl ComparatorBlock {
    pub const DELAY_TICKS: u64 = 2;

    pub fn evaluate(self, world: &impl RedstoneWorld, pos: RsPos) -> (u8, bool) {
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
pub enum RsMountFace {
    Floor,
    Wall,
    Ceiling,
}

impl RsMountFace {
    pub fn attachment(self, facing: RsDir) -> RsDir {
        match self {
            Self::Floor => RsDir::Down,
            Self::Wall => facing.opposite(),
            Self::Ceiling => RsDir::Up,
        }
    }

    pub fn from_property(value: &str) -> Option<Self> {
        Some(match value {
            "floor" => Self::Floor,
            "wall" => Self::Wall,
            "ceiling" => Self::Ceiling,
            _ => return None,
        })
    }

    pub fn property(self) -> &'static str {
        match self {
            Self::Floor => "floor",
            Self::Wall => "wall",
            Self::Ceiling => "ceiling",
        }
    }
}

/// `DoorBlock.HALF` (`DoubleBlockHalf`) — `lower`/`upper`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RsDoorHalf {
    Lower,
    Upper,
}

impl RsDoorHalf {
    pub fn from_property(value: &str) -> Option<Self> {
        Some(match value {
            "lower" => Self::Lower,
            "upper" => Self::Upper,
            _ => return None,
        })
    }

    pub fn property(self) -> &'static str {
        match self {
            Self::Lower => "lower",
            Self::Upper => "upper",
        }
    }
}

/// `DoorBlock.HINGE` — `left`/`right`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RsDoorHinge {
    Left,
    Right,
}

impl RsDoorHinge {
    pub fn from_property(value: &str) -> Option<Self> {
        Some(match value {
            "left" => Self::Left,
            "right" => Self::Right,
            _ => return None,
        })
    }

    pub fn property(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

/// `TrapDoorBlock.HALF` — `top`/`bottom`; a different value set from the
/// door's `lower`/`upper`, so a separate enum.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RsTrapdoorHalf {
    Top,
    Bottom,
}

impl RsTrapdoorHalf {
    pub fn from_property(value: &str) -> Option<Self> {
        Some(match value {
            "top" => Self::Top,
            "bottom" => Self::Bottom,
            _ => return None,
        })
    }

    pub fn property(self) -> &'static str {
        match self {
            Self::Top => "top",
            Self::Bottom => "bottom",
        }
    }
}

/// `BellBlock.ATTACHMENT` — `floor`/`ceiling`/`single_wall`/`double_wall`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RsBellAttachment {
    Floor,
    Ceiling,
    SingleWall,
    DoubleWall,
}

impl RsBellAttachment {
    pub fn from_property(value: &str) -> Option<Self> {
        Some(match value {
            "floor" => Self::Floor,
            "ceiling" => Self::Ceiling,
            "single_wall" => Self::SingleWall,
            "double_wall" => Self::DoubleWall,
            _ => return None,
        })
    }

    pub fn property(self) -> &'static str {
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
pub enum RsRailShape {
    NorthSouth,
    EastWest,
    AscendingEast,
    AscendingWest,
    AscendingNorth,
    AscendingSouth,
}

impl RsRailShape {
    pub fn from_property(value: &str) -> Option<Self> {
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

    pub fn property(self) -> &'static str {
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
pub enum RsBlock {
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
    pub fn diode_facing(self) -> Option<RsDir> {
        match self {
            Self::Repeater(repeater) => Some(repeater.facing),
            Self::Comparator(comparator) => Some(comparator.facing),
            _ => None,
        }
    }

    pub fn torch_attachment(self) -> Option<(RsDir, bool)> {
        match self {
            Self::Torch(torch) => Some((RsDir::Down, torch.lit)),
            Self::WallTorch(torch) => Some((torch.facing.opposite(), torch.lit)),
            _ => None,
        }
    }

    pub fn with_torch_lit(self, lit: bool) -> Self {
        match self {
            Self::Torch(_) => Self::Torch(RedstoneTorchBlock { lit }),
            Self::WallTorch(torch) => Self::WallTorch(RedstoneWallTorchBlock { lit, ..torch }),
            _ => self,
        }
    }

    pub fn with_triggered(self, triggered: bool) -> Self {
        match self {
            Self::Dispenser { facing, .. } => Self::Dispenser { triggered, facing },
            Self::Dropper { facing, .. } => Self::Dropper { triggered, facing },
            _ => self,
        }
    }

    pub fn is_signal_source(self) -> bool {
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

    pub fn weak_signal(self, toward: RsDir) -> u8 {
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

    pub fn direct_signal(self, toward: RsDir) -> u8 {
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

pub trait RedstoneWorld {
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
pub struct RsSculkVibration {
    pub event: String,
    pub distance: f64,
    pub wool_occluded: bool,
    pub emitter_no_physics: bool,
}

impl RsSculkVibration {
    /// A vibration from an entity that can physically interact with blocks, the
    /// only kind `ServerLevel.gameEvent` can receive from a mover.
    #[cfg(test)]
    pub fn from_physical_source(event: &str, distance: f64, wool_occluded: bool) -> Self {
        Self {
            event: event.into(),
            distance,
            wool_occluded,
            emitter_no_physics: false,
        }
    }
}
