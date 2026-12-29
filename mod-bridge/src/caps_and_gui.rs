// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pure capability-shape classification and `megu:gui_v1` (`GGB1`) encoder
//! extracted from `src/live_mod_bridge/caps_and_gui.rs`.

#[cfg(feature = "mod-suite")]
use mod_adapter_core::capability_bus::{BlockCapabilityBus, BlockCoord, FaceDirection};
#[cfg(feature = "mod-suite")]
use mod_adapter_core::culinary_adapter::CookingPotState;

/// `(dx,dy,dz)` -> the world face it points through.
#[cfg(feature = "mod-suite")]
pub fn live_cap_face_of(d: (i32, i32, i32)) -> FaceDirection {
    match d {
        (0, -1, 0) => FaceDirection::Down,
        (0, 1, 0) => FaceDirection::Up,
        (0, 0, -1) => FaceDirection::North,
        (0, 0, 1) => FaceDirection::South,
        (-1, 0, 0) => FaceDirection::West,
        _ => FaceDirection::East,
    }
}

/// Items a single `live_cap_bus_step` lets one Create duct push into a
/// foreign endpoint — one partial stack per tick, matching the staging
/// cadence the transport layer uses.
#[cfg(feature = "mod-suite")]
pub const LIVE_CAP_STEP_ITEMS: u32 = 16;

/// Fluid (mB) a `live_cap_bus_step` lets one Create pipe/pump push toward
/// each adjacent fluid endpoint — one bucket per tick per face.
#[cfg(feature = "mod-suite")]
pub const LIVE_CAP_STEP_FLUID_MB: u64 = 1_000;

/// FE a generic generator produces per tick through its own buffer.
#[cfg(feature = "mod-suite")]
pub const LIVE_CAP_GENERIC_GEN_FE_PER_TICK: u64 = 40;

/// Generic endpoint cells visited per `live_cap_generic_step` — bounds
/// the per-tick transfer scan independently of how many mod storage
/// blocks a world accumulates.
#[cfg(feature = "mod-suite")]
pub const LIVE_CAP_GENERIC_STEP_CELLS: usize = 256;

#[cfg(feature = "mod-suite")]
pub fn live_cap_remove_endpoints(bus: &mut BlockCapabilityBus, coord: &BlockCoord) {
    bus.unregister_item_handler(coord);
    bus.unregister_fluid_handler(coord);
    bus.unregister_energy_handler(coord);
}

/// The capability family a JAR-declared block id implies, classified from
/// the block path's shape vocabulary — the same generic convention
/// `mod_block_shape`/`capability_endpoints_for` already use, so any mod's
/// `*tank*`/`*generator*`/`*chest*` blocks expose bus endpoints without a
/// per-mod profile.
#[cfg(feature = "mod-suite")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GenericCapShape {
    /// Item slots — chest/barrel/crate/drawer/storage vocabulary.
    ItemStorage,
    /// Fluid capacity — tank/vat/reservoir/cistern vocabulary.
    FluidTank,
    /// Stored FE — battery/capacitor/accumulator vocabulary.
    EnergyBuffer,
    /// Energy source — generator/reactor vocabulary; also produces FE
    /// each tick.
    EnergyGenerator,
}

#[cfg(feature = "mod-suite")]
impl GenericCapShape {
    /// Remove only the endpoint kind this shape registered, preserving
    /// foreign handlers (cooking-pot adapters, profile endpoints) that may
    /// share the cell.
    pub fn unregister_from(self, bus: &mut BlockCapabilityBus, coord: &BlockCoord) {
        match self {
            Self::ItemStorage => {
                bus.unregister_item_handler(coord);
            }
            Self::FluidTank => {
                bus.unregister_fluid_handler(coord);
            }
            Self::EnergyBuffer | Self::EnergyGenerator => {
                bus.unregister_energy_handler(coord);
            }
        }
    }
}

