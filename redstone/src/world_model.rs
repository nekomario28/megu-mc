// SPDX-License-Identifier: LGPL-3.0-or-later
//! Registry state ↔ `RsBlock` conversion over `megu_worldgen::block_registry`.

use crate::analog::{RsMovingPistonBe, RsSculkPhase, RsTripwireCell};
use crate::block_registry::BReg;
use megu_worldgen::note_block::NoteBlockInstrument;
use crate::types::{
    ComparatorBlock, RedStoneWireBlock, RedstoneTorchBlock, RedstoneWallTorchBlock,
    RepeaterBlock, RsBellAttachment, RsBlock, RsComparatorMode, RsDir, RsDoorHalf, RsDoorHinge,
    RsMountFace, RsRailShape, RsTrapdoorHalf, RsWireConnection,
};


#[cfg(all(test, megu_vanilla_data))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RsDaylightDetectorState {
    pub inverted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RsTripwireHookState {
    pub facing: RsDir,
    pub attached: bool,
    pub powered: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RsSculkSensorState {
    pub calibrated: bool,
    pub phase: RsSculkPhase,
    pub power: u8,
}

#[cfg(all(test, megu_vanilla_data))]
pub fn rs_daylight_detector_state(reg: &BReg, state: u32) -> Option<RsDaylightDetectorState> {
    (reg.name_of(state) == "minecraft:daylight_detector").then(|| RsDaylightDetectorState {
        inverted: reg.get_prop(state, "inverted").as_deref() == Some("true"),
    })
}

pub fn rs_tripwire_cell_from_state(reg: &BReg, state: u32) -> Option<RsTripwireCell> {
    match reg.name_of(state) {
        "minecraft:tripwire" => Some(RsTripwireCell::Wire {
            powered: reg.get_prop(state, "powered").as_deref() == Some("true"),
            disarmed: reg.get_prop(state, "disarmed").as_deref() == Some("true"),
            entity_intersects: false,
        }),
        "minecraft:tripwire_hook" => Some(RsTripwireCell::Hook {
            facing: RsDir::from_property(&reg.get_prop(state, "facing")?)?,
            attached: reg.get_prop(state, "attached").as_deref() == Some("true"),
        }),
        _ => Some(RsTripwireCell::Other),
    }
}

pub fn rs_tripwire_hook_state(reg: &BReg, state: u32) -> Option<RsTripwireHookState> {
    if reg.name_of(state) != "minecraft:tripwire_hook" {
        return None;
    }
    Some(RsTripwireHookState {
        facing: RsDir::from_property(&reg.get_prop(state, "facing")?)?,
        attached: reg.get_prop(state, "attached").as_deref() == Some("true"),
        powered: reg.get_prop(state, "powered").as_deref() == Some("true"),
    })
}

pub fn rs_sculk_sensor_state(reg: &BReg, state: u32) -> Option<RsSculkSensorState> {
    let name = reg.name_of(state);
    let calibrated = match name {
        "minecraft:sculk_sensor" => false,
        "minecraft:calibrated_sculk_sensor" => true,
        _ => return None,
    };
    Some(RsSculkSensorState {
        calibrated,
        phase: match reg.get_prop(state, "sculk_sensor_phase")?.as_str() {
            "inactive" => RsSculkPhase::Inactive,
            "active" => RsSculkPhase::Active,
            "cooldown" => RsSculkPhase::Cooldown,
            _ => return None,
        },
        power: reg.get_prop(state, "power")?.parse().ok()?,
    })
}

// The registry stores the canonical state properties. Keep comparator output separate:
// its analog value lives in a block entity and cannot be recovered from a state ID.
pub fn rs_block_from_state(reg: &BReg, state: u32) -> RsBlock {
    let read = |key: &str| reg.get_prop(state, key);
    let facing = || read("facing").and_then(|v| RsDir::from_property(&v));
    let powered = || read("powered").as_deref() == Some("true");
    let path = {
        let name = reg.name_of(state);
        name.rsplit_once(':').map_or(name, |(_, path)| path)
    };
    let block = (|| -> Option<RsBlock> {
        match reg.name_of(state) {
            "minecraft:air" if reg.is_air(state) => Some(RsBlock::Air),
            "minecraft:redstone_wire" => Some(RsBlock::Wire(RedStoneWireBlock {
                power: read("power")?.parse().ok()?,
                connections: {
                    let mut connections = [RsWireConnection::None; 4];
                    for (connection, dir) in connections.iter_mut().zip(RsDir::HORIZONTAL) {
                        *connection = RsWireConnection::from_property(&read(dir.property())?)?;
                    }
                    connections
                },
            })),
            "minecraft:redstone_torch" => Some(RsBlock::Torch(RedstoneTorchBlock {
                lit: read("lit")?.as_str() == "true",
            })),
            "minecraft:redstone_wall_torch" => Some(RsBlock::WallTorch(RedstoneWallTorchBlock {
                facing: facing()?,
                lit: read("lit")?.as_str() == "true",
            })),
            "minecraft:repeater" => Some(RsBlock::Repeater(RepeaterBlock {
                // Vanilla FACING points towards the rear input.
                facing: facing()?.opposite(),
                delay: read("delay")?.parse().ok()?,
                powered: powered(),
                locked: read("locked")?.as_str() == "true",
            })),
            "minecraft:comparator" => Some(RsBlock::Comparator(ComparatorBlock {
                facing: facing()?.opposite(),
                mode: match read("mode")?.as_str() {
                    "compare" => RsComparatorMode::Compare,
                    "subtract" => RsComparatorMode::Subtract,
                    _ => return None,
                },
                powered: powered(),
                output: 0,
            })),
            "minecraft:redstone_block" => Some(RsBlock::RedstoneBlock),
            "minecraft:lever" => Some(RsBlock::Lever {
                face: RsMountFace::from_property(&read("face")?)?,
                facing: facing()?,
                powered: powered(),
            }),
            "minecraft:observer" => Some(RsBlock::Observer {
                facing: facing()?,
                powered: powered(),
            }),
            "minecraft:target" => Some(RsBlock::Target {
                power: read("power")?.parse().ok()?,
            }),
            "minecraft:redstone_lamp" => Some(RsBlock::Lamp {
                lit: read("lit")?.as_str() == "true",
            }),
            "minecraft:hopper" => Some(RsBlock::Hopper {
                enabled: read("enabled")?.as_str() == "true",
                facing: facing()?,
            }),
            "minecraft:piston" | "minecraft:sticky_piston" => Some(RsBlock::Piston {
                sticky: reg.name_of(state) == "minecraft:sticky_piston",
                facing: facing()?,
                extended: read("extended")?.as_str() == "true",
            }),
            "minecraft:daylight_detector" => Some(RsBlock::DaylightDetector {
                inverted: read("inverted")?.as_str() == "true",
                power: read("power")?.parse().ok()?,
            }),
            "minecraft:tripwire_hook" => {
                let hook = rs_tripwire_hook_state(reg, state)?;
                Some(RsBlock::TripwireHook {
                    facing: hook.facing,
                    attached: hook.attached,
                    powered: hook.powered,
                })
            }
            "minecraft:sculk_sensor" | "minecraft:calibrated_sculk_sensor" => {
                let sensor = rs_sculk_sensor_state(reg, state)?;
                Some(RsBlock::SculkSensor {
                    calibrated: sensor.calibrated,
                    facing: facing().unwrap_or(RsDir::North),
                    phase: sensor.phase,
                    power: sensor.power,
                    waterlogged: read("waterlogged")?.as_str() == "true",
                })
            }
            "minecraft:jukebox" => Some(RsBlock::Jukebox {
                playing: read("has_record").as_deref() == Some("true"),
            }),
            "minecraft:trapped_chest" => Some(RsBlock::TrappedChest { power: 0 }),
            "minecraft:dispenser" => Some(RsBlock::Dispenser {
                facing: facing()?,
                triggered: read("triggered")?.as_str() == "true",
            }),
            "minecraft:dropper" => Some(RsBlock::Dropper {
                facing: facing()?,
                triggered: read("triggered")?.as_str() == "true",
            }),
            "minecraft:tnt" => Some(RsBlock::Tnt {
                unstable: read("unstable").as_deref() == Some("true"),
            }),
            "minecraft:note_block" => Some(RsBlock::NoteBlock {
                instrument: NoteBlockInstrument::from_state_name(&read("instrument")?)?,
                note: read("note")?.parse().ok()?,
                powered: powered(),
            }),
            "minecraft:bell" => Some(RsBlock::Bell {
                attachment: RsBellAttachment::from_property(&read("attachment")?)?,
                facing: facing()?,
                powered: powered(),
            }),
            "minecraft:powered_rail" | "minecraft:activator_rail" => Some(RsBlock::PoweredRail {
                activator: reg.name_of(state) == "minecraft:activator_rail",
                shape: RsRailShape::from_property(&read("shape")?)?,
                powered: powered(),
                waterlogged: read("waterlogged").as_deref() == Some("true"),
            }),
            _ if reg.in_tag(state, "minecraft:buttons") => Some(RsBlock::Button {
                block_id: reg.block_id_of(state)? as u32,
                face: RsMountFace::from_property(&read("face")?)?,
                facing: facing()?,
                powered: powered(),
            }),
            // `BasePressurePlateBlock.getSignalForState` is the state's own
            // signal: the `POWER` property on the two weighted plates and
            // `POWERED -> 15` on the wooden/stone families. The membership is
            // the jar's `#minecraft:pressure_plates` tag, not a name list; the
            // suffix arm keeps a modded plate working, since a modded block is
            // never in a `minecraft:` tag.
            _ if reg.in_tag(state, "minecraft:pressure_plates")
                || path.ends_with("pressure_plate") =>
            {
                Some(RsBlock::PressurePlate {
                    power: match read("power") {
                        Some(power) => power.parse().ok()?,
                        None if powered() => 15,
                        None => 0,
                    },
                })
            }
            // `DetectorRailBlock` has no tag narrower than `#minecraft:rails`,
            // which also holds the three rails that emit nothing; the vanilla
            // rail set is fixed, so the name is the discriminator.
            _ if path == "detector_rail" || path.ends_with("_detector_rail") => {
                Some(RsBlock::DetectorRail { powered: powered() })
            }
            // `DoorBlock`/`TrapDoorBlock`/`FenceGateBlock` — tag membership
            // like `minecraft:buttons`, so the model covers every vanilla
            // material without a name list. A modded block is never in a
            // `minecraft:` tag, so it keeps its `RegistryState` — encoding it
            // needs the tag's membership answer anyway.
            _ if reg.in_tag(state, "minecraft:doors") => Some(RsBlock::Door {
                block_id: reg.block_id_of(state)? as u32,
                facing: facing()?,
                half: RsDoorHalf::from_property(&read("half")?)?,
                hinge: RsDoorHinge::from_property(&read("hinge")?)?,
                open: read("open").as_deref() == Some("true"),
                powered: powered(),
            }),
            _ if reg.in_tag(state, "minecraft:trapdoors") => Some(RsBlock::TrapDoor {
                block_id: reg.block_id_of(state)? as u32,
                facing: facing()?,
                half: RsTrapdoorHalf::from_property(&read("half")?)?,
                open: read("open").as_deref() == Some("true"),
                powered: powered(),
                waterlogged: read("waterlogged").as_deref() == Some("true"),
            }),
            _ if reg.in_tag(state, "minecraft:fence_gates") => Some(RsBlock::FenceGate {
                block_id: reg.block_id_of(state)? as u32,
                facing: facing()?,
                in_wall: read("in_wall").as_deref() == Some("true"),
                open: read("open").as_deref() == Some("true"),
                powered: powered(),
            }),
            // `LightningRodBlock` is a single vanilla block with no tag;
            // `FACING`/`POWERED`/`WATERLOGGED` are its registry properties.
            _ if path == "lightning_rod" || path.ends_with("_lightning_rod") => {
                Some(RsBlock::LightningRod {
                    powered: powered(),
                    facing: facing()?,
                    waterlogged: read("waterlogged").as_deref() == Some("true"),
                })
            }
            _ => None,
        }
    })();
    block.unwrap_or(RsBlock::RegistryState(state))
}

/// The `piston_head` state an extension leaves at the head cell:
/// `facing`/`short=false`/`type` from the moving piston (`short` marks the
/// retracted head variant, which a live extension never writes).
pub fn piston_head_state(reg: &BReg, facing: RsDir, sticky: bool) -> Option<u32> {
    reg.checked_state(
        "minecraft:piston_head",
        &[
            ("facing".to_string(), facing.property().to_string()),
            ("short".to_string(), "false".to_string()),
            (
                "type".to_string(),
                if sticky { "sticky" } else { "normal" }.to_string(),
            ),
        ],
    )
}

/// `Blocks.MOVING_PISTON.defaultBlockState().setValue(FACING, facing).setValue
/// (TYPE, pistonType)` — `PistonBaseBlock.movingPistonState`, one state for
/// every cell the event moves.
pub fn moving_piston_state(reg: &BReg, facing: RsDir, sticky: bool) -> Option<u32> {
    reg.checked_state(
        "minecraft:moving_piston",
        &[
            ("facing".to_string(), facing.property().to_string()),
            (
                "type".to_string(),
                if sticky { "sticky" } else { "normal" }.to_string(),
            ),
        ],
    )
}

/// `this.defaultBlockState().setValue(FACING, ...)` on the piston base — the
/// `movedState` a retraction's source entity carries, or the `extended=true`
/// write `triggerEvent` lands after a successful extension.
pub fn piston_base_state(reg: &BReg, sticky: bool, facing: RsDir, extended: bool) -> Option<u32> {
    reg.checked_state(
        if sticky {
            "minecraft:sticky_piston"
        } else {
            "minecraft:piston"
        },
        &[
            ("facing".to_string(), facing.property().to_string()),
            ("extended".to_string(), extended.to_string()),
        ],
    )
}

/// `PistonMovingBlockEntity.tick`'s landing state: the tick writes
/// `updateFromNeighbourShapes(movedState)` and then clears `WATERLOGGED`
/// when the landed state carries it (`dsy.a(dcw,jd,dtc,dsy)` — the
/// neighbour-shape fix-ups themselves, wall/fence reconnection, ride the
/// `neighborChanged` wave the landing write already triggers).
pub fn moving_piston_landing(reg: &BReg, be: &RsMovingPistonBe) -> u32 {
    if reg
        .get_prop(be.moved_state, "waterlogged")
        .is_some_and(|value| value == "true")
    {
        reg.with_prop(be.moved_state, "waterlogged", "false")
    } else {
        be.moved_state
    }
}

pub fn state_from_rs_block(reg: &BReg, block: &RsBlock) -> Option<u32> {
    let mut properties = Vec::<(String, String)>::new();
    let mut prop = |key: &str, value: String| properties.push((key.into(), value));
    let name = match *block {
        RsBlock::Air => "minecraft:air",
        #[cfg(test)]
        RsBlock::Solid => "minecraft:stone",
        #[cfg(test)]
        RsBlock::Glass => "minecraft:glass",
        RsBlock::RegistryState(state) => return reg.properties_of(state).map(|_| state),
        #[cfg(test)]
        RsBlock::Container(_) | RsBlock::Source { .. } => return None,
        RsBlock::RedstoneBlock => "minecraft:redstone_block",
        RsBlock::Wire(wire) => {
            prop("power", wire.power.to_string());
            for (dir, connection) in RsDir::HORIZONTAL.into_iter().zip(wire.connections) {
                prop(dir.property(), connection.property().into());
            }
            "minecraft:redstone_wire"
        }
        RsBlock::Torch(torch) => {
            prop("lit", torch.lit.to_string());
            "minecraft:redstone_torch"
        }
        RsBlock::WallTorch(torch) => {
            prop("facing", torch.facing.property().into());
            prop("lit", torch.lit.to_string());
            "minecraft:redstone_wall_torch"
        }
        RsBlock::Repeater(repeater) => {
            prop("facing", repeater.facing.opposite().property().into());
            prop("delay", repeater.delay.to_string());
            prop("powered", repeater.powered.to_string());
            prop("locked", repeater.locked.to_string());
            "minecraft:repeater"
        }
        RsBlock::Comparator(comparator) => {
            prop("facing", comparator.facing.opposite().property().into());
            prop(
                "mode",
                match comparator.mode {
                    RsComparatorMode::Compare => "compare",
                    RsComparatorMode::Subtract => "subtract",
                }
                .into(),
            );
            prop("powered", comparator.powered.to_string());
            "minecraft:comparator"
        }
        RsBlock::Lever {
            face,
            facing,
            powered,
        }
        | RsBlock::Button {
            face,
            facing,
            powered,
            ..
        } => {
            prop("face", face.property().into());
            prop("facing", facing.property().into());
            prop("powered", powered.to_string());
            if let RsBlock::Button { block_id, .. } = *block {
                let state = reg.default_state(block_id);
                if !reg.in_tag(state, "minecraft:buttons") {
                    return None;
                }
                reg.name_of(state)
            } else {
                "minecraft:lever"
            }
        }
        RsBlock::Observer { facing, powered } => {
            prop("facing", facing.property().into());
            prop("powered", powered.to_string());
            "minecraft:observer"
        }
        RsBlock::Target { power } => {
            prop("power", power.to_string());
            "minecraft:target"
        }
        RsBlock::Piston {
            sticky,
            facing,
            extended,
        } => {
            prop("facing", facing.property().into());
            prop("extended", extended.to_string());
            if sticky {
                "minecraft:sticky_piston"
            } else {
                "minecraft:piston"
            }
        }
        RsBlock::Lamp { lit } => {
            prop("lit", lit.to_string());
            "minecraft:redstone_lamp"
        }
        RsBlock::Hopper { enabled, facing } => {
            prop("enabled", enabled.to_string());
            prop("facing", facing.property().into());
            "minecraft:hopper"
        }
        RsBlock::Dispenser { triggered, facing } => {
            prop("triggered", triggered.to_string());
            prop("facing", facing.property().into());
            "minecraft:dispenser"
        }
        RsBlock::Dropper { triggered, facing } => {
            prop("triggered", triggered.to_string());
            prop("facing", facing.property().into());
            "minecraft:dropper"
        }
        RsBlock::DaylightDetector { inverted, power } => {
            prop("inverted", inverted.to_string());
            prop("power", power.to_string());
            "minecraft:daylight_detector"
        }
        RsBlock::TripwireHook {
            facing,
            attached,
            powered,
        } => {
            prop("attached", attached.to_string());
            prop("facing", facing.property().into());
            prop("powered", powered.to_string());
            "minecraft:tripwire_hook"
        }
        RsBlock::SculkSensor {
            calibrated,
            facing,
            phase,
            power,
            waterlogged,
        } => {
            if calibrated {
                prop("facing", facing.property().into());
            }
            prop("power", power.to_string());
            prop(
                "sculk_sensor_phase",
                match phase {
                    RsSculkPhase::Inactive => "inactive",
                    RsSculkPhase::Active => "active",
                    RsSculkPhase::Cooldown => "cooldown",
                }
                .into(),
            );
            prop("waterlogged", waterlogged.to_string());
            if calibrated {
                "minecraft:calibrated_sculk_sensor"
            } else {
                "minecraft:sculk_sensor"
            }
        }
        // A pressure plate's material (which of the seventeen plates) and a
        // detector rail's `SHAPE` are not part of the modelled signal shape, so
        // this encoder refuses them instead of guessing: no engine write path
        // edits a plate or a rail — `BasePressurePlateBlock.checkPressed` and
        // `DetectorRailBlock.checkPressed` write their own properties in their
        // host tick, and `RsBlock` is the read side of that state.
        RsBlock::PressurePlate { .. }
        | RsBlock::DetectorRail { .. }
        | RsBlock::Jukebox { .. }
        | RsBlock::TrappedChest { .. } => return None,
        // `LightningRodBlock` is fully determined by `FACING`, `POWERED`,
        // and `WATERLOGGED`.
        RsBlock::LightningRod {
            powered,
            facing,
            waterlogged,
        } => {
            prop("facing", facing.property().into());
            prop("powered", powered.to_string());
            prop("waterlogged", waterlogged.to_string());
            "minecraft:lightning_rod"
        }
        // The powerable families resolve their material through `block_id`
        // the way `Button` does: the tag check refuses a view decoded from a
        // non-member rather than guessing a name.
        RsBlock::Door {
            block_id,
            facing,
            half,
            hinge,
            open,
            powered,
        } => {
            prop("facing", facing.property().into());
            prop("half", half.property().into());
            prop("hinge", hinge.property().into());
            prop("open", open.to_string());
            prop("powered", powered.to_string());
            let state = reg.default_state(block_id);
            if !reg.in_tag(state, "minecraft:doors") {
                return None;
            }
            reg.name_of(state)
        }
        RsBlock::TrapDoor {
            block_id,
            facing,
            half,
            open,
            powered,
            waterlogged,
        } => {
            prop("facing", facing.property().into());
            prop("half", half.property().into());
            prop("open", open.to_string());
            prop("powered", powered.to_string());
            prop("waterlogged", waterlogged.to_string());
            let state = reg.default_state(block_id);
            if !reg.in_tag(state, "minecraft:trapdoors") {
                return None;
            }
            reg.name_of(state)
        }
        RsBlock::FenceGate {
            block_id,
            facing,
            in_wall,
            open,
            powered,
        } => {
            prop("facing", facing.property().into());
            prop("in_wall", in_wall.to_string());
            prop("open", open.to_string());
            prop("powered", powered.to_string());
            let state = reg.default_state(block_id);
            if !reg.in_tag(state, "minecraft:fence_gates") {
                return None;
            }
            reg.name_of(state)
        }
        RsBlock::NoteBlock {
            instrument,
            note,
            powered,
        } => {
            prop("instrument", instrument.state_name().into());
            prop("note", note.to_string());
            prop("powered", powered.to_string());
            "minecraft:note_block"
        }
        RsBlock::Tnt { unstable } => {
            prop("unstable", unstable.to_string());
            "minecraft:tnt"
        }
        RsBlock::Bell {
            attachment,
            facing,
            powered,
        } => {
            prop("attachment", attachment.property().into());
            prop("facing", facing.property().into());
            prop("powered", powered.to_string());
            "minecraft:bell"
        }
        RsBlock::PoweredRail {
            activator,
            shape,
            powered,
            waterlogged,
        } => {
            prop("powered", powered.to_string());
            prop("shape", shape.property().into());
            prop("waterlogged", waterlogged.to_string());
            if activator {
                "minecraft:activator_rail"
            } else {
                "minecraft:powered_rail"
            }
        }
    };
    reg.checked_state(name, &properties)
}
