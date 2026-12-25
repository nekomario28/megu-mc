// SPDX-License-Identifier: LGPL-3.0-or-later

// ---------------------------------------------------------------------------
// `megu:gui_v1` (`GGB1`) widget-batch producer — the server-side encoder
// for the client-ui draw-op wire format, so mod workstations/HUDs push
// widget batches over the custom-payload channel with zero per-mod glue.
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
fn live_mod_gui_v1_cooking_pot_batch(pot: &CookingPotState) -> Vec<u8> {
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