/// Classify a JAR-declared block id into a generic capability shape, or
/// `None` when its path carries no capability vocabulary. Classification
/// order matters: containment words win over generation words so a
/// `fluid_generator` still reads as a tank, and storage words are checked
/// last so `item_pipe`-style transport names never become chests.
#[cfg(feature = "mod-suite")]
pub fn live_cap_generic_shape(block_id: &str) -> Option<GenericCapShape> {
    let path = block_id.rsplit(':').next().unwrap_or(block_id);
    const FLUID: &[&str] = &["tank", "vat", "reservoir", "cistern", "pool"];
    const ENERGY_GEN: &[&str] = &["generator", "reactor", "dynamos"];
    const ENERGY_STORE: &[&str] = &["battery", "capacitor", "accumulator", "energy_cell"];
    const STORAGE: &[&str] = &[
        "chest", "barrel", "crate", "drawer", "storage", "satchel", "backpack", "cabinet",
        "locker", "vault", "silo",
    ];
    if FLUID.iter().any(|k| path.contains(k)) {
        Some(GenericCapShape::FluidTank)
    } else if ENERGY_GEN.iter().any(|k| path.contains(k)) {
        Some(GenericCapShape::EnergyGenerator)
    } else if ENERGY_STORE.iter().any(|k| path.contains(k)) {
        Some(GenericCapShape::EnergyBuffer)
    } else if STORAGE.iter().any(|k| path.contains(k)) {
        Some(GenericCapShape::ItemStorage)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// `megu:gui_v1` (`GGB1`) widget-batch producer.
// ---------------------------------------------------------------------------

/// Custom-payload channel carrying [`live_mod_gui_v1_encode`] output.
#[cfg(feature = "mod-suite")]
pub const LIVE_MOD_GUI_V1_CHANNEL: &str = "megu:gui_v1";

/// Wire magic shared with `client-ui`'s `gui_bridge` codec.
#[cfg(feature = "mod-suite")]
const LIVE_MOD_GUI_V1_MAGIC: &[u8; 4] = b"GGB1";
#[cfg(feature = "mod-suite")]
const LIVE_MOD_GUI_V1_VERSION: u8 = 1;
#[cfg(feature = "mod-suite")]
const LIVE_MOD_GUI_V1_MAX_OPS: usize = 2048;
#[cfg(feature = "mod-suite")]
const LIVE_MOD_GUI_V1_MAX_STRING: usize = 512;

/// One draw op in a `megu:gui_v1` batch — the server-side mirror of
/// `client-ui`'s `GuiBridgeDrawOp`. Tags and field order are identical so
/// a batch encoded here decodes through `gui_bridge::decode_batch`.
#[cfg(feature = "mod-suite")]
#[derive(Clone, Debug, PartialEq)]
pub enum LiveModGuiOp {
    /// Filled rectangle.
    FillRect {
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        rgba: [u8; 4],
    },
    /// Monospace bitmap text.
    DrawText {
        x: i32,
        y: i32,
        scale: u8,
        rgba: [u8; 4],
        text: String,
    },
    /// A vanilla 16×16 item icon plus stack-count badge.
    DrawItemIcon {
        x: i32,
        y: i32,
        item_id: String,
        count: u8,
    },
    /// Clip subsequent ops to this rect until the matching `PopScissor`.
    PushScissor {
        x: i32,
        y: i32,
        w: u32,
        h: u32,
    },
    /// Restore the enclosing clip.
    PopScissor,
}

/// Why [`live_mod_gui_v1_encode`] refused a batch — mirrors the
/// client-ui codec's fail-closed rules.
#[cfg(feature = "mod-suite")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiveModGuiEncodeError {
    /// More ops than the wire format's `u16` count / op cap allows.
    TooManyOps(usize),
    /// A string field exceeded the 512-byte wire bound.
    StringTooLong(usize),
    /// `PopScissor` arrived with nothing on the stack.
    ScissorUnderflow,
    /// The batch ended with `PushScissor`s still open.
    UnbalancedScissors,
}

#[cfg(feature = "mod-suite")]
fn live_mod_gui_v1_push_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

#[cfg(feature = "mod-suite")]
fn live_mod_gui_v1_push_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

#[cfg(feature = "mod-suite")]
fn live_mod_gui_v1_push_i32(out: &mut Vec<u8>, v: i32) {
    out.extend_from_slice(&v.to_le_bytes());
}

#[cfg(feature = "mod-suite")]
fn live_mod_gui_v1_push_str(out: &mut Vec<u8>, s: &str) -> Result<(), LiveModGuiEncodeError> {
    if s.len() > LIVE_MOD_GUI_V1_MAX_STRING {
        return Err(LiveModGuiEncodeError::StringTooLong(s.len()));
    }
    live_mod_gui_v1_push_u16(out, s.len() as u16);
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

/// Encode `ops` into a `GGB1` (`megu:gui_v1`) widget batch — the exact
/// wire form `client-ui`'s `gui_bridge::decode_batch` accepts: magic,
/// version, flags, `u16` op count, then length-prefixed ops. Encoding is
/// fail-closed: an over-cap op count, overlong string, or unbalanced
/// scissor stack returns `Err` instead of emitting an undecodable frame.
#[cfg(feature = "mod-suite")]
pub fn live_mod_gui_v1_encode(ops: &[LiveModGuiOp]) -> Result<Vec<u8>, LiveModGuiEncodeError> {
    if ops.len() > LIVE_MOD_GUI_V1_MAX_OPS {
        return Err(LiveModGuiEncodeError::TooManyOps(ops.len()));
    }
    let mut depth = 0usize;
    for op in ops {
        match op {
            LiveModGuiOp::PushScissor { .. } => depth += 1,
            LiveModGuiOp::PopScissor => {
                depth = depth
                    .checked_sub(1)
                    .ok_or(LiveModGuiEncodeError::ScissorUnderflow)?;
            }
            LiveModGuiOp::DrawText { text, .. } => {
                if text.len() > LIVE_MOD_GUI_V1_MAX_STRING {
                    return Err(LiveModGuiEncodeError::StringTooLong(text.len()));
                }
            }
            LiveModGuiOp::DrawItemIcon { item_id, .. } => {
                if item_id.len() > LIVE_MOD_GUI_V1_MAX_STRING {
                    return Err(LiveModGuiEncodeError::StringTooLong(item_id.len()));
                }
            }
            LiveModGuiOp::FillRect { .. } => {}
        }
    }
    if depth != 0 {
        return Err(LiveModGuiEncodeError::UnbalancedScissors);
    }

    let mut out = Vec::with_capacity(8 + ops.len() * 24);
    out.extend_from_slice(LIVE_MOD_GUI_V1_MAGIC);
    out.push(LIVE_MOD_GUI_V1_VERSION);
    out.push(0); // flags (reserved, must be 0)
    live_mod_gui_v1_push_u16(&mut out, ops.len() as u16);
    for op in ops {
        match op {
            LiveModGuiOp::FillRect { x, y, w, h, rgba } => {
                out.push(0x01);
                live_mod_gui_v1_push_i32(&mut out, *x);
                live_mod_gui_v1_push_i32(&mut out, *y);
                live_mod_gui_v1_push_u32(&mut out, *w);
                live_mod_gui_v1_push_u32(&mut out, *h);
                out.extend_from_slice(rgba);
            }
            LiveModGuiOp::DrawText {
                x,
                y,
                scale,
                rgba,
                text,
            } => {
                out.push(0x02);
                live_mod_gui_v1_push_i32(&mut out, *x);
                live_mod_gui_v1_push_i32(&mut out, *y);
                out.push(*scale);
                out.extend_from_slice(rgba);
                live_mod_gui_v1_push_str(&mut out, text)?;
            }
            LiveModGuiOp::DrawItemIcon {
                x,
                y,
                item_id,
                count,
            } => {
                out.push(0x04);
                live_mod_gui_v1_push_i32(&mut out, *x);
                live_mod_gui_v1_push_i32(&mut out, *y);
                live_mod_gui_v1_push_str(&mut out, item_id)?;
                out.push(*count);
            }
            LiveModGuiOp::PushScissor { x, y, w, h } => {
                out.push(0x05);
                live_mod_gui_v1_push_i32(&mut out, *x);
                live_mod_gui_v1_push_i32(&mut out, *y);
                live_mod_gui_v1_push_u32(&mut out, *w);
                live_mod_gui_v1_push_u32(&mut out, *h);
            }
            LiveModGuiOp::PopScissor => out.push(0x06),
        }
    }
    Ok(out)
}

/// Build the `megu:gui_v1` widget batch describing a live cooking pot:
/// panel background, title, one item icon per occupied input/container/
/// output slot, and a cook-progress line. Deterministic and bounded —
/// at most `POT_INPUT_SLOTS + 2` icon ops regardless of contents.
#[cfg(feature = "mod-suite")]
pub fn live_mod_gui_v1_cooking_pot_batch(pot: &CookingPotState) -> Vec<u8> {
    let mut ops = Vec::with_capacity(16);
    ops.push(LiveModGuiOp::FillRect {
        x: 0,
        y: 0,
        w: 176,
        h: 166,
        rgba: [0x20, 0x20, 0x28, 0xff],
    });
    ops.push(LiveModGuiOp::DrawText {
        x: 8,
        y: 6,
        scale: 1,
        rgba: [0xf0, 0xf0, 0xf0, 0xff],
        text: "Cooking Pot".to_string(),
    });
    let mut slot_index = 0usize;
    let mut icon = |ops: &mut Vec<LiveModGuiOp>, slot: &Option<(String, u16)>| {
        if let Some((item, count)) = slot {
            let col = slot_index % 3;
            let row = slot_index / 3;
            ops.push(LiveModGuiOp::DrawItemIcon {
                x: 8 + col as i32 * 18,
                y: 22 + row as i32 * 18,
                item_id: item.clone(),
                count: u8::try_from(*count).unwrap_or(u8::MAX),
            });
            slot_index += 1;
        }
    };
    for input in &pot.inputs {
        icon(&mut ops, input);
    }
    icon(&mut ops, &pot.container);
    icon(&mut ops, &pot.output);
    let status = if pot.heated {
        match pot.next_completion_tick {
            Some(_) => "cooking",
            None => "heated — no recipe",
        }
    } else {
        "unheated"
    };
    ops.push(LiveModGuiOp::DrawText {
        x: 8,
        y: 140,
        scale: 1,
        rgba: [0xa0, 0xa0, 0xa0, 0xff],
        text: status.to_string(),
    });
    live_mod_gui_v1_encode(&ops).unwrap_or_default()
}

#[cfg(all(test, feature = "mod-suite"))]
mod tests {
    use super::*;

    #[test]
    fn generic_cap_shape_ordering() {
        assert_eq!(live_cap_generic_shape("mod:tank_generator"), Some(GenericCapShape::FluidTank));
        assert_eq!(live_cap_generic_shape("mod:steam_generator"), Some(GenericCapShape::EnergyGenerator));
        assert_eq!(live_cap_generic_shape("mod:energy_cell"), Some(GenericCapShape::EnergyBuffer));
        assert_eq!(live_cap_generic_shape("mod:iron_chest"), Some(GenericCapShape::ItemStorage));
        assert_eq!(live_cap_generic_shape("mod:item_pipe"), None);
    }

    #[test]
    fn gui_v1_encode_rejects_unbalanced_scissors() {
        assert_eq!(
            live_mod_gui_v1_encode(&[LiveModGuiOp::PopScissor]),
            Err(LiveModGuiEncodeError::ScissorUnderflow)
        );
        assert_eq!(
            live_mod_gui_v1_encode(&[LiveModGuiOp::PushScissor { x: 0, y: 0, w: 10, h: 10 }]),
            Err(LiveModGuiEncodeError::UnbalancedScissors)
        );
        let ok = live_mod_gui_v1_encode(&[
            LiveModGuiOp::PushScissor { x: 0, y: 0, w: 10, h: 10 },
            LiveModGuiOp::PopScissor,
        ])
        .unwrap();
        assert_eq!(&ok[..4], b"GGB1");
    }
}
