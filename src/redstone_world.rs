use crate::block_registry::{BReg, Support};

#[cfg(all(test, megu_vanilla_data))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RsDaylightDetectorState {
    inverted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RsTripwireHookState {
    facing: RsDir,
    attached: bool,
    powered: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RsSculkSensorState {
    calibrated: bool,
    phase: RsSculkPhase,
    power: u8,
}

#[cfg(all(test, megu_vanilla_data))]
fn rs_daylight_detector_state(reg: &BReg, state: u32) -> Option<RsDaylightDetectorState> {
    (reg.name_of(state) == "minecraft:daylight_detector").then(|| RsDaylightDetectorState {
        inverted: reg.get_prop(state, "inverted").as_deref() == Some("true"),
    })
}

fn rs_tripwire_cell_from_state(reg: &BReg, state: u32) -> Option<RsTripwireCell> {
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

fn rs_tripwire_hook_state(reg: &BReg, state: u32) -> Option<RsTripwireHookState> {
    if reg.name_of(state) != "minecraft:tripwire_hook" {
        return None;
    }
    Some(RsTripwireHookState {
        facing: RsDir::from_property(&reg.get_prop(state, "facing")?)?,
        attached: reg.get_prop(state, "attached").as_deref() == Some("true"),
        powered: reg.get_prop(state, "powered").as_deref() == Some("true"),
    })
}

fn rs_sculk_sensor_state(reg: &BReg, state: u32) -> Option<RsSculkSensorState> {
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
fn rs_block_from_state(reg: &BReg, state: u32) -> RsBlock {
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
fn piston_head_state(reg: &BReg, facing: RsDir, sticky: bool) -> Option<u32> {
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
fn moving_piston_state(reg: &BReg, facing: RsDir, sticky: bool) -> Option<u32> {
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
fn piston_base_state(reg: &BReg, sticky: bool, facing: RsDir, extended: bool) -> Option<u32> {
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
pub(crate) fn moving_piston_landing(reg: &BReg, be: &RsMovingPistonBe) -> u32 {
    if reg
        .get_prop(be.moved_state, "waterlogged")
        .is_some_and(|value| value == "true")
    {
        reg.with_prop(be.moved_state, "waterlogged", "false")
    } else {
        be.moved_state
    }
}

fn state_from_rs_block(reg: &BReg, block: &RsBlock) -> Option<u32> {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RsWorldTick {
    pos: RsPos,
    block_id: u32,
    delay: u64,
    priority: RsTickPriority,
}

/// A world view that can name the dimension it samples. `RedstoneBlockWorld`
/// implementors outside this file (the live dimensions) implement it
/// separately so mid-flight piston marks and build-height bounds key per
/// dimension; dimension-agnostic views keep the `None` default.
trait RsWorldDim {
    fn dim_id(&self) -> Option<crate::worldgen::DimId> {
        None
    }
}

/// The live dimension views name their dimension so piston flight markers and
/// build-height bounds stay per-dimension.
impl RsWorldDim for LiveRedstoneWorld<'_> {
    fn dim_id(&self) -> Option<crate::worldgen::DimId> {
        Some(self.dim)
    }
}

/// A single dimension's block and block-entity storage, notification queue and
/// block tick scheduler. Callers drain queued notifications outside the write.
trait RedstoneBlockWorld: RsWorldDim {
    fn state_at(&self, pos: RsPos) -> u32;
    fn is_redstone_conductor(&self, pos: RsPos) -> bool;
    fn comparator_output(&self, pos: RsPos) -> u8;
    fn analog_signal(&self, pos: RsPos) -> Option<u8>;

    /// Return the analog signal of exactly one item frame facing this direction.
    fn item_frame_signal(&self, _pos: RsPos, _facing: RsDir) -> Option<u8> {
        None
    }

    /// Whether a jukebox at `pos` is currently playing a song (`JukeboxBlockEntity.isPlaying`).
    /// `None` falls back to the block state's `has_record` property.
    fn jukebox_is_playing(&self, _pos: RsPos) -> Option<bool> {
        None
    }

    /// Current viewer-driven redstone power (`min(viewer_count, 15)`) of a
    /// `minecraft:trapped_chest` at `pos` (`TrappedChestBlock.getSignal`).
    fn trapped_chest_power(&self, _pos: RsPos) -> u8 {
        0
    }

    /// `(sky_light, day_time, raining, thundering)` observed above a daylight
    /// detector, or `None` when the host cannot sample the sky; `None` keeps the
    /// stored `power` property authoritative.
    fn daylight_env(&self, _pos: RsPos) -> Option<(u8, i64, bool, bool)> {
        None
    }

    /// Whether an entity bounding box intersects the tripwire cell at `pos`.
    fn entity_intersects(&self, _pos: RsPos) -> bool {
        false
    }

    /// The vibration a sculk sensor at `pos` would hear, or `None`.
    fn sculk_vibration(&self, _pos: RsPos) -> Option<RsSculkVibration> {
        None
    }

    /// Apply the block state and any new comparator output before queuing notifications.
    /// An unchanged state and output can still request a comparator output notification.
    fn apply_redstone_change(&mut self, pos: RsPos, state: u32, comparator_output: Option<u8>);
    /// Deduplicate pending ticks by position and raw block id. Use the world
    /// scheduler's ordering and remove the request from pending before dispatch.
    fn schedule_redstone_tick(&mut self, tick: RsWorldTick);
    fn dispense_redstone(&mut self, pos: RsPos);

    /// Queue the `Level.playSound` event a `DoorBlock`/`TrapDoorBlock`/
    /// `FenceGateBlock` open/close flip emits, to be broadcast once the
    /// pass's staged writes commit. `name` is the bare sound-event id the
    /// behaviour facts carry for the block.
    fn queue_world_sound(&mut self, _pos: RsPos, _name: &str) {}

    /// `NoteBlock.playNote` at `pos`: the block event, the
    /// `above is air || custom_head` gate and the instrument sound, fired
    /// after the pass commits.
    fn play_note_block(&mut self, _pos: RsPos) {}

    /// `TntBlock` primed at `pos` — the cell is already staged to air; the
    /// host spawns the entity and plays `entity.tnt.primed`.
    fn ignite_tnt_cell(&mut self, _pos: RsPos) {}

    /// A `moving_piston` block entity still in flight at `pos`, read by
    /// `rs_piston_retraction_event` for the one-tick-pulse drop rule. `now`
    /// is the game tick the caller evaluates at.
    fn moving_piston_at(&self, pos: RsPos, now: u64) -> Option<RsMovingPiston> {
        live_piston_marks()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .moving_at(self.dim_id(), pos, now)
    }

    /// `Level.setBlockEntity(newMovingBlockEntity(...))`: store the
    /// `PistonMovingBlockEntity` record the moving cell's world state points
    /// at — `moved_state`, `direction`, `extending`, `source` and the
    /// 0.0-progress clock the engine's retraction rule reads.
    fn mark_moving_piston(&mut self, pos: RsPos, be: RsMovingPistonBe) {
        live_piston_marks()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .mark(self.dim_id(), pos, be);
    }

    /// Remove and return the flight entity — `PistonBaseBlock.triggerEvent`'s
    /// `finalTick` inputs. The landing write is the caller's.
    fn take_moving_piston(&mut self, pos: RsPos) -> Option<RsMovingPistonBe> {
        live_piston_marks()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take(self.dim_id(), pos)
    }

    /// `moveBlocks`' `PushReaction.DESTROY` arm: `dropResources` plus the
    /// break effect the client plays (the `!FIRE` gate on
    /// `addDestroyBlockEffect` lives in the host). Registry worlds that keep
    /// no item pipeline record it for tests; the default drops it.
    fn piston_destroy(&mut self, _pos: RsPos, _state: u32) {}

    /// `Level.blockEvent`: the `ClientboundBlockEventPacket` a consumed
    /// piston event puts on the wire (`action` 0/1/2, `param` the facing's
    /// 3D data value). Registry-less hosts record or drop it.
    fn piston_event(&mut self, _pos: RsPos, _action: u8, _param: u8) {}

    /// `ServerLevel.isHandlingTick` for `checkIfExtend`'s sticky-drop
    /// decision: a live pass on the tick thread answers true. Worlds that
    /// cannot tell keep the `false` default.
    fn piston_handling_tick(&self) -> bool {
        false
    }

    /// `Level.setBlock` with vanilla's piston-flight write flags split from
    /// the neighbor/client cascade: `neighbors` runs the
    /// `neighborChanged`/mechanics fan-out, `clients` queues the block
    /// update. `moveBlocks` writes flight cells with flags 68/20 (neither),
    /// `toDestroy`/source clears with 18/82 (clients only) and the base's
    /// EXTENDED flip with 67 (both) — hosts with a single write path may
    /// ignore the split.
    fn apply_redstone_flight_change(
        &mut self,
        pos: RsPos,
        state: u32,
        comparator_output: Option<u8>,
        neighbors: bool,
        clients: bool,
    ) {
        let _ = (neighbors, clients);
        self.apply_redstone_change(pos, state, comparator_output);
    }

    /// `PistonBaseBlock.triggerEvent`'s `level.playSound`: extend plays
    /// `block.piston.extend`, retract `block.piston.contract`, at the base
    /// position to nearby clients.
    fn piston_sound(&mut self, _pos: RsPos, _extending: bool) {}
}

/// Per-position `moving_piston` block-entity records for worlds that keep no
/// block-entity store of their own (the live dimensions). Vanilla hangs
/// these on the `moving_piston` block entity for the two game ticks a pushed
/// cell is in flight; the table expires entries lazily on read and eagerly
/// on mark, and the live tick lands the finished ones through
/// [`take_landed_moving_pistons`].
///
/// Keyed by `(dimension, position)`: same-coordinate pistons in the
/// Overworld and the Nether must never share a record. Views that cannot
/// name their dimension share the `None` bucket — the pre-dimension
/// behaviour.
#[derive(Default)]
pub(crate) struct LivePistonMarks {
    moving: BTreeMap<(Option<crate::worldgen::DimId>, RsPos), RsMovingPistonBe>,
}

fn live_piston_marks() -> &'static Mutex<LivePistonMarks> {
    static MARKS: OnceLock<Mutex<LivePistonMarks>> = OnceLock::new();
    MARKS.get_or_init(|| Mutex::new(LivePistonMarks::default()))
}

impl LivePistonMarks {
    /// `PistonMovingBlockEntity.tick` catch-up: `progress += 0.5` per elapsed
    /// game tick; the entity is gone once progress reaches 1.0. `now` is the
    /// host's server-tick index — each server tick advances game time by
    /// `GAME_TICKS_PER_TICK` game ticks.
    fn moving_at(
        &mut self,
        dim: Option<crate::worldgen::DimId>,
        pos: RsPos,
        now: u64,
    ) -> Option<RsMovingPiston> {
        let key = (dim, pos);
        let be = self.moving.get_mut(&key)?;
        if be.last_ticked < now {
            let elapsed_gt = (now - be.last_ticked) * u64::from(GAME_TICKS_PER_TICK);
            let before = be.progress;
            be.progress = (be.progress + 0.5 * elapsed_gt as f32).min(1.0);
            if elapsed_gt > 0 {
                // `dsy.c = dsy.b` runs before each tick's `+= 0.5`, so after
                // `elapsed` game ticks `progressO` is the value `progress`
                // held `elapsed - 1` increments ago.
                be.progress_o = (before + 0.5 * (elapsed_gt - 1) as f32).min(1.0);
            }
            be.last_ticked = now;
        }
        // The record stays until `advance_moving_pistons` lands it — a
        // matured-but-unticked entity still exists for `checkIfExtend`'s
        // retraction choice, exactly like vanilla's not-yet-ticked BE.
        Some(be.projection())
    }

    fn mark(&mut self, dim: Option<crate::worldgen::DimId>, pos: RsPos, be: RsMovingPistonBe) {
        // Stale-record sweep: a flight lasts ~3 game ticks, so anything stamped
        // more than ~4 game ticks (in the host's server ticks) before this mark
        // is a leak, not a flight.
        let stale_window = (4 / u64::from(GAME_TICKS_PER_TICK)).max(1);
        self.moving
            .retain(|_, m| be.last_ticked.saturating_sub(m.last_ticked) < stale_window);
        self.moving.insert((dim, pos), be);
    }

    fn take(&mut self, dim: Option<crate::worldgen::DimId>, pos: RsPos) -> Option<RsMovingPistonBe> {
        self.moving.remove(&(dim, pos))
    }

    /// Whether a `moving_piston` block entity record exists at `pos` —
    /// `MovingPistonBlock.useWithoutItem`'s `getBlockEntity(pos) == null`
    /// check: only a cell whose entity is gone is removed on click.
    fn present(&self, dim: Option<crate::worldgen::DimId>, pos: RsPos) -> bool {
        self.moving.contains_key(&(dim, pos))
    }

    /// Forget any record at `pos` without landing it — `MovingPistonBlock`'s
    /// block-entity dies with a genuine block-identity replacement.
    fn clear(&mut self, dim: Option<crate::worldgen::DimId>, pos: RsPos) {
        self.moving.remove(&(dim, pos));
    }
}

/// `moving_piston` forget on block-identity replacement: vanilla's entity is
/// bound to the cell's block, so a non-piston write simply drops the record
/// (`finalTick` landing runs only through `PistonBaseBlock`'s explicit
/// calls, which take the record themselves).
pub(crate) fn clear_moving_piston_be(dim: crate::worldgen::DimId, pos: RsPos) {
    live_piston_marks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear(Some(dim), pos);
}

/// `level.getBlockEntity(pos) != null` for a `moving_piston` cell —
/// `MovingPistonBlock.useWithoutItem` removes the cell only when its
/// `PistonMovingBlockEntity` is already gone.
pub(crate) fn moving_piston_be_present(
    dim: crate::worldgen::DimId,
    pos: RsPos,
) -> bool {
    live_piston_marks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .present(Some(dim), pos)
}

/// One `PistonMovingBlockEntity.tick` pass over the live records:
/// `landed` entries finished (`progress` was already 1.0 at tick start —
/// `dsy` checks `progressO` before adding this tick's 0.5, so a cell
/// created at t lands at t + 3) and `flying` entries are still mid-flight
/// with the progress delta this pass applied, for `moveCollidedEntities`.
pub(crate) struct MovingPistonSweep {
    pub(crate) landed: Vec<(crate::worldgen::DimId, RsPos, RsMovingPistonBe)>,
    pub(crate) flying: Vec<(crate::worldgen::DimId, RsPos, RsMovingPistonBe, f32)>,
}

/// `PistonMovingBlockEntity.tick`'s per-game-tick advance for every live
/// record: `progress += 0.5` per elapsed game tick (`now` is the host's
/// server-tick index, `GAME_TICKS_PER_TICK` game ticks each). Finished
/// records are removed and returned for the host to land —
/// `updateFromNeighbourShapes(movedState)` at the cell (the `isSourcePiston
/// -> AIR` branch is `dsy.k()`/finalTick-only: the tick path always lands
/// the moved state).
pub(crate) fn advance_moving_pistons(now: u64) -> MovingPistonSweep {
    let mut sweep = MovingPistonSweep {
        landed: Vec::new(),
        flying: Vec::new(),
    };
    live_piston_marks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .moving
        .retain(|(dim, pos), be| {
            if be.progress >= 1.0 {
                if let Some(dim) = dim {
                    sweep.landed.push((*dim, *pos, *be));
                }
                return false;
            }
            let mut delta = 0.0f32;
            if be.last_ticked < now {
                let before = be.progress;
                let elapsed_gt = (now - be.last_ticked) * u64::from(GAME_TICKS_PER_TICK);
                be.progress = (be.progress + 0.5 * elapsed_gt as f32).min(1.0);
                if elapsed_gt > 0 {
                    // Same `progressO = progress`-before-increment rule as
                    // `moving_at`: after `elapsed` game ticks it holds the
                    // value `progress` had `elapsed - 1` increments ago.
                    be.progress_o = (before + 0.5 * (elapsed_gt - 1) as f32).min(1.0);
                }
                be.last_ticked = now;
                delta = be.progress - before;
            }
            if let Some(dim) = dim {
                sweep.flying.push((*dim, *pos, *be, delta));
            }
            true
        });
    sweep
}

struct RedstoneWorldAdapter<'a, W> {
    reg: &'a BReg,
    world: &'a mut W,
    torches: &'a mut BTreeMap<RsPos, RsTorchHistory>,
    build_height: (i32, i32),
    /// Pistons whose block event failed to move cells during this adapter's
    /// pass — vanilla consumes a `PistonBaseBlock` event once per
    /// `neighborChanged` wave, so the mark lives exactly as long as the
    /// adapter (one update wave) does.
    consumed_piston_events: BTreeSet<RsPos>,
}

fn redstone_build_height_from_dimension(dim: crate::worldgen::DimId) -> (i32, i32) {
    let min_y = dim.min_y();
    (min_y, min_y + dim.height())
}

impl<'a, W: RedstoneBlockWorld> RedstoneWorldAdapter<'a, W> {
    fn new(
        reg: &'a BReg,
        world: &'a mut W,
        torches: &'a mut BTreeMap<RsPos, RsTorchHistory>,
    ) -> Self {
        // Vanilla `Level.getMinBuildHeight`/`getMaxBuildHeight` are per
        // dimension; views that cannot name theirs keep the Overworld span.
        let build_height = world
            .dim_id()
            .map_or((-64, 320), redstone_build_height_from_dimension);
        Self::new_with_build_height(build_height, reg, world, torches)
    }

    fn new_with_build_height(
        build_height: (i32, i32),
        reg: &'a BReg,
        world: &'a mut W,
        torches: &'a mut BTreeMap<RsPos, RsTorchHistory>,
    ) -> Self {
        Self {
            reg,
            world,
            torches,
            build_height,
            consumed_piston_events: BTreeSet::new(),
        }
    }

    // Follow the connected dust network in either direction, including elevation
    // steps. A bounded seed neighborhood catches inputs through powered conductors.
    fn wire_network(&self, seeds: &RsBTreeSet<RsPos>) -> RsBTreeSet<RsPos> {
        let mut network = RsBTreeSet::new();
        let mut queue = VecDeque::new();
        for &pos in seeds {
            if matches!(self.redstone_block(pos), RsBlock::Wire(_)) {
                network.insert(pos);
                queue.push_back(pos);
            }
        }
        while let Some(pos) = queue.pop_front() {
            let inputs: RsBTreeSet<_> = rs_wire_inputs(self, pos).collect();
            for dir in RsDir::HORIZONTAL {
                let side = pos.relative(dir);
                for dy in -1..=1 {
                    let neighbor = RsPos(side.0, side.1 + dy, side.2);
                    if !matches!(self.redstone_block(neighbor), RsBlock::Wire(_))
                        || network.contains(&neighbor)
                    {
                        continue;
                    }
                    if inputs.contains(&neighbor)
                        || rs_wire_inputs(self, neighbor).any(|input| input == pos)
                    {
                        network.insert(neighbor);
                        queue.push_back(neighbor);
                    }
                }
            }
        }
        network
    }

    /// Settle dust touched by the changed positions before evaluating nearby devices.
    /// The host supplies the new origin states and owns the queued notifications and ticks.
    fn propagate(&mut self, origins: &[RsPos]) {
        let mut inspect = RsBTreeSet::new();
        rs_extend_neighborhood(&mut inspect, origins.iter().copied());
        let network = self.wire_network(&inspect);
        rs_settle_wires(self, network.iter().copied());
        rs_extend_neighborhood(&mut inspect, network);
        for pos in inspect {
            let block = self.redstone_block(pos);
            rs_update_device(self, pos, block);
        }
    }

    /// Refresh dust geometry when its surroundings change.
    fn refresh_wire_shape(&mut self, pos: RsPos) {
        if let RsBlock::Wire(wire) = self.redstone_block(pos) {
            let updated = wire.with_connections(self, pos);
            if updated != wire {
                self.set_component(pos, RsBlock::Wire(updated));
            }
        }
    }

    /// Block-state analog families the host's `analog_signal` hook does not
    /// own: cake, composter, cauldrons, end portal frames, respawn anchors,
    /// beehives and the copper-bulb oxidation variants — every one overrides
    /// `hasAnalogOutputSignal` in 1.21.1, so an empty source still reports
    /// `Some`, which correctly suppresses the through-conductor read.
    /// `hasAnalogOutputSignal` block-entity families with no live record read
    /// 0, exactly like vanilla's failed `instanceof` guard. Detector rails,
    /// sculk sensors and candle cakes also carry analog output but need data
    /// this view cannot see; they keep the `None` fallthrough.
    fn registry_analog_signal(&self, pos: RsPos) -> Option<u8> {
        let state = self.world.state_at(pos);
        let name = self.reg.name_of(state);
        let path = name.rsplit_once(':').map_or(name, |(_, path)| path);
        let level = |key: &str| -> Option<u8> { self.reg.get_prop(state, key)?.parse().ok() };
        let truthy = |key: &str| self.reg.get_prop(state, key).as_deref() == Some("true");
        let source = match path {
            "cake" => RsAnalogSource::Cake { bites: level("bites")? },
            "composter" => RsAnalogSource::Composter {
                level: level("level")?,
            },
            "water_cauldron" | "powder_snow_cauldron" => RsAnalogSource::LayeredCauldron {
                level: level("level")?,
            },
            "lava_cauldron" => RsAnalogSource::LavaCauldron,
            "end_portal_frame" => RsAnalogSource::EndPortalFrame { eye: truthy("eye") },
            "respawn_anchor" => RsAnalogSource::RespawnAnchor {
                charges: level("charges")?,
            },
            "beehive" | "bee_nest" => RsAnalogSource::Beehive {
                honey_level: level("honey_level")?,
            },
            _ if path.ends_with("copper_bulb") => RsAnalogSource::CopperBulb {
                lit: truthy("lit"),
            },
            // Block-entity families with no live record read their vanilla
            // empty-source value: no book, no disc, no last slot, an empty
            // container. `crafter` and `brewing_stand` have no block-state
            // model here at all, so they keep the constant-0 answer (0 filled
            // and 0 disabled crafter slots, 0 bottles). This list is the one
            // hand-maintained shape left in the analog path: 1.21.1 answers
            // `hasAnalogOutputSignal` per block class and the extracted facts
            // carry no such column yet, so a `hasAnalogOutputSignal` predicate
            // in `tools/block_behaviour_facts.py` is the missing extractor that
            // would replace it (recorded as debt, not parity).
            "lectern" => RsAnalogSource::Lectern {
                has_book: false,
                page: 0,
                page_count: 0,
            },
            "jukebox" => RsAnalogSource::Jukebox { song_output: None },
            "chiseled_bookshelf" => RsAnalogSource::ChiseledBookshelf { last_slot: None },
            "decorated_pot" => RsAnalogSource::DecoratedPot {
                count: 0,
                max_stack: 1,
            },
            "command_block" | "chain_command_block" | "repeating_command_block" => {
                RsAnalogSource::CommandBlock { success_count: 0 }
            }
            "detector_rail" => RsAnalogSource::DetectorRail { cart_signal: 0 },
            "sculk_sensor" | "calibrated_sculk_sensor" => RsAnalogSource::SculkSensor {
                frequency: if self.reg.get_prop(state, "sculk_sensor_phase").as_deref()
                    == Some("active")
                {
                    level("power").unwrap_or(0)
                } else {
                    0
                },
            },
            "crafter" => RsAnalogSource::Crafter { signal: 0 },
            "brewing_stand" => RsAnalogSource::Container {
                slots: Vec::new(),
                num_slots: 5,
            },
            // Every remaining `Container` block entity: the slot count is
            // `Container.getContainerSize()` from
            // `assets/block_behaviour_facts_1211.json`, and an empty container
            // reads 0 through `Container.getRedstoneSignalFromContainer`. The
            // contents themselves live in the block-entity store, which the
            // host's `analog_signal` hook reads before this fallback runs; no
            // fabricated slot count stands in for a size the fact already
            // carries. The families above are matched first because they keep
            // per-family state (`last_slot`, `song_output`, `success_count`) a
            // container fill cannot see.
            _ => {
                let slots = block_behaviour_facts()
                    .and_then(|facts| facts.block(path))
                    .filter(|fact| fact.container_slots > 0)?
                    .container_slots;
                RsAnalogSource::Container {
                    slots: Vec::new(),
                    num_slots: usize::from(slots),
                }
            }
        };
        Some(rs_comparator_signal(&source))
    }

    /// Evaluate the receiver of a neighbor notification.
    #[cfg(all(test, megu_vanilla_data))]
    fn neighbor_changed(&mut self, pos: RsPos) {
        let block = self.redstone_block(pos);
        if let RsBlock::Wire(wire) = block {
            let direct = rs_neighbor_signal(self, pos, false);
            let power = if direct == 15 {
                direct
            } else {
                let wire_input = rs_wire_inputs(self, pos)
                    .filter_map(|input| match self.redstone_block(input) {
                        RsBlock::Wire(wire) => Some(wire.power),
                        _ => None,
                    })
                    .max()
                    .unwrap_or(0);
                direct.max(wire_input.saturating_sub(1))
            };
            if power != wire.power {
                self.set_component(pos, RsBlock::Wire(RedStoneWireBlock { power, ..wire }));
            }
        } else {
            rs_update_device(self, pos, block);
        }
    }

    fn run_scheduled_tick(&mut self, pos: RsPos, block_id: u32, now: u64) {
        if self
            .reg
            .block_id_of(self.world.state_at(pos))
            .map(|id| id as u32)
            == Some(block_id)
        {
            rs_run_tick(self, pos, now);
        }
    }
}

impl<W: RedstoneBlockWorld> RedstoneWorld for RedstoneWorldAdapter<'_, W> {
    fn build_height(&self) -> (i32, i32) {
        self.build_height
    }

    fn redstone_block(&self, pos: RsPos) -> RsBlock {
        match rs_block_from_state(self.reg, self.world.state_at(pos)) {
            RsBlock::Comparator(comparator) => RsBlock::Comparator(ComparatorBlock {
                output: self.world.comparator_output(pos),
                ..comparator
            }),
            RsBlock::Jukebox { playing } => RsBlock::Jukebox {
                playing: self.world.jukebox_is_playing(pos).unwrap_or(playing),
            },
            RsBlock::TrappedChest { .. } => RsBlock::TrappedChest {
                power: self.world.trapped_chest_power(pos).min(15),
            },
            block => block,
        }
    }

    fn is_redstone_conductor(&self, pos: RsPos) -> bool {
        self.world.is_redstone_conductor(pos)
    }

    fn is_face_sturdy(&self, pos: RsPos, face: RsDir) -> bool {
        self.reg
            .is_face_sturdy(self.world.state_at(pos), face as u8, Support::Full)
    }

    fn allows_wire_step_up(&self, pos: RsPos) -> bool {
        self.supports_wire_on_top(pos)
            || self
                .reg
                .in_tag(self.world.state_at(pos), "minecraft:trapdoors")
    }

    fn container_analog_signal(&self, pos: RsPos) -> Option<u8> {
        self.world
            .analog_signal(pos)
            .or_else(|| self.registry_analog_signal(pos))
    }

    fn item_frame_signal(&self, pos: RsPos, facing: RsDir) -> Option<u8> {
        self.world.item_frame_signal(pos, facing)
    }

    fn daylight_env(&self, pos: RsPos) -> Option<(u8, i64, bool, bool)> {
        self.world.daylight_env(pos)
    }

    fn tripwire_line(&self, pos: RsPos, facing: RsDir) -> Option<RsTripwireResult> {
        // Vanilla `TripWireHookBlock.calculateState`: the near hook must be
        // mounted on a sturdy wall, and the far hook only needs to face back
        // toward this hook and be mounted on its own sturdy wall (it does not
        // need `attached=true` beforehand).
        if !self.is_face_sturdy(pos.relative(facing.opposite()), facing) {
            return Some(rs_tripwire_result(false, false, Vec::new()));
        }
        let mut cells = Vec::new();
        let mut cursor = pos;
        for _ in 0..41 {
            cursor = cursor.relative(facing);
            let mut cell = rs_tripwire_cell_from_state(self.reg, self.world.state_at(cursor))?;
            match &mut cell {
                RsTripwireCell::Wire {
                    entity_intersects, ..
                } => {
                    *entity_intersects = self.world.entity_intersects(cursor);
                }
                RsTripwireCell::Hook {
                    facing: hook_facing,
                    attached,
                } => {
                    *attached = self
                        .is_face_sturdy(cursor.relative(hook_facing.opposite()), *hook_facing);
                }
                RsTripwireCell::Other => {}
            }
            let end = !matches!(cell, RsTripwireCell::Wire { .. });
            cells.push(cell);
            if end {
                break;
            }
        }
        Some(rs_tripwire_line(facing, &cells))
    }

    fn sculk_vibration(&self, pos: RsPos) -> Option<RsSculkVibration> {
        self.world.sculk_vibration(pos)
    }

    /// `PistonBaseBlock.isPushable` over real registry states: modeled blocks
    /// keep their `RsBlock` answer, everything else classifies by its 1.21.1
    /// name, destroy speed and `EntityBlock` flag — the data that makes
    /// ordinary blocks (stone, dirt, planks, wool) pushable and chests,
    /// obsidian and command blocks immovable.
    fn piston_push_block(&self, pos: RsPos) -> RsPushBlock {
        match self.redstone_block(pos) {
            RsBlock::RegistryState(state) => rs_push_block_of_state(self.reg, state),
            block => rs_push_block_of(block),
        }
    }

    fn moving_piston_at(&self, pos: RsPos, now: u64) -> Option<RsMovingPiston> {
        self.world.moving_piston_at(pos, now)
    }

    fn piston_handling_tick(&self) -> bool {
        self.world.piston_handling_tick()
    }
}

impl<W: RedstoneBlockWorld> RedstoneWorldAdapter<'_, W> {
    /// `moveBlocks`' per-cell loop: `toDestroy` cells drop through
    /// `piston_destroy` then go air; `toMove` cells (reversed so a line
    /// cannot clobber itself) leave `moving_piston` + a
    /// `PistonMovingBlockEntity` carrying their pre-move state at the
    /// destination; sources that are not another cell's destination go air.
    /// Every write keeps vanilla's `Level.setBlock` flags: flight cells 68
    /// (neither neighbors nor clients), `toDestroy`/source clears 18/82
    /// (clients only) — the drain turns them into quiet writes.
    fn apply_move_cells(
        &mut self,
        facing: RsDir,
        extending: bool,
        plan: &RsPistonPlan,
        moving: Option<u32>,
        now: u64,
    ) {
        let air = state_from_rs_block(self.reg, &RsBlock::Air)
            .unwrap_or_else(|| self.reg.state_of("minecraft:air", None));
        let push_dir = if extending { facing } else { facing.opposite() };
        for &cell in plan.to_destroy.iter().rev() {
            let state = self.world.state_at(cell);
            self.world.piston_destroy(cell, state);
            // flag 18 = KNOWN_SHAPE|CLIENTS.
            self.world
                .apply_redstone_flight_change(cell, air, None, false, true);
        }
        for &cell in plan.to_move.iter().rev() {
            let state = self.world.state_at(cell);
            let dst = cell.relative(push_dir);
            if let Some(mv) = moving {
                // flag 68 = MOVE_BY_PISTON|INVISIBLE.
                self.world
                    .apply_redstone_flight_change(dst, mv, None, false, false);
                self.world.mark_moving_piston(
                    dst,
                    RsMovingPistonBe {
                        moved_state: state,
                        direction: facing,
                        extending,
                        source: false,
                        progress: 0.0,
                        progress_o: 0.0,
                        last_ticked: now,
                    },
                );
            }
        }
        // `Level.setBlock(src, air, 82)` for sources that are not also a
        // destination — a source is covered exactly when `cell - push_dir`
        // is itself being pushed.
        for &cell in &plan.to_move {
            if !plan.to_move.iter().any(|&src| src.relative(push_dir) == cell) {
                // flag 82 = MOVE_BY_PISTON|KNOWN_SHAPE|CLIENTS.
                self.world
                    .apply_redstone_flight_change(cell, air, None, false, true);
            }
        }
    }
}


impl<W: RedstoneBlockWorld> RedstoneUpdates for RedstoneWorldAdapter<'_, W> {
    fn set_component(&mut self, pos: RsPos, block: RsBlock) {
        let state = self.world.state_at(pos);
        let updated = state_from_rs_block(self.reg, &block)
            .expect("redstone update must encode valid registry properties");
        assert_eq!(self.reg.block_id_of(state), self.reg.block_id_of(updated));
        let output = match block {
            RsBlock::Comparator(comparator)
                if comparator.output != self.world.comparator_output(pos) =>
            {
                Some(comparator.output)
            }
            _ => None,
        };
        if updated != state || matches!(block, RsBlock::Comparator(_)) {
            self.world.apply_redstone_change(pos, updated, output);
        }
        if updated != state {
            rs_notify_block_update(self, pos);
        }
    }

    fn schedule(&mut self, pos: RsPos, delay: u64, priority: RsTickPriority) {
        if let Some(block_id) = self.reg.block_id_of(self.world.state_at(pos)) {
            self.world.schedule_redstone_tick(RsWorldTick {
                pos,
                block_id: block_id as u32,
                delay,
                priority,
            });
        }
    }

    fn torch_histories(&mut self) -> &mut BTreeMap<RsPos, RsTorchHistory> {
        self.torches
    }

    fn dispense(&mut self, pos: RsPos) {
        self.world.dispense_redstone(pos);
    }

    fn update_tripwire_cell(&mut self, pos: RsPos, wire: RsTripwireWireResult) {
        let state = self.world.state_at(pos);
        if self.reg.name_of(state) != "minecraft:tripwire" {
            return;
        }
        let updated = self.reg.with_prop(
            self.reg
                .with_prop(state, "attached", &wire.attached.to_string()),
            "powered",
            &wire.powered.to_string(),
        );
        if updated != state {
            self.world.apply_redstone_change(pos, updated, None);
        }
    }

    fn piston_event_consumed(&self, pos: RsPos) -> bool {
        self.consumed_piston_events.contains(&pos)
    }

    fn consume_piston_event(&mut self, pos: RsPos) {
        self.consumed_piston_events.insert(pos);
    }

    /// `Level.playSound` for the powerable families: the event name comes
    /// from the behaviour facts' `openSound`/`closeSound` columns (the jar's
    /// `BlockSetType`/`WoodType` accessors), never a name-shaped table.
    fn powerable_sound(&mut self, pos: RsPos, opened: bool) {
        let state = self.world.state_at(pos);
        let name = self.reg.name_of(state);
        let path = name.rsplit_once(':').map_or(name, |(_, path)| path);
        let Some(event) = block_behaviour_facts()
            .and_then(|facts| facts.block(path))
            .and_then(|fact| {
                if opened {
                    fact.open_sound
                } else {
                    fact.close_sound
                }
            })
        else {
            return;
        };
        self.world.queue_world_sound(pos, event);
    }

    /// `NoteBlock.playNote` — the host owns the block event, the gate and
    /// the sound broadcast.
    fn play_note_block(&mut self, pos: RsPos) {
        self.world.play_note_block(pos);
    }

    /// `BellBlock.attemptToRing` — emits `Level.blockEvent(pos, bell, 1, facing)`
    /// through the host's block-event queue and plays `block.bell.use`.
    fn ring_bell(&mut self, pos: RsPos, facing: RsDir) {
        self.world.piston_event(pos, 1, facing as u8);
        self.world.queue_world_sound(pos, "block.bell.use");
    }

    /// `TntBlock.neighborChanged`: `explode` then `removeBlock` — the air
    /// write stages like every other component write and the entity spawn
    /// is queued for the host's post-commit drain.
    fn ignite_tnt(&mut self, pos: RsPos) {
        if !matches!(self.redstone_block(pos), RsBlock::Tnt { .. }) {
            return;
        }
        let air = state_from_rs_block(self.reg, &RsBlock::Air)
            .unwrap_or_else(|| self.reg.state_of("minecraft:air", None));
        self.world.apply_redstone_change(pos, air, None);
        self.world.ignite_tnt_cell(pos);
    }


    /// `PistonBaseBlock.triggerEvent` + `moveBlocks` over real registry
    /// states: pushed cells and the head become `moving_piston` block states
    /// carrying `PistonMovingBlockEntity` records (`RsMovingPistonBe`), the
    /// base itself turns into `moving_piston` on retraction, and the block
    /// event goes on the wire. `finalTick` landings run while the cell still
    /// reads `moving_piston`, like vanilla's explicit calls.
    ///
    /// `TYPE` on `moving_piston` states: pushed cells always carry `normal`
    /// (`MovingPistonBlock`'s default property — `moveBlocks` never sets it);
    /// only the head entity and the retraction's base entity carry the
    /// piston's own type.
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
        let air = state_from_rs_block(self.reg, &RsBlock::Air)
            .unwrap_or_else(|| self.reg.state_of("minecraft:air", None));
        let head = pos.relative(facing);
        let sticky = matches!(
            self.redstone_block(pos),
            RsBlock::Piston { sticky: true, .. }
        );
        let moving_pushed = moving_piston_state(self.reg, facing, false);
        let moving_head = moving_piston_state(self.reg, facing, sticky);
        if extending {
            // `moveBlocks(true)`: destroy/moved cells first, then the head's
            // source entity carrying the `piston_head` state, then
            // `triggerEvent`'s flag-67 `extended=true` write on the base.
            self.apply_move_cells(facing, true, plan, moving_pushed, now);
            if let (Some(mv), Some(head_state)) =
                (moving_head, piston_head_state(self.reg, facing, sticky))
            {
                // flag 68 for the head's flight cell too.
                self.world
                    .apply_redstone_flight_change(head, mv, None, false, false);
                self.world.mark_moving_piston(
                    head,
                    RsMovingPistonBe {
                        moved_state: head_state,
                        direction: facing,
                        extending: true,
                        source: true,
                        progress: 0.0,
                        progress_o: 0.0,
                        last_ticked: now,
                    },
                );
            }
            if let Some(base) = piston_base_state(self.reg, sticky, facing, true) {
                // flag 67 = MOVE_BY_PISTON|CLIENTS|NEIGHBORS — the full write.
                self.world.apply_redstone_change(pos, base, None);
            }
            self.world.piston_sound(pos, true);
            self.world.piston_event(pos, 0, facing as u8);
        } else {
            // `triggerEvent` retract order: `finalTick` a `moving_piston`
            // entity already at the head cell (a mid-flight extension lands
            // instantly — `dsy.k()`), then the base swaps to `moving_piston`
            // carrying the retracted default state. `finalTick` only writes
            // while the cell still reads `moving_piston`.
            let head_is_flight =
                self.reg.name_of(self.world.state_at(head)) == "minecraft:moving_piston";
            if let Some(be) = self.world.take_moving_piston(head) {
                if head_is_flight {
                    let landed = if be.source {
                        air
                    } else {
                        moving_piston_landing(self.reg, &be)
                    };
                    self.world.apply_redstone_change(head, landed, None);
                }
            }
            if let (Some(mv), Some(base)) =
                (moving_head, piston_base_state(self.reg, sticky, facing, false))
            {
                // flag 20 suppresses the automatic cascade, but vanilla then
                // calls `Level.blockUpdated(pos, MOVING_PISTON)` explicitly —
                // neighbors DO re-evaluate while clients get no block update
                // (their own `triggerEvent` predicts the flight).
                self.world
                    .apply_redstone_flight_change(pos, mv, None, true, false);
                self.world.mark_moving_piston(
                    pos,
                    RsMovingPistonBe {
                        moved_state: base,
                        direction: facing,
                        extending: false,
                        source: true,
                        progress: 0.0,
                        progress_o: 0.0,
                        last_ticked: now,
                    },
                );
            }
            let event = if drop_pulled { 2 } else { 1 };
            // The sticky arm's two-out check runs for every sticky
            // retraction before the pull gate: a qualifying extending
            // `moving_piston` entity `finalTick`s in place (`pulledBack`)
            // and skips `moveBlocks`/`removeBlock` entirely.
            let mut pulled_back = false;
            if sticky {
                let two_out = pos.steps(facing, 2);
                let qualifies = self
                    .reg
                    .name_of(self.world.state_at(two_out))
                    == "minecraft:moving_piston"
                    && self
                        .world
                        .moving_piston_at(two_out, now)
                        .is_some_and(|m| m.direction == facing && m.extending);
                if qualifies {
                    if let Some(be) = self.world.take_moving_piston(two_out) {
                        let landed = if be.source {
                            air
                        } else {
                            moving_piston_landing(self.reg, &be)
                        };
                        self.world.apply_redstone_change(two_out, landed, None);
                        pulled_back = true;
                    }
                }
            }
            if !pulled_back {
                match retract {
                    RsPistonRetract::Pull => {
                        // `moveBlocks(false)` prelude: a `piston_head` still
                        // at the head cell goes first (flag 20).
                        if self.reg.name_of(self.world.state_at(head))
                            == "minecraft:piston_head"
                        {
                            self.world
                                .apply_redstone_flight_change(head, air, None, false, false);
                        }
                        self.apply_move_cells(facing, false, plan, moving_pushed, now);
                    }
                    RsPistonRetract::RemoveHead => {
                        // `removeBlock(head, false)` — the full-notify air
                        // write; covers non-sticky bases, the sticky gate
                        // failing and the action-2 drop alike.
                        self.world.apply_redstone_change(head, air, None);
                    }
                    // `moveBlocks(false)`'s prelude still vacated a stale
                    // `piston_head` at the head cell (flag 20) before the
                    // failed resolve; the plan cells stay untouched.
                    RsPistonRetract::Ignored => {
                        if self.reg.name_of(self.world.state_at(head))
                            == "minecraft:piston_head"
                        {
                            self.world
                                .apply_redstone_flight_change(head, air, None, false, false);
                        }
                    }
                }
            }
            self.world.piston_sound(pos, false);
            self.world.piston_event(pos, event, facing as u8);
        }
        true
    }
}

fn rs_extend_neighborhood(
    positions: &mut RsBTreeSet<RsPos>,
    origins: impl IntoIterator<Item = RsPos>,
) {
    for RsPos(x, y, z) in origins {
        for dx in -2..=2 {
            for dy in -2..=2 {
                for dz in -2..=2 {
                    positions.insert(RsPos(x + dx, y + dy, z + dz));
                }
            }
        }
    }
}

/// `Level.updateNeighbourForOutputSignal(BlockPos, Block)` for live
/// dimensions: an analog-output block entity changed without a block-state
/// write (container contents, lectern page, jukebox disc, crafter slot
/// toggle, copper-bulb-style state flips handled elsewhere), so no redstone
/// pass was queued. Vanilla calls this from `BlockEntity.setChanged` and
/// from `Level.setBlock` whenever the touched state `hasAnalogOutputSignal`;
/// the engine half wakes comparators on the four horizontal neighbors —
/// and one conductor deeper — while the scheduled comparator tick does the
/// rest of the neighbor update two game ticks later.
///
/// Consumed by container and block-entity mutation sites so adjacent
/// comparators (and comparators reading through a solid conductor) wake up.
pub(crate) fn update_neighbour_for_output_signal(dim: crate::worldgen::DimId, pos: (i32, i32, i32)) {
    let Some(reg) = breg() else { return };
    let origin = RsPos(pos.0, pos.1, pos.2);
    let (writes, dispensers, sounds, tnt, note_blocks) = {
        let mut dimensions = live_redstone().lock().unwrap_or_else(|e| e.into_inner());
        let state = dimensions.entry(dim).or_default();
        let mut torches = std::mem::take(&mut state.torches);
        let now = TICK_IDX.load(Ordering::Relaxed);
        let mut world = LiveRedstoneWorld {
            dim,
            reg,
            state,
            now,
            reads: Default::default(),
            writes: Default::default(),
            dispensers: Vec::new(),
            sounds: Vec::new(),
            tnt: Vec::new(),
            note_blocks: Vec::new(),
            piston_drops: Vec::new(),
            piston_events: Vec::new(),
            piston_bes: Vec::new(),
            flight_writes: Default::default(),
            piston_sounds: Vec::new(),
        };
        {
            let mut adapter = RedstoneWorldAdapter::new(reg, &mut world, &mut torches);
            adapter.update_neighbour_for_output_signal(origin);
        }
        world.state.torches = torches;
        (
            world.writes,
            world.dispensers,
            world.sounds,
            world.tnt,
            world.note_blocks,
        )
    };
    commit_redstone_writes(dim, writes, &BTreeMap::new());
    commit_live_redstone_effects(dim, dispensers, sounds, tnt, note_blocks);
}

#[cfg(test)]
mod redstone_world_adapter_tests {
    use super::*;

    #[test]
    fn dimension_build_bounds_cover_nether_and_tall_custom_dimensions() {
        assert_eq!(
            redstone_build_height_from_dimension(crate::worldgen::DimId::Nether),
            (0, 256)
        );
    }

    #[test]
    fn live_piston_marks_isolate_same_position_across_dimensions() {
        use crate::worldgen::DimId;
        let pos = RsPos(4, 64, -2);
        let (overworld, nether) = (Some(DimId::Overworld), Some(DimId::Nether));
        let be = |now| RsMovingPistonBe {
            moved_state: 0,
            direction: RsDir::East,
            extending: true,
            source: false,
            progress: 0.0,
            progress_o: 0.0,
            last_ticked: now,
        };
        let mut marks = LivePistonMarks::default();
        marks.mark(overworld, pos, be(10));
        // The Nether view at the same coordinates sees no in-flight marker.
        assert!(marks.moving_at(nether, pos, 10).is_none());
        assert!(marks.moving_at(overworld, pos, 10).is_some());
        // Marking the Nether independently does not disturb the Overworld one.
        marks.mark(nether, pos, be(10));
        marks.clear(overworld, pos);
        assert!(marks.moving_at(nether, pos, 10).is_some());
        assert!(marks.moving_at(overworld, pos, 10).is_none());
        // Dimension-agnostic views share the `None` bucket.
        marks.mark(None, pos, be(10));
        assert!(marks.moving_at(None, pos, 10).is_some());
        assert!(marks.moving_at(overworld, pos, 10).is_none());
    }

    struct PistonHeadWorld {
        reg: &'static BReg,
        states: std::collections::BTreeMap<RsPos, u32>,
        writes: Vec<(RsPos, u32, bool, bool)>,
    }

    impl RsWorldDim for PistonHeadWorld {}

    impl RedstoneBlockWorld for PistonHeadWorld {
        fn state_at(&self, pos: RsPos) -> u32 {
            self.states
                .get(&pos)
                .copied()
                .unwrap_or_else(|| self.reg.state_of("minecraft:air", None))
        }
        fn is_redstone_conductor(&self, _: RsPos) -> bool {
            false
        }
        fn comparator_output(&self, _: RsPos) -> u8 {
            0
        }
        fn analog_signal(&self, _: RsPos) -> Option<u8> {
            None
        }
        fn apply_redstone_change(&mut self, pos: RsPos, state: u32, _: Option<u8>) {
            self.states.insert(pos, state);
        }
        fn apply_redstone_flight_change(
            &mut self,
            pos: RsPos,
            state: u32,
            _: Option<u8>,
            neighbors: bool,
            clients: bool,
        ) {
            self.writes.push((pos, state, neighbors, clients));
            self.states.insert(pos, state);
        }
        fn schedule_redstone_tick(&mut self, _: RsWorldTick) {}
        fn dispense_redstone(&mut self, _: RsPos) {}
    }

    #[test]
    fn ignored_retraction_clears_the_piston_head_first() {
        let Some(reg) = breg() else { return };
        let pos = RsPos(0, 64, 0);
        let facing = RsDir::East;
        let head = pos.relative(facing);
        let air = reg.state_of("minecraft:air", None);
        let head_state = reg.state_of("minecraft:piston_head", None);
        let base_state = piston_base_state(reg, false, facing, true).expect("piston base");
        let mut world = PistonHeadWorld {
            reg,
            states: [(head, head_state), (pos, base_state)].into_iter().collect(),
            writes: Vec::new(),
        };
        let mut torches = std::collections::BTreeMap::new();
        let plan = RsPistonPlan {
            to_move: Vec::new(),
            to_destroy: Vec::new(),
        };
        {
            let mut adapter = RedstoneWorldAdapter::new(reg, &mut world, &mut torches);
            adapter.apply_piston_plan(
                pos,
                facing,
                false,
                &plan,
                RsPistonRetract::Ignored,
                false,
                1,
            );
        }
        assert_eq!(world.state_at(head), air, "piston_head must clear on ignored retract");
        assert!(world.writes.iter().any(|&(at, state, neighbors, clients)| {
            at == head && state == air && !neighbors && !clients
        }));
    }
}
